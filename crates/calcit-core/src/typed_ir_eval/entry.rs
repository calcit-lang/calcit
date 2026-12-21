use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitTypeAnnotation, is_bundled_core_ns};
use crate::call_stack::CallStackList;
use crate::program;
use crate::runner;
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedProgram, audit_static_core_ir,
  format_location_suffix_with_origin, lower_compiled_program,
};
use crate::typed_ir_lint::{CoreLintError, CoreLintReport, lint_typed_program};
use crate::typed_ir_opt::{TypedIrOptStats, optimize_typed_program};

use super::{
  NATIVE_TYPED_IR_ENV, NATIVE_TYPED_IR_ERROR_CODE, NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT, NATIVE_TYPED_IR_UNSUPPORTED_CODE,
  NativeTypedIrMode, TypedIrEvaluator, native_typed_ir_mode,
};

/// Result of lowering, optimizing, and verifying a Native entrypoint against Typed Core IR + Core Lint.
#[derive(Clone, Debug)]
pub struct VerifiedNativeTypedProgram {
  pub program: TypedProgram,
  pub lint_report: CoreLintReport,
  pub opt_stats: TypedIrOptStats,
}

/// Collect the `(ns, def)` pairs reachable from `(init_ns, init_def)` within `program.modules`.
fn collect_reachable_defs(program: &TypedProgram, init_ns: &str, init_def: &str) -> BTreeSet<(Arc<str>, Arc<str>)> {
  let mut visited: BTreeSet<(Arc<str>, Arc<str>)> = BTreeSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = vec![(Arc::from(init_ns), Arc::from(init_def))];

  while let Some((ns, def_name)) = queue.pop() {
    if !visited.insert((ns.clone(), def_name.clone())) {
      continue;
    }
    let Some(module) = program.modules.get(ns.as_ref()) else {
      continue;
    };
    let Some(def) = module.defs.get(def_name.as_ref()) else {
      continue;
    };
    collect_refs_in_def(def, program, &mut queue);
  }

  // Always retain nominal type/trait/impl declarations in reached non-core namespaces so
  // Core Lint and runtime trait dispatch have complete static metadata without pulling
  // unrelated bundled core impls into single-definition core tests.
  let reached_namespaces: HashSet<Arc<str>> = visited
    .iter()
    .map(|(ns, _)| ns.clone())
    .filter(|ns| !is_bundled_core_ns(ns.as_ref()))
    .collect();
  let mut extra_impl_queue = Vec::new();
  for ns in &reached_namespaces {
    if let Some(module) = program.modules.get(ns.as_ref()) {
      for (def_name, def) in &module.defs {
        if matches!(
          def.kind,
          TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) | TypedDefKind::ImplDef(_)
        ) && visited.insert((ns.clone(), def_name.clone()))
        {
          collect_refs_in_def(def, program, &mut extra_impl_queue);
        }
      }
    }
  }
  while let Some((ns, def_name)) = extra_impl_queue.pop() {
    if !visited.insert((ns.clone(), def_name.clone())) {
      continue;
    }
    if let Some(def) = program.modules.get(ns.as_ref()).and_then(|m| m.defs.get(def_name.as_ref())) {
      collect_refs_in_def(def, program, &mut extra_impl_queue);
    }
  }

  visited
}

fn push_ref_if_in_program(program: &TypedProgram, ns: &Arc<str>, def: &Arc<str>, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  if program.modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def.as_ref())) {
    out.push((ns.clone(), def.clone()));
  }
}

