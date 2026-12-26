use crate::{
  builtins,
  calcit::{self, Calcit, CalcitErr, CalcitErrKind, CalcitImpl, CalcitTrait, data_shape::program_registry_generation},
  call_stack::CallStackList,
  runner,
};

use cirru_edn::EdnTag;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use super::traits::trait_requires_error;
use super::type_of;

#[derive(Clone, Copy)]
#[repr(usize)]
enum BuiltinImplGroup {
  Enum = 0,
  Struct = 1,
  List = 2,
  Map = 3,
  Number = 4,
  String = 5,
  Set = 6,
  Fn = 7,
  CirruQuote = 8,
  AnyBox = 9,
  Scalar = 10,
  TextScalar = 11,
  Ref = 12,
  Buffer = 13,
  BufList = 14,
  Def = 15,
}

impl BuiltinImplGroup {
  const COUNT: usize = 16;

  const fn symbol_name(self) -> &'static str {
    match self {
      Self::Enum => "&core-enum-impls",
      Self::Struct => "&core-struct-impls",
      Self::List => "&core-list-impls",
      Self::Map => "&core-map-impls",
      Self::Number => "&core-number-impls",
      Self::String => "&core-string-impls",
      Self::Set => "&core-set-impls",
      Self::Fn => "&core-fn-impls",
      Self::CirruQuote => "&core-cirru-quote-impls",
      Self::AnyBox => "&core-any-box-impls",
      Self::Scalar => "&core-scalar-impls",
      Self::TextScalar => "&core-text-scalar-impls",
      Self::Ref => "&core-ref-impls",
      Self::Buffer => "&core-buffer-impls",
      Self::BufList => "&core-buf-list-impls",
      Self::Def => "&core-def-impls",
    }
  }
}

struct CachedBuiltinImplTable {
  impls: Arc<[Arc<CalcitImpl>]>,
  methods: HashMap<Box<str>, Calcit, foldhash::fast::FixedState>,
}

struct LocalBuiltinMethodCache {
  generation: usize,
  tables: [Option<CachedBuiltinImplTable>; BuiltinImplGroup::COUNT],
}

impl Default for LocalBuiltinMethodCache {
  fn default() -> Self {
    Self {
      generation: 0,
      tables: std::array::from_fn(|_| None),
    }
  }
}

thread_local! {
  static BUILTIN_METHOD_CACHE: RefCell<LocalBuiltinMethodCache> = RefCell::new(LocalBuiltinMethodCache::default());
}

fn dispatch_builtin_group_method(
  group: BuiltinImplGroup,
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let generation = program_registry_generation();
  let cached = BUILTIN_METHOD_CACHE.with(|cell| {
    let cache = cell.borrow();
    if cache.generation != generation {
      return None;
    }
    cache.tables[group as usize].as_ref().map(|table| match table.methods.get(name) {
      Some(callable) => Ok(callable.clone()),
      None => Err(table.impls.clone()),
    })
  });

  if let Some(hit) = cached {
    return match hit {
      Ok(callable) => invoke_method_callable(&callable, method_args, call_stack),
      Err(impls) => method_call_impls(&impls, v0, name, method_args, call_stack, false),
    };
  }

  let impls_value = runner::evaluate_symbol_from_program(group.symbol_name(), calcit::CORE_NS, None, call_stack)?;
  let impls_vec = collect_impls_from_value(&impls_value, call_stack)?;
  if impls_vec.is_empty() {
    return method_call_impls(&impls_vec, v0, name, method_args, call_stack, false);
  }

  // Builtin impl lists are first-wins in priority order.
  let mut methods = HashMap::with_hasher(foldhash::fast::FixedState::default());
  for imp in &impls_vec {
    for (field, val) in imp.fields().iter().zip(imp.values.iter()) {
      methods.entry(Box::<str>::from(field.ref_str())).or_insert_with(|| val.clone());
    }
  }
  let callable_opt = methods.get(name).cloned();
  let impls_arc: Arc<[Arc<CalcitImpl>]> = Arc::from(impls_vec);
  let post_gen = program_registry_generation();
  BUILTIN_METHOD_CACHE.with(|cell| {
    let mut cache = cell.borrow_mut();
    if cache.generation != post_gen {
      cache.generation = post_gen;
      cache.tables = std::array::from_fn(|_| None);
    }
    cache.tables[group as usize] = Some(CachedBuiltinImplTable {
      impls: impls_arc.clone(),
      methods,
    });
  });

  match callable_opt {
    Some(callable) => invoke_method_callable(&callable, method_args, call_stack),
    None => method_call_impls(&impls_arc, v0, name, method_args, call_stack, false),
  }
}

