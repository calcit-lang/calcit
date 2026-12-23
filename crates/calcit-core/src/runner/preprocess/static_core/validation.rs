use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;

use super::super::js_ffi::{ffi_metadata_target, trait_is_external_object};
use super::super::{ScopeTypes, is_core_or_replay_ns};
use super::*;
use crate::calcit::{
  self, Calcit, CalcitCallKind, CalcitErr, CalcitErrKind, CalcitFn, CalcitImport, CalcitProc, CalcitSyntax, CalcitTypeAnnotation,
  ImportInfo, MethodKind, NodeLocation, RawCodeType,
};
use crate::call_stack::CallStackList;
use crate::program;
use crate::snapshot::{self, SnapshotTarget};

fn static_core_error(message: String, call_stack: &CallStackList, location: Option<NodeLocation>) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("[Error] {message}"),
    STATIC_CORE_BOUNDARY_ERROR,
    call_stack,
    location,
  )
}

pub(super) fn is_forbidden_core_reflection_or_open_name(name: &str) -> bool {
  CORE_METADATA_INDEX.forbidden_static_core.contains(name) || name == "buf-list?"
}

fn is_runtime_type_predicate_proc(proc: &CalcitProc) -> bool {
  use CalcitProc::*;
  matches!(
    proc,
    ListQuestion
      | TagQuestion
      | SymbolQuestion
      | NilQuestion
      | StringQuestion
      | MapQuestion
      | NumberQuestion
      | BoolQuestion
      | SetQuestion
      | EnumQuestion
      | StructQuestion
      | FnQuestion
  )
}

fn is_forbidden_post_lowering_proc(proc: &CalcitProc) -> Option<&'static str> {
  if is_runtime_type_predicate_proc(proc) {
    // User calls to `list?`, `nil?`, etc. are already rejected at preprocess time via `check_proc_reference`
    // and `check_resolved_reference`; lowered `defunion`/`Option` `match` branches emit these predicates internally.
    return None;
  }
  is_forbidden_proc(proc)
}

fn is_forbidden_proc(proc: &CalcitProc) -> Option<&'static str> {
  use CalcitProc::*;
  match proc {
    NativeJsStrCheck
    | NativeJsStrToUpperCase
    | NativeJsStrToLowerCase
    | NativeJsStrReplace
    | NativeJsStrReplaceRegex
    | NativeJsStrCharCodeAt => {
      Some("JS-FFI string primitive (move JS string interop into a `:target :browser`/`:node` typed FFI adapter)")
    }
    NativeJsCallableCheck => {
      Some("JS-FFI callable primitive (move JS callable validation into a `:target :browser`/`:node` typed FFI adapter)")
    }
    _ if is_runtime_type_predicate_proc(proc) => Some("runtime reflection or dynamic structure primitive"),
    TypeOf
    | NativeInspectType
    | NativeGetDefDoc
    | NativeGetDefSchema
    | NativeEnumValidate
    | RegisterCalcitBuiltinImpls
    | NativeListQ
    | NativeDataToCode
    | NativeExtractCodeIntoEdn
    | NativeCirruType
    | NativeCirruNth
    | NativeCirruQuoteToList
    | NativeCirruQuoteLeafText
    | NativeResetGenSymIndex => Some("runtime reflection or dynamic structure primitive"),
    NativeStructFromMap | NativeStructExtendAs => {
      Some("dynamic struct construction primitive (use a nominal `defstruct` direct constructor or `try-decode-map-as`)")
    }
    NativeStructTryToMap => {
      Some("checked wire-struct map extractor (isolate inside `(:open :decode)` or replace with closed nominal decoding)")
    }
    NativeLooseStruct => Some(
      "legacy anonymous loose struct constructor `?{}` / `%{} _` (define a nominal `defstruct` and use direct constructor syntax, e.g. `Point :x 1`)",
    ),
    NativeEnum => Some(
      "legacy anonymous untyped enum constructor `::` (define a nominal `defenum` and use direct constructor syntax, e.g. `Result :ok value`)",
    ),
    TurnTag | TurnSymbol => Some("dynamic runtime interning primitive (use literal tags/symbols)"),
    ParseCirru | NativeTryParseCirru | ParseCirruList | NativeTryParseCirruList => {
      Some("open Dynamic parser (use closed `edn:parse`, `json:parse`, `try-parse-cirru-edn-as`, or `try-decode-map-as`)")
    }
    NativeGetOs
    | NativeGetCalcitBackend
    | FormatToCirru
    | FormatCirru
    | FormatCirruOneLiner
    | ReadFile
    | ReadDir
    | GetEnv
    | GetArgs
    | NativeCwd
    | NativeEnvMap
    | NativeStdinTty
    | NativeStdoutTty
    | NativeReadStdinLine
    | MonotonicTimeMs
    | UnixTimeMs
    | NativeWaitMs
    | NativeSecureRandomBytes
    | NativeFsReadText
    | NativeFsReadBytes
    | NativeFsExists
    | NativeReadStdinText
    | NativeFsReadDir
    | NativeFsWriteText
    | NativeFsWriteBytes
    | NativeFsCreateDirAll
    | NativeFsRemoveFile
    | NativeFsRename
    | WriteFile => Some("host-specific or non-portable runtime primitive"),
    _ => None,
  }
}