fn collect_refs_in_def(def: &TypedDef, program: &TypedProgram, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match &def.kind {
    TypedDefKind::Function(func) => {
      for expr in &func.body {
        collect_refs_in_expr(expr, program, out);
      }
    }
    TypedDefKind::GlobalRef { init, .. } => collect_refs_in_expr(init, program, out),
    TypedDefKind::Const(expr) => collect_refs_in_expr(expr, program, out),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, method_expr) in &impl_def.methods {
        collect_refs_in_expr(method_expr, program, out);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

fn collect_refs_in_expr(expr: &TypedExpr, program: &TypedProgram, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::GlobalRef { ns, def, .. } => push_ref_if_in_program(program, ns, def, out),
    TypedExprKind::Let { init, body, .. } => {
      collect_refs_in_expr(init, program, out);
      for item in body {
        collect_refs_in_expr(item, program, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_refs_in_expr(cond, program, out);
      collect_refs_in_expr(then_branch, program, out);
      collect_refs_in_expr(else_branch, program, out);
    }
    TypedExprKind::Recur(args) | TypedExprKind::TupleLiteral { elements: args } | TypedExprKind::Do(args) => {
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      push_ref_if_in_program(program, callee_ns, callee_def, out);
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_refs_in_expr(callee, program, out);
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_refs_in_expr(receiver, program, out);
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_refs_in_expr(trait_ref, program, out);
      collect_refs_in_expr(receiver, program, out);
      for arg in args {
        collect_refs_in_expr(arg, program, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        collect_refs_in_expr(value, program, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_refs_in_expr(target, program, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_refs_in_expr(target, program, out);
      for upd in updates {
        collect_refs_in_expr(&upd.value, program, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        collect_refs_in_expr(payload, program, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_refs_in_expr(scrutinee, program, out);
      for arm in arms {
        collect_refs_in_expr(&arm.body, program, out);
      }
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        collect_refs_in_expr(elem, program, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_refs_in_expr(k, program, out);
        collect_refs_in_expr(v, program, out);
      }
    }
    TypedExprKind::Lambda(func) => {
      for item in &func.body {
        collect_refs_in_expr(item, program, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_refs_in_expr(target, program, out);
      collect_refs_in_expr(value, program, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| collect_refs_in_expr(child, program, out));
    }
  }
}

fn format_core_lint_errors(errors: &[CoreLintError]) -> String {
  errors
    .iter()
    .map(|err| {
      format!(
        "{}{} [{}]: {}",
        err.owner,
        format_location_suffix_with_origin(err.location.as_ref(), err.location_inherited),
        err.kind,
        err.message
      )
    })
    .collect::<Vec<_>>()
    .join("\n  - ")
}

fn snapshot_entry_compiled_program() -> Result<program::CompiledProgram, CalcitErr> {
  // Speculative nominal/impl compilation inside `clone_entry_compiled_program_snapshot`
  // must not leave unchecked non-bundled sibling defs in `PROGRAM_COMPILED_DATA_STATE`,
  // while keeping the bundled `calcit.core` compiled cache warm across tests.
  let prior_non_bundled = program::snapshot_non_bundled_compiled_keys();
  let snapshot_result = program::clone_entry_compiled_program_snapshot();
  program::prune_new_non_bundled_compiled_keys(&prior_non_bundled);
  snapshot_result.map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!("failed to snapshot compiled program for Native Typed Core IR: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    )
  })
}

/// Snapshot the entry-relevant compiled program and lower it to [`TypedProgram`]
/// covering all non-core namespaces plus any explicitly requested `extra_namespaces`.
fn snapshot_and_lower_entry_program(extra_namespaces: &[&str], label: &str) -> Result<TypedProgram, CalcitErr> {
  let compiled = snapshot_entry_compiled_program()?;
  let mut target_namespaces: HashSet<String> = compiled
    .keys()
    .filter(|ns| !is_bundled_core_ns(ns.as_ref()) || extra_namespaces.contains(&ns.as_ref()))
    .map(|ns| ns.to_string())
    .collect();
  for ns in extra_namespaces {
    target_namespaces.insert((*ns).to_owned());
  }

  lower_compiled_program(&compiled, Some(&target_namespaces)).map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("Native Typed Core IR lowering failed for `{label}`: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    )
  })
}

/// Fast path for bundled-core synthetic tests (`calcit.core/&calcit:test:<n>`):
/// snapshot only the transitive compiled closure of the test, lower without
/// lowering sibling bundled-core bodies, and expose sibling core schemas in
/// `external_schemas` for Core Lint.
fn snapshot_and_lower_core_synthetic_test(init_ns: &str, init_def: &str) -> Result<TypedProgram, CalcitErr> {
  let closure = program::clone_compiled_core_test_closure(init_ns, init_def);
  let compiled = if closure.get(init_ns).is_some_and(|file| file.defs.contains_key(init_def)) {
    closure
  } else {
    snapshot_entry_compiled_program()?
  };

  let target_namespaces: HashSet<String> = compiled
    .keys()
    .filter(|ns| !is_bundled_core_ns(ns.as_ref()))
    .map(|ns| ns.to_string())
    .collect();

  let mut typed_program = lower_compiled_program(&compiled, Some(&target_namespaces)).map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("Native Typed Core IR lowering failed for `{init_ns}/{init_def}`: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    )
  })?;

  // For bundled-core synthetic tests, sibling core defs were not lowered into
  // `typed_program.modules`; expose their schemas in `external_schemas` so
  // Core Lint has the exact same type metadata as the full-lower-then-prune path.
  for (ns, file) in &compiled {
    if !is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    let lowered_defs = typed_program.modules.get(ns.as_ref()).map(|m| &m.defs);
    for (def_name, entry) in &file.defs {
      if lowered_defs.is_some_and(|defs| defs.contains_key(def_name.as_ref())) {
        continue;
      }
      let fallback_ty = match &entry.preprocessed_code {
        Calcit::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
        Calcit::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
        _ => {
          if let Some(trait_def) = runner::preprocess::lookup_source_backed_trait_def(ns, def_name) {
            Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(trait_def)))
          } else {
            entry.schema.clone()
          }
        }
      };
      if !matches!(fallback_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        typed_program
          .external_schemas
          .entry((ns.clone(), def_name.clone()))
          .or_insert(fallback_ty);
      }
    }
  }

  Ok(typed_program)
}

/// Prune an already-lowered [`TypedProgram`] to the static closure reachable from `(init_ns, init_def)`.
fn prune_lowered_entry_program(mut typed_program: TypedProgram, init_ns: &str, init_def: &str) -> TypedProgram {
  // Prune to the entry-reachable static closure so unrelated sibling definitions do not
  // pollute per-entry verification, while keeping every definition reachable from the entry.
  // For synthetic definition-attached `:tests` living inside a bundled core namespace
  // (`calcit.core/&calcit:test:<n>`), treat only the test wrapper itself as the lowered
  // unit and move sibling bundled core schemas into `external_schemas`, matching how user
  // namespaces call `calcit.core` definitions without auditing core's internal bodies.
  let is_core_synthetic_test = is_bundled_core_ns(init_ns) && init_def.starts_with("&calcit:test:");
  let reachable = if is_core_synthetic_test {
    let mut kept: BTreeSet<(Arc<str>, Arc<str>)> = BTreeSet::new();
    let mut queue: Vec<(Arc<str>, Arc<str>)> = vec![(Arc::from(init_ns), Arc::from(init_def))];
    while let Some((ns, def_name)) = queue.pop() {
      if !kept.insert((ns.clone(), def_name.clone())) {
        continue;
      }
      if let Some(def) = typed_program.modules.get(ns.as_ref()).and_then(|m| m.defs.get(def_name.as_ref())) {
        let mut refs = Vec::new();
        collect_refs_in_def(def, &typed_program, &mut refs);
        for (ref_ns, ref_def) in refs {
          // Retain synthetic `:impl-` callables generated by method devirtualization
          // (not present in static `CORE_STDLIB_INDEX`), while moving ordinary bundled
          // core definitions to `external_schemas`.
          if !is_bundled_core_ns(ref_ns.as_ref()) || ref_def.contains(":impl-") {
            queue.push((ref_ns, ref_def));
          }
        }
      }
    }
    kept
  } else {
    collect_reachable_defs(&typed_program, init_ns, init_def)
  };
  if !reachable.is_empty() {
    for (ns, module) in &mut typed_program.modules {
      let mut kept = std::collections::BTreeMap::new();
      for (def_name, def) in std::mem::take(&mut module.defs) {
        if reachable.contains(&(ns.clone(), def_name.clone())) {
          kept.insert(def_name, def);
        } else {
          let fallback_ty = match &def.kind {
            TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
            TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
            TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
            _ => def.schema,
          };
          if !matches!(fallback_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
            typed_program.external_schemas.entry((ns.clone(), def_name)).or_insert(fallback_ty);
          }
        }
      }
      module.defs = kept;
    }
    typed_program.modules.retain(|_, module| !module.defs.is_empty());
  }

  // `calcit eval` and definition-attached `:tests` (`&calcit:test:<n>`) wrap user expressions
  // in synthetic zero-arg entrypoints whose default return schema is `Dynamic` because their
  // return type isn't declared in source. Refine only those synthetic wrappers' return types
  // to the body's synthesized static type so clean static-core snippets/tests pass Core Lint
  // while `Dynamic` bodies are still rejected.
  let is_synthetic_wrapper = NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.load(Ordering::SeqCst) > 0 || init_def.starts_with("&calcit:test:");
  if is_synthetic_wrapper
    && let Some(entry_def) = typed_program.modules.get_mut(init_ns).and_then(|m| m.defs.get_mut(init_def))
    && let TypedDefKind::Function(func) = &mut entry_def.kind
    && func.params.is_empty()
    && func.rest_param.is_none()
    && matches!(func.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(last_expr) = func.body.last()
    && !matches!(last_expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    let inferred_ret = last_expr.ty.clone();
    func.return_ty = inferred_ret.clone();
    if let CalcitTypeAnnotation::Fn(sig) = entry_def.schema.as_ref() {
      let mut updated_sig = sig.as_ref().clone();
      updated_sig.return_type = inferred_ret;
      entry_def.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated_sig)));
    }
  }

  typed_program
}

/// Snapshot the reachable compiled program, lower it to [`TypedProgram`], and
/// prune to the static closure reachable from `(init_ns, init_def)`.
fn lower_and_prune_entry_program(init_ns: &str, init_def: &str) -> Result<TypedProgram, CalcitErr> {
  let is_core_synthetic_test = is_bundled_core_ns(init_ns) && init_def.starts_with("&calcit:test:");
  let typed_program = if is_core_synthetic_test {
    snapshot_and_lower_core_synthetic_test(init_ns, init_def)?
  } else {
    snapshot_and_lower_entry_program(&[init_ns], &format!("{init_ns}/{init_def}"))?
  };
  Ok(prune_lowered_entry_program(typed_program, init_ns, init_def))
}

/// Check whether any nominal struct field or enum variant payload in `program` contains `Dynamic`.
pub fn program_has_dynamic_type_defs(program: &TypedProgram) -> bool {
  for module in program.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        TypedDefKind::StructDef(s) if s.field_types.iter().any(|ft| crate::typed_ir_lint::contains_dynamic_type(ft)) => {
          return true;
        }
        TypedDefKind::EnumDef(e)
          if e
            .variants()
            .iter()
            .any(|v| v.payload_types().iter().any(|pt| crate::typed_ir_lint::contains_dynamic_type(pt))) =>
        {
          return true;
        }
        _ => {}
      }
    }
  }
  false
}

fn type_has_unresolved_slot(ty: &CalcitTypeAnnotation, program: &TypedProgram, visited: &mut HashSet<String>) -> bool {
  match ty {
    // Bound `TypeSlot`s are eagerly substituted during `TypedProgram` lowering,
    // so any `TypeSlot` still present here is unresolved.
    CalcitTypeAnnotation::TypeSlot(_) => true,
    CalcitTypeAnnotation::TypeRef(ref_name, items) => {
      if items.iter().any(|item| type_has_unresolved_slot(item, program, visited)) {
        return true;
      }
      if !visited.insert(ref_name.to_string()) {
        return false;
      }
      if let Some(alias_ty) = program.external_schemas.get(&(Arc::from("#deftype"), Arc::from(ref_name.as_ref())))
        && type_has_unresolved_slot(alias_ty, program, visited)
      {
        return true;
      }
      if let Some(union_ty) = program
        .external_schemas
        .get(&(Arc::from("#union-members"), Arc::from(ref_name.as_ref())))
        && type_has_unresolved_slot(union_ty, program, visited)
      {
        return true;
      }
      if let Some((ns, def)) = ref_name.rsplit_once('/')
        && let Some(ext_ty) = program.external_schemas.get(&(Arc::from(ns), Arc::from(def)))
        && type_has_unresolved_slot(ext_ty, program, visited)
      {
        return true;
      }
      false
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => type_has_unresolved_slot(inner, program, visited),
    CalcitTypeAnnotation::Map(k, v) => type_has_unresolved_slot(k, program, visited) || type_has_unresolved_slot(v, program, visited),
    CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::Struct(_, items) | CalcitTypeAnnotation::Enum(_, items) => {
      items.iter().any(|item| type_has_unresolved_slot(item, program, visited))
    }
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| type_has_unresolved_slot(a, program, visited))
        || sig
          .rest_type
          .as_deref()
          .is_some_and(|r| type_has_unresolved_slot(r, program, visited))
        || type_has_unresolved_slot(&sig.return_type, program, visited)
        || sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|a| type_has_unresolved_slot(a, program, visited))
            || c
              .rest_type
              .as_deref()
              .is_some_and(|r| type_has_unresolved_slot(r, program, visited))
            || type_has_unresolved_slot(&c.return_type, program, visited)
        })
    }
    _ => false,
  }
}

