//! Lightweight global host-bridge hook for invoking `defwasm-import` functions
//! on the Native interpreter without linking `wasmtime` into `calcit`.

use std::sync::{Arc, LazyLock, OnceLock, RwLock};

use cirru_edn::EdnTag;

use crate::builtins;
use crate::calcit::type_annotation::{TypeBindings, build_type_var_subst, type_alias_declaration};
use crate::calcit::type_refs::qualify_namespace_type_refs;
use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitList, CalcitStructDef, CalcitStructValue,
  CalcitSymbolInfo, CalcitTypeAnnotation, DYNAMIC_TYPE, empty_enum_extra, resolve_type_slot,
};
use crate::call_stack::CallStackList;
use crate::{program, runner};

/// Diagnostic error code emitted when a `defwasm-import` function is called on
/// the Native runtime without a registered WASI Component host bridge.
pub const WASM_IMPORT_UNBOUND_ERROR: &str = "E_WASM_IMPORT_UNBOUND";

const MAX_REHYDRATE_DEPTH: usize = 256;

/// Callback type for bridging `defwasm-import` invocations on the Native runtime.
///
/// Arguments are `(interface, symbol, evaluated_args)`.
pub type WasmImportHostBridge = Arc<dyn Fn(&str, &str, &[Calcit]) -> Result<Calcit, String> + Send + Sync>;

static WASM_IMPORT_HOST_BRIDGE: OnceLock<RwLock<Option<WasmImportHostBridge>>> = OnceLock::new();

fn bridge_slot() -> &'static RwLock<Option<WasmImportHostBridge>> {
  WASM_IMPORT_HOST_BRIDGE.get_or_init(|| RwLock::new(None))
}

/// Register (or replace) the global Native host bridge for `defwasm-import` calls.
/// Returns the previously registered bridge, if any.
pub fn register_wasm_import_host_bridge(bridge: WasmImportHostBridge) -> Option<WasmImportHostBridge> {
  let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
  guard.replace(bridge)
}

/// Clear the global Native host bridge for `defwasm-import` calls.
/// Returns the previously registered bridge, if any.
pub fn clear_wasm_import_host_bridge() -> Option<WasmImportHostBridge> {
  let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
  guard.take()
}

/// Return `true` when a Native `WasmImportHostBridge` is currently registered.
pub fn has_wasm_import_host_bridge() -> bool {
  let guard = bridge_slot().read().expect("read wasm import host bridge");
  guard.is_some()
}

/// RAII guard that installs a `WasmImportHostBridge` for the current scope and
/// restores the previous bridge when dropped.
pub struct WasmImportHostBridgeGuard {
  previous: Option<WasmImportHostBridge>,
}

impl WasmImportHostBridgeGuard {
  /// Install `bridge` as the active host bridge until this guard is dropped.
  pub fn install(bridge: WasmImportHostBridge) -> Self {
    let previous = register_wasm_import_host_bridge(bridge);
    Self { previous }
  }

  /// Clear any active host bridge until this guard is dropped.
  pub fn cleared() -> Self {
    let previous = clear_wasm_import_host_bridge();
    Self { previous }
  }
}

impl Drop for WasmImportHostBridgeGuard {
  fn drop(&mut self) {
    let mut guard = bridge_slot().write().expect("lock wasm import host bridge");
    *guard = self.previous.take();
  }
}

/// Dispatch a `defwasm-import` call on the Native interpreter through the
/// registered host bridge (rehydrating nominal Struct/Enum return values against
/// `return_type`), or fail with `E_WASM_IMPORT_UNBOUND`.
pub(crate) fn invoke_wasm_import_host_bridge(
  interface: &str,
  symbol: &str,
  args: &[Calcit],
  return_type: &CalcitTypeAnnotation,
  declaring_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let bridge = {
    let guard = bridge_slot().read().expect("read wasm import host bridge");
    guard.clone()
  };
  let Some(bridge) = bridge else {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!(
        "{WASM_IMPORT_UNBOUND_ERROR}: `defwasm-import` '{interface}#{symbol}' cannot execute on the Native runtime without a registered WASI Component host plugin (such as `calcit-lang/calcit_wasmtime`), or compile this entry with `calcit wasi`"
      ),
      WASM_IMPORT_UNBOUND_ERROR,
      call_stack,
      None,
    ));
  };
  let raw = bridge(interface, symbol, args).map_err(|msg| {
    CalcitErr::use_msg_stack(
      CalcitErrKind::Unexpected,
      format!("WASM import host bridge failed for '{interface}#{symbol}': {msg}"),
      call_stack,
    )
  })?;
  rehydrate_wasm_host_value(raw, return_type, declaring_ns, call_stack)
}

/// Fast check returning `false` when `ty` cannot contain any nominal Struct/Enum
/// or `Unit` value requiring host-bridge EDN rehydration.
#[inline]
fn type_may_need_rehydration(ty: &CalcitTypeAnnotation, depth: usize) -> bool {
  if depth > MAX_REHYDRATE_DEPTH {
    return false;
  }
  match ty {
    CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::Enum(_, _)
    | CalcitTypeAnnotation::TypeRef(_, _)
    | CalcitTypeAnnotation::TypeSlot(_)
    | CalcitTypeAnnotation::AssocType(_, _, _) => true,
    CalcitTypeAnnotation::List(elem)
    | CalcitTypeAnnotation::Set(elem)
    | CalcitTypeAnnotation::Ref(elem, _)
    | CalcitTypeAnnotation::Nullable(elem) => type_may_need_rehydration(elem, depth + 1),
    CalcitTypeAnnotation::Map(k, v) => type_may_need_rehydration(k, depth + 1) || type_may_need_rehydration(v, depth + 1),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|t| type_may_need_rehydration(t, depth + 1)),
    _ => false,
  }
}

/// Rehydrate an open EDN-decoded `Calcit` value returned across the Native
/// `WasmImportHostBridge` boundary into the nominal Struct/Enum representation
/// expected by `expected_type`.
pub(crate) fn rehydrate_wasm_host_value(
  value: Calcit,
  expected_type: &CalcitTypeAnnotation,
  declaring_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if matches!(expected_type, CalcitTypeAnnotation::Unit) {
    return Ok(match value {
      Calcit::Nil => Calcit::Unit,
      other => other,
    });
  }
  if !type_may_need_rehydration(expected_type, 0) {
    return Ok(value);
  }
  rehydrate_inner(value, expected_type, declaring_ns, 0, call_stack)
}