fn is_js_backed_import(import: &CalcitImport) -> bool {
  matches!(import.info.as_ref(), ImportInfo::JsDefault { .. })
    || import.ns.starts_with(['|', '"'])
    || program::lookup_def_ffi(import.ns.as_ref(), import.def.as_ref()).is_some_and(|ffi| {
      ffi_metadata_is_js(&ffi) || matches!(ffi_metadata_target(&ffi), Some(SnapshotTarget::Browser | SnapshotTarget::Node))
    })
}

fn forbidden_core_import_message(import: &CalcitImport, file_ns: &str, def_name: &str) -> String {
  match import.def.as_ref() {
    "%{}" | "?{}" => format!(
      "`{}/{}` is a legacy dynamic struct constructor and is not portable in Static Core `{file_ns}/{def_name}`; define a nominal `defstruct` and use direct constructor syntax (e.g. `Point :x 1`)",
      import.ns, import.def
    ),
    "::" | "%::" => format!(
      "`{}/{}` is a legacy dynamic enum constructor and is not portable in Static Core `{file_ns}/{def_name}`; define a nominal `defenum` and use direct constructor syntax (e.g. `Result :ok value`)",
      import.ns, import.def
    ),
    def if core_builtin_layer(def) == Some(ApiLayer::JsFfiBoundary) => format!(
      "`{}/{}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using typed `:ffi` external-object traits or `calcit.js/*`",
      import.ns, import.def
    ),
    _ => format!(
      "`{}/{}` is not portable Static Core in `{file_ns}/{def_name}`; replace host FFI, runtime reflection, or open Dynamic decoders with closed nominal types",
      import.ns, import.def
    ),
  }
}

fn is_forbidden_core_import(import: &CalcitImport) -> bool {
  import.ns.as_ref() == calcit::CORE_NS
    && (is_forbidden_core_reflection_or_open_name(import.def.as_ref())
      || matches!(
        core_builtin_layer(import.def.as_ref()),
        Some(ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary)
      ))
}

fn forbidden_static_core_value_message(expr: &Calcit, file_ns: &str, def_name: &str, post_lowering: bool) -> Option<String> {
  match expr {
    Calcit::RawCode(RawCodeType::Js, name) => Some(format!(
      "raw JavaScript global `js/{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"
    )),
    Calcit::Registered(name)
      if matches!(
        name.as_ref(),
        "&call-dylib-edn" | "&call-dylib-edn-fn" | "&try-call-dylib-edn" | "&try-call-dylib-edn-fn"
      ) =>
    {
      Some(format!(
        "native dylib FFI `{name}` belongs to Native FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`"
      ))
    }
    Calcit::Proc(proc) => {
      let reason = if post_lowering {
        is_forbidden_post_lowering_proc(proc)
      } else {
        is_forbidden_proc(proc)
      };
      reason.map(|reason| format!("`{proc}` is a {reason} and is not allowed in Static Core `{file_ns}/{def_name}`"))
    }
    Calcit::Struct(struct_def) => struct_def
      .struct_ref
      .definition_ref
      .as_deref()
      .and_then(classify_type_ref_name)
      .map(|layer| {
        let label = if post_lowering {
          struct_def.name().ref_str()
        } else {
          struct_def
            .struct_ref
            .definition_ref
            .as_deref()
            .unwrap_or_else(|| struct_def.name().ref_str())
        };
        format!(
          "host boundary struct `{label}` ({}) is not allowed in Static Core `{file_ns}/{def_name}`",
          layer.as_str()
        )
      }),
    Calcit::Import(import) if is_js_backed_import(import) => Some(format!(
      "JS-backed import `{}/{}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`",
      import.ns, import.def
    )),
    Calcit::Import(import) if is_forbidden_core_import(import) => Some(forbidden_core_import_message(import, file_ns, def_name)),
    _ => None,
  }
}