/// Check whether `program`'s reachable definitions transitively reference any `TypeSlot`
/// not bound to a resolved type in `program`. Unrelated external schemas outside the
/// reachable closure are ignored.
pub fn program_has_unresolved_type_slot(program: &TypedProgram) -> bool {
  let mut visited = HashSet::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      if type_has_unresolved_slot(&def.schema, program, &mut visited) {
        return true;
      }
      match &def.kind {
        TypedDefKind::Function(func) => {
          if func.params.iter().any(|p| type_has_unresolved_slot(&p.ty, program, &mut visited))
            || func
              .rest_param
              .as_ref()
              .is_some_and(|rp| type_has_unresolved_slot(&rp.ty, program, &mut visited))
            || type_has_unresolved_slot(&func.return_ty, program, &mut visited)
          {
            return true;
          }
        }
        TypedDefKind::StructDef(s) => {
          if s.field_types.iter().any(|ft| type_has_unresolved_slot(ft, program, &mut visited)) {
            return true;
          }
        }
        TypedDefKind::EnumDef(e) => {
          if e.variants().iter().any(|v| {
            v.payload_types()
              .iter()
              .any(|pt| type_has_unresolved_slot(pt, program, &mut visited))
          }) {
            return true;
          }
        }
        TypedDefKind::TraitDef(t) => {
          if t.method_types.iter().any(|mt| type_has_unresolved_slot(mt, program, &mut visited)) {
            return true;
          }
        }
        TypedDefKind::GlobalRef { value_ty, .. } => {
          if type_has_unresolved_slot(value_ty, program, &mut visited) {
            return true;
          }
        }
        TypedDefKind::Const(_) | TypedDefKind::ImplDef(_) => {}
      }
    }
  }
  false
}