fn rehydrate_inner(
  value: Calcit,
  expected_type: &CalcitTypeAnnotation,
  default_ns: &str,
  depth: usize,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if depth > MAX_REHYDRATE_DEPTH {
    return Ok(value);
  }
  match expected_type {
    CalcitTypeAnnotation::Unit => Ok(match value {
      Calcit::Nil => Calcit::Unit,
      other => other,
    }),
    CalcitTypeAnnotation::Struct(struct_def, type_args) => {
      let live_def = upgrade_runtime_struct_def(struct_def, call_stack);
      rehydrate_struct_value(value, &live_def, type_args, default_ns, depth, call_stack)
    }
    CalcitTypeAnnotation::Enum(enum_def, type_args) => {
      let live_def = upgrade_runtime_enum_def(enum_def, call_stack);
      rehydrate_enum_value(value, &live_def, type_args, default_ns, depth, call_stack)
    }
    CalcitTypeAnnotation::TypeRef(name, type_args) => rehydrate_type_ref(value, name, type_args, default_ns, depth, call_stack),
    CalcitTypeAnnotation::TypeSlot(slot_name) => match resolve_type_slot(slot_name) {
      Some(bound) => rehydrate_inner(value, &bound, default_ns, depth + 1, call_stack),
      None => Ok(value),
    },
    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
      if projected.as_ref() == expected_type {
        Ok(value)
      } else {
        rehydrate_inner(value, &projected, default_ns, depth + 1, call_stack)
      }
    }
    CalcitTypeAnnotation::List(elem_ty) => {
      if !type_may_need_rehydration(elem_ty, depth + 1) {
        return Ok(value);
      }
      let Calcit::List(items) = value else {
        return Ok(value);
      };
      if items.is_empty() {
        return Ok(Calcit::List(items));
      }
      let mut out = Vec::with_capacity(items.len());
      for item in items.iter() {
        out.push(rehydrate_inner(item.clone(), elem_ty, default_ns, depth + 1, call_stack)?);
      }
      Ok(Calcit::List(Arc::new(CalcitList::Vector(out))))
    }
    CalcitTypeAnnotation::Tuple(elem_tys) => {
      if !elem_tys.iter().any(|t| type_may_need_rehydration(t, depth + 1)) {
        return Ok(value);
      }
      let Calcit::List(items) = value else {
        return Ok(value);
      };
      if items.len() != elem_tys.len() {
        return Ok(Calcit::List(items));
      }
      let mut out = Vec::with_capacity(items.len());
      for (item, slot_ty) in items.iter().zip(elem_tys.iter()) {
        out.push(rehydrate_inner(item.clone(), slot_ty, default_ns, depth + 1, call_stack)?);
      }
      Ok(Calcit::List(Arc::new(CalcitList::Vector(out))))
    }
    CalcitTypeAnnotation::Set(elem_ty) => {
      if !type_may_need_rehydration(elem_ty, depth + 1) {
        return Ok(value);
      }
      let Calcit::Set(items) = value else {
        return Ok(value);
      };
      if items.is_empty() {
        return Ok(Calcit::Set(items));
      }
      let mut out = rpds::HashTrieSet::new_sync();
      for item in &items {
        out.insert_mut(rehydrate_inner(item.clone(), elem_ty, default_ns, depth + 1, call_stack)?);
      }
      Ok(Calcit::Set(out))
    }
    CalcitTypeAnnotation::Map(key_ty, val_ty) => {
      if !type_may_need_rehydration(key_ty, depth + 1) && !type_may_need_rehydration(val_ty, depth + 1) {
        return Ok(value);
      }
      let Calcit::Map(items) = value else {
        return Ok(value);
      };
      if items.is_empty() {
        return Ok(Calcit::Map(items));
      }
      let mut out = rpds::HashTrieMap::new_sync();
      for (k, v) in &items {
        let next_k = rehydrate_inner(k.clone(), key_ty, default_ns, depth + 1, call_stack)?;
        let next_v = rehydrate_inner(v.clone(), val_ty, default_ns, depth + 1, call_stack)?;
        out.insert_mut(next_k, next_v);
      }
      Ok(Calcit::Map(out))
    }
    _ => Ok(value),
  }
}

fn qualify_type_ref(name: &str, default_ns: &str) -> (Arc<str>, Arc<str>) {
  if let Some(resolved) = program::resolve_type_name_in_ns(default_ns, name) {
    return resolved;
  }
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((ns, def)) = stripped.rsplit_once('/') {
    (Arc::from(ns), Arc::from(def))
  } else if !default_ns.is_empty()
    && (program::has_def_code(default_ns, stripped) || program::lookup_runtime_ready(default_ns, stripped).is_some())
  {
    (Arc::from(default_ns), Arc::from(stripped))
  } else {
    (Arc::from(CORE_NS), Arc::from(stripped))
  }
}

fn fallback_core_option_enum_def() -> Arc<CalcitEnumDef> {
  static FALLBACK_OPTION: LazyLock<Arc<CalcitEnumDef>> = LazyLock::new(|| {
    let t_sym = Calcit::Symbol {
      sym: Arc::from("T"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(CORE_NS),
        at_def: Arc::from("Option"),
      }),
      location: None,
    };
    let struct_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/Option")),
      name: EdnTag::new("Option"),
      fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };
    let proto = CalcitStructValue::from_values(
      Arc::new(struct_def),
      vec![Calcit::Nil, Calcit::List(Arc::new(CalcitList::from([t_sym].as_slice())))],
    );
    Arc::new(CalcitEnumDef::from_struct(proto).expect("valid fallback Option enum def"))
  });
  Arc::clone(&FALLBACK_OPTION)
}

