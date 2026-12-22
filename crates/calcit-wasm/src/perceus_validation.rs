use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::{CalcitImport, CalcitUnionDef, MethodKind};
use calcit_core::{Calcit, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, program};

use crate::target::WasmTarget;

pub(crate) fn deterministic_namespace_order(program_data: &program::CompiledProgram, first: Option<&str>) -> Vec<String> {
  let mut namespaces = program_data.keys().map(|namespace| namespace.to_string()).collect::<Vec<_>>();
  namespaces.sort_unstable();
  if let Some(first) = first
    && let Ok(index) = namespaces.binary_search_by(|namespace| namespace.as_str().cmp(first))
  {
    let first = namespaces.remove(index);
    namespaces.insert(0, first);
  }
  namespaces
}

pub(crate) fn deterministic_definition_order(file: &program::CompiledFileData) -> Vec<(&Arc<str>, &program::CompiledDef)> {
  let mut definitions = file.defs.iter().collect::<Vec<_>>();
  definitions.sort_unstable_by_key(|(name, _)| *name);
  definitions
}

pub(crate) fn is_wasm_export_def(code: &Calcit) -> bool {
  matches!(code, Calcit::List(xs) if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _))))
}

pub(crate) fn is_quoted_leaf(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => {
      items.len() == 2
        && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && matches!(items.get(1), Some(Calcit::Symbol { .. }))
    }
    _ => false,
  }
}

