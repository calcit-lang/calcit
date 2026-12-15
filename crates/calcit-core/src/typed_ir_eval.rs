//! Typed Core IR gate and evaluator for Native execution (Stage 2.4).
//!
//! Brings Native execution (`calcit <entry>`, `calcit eval`, `calcit test`) into convergence
//! with Typed Core JS (`calcit js`) and Perceus WASM (`calcit wasm` / `calcit wasi`):
//!
//! 1. **Default Static-Core execution (`Auto`, `0.63.0+`)**: lowers the reachable compiled
//!    program into [`TypedProgram`], prunes definitions to the entry-reachable static closure,
//!    runs [`audit_static_core_ir`], [`optimize_typed_program`], and [`lint_typed_program`].
//!    Clean Static-Core programs execute directly through [`TypedIrEvaluator`]; programs that
//!    use open-dynamic, opaque, or host-boundary features transparently fall back to the legacy
//!    AST evaluator *before* any side effects run.
//! 2. **Strict gate (`--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`)**: hard-fails with an
//!    explicit `E_NATIVE_TYPED_IR` / `E_NATIVE_TYPED_IR_UNSUPPORTED` diagnostic instead of
//!    falling back to legacy AST evaluation.
//! 3. **Explicit opt-out (`CALCIT_NATIVE_TYPED_IR=0`)**: bypasses Typed Core IR completely and
//!    runs on the legacy AST evaluator for debugging/bisection.
//! 4. **Direct evaluator**: executes the verified [`TypedProgram`] directly over the
//!    static-core expression subset (`Literal`, `Local`, `GlobalRef`, `Let`, `Do`, `If`,
//!    `Match`, `CallDirect`, `CallProc`, `CallDynamic`, `CallMethod`, `TraitCall`,
//!    `StructConstruct`, `StructFieldGet`, `StructFieldUpdate`, `EnumConstruct`,
//!    `ListLiteral`, `TupleLiteral`, `TupleNth`, `MapLiteral`, `SetLiteral`,
//!    `TypeValue`, `DynBox`, `AnyBox`, `AnyDowncast`, `Lambda`, `Recur`, `ResetRef`)
//!    with explicit fail-closed diagnostics for `JsHostBoundary`, `Opaque`, and foreign
//!    export/import forms.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use cirru_edn::EdnTag;

use crate::builtins;
use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::type_annotation::CalcitNumericRefinement;
use crate::calcit::{
  CORE_NS, Calcit, CalcitAnyBox, CalcitArgLabel, CalcitDynTrait, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitFn,
  CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitImpl, CalcitLocal, CalcitProc, CalcitScope, CalcitStructDef,
  CalcitStructValue, CalcitSymbolInfo, CalcitSyntax, CalcitTypeAnnotation, CompiledAnyTypeId, MethodKind, gen_core_id,
  is_bundled_core_ns,
};
use crate::call_stack::{CallStackList, StackKind, using_stack};
use crate::program;
use crate::runner;
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedProgram,
  TypedTypeValue, audit_static_core_ir, format_location_suffix_with_origin, lower_compiled_program,
};
use crate::typed_ir_lint::{CoreLintError, CoreLintReport, lint_typed_program};
use crate::typed_ir_opt::{TypedIrOptStats, optimize_typed_program};

const NATIVE_TYPED_IR_ENV: &str = "CALCIT_NATIVE_TYPED_IR";
const NATIVE_TYPED_IR_ERROR_CODE: &str = "E_NATIVE_TYPED_IR";
const NATIVE_TYPED_IR_UNSUPPORTED_CODE: &str = "E_NATIVE_TYPED_IR_UNSUPPORTED";

static NATIVE_TYPED_IR_MODE: AtomicBool = AtomicBool::new(false);
static NATIVE_TYPED_IR_GUARD_COUNT: AtomicUsize = AtomicUsize::new(0);
static NATIVE_TYPED_IR_DISABLED_GUARD_COUNT: AtomicUsize = AtomicUsize::new(0);
static NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Execution mode for Native Typed Core IR evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeTypedIrMode {
  /// Default mode (`0.63.0+`): run Static-Core-clean programs through [`TypedIrEvaluator`],
  /// and transparently fall back to the legacy AST evaluator (before side effects execute)
  /// when lowering, Static-Core audit, or Core Lint rejects open-dynamic / host features.
  Auto,
  /// Strict mode (`--strict-typed-ir`, scoped [`NativeTypedIrGuard`], or `CALCIT_NATIVE_TYPED_IR=1|true`):
  /// hard-fail with `E_NATIVE_TYPED_IR` / `E_NATIVE_TYPED_IR_UNSUPPORTED` on non-Static-Core programs.
  Strict,
  /// Explicit opt-out (`CALCIT_NATIVE_TYPED_IR=0|false|no|off`): bypass Typed Core IR and
  /// execute directly on the legacy AST evaluator.
  Disabled,
}

/// Enable or disable strict Native Typed Core IR mode process-wide.
pub fn set_native_typed_ir_mode(enabled: bool) {
  NATIVE_TYPED_IR_MODE.store(enabled, Ordering::SeqCst);
}

/// Resolve the active Native Typed Core IR execution mode.
///
/// Explicit CLI/guard activation (`--strict-typed-ir` / [`NativeTypedIrGuard`]) takes precedence
/// over `CALCIT_NATIVE_TYPED_IR`.
pub fn native_typed_ir_mode() -> NativeTypedIrMode {
  if NATIVE_TYPED_IR_MODE.load(Ordering::SeqCst) || NATIVE_TYPED_IR_GUARD_COUNT.load(Ordering::SeqCst) > 0 {
    return NativeTypedIrMode::Strict;
  }
  if NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.load(Ordering::SeqCst) > 0 {
    return NativeTypedIrMode::Disabled;
  }
  match std::env::var(NATIVE_TYPED_IR_ENV).ok().as_deref() {
    Some("1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON") => NativeTypedIrMode::Strict,
    Some("0" | "false" | "FALSE" | "no" | "NO" | "off" | "OFF") => NativeTypedIrMode::Disabled,
    _ => NativeTypedIrMode::Auto,
  }
}

/// Returns `true` when strict Native Typed Core IR execution is active via CLI flag
/// (`--strict-typed-ir`), scoped [`NativeTypedIrGuard`], or `CALCIT_NATIVE_TYPED_IR=1|true`.
pub fn native_typed_ir_mode_enabled() -> bool {
  native_typed_ir_mode() == NativeTypedIrMode::Strict
}

/// RAII guard that explicitly disables Native Typed Core IR execution for the current scope,
/// forcing fallback to the legacy AST evaluator unless a strict guard is also active.
pub struct NativeTypedIrDisabledGuard;

impl NativeTypedIrDisabledGuard {
  pub fn enabled() -> Self {
    NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.fetch_add(1, Ordering::SeqCst);
    Self
  }
}

impl Drop for NativeTypedIrDisabledGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.fetch_sub(1, Ordering::SeqCst);
  }
}

/// RAII guard marking the current scope as a synthetic `calcit eval` wrapper so both
/// default `Auto` mode and `Strict` mode refine the wrapper's undeclared `Dynamic` return
/// schema to its body's synthesized static type.
pub struct NativeTypedIrEvalWrapperGuard;

impl NativeTypedIrEvalWrapperGuard {
  pub fn enabled() -> Self {
    NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_add(1, Ordering::SeqCst);
    Self
  }
}

impl Drop for NativeTypedIrEvalWrapperGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_sub(1, Ordering::SeqCst);
  }
}

/// RAII guard that activates strict Native Typed Core IR mode for the current scope.
///
/// Uses reference counts so overlapping or out-of-order guard drops keep strict mode
/// active until the last guard exits.
pub struct NativeTypedIrGuard {
  is_eval_wrapper: bool,
}

impl NativeTypedIrGuard {
  pub fn enabled() -> Self {
    Self::enabled_with_eval_wrapper(false)
  }

  pub fn enabled_with_eval_wrapper(is_eval_wrapper: bool) -> Self {
    NATIVE_TYPED_IR_GUARD_COUNT.fetch_add(1, Ordering::SeqCst);
    if is_eval_wrapper {
      NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_add(1, Ordering::SeqCst);
    }
    Self { is_eval_wrapper }
  }
}

impl Drop for NativeTypedIrGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_GUARD_COUNT.fetch_sub(1, Ordering::SeqCst);
    if self.is_eval_wrapper {
      NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_sub(1, Ordering::SeqCst);
    }
  }
}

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

/// Snapshot the reachable compiled program, lower it to [`TypedProgram`], and
/// prune to the static closure reachable from `(init_ns, init_def)`.
fn lower_and_prune_entry_program(init_ns: &str, init_def: &str) -> Result<TypedProgram, CalcitErr> {
  let compiled = {
    // Speculative sibling compilation inside `clone_reachable_compiled_program_snapshot`
    // must not leave unchecked non-bundled sibling defs in `PROGRAM_COMPILED_DATA_STATE`,
    // while keeping the bundled `calcit.core` compiled cache warm across tests.
    let prior_non_bundled = program::snapshot_non_bundled_compiled_keys();
    let snapshot_result = program::clone_reachable_compiled_program_snapshot();
    program::prune_new_non_bundled_compiled_keys(&prior_non_bundled);
    snapshot_result.map_err(|msg| {
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Unexpected,
        format!("failed to snapshot compiled program for Native Typed Core IR: {msg}"),
        NATIVE_TYPED_IR_ERROR_CODE,
        &CallStackList::default(),
        None,
      )
    })?
  };

  let mut target_namespaces: HashSet<String> = compiled
    .keys()
    .filter(|ns| !is_bundled_core_ns(ns.as_ref()) || ns.as_ref() == init_ns)
    .map(|ns| ns.to_string())
    .collect();
  target_namespaces.insert(init_ns.to_owned());

  let mut typed_program = lower_compiled_program(&compiled, Some(&target_namespaces)).map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("Native Typed Core IR lowering failed for `{init_ns}/{init_def}`: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    )
  })?;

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
            TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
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

  Ok(typed_program)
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
    CalcitTypeAnnotation::TypeSlot(slot) => {
      let clean = slot.trim_start_matches('*').trim_start_matches(':');
      let Some(bound) = program.external_schemas.get(&(Arc::from("#type-slot"), Arc::from(clean))) else {
        return true;
      };
      if let CalcitTypeAnnotation::TypeRef(ref_name, _) = bound.as_ref() {
        let resolved_in_program = ref_name.rsplit_once('/').is_some_and(|(ns, def)| {
          program.modules.get(ns).is_some_and(|m| m.defs.contains_key(def))
            || program.external_schemas.contains_key(&(Arc::from(ns), Arc::from(def)))
            || program
              .external_schemas
              .contains_key(&(Arc::from("#deftype"), Arc::from(ref_name.as_ref())))
            || program
              .external_schemas
              .contains_key(&(Arc::from("#union-members"), Arc::from(ref_name.as_ref())))
        });
        if !resolved_in_program {
          return true;
        }
      }
      false
    }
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
    | CalcitTypeAnnotation::Nullable(inner, _) => type_has_unresolved_slot(inner, program, visited),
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
/// not bound to a resolved type in `program` (e.g. a lexically scoped `with-type-slot`
/// override not yet lowered into `TypedProgram`). Unrelated external schemas outside the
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
    | CalcitTypeAnnotation::Nullable(inner, _) => type_has_open_family_bound(inner),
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

