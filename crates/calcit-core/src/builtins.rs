mod core_enum_value;
pub use core_enum_value::{core_enum_def, value as core_enum_value};
pub mod effects;
mod json;
mod lists;
mod logics;
mod maps;
mod math;
pub mod meta;
pub mod option_value;
#[cfg(test)]
mod proc_panic_tests;
mod refs;
mod sets;
mod strings;
pub(crate) mod structs;
pub mod syntax;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, RwLock};

use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitListView, CalcitProc, CalcitScope, CalcitSyntax, ProcTypeSignature};
use crate::call_stack::{CallStackList, using_stack};
use cirru_edn::EdnTag;

pub use lists::MAX_RANGE_LEN;
pub(crate) use logics::is_identical;
pub(crate) use math::rem_numbers;
pub(crate) use refs::{modify_ref, quick_build_atom};

pub type FnType = fn(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisteredProcPlatform {
  Native,
  Wasm,
  Wasi,
  Js,
}

impl std::fmt::Display for RegisteredProcPlatform {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      RegisteredProcPlatform::Native => write!(f, "native"),
      RegisteredProcPlatform::Wasm => write!(f, "wasm"),
      RegisteredProcPlatform::Wasi => write!(f, "wasi"),
      RegisteredProcPlatform::Js => write!(f, "js"),
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisteredProcStability {
  Public,
  Experimental,
  Internal,
}

#[derive(Debug, Clone)]
pub struct RegisteredProcDescriptor {
  pub arity_min: usize,
  pub arity_max: Option<usize>,
  pub platforms: Vec<RegisteredProcPlatform>,
  pub stability: RegisteredProcStability,
  pub docs_hint: Option<Arc<str>>,
  pub callback_last: bool,
  /// Explicit implementation contract; absent metadata provides no type evidence.
  pub type_signature: Option<ProcTypeSignature>,
  /// Effect/analysis tags aligned with calcit.core CodeEntry `:tags` (e.g. `:log`, `:io`, `:interop`).
  pub tags: HashSet<EdnTag>,
}

impl Default for RegisteredProcDescriptor {
  fn default() -> Self {
    RegisteredProcDescriptor {
      arity_min: 0,
      arity_max: None,
      platforms: vec![
        RegisteredProcPlatform::Native,
        RegisteredProcPlatform::Wasm,
        RegisteredProcPlatform::Wasi,
        RegisteredProcPlatform::Js,
      ],
      stability: RegisteredProcStability::Public,
      docs_hint: None,
      callback_last: false,
      type_signature: None,
      tags: HashSet::new(),
    }
  }
}

/// Build descriptor tags from names like `"log"` or `":io"`.
pub fn proc_tags<'a>(names: impl IntoIterator<Item = &'a str>) -> HashSet<EdnTag> {
  names
    .into_iter()
    .map(|name| {
      let trimmed = name.strip_prefix(':').unwrap_or(name);
      EdnTag::new(trimmed)
    })
    .collect()
}

pub(crate) static IMPORTED_PROCS: LazyLock<RwLock<HashMap<Arc<str>, FnType>>> = LazyLock::new(|| RwLock::new(HashMap::new()));
pub(crate) static IMPORTED_PROC_DESCRIPTORS: LazyLock<RwLock<HashMap<Arc<str>, RegisteredProcDescriptor>>> =
  LazyLock::new(|| RwLock::new(HashMap::new()));
pub(crate) static WARNED_REGISTERED_PROCS: LazyLock<RwLock<HashSet<Arc<str>>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

pub(crate) fn err_arity<T: Into<String>>(msg: T, xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  CalcitErr::err_nodes(CalcitErrKind::Arity, msg, xs)
}

pub(crate) fn err_arity_with_hint<T: Into<String>, H: Into<String>>(msg: T, xs: &[Calcit], hint: H) -> Result<Calcit, CalcitErr> {
  CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, msg, xs, hint)
}

pub(crate) fn err_type_with_hint<T: Into<String>, H: Into<String>>(msg: T, hint: H) -> Result<Calcit, CalcitErr> {
  CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
}

pub fn is_proc_name(s: &str) -> bool {
  let builtin = s.parse::<CalcitProc>();
  if builtin.is_ok() { true } else { is_registered_proc(s) }
}

pub fn is_registered_proc(s: &str) -> bool {
  let ps = IMPORTED_PROCS.read().expect("read procs");
  ps.contains_key(s)
}

pub fn registered_proc_descriptor(name: &str) -> Option<RegisteredProcDescriptor> {
  IMPORTED_PROC_DESCRIPTORS.read().expect("read proc descriptors").get(name).cloned()
}

pub fn registered_proc_has_tag(name: &str, tag: &EdnTag) -> bool {
  IMPORTED_PROC_DESCRIPTORS
    .read()
    .expect("read proc descriptors")
    .get(name)
    .is_some_and(|descriptor| descriptor.tags.contains(tag))
}