pub(crate) fn trace_dyn_method_enabled() -> bool {
  static ENABLED: OnceLock<bool> = OnceLock::new();
  *ENABLED.get_or_init(|| std::env::var_os("CALCIT_TRACE_DYN_METHOD").is_some_and(|v| v == "1"))
}

pub fn invoke_method(name: &str, method_args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  invoke_method_with_warning(name, method_args, call_stack, true)
}

pub(crate) fn invoke_method_with_warning(
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
  warn_dynamic: bool,
) -> Result<Calcit, CalcitErr> {
  if method_args.is_empty() {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Arity,
      format!("invoke-method expected an operand, but received none: {method_args:?}"),
      call_stack,
    ));
  }
  let v0 = &method_args[0];
  if warn_dynamic && trace_dyn_method_enabled() {
    let value_type = type_of(std::slice::from_ref(v0))
      .map(|t| t.lisp_str())
      .unwrap_or_else(|_| "<unknown>".to_string());
    eprintln!(
      "[warn-dyn-method] runtime invoke-method lookup for .{name} on {value_type} {v0}",
      v0 = v0.lisp_str()
    );
  }
  use Calcit::*;
  match v0 {
    // User-defined values: multiple user candidates with the same method name are ambiguous.
    Enum(enum_value) => {
      let user_impls = enum_value.impls();
      let has_user_method = user_impls.iter().any(|imp| imp.get(name).is_some());
      if has_user_method {
        method_call_impls(user_impls, v0, name, method_args, call_stack, true)
      } else {
        dispatch_builtin_group_method(BuiltinImplGroup::Enum, v0, name, method_args, call_stack)
      }
    }
    Struct(struct_value) => {
      let user_impls = &struct_value.struct_ref.impls;
      let has_user_method = user_impls.iter().any(|imp| imp.get(name).is_some());
      if has_user_method {
        method_call_impls(user_impls, v0, name, method_args, call_stack, true)
      } else {
        dispatch_builtin_group_method(BuiltinImplGroup::Struct, v0, name, method_args, call_stack)
      }
    }

    // builtin values should already be preprocessed
    List(..) => dispatch_builtin_group_method(BuiltinImplGroup::List, v0, name, method_args, call_stack),
    Map(..) => dispatch_builtin_group_method(BuiltinImplGroup::Map, v0, name, method_args, call_stack),
    Number(..) => dispatch_builtin_group_method(BuiltinImplGroup::Number, v0, name, method_args, call_stack),
    Str(..) => dispatch_builtin_group_method(BuiltinImplGroup::String, v0, name, method_args, call_stack),
    Set(..) => dispatch_builtin_group_method(BuiltinImplGroup::Set, v0, name, method_args, call_stack),
    Fn { .. } | Proc(..) => dispatch_builtin_group_method(BuiltinImplGroup::Fn, v0, name, method_args, call_stack),
    CirruQuote(..) => dispatch_builtin_group_method(BuiltinImplGroup::CirruQuote, v0, name, method_args, call_stack),
    AnyBox(..) => dispatch_builtin_group_method(BuiltinImplGroup::AnyBox, v0, name, method_args, call_stack),
    Unit | Nil => dispatch_builtin_group_method(BuiltinImplGroup::Scalar, v0, name, method_args, call_stack),
    Bool(..) | Tag(..) | Symbol { .. } => {
      dispatch_builtin_group_method(BuiltinImplGroup::TextScalar, v0, name, method_args, call_stack)
    }
    Ref(..) => dispatch_builtin_group_method(BuiltinImplGroup::Ref, v0, name, method_args, call_stack),
    Buffer(..) => dispatch_builtin_group_method(BuiltinImplGroup::Buffer, v0, name, method_args, call_stack),
    BufList(..) => dispatch_builtin_group_method(BuiltinImplGroup::BufList, v0, name, method_args, call_stack),
    StructDef(..) | EnumDef(..) | UnionDef(..) | Trait(..) | Impl(..) | Method(..) => {
      dispatch_builtin_group_method(BuiltinImplGroup::Def, v0, name, method_args, call_stack)
    }
    DynTrait(dyn_trait) => invoke_dyn_trait_callable(dyn_trait, name, &method_args[1..], call_stack),
    x => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls for value: {x}"),
      call_stack,
      x.get_location(),
    )),
  }
}