/// Lower `(init_ns, init_def)` and run [`optimize_typed_program`] + [`lint_typed_program`]
/// when its reachable closure is Static-Core-eligible (`audit.is_clean_static_core()`).
///
/// Returns `Ok(true)` when the entry was verified by Core Lint, `Ok(false)` when the entry
/// intentionally uses open/dynamic/host constructs outside Static Core (preserving legacy
/// open-dynamic `--check-only` behavior), and `Err(...)` when a Static-Core-eligible entry
/// fails Core Lint.
pub fn verify_static_core_entry_if_eligible(init_ns: &str, init_def: &str) -> Result<bool, CalcitErr> {
  let Ok(mut typed_program) = lower_and_prune_entry_program(init_ns, init_def) else {
    return Ok(false);
  };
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

enum EvalOutcome {
  Value(Calcit),
  Recur(Vec<Calcit>),
}

#[derive(Clone)]
struct TypedClosure {
  ns: Arc<str>,
  name: Arc<str>,
  func: TypedFn,
  captured_scope: CalcitScope,
  owner: Weak<CalcitFn>,
}

/// Prototype direct evaluator for verified [`TypedProgram`] modules.
///
/// Covers the portable static-core expression subset directly without falling back
/// to legacy `Calcit` AST evaluation, while interoperating cleanly with `calcit.core`
/// procs and definitions and reporting explicit fail-closed diagnostics for unsupported
/// host/opaque forms.
pub struct TypedIrEvaluator<'a> {
  program: &'a TypedProgram,
  /// Memoized top-level values (`Const`, `GlobalRef`, `StructDef`, `EnumDef`, `TraitDef`, `ImplDef`, `Function`).
  globals: HashMap<(Arc<str>, Arc<str>), Calcit>,
  /// Closure registry keyed by `Calcit::Fn { id, .. }` so first-class `TypedFn` closures
  /// called via `CallDynamic` execute directly in `TypedIrEvaluator`.
  closures: HashMap<Arc<str>, TypedClosure>,
}

impl<'a> TypedIrEvaluator<'a> {
  pub fn new(program: &'a TypedProgram) -> Self {
    Self {
      program,
      globals: HashMap::new(),
      closures: HashMap::new(),
    }
  }

  /// Evaluate a top-level entry function `(init_ns, init_def)` with `params`.
  pub fn eval_entry(
    &mut self,
    init_ns: &str,
    init_def: &str,
    params: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let Some(def) = self.program.modules.get(init_ns).and_then(|m| m.defs.get(init_def)) else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Var,
        format!("Typed Core IR entry `{init_ns}/{init_def}` not found in verified program"),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    };