pub fn validate_perceus_target_in_program(
  program_data: &program::CompiledProgram,
  reachable_namespaces: &HashSet<String>,
  retained_defs: Option<&HashSet<String>>,
  init_ns: &str,
  init_def: &str,
  is_wasi: bool,
) -> Result<(), String> {
  for namespace in deterministic_namespace_order(program_data, None) {
    if matches!(namespace.as_str(), "calcit.core" | "calcit.internal") || !reachable_namespaces.contains(namespace.as_str()) {
      continue;
    }
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (definition, compiled) in deterministic_definition_order(file) {
      if let Some(retained) = retained_defs
        && !retained.contains(&format!("{namespace}/{definition}"))
      {
        continue;
      }
      if program::lookup_def_ffi(&namespace, definition)
        .as_ref()
        .is_some_and(|ffi| calcit_core::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
      {
        return Err(format!(
          "E_WASM_TARGET: `{namespace}/{definition}` has a JavaScript implementation; WASM cannot lower this definition"
        ));
      }
      let mut visited = HashSet::new();
      let self_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{namespace}/{definition}")), Arc::new(vec![]));
      if let Some((union_name, member_name)) = find_external_object_union_in_annotation(&self_ref, &mut visited)
        .or_else(|| find_external_object_union_in_annotation(compiled.schema.as_ref(), &mut visited))
        .or_else(|| find_external_object_union_in_expr(&compiled.preprocessed_code, &mut visited))
      {
        return Err(format!(
          "E_WASM_TARGET: `{namespace}/{definition}` uses union `{union_name}` with external-object host trait member `{member_name}`; WASM/WASI cannot lower JavaScript host handles"
        ));
      }
      if def_uses_ffi_resource(compiled) {
        return Err(format!(
          "E_WASM_TARGET: `{namespace}/{definition}` uses native `FfiResource`; WASM/WASI cannot lower native resource-v1 handles"
        ));
      }
      if annotation_contains_js_promise(compiled.schema.as_ref(), &mut HashSet::new()) {
        return Err(format!(
          "E_WASM_TARGET: `{namespace}/{definition}` uses JavaScript host type `JsPromise`; WASM/WASI cannot lower JavaScript Promise handles"
        ));
      }
    }
  }
  let target = if is_wasi { WasmTarget::Wasi } else { WasmTarget::Core };
  if target == WasmTarget::Core {
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_clocks) {
      return Err("E_WASM_CAPABILITY: process clocks are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_wait) {
      return Err("E_WASM_CAPABILITY: wait-ms is unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_random) {
      return Err("E_WASM_CAPABILITY: secure-random-bytes is unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_read_dir) {
      return Err("E_WASM_CAPABILITY: filesystem directory reads are unavailable for the core WASM target".into());
    }
    if reachable_wasi_effect(program_data, init_ns, init_def, expr_uses_wasi_file) {
      return Err("E_WASM_CAPABILITY: filesystem effects are unavailable for the core WASM target".into());
    }
  }
  validate_reachable_wasm_runtime_constructs(program_data, init_ns, init_def, target)
}

pub(crate) fn find_external_object_union_in_union_def(
  union_def: &CalcitUnionDef,
  visited: &mut HashSet<Arc<str>>,
) -> Option<(String, String)> {
  let union_name: Arc<str> = union_def
    .definition_ref()
    .cloned()
    .unwrap_or_else(|| Arc::from(union_def.name.ref_str()));
  if !visited.insert(union_name.clone()) {
    return None;
  }
  let members = union_def.checked_members().ok()?;
  for member in members {
    if member.kind == calcit_core::calcit::union_def::UnionMemberKind::ExternalObject {
      return Some((union_name.to_string(), member.annotation.to_brief_string()));
    }
    if let Some(found) = find_external_object_union_in_annotation(member.annotation.as_ref(), visited) {
      return Some(found);
    }
  }
  None
}

pub(crate) fn find_external_object_union_in_annotation(
  annotation: &CalcitTypeAnnotation,
  visited: &mut HashSet<Arc<str>>,
) -> Option<(String, String)> {
  if let Some(union_def) = annotation.resolve_to_union() {
    return find_external_object_union_in_union_def(union_def.as_ref(), visited);
  }
  match annotation {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner)
    | CalcitTypeAnnotation::Variadic(inner) => find_external_object_union_in_annotation(inner.as_ref(), visited),
    CalcitTypeAnnotation::Map(key, value) => find_external_object_union_in_annotation(key.as_ref(), visited)
      .or_else(|| find_external_object_union_in_annotation(value.as_ref(), visited)),
    CalcitTypeAnnotation::Tuple(args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args) => args
      .iter()
      .find_map(|arg| find_external_object_union_in_annotation(arg.as_ref(), visited)),
    CalcitTypeAnnotation::Fn(signature) => signature
      .arg_types
      .iter()
      .find_map(|arg| find_external_object_union_in_annotation(arg.as_ref(), visited))
      .or_else(|| {
        signature
          .rest_type
          .as_ref()
          .and_then(|rest| find_external_object_union_in_annotation(rest.as_ref(), visited))
      })
      .or_else(|| find_external_object_union_in_annotation(signature.return_type.as_ref(), visited)),
    _ => None,
  }
}

pub(crate) fn find_external_object_union_in_expr(expr: &Calcit, visited: &mut HashSet<Arc<str>>) -> Option<(String, String)> {
  match expr {
    Calcit::Local(local) => find_external_object_union_in_annotation(local.type_info.as_ref(), visited),
    Calcit::UnionDef(union_def) => find_external_object_union_in_union_def(union_def.as_ref(), visited),
    Calcit::Method(
      _,
      MethodKind::Invoke(ty)
      | MethodKind::ExternalAccess(ty)
      | MethodKind::ExternalGet(ty)
      | MethodKind::ExternalSet(ty)
      | MethodKind::ExternalInvoke(ty),
    ) => find_external_object_union_in_annotation(ty.as_ref(), visited),
    Calcit::List(items) => items.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Fn { info, .. } => info.body.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Thunk(thunk) => find_external_object_union_in_expr(thunk.get_code(), visited),
    Calcit::Map(map) => map
      .iter()
      .find_map(|(k, v)| find_external_object_union_in_expr(k, visited).or_else(|| find_external_object_union_in_expr(v, visited))),
    Calcit::Set(set) => set.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    Calcit::Recur(args) => args.iter().find_map(|item| find_external_object_union_in_expr(item, visited)),
    _ => None,
  }
}

pub(crate) fn annotation_contains_ffi_resource(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> bool {
  match annotation {
    CalcitTypeAnnotation::FfiResource => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner)
    | CalcitTypeAnnotation::Variadic(inner) => annotation_contains_ffi_resource(inner, visited),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| annotation_contains_ffi_resource(item, visited)),
    CalcitTypeAnnotation::Map(k, v) => annotation_contains_ffi_resource(k, visited) || annotation_contains_ffi_resource(v, visited),
    CalcitTypeAnnotation::Fn(signature) => {
      signature.arg_types.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || annotation_contains_ffi_resource(&signature.return_type, visited)
        || signature
          .rest_type
          .as_deref()
          .is_some_and(|rest| annotation_contains_ffi_resource(rest, visited))
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, visited))
    }
    CalcitTypeAnnotation::StructDef(struct_def) => struct_def
      .field_types
      .iter()
      .any(|field| annotation_contains_ffi_resource(field, visited)),
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited))
        || enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, visited))
        })
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => enum_def.variants().iter().any(|variant| {
      variant
        .payload_types()
        .iter()
        .any(|payload| annotation_contains_ffi_resource(payload, visited))
    }),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if args.iter().any(|arg| annotation_contains_ffi_resource(arg, visited)) {
        return true;
      }
      if !visited.insert(name.clone()) {
        return false;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, visited));
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, visited))
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .any(|member| annotation_contains_ffi_resource(&member.annotation, visited));
        }
        return union_def
          .members()
          .iter()
          .any(|member| annotation_contains_ffi_resource(member, visited));
      }
      false
    }
    _ => false,
  }
}