fn collect_impls_from_value(impls_value: &Calcit, call_stack: &CallStackList) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match impls_value {
    Calcit::Impl(imp) => Ok(vec![imp.to_owned()]),
    Calcit::List(list) => {
      let mut impls: Vec<Arc<CalcitImpl>> = Vec::with_capacity(list.len());
      for item in list.iter() {
        match item {
          Calcit::Impl(imp) => impls.push(imp.to_owned()),
          other => {
            return Err(CalcitErr::use_msg_stack(
              CalcitErrKind::Type,
              format!("invoke-method expects impls in list, but received: {other}"),
              call_stack,
            ));
          }
        }
      }
      Ok(impls)
    }
    other => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls from: {other}"),
      call_stack,
      other.get_location(),
    )),
  }
}

fn method_call_impls(
  impls: &[Arc<CalcitImpl>],
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
  reject_ambiguity: bool,
) -> Result<Calcit, CalcitErr> {
  if impls.is_empty() {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls for: {v0}"),
      call_stack,
    ));
  }
  if reject_ambiguity {
    let matching: Vec<&Arc<CalcitImpl>> = impls.iter().filter(|imp| imp.get(name).is_some()).collect();
    match matching.as_slice() {
      [only] => return invoke_impl_method(only, v0, name, method_args, call_stack),
      [first, rest @ ..] => {
        let origins = matching
          .iter()
          .map(|imp| {
            imp
              .origin()
              .map(|origin| origin.origin_label())
              .unwrap_or_else(|| format!("<originless>/{}", imp.name()))
          })
          .collect::<Vec<_>>();
        let duplicate_origin = first
          .origin()
          .is_some_and(|first_origin| rest.iter().all(|c| c.origin().is_some_and(|o| o.has_same_origin(first_origin))));
        let (code, message) = if duplicate_origin {
          (
            "E_DUPLICATE_TRAIT_IMPL",
            format!(
              "ambiguous method `.{name}` has multiple implementations of the same nominal trait origin: {}; remove duplicate impl attachments",
              origins.join(", ")
            ),
          )
        } else {
          (
            "E_AMBIGUOUS_TRAIT_METHOD",
            format!(
              "ambiguous method `.{name}` has multiple nominal trait origins: {}; use `&trait-call Trait :{name} receiver ...` to select a nominal trait origin",
              origins.join(", ")
            ),
          )
        };
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          message,
          code,
          call_stack,
          v0.get_location(),
        ));
      }
      [] => {}
    }
  } else {
    for imp in impls.iter() {
      if imp.get(name).is_some() {
        return invoke_impl_method(imp, v0, name, method_args, call_stack);
      }
    }
  }
  let mut fields: Vec<String> = vec![];
  for imp in impls {
    for field in imp.fields().iter() {
      fields.push(field.to_string());
    }
  }
  let content = fields.join(" ");
  Err(CalcitErr::use_msg_stack(
    CalcitErrKind::Type,
    format!("unknown method `.{name}` for {v0}. Available methods: {content}"),
    call_stack,
  ))
}