fn type_has_open_family_bound(ty: &CalcitTypeAnnotation) -> bool {
  if ty.open_family_name().is_some() {
    return true;
  }
  match ty {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => type_has_open_family_bound(inner),
    CalcitTypeAnnotation::Map(k, v) => type_has_open_family_bound(k) || type_has_open_family_bound(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|item| type_has_open_family_bound(item)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.where_bounds.iter().any(|wb| {
        wb.traits
          .iter()
          .any(|t| matches!(t.name.ref_str(), "AnyStruct" | "AnyEnum" | "AnyFn"))
      }) || sig.arg_types.iter().any(|a| type_has_open_family_bound(a))
        || sig.rest_type.as_deref().is_some_and(type_has_open_family_bound)
        || type_has_open_family_bound(&sig.return_type)
        || sig.cases.iter().any(|c| {
          c.where_bounds.iter().any(|wb| {
            wb.traits
              .iter()
              .any(|t| matches!(t.name.ref_str(), "AnyStruct" | "AnyEnum" | "AnyFn"))
          }) || c.arg_types.iter().any(|a| type_has_open_family_bound(a))
            || c.rest_type.as_deref().is_some_and(type_has_open_family_bound)
            || type_has_open_family_bound(&c.return_type)
        })
    }
    _ => false,
  }
}

