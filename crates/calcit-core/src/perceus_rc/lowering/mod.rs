//! Lowering pass: `TypedProgram` -> `PerceusProgram`.

mod expr;
mod nominal;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{Calcit, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedModule, TypedProgram};

use super::borrow_inference::{BorrowSigMap, infer_borrowed_params};
use super::ir::{
  ParamOwnership, PerceusDef, PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusImplDef, PerceusLocal, PerceusModule,
  PerceusParam, PerceusProgram, PerceusStats, ReuseToken,
};
use super::ownership::{RcOwnershipClass, classify_ownership};
use super::reuse::ReuseCandidate;

/// Deterministic set of live locals (both scalar and heap-managed, so scalar
/// elision statistics can be tracked accurately alongside heap ownership).
pub(super) type LiveSet = BTreeSet<PerceusLocal>;

/// Lower an entire [`TypedProgram`] into a [`PerceusProgram`] with exact
/// `Dup`/`Drop` insertion, `@borrow` parameter inference, and in-place reuse tokens.
pub fn lower_perceus_program(program: &TypedProgram) -> PerceusProgram {
  let mut static_type_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if matches!(
        def.kind,
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_)
      ) {
        static_type_defs.insert((ns.clone(), name.clone()));
      }
    }
  }

  let fn_borrow_sigs = infer_borrowed_params(program);

  let mut modules = BTreeMap::new();
  let mut total_stats = PerceusStats::default();

  for (ns, module) in &program.modules {
    let lowered_module = lower_perceus_module(module, &static_type_defs, &fn_borrow_sigs, &mut total_stats);
    modules.insert(ns.clone(), lowered_module);
  }

  PerceusProgram {
    modules,
    stats: total_stats,
  }
}