fn detect_current_platform() -> RegisteredProcPlatform {
  if cfg!(target_arch = "wasm32") {
    RegisteredProcPlatform::Wasm
  } else if cfg!(target_os = "wasi") {
    RegisteredProcPlatform::Wasi
  } else {
    RegisteredProcPlatform::Native
  }
}

fn validate_registered_proc_call(alias: &str, args: &[Calcit]) -> Result<(), CalcitErr> {
  let descriptors = IMPORTED_PROC_DESCRIPTORS.read().expect("read proc descriptors");
  let Some(descriptor) = descriptors.get(alias) else {
    return Ok(());
  };

  let current = detect_current_platform();
  if !descriptor.platforms.is_empty() && !descriptor.platforms.contains(&current) {
    let expected = descriptor.platforms.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    let hint = descriptor
      .docs_hint
      .as_ref()
      .map(|s| s.to_string())
      .unwrap_or_else(|| "Fix: use a capability that supports this runtime platform.".to_owned());
    return CalcitErr::err_str_with_hint(
      CalcitErrKind::Type,
      format!("registered proc `{alias}` is not available on current platform. Expected: {expected}; Actual: {current}"),
      hint,
    )
    .map(|_| ());
  }

  let arity = args.len();
  match descriptor.arity_max {
    Some(max) => {
      if arity < descriptor.arity_min || arity > max {
        let expected = if descriptor.arity_min == max {
          format!("{}", descriptor.arity_min)
        } else {
          format!("{}~{}", descriptor.arity_min, max)
        };
        let hint = descriptor
          .docs_hint
          .as_ref()
          .map(|s| s.to_string())
          .unwrap_or_else(|| "Fix: check proc argument count and call contract.".to_owned());
        return CalcitErr::err_str_with_hint(
          CalcitErrKind::Arity,
          format!("registered proc `{alias}` expects {expected} args, but got {arity}"),
          hint,
        )
        .map(|_| ());
      }
    }
    None => {
      if arity < descriptor.arity_min {
        let hint = descriptor
          .docs_hint
          .as_ref()
          .map(|s| s.to_string())
          .unwrap_or_else(|| "Fix: check proc argument count and call contract.".to_owned());
        return CalcitErr::err_str_with_hint(
          CalcitErrKind::Arity,
          format!(
            "registered proc `{alias}` expects at least {} args, but got {arity}",
            descriptor.arity_min
          ),
          hint,
        )
        .map(|_| ());
      }
    }
  }

  if descriptor.callback_last {
    match args.last() {
      Some(Calcit::Fn { .. }) => {}
      Some(v) => {
        return CalcitErr::err_str_with_hint(
          CalcitErrKind::Type,
          format!("registered proc `{alias}` expects callback function as last argument, but got: {v}"),
          descriptor
            .docs_hint
            .as_ref()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "Fix: put callback function at the last argument position.".to_owned()),
        )
        .map(|_| ());
      }
      None => {
        return CalcitErr::err_str_with_hint(
          CalcitErrKind::Arity,
          format!("registered proc `{alias}` expects callback function as last argument"),
          descriptor
            .docs_hint
            .as_ref()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "Fix: pass callback function as last argument.".to_owned()),
        )
        .map(|_| ());
      }
    }
  }

  Ok(())
}

fn emit_registered_proc_stability_warning(alias: &str) {
  let descriptors = IMPORTED_PROC_DESCRIPTORS.read().expect("read proc descriptors");
  let Some(descriptor) = descriptors.get(alias) else {
    return;
  };

  let warning_tag = match descriptor.stability {
    RegisteredProcStability::Public => return,
    RegisteredProcStability::Experimental => "experimental",
    RegisteredProcStability::Internal => "internal",
  };

  let mut warned = WARNED_REGISTERED_PROCS.write().expect("open warned proc names");
  if !warned.insert(Arc::from(alias)) {
    return;
  }
  drop(warned);

  let hint = descriptor
    .docs_hint
    .as_ref()
    .map(|s| s.to_string())
    .unwrap_or_else(|| "Fix: check docs for migration guidance and stable alternatives.".to_owned());
  eprintln!("[Warn] registered proc `{alias}` is marked as {warning_tag}. {hint}");
}

pub fn call_registered_proc(alias: &str, args: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  validate_registered_proc_call(alias, &args)?;
  emit_registered_proc_stability_warning(alias);
  let ps = IMPORTED_PROCS.read().expect("read procs");
  match ps.get(alias) {
    Some(f) => f(args, call_stack),
    None => CalcitErr::err_str(CalcitErrKind::Var, format!("cannot find registered proc: {alias}")),
  }
}