/// Check whether `program` uses open-family types or bounds (`AnyStruct`, `AnyEnum`, `AnyFn`)
/// outside closed Static Core.
pub fn program_has_open_family_type(program: &TypedProgram) -> bool {
  for module in program.modules.values() {
    for def in module.defs.values() {
      if type_has_open_family_bound(&def.schema) {
        return true;
      }
      if let TypedDefKind::Function(func) = &def.kind
        && (func.params.iter().any(|p| type_has_open_family_bound(&p.ty)) || type_has_open_family_bound(&func.return_ty))
      {
        return true;
      }
    }
  }
  false
}

fn verify_pruned_static_core_entry(mut typed_program: TypedProgram, init_ns: &str, init_def: &str) -> Result<bool, CalcitErr> {
  let audit = audit_static_core_ir(&typed_program);
  if !audit.is_clean_static_core()
    || program_has_dynamic_type_defs(&typed_program)
    || program_has_unresolved_type_slot(&typed_program)
    || program_has_open_family_type(&typed_program)
  {
    return Ok(false);
  }
  let _ = optimize_typed_program(&mut typed_program);
  let (_lint_report, lint_errors) = lint_typed_program(&typed_program);
  if !lint_errors.is_empty() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "Core Lint rejected `{init_ns}/{init_def}` with {} error(s):\n  - {}",
        lint_errors.len(),
        format_core_lint_errors(&lint_errors)
      ),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    ));
  }
  Ok(true)
}