/// Reject forbidden JS, Native, or runtime reflection symbol references during `--static-core` preprocessing.
pub(in super::super) fn check_resolved_reference(
  resolved: &Calcit,
  origin_ns: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  // Ignore synthetic references created inside core macro bodies (`assert=`, `defstruct`, etc.);
  // user-written calls keep the caller's namespace as `origin_ns`.
  if origin_ns == calcit::CORE_NS {
    return Ok(());
  }
  if let Some(message) = forbidden_static_core_value_message(resolved, file_ns, def_name, false) {
    return Err(static_core_error(message, call_stack, location));
  }
  Ok(())
}

/// Reject forbidden builtin procs during `--static-core` preprocessing of user-written references.
pub(in super::super) fn check_proc_reference(
  proc: CalcitProc,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  if let Some(reason) = is_forbidden_proc(&proc) {
    return Err(static_core_error(
      format!("`{proc}` is a {reason} and is not allowed in Static Core `{file_ns}/{def_name}`"),
      call_stack,
      location,
    ));
  }
  Ok(())
}

/// Reject unlowered JS syntax procs (`aget`, `js-array`, `to-js-data`, etc.) under `--static-core`.
pub(in super::super) fn check_js_syntax_proc(
  name: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "JavaScript interop form `{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using `calcit.js/{name}` or typed `:ffi` external-object traits"
    ),
    call_stack,
    location,
  ))
}

/// Reject `unsafe-coerce` written outside `calcit.core` macros under `--static-core`.
pub(in super::super) fn check_unsafe_coerce(
  head_ns: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) || head_ns == calcit::CORE_NS {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "`unsafe-coerce` is forbidden in Static Core `{file_ns}/{def_name}`; prove nominal types statically or decode at an explicit boundary"
    ),
    call_stack,
    location,
  ))
}

/// Reject `js-cast` and JS native/external method syntax under `--static-core`.
pub(in super::super) fn check_js_ffi_operation(
  operation: &str,
  file_ns: &str,
  def_name: &str,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  Err(static_core_error(
    format!(
      "{operation} belongs to JS-FFI boundary and is not allowed in Static Core `{file_ns}/{def_name}`; move host interop into a `:target :browser`/`:node` adapter using typed `:ffi` external-object traits"
    ),
    call_stack,
    location,
  ))
}