pub(crate) fn annotation_contains_js_promise(annotation: &CalcitTypeAnnotation, visited: &mut HashSet<Arc<str>>) -> bool {
  match annotation {
    CalcitTypeAnnotation::JsPromise(_) => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::BufList(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::Variadic(inner) => annotation_contains_js_promise(inner, visited),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| annotation_contains_js_promise(item, visited)),
    CalcitTypeAnnotation::Map(k, v) => annotation_contains_js_promise(k, visited) || annotation_contains_js_promise(v, visited),
    CalcitTypeAnnotation::Fn(signature) => {
      signature.arg_types.iter().any(|arg| annotation_contains_js_promise(arg, visited))
        || annotation_contains_js_promise(&signature.return_type, visited)
        || signature
          .rest_type
          .as_deref()
          .is_some_and(|rest| annotation_contains_js_promise(rest, visited))
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      args.iter().any(|arg| annotation_contains_js_promise(arg, visited))
        || struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_js_promise(field, visited))
    }
    CalcitTypeAnnotation::StructDef(struct_def) => struct_def
      .field_types
      .iter()
      .any(|field| annotation_contains_js_promise(field, visited)),
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      args.iter().any(|arg| annotation_contains_js_promise(arg, visited))
        || enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_js_promise(payload, visited))
        })
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => enum_def.variants().iter().any(|variant| {
      variant
        .payload_types()
        .iter()
        .any(|payload| annotation_contains_js_promise(payload, visited))
    }),
    CalcitTypeAnnotation::TypeRef(name, args) => {
      if args.iter().any(|arg| annotation_contains_js_promise(arg, visited)) {
        return true;
      }
      if !visited.insert(name.clone()) {
        return false;
      }
      if let Some(struct_def) = annotation.resolve_to_struct() {
        return struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_js_promise(field, visited));
      }
      if let Some(enum_def) = annotation.resolve_to_enum() {
        return enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_js_promise(payload, visited))
        });
      }
      if let Some(union_def) = annotation.resolve_to_union() {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .any(|member| annotation_contains_js_promise(&member.annotation, visited));
        }
        return union_def
          .members()
          .iter()
          .any(|member| annotation_contains_js_promise(member, visited));
      }
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(annotation.clone()));
      if expanded.as_ref() != annotation {
        return annotation_contains_js_promise(expanded.as_ref(), visited);
      }
      false
    }
    _ => false,
  }
}

