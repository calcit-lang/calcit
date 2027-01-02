//! Conservative small pure helper inlining for [`TypedProgram`].
//!
//! Inlines small (`<= 16` AST nodes), non-recursive, zero-effect
//! (`TypedEffects::default()`), non-variadic, non-async, same-module
//! `CallDirect` helpers whose bodies contain no `Recur`, `Lambda`, `Opaque`,
//! `ResetRef`, or `JsHostBoundary`:
//!
//! - Only inlines when either all arguments are provably pure/total or every
//!   parameter is used at most once in the callee body.
//! - Preserves strict left-to-right argument evaluation order and zero
//!   duplicate evaluation: atomic arguments (`Literal` / `Local`) substitute
//!   directly, while any call with non-atomic arguments binds every argument
//!   in strict LTR order via fresh `Let` bindings before evaluating the
//!   alpha-renamed callee body.
//! - Never deletes or modifies exported or non-exported top-level definitions;
//!   inlining happens strictly at call sites.
//! - Alpha-renames all callee parameters and internal `Let`/`Match` bindings
//!   to fresh `TypedParam.idx` values above `max_local_idx_in_def` so CoreLint,
//!   JS, Native, and WASM invariants are preserved.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::CalcitTypeAnnotation;
use crate::typed_ir::{
  FreshLocalAlloc, TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral,
  TypedMatchPattern, TypedParam, TypedProgram,
};

use super::stream_fusion::{LocalKey, count_local_uses_in_exprs, stmts_to_expr};
use super::{OptPurityContext, TypedIrOptStats, build_opt_purity_context, is_propagatable_literal, is_pure_expr_with_impure_consts};

/// Default maximum AST node count for a helper body in conservative mode.
const MAX_INLINE_AST_NODES: usize = 16;

/// Default maximum number of call sites inlined into a single definition per pass
/// in conservative mode to prevent exponential AST growth on nested helper chains.
const MAX_INLINES_PER_DEF: usize = 32;

/// Configuration controlling helper function inlining in [`inline_helpers_with_config`].
#[derive(Clone, Copy, Debug)]
pub struct InlineConfig {
  /// Maximum AST node count for a callee body to be eligible for inlining.
  pub max_callee_nodes: usize,
  /// Optional maximum AST node count for a caller body after inlining.
  pub max_caller_nodes: Option<usize>,
  /// Optional cap on how many call sites are inlined into a single definition per pass.
  pub max_inlines_per_def: Option<usize>,
  /// Number of bottom-up inlining passes to run.
  pub max_passes: usize,
  /// Whether cross-module `CallDirect` calls may be inlined.
  pub allow_cross_module: bool,
  /// Whether callees must be provably pure/total (`TypedEffects::default()` + `pure_fns`).
  pub require_pure: bool,
  /// Whether `ResetRef` inside a callee body is allowed when inlining.
  pub allow_reset_ref: bool,
  /// Whether `defimpl` method targets and `:impl-` callables may be inlined.
  pub allow_impl_method_targets: bool,
  /// Whether single-use inline `Lambda` arguments may be substituted directly.
  pub allow_single_use_lambda_sub: bool,
  /// Whether callee return type must exactly equal the final body expression type.
  pub require_exact_body_return_ty: bool,
}

impl InlineConfig {
  /// Conservative default used by shared [`super::optimize_typed_program`]
  /// (protects Native `TypedIrEvaluator` from excessive AST growth).
  pub const fn conservative() -> Self {
    Self {
      max_callee_nodes: MAX_INLINE_AST_NODES,
      max_caller_nodes: None,
      max_inlines_per_def: Some(MAX_INLINES_PER_DEF),
      max_passes: 1,
      allow_cross_module: false,
      require_pure: true,
      allow_reset_ref: false,
      allow_impl_method_targets: false,
      allow_single_use_lambda_sub: false,
      require_exact_body_return_ty: true,
    }
  }

  /// Phase-2 WASM preset preserving `nbody`/`struct_update` SROA inlining.
  pub const fn wasm_phase2() -> Self {
    Self {
      max_callee_nodes: 96,
      max_caller_nodes: Some(512),
      max_inlines_per_def: None,
      max_passes: 2,
      allow_cross_module: true,
      require_pure: false,
      allow_reset_ref: true,
      allow_impl_method_targets: true,
      allow_single_use_lambda_sub: true,
      require_exact_body_return_ty: false,
    }
  }
}