pub(crate) fn find_non_static_core_type_reason(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> Option<String> {
  match scan_type_boundary(annotation, visited, &mut |hit| {
    let reason = match hit {
      TypeBoundaryHit::OpenFamily(family) => format!("open family type `{family}`"),
      TypeBoundaryHit::Dynamic => "unproven `Dynamic`".to_owned(),
      TypeBoundaryHit::Nil => "legacy `Nil` type; use `Option<T>` or `Unit`".to_owned(),
      TypeBoundaryHit::DynFn => "open family type `AnyFn` / bare `Fn`".to_owned(),
      TypeBoundaryHit::AnyStructCustom => "open family type `AnyStruct` / bare `Struct`".to_owned(),
      TypeBoundaryHit::JsObject => "JS host handle `JsObject`".to_owned(),
      TypeBoundaryHit::NullableJsHost => "JS nullable host type `JsNullish`".to_owned(),
      TypeBoundaryHit::JsPromiseHost => "JS promise host type `JsPromise`".to_owned(),
      TypeBoundaryHit::FfiResource => "native host handle `FfiResource`".to_owned(),
      TypeBoundaryHit::JsFfiFeature => "JS-FFI capability feature `:js-ffi`".to_owned(),
      TypeBoundaryHit::OpenReason(reason) => format!("open boundary reason `(:open {})`", reason.as_str()),
      TypeBoundaryHit::HostBoundaryType { name, layer } => format!("host boundary type `{name}` ({})", layer.as_str()),
      TypeBoundaryHit::ExternalObjectTrait(label) => format!("external-object host trait `{label}`"),
      TypeBoundaryHit::HostBoundaryTrait { label, layer } => format!("host boundary trait `{label}` ({})", layer.as_str()),
      TypeBoundaryHit::WeakTypeRefToken => return ControlFlow::Continue(()),
    };
    ControlFlow::Break(reason)
  }) {
    ControlFlow::Break(reason) => Some(reason),
    ControlFlow::Continue(()) => None,
  }
}

pub(super) fn is_nominal_type_declaration(source: &Calcit, resolved: &Calcit) -> bool {
  if matches!(
    resolved,
    Calcit::StructDef(_) | Calcit::EnumDef(_) | Calcit::UnionDef(_) | Calcit::Trait(_) | Calcit::Impl(_)
  ) {
    return true;
  }
  if let Calcit::List(items) = resolved
    && matches!(
      items.first(),
      Some(Calcit::Proc(
        CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeTraitNew
          | CalcitProc::NativeImplNew
          | CalcitProc::NativeStructImplTraits
          | CalcitProc::NativeEnumImplTraits
      ))
    )
  {
    return true;
  }
  if let Calcit::List(items) = source
    && matches!(
      items.first(),
      Some(Calcit::Symbol { sym, .. })
        if matches!(sym.as_ref(), "defstruct" | "defenum" | "defunion" | "deftrait" | "defimpl" | "deftype")
    )
  {
    return true;
  }
  if let Calcit::List(items) = source
    && items.len() >= 3
    && matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
    && let Some(Calcit::List(inner)) = items.get(2)
    && matches!(
      inner.first(),
      Some(Calcit::Symbol { sym, .. })
        if matches!(sym.as_ref(), "defstruct" | "defenum" | "defunion" | "deftrait" | "defimpl" | "deftype")
    )
  {
    return true;
  }
  false
}

pub(super) fn is_deftype_source(source: &Calcit) -> bool {
  match source {
    Calcit::List(items) => {
      matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")
        || (items.len() >= 3
          && matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
          && matches!(items.get(2), Some(Calcit::List(inner)) if matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftype")))
    }
    _ => false,
  }
}

pub(super) fn is_quoted_leaf(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(items) if items.len() == 2 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && !matches!(items.get(1), Some(Calcit::List(_)))
  )
}

fn find_non_static_core_runtime_construct_in_body(exprs: &[Calcit], ns: &str, def: &str) -> Option<(String, Option<NodeLocation>)> {
  let last_non_hint_idx = exprs.iter().rposition(|expr| {
    !matches!(
      expr,
      Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
    )
  });
  for (idx, expr) in exprs.iter().enumerate() {
    let is_last = Some(idx) == last_non_hint_idx;
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if let Some(found) = find_non_static_core_runtime_construct(expr, ns, def) {
      return Some(found);
    }
  }
  None
}

pub(super) fn find_non_static_core_fn_reason(
  info: &CalcitFn,
  ns: &str,
  def: &str,
  location: Option<NodeLocation>,
) -> Option<(String, Option<NodeLocation>)> {
  for arg_ty in &info.arg_types {
    let resolved_arg = super::super::resolve_namespace_type_refs_for_body(arg_ty.clone(), ns);
    if let Some(reason) = find_non_static_core_type_reason(resolved_arg.as_ref(), &mut HashSet::new()) {
      return Some((
        format!("function `{}` parameter in Static Core `{ns}/{def}` uses {reason}", info.name),
        location,
      ));
    }
  }
  if let Some(rest_ty) = info.rest_type.as_ref() {
    let resolved_rest = super::super::resolve_namespace_type_refs_for_body(rest_ty.clone(), ns);
    if let Some(reason) = find_non_static_core_type_reason(resolved_rest.as_ref(), &mut HashSet::new()) {
      return Some((
        format!("function `{}` rest parameter in Static Core `{ns}/{def}` uses {reason}", info.name),
        location,
      ));
    }
  }
  let resolved_ret = super::super::resolve_namespace_type_refs_for_body(info.return_type.clone(), ns);
  if let Some(reason) = find_non_static_core_type_reason(resolved_ret.as_ref(), &mut HashSet::new()) {
    return Some((
      format!("function `{}` return type in Static Core `{ns}/{def}` uses {reason}", info.name),
      location,
    ));
  }
  find_non_static_core_runtime_construct_in_body(&info.body, ns, def)
}

fn check_type_annotation_form(type_form: &Calcit, ns: &str, def: &str, context: &str) -> Option<(String, Option<NodeLocation>)> {
  let parsed = super::super::resolve_namespace_type_refs_for_body(
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]),
    ns,
  );
  find_non_static_core_type_reason(parsed.as_ref(), &mut HashSet::new()).map(|reason| {
    (
      format!("{context} in Static Core `{ns}/{def}` uses {reason}"),
      type_form.get_location(),
    )
  })
}