pub(crate) fn validate_reachable_wasm_runtime_constructs(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
) -> Result<(), String> {
  let definitions = program_data
    .iter()
    .flat_map(|(namespace, file)| {
      file
        .defs
        .iter()
        .map(move |(def_name, definition)| (definition.def_id, (namespace.as_ref(), def_name.as_ref(), definition)))
    })
    .collect::<HashMap<_, _>>();

  let mut pending = Vec::new();
  if let Some(entry) = program_data.get(init_ns).and_then(|file| file.defs.get(init_def)) {
    pending.push(entry.def_id);
  }
  for namespace in deterministic_namespace_order(program_data, None) {
    let Some(file) = program_data.get(namespace.as_str()) else {
      continue;
    };
    for (_, compiled) in deterministic_definition_order(file) {
      if is_wasm_export_def(&compiled.preprocessed_code) {
        pending.push(compiled.def_id);
      }
    }
  }

  let mut visited = HashSet::new();
  let mut reachable = Vec::new();
  while let Some(def_id) = pending.pop() {
    if !visited.insert(def_id) {
      continue;
    }
    let Some(&(ns, def_name, compiled)) = definitions.get(&def_id) else {
      continue;
    };
    reachable.push((ns, def_name, compiled));
    pending.extend(compiled.deps.iter().copied());
  }
  reachable.sort_by(|(ns_a, def_a, _), (ns_b, def_b, _)| (ns_a, def_a).cmp(&(ns_b, def_b)));

  for (ns, def_name, compiled) in reachable {
    let in_core_ns = matches!(ns, "calcit.core" | "calcit.internal");
    if in_core_ns && !def_name.starts_with("&calcit:test:") {
      continue;
    }
    if compiled.kind == program::CompiledDefKind::Macro
      || matches!(
        &compiled.preprocessed_code,
        Calcit::StructDef(_) | Calcit::EnumDef(_) | Calcit::UnionDef(_) | Calcit::Trait(_) | Calcit::Impl(_)
      )
    {
      continue;
    }
    let is_entry = ns == init_ns && def_name == init_def;
    let label = format!("`{ns}/{def_name}`");
    let unsupported = if matches!(compiled.kind, program::CompiledDefKind::Value | program::CompiledDefKind::LazyValue) {
      find_unsupported_wasm_runtime_construct_in_top_level_value(&compiled.preprocessed_code, &label, target)
    } else {
      find_unsupported_wasm_runtime_construct_for_target(&compiled.preprocessed_code, &label, target)
    };
    if let Some(err) = unsupported {
      if is_entry {
        return Err(err);
      }
      if matches!(compiled.kind, program::CompiledDefKind::Value | program::CompiledDefKind::LazyValue) {
        return Err(format!("E_WASM_TARGET: imported value `{ns}/{def_name}` cannot compile: {err}"));
      }
      let code = if target == WasmTarget::Wasi {
        "E_WASI_COMMAND"
      } else {
        "E_WASM_TARGET"
      };
      return Err(format!("{code}: reachable `{ns}/{def_name}` cannot compile: {err}"));
    }
  }
  Ok(())
}

fn is_top_level_struct_or_enum_def(expr: &Calcit, expected_enum: bool) -> bool {
  match expr {
    Calcit::StructDef(_) => !expected_enum,
    Calcit::EnumDef(_) => expected_enum,
    Calcit::List(items) => matches!(
      items.first(),
      Some(Calcit::Proc(proc))
        if (!expected_enum && *proc == CalcitProc::NativeStructNew)
          || (expected_enum && *proc == CalcitProc::NativeEnumNew)
    ),
    _ => false,
  }
}

fn find_unsupported_wasm_runtime_construct_in_top_level_value(expr: &Calcit, label: &str, target: WasmTarget) -> Option<String> {
  if let Calcit::List(items) = expr {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        return items
          .get(2)
          .and_then(|init| find_unsupported_wasm_runtime_construct_for_target(init, label, target));
      }
      Some(Calcit::Proc(
        CalcitProc::NativeStructNew | CalcitProc::NativeEnumNew | CalcitProc::NativeUnionNew | CalcitProc::NativeTraitNew,
      )) => {
        return None;
      }
      Some(Calcit::Proc(CalcitProc::NativeImplNew)) => {
        return items.iter().skip(1).find_map(|item| {
          // Compile-time associated type bindings (`([] :&associated-types ...)`) are erased before codegen.
          if let Calcit::List(pair) = item {
            let offset = usize::from(matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List))));
            if matches!(pair.get(offset), Some(Calcit::Tag(tag)) if tag.ref_str() == "&associated-types") {
              return None;
            }
          }
          find_unsupported_wasm_runtime_construct_for_target(item, label, target)
        });
      }
      Some(Calcit::Proc(proc @ (CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits))) => {
        let expected_enum = *proc == CalcitProc::NativeEnumImplTraits;
        let Some(target_def) = items.get(1) else {
          return Some(format!(
            "E_WASM_TARGET: {label} uses `{proc}` without a top-level nominal definition; attach traits statically with `(:impls ...)` and `defimpl`"
          ));
        };
        if !is_top_level_struct_or_enum_def(target_def, expected_enum) {
          return find_unsupported_wasm_runtime_construct_for_target(target_def, label, target).or_else(|| {
            Some(format!(
              "E_WASM_TARGET: {label} uses dynamic `{proc}`, which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl`"
            ))
          });
        }
        return items
          .iter()
          .skip(2)
          .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target));
      }
      _ => {}
    }
  }
  find_unsupported_wasm_runtime_construct_for_target(expr, label, target)
}