pub type InlineDefBlockHook<'a> = &'a dyn Fn(&TypedDef, &TypedFn) -> bool;
pub type InlineTyBlockHook<'a> = &'a dyn Fn(&CalcitTypeAnnotation) -> bool;
pub type InlineBoundaryCompatHook<'a> = &'a dyn Fn(&CalcitTypeAnnotation, &CalcitTypeAnnotation) -> bool;
pub type InlineMergeTypeHook<'a> = &'a dyn Fn(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>;

/// Optional backend-specific predicates and type-merging hooks for [`inline_helpers_with_hooks`].
#[derive(Default)]
pub struct InlineHooks<'a> {
  /// Return `true` to exclude a candidate definition from inlining.
  pub extra_def_blocks_inline: Option<InlineDefBlockHook<'a>>,
  /// Return `true` to exclude a type annotation from inlining.
  pub extra_ty_blocks_inline: Option<InlineTyBlockHook<'a>>,
  /// Check whether a formal parameter/return type is compatible with an actual call-site type.
  /// Defaults to exact structural equality (`formal == actual`).
  pub boundary_types_compatible: Option<InlineBoundaryCompatHook<'a>>,
  /// Merge call-site and callee type evidence on substituted nodes and wrapped results.
  /// Defaults to keeping the first (call-site) type.
  pub merge_type_evidence: Option<InlineMergeTypeHook<'a>>,
}

type DefKey = (Arc<str>, Arc<str>);

struct InlineCandidate {
  params: Vec<TypedParam>,
  return_ty: Arc<CalcitTypeAnnotation>,
  body: Vec<TypedExpr>,
  node_count: usize,
  param_use_counts: Vec<usize>,
  internal_binding_count: usize,
}

enum InlineSubst {
  Local(TypedParam),
  Expr(TypedExpr),
}

/// Inline eligible helpers across `program` using `config` and default hooks.
pub fn inline_helpers_with_config(program: &mut TypedProgram, config: &InlineConfig) -> TypedIrOptStats {
  inline_helpers_with_hooks(program, config, &InlineHooks::default())
}

/// Inline eligible helpers across `program` using `config` and optional backend `hooks`.
pub fn inline_helpers_with_hooks(program: &mut TypedProgram, config: &InlineConfig, hooks: &InlineHooks<'_>) -> TypedIrOptStats {
  let ctx = if config.require_pure {
    Some(build_opt_purity_context(program))
  } else {
    None
  };
  let mut stats = TypedIrOptStats::default();
  inline_helpers_in_program(program, ctx.as_ref(), config, hooks, &mut stats);
  stats
}

/// Inline eligible small pure same-module `CallDirect` helpers across `program`.
pub(super) fn inline_small_pure_helpers(program: &mut TypedProgram, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  inline_helpers_in_program(program, Some(ctx), &InlineConfig::conservative(), &InlineHooks::default(), stats);
}

fn inline_helpers_in_program(
  program: &mut TypedProgram,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
  stats: &mut TypedIrOptStats,
) {
  let passes = config.max_passes.max(1);
  for _pass in 0..passes {
    let candidates = collect_inline_candidates(program, ctx, config, hooks);
    if candidates.is_empty() {
      break;
    }

    let inlined_before = stats.inlined_calls;
    for (ns, module) in &mut program.modules {
      for (def_name, def) in &mut module.defs {
        let mut alloc = FreshLocalAlloc::for_def(def);
        let mut remaining_budget = config.max_inlines_per_def.unwrap_or(usize::MAX);
        inline_in_def(
          ns,
          def_name,
          def,
          &candidates,
          ctx,
          config,
          hooks,
          &mut alloc,
          &mut remaining_budget,
          stats,
        );
      }
    }
    if stats.inlined_calls == inlined_before {
      break;
    }
  }
}

fn collect_inline_candidates(
  program: &TypedProgram,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
) -> HashMap<DefKey, InlineCandidate> {
  // Collect top-level functions directly bound as `defimpl` method targets so
  // devirtualized trait/method calls keep their expected direct target call.
  let mut impl_method_targets: HashSet<DefKey> = HashSet::new();
  if !config.allow_impl_method_targets {
    for module in program.modules.values() {
      for def in module.defs.values() {
        if let TypedDefKind::ImplDef(impl_def) = &def.kind {
          for (_, method_expr) in &impl_def.methods {
            if let TypedExprKind::GlobalRef { ns, def, .. } = &method_expr.kind {
              impl_method_targets.insert((ns.clone(), def.clone()));
            }
          }
        }
      }
    }
  }

  let mut call_graph: HashMap<DefKey, HashSet<DefKey>> = HashMap::new();
  if config.allow_cross_module {
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let mut callees = HashSet::new();
        collect_direct_calls_in_def(def, &mut callees);
        call_graph.insert((ns.clone(), def_name.clone()), callees);
      }
    }
  }

  let mut candidates = HashMap::new();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if !config.allow_impl_method_targets && impl_method_targets.contains(&(ns.clone(), def_name.clone())) {
        continue;
      }
      let Some(node_count) = eligible_inline_def_nodes(ns, def_name, def, program, &call_graph, ctx, config, hooks) else {
        continue;
      };
      let TypedDefKind::Function(func) = &def.kind else {
        continue;
      };
      let param_use_counts = func
        .params
        .iter()
        .map(|p| count_local_uses_in_exprs(&func.body, &(p.idx, p.sym.clone())))
        .collect();
      let internal_binding_count = count_internal_bindings_in_exprs(&func.body);

      candidates.insert(
        (ns.clone(), def_name.clone()),
        InlineCandidate {
          params: func.params.clone(),
          return_ty: func.return_ty.clone(),
          body: func.body.clone(),
          node_count,
          param_use_counts,
          internal_binding_count,
        },
      );
    }
  }

  candidates
}