/// Lower `(init_ns, init_def)` and run [`optimize_typed_program`] + [`lint_typed_program`]
/// when its reachable closure is Static-Core-eligible (`audit.is_clean_static_core()`).
///
/// Returns `Ok(true)` when the entry was verified by Core Lint, `Ok(false)` when the entry
/// intentionally uses open/dynamic/host constructs outside Static Core (preserving legacy
/// open-dynamic `--check-only` behavior), and `Err(...)` when a Static-Core-eligible entry
/// fails Core Lint.
pub fn verify_static_core_entry_if_eligible(init_ns: &str, init_def: &str) -> Result<bool, CalcitErr> {
  let Ok(typed_program) = lower_and_prune_entry_program(init_ns, init_def) else {
    return Ok(false);
  };
  verify_pruned_static_core_entry(typed_program, init_ns, init_def)
}

/// Verify multiple entry roots (`init_fn`, `reload_fn`) in a single snapshot + lowering pass,
/// pruning and checking each root independently.
pub fn verify_static_core_entries_if_eligible(entries: &[(&str, &str)]) -> Result<(), CalcitErr> {
  if entries.is_empty() {
    return Ok(());
  }
  if entries.len() == 1
    || entries
      .iter()
      .any(|(ns, def)| is_bundled_core_ns(ns) && def.starts_with("&calcit:test:"))
  {
    for (ns, def) in entries {
      let _ = verify_static_core_entry_if_eligible(ns, def)?;
    }
    return Ok(());
  }
  let extra_ns: Vec<&str> = entries.iter().map(|(ns, _)| *ns).collect();
  let Ok(base_program) = snapshot_and_lower_entry_program(&extra_ns, &format!("{}/{}", entries[0].0, entries[0].1)) else {
    return Ok(());
  };
  if let Some(((last_ns, last_def), rest)) = entries.split_last() {
    for (ns, def) in rest {
      let entry_program = prune_lowered_entry_program(base_program.clone(), ns, def);
      let _ = verify_pruned_static_core_entry(entry_program, ns, def)?;
    }
    let entry_program = prune_lowered_entry_program(base_program, last_ns, last_def);
    let _ = verify_pruned_static_core_entry(entry_program, last_ns, last_def)?;
  }
  Ok(())
}