fn invoke_method_callable(callable: &Calcit, method_args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  match callable {
    Calcit::Fn { info, .. } => runner::run_fn(method_args, info, call_stack),
    Calcit::Proc(proc) => builtins::handle_proc(*proc, method_args, call_stack),
    Calcit::Syntax(syn, _ns) => Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Syntax,
      format!("invoke-method cannot get syntax here since instance is always evaluated, but received: {syn}"),
      call_stack,
    )),
    y => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method expected a function to invoke, but received: {y}"),
      call_stack,
      y.get_location(),
    )),
  }
}

fn invoke_dyn_trait_callable(
  dyn_trait: &crate::calcit::CalcitDynTrait,
  method_name: &str,
  extra_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let key = EdnTag::new(method_name);
  let Some(callable) = dyn_trait.vtable.get(&key) else {
    let available = dyn_trait
      .vtable
      .keys()
      .map(|tag| format!(".{}", tag.ref_str()))
      .collect::<Vec<_>>()
      .join(" ");
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!(
        "unknown method `.{method_name}` on (&dyn {}). Available methods: {available}",
        dyn_trait.trait_def.name
      ),
      call_stack,
    ));
  };
  let mut method_args = Vec::with_capacity(extra_args.len() + 1);
  method_args.push(dyn_trait.value.clone());
  method_args.extend_from_slice(extra_args);
  invoke_method_callable(callable, &method_args, call_stack)
}

/// Build the flat vtable mapping every reachable trait method to its concrete
/// implementation (or trait default) on `value`.
pub(crate) fn build_dyn_trait_vtable(
  value: &Calcit,
  trait_def: &Arc<crate::calcit::CalcitTrait>,
  call_stack: &CallStackList,
) -> Result<std::collections::HashMap<EdnTag, Calcit>, CalcitErr> {
  let reachable = trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
  let impls = collect_impls_for_value(value, false, call_stack).map_err(|err| err.with_code("E_DYN_BOX_TYPE"))?;
  let mut vtable = std::collections::HashMap::new();
  for required in reachable {
    let mut matching_impls: Vec<&Arc<CalcitImpl>> = vec![];
    for imp in iter_impls_in_precedence_order(value, &impls, false) {
      if imp.implements_trait(required.as_ref()) {
        matching_impls.push(imp);
      }
    }
    if matching_impls.len() > 1 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "dyn:box: trait {} has {} implementations attached to receiver {}; dispatch cannot choose between duplicate impls",
          required.origin_label(),
          matching_impls.len(),
          value
        ),
        "E_DUPLICATE_TRAIT_IMPL",
        call_stack,
        value.get_location(),
      ));
    }
    let Some(selected_impl) = matching_impls.first() else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("dyn:box: {value} does not implement trait {}", required.origin_label()),
        "E_DYN_BOX_TYPE",
        call_stack,
        value.get_location(),
      ));
    };
    for (method, kind) in required.methods.iter().zip(required.member_kinds.iter()) {
      if *kind == crate::calcit::CalcitTraitMemberKind::Field {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "dyn:box: trait {} has `:field` member `{}` and is not object-safe",
            required.origin_label(),
            method.ref_str()
          ),
          "E_DYN_BOX_TYPE",
          call_stack,
          value.get_location(),
        ));
      }
      let callable = if let Some(entry) = selected_impl.get(method.ref_str()) {
        entry.clone()
      } else if let Some(default_fn) = required.get_default(method.ref_str()) {
        Calcit::Fn {
          id: Arc::from(format!("default:{}:{}", required.name.ref_str(), method.ref_str())),
          info: default_fn.clone(),
        }
      } else {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "dyn:box: impl {} for trait {} is missing method `.{}`",
            selected_impl.name(),
            required.origin_label(),
            method.ref_str()
          ),
          "E_DYN_BOX_TYPE",
          call_stack,
          value.get_location(),
        ));
      };
      vtable.insert(method.clone(), callable);
    }
  }
  Ok(vtable)
}