    match &def.kind {
      TypedDefKind::Function(func) => {
        let ns_arc = Arc::from(init_ns);
        let name_arc = Arc::from(init_def);
        self.eval_typed_fn(&ns_arc, &name_arc, func, &CalcitScope::default(), params, call_stack)
      }
      _ => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("expected function entry for `{init_ns}/{init_def}`"),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      )),
    }
  }

  /// Evaluate a single [`TypedExpr`] in the given namespace and lexical scope.
  pub fn eval_expr(
    &mut self,
    expr: &TypedExpr,
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match self.eval_expr_step(expr, scope, current_ns, call_stack)? {
      EvalOutcome::Value(v) => Ok(v),
      EvalOutcome::Recur(_) => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Unexpected,
        "unexpected `recur` escaping enclosing function or loop in Typed Core IR evaluator",
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        expr.location.as_deref().cloned(),
      )),
    }
  }

  fn eval_typed_fn(
    &mut self,
    fn_ns: &Arc<str>,
    fn_name: &Arc<str>,
    func: &TypedFn,
    captured_scope: &CalcitScope,
    initial_args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    match &func.export_kind {
      TypedExportKind::Normal | TypedExportKind::WasmExport { .. } => {}
      TypedExportKind::WasmImport { module, symbol } => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Unexpected,
          format!("cannot execute WASM host import `{fn_ns}/{fn_name}` (`{module}`.`{symbol}`) in Native Typed Core IR evaluator"),
          NATIVE_TYPED_IR_UNSUPPORTED_CODE,
          call_stack,
          None,
        ));
      }
      TypedExportKind::JsFfi { .. } => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Unexpected,
          format!("cannot execute `:js-ffi` boundary function `{fn_ns}/{fn_name}` in Native Typed Core IR evaluator"),
          NATIVE_TYPED_IR_UNSUPPORTED_CODE,
          call_stack,
          None,
        ));
      }
    }

    let frame_stack;
    let eval_stack = if using_stack() {
      frame_stack = call_stack.extend(fn_ns.clone(), fn_name.clone(), StackKind::Fn, &Calcit::Nil, initial_args);
      &frame_stack
    } else {
      call_stack
    };

    let mut current_args: Vec<Calcit> = initial_args.to_vec();
    let mut fn_scope = CalcitScope::from_parent(captured_scope, func.params.len() + usize::from(func.rest_param.is_some()));
    let checkpoint = fn_scope.frame_checkpoint();

    loop {
      runner::check_shutdown(eval_stack)?;
      runner::check_stack_budget(eval_stack)?;
      fn_scope.restore_frame(checkpoint);
      bind_fn_params(fn_name, func, &current_args, &mut fn_scope, eval_stack)?;

      let mut last_value = Calcit::Unit;
      let mut recur_args: Option<Vec<Calcit>> = None;
      for (idx, stmt) in func.body.iter().enumerate() {
        let is_last = idx + 1 == func.body.len();
        match self.eval_expr_step(stmt, &fn_scope, fn_ns, eval_stack)? {
          EvalOutcome::Value(v) => {
            last_value = v;
          }
          EvalOutcome::Recur(next_args) => {
            if !is_last {
              return Err(CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Unexpected,
                format!("non-tail `recur` in `{fn_ns}/{fn_name}`"),
                NATIVE_TYPED_IR_ERROR_CODE,
                eval_stack,
                stmt.location.as_deref().cloned(),
              ));
            }
            recur_args = Some(next_args);
            break;
          }
        }
      }

      if let Some(next_args) = recur_args {
        current_args = next_args;
      } else {
        return Ok(last_value);
      }
    }
  }

  fn eval_expr_step(
    &mut self,
    expr: &TypedExpr,
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    runner::check_shutdown(call_stack)?;
    runner::check_stack_budget(call_stack)?;
    let loc = || expr.location.as_deref().cloned();
    match &expr.kind {
      TypedExprKind::Literal(lit) => Ok(EvalOutcome::Value(eval_literal(lit))),

      TypedExprKind::Local { sym, idx } => {
        if let Some(v) = scope.get(*idx) {
          Ok(EvalOutcome::Value(v.to_owned()))
        } else if let Some(v) = scope.get_by_name(sym.as_ref()) {
          Ok(EvalOutcome::Value(v.to_owned()))
        } else {
          Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Var,
            format!("unbound local `{sym}` (idx {idx}) in Typed Core IR evaluator"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          ))
        }
      }

      TypedExprKind::GlobalRef { ns, def, def_id } => {
        let v = self.resolve_global(ns, def, *def_id, call_stack)?;
        Ok(EvalOutcome::Value(v))
      }

      TypedExprKind::Let { binding, init, body } => {
        let init_val = self.eval_expr(init, scope, current_ns, call_stack)?;
        let mut inner_scope = CalcitScope::from_parent(scope, 1);
        inner_scope.insert_mut(binding.idx, init_val);
        self.eval_body_sequence(body, &inner_scope, current_ns, call_stack)
      }

      TypedExprKind::Do(items) => self.eval_body_sequence(items, scope, current_ns, call_stack),

      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let cond_val = self.eval_expr(cond, scope, current_ns, call_stack)?;
        match cond_val {
          Calcit::Bool(true) => self.eval_expr_step(then_branch, scope, current_ns, call_stack),
          Calcit::Bool(false) | Calcit::Nil => self.eval_expr_step(else_branch, scope, current_ns, call_stack),
          other => Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("`if` condition expected Bool, got: {other}"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            cond.location.as_deref().cloned(),
          )),
        }
      }

      TypedExprKind::Recur(args) => {
        let mut evaluated = Vec::with_capacity(args.len());
        for arg in args {
          evaluated.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        Ok(EvalOutcome::Recur(evaluated))
      }

      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        // Handle synthetic `&try-catch` lazily so the handler expression is only evaluated
        // when the body thunk fails (matching `builtins::syntax::call_try`).
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" {
          if args.len() != 2 {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Arity,
              format!("`&try-catch` expected 2 arguments (body thunk, handler), got {}", args.len()),
              NATIVE_TYPED_IR_ERROR_CODE,
              call_stack,
              loc(),
            ));
          }
          let body_res = if let TypedExprKind::Lambda(body_fn) = &args[0].kind
            && body_fn.params.is_empty()
            && body_fn.rest_param.is_none()
          {
            self.eval_body_sequence(&body_fn.body, scope, current_ns, call_stack)
          } else if let TypedExprKind::Lambda(body_fn) = &args[0].kind {
            self
              .eval_typed_fn(current_ns, &Arc::from("<try>"), body_fn, scope, &[], call_stack)
              .map(EvalOutcome::Value)
          } else {
            let thunk_val = self.eval_expr(&args[0], scope, current_ns, call_stack)?;
            self.invoke_value(&thunk_val, &[], call_stack).map(EvalOutcome::Value)
          };
          return match body_res {
            Ok(outcome) => Ok(outcome),
            Err(failure) => {
              let handler_val = self.eval_expr(&args[1], scope, current_ns, call_stack)?;
              let err_data = Calcit::Str(failure.msg.into());
              let val = self.invoke_value(&handler_val, &[err_data], call_stack)?;
              Ok(EvalOutcome::Value(val))
            }
          };
        }

        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = self.invoke_direct(callee_ns, callee_def, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallProc { proc, args } => {
        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = builtins::handle_proc(*proc, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallDynamic { callee, args } => {
        // Fast path: immediately-invoked Lambda (including lowered `loop`/`recur`).
        if let TypedExprKind::Lambda(func) = &callee.kind {
          let mut arg_vals = Vec::with_capacity(args.len());
          for arg in args {
            arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
          }
          let val = self.eval_typed_fn(current_ns, &Arc::from("<lambda>"), func, scope, &arg_vals, call_stack)?;
          return Ok(EvalOutcome::Value(val));
        }

        let callee_val = self.eval_expr(callee, scope, current_ns, call_stack)?;
        let mut arg_vals = Vec::with_capacity(args.len());
        for arg in args {
          arg_vals.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = self.invoke_value(&callee_val, &arg_vals, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::CallMethod { receiver, method, args } => {
        let mut method_args = Vec::with_capacity(args.len() + 1);
        method_args.push(self.eval_expr(receiver, scope, current_ns, call_stack)?);
        for arg in args {
          method_args.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let invoke_res = if using_stack() {
          let next_stack = call_stack.extend(current_ns.clone(), method.clone(), StackKind::Method, &Calcit::Nil, &method_args);
          builtins::meta::invoke_method(method.as_ref(), &method_args, &next_stack)
        } else {
          builtins::meta::invoke_method(method.as_ref(), &method_args, call_stack)
        };
        let val = match invoke_res {
          Ok(v) => v,
          Err(err)
            if args.is_empty()
              && matches!(method_args[0], Calcit::Map(_) | Calcit::Struct(_))
              && err.kind == CalcitErrKind::Type
              && err.msg.starts_with("unknown method ") =>
          {
            eval_tag_accessor(&EdnTag::new(method.as_ref()), &method_args, call_stack)?
          }
          Err(err) => return Err(err),
        };
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let trait_val = match trait_def {
          Some(td) => Calcit::Trait(td.clone()),
          None => self.eval_expr(trait_ref, scope, current_ns, call_stack)?,
        };
        let mut call_args = Vec::with_capacity(args.len() + 3);
        call_args.push(trait_val);
        call_args.push(Calcit::Tag(method.clone()));
        call_args.push(self.eval_expr(receiver, scope, current_ns, call_stack)?);
        for arg in args {
          call_args.push(self.eval_expr(arg, scope, current_ns, call_stack)?);
        }
        let val = builtins::meta::trait_call(&call_args, call_stack)?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructConstruct { struct_def, fields } => {
        let mut evaluated_fields: Vec<(EdnTag, Calcit)> = Vec::with_capacity(fields.len());
        for (tag, field_expr) in fields {
          let val = self.eval_expr(field_expr, scope, current_ns, call_stack)?;
          evaluated_fields.push((tag.clone(), val));
        }

        if let Some(def) = struct_def {
          let resolved_def = resolve_runtime_struct_def(def, call_stack);
          let mut ordered = Vec::with_capacity(resolved_def.fields.len());
          for declared_field in resolved_def.fields.iter() {
            if let Some((_, val)) = evaluated_fields.iter().find(|(tag, _)| tag == declared_field) {
              ordered.push(val.clone());
            } else {
              return Err(CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Type,
                format!("struct `{}` construction missing field `:{declared_field}`", resolved_def.name),
                NATIVE_TYPED_IR_ERROR_CODE,
                call_stack,
                loc(),
              ));
            }
          }
          Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_values(
            resolved_def,
            ordered,
          ))))
        } else {
          // Sort anonymous struct fields alphabetically to match `builtins::structs::call_loose_struct`.
          evaluated_fields.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
          let (tags, vals): (Vec<EdnTag>, Vec<Calcit>) = evaluated_fields.into_iter().unzip();
          Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_anonymous_pairs(
            tags, vals,
          ))))
        }
      }

      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let Calcit::Struct(struct_val) = target_val else {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("struct field access `:{field}` expected a struct value, got: {target_val}"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          ));
        };
        if let Some(idx) = *field_index
          && struct_val.struct_ref.fields.get(idx) == Some(field)
          && let Some(val) = struct_val.values.get(idx)
        {
          return Ok(EvalOutcome::Value(val.clone()));
        }
        let val = struct_val.get(field.ref_str()).cloned().ok_or_else(|| {
          CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("struct `{}` does not define field `:{field}`", struct_val.struct_ref.name),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          )
        })?;
        Ok(EvalOutcome::Value(val))
      }

      TypedExprKind::StructFieldUpdate { target, updates } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let Calcit::Struct(struct_val) = target_val else {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("struct field update expected a struct value, got: {target_val}"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          ));
        };
        let mut new_values = struct_val.values.to_vec();
        for upd in updates {
          let new_val = self.eval_expr(&upd.value, scope, current_ns, call_stack)?;
          let idx = if let Some(idx) = upd.field_index
            && struct_val.struct_ref.fields.get(idx) == Some(&upd.field)
          {
            idx
          } else {
            struct_val.struct_ref.fields.iter().position(|f| f == &upd.field).ok_or_else(|| {
              CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Type,
                format!(
                  "struct `{}` does not define field `:{}` for update",
                  struct_val.struct_ref.name, upd.field
                ),
                NATIVE_TYPED_IR_ERROR_CODE,
                call_stack,
                loc(),
              )
            })?
          };
          new_values[idx] = new_val;
        }
        Ok(EvalOutcome::Value(Calcit::Struct(CalcitStructValue::from_values(
          struct_val.struct_ref,
          new_values,
        ))))
      }

      TypedExprKind::EnumConstruct {
        enum_def,
        variant,
        payloads,
        ..
      } => {
        let mut evaluated_payloads = Vec::with_capacity(payloads.len());
        for payload in payloads {
          evaluated_payloads.push(self.eval_expr(payload, scope, current_ns, call_stack)?);
        }
        let resolved_enum = enum_def
          .as_ref()
          .filter(|e| !is_anonymous_enum_def(e))
          .map(|e| resolve_runtime_enum_def(e, call_stack));
        // Allocate a fresh `Arc<[Calcit]>` per construction (matching `builtins::meta::new_named_enum_value`)
        // so `identical?` distinguishes separate constructions of 0-payload variants such as `None`.
        Ok(EvalOutcome::Value(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(variant.clone())),
          extra: evaluated_payloads.into(),
          sum_type: resolved_enum,
        })))
      }

      TypedExprKind::Match { scrutinee, arms, .. } => {
        let scrutinee_val = self.eval_expr(scrutinee, scope, current_ns, call_stack)?;
        for arm in arms {
          match &arm.pattern {
            TypedMatchPattern::Wildcard => {
              return self.eval_expr_step(&arm.body, scope, current_ns, call_stack);
            }
            TypedMatchPattern::Variant { tag, bindings, .. } => {
              if let Calcit::Enum(enum_val) = &scrutinee_val
                && matches!(enum_val.tag.as_ref(), Calcit::Tag(t) if t == tag)
                && enum_val.extra.len() == bindings.len()
              {
                let mut arm_scope = CalcitScope::from_parent(scope, bindings.len());
                for (binding, payload) in bindings.iter().zip(enum_val.extra.iter()) {
                  arm_scope.insert_mut(binding.idx, payload.clone());
                }
                return self.eval_expr_step(&arm.body, &arm_scope, current_ns, call_stack);
              }
            }
          }
        }
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Unexpected,
          format!("non-exhaustive `match` in Typed Core IR evaluator for value: {scrutinee_val}"),
          NATIVE_TYPED_IR_ERROR_CODE,
          call_stack,
          loc(),
        ))
      }

      TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
        let mut vals = Vec::with_capacity(elements.len());
        for elem in elements {
          vals.push(self.eval_expr(elem, scope, current_ns, call_stack)?);
        }
        Ok(EvalOutcome::Value(Calcit::from(vals)))
      }

      TypedExprKind::TupleNth { tuple, index } => {
        let tuple_val = self.eval_expr(tuple, scope, current_ns, call_stack)?;
        let Calcit::List(xs) = tuple_val else {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("tuple index `{index}` expected a tuple/list value, got: {tuple_val}"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          ));
        };
        let item = xs.get(*index).cloned().ok_or_else(|| {
          CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Unexpected,
            format!("tuple index `{index}` out of bounds for length {}", xs.len()),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          )
        })?;
        Ok(EvalOutcome::Value(item))
      }

      TypedExprKind::MapLiteral { entries, .. } => {
        let mut map = rpds::HashTrieMapSync::new_sync();
        for (k_expr, v_expr) in entries {
          let k = self.eval_expr(k_expr, scope, current_ns, call_stack)?;
          let v = self.eval_expr(v_expr, scope, current_ns, call_stack)?;
          map.insert_mut(k, v);
        }
        Ok(EvalOutcome::Value(Calcit::Map(map)))
      }

      TypedExprKind::SetLiteral { elements, .. } => {
        let mut set = rpds::HashTrieSetSync::new_sync();
        for elem in elements {
          let v = self.eval_expr(elem, scope, current_ns, call_stack)?;
          set.insert_mut(v);
        }
        Ok(EvalOutcome::Value(Calcit::Set(set)))
      }

      TypedExprKind::TypeValue(tv) => Ok(EvalOutcome::Value(match tv {
        TypedTypeValue::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, call_stack)),
        TypedTypeValue::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, call_stack)),
        TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
        TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
      })),

      TypedExprKind::DynBox { value, trait_def } => {
        let val = self.eval_expr(value, scope, current_ns, call_stack)?;
        if matches!(val, Calcit::DynTrait(_)) {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            "dyn:box cannot re-box an existing `(Dyn ...)` trait object",
            "E_DYN_BOX_TYPE",
            call_stack,
            loc(),
          ));
        }
        let vtable = builtins::meta::build_dyn_trait_vtable(&val, trait_def, call_stack)?;
        Ok(EvalOutcome::Value(Calcit::DynTrait(Arc::new(CalcitDynTrait {
          trait_def: trait_def.clone(),
          value: val,
          vtable: Arc::new(vtable),
        }))))
      }

      TypedExprKind::AnyBox {
        value,
        type_key,
        type_hash,
      } => {
        let val = self.eval_expr(value, scope, current_ns, call_stack)?;
        Ok(EvalOutcome::Value(Calcit::AnyBox(Arc::new(CalcitAnyBox {
          type_key: type_key.clone(),
          type_hash: *type_hash,
          value: val,
        }))))
      }

      TypedExprKind::AnyDowncast {
        boxed,
        type_key,
        type_hash,
        ..
      } => {
        let input = self.eval_expr(boxed, scope, current_ns, call_stack)?;
        let Calcit::AnyBox(any_box) = input else {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!(
              "any:downcast expected an `Any` value, but received `{}`",
              crate::calcit::brief_type_of_value(&input)
            ),
            "E_ANY_DOWNCAST_RECEIVER",
            call_stack,
            loc(),
          ));
        };
        let out = if any_box.type_hash == *type_hash && any_box.type_key == *type_key {
          builtins::core_enum_value("Option", "some", vec![any_box.value.clone()])?
        } else {
          builtins::core_enum_value("Option", "none", vec![])?
        };
        Ok(EvalOutcome::Value(out))
      }

      TypedExprKind::Lambda(func) => {
        if let Some(proc) = unwrap_proc_eta_lambda(func) {
          return Ok(EvalOutcome::Value(Calcit::Proc(proc)));
        }
        let closure_val = self.make_closure(current_ns, &Arc::from("<lambda>"), func, scope);
        Ok(EvalOutcome::Value(closure_val))
      }

      TypedExprKind::ResetRef { target, value } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let new_val = self.eval_expr(value, scope, current_ns, call_stack)?;
        match target_val {
          Calcit::Ref(_path, locked_cell) => {
            builtins::modify_ref(locked_cell, new_val.clone());
            Ok(EvalOutcome::Value(new_val))
          }
          other => Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("reset! expected a ref, got: {other}"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            loc(),
          )),
        }
      }

      TypedExprKind::JsHostBoundary(op) => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Unexpected,
        format!("cannot evaluate `:js-ffi` JsHostBoundary `{op:?}` in Native Typed Core IR evaluator"),
        NATIVE_TYPED_IR_UNSUPPORTED_CODE,
        call_stack,
        loc(),
      )),

      TypedExprKind::Opaque(raw) => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Unexpected,
        format!("cannot evaluate unlowered Opaque/macro/host form `{raw}` in Native Typed Core IR evaluator"),
        NATIVE_TYPED_IR_UNSUPPORTED_CODE,
        call_stack,
        loc(),
      )),
    }
  }

  fn eval_body_sequence(
    &mut self,
    body: &[TypedExpr],
    scope: &CalcitScope,
    current_ns: &Arc<str>,
    call_stack: &CallStackList,
  ) -> Result<EvalOutcome, CalcitErr> {
    let mut last = Calcit::Unit;
    for (idx, item) in body.iter().enumerate() {
      let is_last = idx + 1 == body.len();
      match self.eval_expr_step(item, scope, current_ns, call_stack)? {
        EvalOutcome::Value(v) => last = v,
        EvalOutcome::Recur(args) => {
          if !is_last {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Unexpected,
              "non-tail `recur` inside block in Typed Core IR evaluator",
              NATIVE_TYPED_IR_ERROR_CODE,
              call_stack,
              item.location.as_deref().cloned(),
            ));
          }
          return Ok(EvalOutcome::Recur(args));
        }
      }
    }
    Ok(EvalOutcome::Value(last))
  }

  fn resolve_global(
    &mut self,
    ns: &Arc<str>,
    def_name: &Arc<str>,
    def_id: Option<u32>,
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    let key = (ns.clone(), def_name.clone());
    if let Some(cached) = self.globals.get(&key) {
      return Ok(cached.clone());
    }

    if let Some(def) = self.program.modules.get(ns.as_ref()).and_then(|m| m.defs.get(def_name.as_ref())) {
      let val = match &def.kind {
        TypedDefKind::Function(func) => self.make_closure(ns, def_name, func, &CalcitScope::default()),
        TypedDefKind::Const(expr) => self.eval_expr(expr, &CalcitScope::default(), ns, call_stack)?,
        TypedDefKind::GlobalRef { init, .. } => {
          // Prefer the live runtime Ref when already registered so `defref` identity matches
          // any `calcit.core` helpers that inspect the same global ref. If evaluating the
          // runtime cell fails with a non-Var error, propagate it without re-running `init`.
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing @ Calcit::Ref(..)) => existing,
            Ok(other) => other,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let init_val = self.eval_expr(init, &CalcitScope::default(), ns, call_stack)?;
              builtins::quick_build_atom(init_val)
            }
            Err(err) => return Err(err),
          }
        }
        TypedDefKind::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, call_stack)),
        TypedDefKind::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, call_stack)),
        TypedDefKind::TraitDef(t) => Calcit::Trait(t.clone()),
        TypedDefKind::ImplDef(impl_def) => {
          match runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack) {
            Ok(existing) => existing,
            Err(err) if err.kind == CalcitErrKind::Var => {
              let mut pairs: Vec<(EdnTag, Calcit)> = Vec::with_capacity(impl_def.methods.len());
              for (method_tag, method_expr) in &impl_def.methods {
                let method_val = self.eval_expr(method_expr, &CalcitScope::default(), ns, call_stack)?;
                pairs.push((method_tag.clone(), method_val));
              }
              pairs.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
              let (fields, values): (Vec<EdnTag>, Vec<Calcit>) = pairs.into_iter().unzip();
              Calcit::Impl(Arc::new(CalcitImpl {
                name: impl_def.name.clone(),
                origin: impl_def.origin.clone(),
                fields: Arc::new(fields),
                values: Arc::new(values),
                associated_types: Arc::new(vec![]),
              }))
            }
            Err(err) => return Err(err),
          }
        }
      };
      self.globals.insert(key, val.clone());
      return Ok(val);
    }

    // External (`calcit.core` or precompiled runtime) symbol bridge.
    if ns.as_ref() == CORE_NS && builtins::is_registered_proc(def_name.as_ref()) {
      return Ok(Calcit::Registered(def_name.clone()));
    }
    runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack)
  }

  fn invoke_direct(
    &mut self,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    args: &[Calcit],
    call_stack: &CallStackList,
  ) -> Result<Calcit, CalcitErr> {
    if let Some(def) = self
      .program
      .modules
      .get(callee_ns.as_ref())
      .and_then(|m| m.defs.get(callee_def.as_ref()))
    {
      if let TypedDefKind::Function(func) = &def.kind {
        return self.eval_typed_fn(callee_ns, callee_def, func, &CalcitScope::default(), args, call_stack);
      }
      let target = self.resolve_global(callee_ns, callee_def, None, call_stack)?;
      return self.invoke_value(&target, args, call_stack);
    }

    if callee_ns.as_ref() == CORE_NS {
      match callee_def.as_ref() {
        "&try-catch" => return self.eval_try_catch_intrinsic(args, call_stack),
        "&call-spread" => return self.eval_call_spread_intrinsic(args, call_stack),
        "&apply-proc" => return self.eval_apply_proc_intrinsic(args, call_stack),
        "&method-spread" => return self.eval_method_spread_intrinsic(args, call_stack),
        "&assert-numeric" => {
          if args.len() != 1 {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Arity,
              format!("`&assert-numeric` expected 1 argument, got {}", args.len()),
              NATIVE_TYPED_IR_ERROR_CODE,
              call_stack,
              None,
            ));
          }
          return Ok(args[0].clone());
        }
        "parse-cirru-edn-as" => return eval_parse_cirru_edn_as_intrinsic(args, call_stack),
        "try-parse-cirru-edn-as" => {
          return match eval_parse_cirru_edn_as_intrinsic(args, call_stack) {
            Ok(value) => builtins::core_enum_value("Result", "ok", vec![value]),
            Err(failure) => builtins::core_enum_value("Result", "err", vec![Calcit::Str(failure.msg.into())]),
          };
        }
        "decode-map-as" => return eval_decode_map_as_intrinsic(args, call_stack),
        "try-decode-map-as" => {
          return match eval_decode_map_as_intrinsic(args, call_stack) {
            Ok(value) => builtins::core_enum_value("Result", "ok", vec![value]),
            Err(failure) => builtins::core_enum_value("Result", "err", vec![Calcit::Str(failure.msg.into())]),
          };
        }
        "encode-map-as" => return eval_encode_map_as_intrinsic(args, call_stack),
        _ => {}
      }
      if builtins::is_registered_proc(callee_def.as_ref()) {
        return builtins::call_registered_proc(callee_def, args.to_vec(), call_stack);
      }
    }

    let callee = runner::evaluate_symbol_from_program(callee_def.as_ref(), callee_ns.as_ref(), None, call_stack)?;
    self.invoke_value(&callee, args, call_stack)
  }

  fn eval_try_catch_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() != 2 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!("`&try-catch` expected 2 arguments, got {}", args.len()),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    match self.invoke_value(&args[0], &[], call_stack) {
      Ok(v) => Ok(v),
      Err(failure) => self.invoke_value(&args[1], &[Calcit::Str(failure.msg.into())], call_stack),
    }
  }

  fn eval_call_spread_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!("`&call-spread` expected callee and spread list, got {} argument(s)", args.len()),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    let flat_args = flatten_spread_args(&args[1..], "&call-spread", call_stack)?;
    self.invoke_value(&args[0], &flat_args, call_stack)
  }

  fn eval_apply_proc_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!("`&apply-proc` expected callee and spread list, got {} argument(s)", args.len()),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    let flat_args = flatten_spread_args(&args[1..], "&apply-proc", call_stack)?;
    match &args[0] {
      Calcit::Str(proc_name) => {
        let proc: CalcitProc = proc_name.as_ref().parse().map_err(|_| {
          CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Var,
            format!("`&apply-proc` targets unknown proc `{proc_name}`"),
            NATIVE_TYPED_IR_ERROR_CODE,
            call_stack,
            None,
          )
        })?;
        builtins::handle_proc(proc, &flat_args, call_stack)
      }
      callee => self.invoke_value(callee, &flat_args, call_stack),
    }
  }

  fn eval_method_spread_intrinsic(&mut self, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    if args.len() < 2 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!(
          "`&method-spread` expected method name and spread list, got {} argument(s)",
          args.len()
        ),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    let Calcit::Str(method_name) = &args[0] else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("`&method-spread` expected method name string, got: {}", args[0]),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    };
    let method_args = flatten_spread_args(&args[1..], "&method-spread", call_stack)?;
    if using_stack() {
      let next_stack = call_stack.extend(
        Arc::from(CORE_NS),
        method_name.clone(),
        StackKind::Method,
        &Calcit::Nil,
        &method_args,
      );
      builtins::meta::invoke_method(method_name.as_ref(), &method_args, &next_stack)
    } else {
      builtins::meta::invoke_method(method_name.as_ref(), &method_args, call_stack)
    }
  }

  fn invoke_value(&mut self, callee: &Calcit, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
    match callee {
      Calcit::Fn { id, info } => {
        if let Some(closure) = self.closures.get(id).cloned() {
          self.eval_typed_fn(&closure.ns, &closure.name, &closure.func, &closure.captured_scope, args, call_stack)
        } else {
          runner::run_fn(args, info, call_stack)
        }
      }
      Calcit::Proc(proc) => builtins::handle_proc(*proc, args, call_stack),
      Calcit::Registered(alias) => builtins::call_registered_proc(alias, args.to_vec(), call_stack),
      Calcit::Tag(tag) => eval_tag_accessor(tag, args, call_stack),
      Calcit::StructDef(struct_def) => {
        let resolved = resolve_runtime_struct_def(struct_def, call_stack);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Calcit::StructDef(resolved));
        call_args.extend_from_slice(args);
        builtins::structs::call_struct(&call_args)
      }
      Calcit::EnumDef(enum_def) => {
        let resolved = resolve_runtime_enum_def(enum_def, call_stack);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Calcit::EnumDef(resolved));
        call_args.extend_from_slice(args);
        builtins::meta::new_named_enum_value(&call_args)
      }
      Calcit::Method(name, MethodKind::Invoke(_)) => builtins::meta::invoke_method(name.as_ref(), args, call_stack),
      Calcit::Method(name, MethodKind::TagAccess) => eval_tag_accessor(&EdnTag::new(name.as_ref()), args, call_stack),
      other => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("cannot invoke non-callable value `{other}` in Typed Core IR evaluator"),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      )),
    }
  }

  fn make_closure(&mut self, ns: &Arc<str>, name: &Arc<str>, func: &TypedFn, captured_scope: &CalcitScope) -> Calcit {
    // Reclaim entries whose corresponding `Calcit::Fn` values have been dropped so tail
    // loops that allocate transient lambdas do not accumulate closure state.
    if self.closures.len() >= 256 {
      self.closures.retain(|_, entry| entry.owner.strong_count() > 0);
    }

    let id = gen_core_id();

    // Synthesize a matching `Calcit::Fn` body so if this closure is passed to a
    // `calcit.core` higher-order function (like `map`/`filter`/`foldl`), `runner::run_fn`
    // can invoke it accurately (or raise an explicit unsupported error instead of returning Nil).
    let mut arg_types: Vec<Arc<CalcitTypeAnnotation>> = func.params.iter().map(|p| p.ty.clone()).collect();
    let fn_args = if let Some(rest) = &func.rest_param {
      let mut marked: Vec<CalcitArgLabel> = func.params.iter().map(|p| CalcitArgLabel::Idx(p.idx)).collect();
      marked.push(CalcitArgLabel::RestMark);
      marked.push(CalcitArgLabel::Idx(rest.idx));
      arg_types.push(rest.ty.clone());
      CalcitFnArgs::MarkedArgs(marked)
    } else {
      CalcitFnArgs::Args(func.params.iter().map(|p| p.idx).collect())
    };
    let rest_type = func.rest_param.as_ref().map(|r| r.ty.clone());
    let call_shape = CalcitFnCallShape::from_parts(&fn_args, &arg_types, rest_type.is_some());
    let body = func.body.iter().map(|expr| lower_typed_expr_to_calcit_fallback(expr, ns)).collect();

    let info = Arc::new(CalcitFn {
      name: name.clone(),
      def_ns: ns.clone(),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(captured_scope.clone()),
      args: Arc::new(fn_args),
      call_shape,
      body,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: func.return_ty.clone(),
      arg_types,
      rest_type,
    });

    self.closures.insert(
      id.clone(),
      TypedClosure {
        ns: ns.clone(),
        name: name.clone(),
        func: func.clone(),
        captured_scope: captured_scope.clone(),
        owner: Arc::downgrade(&info),
      },
    );

    Calcit::Fn { id, info }
  }
}