fn fallback_core_result_enum_def() -> Arc<CalcitEnumDef> {
  static FALLBACK_RESULT: LazyLock<Arc<CalcitEnumDef>> = LazyLock::new(|| {
    let make_sym = |s: &str| Calcit::Symbol {
      sym: Arc::from(s),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(CORE_NS),
        at_def: Arc::from("Result"),
      }),
      location: None,
    };
    let struct_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/Result")),
      name: EdnTag::new("Result"),
      fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![Arc::from("T"), Arc::from("E")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };
    let proto = CalcitStructValue::from_values(
      Arc::new(struct_def),
      vec![
        Calcit::List(Arc::new(CalcitList::from([make_sym("E")].as_slice()))),
        Calcit::List(Arc::new(CalcitList::from([make_sym("T")].as_slice()))),
      ],
    );
    Arc::new(CalcitEnumDef::from_struct(proto).expect("valid fallback Result enum def"))
  });
  Arc::clone(&FALLBACK_RESULT)
}

#[inline]
fn resolve_core_option_enum_def() -> Arc<CalcitEnumDef> {
  if program::has_def_code(CORE_NS, "Option")
    && let Ok(def) = builtins::core_enum_def("Option")
  {
    return def;
  }
  fallback_core_option_enum_def()
}

#[inline]
fn resolve_core_result_enum_def() -> Arc<CalcitEnumDef> {
  if program::has_def_code(CORE_NS, "Result")
    && let Ok(def) = builtins::core_enum_def("Result")
  {
    return def;
  }
  fallback_core_result_enum_def()
}

fn ensure_struct_def_ref(def: Arc<CalcitStructDef>, ns: &str, name: &str) -> Arc<CalcitStructDef> {
  if def.definition_ref.is_some() || ns.is_empty() {
    def
  } else {
    Arc::new((*def).clone().with_definition_ref(ns, name))
  }
}

fn ensure_enum_def_ref(def: Arc<CalcitEnumDef>, ns: &str, name: &str) -> Arc<CalcitEnumDef> {
  if def.definition_ref().is_some() || ns.is_empty() {
    def
  } else {
    Arc::new((*def).clone().with_definition_ref(ns, name))
  }
}

fn upgrade_runtime_struct_def(def: &Arc<CalcitStructDef>, call_stack: &CallStackList) -> Arc<CalcitStructDef> {
  if let Some(fqn) = def.definition_ref.as_deref()
    && let Some((ns, name)) = fqn.rsplit_once('/')
  {
    if let Some(Calcit::StructDef(live)) = program::lookup_runtime_ready(ns, name) {
      return ensure_struct_def_ref(live, ns, name);
    }
    if let Ok(Some(Calcit::StructDef(live))) = runner::eval_symbol_from_program(name, ns, call_stack) {
      return ensure_struct_def_ref(live, ns, name);
    }
  }
  Arc::clone(def)
}

fn upgrade_runtime_enum_def(def: &Arc<CalcitEnumDef>, call_stack: &CallStackList) -> Arc<CalcitEnumDef> {
  match def.definition_ref().map(AsRef::as_ref) {
    Some("calcit.core/Option") => return resolve_core_option_enum_def(),
    Some("calcit.core/Result") => return resolve_core_result_enum_def(),
    Some(fqn) => {
      if let Some((ns, name)) = fqn.rsplit_once('/') {
        if let Some(Calcit::EnumDef(live)) = program::lookup_runtime_ready(ns, name) {
          return ensure_enum_def_ref(live, ns, name);
        }
        if let Ok(Some(Calcit::EnumDef(live))) = runner::eval_symbol_from_program(name, ns, call_stack) {
          return ensure_enum_def_ref(live, ns, name);
        }
      }
    }
    None => {}
  }
  Arc::clone(def)
}

fn rehydrate_type_ref(
  value: Calcit,
  name: &str,
  type_args: &[Arc<CalcitTypeAnnotation>],
  default_ns: &str,
  depth: usize,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let (ns, def) = qualify_type_ref(name, default_ns);
  if ns.as_ref() == CORE_NS && def.as_ref() == "Option" {
    let opt_def = resolve_core_option_enum_def();
    return rehydrate_enum_value(value, &opt_def, type_args, default_ns, depth, call_stack);
  }
  if ns.as_ref() == CORE_NS && def.as_ref() == "Result" {
    let res_def = resolve_core_result_enum_def();
    return rehydrate_enum_value(value, &res_def, type_args, default_ns, depth, call_stack);
  }

  if let Some(runtime_val) =
    program::lookup_runtime_ready(&ns, &def).or_else(|| runner::eval_symbol_from_program(&def, &ns, call_stack).ok().flatten())
  {
    match runtime_val {
      Calcit::StructDef(sd) => {
        let sd = ensure_struct_def_ref(sd, &ns, &def);
        return rehydrate_struct_value(value, &sd, type_args, default_ns, depth, call_stack);
      }
      Calcit::EnumDef(ed) => {
        let ed = ensure_enum_def_ref(ed, &ns, &def);
        return rehydrate_enum_value(value, &ed, type_args, default_ns, depth, call_stack);
      }
      _ => {}
    }
  }

  let qualified_name: Arc<str> = Arc::from(format!("{ns}/{def}"));
  let qualified_ref = CalcitTypeAnnotation::TypeRef(Arc::clone(&qualified_name), Arc::new(type_args.to_vec()));
  if let Some(sd) = qualified_ref.resolve_to_struct() {
    let sd = ensure_struct_def_ref(Arc::new(sd), &ns, &def);
    return rehydrate_struct_value(value, &sd, type_args, default_ns, depth, call_stack);
  }
  if let Some(ed) = qualified_ref.resolve_to_enum() {
    let ed = ensure_enum_def_ref(Arc::new(ed), &ns, &def);
    return rehydrate_enum_value(value, &ed, type_args, default_ns, depth, call_stack);
  }

  if let Some(alias) = type_alias_declaration(&qualified_name) {
    let qualified_args = qualify_applied_args(type_args, default_ns, depth);
    let expanded = alias.expand(&ns, &qualified_args);
    return rehydrate_inner(value, &expanded, &ns, depth + 1, call_stack);
  }

  if type_args.is_empty() {
    let schema = program::lookup_def_schema(&ns, &def);
    if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !schema.is_non_value_schema_def()
      && !matches!(schema.as_ref(), CalcitTypeAnnotation::TypeRef(s_name, _) if s_name.as_ref() == name || s_name == &qualified_name)
    {
      return rehydrate_inner(value, &schema, &ns, depth + 1, call_stack);
    }
  }

  Ok(value)
}