/// Lower the reachable compiled program for `(init_ns, init_def)` into [`TypedProgram`]
/// and enforce both [`lint_typed_program`] and [`audit_static_core_ir`].
pub fn lower_and_verify_native_entry(init_ns: &str, init_def: &str) -> Result<VerifiedNativeTypedProgram, CalcitErr> {
  let mut typed_program = lower_and_prune_entry_program(init_ns, init_def)?;

  // Audit Static Core IR before optimization so dead-branch elimination cannot
  // silently hide Dynamic leakage, Opaque nodes, or JsHostBoundary constructs.
  let audit = audit_static_core_ir(&typed_program);
  if !audit.is_clean_static_core() {
    let mut details = Vec::new();
    for item in &audit.js_host_boundary_expressions {
      details.push(format!("{item} [js-host-boundary]: JS/host boundary construct"));
    }
    for item in &audit.opaque_expressions {
      details.push(format!("{item} [opaque-node]: unsupported opaque/macro/host construct"));
    }
    for item in &audit.dynamic_expressions {
      details.push(format!("{item} [dynamic-leakage]: untyped Dynamic expression"));
    }
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "Native strict Typed Core IR requires clean Static Core IR for `{init_ns}/{init_def}` ({} issue(s)):\n  - {}",
        details.len(),
        details.join("\n  - ")
      ),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    ));
  }

  // Run the shared Typed Core IR optimization pass so Native `--strict-typed-ir`,
  // Typed Core JS, and Perceus WASM execute the exact same optimized `TypedProgram`,
  // then run Core Lint post-optimization to verify every rewrite preserves types.
  let opt_stats = optimize_typed_program(&mut typed_program);

  let (lint_report, lint_errors) = lint_typed_program(&typed_program);
  if !lint_errors.is_empty() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "Native strict Typed Core IR rejected `{init_ns}/{init_def}` with {} Core Lint error(s):\n  - {}",
        lint_errors.len(),
        format_core_lint_errors(&lint_errors)
      ),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    ));
  }

  // Reject reachable foreign host imports/bindings during verification as well so
  // `--check-only --strict-typed-ir` matches strict Native evaluation fail-closed behavior.
  let mut unsupported_exports = Vec::new();
  for (ns, module) in &typed_program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(func) = &def.kind {
        match &func.export_kind {
          TypedExportKind::WasmImport {
            module: import_mod,
            symbol,
          } => {
            unsupported_exports.push(format!(
              "{ns}/{def_name} [wasm-import]: cannot execute WASM host import `{import_mod}`.`{symbol}` in Native Typed Core IR"
            ));
          }
          TypedExportKind::JsFfi { .. } => {
            unsupported_exports.push(format!(
              "{ns}/{def_name} [js-ffi]: cannot execute `:js-ffi` boundary function in Native Typed Core IR"
            ));
          }
          TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
        }
      }
    }
  }
  if !unsupported_exports.is_empty() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!(
        "Native strict Typed Core IR rejected unsupported host declaration(s) reachable from `{init_ns}/{init_def}` ({} issue(s)):\n  - {}",
        unsupported_exports.len(),
        unsupported_exports.join("\n  - ")
      ),
      NATIVE_TYPED_IR_UNSUPPORTED_CODE,
      &CallStackList::default(),
      None,
    ));
  }

  Ok(VerifiedNativeTypedProgram {
    program: typed_program,
    lint_report,
    opt_stats,
  })
}