fn eval_literal(lit: &TypedLiteral) -> Calcit {
  match lit {
    TypedLiteral::Unit => Calcit::Unit,
    TypedLiteral::Nil => Calcit::Nil,
    TypedLiteral::Bool(b) => Calcit::Bool(*b),
    TypedLiteral::Number(n) => Calcit::Number(*n),
    TypedLiteral::Str(s) => Calcit::Str(s.clone()),
    TypedLiteral::Tag(t) => Calcit::Tag(t.clone()),
    TypedLiteral::Buffer(bytes) => Calcit::Buffer(bytes.clone()),
  }
}

/// Recognizes the synthetic eta-wrapper produced by `lower_proc_as_lambda` so
/// Native Typed-IR evaluation preserves first-class `Calcit::Proc` values (and
/// their optional/variadic arity semantics when passed to higher-order helpers).
fn unwrap_proc_eta_lambda(func: &TypedFn) -> Option<CalcitProc> {
  if func.rest_param.is_some() || func.body.len() != 1 || func.params.is_empty() {
    return None;
  }
  let TypedExprKind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len() {
    return None;
  }
  for (i, (param, arg)) in func.params.iter().zip(args.iter()).enumerate() {
    if param.idx != (60_000 + i) as u16 || !param.sym.starts_with("__proc_arg_") {
      return None;
    }
    match &arg.kind {
      TypedExprKind::Local { idx, .. } if *idx == param.idx => {}
      _ => return None,
    }
  }
  Some(*proc)
}

fn bind_fn_params(
  fn_name: &str,
  func: &TypedFn,
  args: &[Calcit],
  scope: &mut CalcitScope,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let required = func.params.len();
  if let Some(rest) = &func.rest_param {
    if args.len() < required {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!("function `{fn_name}` expected at least {required} argument(s), got {}", args.len()),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    for (param, val) in func.params.iter().zip(args.iter()) {
      scope.insert_mut(param.idx, val.clone());
    }
    let rest_list = Calcit::from(args[required..].to_vec());
    scope.insert_mut(rest.idx, rest_list);
  } else {
    let trailing_option_count = func.params.iter().rev().take_while(|p| p.ty.is_option_type()).count();
    let min_required = required - trailing_option_count;
    if args.len() < min_required || args.len() > required {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Arity,
        format!(
          "function `{fn_name}` expected {min_required}..={required} argument(s), got {}",
          args.len()
        ),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      ));
    }
    for (i, param) in func.params.iter().enumerate() {
      let val = match args.get(i) {
        Some(v) => v.clone(),
        None => builtins::core_enum_value("Option", "none", vec![])?,
      };
      scope.insert_mut(param.idx, val);
    }
  }
  Ok(())
}

fn is_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
  def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/AnonymousEnum")
    || (def.definition_ref().is_none() && def.name().ref_str() == "AnonymousEnum")
}