fn invoke_impl_method(
  impl_value: &CalcitImpl,
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  match impl_value.get(name) {
    Some(v) => invoke_method_callable(v, method_args, call_stack),
    None => {
      let content = impl_value.fields().iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" ");
      Err(CalcitErr::use_msg_stack(
        CalcitErrKind::Type,
        format!("unknown method `.{name}` for {v0}. Available methods: {content}"),
        call_stack,
      ))
    }
  }
}

pub(super) fn collect_optional_core_impls(name: &str, call_stack: &CallStackList) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match runner::evaluate_symbol_from_program(name, calcit::CORE_NS, None, call_stack) {
    Ok(value) => collect_impls_from_value(&value, call_stack),
    // Unit tests and embedding users can construct a named value before the
    // core program is loaded. Attached impls must remain usable in that state.
    Err(err) if err.kind == CalcitErrKind::Var => Ok(vec![]),
    Err(err) => Err(err),
  }
}

fn collect_impls_for_value(
  value: &Calcit,
  include_def_instance_impls: bool,
  call_stack: &CallStackList,
) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match value {
    Calcit::Enum(enum_value) => {
      let mut impls = collect_optional_core_impls("&core-enum-impls", call_stack)?;
      impls.extend(enum_value.impls().iter().cloned());
      Ok(impls)
    }
    Calcit::Struct(struct_value) => {
      let mut impls = collect_optional_core_impls("&core-struct-impls", call_stack)?;
      impls.extend(struct_value.struct_ref.impls.iter().cloned());
      Ok(impls)
    }
    // Introspection tools like `&methods-of` inspect what methods instances of a
    // bare definition carry, whereas trait dispatch and `assert-traits` check
    // the definition value itself (`&core-def-impls`).
    Calcit::StructDef(struct_def) if include_def_instance_impls => {
      let mut impls = collect_optional_core_impls("&core-struct-impls", call_stack)?;
      impls.extend(struct_def.impls.iter().cloned());
      Ok(impls)
    }
    Calcit::EnumDef(enum_def) if include_def_instance_impls => {
      let mut impls = collect_optional_core_impls("&core-enum-impls", call_stack)?;
      impls.extend(enum_def.impls().iter().cloned());
      Ok(impls)
    }
    Calcit::List(..) => collect_optional_core_impls("&core-list-impls", call_stack),
    Calcit::Map(..) => collect_optional_core_impls("&core-map-impls", call_stack),
    Calcit::Number(..) => collect_optional_core_impls("&core-number-impls", call_stack),
    Calcit::Str(..) => collect_optional_core_impls("&core-string-impls", call_stack),
    Calcit::Set(..) => collect_optional_core_impls("&core-set-impls", call_stack),
    Calcit::Fn { .. } | Calcit::Proc(..) => collect_optional_core_impls("&core-fn-impls", call_stack),
    Calcit::Bool(..) | Calcit::Tag(..) | Calcit::Symbol { .. } => collect_optional_core_impls("&core-text-scalar-impls", call_stack),
    Calcit::CirruQuote(..) => collect_optional_core_impls("&core-cirru-quote-impls", call_stack),
    Calcit::AnyBox(..) => collect_optional_core_impls("&core-any-box-impls", call_stack),
    Calcit::Unit | Calcit::Nil => collect_optional_core_impls("&core-scalar-impls", call_stack),
    Calcit::Ref(..) => collect_optional_core_impls("&core-ref-impls", call_stack),
    Calcit::Buffer(..) => collect_optional_core_impls("&core-buffer-impls", call_stack),
    Calcit::BufList(..) => collect_optional_core_impls("&core-buf-list-impls", call_stack),
    Calcit::StructDef(..) | Calcit::EnumDef(..) | Calcit::UnionDef(..) | Calcit::Trait(..) | Calcit::Impl(..) | Calcit::Method(..) => {
      collect_optional_core_impls("&core-def-impls", call_stack)
    }
    other => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("&assert-traits cannot resolve impls for: {other}"),
      call_stack,
      other.get_location(),
    )),
  }
}