fn qualify_applied_args(type_args: &[Arc<CalcitTypeAnnotation>], caller_ns: &str, depth: usize) -> Vec<Arc<CalcitTypeAnnotation>> {
  if caller_ns.is_empty() || type_args.is_empty() {
    return type_args.to_vec();
  }
  type_args
    .iter()
    .map(|arg| {
      if type_may_need_rehydration(arg, depth + 1) {
        qualify_namespace_type_refs(Arc::clone(arg), caller_ns)
      } else {
        Arc::clone(arg)
      }
    })
    .collect()
}

fn build_qualified_subst(
  generics: &[Arc<str>],
  type_args: &[Arc<CalcitTypeAnnotation>],
  caller_ns: &str,
  depth: usize,
) -> TypeBindings {
  if generics.is_empty() || type_args.is_empty() {
    return TypeBindings::new();
  }
  let qualified_args = qualify_applied_args(type_args, caller_ns, depth);
  build_type_var_subst(generics, &qualified_args)
}

fn instantiate_member_type(
  raw_ty: &Arc<CalcitTypeAnnotation>,
  owner_ns: &str,
  subst: &TypeBindings,
  depth: usize,
) -> Arc<CalcitTypeAnnotation> {
  if subst.is_empty() && !type_may_need_rehydration(raw_ty, depth + 1) {
    return Arc::clone(raw_ty);
  }
  let qualified = if !owner_ns.is_empty() && type_may_need_rehydration(raw_ty, depth + 1) {
    qualify_namespace_type_refs(Arc::clone(raw_ty), owner_ns)
  } else {
    Arc::clone(raw_ty)
  };
  CalcitTypeAnnotation::subst_type_vars_opt(&qualified, subst)
}

fn is_core_option_annotation(ty: &CalcitTypeAnnotation, default_ns: &str) -> bool {
  if ty.is_option_type() {
    return true;
  }
  if let CalcitTypeAnnotation::TypeRef(name, args) = ty
    && args.len() == 1
  {
    let (ns, def) = qualify_type_ref(name, default_ns);
    return ns.as_ref() == CORE_NS && def.as_ref() == "Option";
  }
  false
}

fn build_nominal_option_none() -> Calcit {
  Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag("none")),
    extra: empty_enum_extra(),
    sum_type: Some(resolve_core_option_enum_def()),
  })
}

fn rehydrate_struct_value(
  value: Calcit,
  struct_def: &Arc<CalcitStructDef>,
  type_args: &[Arc<CalcitTypeAnnotation>],
  caller_ns: &str,
  depth: usize,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let owner_ns = struct_def.declaring_ns().unwrap_or(caller_ns);
  let subst = build_qualified_subst(&struct_def.generics, type_args, caller_ns, depth);

  match value {
    Calcit::Map(map) => {
      let mut values = Vec::with_capacity(struct_def.fields.len());
      for (idx, field_tag) in struct_def.fields.iter().enumerate() {
        let raw_ft = struct_def.field_types.get(idx).unwrap_or(&DYNAMIC_TYPE);
        let field_ty = instantiate_member_type(raw_ft, owner_ns, &subst, depth);
        let raw_val = map
          .get(&Calcit::Tag(field_tag.clone()))
          .or_else(|| map.get(&Calcit::Str(field_tag.arc_str())));
        match raw_val {
          Some(v) => {
            values.push(rehydrate_inner(v.clone(), &field_ty, owner_ns, depth + 1, call_stack)?);
          }
          None => {
            if is_core_option_annotation(&field_ty, owner_ns) {
              values.push(build_nominal_option_none());
            } else if let Some(default_val) = struct_def.field_default(idx) {
              values.push(default_val.clone());
            } else {
              values.push(Calcit::Nil);
            }
          }
        }
      }
      Ok(Calcit::Struct(CalcitStructValue::from_values(Arc::clone(struct_def), values)))
    }
    Calcit::Struct(existing) => {
      if existing.struct_ref.fields != struct_def.fields || existing.values.len() != struct_def.fields.len() {
        return Ok(Calcit::Struct(existing));
      }
      let any_field_needs_rehydration =
        !subst.is_empty() || struct_def.field_types.iter().any(|ft| type_may_need_rehydration(ft, depth + 1));
      let needs_ref_upgrade = existing.is_anonymous()
        || (existing.struct_ref.name == struct_def.name
          && (existing.struct_ref.definition_ref != struct_def.definition_ref
            || existing.struct_ref.impls.len() < struct_def.impls.len()));
      if !any_field_needs_rehydration && !needs_ref_upgrade {
        return Ok(Calcit::Struct(existing));
      }
      let next_values = if any_field_needs_rehydration {
        let mut vals = Vec::with_capacity(existing.values.len());
        for (idx, item) in existing.values.iter().enumerate() {
          let raw_ft = struct_def.field_types.get(idx).unwrap_or(&DYNAMIC_TYPE);
          let field_ty = instantiate_member_type(raw_ft, owner_ns, &subst, depth);
          vals.push(rehydrate_inner(item.clone(), &field_ty, owner_ns, depth + 1, call_stack)?);
        }
        vals
      } else {
        existing.values.to_vec()
      };
      let target_ref = if needs_ref_upgrade {
        Arc::clone(struct_def)
      } else {
        existing.struct_ref
      };
      Ok(Calcit::Struct(CalcitStructValue::from_values(target_ref, next_values)))
    }
    other => Ok(other),
  }
}