fn find_non_static_core_runtime_construct(expr: &Calcit, ns: &str, def: &str) -> Option<(String, Option<NodeLocation>)> {
  match expr {
    Calcit::Nil => Some((
      format!("bare `nil` literal is not allowed in Static Core `{ns}/{def}`; use `Option :none` (`None`) or `&unit` (`Unit`)"),
      None,
    )),
    Calcit::Syntax(CalcitSyntax::Try, _) => Some((
      format!(
        "`try` is not portable in Static Core `{ns}/{def}`; return `Result<T, E>` with `let?` / `match` for recoverable errors (or use `:expect-trap` for trap tests)"
      ),
      expr.get_location(),
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::JsCast | CalcitSyntax::TryJsCast | CalcitSyntax::TryJs | CalcitSyntax::ToJsDict), _) => Some((
      format!("`{syn}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(CalcitSyntax::DefWasmImport | CalcitSyntax::DefWasmExport, _) => Some((
      format!("WASI host boundary declaration is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Macroexpand | CalcitSyntax::Macroexpand1 | CalcitSyntax::MacroexpandAll), _) => Some((
      format!("runtime/macro reflection `{syn}` is not portable in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Quote | CalcitSyntax::Quasiquote), _) => Some((
      format!("uneliminated runtime `{syn}` syntax value is not portable in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::RawCode(RawCodeType::Js, _) | Calcit::Registered(_) | Calcit::Proc(_) | Calcit::Struct(_) | Calcit::Import(_) => {
      forbidden_static_core_value_message(expr, ns, def, true).map(|msg| (msg, expr.get_location()))
    }
    Calcit::Method(
      name,
      MethodKind::InvokeNative
      | MethodKind::InvokeNativeOptional
      | MethodKind::ExternalAccess(_)
      | MethodKind::ExternalGet(_)
      | MethodKind::ExternalSet(_)
      | MethodKind::ExternalInvoke(_)
      | MethodKind::Access
      | MethodKind::AccessOptional,
    ) => Some((
      format!("JavaScript host method/property `{name}` belongs to JS-FFI boundary and is not allowed in Static Core `{ns}/{def}`"),
      expr.get_location(),
    )),
    Calcit::Fn { info, .. } => find_non_static_core_fn_reason(info, ns, def, expr.get_location()),
    Calcit::Thunk(thunk) => find_non_static_core_runtime_construct(thunk.get_code(), ns, def),
    Calcit::Recur(items) => items.iter().find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
    Calcit::List(list) => {
      if matches!(list.call_kind(), CalcitCallKind::LoweredUnionPredicate) {
        return list
          .iter()
          .skip(1)
          .find_map(|item| find_non_static_core_runtime_construct(item, ns, def));
      }
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::HintFn, _)) => {
          if let CalcitCallKind::TypedFnHint(signature, _) = list.call_kind() {
            let fn_type = super::super::resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(signature.clone())), ns);
            return find_non_static_core_type_reason(fn_type.as_ref(), &mut HashSet::new())
              .map(|reason| (format!("`hint-fn` in Static Core `{ns}/{def}` uses {reason}"), expr.get_location()));
          }
          if let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(expr) {
            let fn_type = super::super::resolve_namespace_type_refs_for_body(parsed, ns);
            return find_non_static_core_type_reason(fn_type.as_ref(), &mut HashSet::new())
              .map(|reason| (format!("`hint-fn` in Static Core `{ns}/{def}` uses {reason}"), expr.get_location()));
          }
          let schema = match items.get(1) {
            Some(form) if items.len() == 2 => form,
            _ => return None,
          };
          check_type_annotation_form(schema, ns, def, "`hint-fn`")
        }
        Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::Defn, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          find_non_static_core_runtime_construct_in_body(&body, ns, def)
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          if let Calcit::List(binding) = items[1]
            && binding.len() == 2
            && let Some(rhs) = binding.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(rhs, ns, def)
          {
            return Some(found);
          }
          let body: Vec<Calcit> = items[2..].iter().map(|it| (*it).clone()).collect();
          find_non_static_core_runtime_construct_in_body(&body, ns, def)
        }
        Some(Calcit::Syntax(
          syn @ (CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::FormatCirruEdnAs
          | CalcitSyntax::TryParseJsonAs
          | CalcitSyntax::FormatJsonAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast),
          _,
        )) => {
          if let Some(value) = items.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(value, ns, def)
          {
            return Some(found);
          }
          if !matches!(syn, CalcitSyntax::AssertTraits)
            && let Some(type_form) = items.get(2)
          {
            return check_type_annotation_form(type_form, ns, def, &format!("`{syn}` target type"));
          }
          None
        }
        Some(Calcit::Syntax(CalcitSyntax::AnyBox, _)) => items
          .get(1)
          .and_then(|value| find_non_static_core_runtime_construct(value, ns, def)),
        Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, head_ns)) => {
          if head_ns.as_ref() != calcit::CORE_NS {
            return Some((
              format!("`unsafe-coerce` is forbidden in Static Core `{ns}/{def}`"),
              expr.get_location(),
            ));
          }
          items
            .get(1)
            .and_then(|value| find_non_static_core_runtime_construct(value, ns, def))
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && let Some(found) = find_non_static_core_runtime_construct(scrutinee, ns, def)
          {
            return Some(found);
          }
          let check_branch = |branch: &Calcit| -> Option<(String, Option<NodeLocation>)> {
            if let Calcit::List(parts) = branch
              && parts.len() >= 2
            {
              let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
              find_non_static_core_runtime_construct_in_body(&body, ns, def)
            } else {
              find_non_static_core_runtime_construct(branch, ns, def)
            }
          };
          if items.len() == 4
            && matches!(items.get(2), Some(Calcit::EnumDef(_)))
            && let Some(Calcit::List(branches)) = items.get(3)
          {
            // Unused variant / wildcard slots in lowered indexed `match` tables hold `Calcit::Nil` sentinels.
            return branches.iter().filter(|b| !matches!(b, Calcit::Nil)).find_map(check_branch);
          }
          items.iter().skip(2).copied().find_map(check_branch)
        }
        Some(Calcit::Proc(CalcitProc::FormatToLisp)) | Some(Calcit::Import(_))
          if matches!(items.first(), Some(Calcit::Proc(CalcitProc::FormatToLisp)))
            || matches!(
              items.first(),
              Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "format-to-lisp"
            ) =>
        {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          Some((
            format!("runtime `format-to-lisp` without a static quote is not portable in Static Core `{ns}/{def}`"),
            expr.get_location(),
          ))
        }
        Some(Calcit::Proc(CalcitProc::NativeStruct)) => {
          let has_static_struct_def = matches!(items.get(1), Some(Calcit::StructDef(_) | Calcit::Import(_)))
            || matches!(
              items.get(1),
              Some(Calcit::Local(loc)) if matches!(loc.type_info.as_ref(), CalcitTypeAnnotation::StructDef(_))
            );
          if !has_static_struct_def {
            return Some((
              format!(
                "dynamic struct constructor `%{{}}` / `&%{{}}` without a statically resolved nominal `defstruct` is not portable in Static Core `{ns}/{def}`; use a direct nominal constructor (e.g. `Point :x 1`)"
              ),
              expr.get_location(),
            ));
          }
          items[1..]
            .iter()
            .find_map(|item| find_non_static_core_runtime_construct(item, ns, def))
        }
        Some(Calcit::Proc(
          CalcitProc::NativeStructNew
          | CalcitProc::NativeEnumNew
          | CalcitProc::NativeUnionNew
          | CalcitProc::NativeTraitNew
          | CalcitProc::NativeImplNew
          | CalcitProc::NativeStructImplTraits
          | CalcitProc::NativeEnumImplTraits,
        )) => None,
        _ => items
          .into_iter()
          .find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_non_static_core_runtime_construct(k, ns, def).or_else(|| find_non_static_core_runtime_construct(v, ns, def))
    }),
    Calcit::Set(set) => set.iter().find_map(|item| find_non_static_core_runtime_construct(item, ns, def)),
    _ => None,
  }
}