fn iter_impls_in_precedence_order<'a>(
  value: &'a Calcit,
  impls: &'a [Arc<CalcitImpl>],
  include_def_instance_impls: bool,
) -> Box<dyn Iterator<Item = &'a Arc<CalcitImpl>> + 'a> {
  match value {
    // user values are last-wins, so higher precedence is later entries.
    // Bare struct/enum definitions attach instance impls the same way when
    // introspected, whereas definition values themselves use `&core-def-impls`
    // in core first-wins order.
    Calcit::Enum(..) | Calcit::Struct(..) => Box::new(impls.iter().rev()),
    Calcit::StructDef(..) | Calcit::EnumDef(..) if include_def_instance_impls => Box::new(impls.iter().rev()),
    // builtin core impl lists are first-wins and order-sensitive
    _ => Box::new(impls.iter()),
  }
}

fn trait_method_names(trait_def: &CalcitTrait) -> String {
  trait_def
    .methods
    .iter()
    .map(|x| format!(":{}", x.ref_str()))
    .collect::<Vec<_>>()
    .join(" ")
}

/// Explicit trait method call that bypasses `.method` dispatch.
/// Usage: (&trait-call Trait :method receiver & args)
///
/// Notes:
/// - It selects the impl struct by matching `impl.origin` with the target trait.
/// - Multiple impls of the selected origin are rejected in every type mode.
pub fn trait_call(xs: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() < 3 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&trait-call expected 3+ arguments (trait, method, receiver, & args), but received:",
      xs,
    );
  }

  let trait_def = match &xs[0] {
    Calcit::Trait(trait_def) => trait_def.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait-call expected a trait definition as first argument, but received: {other}"),
      );
    }
  };

  let method_name = match &xs[1] {
    Calcit::Tag(tag) => tag.ref_str().to_string(),
    Calcit::Symbol { sym, .. } => sym.as_ref().to_string(),
    Calcit::Str(s) => s.as_ref().to_string(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait-call expected method name as tag/symbol/string, but received: {other}"),
      );
    }
  };

  if !trait_def.has_method(&method_name) {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!(
        "&trait-call: trait {} does not define method :{}. Available methods: {}",
        trait_def.name,
        method_name,
        trait_method_names(&trait_def)
      ),
      call_stack,
    ));
  }

  let receiver = &xs[2];
  if let Calcit::DynTrait(dyn_trait) = receiver {
    let reachable = dyn_trait.trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
    if !reachable.iter().any(|candidate| candidate.has_same_origin(&trait_def)) {
      return Err(CalcitErr::use_msg_stack(
        CalcitErrKind::Type,
        format!(
          "&trait-call: (&dyn {}) does not provide trait {}",
          dyn_trait.trait_def.name,
          trait_def.origin_label()
        ),
        call_stack,
      ));
    }
    return invoke_dyn_trait_callable(dyn_trait, &method_name, &xs[3..], call_stack);
  }
  let attached_impls: Option<&[Arc<CalcitImpl>]> = match receiver {
    Calcit::Enum(enum_value) => Some(enum_value.impls()),
    Calcit::Struct(struct_value) => Some(&struct_value.struct_ref.impls),
    _ => None,
  };
  let mut matching_impls: Vec<Arc<CalcitImpl>> = vec![];
  if let Some(attached) = attached_impls {
    for imp in attached {
      if imp.implements_trait(&trait_def) {
        matching_impls.push(imp.clone());
      }
    }
  }
  if matching_impls.is_empty() {
    let impls = collect_impls_for_value(receiver, false, call_stack)?;
    for imp in iter_impls_in_precedence_order(receiver, &impls, false) {
      if imp.implements_trait(&trait_def) {
        matching_impls.push(imp.clone());
      }
    }
  }

  if matching_impls.len() > 1 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "&trait-call: trait {} has {} implementations attached to the same receiver; dispatch cannot choose between duplicate impls",
        trait_def.origin_label(),
        matching_impls.len()
      ),
      "E_DUPLICATE_TRAIT_IMPL",
      call_stack,
      receiver.get_location(),
    ));
  }

  let mut method_args: Vec<Calcit> = Vec::with_capacity(xs.len().saturating_sub(2));
  method_args.push(receiver.to_owned());
  method_args.extend_from_slice(&xs[3..]);

  if let Some(impl_value) = matching_impls.first() {
    return invoke_impl_method(impl_value.as_ref(), receiver, &method_name, &method_args, call_stack);
  }

  // Direct plain-Struct `update` / `assoc` are statically checked via field-dependent
  // `checked_call_contract.rs` without giving plain Struct a generic `Updatable`
  // or `Associable` impl; dispatch to `&core-struct-methods` when no custom
  // trait impl is attached.
  if matches!(receiver, Calcit::Struct(_))
    && ((method_name == "update" && trait_def.definition_ref.as_deref() == Some("calcit.core/Updatable"))
      || (method_name == "assoc" && trait_def.definition_ref.as_deref() == Some("calcit.core/Associable")))
  {
    let impls = collect_impls_for_value(receiver, false, call_stack)?;
    if let Some(struct_methods) = impls.iter().find(|imp| imp.name().ref_str() == "&core-struct-methods") {
      return invoke_impl_method(struct_methods.as_ref(), receiver, &method_name, &method_args, call_stack);
    }
  }

  if let Some(default_impl) = trait_def.get_default(&method_name) {
    return runner::run_fn(&method_args, default_impl, call_stack);
  }

  Err(CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    format!(
      "&trait-call: cannot find impl for trait {} on {receiver}. Hint: use `defimpl` to create impls tagged by trait.",
      trait_def.origin_label()
    ),
    call_stack,
    receiver.get_location(),
  ))
}