fn flatten_spread_args(parts: &[Calcit], intrinsic_name: &str, call_stack: &CallStackList) -> Result<Vec<Calcit>, CalcitErr> {
  let Some((last, prefix)) = parts.split_last() else {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!("`{intrinsic_name}` expected a trailing spread list"),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  };
  let Calcit::List(tail) = last else {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("`{intrinsic_name}` expected a List as final spread argument, got: {last}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  };
  let mut flat = Vec::with_capacity(prefix.len() + tail.len());
  flat.extend_from_slice(prefix);
  for item in tail.iter() {
    flat.push(item.to_owned());
  }
  Ok(flat)
}

fn eval_parse_cirru_edn_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!("parse-cirru-edn-as expected 2 arguments, got {}", args.len()),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  }
  let Calcit::Str(text) = &args[0] else {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "parse-cirru-edn-as expected a string, got :{}",
        crate::calcit::brief_type_of_value(&args[0])
      ),
      call_stack,
      None,
    ));
  };
  let graph = parse_shape_arg(&args[1], "parse-cirru-edn-as", call_stack)?;
  let input = cirru_edn::parse(text.as_ref()).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Syntax,
      format!("parse-cirru-edn-as failed to parse Cirru EDN: {error}"),
      call_stack,
      None,
    )
  })?;
  crate::data::edn_decode::decode(&graph, &input)
    .map_err(|error| CalcitErr::use_msg_stack_location(CalcitErrKind::Type, error.to_string(), call_stack, None))
}

fn eval_decode_map_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!("decode-map-as expected 2 arguments, got {}", args.len()),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  }
  let graph = parse_shape_arg(&args[1], "decode-map-as", call_stack)?;
  crate::data::edn_decode::decode_map(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("decode-map-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })
}

fn eval_encode_map_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!("encode-map-as expected 2 arguments, got {}", args.len()),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  }
  let graph = parse_shape_arg(&args[1], "encode-map-as", call_stack)?;
  crate::data::map_encode::encode_map(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("encode-map-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })
}

fn parse_shape_arg(arg: &Calcit, intrinsic_name: &str, call_stack: &CallStackList) -> Result<DataShapeGraph, CalcitErr> {
  if let Some(handle) = DataShapeGraph::from_calcit_handle(arg) {
    return Ok(handle.as_ref().clone());
  }
  let Calcit::Str(json) = arg else {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!("{intrinsic_name} expected serialized DataShapeGraph JSON string, got: {arg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  };
  deserialize_data_shape_graph_json(json.as_ref(), call_stack).map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!("{intrinsic_name} failed to deserialize DataShapeGraph: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    )
  })
}

fn deserialize_data_shape_graph_json(json: &str, call_stack: &CallStackList) -> Result<DataShapeGraph, String> {
  let root_val: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
  let root = root_val
    .get("root")
    .and_then(|v| v.as_u64())
    .ok_or_else(|| "missing numeric `root`".to_owned())? as usize;
  let nodes_arr = root_val
    .get("nodes")
    .and_then(|v| v.as_array())
    .ok_or_else(|| "missing `nodes` array".to_owned())?;

  let mut nodes = Vec::with_capacity(nodes_arr.len());
  for (idx, item) in nodes_arr.iter().enumerate() {
    let kind = item
      .get("k")
      .and_then(|v| v.as_str())
      .ok_or_else(|| format!("node #{idx} missing `k`"))?;
    let node = match kind {
      "dynamic" => DataShapeNode::Dynamic,
      "nil" => DataShapeNode::Nil,
      "unit" => DataShapeNode::Unit,
      "bool" => DataShapeNode::Bool,
      "number" => DataShapeNode::Number,
      "numeric" => {
        let name = item
          .get("kind")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} numeric missing `kind`"))?;
        let refinement =
          CalcitNumericRefinement::from_name(name).ok_or_else(|| format!("node #{idx} unknown numeric refinement `{name}`"))?;
        DataShapeNode::Numeric(refinement)
      }
      "string" => DataShapeNode::String,
      "symbol" => DataShapeNode::Symbol,
      "tag" => DataShapeNode::Tag,
      "buffer" => DataShapeNode::Buffer,
      "quote" => DataShapeNode::CirruQuote,
      "ffi_resource" => DataShapeNode::FfiResource,
      "list" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} list missing `inner`"))? as usize;
        DataShapeNode::List(inner)
      }
      "set" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} set missing `inner`"))? as usize;
        DataShapeNode::Set(inner)
      }
      "ref" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} ref missing `inner`"))? as usize;
        DataShapeNode::Ref(inner)
      }
      "tuple" => {
        let slots = item
          .get("slots")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} tuple missing `slots`"))?
          .iter()
          .map(|v| {
            v.as_u64()
              .map(|n| n as usize)
              .ok_or_else(|| format!("node #{idx} invalid tuple slot"))
          })
          .collect::<Result<Vec<_>, _>>()?;
        DataShapeNode::Tuple(slots)
      }
      "map" => {
        let key = item
          .get("key")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map missing `key`"))? as usize;
        let value = item
          .get("value")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map missing `value`"))? as usize;
        DataShapeNode::Map { key, value }
      }
      "map_option" => {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("calcit.core/Option");
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("Option");
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map_option missing `inner`"))? as usize;
        let (nominal, nominal_path) = resolve_shape_enum_def(id, name, &[("none", 0), ("some", 1)], call_stack)?;
        DataShapeNode::MapOption {
          nominal,
          nominal_path,
          inner,
        }
      }
      "struct" => {
        let id = item
          .get("id")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} struct missing `id`"))?;
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} struct missing `name`"))?;
        let fields_arr = item
          .get("fields")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} struct missing `fields`"))?;
        let mut fields = Vec::with_capacity(fields_arr.len());
        for f in fields_arr {
          let pair = f.as_array().ok_or_else(|| format!("node #{idx} struct field not array"))?;
          if pair.len() != 2 {
            return Err(format!("node #{idx} struct field pair expected length 2"));
          }
          let tag = pair[0].as_str().ok_or_else(|| format!("node #{idx} struct field tag not string"))?;
          let child = pair[1].as_u64().ok_or_else(|| format!("node #{idx} struct field child not u64"))? as usize;
          fields.push((EdnTag::new(tag), child));
        }
        let field_tags: Vec<EdnTag> = fields.iter().map(|(t, _)| t.clone()).collect();
        let (nominal, nominal_path) = resolve_shape_struct_def(id, name, &field_tags, call_stack);
        DataShapeNode::Struct {
          nominal,
          nominal_path,
          type_args: Arc::from([]),
          fields,
        }
      }
      "enum" => {
        let id = item
          .get("id")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} enum missing `id`"))?;
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} enum missing `name`"))?;
        let variants_arr = item
          .get("variants")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} enum missing `variants`"))?;
        let mut variants = Vec::with_capacity(variants_arr.len());
        let mut fallback_variants: Vec<(&str, usize)> = Vec::with_capacity(variants_arr.len());
        for v in variants_arr {
          let pair = v.as_array().ok_or_else(|| format!("node #{idx} enum variant not array"))?;
          if pair.len() != 2 {
            return Err(format!("node #{idx} enum variant pair expected length 2"));
          }
          let tag = pair[0].as_str().ok_or_else(|| format!("node #{idx} enum variant tag not string"))?;
          let payloads = pair[1]
            .as_array()
            .ok_or_else(|| format!("node #{idx} enum variant payloads not array"))?
            .iter()
            .map(|p| {
              p.as_u64()
                .map(|n| n as usize)
                .ok_or_else(|| format!("node #{idx} invalid payload idx"))
            })
            .collect::<Result<Vec<_>, _>>()?;
          fallback_variants.push((tag, payloads.len()));
          variants.push((EdnTag::new(tag), payloads));
        }
        let (nominal, nominal_path) = resolve_shape_enum_def(id, name, &fallback_variants, call_stack)?;
        DataShapeNode::Enum {
          nominal,
          nominal_path,
          type_args: Arc::from([]),
          variants,
        }
      }
      "union" => {
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} union missing `name`"))?;
        let members = item
          .get("members")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} union missing `members`"))?
          .iter()
          .map(|m| {
            m.as_u64()
              .map(|n| n as usize)
              .ok_or_else(|| format!("node #{idx} invalid union member"))
          })
          .collect::<Result<Vec<_>, _>>()?;
        DataShapeNode::Union {
          name: Arc::from(name),
          nominal_path: None,
          members,
        }
      }
      other => return Err(format!("node #{idx} unknown data shape kind `{other}`")),
    };
    nodes.push(node);
  }
  DataShapeGraph::from_nodes(root, nodes).map_err(|e| e.to_string())
}

type NominalPath = (Arc<str>, Arc<str>);

fn resolve_shape_struct_def(
  id: &str,
  name: &str,
  field_tags: &[EdnTag],
  call_stack: &CallStackList,
) -> (Arc<CalcitStructDef>, Option<NominalPath>) {
  if let Some((ns, def_name)) = id.rsplit_once('/') {
    let path = Some((Arc::from(ns), Arc::from(def_name)));
    if let Ok(Calcit::StructDef(live)) = runner::evaluate_symbol_from_program(def_name, ns, None, call_stack) {
      return (live, path);
    }
    let mut def = CalcitStructDef::from_fields(EdnTag::new(name), field_tags.to_vec());
    def.definition_ref = Some(Arc::from(id));
    return (Arc::new(def), path);
  }
  (Arc::new(CalcitStructDef::from_fields(EdnTag::new(name), field_tags.to_vec())), None)
}

fn resolve_shape_enum_def(
  id: &str,
  name: &str,
  fallback_variants: &[(&str, usize)],
  call_stack: &CallStackList,
) -> Result<(Arc<CalcitEnumDef>, Option<NominalPath>), String> {
  if let Some((ns, def_name)) = id.rsplit_once('/') {
    let path = Some((Arc::from(ns), Arc::from(def_name)));
    if let Ok(Calcit::EnumDef(live)) = runner::evaluate_symbol_from_program(def_name, ns, None, call_stack) {
      return Ok((live, path));
    }
    let synthetic = build_fallback_enum_def(name, Some((ns, def_name)), fallback_variants)?;
    return Ok((Arc::new(synthetic), path));
  }
  let synthetic = build_fallback_enum_def(name, None, fallback_variants)?;
  Ok((Arc::new(synthetic), None))
}

fn build_fallback_enum_def(name: &str, def_ref: Option<(&str, &str)>, variants: &[(&str, usize)]) -> Result<CalcitEnumDef, String> {
  let mut sorted: Vec<(EdnTag, Calcit)> = variants
    .iter()
    .map(|(tag, arity)| {
      let payload_tags: Vec<Calcit> = (0..*arity).map(|_| Calcit::tag("dynamic")).collect();
      (EdnTag::new(*tag), Calcit::from(payload_tags))
    })
    .collect();
  sorted.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  let (fields, values): (Vec<EdnTag>, Vec<Calcit>) = sorted.into_iter().unzip();
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::new(name), fields);
  if let Some((ns, def)) = def_ref {
    struct_def.definition_ref = Some(Arc::from(format!("{ns}/{def}")));
  }
  let proto = CalcitStructValue::from_values(Arc::new(struct_def), values);
  CalcitEnumDef::from_struct(proto)
}

fn eval_tag_accessor(tag: &EdnTag, args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 1 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!("tag accessor `:{tag}` expected 1 argument, got {}", args.len()),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    ));
  }
  match &args[0] {
    Calcit::Struct(s) => s.get(tag.ref_str()).cloned().ok_or_else(|| {
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("struct `{}` does not define field `:{tag}`", s.struct_ref.name),
        NATIVE_TYPED_IR_ERROR_CODE,
        call_stack,
        None,
      )
    }),
    Calcit::Map(m) => Ok(m.get(&Calcit::Tag(tag.clone())).cloned().unwrap_or(Calcit::Nil)),
    other => Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("tag accessor `:{tag}` expected a struct or map, got: {other}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      call_stack,
      None,
    )),
  }
}

fn resolve_runtime_struct_def(def: &Arc<CalcitStructDef>, call_stack: &CallStackList) -> Arc<CalcitStructDef> {
  if let Some(fqn) = &def.definition_ref
    && let Some((ns, name)) = fqn.rsplit_once('/')
    && let Ok(Calcit::StructDef(live)) = runner::evaluate_symbol_from_program(name, ns, None, call_stack)
  {
    return live;
  }
  def.clone()
}

fn resolve_runtime_enum_def(def: &Arc<CalcitEnumDef>, call_stack: &CallStackList) -> Arc<CalcitEnumDef> {
  if let Some(fqn) = def.definition_ref()
    && let Some((ns, name)) = fqn.rsplit_once('/')
    && let Ok(Calcit::EnumDef(live)) = runner::evaluate_symbol_from_program(name, ns, None, call_stack)
  {
    return live;
  }
  def.clone()
}