fn check_proc_arity(name: CalcitProc, args: &[Calcit]) -> Result<(), CalcitErr> {
  let Some(arity) = name.arity() else {
    return Ok(());
  };
  let actual_count = args.len();
  if let Some(max_count) = arity.max {
    if actual_count < arity.min || actual_count > max_count {
      let expected_str = if arity.min == max_count {
        format!("{}", arity.min)
      } else {
        format!("{}~{}", arity.min, max_count)
      };
      let hint = crate::calcit::format_proc_examples_hint(&name).unwrap_or_default();
      return CalcitErr::err_nodes_with_hint(
        CalcitErrKind::Arity,
        format!("Proc `{name}` expects {expected_str} args, but received:"),
        args,
        hint,
      )
      .map(|_| ());
    }
  } else if actual_count < arity.min {
    let hint = crate::calcit::format_proc_examples_hint(&name).unwrap_or_default();
    return CalcitErr::err_nodes_with_hint(
      CalcitErrKind::Arity,
      format!("Proc `{name}` expects at least {} args, but received:", arity.min),
      args,
      hint,
    )
    .map(|_| ());
  }

  Ok(())
}

/// make sure that stack information attached in errors from procs
pub fn handle_proc(name: CalcitProc, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  check_proc_arity(name, args)?;
  crate::runner::macro_capability::check_proc(name, call_stack)?;

  if using_stack() {
    handle_proc_internal(name, args, call_stack).map_err(|e| {
      if e.stack.is_empty() {
        let mut e2 = e;
        call_stack.clone_into(&mut e2.stack);
        e2
      } else {
        e
      }
    })
  } else {
    handle_proc_internal(name, args, call_stack)
  }
}