fn rehydrate_enum_value(
  value: Calcit,
  enum_def: &Arc<CalcitEnumDef>,
  type_args: &[Arc<CalcitTypeAnnotation>],
  caller_ns: &str,
  depth: usize,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let owner_ns = enum_def.declaring_ns().unwrap_or(caller_ns);
  let subst = build_qualified_subst(enum_def.generics(), type_args, caller_ns, depth);

  match value {
    Calcit::Tag(variant_tag) => {
      let Some(variant) = enum_def.find_variant(&variant_tag) else {
        return Ok(Calcit::Tag(variant_tag));
      };
      let extra = if variant.arity() == 0 {
        empty_enum_extra()
      } else if variant.arity() == 1 {
        let p0 = instantiate_member_type(&variant.payload_types()[0], owner_ns, &subst, depth);
        if matches!(p0.as_ref(), CalcitTypeAnnotation::Unit) {
          Arc::from([Calcit::Unit])
        } else {
          return Ok(Calcit::Tag(variant_tag));
        }
      } else {
        return Ok(Calcit::Tag(variant_tag));
      };
      Ok(Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::Tag(variant_tag)),
        extra,
        sum_type: Some(Arc::clone(enum_def)),
      }))
    }
    Calcit::Enum(ev) => {
      let Calcit::Tag(variant_tag) = ev.tag.as_ref() else {
        return Ok(Calcit::Enum(ev));
      };
      let Some(variant) = enum_def.find_variant(variant_tag) else {
        return Ok(Calcit::Enum(ev));
      };
      let declared_payloads = variant.payload_types();
      if ev.extra.is_empty() && declared_payloads.len() == 1 {
        let p0 = instantiate_member_type(&declared_payloads[0], owner_ns, &subst, depth);
        if matches!(p0.as_ref(), CalcitTypeAnnotation::Unit) {
          return Ok(Calcit::Enum(CalcitEnumValue {
            tag: ev.tag,
            extra: Arc::from([Calcit::Unit]),
            sum_type: Some(Arc::clone(enum_def)),
          }));
        }
      }
      if ev.extra.len() != declared_payloads.len() {
        if ev.sum_type.is_none() {
          return Ok(Calcit::Enum(CalcitEnumValue {
            tag: ev.tag,
            extra: ev.extra,
            sum_type: Some(Arc::clone(enum_def)),
          }));
        }
        return Ok(Calcit::Enum(ev));
      }
      let extra = if declared_payloads.is_empty() {
        empty_enum_extra()
      } else {
        let mut rehydrated = Vec::with_capacity(declared_payloads.len());
        for (item, raw_pt) in ev.extra.iter().zip(declared_payloads.iter()) {
          let payload_ty = instantiate_member_type(raw_pt, owner_ns, &subst, depth);
          rehydrated.push(rehydrate_inner(item.clone(), &payload_ty, owner_ns, depth + 1, call_stack)?);
        }
        Arc::from(rehydrated)
      };
      Ok(Calcit::Enum(CalcitEnumValue {
        tag: ev.tag,
        extra,
        sum_type: Some(Arc::clone(enum_def)),
      }))
    }
    Calcit::Nil if enum_def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/Option") => {
      let inner_admits_nil = type_args.first().is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nil));
      if inner_admits_nil {
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::tag("some")),
          extra: Arc::from([Calcit::Nil]),
          sum_type: Some(Arc::clone(enum_def)),
        }))
      } else {
        Ok(build_nominal_option_none())
      }
    }
    other => Ok(other),
  }
}

#[cfg(test)]
mod tests {
  use std::sync::{Arc, Mutex};

  use super::*;
  use crate::builtins;
  use crate::calcit::{CalcitNumericRefinement, CalcitScope, CalcitSyntax};
  use crate::data::edn::edn_to_calcit;
  use crate::runner;
  use cirru_edn::{Edn, EdnMapView};

  static TEST_BRIDGE_LOCK: Mutex<()> = Mutex::new(());

  fn make_defwasm_import_fn(name: &str, params: &[&str], interface: &str, symbol: &str) -> Calcit {
    make_defwasm_import_fn_with_return(name, params, interface, symbol, DYNAMIC_TYPE.clone())
  }