/// Method names declared directly on a bare trait definition (with leading dot).
/// Traits declare methods directly rather than through attached impls, so this
/// is handled separately from `collect_impls_for_value`.
pub fn assert_traits(xs: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&assert-traits expected 2 arguments, but received:", xs);
  }

  let value = &xs[0];
  let trait_def = match &xs[1] {
    Calcit::Trait(trait_def) => trait_def.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&assert-traits expected a trait definition, but received: {other}"),
      );
    }
  };

  if let Calcit::DynTrait(dyn_trait) = value {
    let reachable = dyn_trait.trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
    if reachable.iter().any(|candidate| candidate.has_same_origin(&trait_def)) {
      return Ok(value.to_owned());
    }
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} does not satisfy required trait {}",
        trait_def.origin_label()
      ),
      call_stack,
      value.get_location(),
    ));
  }

  let impls = collect_impls_for_value(value, false, call_stack)?;
  let selected_impl = iter_impls_in_precedence_order(value, &impls, false).find(|imp| imp.implements_trait(&trait_def));

  let Some(selected_impl) = selected_impl else {
    let available = impls
      .iter()
      .filter_map(|imp| imp.trait_name())
      .map(ToString::to_string)
      .collect::<Vec<_>>()
      .join(" ");
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} does not nominally implement {trait_def}. Available trait impls: {}",
        if available.is_empty() { "(none)" } else { &available }
      ),
      call_stack,
      value.get_location(),
    ));
  };

  let missing = trait_def
    .methods
    .iter()
    .filter(|method| selected_impl.get(method.ref_str()).is_none())
    .map(ToString::to_string)
    .collect::<Vec<_>>();
  if !missing.is_empty() {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: impl {} for trait {} is incomplete. Missing: {}",
        selected_impl.name(),
        trait_def.name,
        missing.join(" ")
      ),
      call_stack,
      value.get_location(),
    ));
  }

  // A child trait holds only when every required trait is also implemented.
  let reachable = trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
  if let Some(required) = reachable
    .iter()
    .filter(|required| !required.has_same_origin(&trait_def))
    .find(|required| !impls.iter().any(|imp| imp.implements_trait(required)))
  {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} implements {} but not its required trait {}",
        trait_def.name, required.name
      ),
      call_stack,
      value.get_location(),
    ));
  }

  Ok(value.to_owned())
}