fn handle_proc_internal(name: CalcitProc, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  use CalcitProc::*;

  match name {
    // meta
    TypeOf => meta::type_of(args),
    Recur => meta::recur(args),
    FormatToLisp => meta::format_to_lisp(args),
    FormatToCirru => meta::format_to_cirru(args),
    NativeResetGenSymIndex => meta::reset_gensym_index(args),
    NativeGetCalcitRunningMode => effects::calcit_running_mode(args),
    GenerateId => meta::generate_id(args),
    TurnSymbol => meta::turn_symbol(args),
    TurnTag => meta::turn_tag(args),
    NativeCompare => meta::native_compare(args),
    NativeGetOs => meta::get_os(args),
    NativeGetDefDoc => meta::get_def_doc(args),
    NativeGetDefSchema => meta::get_def_schema(args),
    NativeBuffer => meta::buffer(args),
    NativeBufferCount => meta::buffer_count(args),
    NativeBufferFromUtf8 => meta::buffer_from_utf8(args),
    NativeBufferToUtf8 => meta::buffer_to_utf8(args),
    NativeBufferFromBytes => meta::buffer_from_bytes(args),
    NativeBufferToBytes => meta::buffer_to_bytes(args),
    NativeBufferGet => meta::buffer_get(args),
    NativeBufferSlice => meta::buffer_slice(args),
    NativeBufferConcat => meta::buffer_concat(args),
    NativeHash => meta::hash(args),
    NativeExtractCodeIntoEdn => meta::extract_code_into_edn(args),
    NativeDataToCode => meta::data_to_code(args),
    NativeCirruNth => meta::cirru_nth(args),
    NativeCirruType => meta::cirru_type(args),
    ListQuestion => meta::list_question(args),
    TagQuestion => meta::tag_question(args),
    SymbolQuestion => meta::symbol_question(args),
    NilQuestion => meta::nil_question(args),
    StringQuestion => meta::string_question(args),
    MapQuestion => meta::map_question(args),
    NumberQuestion => meta::number_question(args),
    BoolQuestion => meta::bool_question(args),
    SetQuestion => meta::set_question(args),
    EnumQuestion => meta::enum_question(args),
    StructQuestion => meta::struct_question(args),
    FnQuestion => meta::fn_question(args),
    IsSpreadingMark => meta::is_spreading_mark(args),
    // enums
    NativeEnum => meta::new_enum_value(args), // unstable solution for the name
    NativeNamedEnumNew => meta::new_named_enum_value(args),
    NativeEnumNth => meta::enum_nth(args),
    NativeEnumAssoc => meta::assoc(args),
    NativeEnumCount => meta::enum_count(args),
    NativeEnumImpls => meta::enum_impls(args),
    NativeEnumParams => meta::enum_params(args),
    NativeEnumDefinition => meta::enum_definition(args),
    NativeStructNew => structs::new_struct(args),
    NativeEnumNew => structs::new_enum(args),
    NativeUnionNew => structs::new_union(args),
    NativeTraitNew => meta::trait_new(args),
    NativeImplNew => structs::new_impl(args),
    NativeImplOrigin => meta::impl_origin(args),
    NativeStructImplTraits => meta::struct_impl_traits(args),
    NativeEnumImplTraits => meta::enum_impl_traits(args),
    NativeEnumDefHasVariant => meta::enum_def_has_variant(args),
    NativeEnumDefVariantArity => meta::enum_def_variant_arity(args),
    NativeEnumValidate => meta::enum_validate(args),
    NativeImplGet => meta::impl_get(args),
    NativeImplNth => meta::impl_nth(args),
    // effects
    NativeDisplayStack => meta::display_stack(args, call_stack),
    NativeTraitCall => meta::trait_call(args, call_stack),
    NativeInspectType => Ok(Calcit::Nil), // Handled in preprocessing phase
    NativeAssertTraits => meta::assert_traits(args, call_stack),
    Raise => effects::raise(args),
    Todo => effects::todo(args),
    Unreachable | NativeUnreachable => effects::unreachable(args),
    Quit => effects::quit(args),
    GetEnv => effects::get_env(args),
    GetArgs => effects::get_args(args),
    NativeCwd => effects::cwd(args),
    NativeEnvMap => effects::env_map(args),
    NativeStdinTty => effects::stdin_tty(args),
    NativeStdoutTty => effects::stdout_tty(args),
    NativeReadStdinLine => effects::read_stdin_line(args),
    UnixTimeMs => effects::unix_time_ms(args),
    NativeWaitMs => effects::wait_ms(args),
    NativeSecureRandomBytes => effects::secure_random_bytes(args),
    NativeGetCalcitBackend => effects::call_get_calcit_backend(args),
    RegisterCalcitBuiltinImpls => meta::register_calcit_builtin_impls(args),
    ReadFile => effects::read_file(args),
    NativeFsReadText => effects::fs_read_text(args),
    NativeFsReadBytes => effects::fs_read_bytes(args),
    NativeFsExists => effects::fs_exists(args),
    NativeReadStdinText => effects::read_stdin_text(args),
    NativeFsReadDir => effects::fs_read_dir(args),
    ReadDir => effects::read_dir(args),
    WriteFile => effects::write_file(args),
    NativeFsWriteText => effects::fs_write_text(args),
    NativeFsWriteBytes => effects::fs_write_bytes(args),
    NativeFsCreateDirAll => effects::fs_create_dir_all(args),
    NativeFsRemoveFile => effects::fs_remove_file(args),
    NativeFsRename => effects::fs_rename(args),
    NativeHttpStreamResponse => effects::http_stream_response(args, call_stack),
    NativeHttpStreamWrite => effects::http_stream_write(args),
    NativeHttpStreamWriteBytes => effects::http_stream_write_bytes(args),
    // external data format
    ParseCirru => meta::parse_cirru(args),
    NativeTryParseCirru => meta::try_parse_cirru(args),
    ParseCirruList => meta::parse_cirru_list(args),
    NativeTryParseCirruList => meta::try_parse_cirru_list(args),
    FormatCirru => meta::format_cirru(args),
    FormatCirruOneLiner => meta::format_cirru_one_liner(args),
    NativeTryParseEdnValue => meta::try_parse_edn_value(args),
    FormatCirruEdn => meta::format_cirru_edn(args),
    NativeCirruQuoteToList => meta::cirru_quote_to_list(args),
    NativeCirruQuoteLeafText => meta::cirru_quote_leaf_text(args),
    NativeTryParseJsonValue => json::try_parse_value(args),
    JsonStringify => json::stringify(args),
    JsonPretty => json::pretty(args),
    // time
    MonotonicTimeMs => effects::monotonic_time_ms(args),
    // logics
    NativeEquals => logics::binary_equal(args),
    NativeLessThan => logics::binary_less(args),
    NativeGreaterThan => logics::binary_greater(args),
    Not => logics::not(args),
    Identical => logics::identical(args),
    // math
    NativeAdd => math::binary_add(args),
    NativeMinus => math::binary_minus(args),
    NativeMultiply => math::binary_multiply(args),
    NativeDivide => math::binary_divide(args),
    Floor => math::floor(args),
    Sin => math::sin(args),
    Cos => math::cos(args),
    Pow => math::pow(args),
    Ceil => math::ceil(args),
    Sqrt => math::sqrt(args),
    Round => math::round(args),
    IsInteger => math::is_integer(args),
    NativeNumberRem => math::rem(args),
    NativeNumberFract => math::fractional(args),
    NativeNumberFormat => strings::format_number(args),
    NativeNumberDisplayBy => strings::display_number_by(args),
    NativeNumberFits => math::number_fits(args),
    BitShr => math::bit_shr(args),
    BitUshr => math::bit_ushr(args),
    BitShl => math::bit_shl(args),
    BitAnd => math::bit_and(args),
    BitOr => math::bit_or(args),
    BitXor => math::bit_xor(args),
    BitNot => math::bit_not(args),
    BitImul => math::bit_imul(args),
    // strings
    Trim => strings::trim(args),
    NativeStr => strings::call_str(args),
    TurnString => strings::turn_string(args),
    Split => strings::split(args),
    SplitLines => strings::split_lines(args),
    StartsWith => strings::starts_with_ques(args),
    EndsWith => strings::ends_with_ques(args),
    GetCharCode => strings::get_char_code(args),
    CharFromCode => strings::char_from_code(args),
    ParseFloat => strings::parse_float(args),
    PrStr => strings::lispy_string(args),
    IsBlank => strings::blank_ques(args),
    NativeStrConcat => strings::binary_str_concat(args),
    NativeStrSlice => strings::str_slice(args),
    NativeStrCompare => strings::compare_string(args),
    NativeStrFindIndex => strings::find_index(args),
    NativeStrReplace => strings::replace(args),
    NativeStrEscape => strings::escape(args),
    NativeStrCount => strings::count(args),
    NativeStrUtf8ByteCount => strings::utf8_byte_count(args),
    NativeStrEmpty => strings::empty_ques(args),
    NativeStrContains => strings::contains_ques(args),
    NativeStrIncludes => strings::includes_ques(args),
    NativeStrNth => strings::nth(args),
    NativeStrFirst => strings::first(args),
    NativeStrRest => strings::rest(args),
    NativeStrPadLeft => strings::pad_left(args),
    NativeStrPadRight => strings::pad_right(args),
    NativeJsStrCheck
    | NativeJsStrToUpperCase
    | NativeJsStrToLowerCase
    | NativeJsStrReplace
    | NativeJsStrReplaceRegex
    | NativeJsStrCharCodeAt
    | NativeJsCallableCheck => CalcitErr::err_str(CalcitErrKind::Syntax, format!("{name} is unavailable in the native runtime")),
    // lists
    List => lists::new_list(args),
    Append => lists::append(args),
    Prepend => lists::prepend(args),
    Butlast => lists::butlast(args),
    NativeListConcat => lists::concat(args),
    Range => lists::range(args),
    Sort => lists::sort(args, call_stack),
    Foldl => lists::foldl(args, call_stack),
    NativeListReverse => lists::reverse(args),
    NativeListSlice => lists::slice(args),
    NativeListAssocBefore => lists::assoc_before(args),
    NativeListAssocAfter => lists::assoc_after(args),
    NativeListQ => lists::list_ques(args),
    NativeListCount => lists::count(args),
    NativeListEmpty => lists::empty_ques(args),
    NativeListContains => lists::contains_ques(args),
    NativeListIncludes => lists::includes_ques(args),
    NativeListNth => lists::nth(args),
    NativeListFirst => lists::first(args),
    NativeListRest => lists::rest(args),
    NativeListAssoc => lists::assoc(args),
    NativeListDissoc => lists::dissoc(args),
    NativeListToSet => lists::list_to_set(args),
    NativeListDistinct => lists::distinct(args),
    NativeListLast => lists::last(args),
    NativeListAppend => lists::append(args),
    NativeListPrepend => lists::prepend(args),
    NativeListButlast => lists::butlast(args),
    NativeListSort => lists::sort(args, call_stack),
    NativeListRange => lists::range(args),
    NativeListFoldl => lists::foldl(args, call_stack),
    NativeListFoldlShortcut => lists::foldl_shortcut(args, call_stack),
    // buf-list
    NativeBufListNew => lists::buf_list_new(args),
    NativeBufListPush => lists::buf_list_push(args),
    NativeBufListConcat => lists::buf_list_concat(args),
    NativeBufListToList => lists::buf_list_to_list(args),
    NativeBufListCount => lists::buf_list_count(args),
    // maps
    NativeMap => maps::call_new_map(args),
    NativeMerge => maps::call_merge(args),
    ToPairs => maps::to_pairs(args),
    NativeMapToList => maps::to_list(args),
    NativeMapFoldKv => maps::fold_kv(args, call_stack),
    NativeMapCount => maps::count(args),
    NativeMapEmpty => maps::empty_ques(args),
    NativeMapContains => maps::contains_ques(args),
    NativeMapIncludes => maps::includes_ques(args),
    NativeMapDestruct => maps::destruct(args),
    NativeMapGet => maps::get(args),
    NativeMapAssoc => maps::assoc(args),
    NativeMapDissoc => maps::dissoc(args),
    NativeMapDiffNew => maps::diff_new(args),
    NativeMapDiffKeys => maps::diff_keys(args),
    NativeMapCommonKeys => maps::common_keys(args),
    NativeMapDiffTriple => maps::diff_triple(args),
    NativeMapKeys => maps::map_keys(args),
    NativeMapVals => maps::map_vals(args),
    // sets
    Set => sets::new_set(args),
    NativeInclude => sets::call_include(args),
    NativeExclude => sets::call_exclude(args),
    NativeDifference => sets::call_difference(args),
    NativeUnion => sets::call_union(args),
    NativeSetIntersection => sets::call_intersection(args),
    NativeSetToList => sets::set_to_list(args),
    NativeSetCount => sets::count(args),
    NativeSetEmpty => sets::empty_ques(args),
    NativeSetIncludes => sets::includes_ques(args),
    NativeSetDestruct => sets::destruct(args),
    // refs
    Ref => refs::new_ref(args),
    AtomDeref => refs::atom_deref(args),
    // structs
    NativeLooseStruct => structs::call_loose_struct(args),
    NativeStruct => structs::call_struct(args),
    NativeStructWith => structs::struct_with(args),
    NativeStructTryWith => structs::try_struct_with(args),
    NativeStructImpls => structs::get_impls(args),
    NativeStructFromMap => structs::struct_from_map(args),
    NativeStructGetName => structs::get_struct_name(args),
    NativeStructDefinition => structs::get_struct_def(args),
    NativeStructToMap => structs::turn_map(args),
    NativeStructTryToMap => structs::try_turn_map(args),
    NativeStructMatches => structs::matches(args),
    NativeStructCount => structs::count(args),
    NativeStructContains => structs::contains_ques(args),
    NativeStructGet => structs::get(args),
    NativeStructNth => structs::struct_nth(args),
    NativeStructFieldTag => structs::struct_field_tag(args),
    NativeStructAssoc => structs::assoc(args),
    NativeStructAssocAt => structs::struct_assoc_at(args),
    NativeStructWithAt => structs::struct_with_at(args),
    NativeStructExtendAs => structs::extend_as(args),
    DeftypeSlot => meta::deftype_slot(args),
  }
}