fn validate_nominal_definition_types(ns: &str, def: &str, resolved: &Calcit, call_stack: &CallStackList) -> Result<(), CalcitErr> {
  let mut visited = HashSet::new();
  let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  if let Some(reason) = find_non_static_core_type_reason(&self_ref, &mut visited) {
    return Err(static_core_error(
      format!("nominal definition `{ns}/{def}` uses {reason}, which is not portable Static Core"),
      call_stack,
      Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
    ));
  }
  match resolved {
    Calcit::StructDef(struct_def) => {
      for field in struct_def.field_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(field.as_ref(), &mut HashSet::new()) {
          return Err(static_core_error(
            format!("struct `{ns}/{def}` field uses {reason}, which is not portable Static Core"),
            call_stack,
            Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
          ));
        }
      }
    }
    Calcit::EnumDef(enum_def) => {
      for variant in enum_def.variants().iter() {
        for payload in variant.payload_types().iter() {
          if let Some(reason) = find_non_static_core_type_reason(payload.as_ref(), &mut HashSet::new()) {
            return Err(static_core_error(
              format!("enum `{ns}/{def}` variant uses {reason}, which is not portable Static Core"),
              call_stack,
              Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
            ));
          }
        }
      }
    }
    Calcit::UnionDef(union_def) => {
      if let Ok(members) = union_def.checked_members() {
        for member in members {
          if let Some(reason) = find_non_static_core_type_reason(member.annotation.as_ref(), &mut HashSet::new()) {
            return Err(static_core_error(
              format!("union `{ns}/{def}` member uses {reason}, which is not portable Static Core"),
              call_stack,
              Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
            ));
          }
        }
      }
    }
    Calcit::Trait(trait_def) => {
      if trait_is_external_object(trait_def.as_ref()) {
        return Err(static_core_error(
          format!("external-object host trait `{ns}/{def}` belongs to JS-FFI boundary and is not portable Static Core"),
          call_stack,
          Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
        ));
      }
      for method_ty in trait_def.method_types.iter() {
        if let Some(reason) = find_non_static_core_type_reason(method_ty.as_ref(), &mut HashSet::new()) {
          return Err(static_core_error(
            format!("trait `{ns}/{def}` method uses {reason}, which is not portable Static Core"),
            call_stack,
            Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]))),
          ));
        }
      }
      for default_fn in trait_def.defaults.iter().flatten() {
        if let Some((msg, loc)) = find_non_static_core_fn_reason(default_fn, ns, def, None) {
          return Err(static_core_error(msg, call_stack, loc));
        }
      }
    }
    Calcit::Impl(impl_def) => {
      for val in impl_def.values.iter() {
        if let Some((msg, loc)) = find_non_static_core_runtime_construct(val, ns, def) {
          return Err(static_core_error(msg, call_stack, loc));
        }
      }
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeImplNew))) => {
      for item in items.iter().skip(1) {
        if let Calcit::List(pair) = item {
          for member in pair.iter() {
            if matches!(member, Calcit::Fn { .. })
              && let Some((msg, loc)) = find_non_static_core_runtime_construct(member, ns, def)
            {
              return Err(static_core_error(msg, call_stack, loc));
            }
          }
        }
      }
    }
    _ => {}
  }
  Ok(())
}