pub(crate) fn find_unsupported_wasm_runtime_construct_in_body(exprs: &[Calcit], label: &str, target: WasmTarget) -> Option<String> {
  let executable = exprs
    .iter()
    .filter(|expr| !calcit_core::builtins::syntax::is_function_metadata_hint(expr))
    .collect::<Vec<_>>();
  for (idx, expr) in executable.iter().enumerate() {
    let is_last = idx + 1 == executable.len();
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(expr, label, target) {
      return Some(err);
    }
  }
  None
}

pub(crate) fn find_unsupported_wasm_runtime_construct_for_target(expr: &Calcit, label: &str, target: WasmTarget) -> Option<String> {
  match expr {
    Calcit::Syntax(
      syn @ (CalcitSyntax::Try | CalcitSyntax::JsCast | CalcitSyntax::TryJsCast | CalcitSyntax::TryJs | CalcitSyntax::ToJsDict),
      _,
    ) => {
      if *syn == CalcitSyntax::Try {
        Some(format!(
          "E_WASM_TARGET: {label} uses `try`, which is not supported on WASM/WASI; return nominal `Result<T, E>` (`Result :ok` / `Result :err` with `let?` / `match`) or `Option` for recoverable errors, reserve `raise` for unrecoverable traps, and use `:expect-trap` for trap tests"
        ))
      } else {
        Some(format!("E_WASM_TARGET: {label} uses `{syn}`, which is not supported on WASM/WASI"))
      }
    }
    Calcit::Syntax(
      syn @ (CalcitSyntax::Macroexpand | CalcitSyntax::Macroexpand1 | CalcitSyntax::MacroexpandAll | CalcitSyntax::Gensym),
      _,
    ) => Some(format!(
      "E_WASM_TARGET: {label} uses native-only syntax `{syn}`, which is not supported on WASM/WASI; expand code at compile time with `defmacro` instead"
    )),
    Calcit::Syntax(syn @ (CalcitSyntax::Quote | CalcitSyntax::Quasiquote), _) => Some(format!(
      "E_WASM_TARGET: {label}: unsupported runtime {syn} value in WASM; use compile-time macros (`defmacro`) or Static Core data (`Tag`, `Struct`, `Enum`) instead"
    )),
    Calcit::Syntax(CalcitSyntax::Defref, _) => Some(format!(
      "E_WASM_TARGET: {label} uses local `defref`, which is not supported on WASM/WASI; declare `defref` only at top level for module state or pass immutable values across pure functions"
    )),
    Calcit::Proc(CalcitProc::Ref) if target == WasmTarget::Wasi => Some(format!(
      "E_WASM_TARGET: {label} uses local mutable `ref`, which is not supported in the WASI microservice profile; pass immutable values across pure functions or use top-level `defref` for module state"
    )),
    Calcit::Proc(CalcitProc::RegisterCalcitBuiltinImpls) => Some(format!(
      "E_WASM_TARGET: {label}: runtime builtin impl registration must be eliminated before WASM codegen"
    )),
    Calcit::Proc(CalcitProc::NativeEnumValidate) => {
      Some(format!("E_WASM_TARGET: {label}: runtime enum validation is not supported in WASM"))
    }
    Calcit::Proc(
      proc @ (CalcitProc::NativeStructNew
      | CalcitProc::NativeEnumNew
      | CalcitProc::NativeUnionNew
      | CalcitProc::NativeTraitNew
      | CalcitProc::NativeImplNew),
    ) => Some(format!(
      "E_WASM_TARGET: {label} uses dynamic type or trait creation (`{proc}`), which is not supported on WASM/WASI; declare `defstruct`, `defenum`, `defunion`, `deftrait`, and `defimpl` as top-level nominal definitions"
    )),
    Calcit::Proc(CalcitProc::NativeLooseStruct) => Some(format!(
      "E_WASM_TARGET: {label} uses untyped loose struct `?{{}}`, which is not supported on WASM/WASI; declare a top-level nominal `defstruct` instead"
    )),
    Calcit::Proc(proc @ (CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)) => Some(format!(
      "E_WASM_TARGET: {label} uses local `{proc}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)"
    )),
    Calcit::Proc(
      proc @ (CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt
      | CalcitProc::NativeJsCallableCheck),
    ) => Some(format!("E_WASM_TARGET: {label} uses `{proc}`, which is not supported on WASM/WASI")),
    Calcit::Proc(
      proc @ (CalcitProc::NativeGetDefDoc
      | CalcitProc::NativeGetDefSchema
      | CalcitProc::FormatToCirru
      | CalcitProc::NativeExtractCodeIntoEdn
      | CalcitProc::NativeDataToCode
      | CalcitProc::NativeStructTryToMap
      | CalcitProc::NativeInspectType
      | CalcitProc::NativeGetOs
      | CalcitProc::NativeGetCalcitBackend),
    ) => Some(format!(
      "E_WASM_TARGET: {label}: unsupported proc in WASM: {proc}; use compile-time macros (`defmacro`) or typed Static Core codecs (`try-parse-cirru-edn-as`, `format-cirru-edn`) instead of runtime AST or metadata reflection"
    )),
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core"
        && matches!(
          import.def.as_ref(),
          "js-value:from"
            | "js-value:as-string"
            | "js-value:as-number"
            | "js-value:as-bool"
            | "js-value:as-object"
            | "js-value:as-array"
            | "js-value:as-buffer"
            | "js-value:as-callable"
            | "js-value:nullish?"
        ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses `calcit.core/{}`, which is a JavaScript (`:js-ffi`) host boundary not supported on WASM/WASI",
        import.def
      ))
    }
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core" && matches!(import.def.as_ref(), "try-struct->map" | "&struct:try-to-map") =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses wire-struct extractor `calcit.core/{}`, which is not supported on WASM/WASI; decode closed nominal data with `try-parse-cirru-edn-as` or `try-decode-map-as` instead",
        import.def
      ))
    }
    Calcit::Import(import)
      if import.ns.as_ref() == "calcit.core"
        && matches!(
          import.def.as_ref(),
          "impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" | "&struct:impl-traits" | "&enum:impl-traits"
        ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses local `{}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)",
        import.def
      ))
    }
    Calcit::Import(import) if import.ns.as_ref() == "calcit.core" && matches!(import.def.as_ref(), "format-to-cirru") => Some(format!(
      "E_WASM_TARGET: {label} uses Cirru AST reflection `calcit.core/{}`, which is not supported on WASM/WASI; use compile-time macros (`defmacro`) or typed Static Core codecs (`try-parse-cirru-edn-as`, `format-cirru-edn`) instead",
      import.def
    )),
    Calcit::Symbol { sym, .. }
      if matches!(
        sym.as_ref(),
        "impl-traits" | "&struct-def:impl-traits" | "&enum-def:impl-traits" | "&struct:impl-traits" | "&enum:impl-traits"
      ) =>
    {
      Some(format!(
        "E_WASM_TARGET: {label} uses local `{sym}` (`impl-traits`), which is not supported on WASM/WASI; attach traits statically at top level with `(:impls ...)` and `defimpl` (or use `dyn:box` with `(Dyn Trait)`)"
      ))
    }
    Calcit::Fn { info, .. } => find_unsupported_wasm_runtime_construct_in_body(&info.body, label, target),
    Calcit::Thunk(thunk) => find_unsupported_wasm_runtime_construct_for_target(thunk.get_code(), label, target),
    Calcit::Recur(items) => items
      .iter()
      .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
    Calcit::List(list) => {
      let items: Vec<&Calcit> = list.iter().collect();
      match items.first().copied() {
        Some(Calcit::Syntax(CalcitSyntax::HintFn | CalcitSyntax::Defmacro, _)) => None,
        Some(Calcit::Syntax(CalcitSyntax::Quote, _)) if is_quoted_leaf(expr) => None,
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) if items.len() >= 4 => {
          let body: Vec<Calcit> = items[3..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label, target)
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          if let Calcit::List(binding) = items[1]
            && binding.len() == 2
            && let Some(rhs) = binding.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct_for_target(rhs, label, target)
          {
            return Some(err);
          }
          let body: Vec<Calcit> = items[2..].iter().map(|it| (*it).clone()).collect();
          find_unsupported_wasm_runtime_construct_in_body(&body, label, target)
        }
        Some(Calcit::Syntax(
          CalcitSyntax::AssertType
          | CalcitSyntax::AssertTraits
          | CalcitSyntax::UnsafeCoerce
          | CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs
          | CalcitSyntax::DynBox
          | CalcitSyntax::AnyDowncast
          | CalcitSyntax::AnyBox,
          _,
        )) => items
          .get(1)
          .and_then(|value| find_unsupported_wasm_runtime_construct_for_target(value, label, target)),
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          if let Some(scrutinee) = items.get(1)
            && let Some(err) = find_unsupported_wasm_runtime_construct_for_target(scrutinee, label, target)
          {
            return Some(err);
          }
          if items.len() == 4
            && matches!(items.get(2), Some(Calcit::EnumDef(_)))
            && let Some(Calcit::List(branches)) = items.get(3)
          {
            for branch in branches.iter() {
              if let Calcit::List(parts) = branch
                && parts.len() >= 2
              {
                let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
                if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label, target) {
                  return Some(err);
                }
              } else if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(branch, label, target) {
                return Some(err);
              }
            }
            return None;
          }
          for branch in items.iter().skip(2) {
            if let Calcit::List(parts) = branch
              && parts.len() >= 2
            {
              let body: Vec<Calcit> = parts.iter().skip(1).cloned().collect();
              if let Some(err) = find_unsupported_wasm_runtime_construct_in_body(&body, label, target) {
                return Some(err);
              }
            } else if let Some(err) = find_unsupported_wasm_runtime_construct_for_target(branch, label, target) {
              return Some(err);
            }
          }
          None
        }
        Some(Calcit::Proc(CalcitProc::FormatToLisp | CalcitProc::PrStr)) => {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          items
            .iter()
            .skip(1)
            .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target))
        }
        Some(Calcit::Import(import))
          if import.ns.as_ref() == "calcit.core" && matches!(import.def.as_ref(), "format-to-lisp" | "to-lispy-string") =>
        {
          if items.len() == 2
            && let Calcit::List(quoted) = items[1]
            && matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          {
            return None;
          }
          items
            .iter()
            .skip(1)
            .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target))
        }
        _ => items
          .into_iter()
          .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
      }
    }
    Calcit::Map(map) => map.iter().find_map(|(k, v)| {
      find_unsupported_wasm_runtime_construct_for_target(k, label, target)
        .or_else(|| find_unsupported_wasm_runtime_construct_for_target(v, label, target))
    }),
    Calcit::Set(set) => set
      .iter()
      .find_map(|item| find_unsupported_wasm_runtime_construct_for_target(item, label, target)),
    _ => None,
  }
}

pub(crate) fn def_uses_ffi_resource(compiled: &program::CompiledDef) -> bool {
  let mut visited = HashSet::new();
  if annotation_contains_ffi_resource(compiled.schema.as_ref(), &mut visited) {
    return true;
  }
  if let Some(type_def) = calcit_core::calcit::type_annotation::resolve_type_def_from_code(&compiled.preprocessed_code) {
    match type_def {
      Calcit::StructDef(struct_def) => {
        return struct_def
          .field_types
          .iter()
          .any(|field| annotation_contains_ffi_resource(field, &mut visited));
      }
      Calcit::EnumDef(enum_def) => {
        return enum_def.variants().iter().any(|variant| {
          variant
            .payload_types()
            .iter()
            .any(|payload| annotation_contains_ffi_resource(payload, &mut visited))
        });
      }
      Calcit::UnionDef(union_def) => {
        if let Ok(members) = union_def.checked_members() {
          return members
            .iter()
            .any(|member| annotation_contains_ffi_resource(&member.annotation, &mut visited));
        }
        return union_def
          .members()
          .iter()
          .any(|member| annotation_contains_ffi_resource(member, &mut visited));
      }
      _ => {}
    }
  }
  false
}

pub(crate) fn expr_uses_wasi_file(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_file),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_file),
    Calcit::Proc(
      CalcitProc::NativeFsReadText
      | CalcitProc::NativeFsWriteText
      | CalcitProc::NativeFsReadBytes
      | CalcitProc::NativeFsWriteBytes
      | CalcitProc::NativeFsExists
      | CalcitProc::NativeFsCreateDirAll
      | CalcitProc::NativeFsRemoveFile
      | CalcitProc::NativeFsRename,
    ) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core"
        && matches!(
          def.as_ref(),
          "fs-path:read-text"
            | "fs-path:write-text"
            | "fs-path:read-bytes"
            | "fs-path:write-bytes"
            | "fs-path:exists?"
            | "fs-path:create-dir-all"
            | "fs-path:remove-file"
            | "fs-path:rename"
        )
    }
    Calcit::Method(name, MethodKind::Invoke(receiver)) => {
      matches!(
        name.as_ref(),
        "read-text" | "write-text!" | "read-bytes" | "write-bytes!" | "exists?" | "create-dir-all!" | "remove-file!" | "rename!"
      ) && matches!(receiver.as_ref(), CalcitTypeAnnotation::TypeRef(type_name, _) if type_name.as_ref() == "calcit.core/FsPath")
    }
    _ => false,
  }
}

pub(crate) fn expr_uses_wasi_read_dir(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_read_dir),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_read_dir),
    Calcit::Proc(CalcitProc::NativeFsReadDir) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "fs-path:read-dir" | "fs-path:walk-dir" | "try-read-dir")
    }
    Calcit::Method(name, MethodKind::Invoke(receiver)) => {
      name.as_ref() == "read-dir"
        && matches!(receiver.as_ref(), CalcitTypeAnnotation::TypeRef(type_name, _) if type_name.as_ref() == "calcit.core/FsPath")
    }
    _ => false,
  }
}

pub(crate) fn expr_uses_wasi_clocks(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_clocks),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_clocks),
    Calcit::Proc(CalcitProc::UnixTimeMs | CalcitProc::MonotonicTimeMs) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "unix-time-ms" | "monotonic-time-ms")
    }
    _ => false,
  }
}

pub(crate) fn expr_uses_wasi_wait(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_wait),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_wait),
    Calcit::Proc(CalcitProc::NativeWaitMs) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "wait-ms",
    _ => false,
  }
}

pub(crate) fn expr_uses_wasi_random(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_wasi_random),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_wasi_random),
    Calcit::Proc(CalcitProc::NativeSecureRandomBytes) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == "calcit.core" && def.as_ref() == "secure-random-bytes",
    _ => false,
  }
}

pub(crate) fn reachable_wasi_effect(
  program_data: &program::CompiledProgram,
  init_ns: &str,
  init_def: &str,
  uses_effect: fn(&Calcit) -> bool,
) -> bool {
  let definitions = program_data
    .iter()
    .flat_map(|(namespace, file)| {
      file
        .defs
        .iter()
        .map(move |(def_name, definition)| (definition.def_id, (namespace.as_ref(), def_name.as_ref(), definition)))
    })
    .collect::<HashMap<_, _>>();
  let Some(entry) = program_data.get(init_ns).and_then(|file| file.defs.get(init_def)) else {
    return false;
  };
  let mut pending = vec![entry.def_id];
  let mut visited = HashSet::new();
  while let Some(id) = pending.pop() {
    if !visited.insert(id) {
      continue;
    }
    let Some((namespace, def_name, definition)) = definitions.get(&id) else {
      continue;
    };
    if (*namespace != "calcit.core" || def_name.starts_with("&calcit:test:")) && uses_effect(&definition.preprocessed_code) {
      return true;
    }
    pending.extend(definition.deps.iter().copied());
  }
  false
}