/// inject into procs
pub fn register_import_proc(name: &str, f: FnType) {
  register_import_proc_with_descriptor(name, f, RegisteredProcDescriptor::default());
}

pub fn register_import_proc_with_descriptor(name: &str, f: FnType, descriptor: RegisteredProcDescriptor) {
  let ps = IMPORTED_PROCS.read().expect("read procs");
  assert!(!ps.contains_key(name), "duplicate registered proc: {name}");
  drop(ps);

  let mut ps = IMPORTED_PROCS.write().expect("open procs");
  (*ps).insert(Arc::from(name), f);
  drop(ps);

  let mut descriptors = IMPORTED_PROC_DESCRIPTORS.write().expect("open proc descriptors");
  descriptors.insert(Arc::from(name), descriptor);
}

pub fn handle_syntax(
  name: &CalcitSyntax,
  nodes: &CalcitListView<'_>,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let mut owned_scope;
  match name {
    CalcitSyntax::If => syntax::syntax_if(nodes, scope, file_ns, call_stack),
    CalcitSyntax::CoreLet => {
      owned_scope = crate::calcit::PooledScope::checkout_from_parent(scope, 4);
      syntax::syntax_let_mut(nodes, &mut owned_scope, file_ns, call_stack)
    }
    CalcitSyntax::Match => {
      owned_scope = crate::calcit::PooledScope::checkout_from_parent(scope, 4);
      syntax::syntax_match_mut(nodes, &mut owned_scope, file_ns, call_stack)
    }
    _ => handle_syntax_shared(name, nodes, scope, file_ns, call_stack),
  }
}