#[allow(clippy::too_many_arguments)]
fn eligible_inline_def_nodes(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  def: &TypedDef,
  program: &TypedProgram,
  call_graph: &HashMap<DefKey, HashSet<DefKey>>,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
) -> Option<usize> {
  if config.require_pure && def.effects != TypedEffects::default() {
    return None;
  }
  // Preserve synthetic `:impl-` callables synthesized by trait/method devirtualization.
  if !config.allow_impl_method_targets && def_name.contains(":impl-") {
    return None;
  }
  // Require transitive purity/totality when `require_pure` is enabled.
  if config.require_pure && ctx.is_some_and(|c| !c.pure_fns.contains(&(ns.clone(), def_name.clone()))) {
    return None;
  }
  let TypedDefKind::Function(func) = &def.kind else {
    return None;
  };
  if func.is_async || func.rest_param.is_some() || func.body.is_empty() {
    return None;
  }
  if config.require_pure {
    if func.export_kind != TypedExportKind::Normal {
      return None;
    }
    if let CalcitTypeAnnotation::Fn(sig) = def.schema.as_ref()
      && (!sig.generics.is_empty() || !sig.cases.is_empty() || !sig.features.is_empty())
    {
      return None;
    }
  } else if matches!(func.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
    return None;
  }
  if let Some(extra_def) = hooks.extra_def_blocks_inline
    && extra_def(def, func)
  {
    return None;
  }
  if ty_blocks_inline(func.return_ty.as_ref(), hooks) || func.params.iter().any(|p| ty_blocks_inline(p.ty.as_ref(), hooks)) {
    return None;
  }
  if config.require_exact_body_return_ty && func.body.last().is_none_or(|last| last.ty != func.return_ty) {
    return None;
  }
  let node_count = count_ast_nodes_in_exprs(&func.body);
  if node_count > config.max_callee_nodes {
    return None;
  }
  if exprs_contain_inline_blocker(&func.body, config, hooks) {
    return None;
  }
  if config.allow_cross_module {
    let key = (ns.clone(), def_name.clone());
    let mut visited = HashSet::new();
    if can_reach_in_call_graph(&key, &key, call_graph, &mut visited) {
      return None;
    }
  } else if is_def_recursive_in_module(ns, def_name, program) {
    return None;
  }
  Some(node_count)
}

fn ty_blocks_inline(ty: &CalcitTypeAnnotation, hooks: &InlineHooks<'_>) -> bool {
  if let Some(extra_ty) = hooks.extra_ty_blocks_inline
    && extra_ty(ty)
  {
    return true;
  }
  if ty.contains_type_var() || ty.contains_dynamic() {
    return true;
  }
  let mut has_slot = false;
  ty.walk_components(&mut |node| {
    if matches!(node, CalcitTypeAnnotation::TypeSlot(_)) {
      has_slot = true;
      return false;
    }
    true
  });
  has_slot
}

fn can_reach_in_call_graph(
  start: &DefKey,
  target: &DefKey,
  edges: &HashMap<DefKey, HashSet<DefKey>>,
  visited: &mut HashSet<DefKey>,
) -> bool {
  let Some(callees) = edges.get(start) else {
    return false;
  };
  for next in callees {
    if next == target {
      return true;
    }
    if visited.insert(next.clone()) && can_reach_in_call_graph(next, target, edges, visited) {
      return true;
    }
  }
  false
}