fn make_fallback_local(param: &crate::typed_ir::TypedParam, current_ns: &Arc<str>) -> Calcit {
  Calcit::Local(CalcitLocal {
    idx: param.idx,
    sym: param.sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: current_ns.clone(),
      at_def: Arc::from("<typed-ir>"),
    }),
    location: None,
    type_info: param.ty.clone(),
  })
}

fn make_fallback_global(ns: &Arc<str>, def: &Arc<str>, def_id: Option<u32>, current_ns: &Arc<str>) -> Calcit {
  if ns.as_ref() == CORE_NS && builtins::is_registered_proc(def.as_ref()) {
    return Calcit::Registered(def.clone());
  }
  Calcit::Import(crate::calcit::CalcitImport {
    ns: ns.clone(),
    def: def.clone(),
    info: Arc::new(crate::calcit::ImportInfo::NsAs {
      alias: ns.clone(),
      at_def: Arc::from("<typed-ir>"),
      at_ns: current_ns.clone(),
    }),
    def_id,
  })
}

/// Fallback bridge that reconstructs a minimal `Calcit` expression for a `TypedFn` body
/// solely when a `Lambda` escapes into an external `calcit.core` higher-order function
/// (such as `map`, `filter`, or `foldl`) executed by the legacy `runner`.
fn lower_typed_expr_to_calcit_fallback(expr: &TypedExpr, current_ns: &Arc<str>) -> Calcit {
  match &expr.kind {
    TypedExprKind::Literal(lit) => eval_literal(lit),
    TypedExprKind::Local { sym, idx } => Calcit::Local(CalcitLocal {
      idx: *idx,
      sym: sym.clone(),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: current_ns.clone(),
        at_def: Arc::from("<typed-ir>"),
      }),
      location: expr.location.as_ref().map(|loc| loc.coord.clone()),
      type_info: expr.ty.clone(),
    }),
    TypedExprKind::GlobalRef { ns, def, def_id } => make_fallback_global(ns, def, *def_id, current_ns),
    TypedExprKind::CallProc { proc, args } => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Proc(*proc));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "&try-catch"
        && args.len() == 2
        && let TypedExprKind::Lambda(body_fn) = &args[0].kind
      {
        let body_expr = if body_fn.body.len() == 1 {
          lower_typed_expr_to_calcit_fallback(&body_fn.body[0], current_ns)
        } else {
          let mut block = Vec::with_capacity(body_fn.body.len() + 2);
          block.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
          block.push(Calcit::from(Vec::<Calcit>::new()));
          for item in &body_fn.body {
            block.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
          }
          Calcit::from(block)
        };
        return Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::Try, current_ns.clone()),
          body_expr,
          lower_typed_expr_to_calcit_fallback(&args[1], current_ns),
        ]);
      }
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&assert-numeric" && args.len() == 1 {
        return lower_typed_expr_to_calcit_fallback(&args[0], current_ns);
      }
      if callee_ns.as_ref() == CORE_NS && args.len() == 2 {
        let codec_syntax = match callee_def.as_ref() {
          "parse-cirru-edn-as" => Some(CalcitSyntax::ParseCirruEdnAs),
          "try-parse-cirru-edn-as" => Some(CalcitSyntax::TryParseCirruEdnAs),
          "decode-map-as" => Some(CalcitSyntax::DecodeMapAs),
          "try-decode-map-as" => Some(CalcitSyntax::TryDecodeMapAs),
          "encode-map-as" => Some(CalcitSyntax::EncodeMapAs),
          _ => None,
        };
        if let Some(syntax) = codec_syntax {
          let shape_handle = match &args[1].kind {
            TypedExprKind::Literal(TypedLiteral::Str(shape_json)) => {
              deserialize_data_shape_graph_json(shape_json.as_ref(), &CallStackList::default())
                .ok()
                .map(DataShapeGraph::into_calcit_handle)
            }
            TypedExprKind::Opaque(raw) if DataShapeGraph::from_calcit_handle(raw).is_some() => Some(raw.clone()),
            _ => None,
          };
          if let Some(handle) = shape_handle {
            return Calcit::from(vec![
              Calcit::Syntax(syntax, current_ns.clone()),
              lower_typed_expr_to_calcit_fallback(&args[0], current_ns),
              Calcit::Nil,
              handle,
            ]);
          }
        }
      }
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&call-spread" && args.len() >= 2 {
        let callee_expr = lower_typed_expr_to_calcit_fallback(&args[0], current_ns);
        let tail_expr = lower_typed_expr_to_calcit_fallback(&args[args.len() - 1], current_ns);
        let spread_args = if args.len() == 2 {
          tail_expr
        } else {
          let mut prefix_list = Vec::with_capacity(args.len() - 1);
          prefix_list.push(Calcit::Proc(CalcitProc::List));
          for a in &args[1..args.len() - 1] {
            prefix_list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
          }
          Calcit::from(vec![
            Calcit::Proc(CalcitProc::NativeListConcat),
            Calcit::from(prefix_list),
            tail_expr,
          ])
        };
        return Calcit::from(vec![
          make_fallback_global(callee_ns, &Arc::from("apply"), None, current_ns),
          callee_expr,
          spread_args,
        ]);
      }
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(make_fallback_global(callee_ns, callee_def, None, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallDynamic { callee, args } => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(lower_typed_expr_to_calcit_fallback(callee, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(cond, current_ns),
      lower_typed_expr_to_calcit_fallback(then_branch, current_ns),
      lower_typed_expr_to_calcit_fallback(else_branch, current_ns),
    ]),
    TypedExprKind::Let { binding, init, body } => {
      let mut list = Vec::with_capacity(body.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
      let pair = Calcit::from(vec![
        make_fallback_local(binding, current_ns),
        lower_typed_expr_to_calcit_fallback(init, current_ns),
      ]);
      list.push(pair);
      for item in body {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::Do(items) => {
      let mut list = Vec::with_capacity(items.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::CoreLet, current_ns.clone()));
      list.push(Calcit::from(Vec::<Calcit>::new()));
      for item in items {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::Recur(args) => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Proc(CalcitProc::Recur));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(CalcitProc::List));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(def) = struct_def {
        let resolved = resolve_runtime_struct_def(def, &CallStackList::default());
        let mut list = Vec::with_capacity(fields.len() * 2 + 2);
        list.push(Calcit::Proc(CalcitProc::NativeStruct));
        list.push(Calcit::StructDef(resolved));
        for (tag, val_expr) in fields {
          list.push(Calcit::Tag(tag.clone()));
          list.push(lower_typed_expr_to_calcit_fallback(val_expr, current_ns));
        }
        Calcit::from(list)
      } else {
        let mut list = Vec::with_capacity(fields.len() * 2 + 1);
        list.push(Calcit::Proc(CalcitProc::NativeLooseStruct));
        for (tag, val_expr) in fields {
          list.push(Calcit::Tag(tag.clone()));
          list.push(lower_typed_expr_to_calcit_fallback(val_expr, current_ns));
        }
        Calcit::from(list)
      }
    }
    TypedExprKind::StructFieldGet { target, field, .. } => Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructGet),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
      Calcit::Tag(field.clone()),
    ]),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      if updates.is_empty() {
        return lower_typed_expr_to_calcit_fallback(target, current_ns);
      }
      let mut list = Vec::with_capacity(updates.len() * 2 + 2);
      list.push(Calcit::Proc(CalcitProc::NativeStructWith));
      list.push(lower_typed_expr_to_calcit_fallback(target, current_ns));
      for upd in updates {
        list.push(Calcit::Tag(upd.field.clone()));
        list.push(lower_typed_expr_to_calcit_fallback(&upd.value, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      payloads,
      ..
    } => {
      if let Some(def) = enum_def.as_ref().filter(|e| !is_anonymous_enum_def(e)) {
        let resolved = resolve_runtime_enum_def(def, &CallStackList::default());
        let mut list = Vec::with_capacity(payloads.len() + 3);
        list.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
        list.push(Calcit::EnumDef(resolved));
        list.push(Calcit::Tag(variant.clone()));
        for p in payloads {
          list.push(lower_typed_expr_to_calcit_fallback(p, current_ns));
        }
        Calcit::from(list)
      } else {
        let mut list = Vec::with_capacity(payloads.len() + 2);
        list.push(Calcit::Proc(CalcitProc::NativeEnum));
        list.push(Calcit::Tag(variant.clone()));
        for p in payloads {
          list.push(lower_typed_expr_to_calcit_fallback(p, current_ns));
        }
        Calcit::from(list)
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut list = Vec::with_capacity(arms.len() + 2);
      list.push(Calcit::Syntax(CalcitSyntax::Match, current_ns.clone()));
      list.push(lower_typed_expr_to_calcit_fallback(scrutinee, current_ns));
      for arm in arms {
        let pat = match &arm.pattern {
          TypedMatchPattern::Wildcard => Calcit::Symbol {
            sym: Arc::from("_"),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: current_ns.clone(),
              at_def: Arc::from("<typed-ir>"),
            }),
            location: None,
          },
          TypedMatchPattern::Variant { tag, bindings, .. } => {
            let mut pat_items = Vec::with_capacity(bindings.len() + 1);
            pat_items.push(Calcit::Tag(tag.clone()));
            for b in bindings {
              pat_items.push(make_fallback_local(b, current_ns));
            }
            Calcit::from(pat_items)
          }
        };
        list.push(Calcit::from(vec![pat, lower_typed_expr_to_calcit_fallback(&arm.body, current_ns)]));
      }
      Calcit::from(list)
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      let mut list = Vec::with_capacity(args.len() + 2);
      list.push(Calcit::Method(method.clone(), MethodKind::Invoke(receiver.ty.clone())));
      list.push(lower_typed_expr_to_calcit_fallback(receiver, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let mut list = Vec::with_capacity(args.len() + 4);
      list.push(Calcit::Proc(CalcitProc::NativeTraitCall));
      list.push(match trait_def {
        Some(td) => Calcit::Trait(td.clone()),
        None => lower_typed_expr_to_calcit_fallback(trait_ref, current_ns),
      });
      list.push(Calcit::Tag(method.clone()));
      list.push(lower_typed_expr_to_calcit_fallback(receiver, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TupleNth { tuple, index } => Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeListNth),
      lower_typed_expr_to_calcit_fallback(tuple, current_ns),
      Calcit::Number(*index as f64),
    ]),
    TypedExprKind::MapLiteral { entries, .. } => {
      let mut list = Vec::with_capacity(entries.len() * 2 + 1);
      list.push(Calcit::Proc(CalcitProc::NativeMap));
      for (k, v) in entries {
        list.push(lower_typed_expr_to_calcit_fallback(k, current_ns));
        list.push(lower_typed_expr_to_calcit_fallback(v, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::SetLiteral { elements, .. } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(CalcitProc::Set));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => Calcit::StructDef(resolve_runtime_struct_def(s, &CallStackList::default())),
      TypedTypeValue::EnumDef(e) => Calcit::EnumDef(resolve_runtime_enum_def(e, &CallStackList::default())),
      TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
      TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
    },
    TypedExprKind::DynBox { value, trait_def } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::DynBox, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
      Calcit::Trait(trait_def.clone()),
    ]),
    TypedExprKind::AnyBox { value, type_key, .. } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AnyBox, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
      CompiledAnyTypeId::new(type_key.clone()).into_calcit_handle(),
    ]),
    TypedExprKind::AnyDowncast { boxed, type_key, .. } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AnyDowncast, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(boxed, current_ns),
      Calcit::Nil,
      CompiledAnyTypeId::new(type_key.clone()).into_calcit_handle(),
    ]),
    TypedExprKind::Lambda(func) => {
      if let Some(proc) = unwrap_proc_eta_lambda(func) {
        return Calcit::Proc(proc);
      }
      let mut params_list = Vec::with_capacity(func.params.len() + usize::from(func.rest_param.is_some()) * 2);
      for p in &func.params {
        params_list.push(make_fallback_local(p, current_ns));
      }
      if let Some(rest) = &func.rest_param {
        params_list.push(Calcit::Syntax(CalcitSyntax::ArgSpread, current_ns.clone()));
        params_list.push(make_fallback_local(rest, current_ns));
      }
      let mut list = Vec::with_capacity(func.body.len() + 3);
      list.push(Calcit::Syntax(CalcitSyntax::Defn, current_ns.clone()));
      list.push(Calcit::Symbol {
        sym: Arc::from("<lambda>"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: current_ns.clone(),
          at_def: Arc::from("<typed-ir>"),
        }),
        location: None,
      });
      list.push(Calcit::from(params_list));
      for item in &func.body {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::ResetRef { target, value } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Reset, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
    ]),
    TypedExprKind::Opaque(raw) => raw.clone(),
    TypedExprKind::JsHostBoundary(op) => Calcit::from(vec![
      Calcit::Proc(CalcitProc::Raise),
      Calcit::Str(Arc::from(format!(
        "[{NATIVE_TYPED_IR_UNSUPPORTED_CODE}] escaping Typed Core IR callback form `JsHostBoundary({op:?})` cannot be executed via legacy runner fallback"
      ))),
    ]),
  }
}

