//! Strict Typed Core IR gate and prototype evaluator for Native execution (Stage 2.4 Phase 1).
//!
//! Brings Native execution (`calcit <entry>`, `calcit eval`, `calcit test`) into convergence
//! with Typed Core JS (`calcit js`) and Perceus WASM (`calcit wasm` / `calcit wasi`):
//!
//! 1. **Verification gate**: lowers the reachable compiled program into [`TypedProgram`],
//!    prunes definitions to the entry-reachable static closure, runs [`lint_typed_program`]
//!    and [`audit_static_core_ir`], and rejects any `Dynamic` leakage, `Opaque` node,
//!    `JsHostBoundary` construct, or `CoreLint` type/arity/exhaustiveness violation with an
//!    explicit `E_NATIVE_TYPED_IR` diagnostic.
//! 2. **Prototype evaluator**: executes the verified [`TypedProgram`] directly over the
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
use crate::calcit::{
  CORE_NS, Calcit, CalcitAnyBox, CalcitArgLabel, CalcitDynTrait, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitFn,
  CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitLocal, CalcitScope, CalcitStructDef, CalcitStructValue, CalcitSyntax,
  CalcitTypeAnnotation, gen_core_id,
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
static NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Enable or disable strict Native Typed Core IR mode process-wide.
pub fn set_native_typed_ir_mode(enabled: bool) {
  NATIVE_TYPED_IR_MODE.store(enabled, Ordering::SeqCst);
}

/// Returns `true` when strict Native Typed Core IR execution is active via CLI flag
/// (`--strict-typed-ir`), scoped [`NativeTypedIrGuard`], or `CALCIT_NATIVE_TYPED_IR=1|true`.
pub fn native_typed_ir_mode_enabled() -> bool {
  if NATIVE_TYPED_IR_MODE.load(Ordering::SeqCst) || NATIVE_TYPED_IR_GUARD_COUNT.load(Ordering::SeqCst) > 0 {
    return true;
  }
  matches!(
    std::env::var(NATIVE_TYPED_IR_ENV).ok().as_deref(),
    Some("1" | "true" | "TRUE" | "yes" | "on")
  )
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

fn is_internal_or_core_ns(ns: &str) -> bool {
  ns == CORE_NS || ns.starts_with("calcit.$")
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

  // Always retain nominal type/trait/impl declarations in reached namespaces so Core Lint
  // and runtime trait dispatch have complete static metadata.
  let reached_namespaces: HashSet<Arc<str>> = visited.iter().map(|(ns, _)| ns.clone()).collect();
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

/// Lower the reachable compiled program for `(init_ns, init_def)` into [`TypedProgram`]
/// and enforce both [`lint_typed_program`] and [`audit_static_core_ir`].
pub fn lower_and_verify_native_entry(init_ns: &str, init_def: &str) -> Result<VerifiedNativeTypedProgram, CalcitErr> {
  let compiled = program::clone_reachable_compiled_program_snapshot().map_err(|msg| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Unexpected,
      format!("failed to snapshot compiled program for Native Typed Core IR: {msg}"),
      NATIVE_TYPED_IR_ERROR_CODE,
      &CallStackList::default(),
      None,
    )
  })?;

  let mut target_namespaces: HashSet<String> = compiled
    .keys()
    .filter(|ns| !is_internal_or_core_ns(ns.as_ref()) || ns.as_ref() == init_ns)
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
  let reachable = collect_reachable_defs(&typed_program, init_ns, init_def);
  if !reachable.is_empty() {
    for (ns, module) in &mut typed_program.modules {
      module
        .defs
        .retain(|def_name, _| reachable.contains(&(ns.clone(), def_name.clone())));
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

/// Lower, verify via Core Lint + Static Core audit, and evaluate `(init_ns, init_def)`
/// directly through [`TypedIrEvaluator`].
pub fn run_verified_native_typed_ir(init_ns: &str, init_def: &str, params: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let verified = lower_and_verify_native_entry(init_ns, init_def)?;
  let mut evaluator = TypedIrEvaluator::new(&verified.program);
  evaluator.eval_entry(init_ns, init_def, params, &CallStackList::default())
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

    let mut current_args: Vec<Calcit> = initial_args.to_vec();
    let mut fn_scope = CalcitScope::from_parent(captured_scope, func.params.len() + usize::from(func.rest_param.is_some()));
    let checkpoint = fn_scope.frame_checkpoint();

    loop {
      runner::check_shutdown(call_stack)?;
      runner::check_stack_budget(call_stack)?;
      fn_scope.restore_frame(checkpoint);
      bind_fn_params(fn_name, func, &current_args, &mut fn_scope, call_stack)?;

      let mut last_value = Calcit::Unit;
      let mut recur_args: Option<Vec<Calcit>> = None;
      for (idx, stmt) in func.body.iter().enumerate() {
        let is_last = idx + 1 == func.body.len();
        match self.eval_expr_step(stmt, &fn_scope, fn_ns, call_stack)? {
          EvalOutcome::Value(v) => {
            last_value = v;
          }
          EvalOutcome::Recur(next_args) => {
            if !is_last {
              return Err(CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Unexpected,
                format!("non-tail `recur` in `{fn_ns}/{fn_name}`"),
                NATIVE_TYPED_IR_ERROR_CODE,
                call_stack,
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
        let val = if using_stack() {
          let next_stack = call_stack.extend(current_ns.clone(), method.clone(), StackKind::Method, &Calcit::Nil, &method_args);
          builtins::meta::invoke_method(method.as_ref(), &method_args, &next_stack)?
        } else {
          builtins::meta::invoke_method(method.as_ref(), &method_args, call_stack)?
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
        let resolved_enum = enum_def.as_ref().map(|e| resolve_runtime_enum_def(e, call_stack));
        Ok(EvalOutcome::Value(Calcit::Enum(CalcitEnumValue::new(
          Arc::new(Calcit::Tag(variant.clone())),
          evaluated_payloads,
          resolved_enum,
        ))))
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
        let closure_val = self.make_closure(current_ns, &Arc::from("<lambda>"), func, scope);
        Ok(EvalOutcome::Value(closure_val))
      }

      TypedExprKind::ResetRef { target, value } => {
        let target_val = self.eval_expr(target, scope, current_ns, call_stack)?;
        let new_val = self.eval_expr(value, scope, current_ns, call_stack)?;
        match target_val {
          Calcit::Ref(_path, locked_pair) => {
            builtins::modify_ref(locked_pair, new_val.clone(), call_stack)?;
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
        TypedDefKind::ImplDef(_) => runner::evaluate_symbol_from_program(def_name.as_ref(), ns.as_ref(), def_id, call_stack)?,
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

    if callee_ns.as_ref() == CORE_NS && builtins::is_registered_proc(callee_def.as_ref()) {
      return builtins::call_registered_proc(callee_def, args.to_vec(), call_stack);
    }

    let callee = runner::evaluate_symbol_from_program(callee_def.as_ref(), callee_ns.as_ref(), None, call_stack)?;
    self.invoke_value(&callee, args, call_stack)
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
      Calcit::Tag(tag) => {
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

/// Fallback bridge that reconstructs a minimal `Calcit` expression for a `TypedFn` body
/// solely when a `Lambda` escapes into an external `calcit.core` higher-order function
/// (such as `map`, `filter`, or `foldl`) executed by the legacy `runner`.
fn lower_typed_expr_to_calcit_fallback(expr: &TypedExpr, current_ns: &Arc<str>) -> Calcit {
  match &expr.kind {
    TypedExprKind::Literal(lit) => eval_literal(lit),
    TypedExprKind::Local { sym, idx } => Calcit::Local(CalcitLocal {
      idx: *idx,
      sym: sym.clone(),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: current_ns.clone(),
        at_def: Arc::from("<typed-ir>"),
      }),
      location: expr.location.as_ref().map(|loc| loc.coord.clone()),
      type_info: expr.ty.clone(),
    }),
    TypedExprKind::GlobalRef { ns, def, def_id } => Calcit::Import(crate::calcit::CalcitImport {
      ns: ns.clone(),
      def: def.clone(),
      info: Arc::new(crate::calcit::ImportInfo::NsAs {
        alias: ns.clone(),
        at_def: Arc::from("<typed-ir>"),
        at_ns: current_ns.clone(),
      }),
      def_id: *def_id,
    }),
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
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Import(crate::calcit::CalcitImport {
        ns: callee_ns.clone(),
        def: callee_def.clone(),
        info: Arc::new(crate::calcit::ImportInfo::NsAs {
          alias: callee_ns.clone(),
          at_def: Arc::from("<typed-ir>"),
          at_ns: current_ns.clone(),
        }),
        def_id: None,
      }));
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
        Calcit::Local(CalcitLocal {
          idx: binding.idx,
          sym: binding.sym.clone(),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: current_ns.clone(),
            at_def: Arc::from("<typed-ir>"),
          }),
          location: None,
          type_info: binding.ty.clone(),
        }),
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
      list.push(Calcit::Nil);
      for item in items {
        list.push(lower_typed_expr_to_calcit_fallback(item, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::Recur(args) => {
      let mut list = Vec::with_capacity(args.len() + 1);
      list.push(Calcit::Proc(crate::calcit::CalcitProc::Recur));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(crate::calcit::CalcitProc::List));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::StructFieldGet { target, field, .. } => Calcit::from(vec![
      Calcit::Method(Arc::from(field.ref_str()), crate::calcit::MethodKind::TagAccess),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
    ]),
    TypedExprKind::CallMethod { receiver, method, args } => {
      let mut list = Vec::with_capacity(args.len() + 2);
      list.push(Calcit::Method(
        method.clone(),
        crate::calcit::MethodKind::Invoke(receiver.ty.clone()),
      ));
      list.push(lower_typed_expr_to_calcit_fallback(receiver, current_ns));
      for a in args {
        list.push(lower_typed_expr_to_calcit_fallback(a, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TupleNth { tuple, index } => Calcit::from(vec![
      Calcit::Proc(crate::calcit::CalcitProc::NativeListNth),
      lower_typed_expr_to_calcit_fallback(tuple, current_ns),
      Calcit::Number(*index as f64),
    ]),
    TypedExprKind::MapLiteral { entries, .. } => {
      let mut list = Vec::with_capacity(entries.len() * 2 + 1);
      list.push(Calcit::Proc(crate::calcit::CalcitProc::NativeMap));
      for (k, v) in entries {
        list.push(lower_typed_expr_to_calcit_fallback(k, current_ns));
        list.push(lower_typed_expr_to_calcit_fallback(v, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::SetLiteral { elements, .. } => {
      let mut list = Vec::with_capacity(elements.len() + 1);
      list.push(Calcit::Proc(crate::calcit::CalcitProc::Set));
      for e in elements {
        list.push(lower_typed_expr_to_calcit_fallback(e, current_ns));
      }
      Calcit::from(list)
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => Calcit::StructDef(s.clone()),
      TypedTypeValue::EnumDef(e) => Calcit::EnumDef(e.clone()),
      TypedTypeValue::Trait(t) => Calcit::Trait(t.clone()),
      TypedTypeValue::Impl(i) => Calcit::Impl(i.clone()),
    },
    TypedExprKind::ResetRef { target, value } => Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Reset, current_ns.clone()),
      lower_typed_expr_to_calcit_fallback(target, current_ns),
      lower_typed_expr_to_calcit_fallback(value, current_ns),
    ]),
    TypedExprKind::Opaque(raw) => raw.clone(),
    other => Calcit::from(vec![
      Calcit::Proc(crate::calcit::CalcitProc::Raise),
      Calcit::Str(Arc::from(format!(
        "[{NATIVE_TYPED_IR_UNSUPPORTED_CODE}] escaping Typed Core IR callback form `{other:?}` cannot be executed via legacy runner fallback"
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
}