pub(crate) fn handle_syntax_mut(
  name: &CalcitSyntax,
  nodes: &CalcitListView<'_>,
  scope: &mut CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  match name {
    CalcitSyntax::If => syntax::syntax_if_mut(nodes, scope, file_ns, call_stack),
    CalcitSyntax::CoreLet => syntax::syntax_let_mut(nodes, scope, file_ns, call_stack),
    CalcitSyntax::Match => syntax::syntax_match_mut(nodes, scope, file_ns, call_stack),
    CalcitSyntax::CallSpread => syntax::call_spread_mut(nodes, scope, file_ns, call_stack),
    _ => handle_syntax_shared(name, nodes, scope, file_ns, call_stack),
  }
}

fn handle_syntax_shared(
  name: &CalcitSyntax,
  nodes: &CalcitListView<'_>,
  scope: &CalcitScope,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  use CalcitSyntax::*;
  match name {
    Defn | DefWasmExport => syntax::defn(nodes, scope, file_ns),
    DefWasmImport => syntax::defwasm_import(nodes, scope, file_ns),
    Defmacro => syntax::defmacro(nodes, scope, file_ns),
    Quote => syntax::quote(nodes, scope, file_ns),
    Quasiquote => syntax::quasiquote(nodes, scope, file_ns, call_stack),
    Gensym => syntax::gensym(nodes, scope, file_ns, call_stack),
    If => syntax::syntax_if(nodes, scope, file_ns, call_stack),
    CoreLet => syntax::syntax_let(nodes, scope, file_ns, call_stack),
    Macroexpand => syntax::macroexpand(nodes, scope, file_ns, call_stack),
    Macroexpand1 => syntax::macroexpand_1(nodes, scope, file_ns, call_stack),
    MacroexpandAll => syntax::macroexpand_all(nodes, scope, file_ns, call_stack),
    CallSpread => syntax::call_spread(nodes, scope, file_ns, call_stack),
    Try => syntax::call_try(nodes, scope, file_ns, call_stack),
    // "define reference"
    Defref => refs::defref(nodes, scope, file_ns, call_stack),
    Reset => refs::reset_bang(nodes, scope, file_ns, call_stack),
    // different behaviors, in Rust interpreter it's nil, in js codegen it's nothing
    HintFn => meta::no_op(),
    ArgSpread => CalcitErr::err_nodes(CalcitErrKind::Syntax, "`&` cannot be used as operator", &nodes.to_vec()),
    MacroInterpolate => CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~` cannot be used as operator", &nodes.to_vec()),
    MacroInterpolateSpread => CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~@` cannot be used as operator", &nodes.to_vec()),
    AssertType => syntax::assert_type(nodes, scope, file_ns, call_stack),
    UnsafeCoerce => syntax::unsafe_coerce(nodes, scope, file_ns, call_stack),
    JsCast => CalcitErr::err_str(CalcitErrKind::Syntax, "js-cast is unavailable in the native runtime"),
    TryJsCast => CalcitErr::err_str(CalcitErrKind::Syntax, "try-js-cast is unavailable in the native runtime"),
    TryJs => CalcitErr::err_str(CalcitErrKind::Syntax, "try-js is unavailable in the native runtime"),
    ToJsDict => CalcitErr::err_str(CalcitErrKind::Syntax, "to-js-dict is unavailable in the native runtime"),
    ParseCirruEdnAs => syntax::parse_cirru_edn_as(nodes, scope, file_ns, call_stack),
    TryParseCirruEdnAs => syntax::try_parse_cirru_edn_as(nodes, scope, file_ns, call_stack),
    FormatCirruEdnAs => syntax::format_cirru_edn_as(nodes, scope, file_ns, call_stack),
    TryParseJsonAs => syntax::try_parse_json_as(nodes, scope, file_ns, call_stack),
    FormatJsonAs => syntax::format_json_as(nodes, scope, file_ns, call_stack),
    DecodeMapAs => syntax::decode_map_as(nodes, scope, file_ns, call_stack),
    TryDecodeMapAs => syntax::try_decode_map_as(nodes, scope, file_ns, call_stack),
    EncodeMapAs => syntax::encode_map_as(nodes, scope, file_ns, call_stack),
    AnyBox => syntax::any_box(nodes, scope, file_ns, call_stack),
    AnyDowncast => syntax::any_downcast(nodes, scope, file_ns, call_stack),
    AssertTraits => syntax::assert_traits(nodes, scope, file_ns, call_stack),
    DynBox => syntax::dyn_box(nodes, scope, file_ns, call_stack),
    Match => syntax::syntax_match(nodes, scope, file_ns, call_stack),
    IncludeText => CalcitErr::err_str(
      CalcitErrKind::Syntax,
      "`include-text` is a compile-time special form and must be expanded during preprocessing",
    ),
    IncludeBytes => CalcitErr::err_str(
      CalcitErrKind::Syntax,
      "`include-bytes` is a compile-time special form and must be expanded during preprocessing",
    ),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};

  static TEST_PROC_COUNTER: AtomicUsize = AtomicUsize::new(0);

  fn unique_name(prefix: &str) -> String {
    let id = TEST_PROC_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{id}")
  }

  fn dummy_proc(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    Ok(Calcit::Nil)
  }

  #[test]
  fn registered_proc_stores_tags() {
    let name = unique_name("test-tags-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        tags: proc_tags(["log", "io"]),
        ..RegisteredProcDescriptor::default()
      },
    );

    let descriptor = registered_proc_descriptor(&name).expect("descriptor should exist");
    assert!(descriptor.tags.contains(&EdnTag::new("log")));
    assert!(descriptor.tags.contains(&EdnTag::new("io")));
    assert!(registered_proc_has_tag(&name, &EdnTag::new("log")));
    assert!(descriptor.type_signature.is_none());
    let value = Calcit::Registered(Arc::from(name));
    assert!(crate::runner::preprocess::infer_static_type_from_expr(&value).is_none());
    assert!(crate::runner::preprocess::infer_static_type_from_expr(&Calcit::from(vec![value])).is_none());
  }

  #[test]
  fn registered_proc_default_descriptor_works() {
    let name = unique_name("test-default-registered-proc");
    register_import_proc(&name, dummy_proc);

    let result = call_registered_proc(&name, vec![], &CallStackList::default());
    assert!(result.is_ok());
  }

  #[test]
  fn registered_proc_namespaced_key_works() {
    let name = unique_name("calcit.ffi/test-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        arity_min: 0,
        arity_max: None,
        platforms: vec![RegisteredProcPlatform::Native],
        stability: RegisteredProcStability::Public,
        docs_hint: None,
        callback_last: false,
        ..RegisteredProcDescriptor::default()
      },
    );

    assert!(is_registered_proc(&name));
    let result = call_registered_proc(&name, vec![], &CallStackList::default());
    assert!(result.is_ok());
  }

  #[test]
  fn registered_proc_checks_platform() {
    let name = unique_name("test-platform-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        arity_min: 0,
        arity_max: None,
        platforms: vec![RegisteredProcPlatform::Js],
        stability: RegisteredProcStability::Public,
        docs_hint: Some(Arc::from("Fix: switch to JS runtime or use native alternative.")),
        callback_last: false,
        ..RegisteredProcDescriptor::default()
      },
    );

    let error = call_registered_proc(&name, vec![], &CallStackList::default()).expect_err("expected platform mismatch");
    assert_eq!(error.kind, CalcitErrKind::Type);
  }

  #[test]
  fn registered_proc_checks_arity() {
    let name = unique_name("test-arity-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        arity_min: 2,
        arity_max: Some(2),
        platforms: vec![RegisteredProcPlatform::Native],
        stability: RegisteredProcStability::Public,
        docs_hint: Some(Arc::from("Fix: pass exactly 2 arguments.")),
        callback_last: false,
        ..RegisteredProcDescriptor::default()
      },
    );

    let args = vec![Calcit::Number(1.0)];
    let error = call_registered_proc(&name, args, &CallStackList::default()).expect_err("expected arity mismatch");
    assert_eq!(error.kind, CalcitErrKind::Arity);
  }

  #[test]
  fn registered_proc_checks_callback_last() {
    let name = unique_name("test-callback-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        arity_min: 1,
        arity_max: None,
        platforms: vec![RegisteredProcPlatform::Native],
        stability: RegisteredProcStability::Experimental,
        docs_hint: Some(Arc::from("Fix: place callback function at the last argument.")),
        callback_last: true,
        ..RegisteredProcDescriptor::default()
      },
    );

    let args = vec![Calcit::Number(1.0)];
    let error = call_registered_proc(&name, args, &CallStackList::default()).expect_err("expected callback type mismatch");
    assert_eq!(error.kind, CalcitErrKind::Type);
  }

  #[test]
  fn registered_proc_rejects_duplicate_without_replace() {
    let name = unique_name("test-dup-registered-proc");
    register_import_proc(&name, dummy_proc);

    let panicked = std::panic::catch_unwind(|| {
      register_import_proc_with_descriptor(
        &name,
        dummy_proc,
        RegisteredProcDescriptor {
          arity_min: 0,
          arity_max: None,
          platforms: vec![RegisteredProcPlatform::Native],
          stability: RegisteredProcStability::Public,
          docs_hint: None,
          callback_last: false,
          ..RegisteredProcDescriptor::default()
        },
      );
    });

    assert!(panicked.is_err());
  }

  #[test]
  fn registered_proc_warns_once_for_experimental() {
    let name = unique_name("test-warning-registered-proc");
    register_import_proc_with_descriptor(
      &name,
      dummy_proc,
      RegisteredProcDescriptor {
        arity_min: 0,
        arity_max: None,
        platforms: vec![RegisteredProcPlatform::Native],
        stability: RegisteredProcStability::Experimental,
        docs_hint: None,
        callback_last: false,
        ..RegisteredProcDescriptor::default()
      },
    );

    let _ = call_registered_proc(&name, vec![], &CallStackList::default()).expect("first call should pass");
    let _ = call_registered_proc(&name, vec![], &CallStackList::default()).expect("second call should pass");

    let warned = WARNED_REGISTERED_PROCS.read().expect("read warned proc names");
    assert!(warned.contains(name.as_str()));
  }

  #[test]
  fn js_string_procs_are_rejected_in_native_runtime() {
    for (proc, args) in [
      (CalcitProc::NativeJsStrCheck, vec![Calcit::new_str("abc")]),
      (CalcitProc::NativeJsStrToUpperCase, vec![Calcit::new_str("abc")]),
      (CalcitProc::NativeJsStrToLowerCase, vec![Calcit::new_str("abc")]),
      (
        CalcitProc::NativeJsStrReplace,
        vec![Calcit::new_str("aa"), Calcit::new_str("a"), Calcit::new_str("x")],
      ),
      (
        CalcitProc::NativeJsStrReplaceRegex,
        vec![Calcit::new_str("aa"), Calcit::Nil, Calcit::Nil],
      ),
      (CalcitProc::NativeJsStrCharCodeAt, vec![Calcit::new_str("abc"), Calcit::Number(0.0)]),
      (CalcitProc::NativeJsCallableCheck, vec![Calcit::Nil]),
    ] {
      let err = handle_proc(proc, &args, &CallStackList::default()).expect_err("JS string proc must fail in native runtime");
      assert_eq!(err.kind, CalcitErrKind::Syntax);
      assert!(err.msg.contains("unavailable in the native runtime"), "{err}");
    }
  }
}