/// Helper to construct a [`TypedParam`] in unit tests.
#[cfg(test)]
fn test_param(sym: &str, idx: u16, ty: Arc<CalcitTypeAnnotation>) -> crate::typed_ir::TypedParam {
  crate::typed_ir::TypedParam {
    sym: Arc::from(sym),
    idx,
    ty,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::CalcitProc;
  use crate::typed_ir::{TypedEffects, TypedMatchArm, TypedModule, TypedStructFieldUpdate};
  use std::collections::BTreeMap;

  fn num_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn bool_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn str_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::String)
  }

  fn num_lit(n: f64) -> TypedExpr {
    TypedExpr::new(num_ty(), TypedExprKind::Literal(TypedLiteral::Number(n)))
  }

  #[test]
  fn eval_literals_let_if_and_loop_recur() {
    let idx_n = CalcitLocal::track_sym(&Arc::from("n"));
    let idx_acc = CalcitLocal::track_sym(&Arc::from("acc"));
    let idx_x = CalcitLocal::track_sym(&Arc::from("x"));

    // (let ((x 5)) ((fn (n acc) (if (&= n 0) acc (recur (&- n 1) (&+ acc n)))) x 0))
    let loop_fn = TypedFn {
      params: vec![test_param("n", idx_n, num_ty()), test_param("acc", idx_acc, num_ty())],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::If {
          cond: Box::new(TypedExpr::new(
            bool_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeEquals,
              args: vec![
                TypedExpr::new(
                  num_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("n"),
                    idx: idx_n,
                  },
                ),
                num_lit(0.0),
              ],
            },
          )),
          then_branch: Box::new(TypedExpr::new(
            num_ty(),
            TypedExprKind::Local {
              sym: Arc::from("acc"),
              idx: idx_acc,
            },
          )),
          else_branch: Box::new(TypedExpr::new(
            num_ty(),
            TypedExprKind::Recur(vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeMinus,
                  args: vec![
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("n"),
                        idx: idx_n,
                      },
                    ),
                    num_lit(1.0),
                  ],
                },
              ),
              TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeAdd,
                  args: vec![
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("acc"),
                        idx: idx_acc,
                      },
                    ),
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("n"),
                        idx: idx_n,
                      },
                    ),
                  ],
                },
              ),
            ]),
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };

    let body_expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: test_param("x", idx_x, num_ty()),
        init: Box::new(num_lit(5.0)),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallDynamic {
            callee: Box::new(TypedExpr::new(num_ty(), TypedExprKind::Lambda(loop_fn))),
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("x"),
                  idx: idx_x,
                },
              ),
              num_lit(0.0),
            ],
          },
        )],
      },
    );

    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);
    let result = eval
      .eval_expr(
        &body_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate loop/recur");
    assert_eq!(result, Calcit::Number(15.0));
  }

  #[test]
  fn eval_struct_construct_field_get_and_update() {
    let struct_def = Arc::new(CalcitStructDef {
      definition_ref: None,
      name: EdnTag::new("Point"),
      fields: Arc::new(vec![EdnTag::new("x"), EdnTag::new("y")]),
      declaration_fields: None,
      field_types: Arc::new(vec![num_ty(), num_ty()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    });
    let struct_ty = Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(vec![])));
    let construct = TypedExpr::new(
      struct_ty.clone(),
      TypedExprKind::StructConstruct {
        struct_def: Some(struct_def),
        fields: vec![(EdnTag::new("y"), num_lit(20.0)), (EdnTag::new("x"), num_lit(10.0))],
      },
    );
    let updated = TypedExpr::new(
      struct_ty,
      TypedExprKind::StructFieldUpdate {
        target: Box::new(construct),
        updates: vec![TypedStructFieldUpdate {
          field: EdnTag::new("x"),
          field_index: Some(0),
          value: num_lit(42.0),
        }],
      },
    );
    let read_x = TypedExpr::new(
      num_ty(),
      TypedExprKind::StructFieldGet {
        target: Box::new(updated),
        field: EdnTag::new("x"),
        field_index: Some(0),
      },
    );

    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);
    let result = eval
      .eval_expr(&read_x, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect("evaluate struct ops");
    assert_eq!(result, Calcit::Number(42.0));
  }

  #[test]
  fn eval_enum_construct_match_and_collections() {
    let idx_v = CalcitLocal::track_sym(&Arc::from("v"));
    let scrutinee = TypedExpr::new(
      num_ty(),
      TypedExprKind::EnumConstruct {
        enum_def: None,
        variant: EdnTag::new("ok"),
        variant_index: Some(0),
        payloads: vec![num_lit(99.0)],
      },
    );
    let match_expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Match {
        scrutinee: Box::new(scrutinee),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("ok"),
              variant_index: Some(0),
              bindings: vec![test_param("v", idx_v, num_ty())],
            },
            body: TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeAdd,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("v"),
                      idx: idx_v,
                    },
                  ),
                  num_lit(1.0),
                ],
              },
            ),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Wildcard,
            body: num_lit(0.0),
          },
        ],
      },
    );

    let tuple_expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::TupleNth {
        tuple: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
          TypedExprKind::TupleLiteral {
            elements: vec![
              match_expr,
              TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi")))),
            ],
          },
        )),
        index: 0,
      },
    );

    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);
    let result = eval
      .eval_expr(
        &tuple_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate enum match & tuple");
    assert_eq!(result, Calcit::Number(100.0));
  }

  #[test]
  fn eval_any_box_and_downcast_and_rejects_opaque() {
    let _program_guard = program::lock_program_test_state();
    let core = crate::core_snapshot().expect("load core snapshot");
    let program_data = program::extract_program_data(core).expect("extract core program data");
    *program::PROGRAM_CODE_DATA.write().expect("write core program data") = program_data;

    let any_ty = Arc::new(CalcitTypeAnnotation::Any);
    let key = Arc::from("Number");
    let hash = crate::calcit::canonical_type_hash("Number");
    let boxed = TypedExpr::new(
      any_ty,
      TypedExprKind::AnyBox {
        value: Box::new(num_lit(7.0)),
        type_key: Arc::clone(&key),
        type_hash: hash,
      },
    );
    let hit = TypedExpr::new(
      num_ty(),
      TypedExprKind::AnyDowncast {
        boxed: Box::new(boxed.clone()),
        target_ty: num_ty(),
        type_key: key,
        type_hash: hash,
      },
    );
    let miss = TypedExpr::new(
      str_ty(),
      TypedExprKind::AnyDowncast {
        boxed: Box::new(boxed),
        target_ty: str_ty(),
        type_key: Arc::from("String"),
        type_hash: crate::calcit::canonical_type_hash("String"),
      },
    );

    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);
    let hit_val = eval
      .eval_expr(&hit, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect("downcast hit");
    assert_eq!(
      hit_val,
      builtins::core_enum_value("Option", "some", vec![Calcit::Number(7.0)]).unwrap()
    );

    let miss_val = eval
      .eval_expr(&miss, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect("downcast miss");
    assert_eq!(miss_val, builtins::core_enum_value("Option", "none", vec![]).unwrap());

    let opaque = TypedExpr::new(num_ty(), TypedExprKind::Opaque(Calcit::Nil));
    let err = eval
      .eval_expr(&opaque, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect_err("opaque must be rejected");
    assert_eq!(err.code.as_deref(), Some(NATIVE_TYPED_IR_UNSUPPORTED_CODE));
  }

  #[test]
  fn eval_entry_calls_direct_typed_functions() {
    let ns: Arc<str> = Arc::from("app.main");
    let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("double"),
      TypedDef {
        ns: ns.clone(),
        name: Arc::from("double"),
        schema: num_ty(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![test_param("a", idx_a, num_ty())],
          rest_param: None,
          return_ty: num_ty(),
          body: vec![TypedExpr::new(
            num_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeMultiply,
              args: vec![
                TypedExpr::new(
                  num_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("a"),
                    idx: idx_a,
                  },
                ),
                num_lit(2.0),
              ],
            },
          )],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    );
    defs.insert(
      Arc::from("main!"),
      TypedDef {
        ns: ns.clone(),
        name: Arc::from("main!"),
        schema: num_ty(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(TypedFn {
          params: vec![],
          rest_param: None,
          return_ty: num_ty(),
          body: vec![TypedExpr::new(
            num_ty(),
            TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("double"),
              args: vec![num_lit(21.0)],
            },
          )],
          export_kind: TypedExportKind::Normal,
          is_async: false,
        }),
      },
    );

    let mut modules = BTreeMap::new();
    modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
    let program = TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    };

    let mut eval = TypedIrEvaluator::new(&program);
    let result = eval
      .eval_entry("app.main", "main!", &[], &CallStackList::default())
      .expect("eval_entry");
    assert_eq!(result, Calcit::Number(42.0));
  }

  #[test]
  fn eval_try_catch_handles_success_lazily_and_catches_errors() {
    let idx_err = CalcitLocal::track_sym(&Arc::from("err"));
    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);

    // Success path: handler expression raises if evaluated, proving lazy handler semantics.
    let ok_thunk = TypedExpr::new(
      num_ty(),
      TypedExprKind::Lambda(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![num_lit(99.0)],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    );
    let poison_handler = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::Raise,
        args: vec![TypedExpr::new(
          str_ty(),
          TypedExprKind::Literal(TypedLiteral::Str(Arc::from("handler should not be evaluated"))),
        )],
      },
    );
    let ok_try = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&try-catch"),
        args: vec![ok_thunk, poison_handler],
      },
    );
    let ok_val = eval
      .eval_expr(&ok_try, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect("try-catch success");
    assert_eq!(ok_val, Calcit::Number(99.0));

    // Error path: body raises and handler receives the error message string.
    let err_thunk = TypedExpr::new(
      str_ty(),
      TypedExprKind::Lambda(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: str_ty(),
        body: vec![TypedExpr::new(
          str_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::Raise,
            args: vec![TypedExpr::new(
              str_ty(),
              TypedExprKind::Literal(TypedLiteral::Str(Arc::from("boom"))),
            )],
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    );
    let catch_handler = TypedExpr::new(
      str_ty(),
      TypedExprKind::Lambda(TypedFn {
        params: vec![test_param("err", idx_err, str_ty())],
        rest_param: None,
        return_ty: str_ty(),
        body: vec![TypedExpr::new(
          str_ty(),
          TypedExprKind::Local {
            sym: Arc::from("err"),
            idx: idx_err,
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    );
    let err_try = TypedExpr::new(
      str_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&try-catch"),
        args: vec![err_thunk, catch_handler],
      },
    );
    let caught = eval
      .eval_expr(&err_try, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
      .expect("try-catch recovery");
    assert_eq!(caught, Calcit::Str(Arc::from("boom")));
  }

  #[test]
  fn eval_apply_proc_and_anonymous_struct_enum_semantics() {
    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);

    // `&apply-proc` with fixed prefix + spread list: `(&apply-proc "&list:concat" ([] 1) ([] ([] 2 3) ([] 4)))`
    let spread_concat = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::List(num_ty())),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&list:concat")))),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::List(num_ty())),
            TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![num_lit(1.0)],
            },
          ),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::List(num_ty())))),
            TypedExprKind::ListLiteral {
              elem_ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
              elements: vec![
                TypedExpr::new(
                  Arc::new(CalcitTypeAnnotation::List(num_ty())),
                  TypedExprKind::ListLiteral {
                    elem_ty: num_ty(),
                    elements: vec![num_lit(2.0), num_lit(3.0)],
                  },
                ),
                TypedExpr::new(
                  Arc::new(CalcitTypeAnnotation::List(num_ty())),
                  TypedExprKind::ListLiteral {
                    elem_ty: num_ty(),
                    elements: vec![num_lit(4.0)],
                  },
                ),
              ],
            },
          ),
        ],
      },
    );
    let concat_val = eval
      .eval_expr(
        &spread_concat,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate &apply-proc");
    assert_eq!(
      concat_val,
      Calcit::from(vec![
        Calcit::Number(1.0),
        Calcit::Number(2.0),
        Calcit::Number(3.0),
        Calcit::Number(4.0)
      ])
    );

    // Anonymous struct with unsorted fields must sort fields so `.get` / binary search works.
    let anon_struct = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::StructConstruct {
        struct_def: None,
        fields: vec![
          (EdnTag::new("z"), num_lit(3.0)),
          (EdnTag::new("a"), num_lit(1.0)),
          (EdnTag::new("m"), num_lit(2.0)),
        ],
      },
    );
    let struct_val = eval
      .eval_expr(
        &anon_struct,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate anonymous struct");
    let Calcit::Struct(sv) = struct_val else {
      panic!("expected Struct, got {struct_val}");
    };
    assert_eq!(sv.get("a"), Some(&Calcit::Number(1.0)));
    assert_eq!(sv.get("m"), Some(&Calcit::Number(2.0)));
    assert_eq!(sv.get("z"), Some(&Calcit::Number(3.0)));

    // `calcit.core/AnonymousEnum` must produce an anonymous runtime enum (`sum_type: None`).
    let anon_enum_def = Arc::new(
      build_fallback_enum_def("AnonymousEnum", Some((CORE_NS, "AnonymousEnum")), &[("pair", 1)]).expect("build AnonymousEnum"),
    );
    let anon_enum_expr = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::EnumValue(anon_enum_def.clone())),
      TypedExprKind::EnumConstruct {
        enum_def: Some(anon_enum_def),
        variant: EdnTag::new("pair"),
        variant_index: Some(0),
        payloads: vec![num_lit(7.0)],
      },
    );
    let enum_val = eval
      .eval_expr(
        &anon_enum_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate AnonymousEnum");
    let Calcit::Enum(ev) = enum_val else {
      panic!("expected Enum, got {enum_val}");
    };
    assert!(ev.sum_type.is_none(), "AnonymousEnum must have sum_type == None");
  }

  #[test]
  fn eval_data_shape_codecs_roundtrip() {
    let program = TypedProgram::default();
    let mut eval = TypedIrEvaluator::new(&program);

    // Shape for `List Number`: root = 1, nodes = [Number, List(0)]
    let shape_json = r#"{"root":1,"nodes":[{"k":"number"},{"k":"list","inner":0}]}"#;
    let parse_expr = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::List(num_ty())),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("parse-cirru-edn-as"),
        args: vec![
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("[] 1 2 3")))),
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json)))),
        ],
      },
    );
    let parsed = eval
      .eval_expr(
        &parse_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("parse-cirru-edn-as");
    assert_eq!(
      parsed,
      Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)])
    );

    // `parse-cirru-edn-as` on invalid input returns a type error.
    let bad_parse = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::List(num_ty())),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("parse-cirru-edn-as"),
        args: vec![
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("[] |oops")))),
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json)))),
        ],
      },
    );
    let err = eval
      .eval_expr(
        &bad_parse,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect_err("invalid EDN must fail parse-cirru-edn-as");
    assert_eq!(err.kind, CalcitErrKind::Type);

    // `encode-map-as` / `decode-map-as` roundtrip on a struct shape.
    let struct_shape_json = r#"{"root":1,"nodes":[{"k":"number"},{"k":"struct","id":"test.ns/Box","name":"Box","fields":[["v",0]]}]}"#;
    let map_input = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty())),
      TypedExprKind::MapLiteral {
        key_ty: Arc::new(CalcitTypeAnnotation::Tag),
        val_ty: num_ty(),
        entries: vec![(
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Tag),
            TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("v"))),
          ),
          num_lit(42.0),
        )],
      },
    );
    let decode_expr = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("decode-map-as"),
        args: vec![
          map_input,
          TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(struct_shape_json)))),
        ],
      },
    );
    let decoded = eval
      .eval_expr(
        &decode_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("decode-map-as");
    let Calcit::Struct(ref sv) = decoded else {
      panic!("expected decoded Struct, got {decoded}");
    };
    assert_eq!(sv.get("v"), Some(&Calcit::Number(42.0)));

    let encoded = eval_encode_map_as_intrinsic(&[decoded, Calcit::Str(Arc::from(struct_shape_json))], &CallStackList::default())
      .expect("encode-map-as");
    let Calcit::Map(m) = encoded else {
      panic!("expected encoded Map, got {encoded}");
    };
    assert_eq!(m.get(&Calcit::Tag(EdnTag::new("v"))), Some(&Calcit::Number(42.0)));
  }

  #[test]
  fn eval_call_spread_map_tag_method_enum_identity_and_try_recur() {
    let program = TypedProgram {
      modules: BTreeMap::new(),
      external_schemas: BTreeMap::new(),
    };
    let mut eval = TypedIrEvaluator::new(&program);

    // 1. `&call-spread` with fixed prefix + trailing spread list calling a typed lambda.
    let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
    let idx_b = CalcitLocal::track_sym(&Arc::from("b"));
    let idx_c = CalcitLocal::track_sym(&Arc::from("c"));
    let sum3 = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::Lambda(TypedFn {
        params: vec![
          test_param("a", idx_a, num_ty()),
          test_param("b", idx_b, num_ty()),
          test_param("c", idx_c, num_ty()),
        ],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeAdd,
                  args: vec![
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("a"),
                        idx: idx_a,
                      },
                    ),
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("b"),
                        idx: idx_b,
                      },
                    ),
                  ],
                },
              ),
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("c"),
                  idx: idx_c,
                },
              ),
            ],
          },
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    );
    let call_spread = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&call-spread"),
        args: vec![
          sum3,
          num_lit(10.0),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::List(num_ty())),
            TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![num_lit(20.0), num_lit(12.0)],
            },
          ),
        ],
      },
    );
    let spread_res = eval
      .eval_expr(
        &call_spread,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate &call-spread");
    assert_eq!(spread_res, Calcit::Number(42.0));

    // 2. Map tag-access fallback helper (`dict.:alpha` and missing key -> `nil`).
    let map_val = eval
      .eval_expr(
        &TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty())),
          TypedExprKind::MapLiteral {
            key_ty: Arc::new(CalcitTypeAnnotation::Tag),
            val_ty: num_ty(),
            entries: vec![(
              TypedExpr::new(
                Arc::new(CalcitTypeAnnotation::Tag),
                TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("alpha"))),
              ),
              num_lit(99.0),
            )],
          },
        ),
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate map literal");
    let tag_val = eval_tag_accessor(&EdnTag::new("alpha"), std::slice::from_ref(&map_val), &CallStackList::default())
      .expect("map tag-access fallback");
    assert_eq!(tag_val, Calcit::Number(99.0));
    let missing_val =
      eval_tag_accessor(&EdnTag::new("missing"), &[map_val], &CallStackList::default()).expect("missing map tag-access returns nil");
    assert_eq!(missing_val, Calcit::Nil);

    // 3. Separate 0-payload `EnumConstruct` evaluations have distinct reference identities (`identical?`).
    let none_expr = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::EnumConstruct {
        enum_def: None,
        variant: EdnTag::new("none"),
        variant_index: Some(0),
        payloads: vec![],
      },
    );
    let e1 = eval
      .eval_expr(
        &none_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("construct first none");
    let e2 = eval
      .eval_expr(
        &none_expr,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("construct second none");
    assert_eq!(e1, e2);
    assert!(builtins::is_identical(&e1, &e1));
    assert!(!builtins::is_identical(&e1, &e2));

    // 4. Tail `recur` propagates through `&try-catch`'s 0-arg thunk to enclosing loop.
    let idx_i = CalcitLocal::track_sym(&Arc::from("i"));
    let idx_err = CalcitLocal::track_sym(&Arc::from("e"));
    let loop_with_try = TypedFn {
      params: vec![test_param("i", idx_i, num_ty())],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("&try-catch"),
          args: vec![
            TypedExpr::new(
              Arc::new(CalcitTypeAnnotation::Dynamic),
              TypedExprKind::Lambda(TypedFn {
                params: vec![],
                rest_param: None,
                return_ty: num_ty(),
                body: vec![TypedExpr::new(
                  num_ty(),
                  TypedExprKind::If {
                    cond: Box::new(TypedExpr::new(
                      bool_ty(),
                      TypedExprKind::CallProc {
                        proc: CalcitProc::NativeGreaterThan,
                        args: vec![
                          TypedExpr::new(
                            num_ty(),
                            TypedExprKind::Local {
                              sym: Arc::from("i"),
                              idx: idx_i,
                            },
                          ),
                          num_lit(3.0),
                        ],
                      },
                    )),
                    then_branch: Box::new(TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("i"),
                        idx: idx_i,
                      },
                    )),
                    else_branch: Box::new(TypedExpr::new(
                      Arc::new(CalcitTypeAnnotation::Never),
                      TypedExprKind::Recur(vec![TypedExpr::new(
                        num_ty(),
                        TypedExprKind::CallProc {
                          proc: CalcitProc::NativeAdd,
                          args: vec![
                            TypedExpr::new(
                              num_ty(),
                              TypedExprKind::Local {
                                sym: Arc::from("i"),
                                idx: idx_i,
                              },
                            ),
                            num_lit(1.0),
                          ],
                        },
                      )]),
                    )),
                  },
                )],
                is_async: false,
                export_kind: TypedExportKind::Normal,
              }),
            ),
            TypedExpr::new(
              Arc::new(CalcitTypeAnnotation::Dynamic),
              TypedExprKind::Lambda(TypedFn {
                params: vec![test_param("e", idx_err, str_ty())],
                rest_param: None,
                return_ty: num_ty(),
                body: vec![num_lit(0.0)],
                is_async: false,
                export_kind: TypedExportKind::Normal,
              }),
            ),
          ],
        },
      )],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };
    let loop_call = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDynamic {
        callee: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Dynamic),
          TypedExprKind::Lambda(loop_with_try),
        )),
        args: vec![num_lit(1.0)],
      },
    );
    let recur_val = eval
      .eval_expr(
        &loop_call,
        &CalcitScope::default(),
        &Arc::from("test.ns"),
        &CallStackList::default(),
      )
      .expect("evaluate tail recur inside &try-catch");
    assert_eq!(recur_val, Calcit::Number(4.0));
  }

  #[test]
  fn fallback_lowering_preserves_data_shape_codec_callbacks_for_list_sort_by() {
    let _guard = program::lock_program_test_state();
    let core = crate::load_core_snapshot().expect("embedded core");
    let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.sort/main!) (:reload-fn |demo.sort/main!)
  :files $ {}
    |demo.sort $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.sort
      :defs $ {}
        |Item $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:rank Number) (:name String)
        |rank-of $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Map Tag Dynamic) (-> Number) (:open :decode)
          :code $ quote $ defn rank-of (raw)
            let
                item $ decode-map-as raw Item
              :rank item
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number)) (:open :decode)
          :code $ quote $ defn main! ()
            let
                a $ {} (:rank 3) (:name |c)
                b $ {} (:rank 1) (:name |a)
                c $ {} (:rank 2) (:name |b)
                sorted $ &list:sort-by ([] a b c) rank-of
              map sorted rank-of
"#;
    let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
    let snap = crate::snapshot::load_snapshot_data(&edn, "<sort-by-decode-test>").expect("load snapshot");
    let mut data = program::extract_program_data(&core).expect("core program");
    data.extend(program::extract_program_data(&snap).expect("app program"));
    *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

    let warnings = std::cell::RefCell::new(Vec::new());
    let stack = CallStackList::default();
    crate::runner::preprocess::ensure_ns_def_compiled("demo.sort", "main!", &warnings, &stack).expect("preprocess main!");

    let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
    let target_ns = HashSet::from(["demo.sort".to_owned()]);
    let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
    let mut evaluator = TypedIrEvaluator::new(&typed);
    let result = evaluator
      .eval_entry("demo.sort", "main!", &[], &stack)
      .expect("TypedIrEvaluator should run &list:sort-by with decode-map-as callback");

    assert_eq!(
      result,
      Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)])
    );
  }
}