  fn make_defwasm_import_fn_with_return(
    name: &str,
    params: &[&str],
    interface: &str,
    symbol: &str,
    return_type: Arc<CalcitTypeAnnotation>,
  ) -> Calcit {
    let sym = |s: &str| Calcit::Symbol {
      sym: Arc::from(s),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("app.main"),
        at_def: Arc::from(name),
      }),
      location: None,
    };
    let param_vec: Vec<Calcit> = params.iter().map(|p| sym(p)).collect();
    let param_list = Calcit::List(Arc::new(CalcitList::from(param_vec.as_slice())));
    let nodes = CalcitList::from(
      [
        sym(name),
        param_list,
        Calcit::Str(Arc::from(interface)),
        Calcit::Str(Arc::from(symbol)),
      ]
      .as_slice(),
    );
    let fn_val = builtins::handle_syntax(
      &CalcitSyntax::DefWasmImport,
      &nodes.view(),
      &CalcitScope::default(),
      "app.main",
      &CallStackList::default(),
    )
    .expect("defwasm-import should construct a Calcit::Fn");
    let Calcit::Fn { id, info } = fn_val else {
      panic!("expected Calcit::Fn");
    };
    let mut updated = (*info).clone();
    updated.return_type = return_type;
    Calcit::Fn {
      id,
      info: Arc::new(updated),
    }
  }

  fn make_point_struct_def() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("app.main/Point")),
      name: EdnTag::new("Point"),
      fields: Arc::new(vec![EdnTag::new("x"), EdnTag::new("y")]),
      declaration_fields: Some(Arc::new(vec![EdnTag::new("x"), EdnTag::new("y")])),
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32)),
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32)),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn make_point_value(point_def: &Arc<CalcitStructDef>, x: f64, y: f64) -> Calcit {
    Calcit::Struct(CalcitStructValue::from_values(
      Arc::clone(point_def),
      vec![Calcit::Number(x), Calcit::Number(y)],
    ))
  }

  fn make_raw_point_map(x: f64, y: f64) -> Calcit {
    let mut map = EdnMapView::default();
    map.insert(Edn::tag("x"), Edn::Number(x));
    map.insert(Edn::tag("y"), Edn::Number(y));
    edn_to_calcit(&Edn::Map(map), &Calcit::Nil)
  }

  #[test]
  fn unbound_defwasm_import_fails_with_e_wasm_import_unbound() {
    let _program_guard = program::lock_program_test_state();
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    let _cleared = WasmImportHostBridgeGuard::cleared();

    let imported_fn = make_defwasm_import_fn("host-add", &["a", "b"], "acme:math/ops@0.1.0", "add");
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let args = vec![Calcit::Number(10.0), Calcit::Number(32.0)];
    let err = runner::run_fn(&args, &info, &CallStackList::default()).expect_err("unbound defwasm-import must fail");
    assert_eq!(err.code.as_deref(), Some(WASM_IMPORT_UNBOUND_ERROR));
    assert!(err.msg.contains(WASM_IMPORT_UNBOUND_ERROR), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("acme:math/ops@0.1.0#add"), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("calcit_wasmtime"), "unexpected error: {}", err.msg);
    assert!(err.msg.contains("calcit wasi"), "unexpected error: {}", err.msg);

    let err_owned = runner::run_fn_owned(args, &info, &CallStackList::default()).expect_err("unbound run_fn_owned must fail");
    assert_eq!(err_owned.code.as_deref(), Some(WASM_IMPORT_UNBOUND_ERROR));
  }

  #[test]
  fn registered_host_bridge_receives_exact_interface_symbol_and_args() {
    let _program_guard = program::lock_program_test_state();
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    type CapturedCall = (String, String, Vec<Calcit>);
    let captured: Arc<Mutex<Vec<CapturedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = Arc::clone(&captured);

    let _guard = WasmImportHostBridgeGuard::install(Arc::new(move |iface, sym, args| {
      captured_ref
        .lock()
        .expect("lock captured")
        .push((iface.to_owned(), sym.to_owned(), args.to_vec()));
      match (iface, sym, args) {
        ("acme:math/ops@0.1.0", "add", [Calcit::Number(a), Calcit::Number(b)]) => Ok(Calcit::Number(a + b)),
        _ => Err(format!("unexpected call {iface}#{sym}")),
      }
    }));

    let imported_fn = make_defwasm_import_fn("host-add", &["a", "b"], "acme:math/ops@0.1.0", "add");
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let result = runner::run_fn(&[Calcit::Number(19.0), Calcit::Number(23.0)], &info, &CallStackList::default())
      .expect("bridged defwasm-import should succeed");
    assert_eq!(result, Calcit::Number(42.0));

    let result_owned = runner::run_fn_owned(vec![Calcit::Number(1.5), Calcit::Number(2.5)], &info, &CallStackList::default())
      .expect("bridged run_fn_owned should succeed");
    assert_eq!(result_owned, Calcit::Number(4.0));

    let calls = captured.lock().expect("lock captured");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "acme:math/ops@0.1.0");
    assert_eq!(calls[0].1, "add");
    assert_eq!(calls[0].2, vec![Calcit::Number(19.0), Calcit::Number(23.0)]);
    assert_eq!(calls[1].2, vec![Calcit::Number(1.5), Calcit::Number(2.5)]);
  }

  #[test]
  fn rehydrates_map_into_nominal_struct_with_nth_and_equality() {
    let _program_guard = program::lock_program_test_state();
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    // Deliberately use unsorted declaration order (:year, :day, :month) so alphabetical
    // field ordering (:day=0, :month=1, :year=2) is exercised by `&struct:nth`.
    let date_def = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("app.main/MiniDate")),
      name: EdnTag::new("MiniDate"),
      fields: Arc::new(vec![
        EdnTag::new("day"),
        EdnTag::new("month"),
        EdnTag::new("note"),
        EdnTag::new("year"),
      ]),
      declaration_fields: Some(Arc::new(vec![
        EdnTag::new("year"),
        EdnTag::new("month"),
        EdnTag::new("day"),
        EdnTag::new("note"),
      ])),
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
        CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::String)),
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32)),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let return_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::clone(&date_def), Arc::new(vec![])));

    let _guard = WasmImportHostBridgeGuard::install(Arc::new(move |iface, sym, _args| match (iface, sym) {
      ("acme:date/ops@0.1.0", "today") => {
        // Return a plain `Calcit::Map` (omitting optional `:note`) just like `calcit_wasmtime` EDN decoding.
        let mut map = EdnMapView::default();
        map.insert(Edn::tag("year"), Edn::Number(2026.0));
        map.insert(Edn::tag("month"), Edn::Number(12.0));
        map.insert(Edn::tag("day"), Edn::Number(26.0));
        Ok(edn_to_calcit(&Edn::Map(map), &Calcit::Nil))
      }
      _ => Err(format!("unexpected call {iface}#{sym}")),
    }));

    let imported_fn = make_defwasm_import_fn_with_return("today", &[], "acme:date/ops@0.1.0", "today", return_ty);
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let rehydrated = runner::run_fn(&[], &info, &CallStackList::default()).expect("bridged struct return should succeed");
    let expected_direct = Calcit::Struct(CalcitStructValue::from_values(
      Arc::clone(&date_def),
      vec![
        Calcit::Number(26.0),
        Calcit::Number(12.0),
        build_nominal_option_none(),
        Calcit::Number(2026.0),
      ],
    ));
    assert_eq!(rehydrated, expected_direct);

    // Verify `&struct:nth` works with both 2-arg and 3-arg (field-tag checked) forms!
    let year_val = builtins::structs::struct_nth(&[rehydrated.clone(), Calcit::Number(3.0), Calcit::tag("year")])
      .expect("&struct:nth index 3 :year must succeed");
    assert_eq!(year_val, Calcit::Number(2026.0));

    let day_val = builtins::structs::struct_nth(&[rehydrated.clone(), Calcit::Number(0.0)]).expect("&struct:nth index 0 must succeed");
    assert_eq!(day_val, Calcit::Number(26.0));

    // Also verify already-rehydrated `Calcit::Struct` is returned unchanged.
    let passthrough = rehydrate_wasm_host_value(
      rehydrated,
      &CalcitTypeAnnotation::Struct(Arc::clone(&date_def), Arc::new(vec![])),
      "app.main",
      &CallStackList::default(),
    )
    .expect("passthrough struct");
    assert_eq!(passthrough, expected_direct);
  }

  #[test]
  fn rehydrates_result_point_string_from_anonymous_edn_enum() {
    let _program_guard = program::lock_program_test_state();
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");
    let point_def = make_point_struct_def();
    let point_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::clone(&point_def), Arc::new(vec![])));
    let return_ty = CalcitTypeAnnotation::core_result_type(point_ty, Arc::new(CalcitTypeAnnotation::String));

    let _guard = WasmImportHostBridgeGuard::install(Arc::new(move |iface, sym, args| match (iface, sym, args) {
      ("acme:geo/ops@0.1.0", "locate", [Calcit::Bool(true)]) => {
        let mut rec = EdnMapView::default();
        rec.insert(Edn::tag("x"), Edn::Number(10.0));
        rec.insert(Edn::tag("y"), Edn::Number(20.0));
        Ok(edn_to_calcit(&Edn::enum_value("ok", vec![Edn::Map(rec)]), &Calcit::Nil))
      }
      ("acme:geo/ops@0.1.0", "locate", [Calcit::Bool(false)]) => {
        Ok(edn_to_calcit(&Edn::enum_value("err", vec![Edn::str("not found")]), &Calcit::Nil))
      }
      _ => Err(format!("unexpected call {iface}#{sym}")),
    }));

    let imported_fn = make_defwasm_import_fn_with_return("locate", &["ok?"], "acme:geo/ops@0.1.0", "locate", Arc::clone(&return_ty));
    let Calcit::Fn { info, .. } = imported_fn else {
      panic!("expected Calcit::Fn");
    };

    let ok_val =
      runner::run_fn(&[Calcit::Bool(true)], &info, &CallStackList::default()).expect("Result :ok Point rehydration should succeed");
    let expected_point = make_point_value(&point_def, 10.0, 20.0);
    let Calcit::Enum(ok_enum) = &ok_val else {
      panic!("expected Calcit::Enum for Result :ok, got {ok_val:?}");
    };
    assert_eq!(ok_enum.tag.as_ref(), &Calcit::tag("ok"));
    assert_eq!(
      ok_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("calcit.core/Result")
    );
    assert_eq!(ok_enum.extra.as_ref(), std::slice::from_ref(&expected_point));
    assert_eq!(
      builtins::structs::struct_nth(&[ok_enum.extra[0].clone(), Calcit::Number(1.0), Calcit::tag("y")])
        .expect("&struct:nth on Result :ok payload"),
      Calcit::Number(20.0)
    );

    let err_val = runner::run_fn_owned(vec![Calcit::Bool(false)], &info, &CallStackList::default())
      .expect("Result :err String rehydration should succeed");
    let Calcit::Enum(err_enum) = &err_val else {
      panic!("expected Calcit::Enum for Result :err, got {err_val:?}");
    };
    assert_eq!(err_enum.tag.as_ref(), &Calcit::tag("err"));
    assert_eq!(
      err_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("calcit.core/Result")
    );
    assert_eq!(err_enum.extra.as_ref(), &[Calcit::new_str("not found")]);

    // Also verify WIT `result<_, string>` (`Result Unit String`) fills `&unit` when EDN `:ok` has 0 payloads!
    let unit_result_ty =
      CalcitTypeAnnotation::core_result_type(Arc::new(CalcitTypeAnnotation::Unit), Arc::new(CalcitTypeAnnotation::String));
    let raw_empty_ok = edn_to_calcit(&Edn::enum_value("ok", vec![]), &Calcit::Nil);
    let rehydrated_unit_ok =
      rehydrate_wasm_host_value(raw_empty_ok, &unit_result_ty, "app.main", &CallStackList::default()).expect("Result Unit String");
    let Calcit::Enum(unit_ok_enum) = rehydrated_unit_ok else {
      panic!("expected Calcit::Enum");
    };
    assert_eq!(unit_ok_enum.extra.as_ref(), &[Calcit::Unit]);
  }

  #[test]
  fn rehydrates_option_point_list_point_tuple_and_tag_enum() {
    let _program_guard = program::lock_program_test_state();
    let point_def = make_point_struct_def();
    let point_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::clone(&point_def), Arc::new(vec![])));

    // 1. Option<Point>: (:some map) and (:none)
    let opt_point_ty = CalcitTypeAnnotation::core_option_type(Arc::clone(&point_ty));
    let raw_some = edn_to_calcit(
      &Edn::enum_value(
        "some",
        vec![crate::data::edn::calcit_to_edn(&make_raw_point_map(3.0, 4.0)).unwrap()],
      ),
      &Calcit::Nil,
    );
    let rehydrated_some =
      rehydrate_wasm_host_value(raw_some, &opt_point_ty, "app.main", &CallStackList::default()).expect("Option :some Point");
    let Calcit::Enum(some_enum) = rehydrated_some else {
      panic!("expected Calcit::Enum");
    };
    assert_eq!(
      some_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("calcit.core/Option")
    );
    assert_eq!(some_enum.tag.as_ref(), &Calcit::tag("some"));
    assert_eq!(some_enum.extra.as_ref(), &[make_point_value(&point_def, 3.0, 4.0)]);

    let raw_none = edn_to_calcit(&Edn::enum_value("none", vec![]), &Calcit::Nil);
    let rehydrated_none =
      rehydrate_wasm_host_value(raw_none, &opt_point_ty, "app.main", &CallStackList::default()).expect("Option :none");
    let Calcit::Enum(none_enum) = rehydrated_none else {
      panic!("expected Calcit::Enum");
    };
    assert_eq!(
      none_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("calcit.core/Option")
    );
    assert_eq!(none_enum.tag.as_ref(), &Calcit::tag("none"));
    assert!(none_enum.extra.is_empty());

    // 2. List<Point>
    let list_point_ty = Arc::new(CalcitTypeAnnotation::List(Arc::clone(&point_ty)));
    let raw_list = Calcit::List(Arc::new(CalcitList::Vector(vec![
      make_raw_point_map(1.0, 2.0),
      make_raw_point_map(5.0, 6.0),
    ])));
    let rehydrated_list =
      rehydrate_wasm_host_value(raw_list, &list_point_ty, "app.main", &CallStackList::default()).expect("List<Point>");
    assert_eq!(
      rehydrated_list,
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        make_point_value(&point_def, 1.0, 2.0),
        make_point_value(&point_def, 5.0, 6.0),
      ])))
    );

    // 3. Tuple<String, Point>
    let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::clone(&point_ty),
    ])));
    let raw_tuple = Calcit::List(Arc::new(CalcitList::Vector(vec![
      Calcit::new_str("origin"),
      make_raw_point_map(0.0, 0.0),
    ])));
    let rehydrated_tuple =
      rehydrate_wasm_host_value(raw_tuple, &tuple_ty, "app.main", &CallStackList::default()).expect("Tuple<String, Point>");
    assert_eq!(
      rehydrated_tuple,
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        Calcit::new_str("origin"),
        make_point_value(&point_def, 0.0, 0.0),
      ])))
    );

    // 4. Payloadless WIT enum / variant (`Calcit::Tag` -> nominal `Calcit::Enum`)
    let color_proto = CalcitStructValue::from_values(
      Arc::new(
        CalcitStructDef::from_fields(EdnTag::new("Color"), vec![EdnTag::new("green"), EdnTag::new("red")])
          .with_definition_ref("app.main", "Color"),
      ),
      vec![Calcit::Nil, Calcit::Nil],
    );
    let color_def = Arc::new(CalcitEnumDef::from_struct(color_proto).expect("Color enum"));
    let color_ty = Arc::new(CalcitTypeAnnotation::Enum(Arc::clone(&color_def), Arc::new(vec![])));
    let rehydrated_color =
      rehydrate_wasm_host_value(Calcit::tag("green"), &color_ty, "app.main", &CallStackList::default()).expect("Color :green");
    let Calcit::Enum(color_enum) = rehydrated_color else {
      panic!("expected Calcit::Enum");
    };
    assert_eq!(color_enum.tag.as_ref(), &Calcit::tag("green"));
    assert!(color_enum.extra.is_empty());
    assert_eq!(
      color_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("app.main/Color")
    );
  }

  #[test]
  fn fast_noop_preserves_allocations_for_primitives_list_of_primitives_and_dynamic() {
    let _program_guard = program::lock_program_test_state();
    let list_arc = Arc::new(CalcitList::Vector(vec![
      Calcit::Number(1.0),
      Calcit::Number(2.0),
      Calcit::Number(3.0),
    ]));
    let list_num_ty = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
    let out = rehydrate_wasm_host_value(
      Calcit::List(Arc::clone(&list_arc)),
      &list_num_ty,
      "app.main",
      &CallStackList::default(),
    )
    .expect("List<Number> fast no-op");
    let Calcit::List(out_arc) = out else {
      panic!("expected Calcit::List");
    };
    assert!(
      Arc::ptr_eq(&list_arc, &out_arc),
      "List<Number> fast path must not reallocate CalcitList"
    );

    // Dynamic preserves raw `Calcit::Map` untouched without converting or reallocating
    let raw_map = make_raw_point_map(7.0, 8.0);
    let dyn_out = rehydrate_wasm_host_value(
      raw_map.clone(),
      &CalcitTypeAnnotation::Dynamic,
      "app.main",
      &CallStackList::default(),
    )
    .expect("Dynamic fast no-op");
    assert_eq!(dyn_out, raw_map);
    assert!(matches!(dyn_out, Calcit::Map(_)));

    // String Arc identity preserved
    let s: Arc<str> = Arc::from("hello-wit");
    let str_out = rehydrate_wasm_host_value(
      Calcit::Str(Arc::clone(&s)),
      &CalcitTypeAnnotation::String,
      "app.main",
      &CallStackList::default(),
    )
    .expect("String fast no-op");
    let Calcit::Str(out_s) = str_out else {
      panic!("expected Calcit::Str");
    };
    assert!(Arc::ptr_eq(&s, &out_s));

    // Unit return type converts Nil from 0-result WIT functions into &unit
    let unit_out = rehydrate_wasm_host_value(Calcit::Nil, &CalcitTypeAnnotation::Unit, "app.main", &CallStackList::default())
      .expect("Unit rehydration");
    assert_eq!(unit_out, Calcit::Unit);
  }

  #[test]
  fn typed_ir_evaluator_rehydrates_wasm_import_nominal_return() {
    use crate::typed_ir::{
      TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedModule, TypedParam,
      TypedProgram,
    };
    use crate::typed_ir_eval::TypedIrEvaluator;
    use std::collections::BTreeMap;

    let _program_guard = program::lock_program_test_state();
    let _lock = TEST_BRIDGE_LOCK.lock().expect("lock bridge test");

    let point_def = make_point_struct_def();
    let point_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::clone(&point_def), Arc::new(vec![])));
    let return_ty = CalcitTypeAnnotation::core_result_type(point_ty, Arc::new(CalcitTypeAnnotation::String));

    let _guard = WasmImportHostBridgeGuard::install(Arc::new(move |iface, sym, args| match (iface, sym, args) {
      ("acme:geo/ops@0.1.0", "origin-shift", [Calcit::Number(dx)]) => {
        let mut rec = EdnMapView::default();
        rec.insert(Edn::tag("x"), Edn::Number(*dx));
        rec.insert(Edn::tag("y"), Edn::Number(99.0));
        Ok(edn_to_calcit(&Edn::enum_value("ok", vec![Edn::Map(rec)]), &Calcit::Nil))
      }
      _ => Err(format!("unexpected call {iface}#{sym}")),
    }));

    let ns: Arc<str> = Arc::from("app.main");
    let fn_name: Arc<str> = Arc::from("origin-shift");
    let typed_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("dx"),
        idx: 0,
        ty: Arc::new(CalcitTypeAnnotation::Number),
      }],
      rest_param: None,
      return_ty: Arc::clone(&return_ty),
      body: vec![],
      export_kind: TypedExportKind::WasmImport {
        module: "acme:geo/ops@0.1.0".to_owned(),
        symbol: "origin-shift".to_owned(),
      },
      is_async: false,
    };
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::clone(&fn_name),
      TypedDef {
        ns: Arc::clone(&ns),
        name: Arc::clone(&fn_name),
        schema: DYNAMIC_TYPE.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(typed_fn),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::clone(&ns),
      TypedModule {
        namespace: Arc::clone(&ns),
        defs,
      },
    );
    let typed_program = TypedProgram {
      modules,
      ..TypedProgram::default()
    };

    let call_expr = TypedExpr {
      ty: return_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::clone(&ns),
        callee_def: Arc::clone(&fn_name),
        args: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(7.0)),
          location: None,
        }],
      },
      location: None,
    };

    let mut evaluator = TypedIrEvaluator::new(&typed_program);
    let out = evaluator
      .eval_expr(&call_expr, &CalcitScope::default(), &ns, &CallStackList::default())
      .expect("TypedIrEvaluator WasmImport call should succeed");
    let Calcit::Enum(ok_enum) = out else {
      panic!("expected nominal Result enum from TypedIrEvaluator");
    };
    assert_eq!(ok_enum.tag.as_ref(), &Calcit::tag("ok"));
    assert_eq!(
      ok_enum.sum_type.as_ref().and_then(|d| d.definition_ref()).map(AsRef::as_ref),
      Some("calcit.core/Result")
    );
    assert_eq!(
      ok_enum.extra.as_ref(),
      std::slice::from_ref(&make_point_value(&point_def, 7.0, 99.0))
    );
  }
}