/// Validate one preprocessed definition against Static Portable Core constraints.
pub(in super::super) fn validate_definition(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  _scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !static_core_mode() || is_core_or_replay_ns(ns) {
    return Ok(());
  }
  let def_location = Some(NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])));

  // 1. Definition-level FFI metadata is host-coupled and forbidden in portable Static Core.
  if let Some(ffi) = program::lookup_def_ffi(ns, def) {
    if let Some(target) = ffi_metadata_target(&ffi) {
      return Err(static_core_error(
        format!(
          "`{ns}/{def}` declares host `:ffi :target :{}`; move host-bound bindings out of the Static Core namespace",
          target.as_str()
        ),
        call_stack,
        def_location,
      ));
    }
    if ffi_metadata_is_js(&ffi) {
      return Err(static_core_error(
        format!("`{ns}/{def}` declares JS-FFI metadata and cannot reside in portable Static Core"),
        call_stack,
        def_location,
      ));
    }
  }

  // 2. Reject WASI host import/export forms explicitly.
  if matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "defwasm-import" | "defwasm-export"))
  ) {
    return Err(static_core_error(
      format!("`{ns}/{def}` uses WASI host boundary syntax (`defwasm-import`/`defwasm-export`), which is not allowed in Static Core"),
      call_stack,
      def_location,
    ));
  }

  let raw_schema = program::lookup_def_schema(ns, def);
  let schema_missing = snapshot::schema_annotation_is_missing(&raw_schema);
  let declared_schema = if schema_missing {
    raw_schema
  } else {
    super::super::resolve_namespace_type_refs_for_body(raw_schema, ns)
  };
  let is_macro = matches!(
    source,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  if is_macro {
    if let CalcitTypeAnnotation::Fn(signature) = declared_schema.as_ref()
      && signature.features.iter().any(|tag| tag.ref_str() == "js-ffi")
    {
      return Err(static_core_error(
        format!("macro `{ns}/{def}` declares `:js-ffi`, which is not allowed in Static Core"),
        call_stack,
        def_location,
      ));
    }
    return Ok(());
  }

  // 3. Check nominal declarations (`defstruct`, `defenum`, `defunion`, `deftrait`, `defimpl`, `deftype`).
  if is_deftype_source(source) {
    if let Calcit::List(items) = resolved
      && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      && let Some(type_form) = items.get(1)
      && let Some((msg, loc)) = check_type_annotation_form(type_form, ns, def, "`deftype` alias")
    {
      return Err(static_core_error(msg, call_stack, loc.or(def_location)));
    }
    return Ok(());
  }
  if is_nominal_type_declaration(source, resolved) {
    return validate_nominal_definition_types(ns, def, resolved, call_stack);
  }

  // 4. Reject unproven Dynamic, open family types, `:js-ffi`, and host handles in definition schemas.
  if !snapshot::schema_annotation_is_missing(&declared_schema) {
    if let Some(reason) = find_non_static_core_type_reason(declared_schema.as_ref(), &mut HashSet::new()) {
      return Err(static_core_error(
        format!("`{ns}/{def}` schema uses {reason}, which is not allowed in portable Static Core"),
        call_stack,
        def_location,
      ));
    }
  } else {
    if is_defref_source(source) {
      return Err(static_core_error(
        format!(
          "unannotated `defref` `{ns}/{def}` falls back to `Dynamic` without an explicit `:schema`; add `:schema $ quote $ Ref <ClosedType>`"
        ),
        call_stack,
        def_location,
      ));
    }
    let inferred = super::super::infer_static_type_from_expr(resolved).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    if let Some(reason) = find_non_static_core_type_reason(inferred.as_ref(), &mut HashSet::new()) {
      return Err(static_core_error(
        format!(
          "`{ns}/{def}` has inferred type `{}` containing {reason}; add a closed Static Core schema",
          inferred.to_brief_string()
        ),
        call_stack,
        def_location,
      ));
    }
  }

  // 5. Walk the lowered expression tree for remaining host boundaries, runtime reflection, or uneliminated quote/eval/try.
  if let Some((msg, loc)) = find_non_static_core_runtime_construct(resolved, ns, def) {
    return Err(static_core_error(msg, call_stack, loc.or(def_location)));
  }

  Ok(())
}