fn lower_perceus_module(
  module: &TypedModule,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusModule {
  let mut defs = BTreeMap::new();
  for (name, def) in &module.defs {
    let lowered = lower_perceus_def(def, static_type_defs, fn_borrow_sigs, total_stats);
    defs.insert(name.clone(), lowered);
  }
  PerceusModule {
    namespace: module.namespace.clone(),
    defs,
  }
}

fn is_compile_time_macro_def(def: &TypedDef, expr: &TypedExpr) -> bool {
  if matches!(def.schema.as_ref(), CalcitTypeAnnotation::Macro(_)) {
    return true;
  }
  matches!(
    &expr.kind,
    TypedExprKind::CallDynamic { callee, .. }
      if matches!(&callee.kind, TypedExprKind::Opaque(Calcit::Syntax(crate::calcit::CalcitSyntax::Defmacro, _)))
  )
}

fn lower_perceus_def(
  def: &TypedDef,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusDef {
  let kind = match &def.kind {
    TypedDefKind::Function(typed_fn) => {
      let param_ownerships = fn_borrow_sigs
        .get(&(def.ns.clone(), def.name.clone()))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
      let perceus_fn = lower_perceus_fn_with_defs(typed_fn, &[], static_type_defs, fn_borrow_sigs, param_ownerships);
      merge_stats(total_stats, &perceus_fn.stats);
      PerceusDefKind::Function(perceus_fn)
    }
    TypedDefKind::GlobalRef { init, value_ty } => {
      let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
      let live_out = LiveSet::new();
      let (lowered_init, _) = ctx.lower_expr(init, &live_out, None);
      merge_stats(total_stats, &ctx.stats);
      PerceusDefKind::GlobalRef {
        init: Box::new(lowered_init),
        value_ty: value_ty.clone(),
      }
    }
    TypedDefKind::StructDef(s) => PerceusDefKind::StructDef(s.clone()),
    TypedDefKind::EnumDef(e) => PerceusDefKind::EnumDef(e.clone()),
    TypedDefKind::TraitDef(t) => PerceusDefKind::TraitDef(t.clone()),
    TypedDefKind::ImplDef(impl_def) => {
      let lowered_impl = lower_perceus_impl(impl_def, static_type_defs, fn_borrow_sigs, total_stats);
      PerceusDefKind::ImplDef(lowered_impl)
    }
    TypedDefKind::Const(expr) => {
      if is_compile_time_macro_def(def, expr) {
        PerceusDefKind::Const(PerceusExpr::with_ownership(
          def.schema.clone(),
          RcOwnershipClass::UnboxedScalar,
          PerceusExprKind::Opaque(Calcit::Nil),
        ))
      } else {
        let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
        let live_out = LiveSet::new();
        let (lowered_expr, _) = ctx.lower_expr(expr, &live_out, None);
        merge_stats(total_stats, &ctx.stats);
        PerceusDefKind::Const(lowered_expr)
      }
    }
  };

  PerceusDef {
    ns: def.ns.clone(),
    name: def.name.clone(),
    schema: def.schema.clone(),
    effects: def.effects,
    kind,
  }
}

fn lower_perceus_impl(
  impl_def: &TypedImplDef,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusImplDef {
  let mut methods = Vec::with_capacity(impl_def.methods.len());
  for (tag, expr) in &impl_def.methods {
    let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
    let live_out = LiveSet::new();
    let (lowered, _) = ctx.lower_expr(expr, &live_out, None);
    merge_stats(total_stats, &ctx.stats);
    methods.push((tag.clone(), lowered));
  }
  PerceusImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

/// Lower a single [`TypedFn`] (with optional captured outer locals) into [`PerceusFn`].
pub fn lower_perceus_fn(typed_fn: &TypedFn, captures: &[PerceusParam]) -> PerceusFn {
  let empty_defs = HashSet::new();
  let empty_sigs = BorrowSigMap::new();
  lower_perceus_fn_with_defs(typed_fn, captures, &empty_defs, &empty_sigs, &[])
}

pub(super) fn lower_perceus_fn_with_defs(
  typed_fn: &TypedFn,
  captures: &[PerceusParam],
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  param_ownerships: &[ParamOwnership],
) -> PerceusFn {
  let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, param_ownerships);
  ctx.stats.functions_analyzed = 1;

  let mut params: Vec<PerceusParam> = typed_fn.params.iter().map(PerceusParam::from_typed).collect();
  for (i, param) in params.iter_mut().enumerate() {
    if param_ownerships.get(i).is_some_and(|o| o.is_borrowed()) && param.ownership.is_heap_managed() {
      param.param_ownership = ParamOwnership::Borrowed;
      ctx.borrowed_params.insert(param.local());
      ctx.stats.borrowed_params += 1;
    }
  }
  let rest_param = typed_fn.rest_param.as_ref().map(PerceusParam::from_typed);

  for param in params.iter().chain(rest_param.iter()).chain(captures.iter()) {
    ctx.record_local_type(&param.local(), &param.ty);
  }

  let live_out = LiveSet::new();
  let (mut body, live_body) = ctx.lower_sequence(&typed_fn.body, &live_out, None);

  // Drop any unused owned heap-managed parameters (or captures) at function entry.
  // Borrowed parameters are owned by the caller and must never be dropped by the callee.
  // For imports with empty body, no drops are inserted.
  if !body.is_empty() {
    let mut entry_drops: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = Vec::new();
    for param in params.iter().chain(rest_param.iter()).chain(captures.iter()) {
      if param.param_ownership.is_borrowed() {
        continue;
      }
      let local = param.local();
      if !live_body.contains(&local) {
        if param.ownership.is_heap_managed() {
          entry_drops.push((local, param.ty.clone()));
        } else {
          ctx.stats.scalar_elided_ops += 1;
        }
      }
    }
    if !entry_drops.is_empty() {
      entry_drops.sort_by(|a, b| a.0.cmp(&b.0));
      body = wrap_sequence_with_drops(body, &entry_drops, &mut ctx.stats);
    }
  }

  PerceusFn {
    params,
    rest_param,
    return_ty: typed_fn.return_ty.clone(),
    body,
    export_kind: typed_fn.export_kind.clone(),
    stats: ctx.stats,
  }
}

pub(super) fn merge_stats(dst: &mut PerceusStats, src: &PerceusStats) {
  dst.functions_analyzed += src.functions_analyzed;
  dst.total_dups += src.total_dups;
  dst.total_drops += src.total_drops;
  dst.total_reuses += src.total_reuses;
  dst.scalar_elided_ops += src.scalar_elided_ops;
  dst.borrowed_params += src.borrowed_params;
}

pub(super) struct FnLowerCtx<'a> {
  pub(super) static_type_defs: &'a HashSet<(Arc<str>, Arc<str>)>,
  pub(super) fn_borrow_sigs: &'a BorrowSigMap,
  pub(super) current_fn_param_ownerships: &'a [ParamOwnership],
  pub(super) borrowed_params: HashSet<PerceusLocal>,
  pub(super) local_types: HashMap<PerceusLocal, Arc<CalcitTypeAnnotation>>,
  pub(super) next_token_id: u32,
  pub(super) next_temp_idx: u16,
  pub(super) stats: PerceusStats,
}

impl<'a> FnLowerCtx<'a> {
  fn new(
    static_type_defs: &'a HashSet<(Arc<str>, Arc<str>)>,
    fn_borrow_sigs: &'a BorrowSigMap,
    current_fn_param_ownerships: &'a [ParamOwnership],
  ) -> Self {
    Self {
      static_type_defs,
      fn_borrow_sigs,
      current_fn_param_ownerships,
      borrowed_params: HashSet::new(),
      local_types: HashMap::new(),
      next_token_id: 0,
      // Start synthetic temps at a high u16 range to avoid colliding with real interned CalcitLocal indices.
      next_temp_idx: 0xF000,
      stats: PerceusStats::default(),
    }
  }

  pub(super) fn alloc_reuse_token(&mut self) -> ReuseToken {
    let id = self.next_token_id;
    self.next_token_id += 1;
    ReuseToken(id)
  }

  pub(super) fn alloc_temp_param(&mut self, prefix: &str, ty: Arc<CalcitTypeAnnotation>) -> PerceusParam {
    let idx = self.next_temp_idx;
    self.next_temp_idx = self.next_temp_idx.wrapping_add(1);
    let sym: Arc<str> = Arc::from(format!("__perceus_{prefix}_{idx}"));
    let param = PerceusParam {
      sym,
      idx,
      ownership: classify_ownership(ty.as_ref()),
      param_ownership: ParamOwnership::Owned,
      ty,
    };
    self.record_local_type(&param.local(), &param.ty);
    param
  }

  fn record_local_type(&mut self, local: &PerceusLocal, ty: &Arc<CalcitTypeAnnotation>) {
    self.local_types.insert(local.clone(), ty.clone());
  }

  pub(super) fn resolve_local_binding(
    &mut self,
    sym: &Arc<str>,
    idx: u16,
    fallback_ty: &Arc<CalcitTypeAnnotation>,
  ) -> (PerceusLocal, Arc<CalcitTypeAnnotation>, RcOwnershipClass) {
    let local = PerceusLocal::new(sym.clone(), idx);
    let bound_ty = self.local_types.entry(local.clone()).or_insert_with(|| fallback_ty.clone()).clone();
    let ownership = classify_ownership(bound_ty.as_ref());
    (local, bound_ty, ownership)
  }

  pub(super) fn local_type(&self, local: &PerceusLocal) -> Arc<CalcitTypeAnnotation> {
    self
      .local_types
      .get(local)
      .cloned()
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic))
  }

  pub(super) fn is_heap_local(&self, local: &PerceusLocal) -> bool {
    self
      .local_types
      .get(local)
      .is_none_or(|ty| classify_ownership(ty.as_ref()).is_heap_managed())
  }

  /// Lower a sequence of expressions `[e_0, ..., e_{n-1}]` from right to left.
  /// Non-final expressions producing a `HeapManaged` value are explicitly bound
  /// and dropped so intermediate heap results are never leaked.
  pub(super) fn lower_sequence(
    &mut self,
    exprs: &[TypedExpr],
    live_out: &LiveSet,
    reuse: Option<&ReuseCandidate>,
  ) -> (Vec<PerceusExpr>, LiveSet) {
    if exprs.is_empty() {
      return (Vec::new(), live_out.clone());
    }

    let last_idx = exprs.len() - 1;
    let mut current_live = live_out.clone();
    let mut lowered_rev: Vec<PerceusExpr> = Vec::with_capacity(exprs.len());

    // Lower the tail expression first (it receives `reuse`).
    let (tail_expr, tail_live) = self.lower_expr(&exprs[last_idx], &current_live, reuse);
    current_live = tail_live;
    lowered_rev.push(tail_expr);

    // Lower preceding side-effect expressions right-to-left.
    for expr in exprs[..last_idx].iter().rev() {
      let (lowered, next_live) = self.lower_expr(expr, &current_live, None);
      if lowered.ownership.is_heap_managed() {
        // Bind and immediately drop the discarded heap result, nesting the
        // remaining expressions inside the `Let` body.
        let discard_ty = if classify_ownership(lowered.ty.as_ref()).is_heap_managed() {
          lowered.ty.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Dynamic)
        };
        let discard_param = self.alloc_temp_param("discard", discard_ty);
        let discard_local = discard_param.local();
        let discard_ty = discard_param.ty.clone();
        lowered_rev.reverse();
        let rest_body = wrap_sequence_with_drops(lowered_rev, &[(discard_local, discard_ty)], &mut self.stats);
        let (tail_ty, tail_own) = rest_body
          .last()
          .map(|e| (e.ty.clone(), e.ownership))
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar));
        let wrapped = PerceusExpr::with_ownership(
          tail_ty,
          tail_own,
          PerceusExprKind::Let {
            binding: discard_param,
            init: Box::new(lowered),
            body: rest_body,
          },
        );
        lowered_rev = vec![wrapped];
      } else {
        lowered_rev.push(lowered);
      }
      current_live = next_live;
    }

    lowered_rev.reverse();
    (lowered_rev, current_live)
  }

  pub(super) fn lower_expr_list(&mut self, exprs: &[TypedExpr], live_out: &LiveSet) -> (Vec<PerceusExpr>, LiveSet) {
    let mut current_live = live_out.clone();
    let mut lowered_rev = Vec::with_capacity(exprs.len());
    for expr in exprs.iter().rev() {
      let (lowered, next_live) = self.lower_expr(expr, &current_live, None);
      current_live = next_live;
      lowered_rev.push(lowered);
    }
    lowered_rev.reverse();
    (lowered_rev, current_live)
  }
}