fn collect_direct_calls_in_def(def: &TypedDef, out: &mut HashSet<DefKey>) {
  match &def.kind {
    TypedDefKind::Function(func) => {
      for e in &func.body {
        collect_direct_calls_in_expr(e, out);
      }
    }
    TypedDefKind::GlobalRef { init, .. } => collect_direct_calls_in_expr(init, out),
    TypedDefKind::Const(init) => collect_direct_calls_in_expr(init, out),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m) in &impl_def.methods {
        collect_direct_calls_in_expr(m, out);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

fn collect_direct_calls_in_expr(expr: &TypedExpr, out: &mut HashSet<DefKey>) {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
      for a in args {
        collect_direct_calls_in_expr(a, out);
      }
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.clone(), def.clone()));
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_calls_in_expr(init, out);
      for e in body {
        collect_direct_calls_in_expr(e, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_calls_in_expr(cond, out);
      collect_direct_calls_in_expr(then_branch, out);
      collect_direct_calls_in_expr(else_branch, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        collect_direct_calls_in_expr(x, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_direct_calls_in_expr(callee, out);
      for a in args {
        collect_direct_calls_in_expr(a, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_direct_calls_in_expr(receiver, out);
      for a in args {
        collect_direct_calls_in_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_calls_in_expr(trait_ref, out);
      collect_direct_calls_in_expr(receiver, out);
      for a in args {
        collect_direct_calls_in_expr(a, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_direct_calls_in_expr(v, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_direct_calls_in_expr(target, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_calls_in_expr(target, out);
      for u in updates {
        collect_direct_calls_in_expr(&u.value, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_calls_in_expr(k, out);
        collect_direct_calls_in_expr(v, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_calls_in_expr(scrutinee, out);
      for arm in arms {
        collect_direct_calls_in_expr(&arm.body, out);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &func.body {
        collect_direct_calls_in_expr(e, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_calls_in_expr(target, out);
      collect_direct_calls_in_expr(value, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_direct_calls_in_expr(c, out));
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

fn is_def_recursive_in_module(ns: &Arc<str>, target_def: &Arc<str>, program: &TypedProgram) -> bool {
  let Some(module) = program.modules.get(ns) else {
    return false;
  };
  let mut visited: HashSet<Arc<str>> = HashSet::new();
  let mut stack: Vec<Arc<str>> = vec![target_def.clone()];

  while let Some(current) = stack.pop() {
    let Some(def) = module.defs.get(&current) else {
      continue;
    };
    let mut direct_callees: Vec<Arc<str>> = Vec::new();
    match &def.kind {
      TypedDefKind::Function(func) => {
        for e in &func.body {
          collect_same_module_direct_calls(e, ns, &mut direct_callees);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => {
        collect_same_module_direct_calls(init, ns, &mut direct_callees);
      }
      TypedDefKind::Const(init) => {
        collect_same_module_direct_calls(init, ns, &mut direct_callees);
      }
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m) in &impl_def.methods {
          collect_same_module_direct_calls(m, ns, &mut direct_callees);
        }
      }
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }

    for callee in direct_callees {
      if callee == *target_def {
        return true;
      }
      if visited.insert(callee.clone()) {
        stack.push(callee);
      }
    }
  }

  false
}

fn collect_same_module_direct_calls(expr: &TypedExpr, module_ns: &Arc<str>, out: &mut Vec<Arc<str>>) {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns == module_ns {
        out.push(callee_def.clone());
      }
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_same_module_direct_calls(init, module_ns, out);
      for e in body {
        collect_same_module_direct_calls(e, module_ns, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_same_module_direct_calls(cond, module_ns, out);
      collect_same_module_direct_calls(then_branch, module_ns, out);
      collect_same_module_direct_calls(else_branch, module_ns, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        collect_same_module_direct_calls(x, module_ns, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_same_module_direct_calls(callee, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_same_module_direct_calls(receiver, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_same_module_direct_calls(trait_ref, module_ns, out);
      collect_same_module_direct_calls(receiver, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_same_module_direct_calls(v, module_ns, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_same_module_direct_calls(target, module_ns, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_same_module_direct_calls(target, module_ns, out);
      for u in updates {
        collect_same_module_direct_calls(&u.value, module_ns, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_same_module_direct_calls(k, module_ns, out);
        collect_same_module_direct_calls(v, module_ns, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_same_module_direct_calls(scrutinee, module_ns, out);
      for arm in arms {
        collect_same_module_direct_calls(&arm.body, module_ns, out);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &func.body {
        collect_same_module_direct_calls(e, module_ns, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_same_module_direct_calls(target, module_ns, out);
      collect_same_module_direct_calls(value, module_ns, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_same_module_direct_calls(c, module_ns, out));
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

fn count_ast_nodes_in_exprs(exprs: &[TypedExpr]) -> usize {
  exprs.iter().map(count_ast_nodes).sum()
}

fn count_ast_nodes(expr: &TypedExpr) -> usize {
  let children: usize = match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { init, body, .. } => count_ast_nodes(init) + count_ast_nodes_in_exprs(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_ast_nodes(cond) + count_ast_nodes(then_branch) + count_ast_nodes(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => count_ast_nodes_in_exprs(xs),
    TypedExprKind::CallDynamic { callee, args } => count_ast_nodes(callee) + count_ast_nodes_in_exprs(args),
    TypedExprKind::CallMethod { receiver, args, .. } => count_ast_nodes(receiver) + count_ast_nodes_in_exprs(args),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => count_ast_nodes(trait_ref) + count_ast_nodes(receiver) + count_ast_nodes_in_exprs(args),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_ast_nodes(v)).sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_ast_nodes(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      count_ast_nodes(target) + updates.iter().map(|u| count_ast_nodes(&u.value)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().map(|(k, v)| count_ast_nodes(k) + count_ast_nodes(v)).sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_ast_nodes(scrutinee) + arms.iter().map(|a| count_ast_nodes(&a.body)).sum::<usize>()
    }
    TypedExprKind::Lambda(func) => count_ast_nodes_in_exprs(&func.body),
    TypedExprKind::ResetRef { target, value } => count_ast_nodes(target) + count_ast_nodes(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut total = 0;
      op.for_each_child(|c| total += count_ast_nodes(c));
      total
    }
  };
  1 + children
}

fn exprs_contain_inline_blocker(exprs: &[TypedExpr], config: &InlineConfig, hooks: &InlineHooks<'_>) -> bool {
  exprs.iter().any(|e| expr_contains_inline_blocker(e, config, hooks))
}

fn expr_contains_inline_blocker(expr: &TypedExpr, config: &InlineConfig, hooks: &InlineHooks<'_>) -> bool {
  if ty_blocks_inline(expr.ty.as_ref(), hooks) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Recur(_) | TypedExprKind::Lambda(_) | TypedExprKind::Opaque(_) | TypedExprKind::JsHostBoundary(_) => true,
    TypedExprKind::ResetRef { target, value } => {
      !config.allow_reset_ref
        || expr_contains_inline_blocker(target, config, hooks)
        || expr_contains_inline_blocker(value, config, hooks)
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      ty_blocks_inline(binding.ty.as_ref(), hooks)
        || expr_contains_inline_blocker(init, config, hooks)
        || exprs_contain_inline_blocker(body, config, hooks)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_contains_inline_blocker(cond, config, hooks)
        || expr_contains_inline_blocker(then_branch, config, hooks)
        || expr_contains_inline_blocker(else_branch, config, hooks)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => exprs_contain_inline_blocker(xs, config, hooks),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_contains_inline_blocker(callee, config, hooks) || exprs_contain_inline_blocker(args, config, hooks)
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_contains_inline_blocker(receiver, config, hooks) || exprs_contain_inline_blocker(args, config, hooks)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_contains_inline_blocker(trait_ref, config, hooks)
        || expr_contains_inline_blocker(receiver, config, hooks)
        || exprs_contain_inline_blocker(args, config, hooks)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_inline_blocker(v, config, hooks)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_contains_inline_blocker(target, config, hooks),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_inline_blocker(target, config, hooks)
        || updates.iter().any(|u| expr_contains_inline_blocker(&u.value, config, hooks))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_contains_inline_blocker(k, config, hooks) || expr_contains_inline_blocker(v, config, hooks)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_inline_blocker(scrutinee, config, hooks)
        || arms.iter().any(|arm| {
          let bad_binding = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| ty_blocks_inline(b.ty.as_ref(), hooks)),
            TypedMatchPattern::Wildcard => false,
          };
          bad_binding || expr_contains_inline_blocker(&arm.body, config, hooks)
        })
    }
  }
}

fn count_internal_bindings_in_exprs(exprs: &[TypedExpr]) -> usize {
  exprs.iter().map(count_internal_bindings).sum()
}

fn count_internal_bindings(expr: &TypedExpr) -> usize {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { init, body, .. } => 1 + count_internal_bindings(init) + count_internal_bindings_in_exprs(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_internal_bindings(cond) + count_internal_bindings(then_branch) + count_internal_bindings(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => count_internal_bindings_in_exprs(xs),
    TypedExprKind::CallDynamic { callee, args } => count_internal_bindings(callee) + count_internal_bindings_in_exprs(args),
    TypedExprKind::CallMethod { receiver, args, .. } => count_internal_bindings(receiver) + count_internal_bindings_in_exprs(args),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => count_internal_bindings(trait_ref) + count_internal_bindings(receiver) + count_internal_bindings_in_exprs(args),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_internal_bindings(v)).sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_internal_bindings(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      count_internal_bindings(target) + updates.iter().map(|u| count_internal_bindings(&u.value)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_internal_bindings(k) + count_internal_bindings(v))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_internal_bindings(scrutinee)
        + arms
          .iter()
          .map(|arm| {
            let pat_count = match &arm.pattern {
              TypedMatchPattern::Variant { bindings, .. } => bindings.len(),
              TypedMatchPattern::Wildcard => 0,
            };
            pat_count + count_internal_bindings(&arm.body)
          })
          .sum::<usize>()
    }
    TypedExprKind::Lambda(func) => {
      func.params.len() + usize::from(func.rest_param.is_some()) + count_internal_bindings_in_exprs(&func.body)
    }
    TypedExprKind::ResetRef { target, value } => count_internal_bindings(target) + count_internal_bindings(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut total = 0;
      op.for_each_child(|c| total += count_internal_bindings(c));
      total
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_def(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  def: &mut TypedDef,
  candidates: &HashMap<DefKey, InlineCandidate>,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
  alloc: &mut FreshLocalAlloc,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  match &mut def.kind {
    TypedDefKind::Function(func) => {
      let mut cur_nodes = count_ast_nodes_in_exprs(&func.body);
      inline_in_fn(
        ns,
        def_name,
        func,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        &mut cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedDefKind::GlobalRef { init, .. } => {
      let mut cur_nodes = count_ast_nodes(init);
      inline_in_expr(
        ns,
        def_name,
        init,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        &mut cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedDefKind::Const(init) => {
      let mut cur_nodes = count_ast_nodes(init);
      inline_in_expr(
        ns,
        def_name,
        init,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        &mut cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m) in &mut impl_def.methods {
        let mut cur_nodes = count_ast_nodes(m);
        inline_in_expr(
          ns,
          def_name,
          m,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          &mut cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_fn(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  func: &mut TypedFn,
  candidates: &HashMap<DefKey, InlineCandidate>,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
  alloc: &mut FreshLocalAlloc,
  cur_nodes: &mut usize,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  for e in &mut func.body {
    inline_in_expr(
      ns,
      def_name,
      e,
      candidates,
      ctx,
      config,
      hooks,
      alloc,
      cur_nodes,
      remaining_budget,
      stats,
    );
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_expr(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  expr: &mut TypedExpr,
  candidates: &HashMap<DefKey, InlineCandidate>,
  ctx: Option<&OptPurityContext>,
  config: &InlineConfig,
  hooks: &InlineHooks<'_>,
  alloc: &mut FreshLocalAlloc,
  cur_nodes: &mut usize,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  // Bottom-up: inline inside child expressions first.
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => return,
    TypedExprKind::Let { init, body, .. } => {
      inline_in_expr(
        ns,
        def_name,
        init,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for e in body {
        inline_in_expr(
          ns,
          def_name,
          e,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      inline_in_expr(
        ns,
        def_name,
        cond,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      inline_in_expr(
        ns,
        def_name,
        then_branch,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      inline_in_expr(
        ns,
        def_name,
        else_branch,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        inline_in_expr(
          ns,
          def_name,
          x,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      inline_in_expr(
        ns,
        def_name,
        callee,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for a in args {
        inline_in_expr(
          ns,
          def_name,
          a,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      inline_in_expr(
        ns,
        def_name,
        receiver,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for a in args {
        inline_in_expr(
          ns,
          def_name,
          a,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      inline_in_expr(
        ns,
        def_name,
        trait_ref,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      inline_in_expr(
        ns,
        def_name,
        receiver,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for a in args {
        inline_in_expr(
          ns,
          def_name,
          a,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        inline_in_expr(
          ns,
          def_name,
          v,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      inline_in_expr(
        ns,
        def_name,
        target,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      inline_in_expr(
        ns,
        def_name,
        target,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for u in updates {
        inline_in_expr(
          ns,
          def_name,
          &mut u.value,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        inline_in_expr(
          ns,
          def_name,
          k,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
        inline_in_expr(
          ns,
          def_name,
          v,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      inline_in_expr(
        ns,
        def_name,
        scrutinee,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      for arm in arms {
        inline_in_expr(
          ns,
          def_name,
          &mut arm.body,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      }
    }
    TypedExprKind::Lambda(func) => {
      inline_in_fn(
        ns,
        def_name,
        func,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedExprKind::ResetRef { target, value } => {
      inline_in_expr(
        ns,
        def_name,
        target,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
      inline_in_expr(
        ns,
        def_name,
        value,
        candidates,
        ctx,
        config,
        hooks,
        alloc,
        cur_nodes,
        remaining_budget,
        stats,
      );
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        inline_in_expr(
          ns,
          def_name,
          c,
          candidates,
          ctx,
          config,
          hooks,
          alloc,
          cur_nodes,
          remaining_budget,
          stats,
        );
      });
    }
  }

  if *remaining_budget == 0 {
    return;
  }

  let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &expr.kind
  else {
    return;
  };

  if !config.allow_cross_module && callee_ns != ns {
    return;
  }
  if callee_ns == ns && callee_def == def_name {
    return;
  }
  let Some(cand) = candidates.get(&(callee_ns.clone(), callee_def.clone())) else {
    return;
  };
  if args.len() != cand.params.len() {
    return;
  }
  if let Some(max_caller) = config.max_caller_nodes
    && *cur_nodes + cand.node_count > max_caller
  {
    return;
  }
  let boundary_ok = |formal: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation| -> bool {
    if let Some(f) = hooks.boundary_types_compatible {
      f(formal, actual)
    } else {
      formal == actual
    }
  };
  if !boundary_ok(cand.return_ty.as_ref(), expr.ty.as_ref()) {
    return;
  }
  if !cand
    .params
    .iter()
    .zip(args.iter())
    .all(|(param, arg)| boundary_ok(param.ty.as_ref(), arg.ty.as_ref()))
  {
    return;
  }

  // Gate in pure mode: all arguments are provably pure/total OR every parameter is used <= 1 time.
  if config.require_pure {
    let all_args_pure = ctx.is_some_and(|c| {
      args
        .iter()
        .all(|a| is_pure_expr_with_impure_consts(a, &c.pure_fns, &c.impure_consts))
    });
    let all_params_single_use = cand.param_use_counts.iter().all(|&c| c <= 1);
    if !all_args_pure && !all_params_single_use {
      return;
    }
  }

  let all_args_atomic = !config.allow_single_use_lambda_sub && args.iter().all(is_atomic_inline_arg);
  let needed_param_bindings = if all_args_atomic { 0 } else { cand.params.len() };
  let Some(total_needed) = needed_param_bindings.checked_add(cand.internal_binding_count) else {
    return;
  };
  if !alloc.has_capacity(total_needed) {
    return;
  }

  let merge_ty = |a: &Arc<CalcitTypeAnnotation>, b: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    if let Some(f) = hooks.merge_type_evidence {
      f(a, b)
    } else {
      a.clone()
    }
  };
  let call_ty = merge_ty(&expr.ty, &cand.return_ty);
  let call_loc = expr.location.clone();
  let TypedExprKind::CallDirect { args: owned_args, .. } =
    std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
  else {
    unreachable!();
  };

  let mut body = cand.body.clone();
  let mut subs: HashMap<LocalKey, InlineSubst> = HashMap::new();

  if all_args_atomic {
    for (param, arg) in cand.params.iter().zip(owned_args) {
      subs.insert((param.idx, param.sym.clone()), InlineSubst::Expr(arg));
    }
    for e in &mut body {
      alpha_rename_and_substitute(e, &mut subs, alloc, hooks);
    }
    *expr = stmts_to_expr(body, call_ty, call_loc);
  } else if config.allow_single_use_lambda_sub {
    let mut fresh_params: Vec<(TypedParam, TypedExpr)> = Vec::new();
    for ((param, arg), &use_count) in cand.params.iter().zip(owned_args).zip(cand.param_use_counts.iter()) {
      let can_direct_sub = (use_count >= 1 && (matches!(arg.kind, TypedExprKind::Local { .. }) || is_scalar_inline_literal(&arg)))
        || (use_count == 1 && matches!(arg.kind, TypedExprKind::Lambda(_)));
      if can_direct_sub {
        subs.insert((param.idx, param.sym.clone()), InlineSubst::Expr(arg));
      } else {
        let mut fresh = alloc_inline_param(param, alloc);
        fresh.ty = merge_ty(&fresh.ty, &arg.ty);
        subs.insert((param.idx, param.sym.clone()), InlineSubst::Local(fresh.clone()));
        fresh_params.push((fresh, arg));
      }
    }
    for e in &mut body {
      alpha_rename_and_substitute(e, &mut subs, alloc, hooks);
    }
    let mut inlined = if body.len() == 1 {
      let mut single = body.into_iter().next().expect("single callee expr");
      single.ty = merge_ty(&call_ty, &single.ty);
      single
    } else {
      TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Do(body),
        location: call_loc.clone(),
      }
    };
    for (binding, init) in fresh_params.into_iter().rev() {
      inlined = TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body: vec![inlined],
        },
        location: call_loc.clone(),
      };
    }
    *expr = inlined;
  } else {
    let mut fresh_params: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(cand.params.len());
    for (param, arg) in cand.params.iter().zip(owned_args) {
      let fresh = alloc_inline_param(param, alloc);
      subs.insert((param.idx, param.sym.clone()), InlineSubst::Local(fresh.clone()));
      fresh_params.push((fresh, arg));
    }
    for e in &mut body {
      alpha_rename_and_substitute(e, &mut subs, alloc, hooks);
    }
    // Wrap in nested `Let` bindings in strict left-to-right evaluation order.
    let mut wrapped = body;
    for (binding, init) in fresh_params.into_iter().rev() {
      let let_expr = TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body: wrapped,
        },
        location: call_loc.clone(),
      };
      wrapped = vec![let_expr];
    }
    *expr = wrapped.into_iter().next().expect("non-empty wrapped let");
  }

  *cur_nodes += cand.node_count;
  *remaining_budget -= 1;
  stats.inlined_calls += 1;
}

fn is_atomic_inline_arg(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Local { .. } => true,
    TypedExprKind::Literal(lit) => is_propagatable_literal(lit, true),
    _ => false,
  }
}

fn is_scalar_inline_literal(expr: &TypedExpr) -> bool {
  matches!(
    &expr.kind,
    TypedExprKind::Literal(
      TypedLiteral::Number(_) | TypedLiteral::Bool(_) | TypedLiteral::Tag(_) | TypedLiteral::Unit | TypedLiteral::Nil
    )
  )
}

fn alloc_inline_param(orig: &TypedParam, alloc: &mut FreshLocalAlloc) -> TypedParam {
  let idx = alloc.alloc().expect("pre-checked fresh local index availability");
  TypedParam {
    sym: Arc::from(format!("{}__in_{idx}", orig.sym)),
    idx,
    ty: orig.ty.clone(),
  }
}

fn alpha_rename_and_substitute(
  expr: &mut TypedExpr,
  subs: &mut HashMap<LocalKey, InlineSubst>,
  alloc: &mut FreshLocalAlloc,
  hooks: &InlineHooks<'_>,
) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(replacement) = subs.get(&(*idx, sym.clone())) {
        match replacement {
          InlineSubst::Local(target) => {
            *sym = target.sym.clone();
            *idx = target.idx;
          }
          InlineSubst::Expr(arg_expr) => {
            let loc = expr.location.clone();
            let orig_ty = expr.ty.clone();
            *expr = arg_expr.clone();
            if let Some(merge) = hooks.merge_type_evidence {
              expr.ty = merge(&orig_ty, &expr.ty);
            }
            if expr.location.is_none() {
              expr.location = loc;
            }
          }
        }
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      alpha_rename_and_substitute(init, subs, alloc, hooks);
      let old_key = (binding.idx, binding.sym.clone());
      let fresh = alloc_inline_param(binding, alloc);
      *binding = fresh.clone();
      let prev = subs.insert(old_key.clone(), InlineSubst::Local(fresh));
      for e in body {
        alpha_rename_and_substitute(e, subs, alloc, hooks);
      }
      if let Some(prev_val) = prev {
        subs.insert(old_key, prev_val);
      } else {
        subs.remove(&old_key);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      alpha_rename_and_substitute(scrutinee, subs, alloc, hooks);
      for arm in arms {
        let mut saved: Vec<(LocalKey, Option<InlineSubst>)> = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings.iter_mut() {
            let old_key = (b.idx, b.sym.clone());
            let fresh = alloc_inline_param(b, alloc);
            *b = fresh.clone();
            let prev = subs.insert(old_key.clone(), InlineSubst::Local(fresh));
            saved.push((old_key, prev));
          }
        }
        alpha_rename_and_substitute(&mut arm.body, subs, alloc, hooks);
        for (old_key, prev) in saved.into_iter().rev() {
          if let Some(prev_val) = prev {
            subs.insert(old_key, prev_val);
          } else {
            subs.remove(&old_key);
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      alpha_rename_and_substitute(cond, subs, alloc, hooks);
      alpha_rename_and_substitute(then_branch, subs, alloc, hooks);
      alpha_rename_and_substitute(else_branch, subs, alloc, hooks);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        alpha_rename_and_substitute(x, subs, alloc, hooks);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      alpha_rename_and_substitute(callee, subs, alloc, hooks);
      for a in args {
        alpha_rename_and_substitute(a, subs, alloc, hooks);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      alpha_rename_and_substitute(receiver, subs, alloc, hooks);
      for a in args {
        alpha_rename_and_substitute(a, subs, alloc, hooks);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      alpha_rename_and_substitute(trait_ref, subs, alloc, hooks);
      alpha_rename_and_substitute(receiver, subs, alloc, hooks);
      for a in args {
        alpha_rename_and_substitute(a, subs, alloc, hooks);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        alpha_rename_and_substitute(v, subs, alloc, hooks);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      alpha_rename_and_substitute(target, subs, alloc, hooks);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      alpha_rename_and_substitute(target, subs, alloc, hooks);
      for u in updates {
        alpha_rename_and_substitute(&mut u.value, subs, alloc, hooks);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        alpha_rename_and_substitute(k, subs, alloc, hooks);
        alpha_rename_and_substitute(v, subs, alloc, hooks);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      alpha_rename_and_substitute(target, subs, alloc, hooks);
      alpha_rename_and_substitute(value, subs, alloc, hooks);
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}