/// Evaluate an already-verified [`VerifiedNativeTypedProgram`] directly through [`TypedIrEvaluator`].
pub fn eval_verified_native_typed_ir(
  verified: &VerifiedNativeTypedProgram,
  init_ns: &str,
  init_def: &str,
  params: &[Calcit],
) -> Result<Calcit, CalcitErr> {
  let mut evaluator = TypedIrEvaluator::new(&verified.program);
  evaluator.eval_entry(init_ns, init_def, params, &CallStackList::default())
}

/// Lower, verify via Core Lint + Static Core audit, and evaluate `(init_ns, init_def)`
/// directly through [`TypedIrEvaluator`].
pub fn run_verified_native_typed_ir(init_ns: &str, init_def: &str, params: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let verified = lower_and_verify_native_entry(init_ns, init_def)?;
  eval_verified_native_typed_ir(&verified, init_ns, init_def, params)
}

/// Result of attempting Native execution through Typed Core IR according to [`native_typed_ir_mode`].
pub enum NativeTypedIrAttempt {
  /// Executed through [`TypedIrEvaluator`] (or hard-failed in [`NativeTypedIrMode::Strict`]).
  Executed(Result<Calcit, CalcitErr>),
  /// Not eligible for Static-Core Typed Core IR in [`NativeTypedIrMode::Auto`] (or opted out via
  /// [`NativeTypedIrMode::Disabled`]); caller should run the legacy AST evaluator.
  /// No side effects have executed when this variant is returned.
  FallbackToLegacy,
}

/// Attempt to execute `(init_ns, init_def)` through [`TypedIrEvaluator`] respecting
/// [`native_typed_ir_mode`]:
///
/// - [`NativeTypedIrMode::Strict`]: lowers, audits, optimizes, lints, and executes; any
///   verification error is returned as `Executed(Err(..))` (fail-closed).
/// - [`NativeTypedIrMode::Auto`]: runs lowering + Static-Core audit + optimization + Core Lint
///   first; if clean, executes via [`TypedIrEvaluator`] and returns `Executed(..)`; otherwise
///   returns `FallbackToLegacy` *before* any side effects execute.
/// - [`NativeTypedIrMode::Disabled`]: immediately returns `FallbackToLegacy`.
pub fn try_run_native_typed_ir(init_ns: &str, init_def: &str, params: &[Calcit]) -> NativeTypedIrAttempt {
  let verbose = runner::preprocess::verbose_preprocess();
  match native_typed_ir_mode() {
    NativeTypedIrMode::Disabled => {
      if verbose {
        eprintln!("[verbose] native execution: legacy-ast (disabled via {NATIVE_TYPED_IR_ENV}=0) for `{init_ns}/{init_def}`");
      }
      NativeTypedIrAttempt::FallbackToLegacy
    }
    NativeTypedIrMode::Strict => {
      if verbose {
        eprintln!("[verbose] native execution: typed-ir (strict) for `{init_ns}/{init_def}`");
      }
      NativeTypedIrAttempt::Executed(run_verified_native_typed_ir(init_ns, init_def, params))
    }
    NativeTypedIrMode::Auto => {
      let _compiled_checkpoint = (!is_bundled_core_ns(init_ns)).then(crate::program::checkpoint_compiled_program);
      match lower_and_verify_native_entry(init_ns, init_def) {
        Ok(verified) => {
          if verbose {
            eprintln!("[verbose] native execution: typed-ir (default static-core) for `{init_ns}/{init_def}`");
          }
          NativeTypedIrAttempt::Executed(eval_verified_native_typed_ir(&verified, init_ns, init_def, params))
        }
        Err(err) => {
          if verbose {
            let first_line = err.msg.lines().next().unwrap_or(&err.msg);
            eprintln!("[verbose] native execution: legacy-ast (fallback for `{init_ns}/{init_def}`: {first_line})");
          }
          NativeTypedIrAttempt::FallbackToLegacy
        }
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Prototype Typed Core IR Evaluator
// ---------------------------------------------------------------------------