pub(super) fn wrap_expr_with_drops(
  mut expr: PerceusExpr,
  drops: &[(PerceusLocal, Arc<CalcitTypeAnnotation>)],
  stats: &mut PerceusStats,
) -> PerceusExpr {
  let ty = expr.ty.clone();
  let ownership = expr.ownership;
  for (local, local_ty) in drops.iter().rev() {
    stats.total_drops += 1;
    expr = PerceusExpr::with_ownership(
      ty.clone(),
      ownership,
      PerceusExprKind::Drop {
        local: local.clone(),
        ty: local_ty.clone(),
        body: Box::new(expr),
      },
    );
  }
  expr
}

pub(super) fn wrap_sequence_with_drops(
  mut body: Vec<PerceusExpr>,
  drops: &[(PerceusLocal, Arc<CalcitTypeAnnotation>)],
  stats: &mut PerceusStats,
) -> Vec<PerceusExpr> {
  if drops.is_empty() || body.is_empty() {
    return body;
  }
  if body.len() == 1 {
    let only = body.pop().expect("non-empty body");
    return vec![wrap_expr_with_drops(only, drops, stats)];
  }
  let (tail_ty, tail_own) = body
    .last()
    .map(|e| (e.ty.clone(), e.ownership))
    .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar));
  let do_expr = PerceusExpr::with_ownership(tail_ty, tail_own, PerceusExprKind::Do(body));
  vec![wrap_expr_with_drops(do_expr, drops, stats)]
}
