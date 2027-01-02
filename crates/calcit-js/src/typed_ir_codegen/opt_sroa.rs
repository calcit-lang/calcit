//! Pre-emit JS-specific Typed Core IR optimization passes:
//! 1. **Small pure concrete helper inlining** inside tail-recursive loop bodies (with full
//!    alpha-renaming of locals to prevent variable capture).
//! 2. **Tail-loop nominal `Struct` accumulator SROA (`1..=8` fields)**: scalarizes nominal struct
//!    loop accumulators into per-field loop locals, replacing field reads and `struct-with` /
//!    constructor updates in `recur` with direct scalar operations and reconstructing the
//!    `{ __struct: ... }` object only on loop exit.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::{
  CORE_NS, CalcitFnTypeAnnotation, CalcitProc, CalcitStructDef, CalcitTypeAnnotation, FnOpenReasonNote, SchemaKind,
};
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchArm,
  TypedMatchPattern, TypedParam, TypedProgram, TypedStructFieldUpdate,
};

use super::JsOptFlag;
use super::defs::{body_has_recur, expr_has_recur, exprs_mutate_local};

/// Maximum number of compound (non-leaf) IR nodes in a helper function eligible for inlining
/// inside a loop body.
const MAX_INLINE_COMPOUND_NODES: usize = 48;

/// Maximum recursion depth for nested helper inlining.
const MAX_INLINE_DEPTH: usize = 2;

/// Minimum and maximum field count for nominal `Struct` accumulator SROA.
const MIN_SROA_FIELDS: usize = 1;
const MAX_SROA_FIELDS: usize = 8;

type DefKey = (Arc<str>, Arc<str>);
type LocalKey = (Arc<str>, u16);

struct OptState {
  candidates: HashMap<DefKey, TypedFn>,
  struct_defs: BTreeMap<DefKey, Arc<CalcitStructDef>>,
  inline_counter: usize,
  anf_counter: usize,
  sroa_counter: usize,
  next_local_idx: Option<u16>,
}

impl OptState {
  fn reset_local_idx_for_def(&mut self, def: &TypedDef) {
    self.next_local_idx = match max_local_idx_in_def(def) {
      Some(max_idx) => max_idx.checked_add(1),
      None => Some(0),
    };
  }

  fn fresh_idx(&mut self) -> u16 {
    let idx = self
      .next_local_idx
      .expect("SROA/inline local index overflowed u16 within definition");
    self.next_local_idx = idx.checked_add(1);
    idx
  }

  fn fresh_anf_param(&mut self, ty: Arc<CalcitTypeAnnotation>) -> TypedParam {
    let id = self.anf_counter;
    self.anf_counter += 1;
    let sym: Arc<str> = Arc::from(format!("anf_{id}"));
    let idx = self.fresh_idx();
    TypedParam { sym, idx, ty }
  }

  fn fresh_param(&mut self, prefix: &str, ty: Arc<CalcitTypeAnnotation>) -> TypedParam {
    let id = self.sroa_counter;
    self.sroa_counter += 1;
    let sym: Arc<str> = Arc::from(format!("{prefix}_sroa{id}"));
    let idx = self.fresh_idx();
    TypedParam { sym, idx, ty }
  }

  fn resolve_struct_def(&self, current_ns: &Arc<str>, ty: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitStructDef>> {
    use CalcitTypeAnnotation as T;
    if let T::TypeRef(name, args) = ty.as_ref()
      && args.is_empty()
    {
      let stripped = name.trim_start_matches('\'');
      if let Some((ns, def_name)) = stripped.split_once('/') {
        if let Some(sd) = self.struct_defs.get(&(Arc::from(ns), Arc::from(def_name))) {
          return Some(sd.clone());
        }
      } else if let Some(sd) = self.struct_defs.get(&(current_ns.clone(), Arc::from(stripped))) {
        return Some(sd.clone());
      }
    }
    let expanded = T::expand_schema_alias(ty);
    match expanded.as_ref() {
      T::Struct(s, args) if args.is_empty() => {
        if s.definition_ref.is_some() {
          return Some(s.clone());
        }
        if let T::TypeRef(name, _) = ty.as_ref()
          && let Some((ns, def_name)) = name.trim_start_matches('\'').split_once('/')
        {
          return Some(Arc::new(s.as_ref().clone().with_definition_ref(ns, def_name)));
        }
        Some(s.clone())
      }
      T::TypeRef(name, args) if args.is_empty() => {
        let stripped = name.trim_start_matches('\'');
        if let Some((ns, def_name)) = stripped.split_once('/')
          && let Some(sd) = self.struct_defs.get(&(Arc::from(ns), Arc::from(def_name)))
        {
          return Some(sd.clone());
        }
        if let Some(mut s) = expanded.resolve_to_struct() {
          if s.definition_ref.is_none()
            && let Some((ns, def_name)) = stripped.split_once('/')
          {
            s = s.with_definition_ref(ns, def_name);
          }
          return Some(Arc::new(s));
        }
        None
      }
      _ => None,
    }
  }
}

/// Run pre-emit JS helper inlining and tail-loop nominal `Struct` SROA on a cloned [`TypedProgram`].
/// Returns per-definition structured optimization flags recorded during optimization.
pub(super) fn optimize_typed_program_for_js(program: &mut TypedProgram) -> BTreeMap<DefKey, BTreeSet<JsOptFlag>> {
  let mut struct_defs: BTreeMap<DefKey, Arc<CalcitStructDef>> = BTreeMap::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::StructDef(sd) = &def.kind {
        let sd = if sd.definition_ref.is_none() {
          Arc::new(sd.as_ref().clone().with_definition_ref(ns, def_name))
        } else {
          sd.clone()
        };
        struct_defs.insert((ns.clone(), def_name.clone()), sd);
      }
    }
  }

  let mut candidates: HashMap<DefKey, TypedFn> = HashMap::new();
  for (ns, module) in &program.modules {
    if ns.as_ref() == CORE_NS {
      continue;
    }
    for (def_name, def) in &module.defs {
      if def.effects != TypedEffects::default() {
        continue;
      }
      if let TypedDefKind::Function(f) = &def.kind
        && is_inline_candidate(ns, def_name, f, program)
      {
        candidates.insert((ns.clone(), def_name.clone()), f.clone());
      }
    }
  }

  let mut state = OptState {
    candidates,
    struct_defs,
    inline_counter: 0,
    anf_counter: 0,
    sroa_counter: 0,
    next_local_idx: Some(0),
  };
  let mut recorded_flags: BTreeMap<DefKey, BTreeSet<JsOptFlag>> = BTreeMap::new();

  for (ns, module) in &mut program.modules {
    if ns.as_ref() == CORE_NS {
      continue;
    }
    for (def_name, def) in &mut module.defs {
      state.reset_local_idx_for_def(def);
      let inline_before = state.inline_counter;
      let sroa_before = state.sroa_counter;
      let mut stack = HashSet::new();
      stack.insert((ns.clone(), def_name.clone()));
      match &mut def.kind {
        TypedDefKind::Function(f) => {
          let in_loop = !f.is_async && f.rest_param.is_none() && body_has_recur(&f.body);
          for expr in &mut f.body {
            inline_in_expr(expr, in_loop, 0, &mut stack, &mut state);
          }
          hoist_body_lets(&mut f.body, &mut state);
          sroa_in_body(&mut f.body, ns, &mut state);
          if !f.is_async && f.rest_param.is_none() && f.export_kind == TypedExportKind::Normal && body_has_recur(&f.body) {
            try_sroa_top_level_fn(f, ns, &mut state);
          }
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, method_expr) in &mut impl_def.methods {
            inline_in_expr(method_expr, false, 0, &mut stack, &mut state);
            hoist_expr_lets(method_expr, &mut state);
            sroa_in_expr(method_expr, ns, &mut state);
          }
        }
        TypedDefKind::Const(expr) => {
          inline_in_expr(expr, false, 0, &mut stack, &mut state);
          hoist_expr_lets(expr, &mut state);
          sroa_in_expr(expr, ns, &mut state);
        }
        TypedDefKind::GlobalRef { init, .. } => {
          inline_in_expr(init, false, 0, &mut stack, &mut state);
          hoist_expr_lets(init, &mut state);
          sroa_in_expr(init, ns, &mut state);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
      if state.inline_counter > inline_before || state.sroa_counter > sroa_before {
        let entry = recorded_flags.entry((ns.clone(), def_name.clone())).or_default();
        if state.inline_counter > inline_before {
          entry.insert(JsOptFlag::HelperInlining);
        }
        if state.sroa_counter > sroa_before {
          entry.insert(JsOptFlag::StructLoopSroa);
        }
      }
    }
  }
  recorded_flags
}

fn update_max_idx(max: &mut Option<u16>, idx: u16) {
  *max = Some(match *max {
    Some(prev) => prev.max(idx),
    None => idx,
  });
}

fn max_local_idx_in_expr(expr: &TypedExpr, max: &mut Option<u16>) {
  match &expr.kind {
    TypedExprKind::Local { idx, .. } => update_max_idx(max, *idx),
    TypedExprKind::Let { binding, .. } => update_max_idx(max, binding.idx),
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            update_max_idx(max, b.idx);
          }
        }
      }
    }
    TypedExprKind::Lambda(f) => {
      for p in f.params.iter().chain(f.rest_param.iter()) {
        update_max_idx(max, p.idx);
      }
    }
    _ => {}
  }
  expr.for_each_child(|child| max_local_idx_in_expr(child, max));
}

fn max_local_idx_in_def(def: &TypedDef) -> Option<u16> {
  let mut max = None;
  if let TypedDefKind::Function(f) = &def.kind {
    for p in f.params.iter().chain(f.rest_param.iter()) {
      update_max_idx(&mut max, p.idx);
    }
  }
  def.for_each_root_expr(|expr| max_local_idx_in_expr(expr, &mut max));
  max
}

fn typed_fn_type_annotation(f: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(Vec::new()),
    where_bounds: Arc::new(Vec::new()),
    arg_types: f.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: f.return_ty.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: f.rest_param.as_ref().map(|p| p.ty.clone()),
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
    open_reason: FnOpenReasonNote::default(),
    guard: None,
    cases: Arc::new(Vec::new()),
  })))
}

// ============================================================================
// Pass 1.5: Order-preserving ANF `Let`-floating out of strict sub-expressions
// ============================================================================

fn is_trivial_anf_atom(expr: &TypedExpr) -> bool {
  matches!(expr.kind, TypedExprKind::Literal(_) | TypedExprKind::TypeValue(_))
}

fn wrap_lifted_lets(lifted: Vec<(TypedParam, TypedExpr)>, mut tail: TypedExpr) -> TypedExpr {
  let result_ty = tail.ty.clone();
  let result_loc = tail.location.clone();
  for (binding, init) in lifted.into_iter().rev() {
    tail = TypedExpr {
      kind: TypedExprKind::Let {
        binding,
        init: Box::new(init),
        body: vec![tail],
      },
      ty: result_ty.clone(),
      location: result_loc.clone(),
    };
  }
  tail
}

fn hoist_body_lets(body: &mut [TypedExpr], state: &mut OptState) {
  for expr in body {
    hoist_expr_lets(expr, state);
  }
}

fn hoist_expr_lets(expr: &mut TypedExpr, state: &mut OptState) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Do(items) => {
      hoist_body_lets(items, state);
    }
    TypedExprKind::Let { init, body, .. } => {
      let mut lifted = Vec::new();
      lift_expr_lets(init, &mut lifted, state);
      hoist_body_lets(body, state);
      if !lifted.is_empty() {
        let taken = std::mem::replace(
          expr,
          TypedExpr {
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            ty: expr.ty.clone(),
            location: expr.location.clone(),
          },
        );
        *expr = wrap_lifted_lets(lifted, taken);
      }
    }
    TypedExprKind::Lambda(f) => {
      hoist_body_lets(&mut f.body, state);
    }
    _ => {
      let mut lifted = Vec::new();
      lift_expr_lets(expr, &mut lifted, state);
      if !lifted.is_empty() {
        let taken = std::mem::replace(
          expr,
          TypedExpr {
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            ty: expr.ty.clone(),
            location: expr.location.clone(),
          },
        );
        *expr = wrap_lifted_lets(lifted, taken);
      }
    }
  }
}

/// Normalize a slice of operands evaluated strictly left-to-right.
/// Whenever operand `k` lifts bindings, any preceding sibling operand `0..k` that is not a
/// pure trivial atom (`Literal` / `TypeValue`) is bound to a fresh `Let` temporary first in
/// left-to-right order to preserve exact evaluation order and prevent lexical shadowing.
fn lift_operands_ltr(operands: &mut [&mut TypedExpr], lifted: &mut Vec<(TypedParam, TypedExpr)>, state: &mut OptState) {
  let mut per_op_lifted: Vec<Vec<(TypedParam, TypedExpr)>> = Vec::with_capacity(operands.len());
  for op in operands.iter_mut() {
    let mut sub = Vec::new();
    lift_expr_lets(op, &mut sub, state);
    per_op_lifted.push(sub);
  }
  let Some(last_lifting) = per_op_lifted.iter().rposition(|sub| !sub.is_empty()) else {
    return;
  };
  for (i, (op, sub)) in operands.iter_mut().zip(per_op_lifted).enumerate() {
    lifted.extend(sub);
    if i < last_lifting && !is_trivial_anf_atom(op) {
      let tmp = state.fresh_anf_param(op.ty.clone());
      let replacement = TypedExpr {
        kind: TypedExprKind::Local {
          sym: tmp.sym.clone(),
          idx: tmp.idx,
        },
        ty: op.ty.clone(),
        location: op.location.clone(),
      };
      let old_op = std::mem::replace(*op, replacement);
      lifted.push((tmp, old_op));
    }
  }
}

fn lift_expr_lets(expr: &mut TypedExpr, lifted: &mut Vec<(TypedParam, TypedExpr)>, state: &mut OptState) {
  if is_inline_loop_expr(expr) {
    if let TypedExprKind::CallDynamic { callee, args } = &mut expr.kind {
      let mut ops: Vec<&mut TypedExpr> = args.iter_mut().collect();
      lift_operands_ltr(&mut ops, lifted, state);
      if let TypedExprKind::Lambda(f) = &mut callee.kind {
        hoist_body_lets(&mut f.body, state);
      }
    }
    return;
  }

  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Lambda(f) => {
      hoist_body_lets(&mut f.body, state);
    }
    TypedExprKind::Let { .. } => {
      let taken = std::mem::replace(
        expr,
        TypedExpr {
          kind: TypedExprKind::Literal(TypedLiteral::Unit),
          ty: expr.ty.clone(),
          location: expr.location.clone(),
        },
      );
      let TypedExprKind::Let {
        mut binding,
        mut init,
        mut body,
      } = taken.kind
      else {
        unreachable!();
      };
      lift_expr_lets(&mut init, lifted, state);
      if binding.sym.as_ref() != "_" {
        let id = state.anf_counter;
        state.anf_counter += 1;
        let fresh_sym: Arc<str> = Arc::from(format!("{}_anf{id}", binding.sym));
        let fresh_idx = state.fresh_idx();
        let mut rename_map = HashMap::with_capacity(1);
        rename_map.insert((binding.sym.clone(), binding.idx), (fresh_sym.clone(), fresh_idx));
        for item in &mut body {
          rename_locals_simple(item, &rename_map);
        }
        binding.sym = fresh_sym;
        binding.idx = fresh_idx;
      }
      lifted.push((binding, *init));
      if let Some(mut tail) = body.pop() {
        for mut item in body {
          lift_expr_lets(&mut item, lifted, state);
          let discard = TypedParam {
            sym: Arc::from("_"),
            idx: state.fresh_idx(),
            ty: item.ty.clone(),
          };
          lifted.push((discard, item));
        }
        lift_expr_lets(&mut tail, lifted, state);
        *expr = tail;
      } else {
        *expr = TypedExpr {
          kind: TypedExprKind::Literal(TypedLiteral::Unit),
          ty: taken.ty,
          location: taken.location,
        };
      }
    }
    TypedExprKind::Do(items) => {
      if items.is_empty() {
        return;
      }
      let mut taken_items = std::mem::take(items);
      let mut tail = taken_items.pop().unwrap();
      for mut item in taken_items {
        lift_expr_lets(&mut item, lifted, state);
        let discard = TypedParam {
          sym: Arc::from("_"),
          idx: state.fresh_idx(),
          ty: item.ty.clone(),
        };
        lifted.push((discard, item));
      }
      lift_expr_lets(&mut tail, lifted, state);
      *expr = tail;
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      lift_expr_lets(cond, lifted, state);
      hoist_expr_lets(then_branch, state);
      hoist_expr_lets(else_branch, state);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      lift_expr_lets(scrutinee, lifted, state);
      for arm in arms {
        hoist_expr_lets(&mut arm.body, state);
      }
    }
    TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::Recur(xs)
    | TypedExprKind::EnumConstruct { payloads: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      let mut ops: Vec<&mut TypedExpr> = xs.iter_mut().collect();
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      let mut ops: Vec<&mut TypedExpr> = Vec::with_capacity(1 + args.len());
      ops.push(callee.as_mut());
      ops.extend(args.iter_mut());
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      let mut ops: Vec<&mut TypedExpr> = Vec::with_capacity(1 + args.len());
      ops.push(receiver.as_mut());
      ops.extend(args.iter_mut());
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      receiver,
      args,
      ..
    } => {
      let mut ops: Vec<&mut TypedExpr> = Vec::with_capacity(2 + args.len());
      if trait_def.is_none() {
        ops.push(trait_ref.as_mut());
      }
      ops.push(receiver.as_mut());
      ops.extend(args.iter_mut());
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      let mut ops: Vec<&mut TypedExpr> = fields.iter_mut().map(|(_, v)| v).collect();
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      lift_expr_lets(target, lifted, state);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      let mut ops: Vec<&mut TypedExpr> = Vec::with_capacity(1 + updates.len());
      ops.push(target.as_mut());
      ops.extend(updates.iter_mut().map(|u| &mut u.value));
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      let mut ops: Vec<&mut TypedExpr> = Vec::with_capacity(entries.len() * 2);
      for (k, v) in entries {
        ops.push(k);
        ops.push(v);
      }
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::ResetRef { target, value } => {
      let mut ops: Vec<&mut TypedExpr> = vec![target.as_mut(), value.as_mut()];
      lift_operands_ltr(&mut ops, lifted, state);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| hoist_expr_lets(child, state));
    }
  }
}

// ============================================================================
// Pass 1: Small pure concrete helper inlining inside loop bodies
// ============================================================================

fn ty_is_concrete(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  use CalcitTypeAnnotation as T;
  match ty.as_ref() {
    T::Dynamic | T::TypeVar(_) | T::OpenFamily(_) | T::TypeSlot(_) | T::AssocType(_, _, _) | T::DynTrait(_) | T::TraitSet(_) => false,
    T::List(inner)
    | T::Set(inner)
    | T::BufList(inner)
    | T::Ref(inner, _)
    | T::Variadic(inner)
    | T::Nullable(inner)
    | T::JsPromise(inner) => ty_is_concrete(inner),
    T::Map(k, v) => ty_is_concrete(k) && ty_is_concrete(v),
    T::Tuple(items) => items.iter().all(ty_is_concrete),
    T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) => args.iter().all(ty_is_concrete),
    T::Fn(sig) => {
      sig.generics.is_empty()
        && sig.arg_types.iter().all(ty_is_concrete)
        && sig.rest_type.as_ref().is_none_or(ty_is_concrete)
        && ty_is_concrete(&sig.return_type)
    }
    _ => true,
  }
}

fn is_inline_candidate(ns: &Arc<str>, def_name: &Arc<str>, f: &TypedFn, program: &TypedProgram) -> bool {
  if f.export_kind != TypedExportKind::Normal || f.is_async || f.rest_param.is_some() {
    return false;
  }
  if f.body.is_empty() || body_has_recur(&f.body) {
    return false;
  }
  if !ty_is_concrete(&f.return_ty) || !f.params.iter().all(|p| ty_is_concrete(&p.ty)) {
    return false;
  }
  if count_compound_nodes_slice(&f.body) > MAX_INLINE_COMPOUND_NODES {
    return false;
  }
  if f.body.iter().any(|e| expr_mentions_def(e, ns, def_name)) {
    return false;
  }
  f.body.iter().all(|e| expr_is_pure_inlineable(e, program))
}

fn count_compound_nodes_slice(exprs: &[TypedExpr]) -> usize {
  exprs.iter().map(count_compound_nodes).sum()
}

fn count_compound_nodes(expr: &TypedExpr) -> usize {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => 0,
    TypedExprKind::Opaque(_) => MAX_INLINE_COMPOUND_NODES + 1,
    TypedExprKind::Let { init, body, .. } => 1 + count_compound_nodes(init) + count_compound_nodes_slice(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => 1 + count_compound_nodes(cond) + count_compound_nodes(then_branch) + count_compound_nodes(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => 1 + count_compound_nodes_slice(xs),
    TypedExprKind::CallDynamic { callee, args } => 1 + count_compound_nodes(callee) + count_compound_nodes_slice(args),
    TypedExprKind::CallMethod { receiver, args, .. } => 1 + count_compound_nodes(receiver) + count_compound_nodes_slice(args),
    TypedExprKind::TraitCall { receiver, args, .. } => 1 + count_compound_nodes(receiver) + count_compound_nodes_slice(args),
    TypedExprKind::StructConstruct { fields, .. } => 1 + fields.iter().map(|(_, v)| count_compound_nodes(v)).sum::<usize>(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => 1 + count_compound_nodes(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      1 + count_compound_nodes(target) + updates.iter().map(|u| count_compound_nodes(&u.value)).sum::<usize>()
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      1 + count_compound_nodes(scrutinee) + arms.iter().map(|a| count_compound_nodes(&a.body)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      1 + entries
        .iter()
        .map(|(k, v)| count_compound_nodes(k) + count_compound_nodes(v))
        .sum::<usize>()
    }
    TypedExprKind::Lambda(f) => 1 + count_compound_nodes_slice(&f.body),
    TypedExprKind::ResetRef { target, value } => 1 + count_compound_nodes(target) + count_compound_nodes(value),
    TypedExprKind::JsHostBoundary(_) => MAX_INLINE_COMPOUND_NODES + 1,
  }
}

fn expr_mentions_def(expr: &TypedExpr, target_ns: &Arc<str>, target_def: &Arc<str>) -> bool {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => ns == target_ns && def == target_def,
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => (callee_ns == target_ns && callee_def == target_def) || args.iter().any(|a| expr_mentions_def(a, target_ns, target_def)),
    _ => {
      let mut found = false;
      expr.for_each_child(|child| {
        if !found && expr_mentions_def(child, target_ns, target_def) {
          found = true;
        }
      });
      found
    }
  }
}

fn is_impure_proc(proc: CalcitProc) -> bool {
  let name = proc.as_ref();
  name.contains("reset")
    || name.contains("atom")
    || name.contains("watch")
    || name.contains("quit")
    || name.contains("raise")
    || name.contains("echo")
    || name.contains("print")
    || name.contains("env")
    || name.contains("get-os")
    || name.contains("get-args")
    || name.contains("file")
    || name.contains("time")
    || name.contains("wait")
    || name.contains("random")
    || name.contains("stdin")
    || name.contains("dir")
}

fn expr_is_pure_inlineable(expr: &TypedExpr, program: &TypedProgram) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
    TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::Lambda(_)
    | TypedExprKind::CallDynamic { .. }
    | TypedExprKind::Recur(_) => false,
    TypedExprKind::CallProc { proc, args } => !is_impure_proc(*proc) && args.iter().all(|a| expr_is_pure_inlineable(a, program)),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if matches!(
        callee_def.as_ref(),
        "raise" | "quit!" | "println" | "eprintln" | "echo" | "&try-catch" | "reset!" | "swap!" | "deref"
      ) {
        return false;
      }
      if callee_ns.as_ref() != CORE_NS {
        let Some(def) = program.modules.get(callee_ns).and_then(|m| m.defs.get(callee_def)) else {
          return false;
        };
        if def.effects != TypedEffects::default() {
          return false;
        }
      }
      args.iter().all(|a| expr_is_pure_inlineable(a, program))
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      !method.ends_with('!') && expr_is_pure_inlineable(receiver, program) && args.iter().all(|a| expr_is_pure_inlineable(a, program))
    }
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } => {
      !method.ref_str().ends_with('!')
        && expr_is_pure_inlineable(trait_ref, program)
        && expr_is_pure_inlineable(receiver, program)
        && args.iter().all(|a| expr_is_pure_inlineable(a, program))
    }
    _ => {
      let mut pure = true;
      expr.for_each_child(|child| {
        if pure && !expr_is_pure_inlineable(child, program) {
          pure = false;
        }
      });
      pure
    }
  }
}

fn is_inline_loop_expr(expr: &TypedExpr) -> bool {
  if let TypedExprKind::CallDynamic { callee, args } = &expr.kind
    && let TypedExprKind::Lambda(f) = &callee.kind
    && !f.is_async
    && f.rest_param.is_none()
    && f.params.len() == args.len()
    && body_has_recur(&f.body)
  {
    true
  } else {
    false
  }
}

fn inline_in_expr(expr: &mut TypedExpr, in_loop: bool, depth: usize, stack: &mut HashSet<DefKey>, state: &mut OptState) {
  if is_inline_loop_expr(expr) {
    if let TypedExprKind::CallDynamic { callee, args } = &mut expr.kind {
      for arg in args.iter_mut() {
        inline_in_expr(arg, in_loop, depth, stack, state);
      }
      if let TypedExprKind::Lambda(f) = &mut callee.kind {
        for item in &mut f.body {
          inline_in_expr(item, true, depth, stack, state);
        }
      }
    }
    return;
  }

  // First inline inside children.
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => return,
    TypedExprKind::Let { init, body, .. } => {
      inline_in_expr(init, in_loop, depth, stack, state);
      for item in body {
        inline_in_expr(item, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      inline_in_expr(cond, in_loop, depth, stack, state);
      inline_in_expr(then_branch, in_loop, depth, stack, state);
      inline_in_expr(else_branch, in_loop, depth, stack, state);
      return;
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for item in xs {
        inline_in_expr(item, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::CallDynamic { callee, args } => {
      inline_in_expr(callee, in_loop, depth, stack, state);
      for arg in args {
        inline_in_expr(arg, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      inline_in_expr(receiver, in_loop, depth, stack, state);
      for arg in args {
        inline_in_expr(arg, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      inline_in_expr(trait_ref, in_loop, depth, stack, state);
      inline_in_expr(receiver, in_loop, depth, stack, state);
      for arg in args {
        inline_in_expr(arg, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        inline_in_expr(v, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      inline_in_expr(target, in_loop, depth, stack, state);
      return;
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      inline_in_expr(target, in_loop, depth, stack, state);
      for u in updates {
        inline_in_expr(&mut u.value, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      inline_in_expr(scrutinee, in_loop, depth, stack, state);
      for arm in arms {
        inline_in_expr(&mut arm.body, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        inline_in_expr(k, in_loop, depth, stack, state);
        inline_in_expr(v, in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::Lambda(f) => {
      let inner_in_loop = !f.is_async && f.rest_param.is_none() && body_has_recur(&f.body);
      for item in &mut f.body {
        inline_in_expr(item, inner_in_loop, depth, stack, state);
      }
      return;
    }
    TypedExprKind::ResetRef { target, value } => {
      inline_in_expr(target, in_loop, depth, stack, state);
      inline_in_expr(value, in_loop, depth, stack, state);
      return;
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| inline_in_expr(child, in_loop, depth, stack, state));
      return;
    }
    TypedExprKind::CallDirect { args, .. } => {
      for arg in args {
        inline_in_expr(arg, in_loop, depth, stack, state);
      }
    }
  }

  // Attempt to inline `CallDirect` when inside a loop body.
  if !in_loop || depth >= MAX_INLINE_DEPTH {
    return;
  }
  let (callee_key, arg_count) = match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => ((callee_ns.clone(), callee_def.clone()), args.len()),
    _ => return,
  };
  if stack.contains(&callee_key) {
    return;
  }
  let Some(callee_fn) = state.candidates.get(&callee_key).cloned() else {
    return;
  };
  if callee_fn.params.len() != arg_count {
    return;
  }

  let TypedExprKind::CallDirect { args, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
    unreachable!();
  };

  let mut inlined = instantiate_inlined_call(&callee_fn, args, expr.ty.clone(), expr.location.clone(), state);
  stack.insert(callee_key.clone());
  inline_in_expr(&mut inlined, true, depth + 1, stack, state);
  stack.remove(&callee_key);
  *expr = inlined;
}

fn instantiate_inlined_call(
  callee_fn: &TypedFn,
  args: Vec<TypedExpr>,
  result_ty: Arc<CalcitTypeAnnotation>,
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
  state: &mut OptState,
) -> TypedExpr {
  let inline_id = state.inline_counter;
  state.inline_counter += 1;

  let mut subst: HashMap<LocalKey, LocalKey> = HashMap::new();
  let mut bindings_to_wrap: Vec<(TypedParam, TypedExpr)> = Vec::new();

  for (slot, (param, arg)) in callee_fn.params.iter().zip(args).enumerate() {
    if param.sym.as_ref() == "_" {
      bindings_to_wrap.push((param.clone(), arg));
      continue;
    }
    if let TypedExprKind::Local { sym, idx } = &arg.kind {
      // Callee is pure and non-recursive, so direct local copy-propagation is sound and
      // immediately exposes struct accumulator reads to SROA.
      subst.insert((param.sym.clone(), param.idx), (sym.clone(), *idx));
    } else {
      let fresh_sym: Arc<str> = Arc::from(format!("{}_inl{inline_id}_{slot}", param.sym));
      let fresh_idx = state.fresh_idx();
      subst.insert((param.sym.clone(), param.idx), (fresh_sym.clone(), fresh_idx));
      bindings_to_wrap.push((
        TypedParam {
          sym: fresh_sym,
          idx: fresh_idx,
          ty: param.ty.clone(),
        },
        arg,
      ));
    }
  }

  let mut renamed_body = callee_fn.body.clone();
  let mut local_seq = callee_fn.params.len();
  for item in &mut renamed_body {
    alpha_rename_expr(item, inline_id, &mut local_seq, &mut subst, state);
  }

  let mut out = if renamed_body.len() == 1 {
    renamed_body.into_iter().next().expect("single body")
  } else {
    TypedExpr {
      ty: result_ty.clone(),
      kind: TypedExprKind::Do(renamed_body),
      location: location.clone(),
    }
  };

  for (binding, init) in bindings_to_wrap.into_iter().rev() {
    out = TypedExpr {
      ty: result_ty.clone(),
      kind: TypedExprKind::Let {
        binding,
        init: Box::new(init),
        body: vec![out],
      },
      location: location.clone(),
    };
  }
  out
}

fn alpha_rename_expr(
  expr: &mut TypedExpr,
  inline_id: usize,
  local_seq: &mut usize,
  subst: &mut HashMap<LocalKey, LocalKey>,
  state: &mut OptState,
) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some((new_sym, new_idx)) = subst.get(&(sym.clone(), *idx)) {
        *sym = new_sym.clone();
        *idx = *new_idx;
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      alpha_rename_expr(init, inline_id, local_seq, subst, state);
      let prev = if binding.sym.as_ref() != "_" {
        let old_key = (binding.sym.clone(), binding.idx);
        let seq = *local_seq;
        *local_seq += 1;
        let new_sym: Arc<str> = Arc::from(format!("{}_inl{inline_id}_{seq}", binding.sym));
        let new_idx = state.fresh_idx();
        binding.sym = new_sym.clone();
        binding.idx = new_idx;
        Some((old_key.clone(), subst.insert(old_key, (new_sym, new_idx))))
      } else {
        None
      };
      for item in body {
        alpha_rename_expr(item, inline_id, local_seq, subst, state);
      }
      if let Some((old_key, old_val)) = prev {
        if let Some(v) = old_val {
          subst.insert(old_key, v);
        } else {
          subst.remove(&old_key);
        }
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      alpha_rename_expr(scrutinee, inline_id, local_seq, subst, state);
      for arm in arms {
        let mut saved = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            if b.sym.as_ref() != "_" {
              let old_key = (b.sym.clone(), b.idx);
              let seq = *local_seq;
              *local_seq += 1;
              let new_sym: Arc<str> = Arc::from(format!("{}_inl{inline_id}_{seq}", b.sym));
              let new_idx = state.fresh_idx();
              b.sym = new_sym.clone();
              b.idx = new_idx;
              saved.push((old_key.clone(), subst.insert(old_key, (new_sym, new_idx))));
            }
          }
        }
        alpha_rename_expr(&mut arm.body, inline_id, local_seq, subst, state);
        for (old_key, old_val) in saved.into_iter().rev() {
          if let Some(v) = old_val {
            subst.insert(old_key, v);
          } else {
            subst.remove(&old_key);
          }
        }
      }
    }
    TypedExprKind::Lambda(f) => {
      let mut saved = Vec::new();
      for p in f.params.iter_mut().chain(f.rest_param.iter_mut()) {
        if p.sym.as_ref() != "_" {
          let old_key = (p.sym.clone(), p.idx);
          let seq = *local_seq;
          *local_seq += 1;
          let new_sym: Arc<str> = Arc::from(format!("{}_inl{inline_id}_{seq}", p.sym));
          let new_idx = state.fresh_idx();
          p.sym = new_sym.clone();
          p.idx = new_idx;
          saved.push((old_key.clone(), subst.insert(old_key, (new_sym, new_idx))));
        }
      }
      for item in &mut f.body {
        alpha_rename_expr(item, inline_id, local_seq, subst, state);
      }
      for (old_key, old_val) in saved.into_iter().rev() {
        if let Some(v) = old_val {
          subst.insert(old_key, v);
        } else {
          subst.remove(&old_key);
        }
      }
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      alpha_rename_expr(cond, inline_id, local_seq, subst, state);
      alpha_rename_expr(then_branch, inline_id, local_seq, subst, state);
      alpha_rename_expr(else_branch, inline_id, local_seq, subst, state);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for item in xs {
        alpha_rename_expr(item, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      alpha_rename_expr(callee, inline_id, local_seq, subst, state);
      for arg in args {
        alpha_rename_expr(arg, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      alpha_rename_expr(receiver, inline_id, local_seq, subst, state);
      for arg in args {
        alpha_rename_expr(arg, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      alpha_rename_expr(trait_ref, inline_id, local_seq, subst, state);
      alpha_rename_expr(receiver, inline_id, local_seq, subst, state);
      for arg in args {
        alpha_rename_expr(arg, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        alpha_rename_expr(v, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      alpha_rename_expr(target, inline_id, local_seq, subst, state);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      alpha_rename_expr(target, inline_id, local_seq, subst, state);
      for u in updates {
        alpha_rename_expr(&mut u.value, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        alpha_rename_expr(k, inline_id, local_seq, subst, state);
        alpha_rename_expr(v, inline_id, local_seq, subst, state);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      alpha_rename_expr(target, inline_id, local_seq, subst, state);
      alpha_rename_expr(value, inline_id, local_seq, subst, state);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| alpha_rename_expr(child, inline_id, local_seq, subst, state));
    }
  }
}

// ============================================================================
// Pass 2: Tail-loop nominal Struct accumulator SROA (1..=8 fields)
// ============================================================================

#[derive(Clone)]
struct SroaSlotInfo {
  orig_param: TypedParam,
  struct_def: Arc<CalcitStructDef>,
  field_params: Vec<TypedParam>,
}

fn sroa_in_body(body: &mut [TypedExpr], current_ns: &Arc<str>, state: &mut OptState) {
  for expr in body {
    sroa_in_expr(expr, current_ns, state);
  }
}

fn sroa_in_expr(expr: &mut TypedExpr, current_ns: &Arc<str>, state: &mut OptState) {
  // Bottom-up: optimize children first so nested loops are scalarized before outer loops.
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => return,
    TypedExprKind::Let { init, body, .. } => {
      sroa_in_expr(init, current_ns, state);
      sroa_in_body(body, current_ns, state);
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      sroa_in_expr(cond, current_ns, state);
      sroa_in_expr(then_branch, current_ns, state);
      sroa_in_expr(else_branch, current_ns, state);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      sroa_in_body(xs, current_ns, state);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      sroa_in_expr(callee, current_ns, state);
      sroa_in_body(args, current_ns, state);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      sroa_in_expr(receiver, current_ns, state);
      sroa_in_body(args, current_ns, state);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      sroa_in_expr(trait_ref, current_ns, state);
      sroa_in_expr(receiver, current_ns, state);
      sroa_in_body(args, current_ns, state);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        sroa_in_expr(v, current_ns, state);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      sroa_in_expr(target, current_ns, state);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      sroa_in_expr(target, current_ns, state);
      for u in updates {
        sroa_in_expr(&mut u.value, current_ns, state);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      sroa_in_expr(scrutinee, current_ns, state);
      for arm in arms {
        sroa_in_expr(&mut arm.body, current_ns, state);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        sroa_in_expr(k, current_ns, state);
        sroa_in_expr(v, current_ns, state);
      }
    }
    TypedExprKind::Lambda(f) => {
      sroa_in_body(&mut f.body, current_ns, state);
    }
    TypedExprKind::ResetRef { target, value } => {
      sroa_in_expr(target, current_ns, state);
      sroa_in_expr(value, current_ns, state);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| sroa_in_expr(child, current_ns, state));
    }
  }

  if is_inline_loop_expr(expr) {
    try_sroa_inline_loop(expr, current_ns, state);
  }
}

fn is_same_param(a: &TypedParam, b: &TypedParam) -> bool {
  a.idx == b.idx && a.sym == b.sym
}

fn is_local_param(expr: &TypedExpr, param: &TypedParam) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == param.idx && sym == &param.sym)
}

fn arm_shadows_param(arm: &TypedMatchArm, param: &TypedParam) -> bool {
  match &arm.pattern {
    TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| is_same_param(b, param)),
    TypedMatchPattern::Wildcard => false,
  }
}

fn expr_mentions_local(expr: &TypedExpr, param: &TypedParam) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => *idx == param.idx && sym == &param.sym,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().chain(f.rest_param.iter()).any(|p| is_same_param(p, param));
      !shadowed && f.body.iter().any(|e| expr_mentions_local(e, param))
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_mentions_local(init, param) || (!is_same_param(binding, param) && body.iter().any(|e| expr_mentions_local(e, param)))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_local(scrutinee, param)
        || arms
          .iter()
          .any(|arm| !arm_shadows_param(arm, param) && expr_mentions_local(&arm.body, param))
    }
    _ => {
      let mut found = false;
      expr.for_each_child(|child| {
        if !found && expr_mentions_local(child, param) {
          found = true;
        }
      });
      found
    }
  }
}

fn struct_construct_matches_def<T: PartialEq>(fields: &[(T, TypedExpr)], sd_fields: &[T]) -> bool {
  if fields.len() != sd_fields.len() {
    return false;
  }
  let mut seen = vec![false; sd_fields.len()];
  for (tag, _) in fields {
    let Some(pos) = sd_fields.iter().position(|f| f == tag) else {
      return false;
    };
    if seen[pos] {
      return false;
    }
    seen[pos] = true;
  }
  true
}

/// Returns `true` when `expr` only reads fields of `param` (never lets `param` escape).
fn expr_only_reads_struct_fields(expr: &TypedExpr, param: &TypedParam, sd: &CalcitStructDef) -> bool {
  if !expr_mentions_local(expr, param) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::StructFieldGet { target, field, .. } => {
      if is_local_param(target, param) {
        sd.fields.iter().any(|f| f == field)
      } else {
        expr_only_reads_struct_fields(target, param, sd)
      }
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Lambda(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::Opaque(_)
    | TypedExprKind::Recur(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      expr_only_reads_struct_fields(init, param, sd)
        && (is_same_param(binding, param) || body.iter().all(|e| expr_only_reads_struct_fields(e, param, sd)))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_only_reads_struct_fields(scrutinee, param, sd)
        && arms
          .iter()
          .all(|arm| arm_shadows_param(arm, param) || expr_only_reads_struct_fields(&arm.body, param, sd))
    }
    _ => {
      let mut ok = true;
      expr.for_each_child(|child| {
        if ok && !expr_only_reads_struct_fields(child, param, sd) {
          ok = false;
        }
      });
      ok
    }
  }
}

/// Check if a `Recur` slot expression for `param` produces a scalarizable struct value
/// without letting `param` escape. Sets `saw_update = true` when a struct construction or
/// update is observed.
fn slot_arg_is_sroa_safe(expr: &TypedExpr, param: &TypedParam, sd: &CalcitStructDef, saw_update: &mut bool) -> bool {
  if is_local_param(expr, param) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::StructConstruct { fields, .. } => {
      if struct_construct_matches_def(fields, &sd.fields) && fields.iter().all(|(_, v)| expr_only_reads_struct_fields(v, param, sd)) {
        *saw_update = true;
        true
      } else {
        false
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      let updates_ok = updates
        .iter()
        .all(|u| sd.fields.iter().any(|f| f == &u.field) && expr_only_reads_struct_fields(&u.value, param, sd));
      if updates_ok && slot_arg_is_sroa_safe(target, param, sd, saw_update) {
        *saw_update = true;
        true
      } else {
        false
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      if !expr_only_reads_struct_fields(init, param, sd) {
        return false;
      }
      let Some((last, prefix)) = body.split_last() else {
        return false;
      };
      if is_same_param(binding, param) {
        return false;
      }
      prefix.iter().all(|e| expr_only_reads_struct_fields(e, param, sd)) && slot_arg_is_sroa_safe(last, param, sd, saw_update)
    }
    TypedExprKind::Do(items) => {
      let Some((last, prefix)) = items.split_last() else {
        return false;
      };
      prefix.iter().all(|e| expr_only_reads_struct_fields(e, param, sd)) && slot_arg_is_sroa_safe(last, param, sd, saw_update)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_only_reads_struct_fields(cond, param, sd)
        && slot_arg_is_sroa_safe(then_branch, param, sd, saw_update)
        && slot_arg_is_sroa_safe(else_branch, param, sd, saw_update)
    }
    _ => expr_only_reads_struct_fields(expr, param, sd),
  }
}

fn body_is_sroa_eligible(
  body: &[TypedExpr],
  param: &TypedParam,
  param_idx: usize,
  sd: &CalcitStructDef,
  saw_update: &mut bool,
) -> bool {
  let Some((last, prefix)) = body.split_last() else {
    return true;
  };
  prefix.iter().all(|e| expr_only_reads_struct_fields(e, param, sd)) && tail_is_sroa_eligible(last, param, param_idx, sd, saw_update)
}

fn tail_is_sroa_eligible(expr: &TypedExpr, param: &TypedParam, param_idx: usize, sd: &CalcitStructDef, saw_update: &mut bool) -> bool {
  match &expr.kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_only_reads_struct_fields(cond, param, sd)
        && tail_is_sroa_eligible(then_branch, param, param_idx, sd, saw_update)
        && tail_is_sroa_eligible(else_branch, param, param_idx, sd, saw_update)
    }
    TypedExprKind::Do(items) => body_is_sroa_eligible(items, param, param_idx, sd, saw_update),
    TypedExprKind::Let { binding, init, body } => {
      // Allow `let ((next-p (struct-update-or-construct-using p))) ... (recur ... next-p)`
      // when `param` is not mentioned in `body` (or only field-read) and `binding` takes over.
      if !is_same_param(binding, param)
        && binding.sym.as_ref() != "_"
        && !exprs_mutate_local(body, binding)
        && {
          let mut init_saw_update = false;
          slot_arg_is_sroa_safe(init, param, sd, &mut init_saw_update) && init_saw_update
        }
        && !body.iter().any(|e| expr_mentions_local(e, param))
      {
        *saw_update = true;
        return body_is_sroa_eligible(body, binding, param_idx, sd, saw_update);
      }
      expr_only_reads_struct_fields(init, param, sd)
        && (is_same_param(binding, param) || body_is_sroa_eligible(body, param, param_idx, sd, saw_update))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_only_reads_struct_fields(scrutinee, param, sd)
        && arms
          .iter()
          .all(|arm| arm_shadows_param(arm, param) || tail_is_sroa_eligible(&arm.body, param, param_idx, sd, saw_update))
    }
    TypedExprKind::Recur(args) => {
      for (idx, arg) in args.iter().enumerate() {
        if idx != param_idx && !expr_only_reads_struct_fields(arg, param, sd) {
          return false;
        }
      }
      let Some(slot_arg) = args.get(param_idx) else {
        return false;
      };
      slot_arg_is_sroa_safe(slot_arg, param, sd, saw_update)
    }
    // Non-recur exit path: `param` may be returned or used arbitrarily (materialized on exit).
    _ => !expr_has_recur(expr),
  }
}

fn analyze_sroa_slots(f: &TypedFn, current_ns: &Arc<str>, state: &mut OptState) -> Vec<Option<SroaSlotInfo>> {
  let mut slots = Vec::with_capacity(f.params.len());
  let mut any = false;
  for (param_idx, param) in f.params.iter().enumerate() {
    if param.sym.as_ref() == "_" {
      slots.push(None);
      continue;
    }
    let Some(sd) = state.resolve_struct_def(current_ns, &param.ty) else {
      slots.push(None);
      continue;
    };
    let n_fields = sd.fields.len();
    if !(MIN_SROA_FIELDS..=MAX_SROA_FIELDS).contains(&n_fields)
      || !sd.generics.is_empty()
      || sd.field_types.len() != n_fields
      || sd.definition_ref.is_none()
    {
      slots.push(None);
      continue;
    }
    if exprs_mutate_local(&f.body, param) {
      slots.push(None);
      continue;
    }
    let mut saw_update = false;
    if body_is_sroa_eligible(&f.body, param, param_idx, &sd, &mut saw_update) && saw_update {
      let sroa_id = state.sroa_counter;
      state.sroa_counter += 1;
      let field_params: Vec<TypedParam> = sd
        .fields
        .iter()
        .zip(sd.field_types.iter())
        .enumerate()
        .map(|(fi, (field_tag, field_ty))| TypedParam {
          sym: Arc::from(format!("{}_sroa{sroa_id}_{fi}_{}", param.sym, field_tag.ref_str())),
          idx: state.fresh_idx(),
          ty: field_ty.clone(),
        })
        .collect();
      any = true;
      slots.push(Some(SroaSlotInfo {
        orig_param: param.clone(),
        struct_def: sd,
        field_params,
      }));
    } else {
      slots.push(None);
    }
  }
  if any { slots } else { Vec::new() }
}

fn make_local_expr(param: &TypedParam) -> TypedExpr {
  TypedExpr {
    ty: param.ty.clone(),
    kind: TypedExprKind::Local {
      sym: param.sym.clone(),
      idx: param.idx,
    },
    location: None,
  }
}

fn make_struct_field_get(target: TypedExpr, sd: &CalcitStructDef, field_idx: usize) -> TypedExpr {
  TypedExpr {
    ty: sd.field_types[field_idx].clone(),
    kind: TypedExprKind::StructFieldGet {
      target: Box::new(target),
      field: sd.fields[field_idx].clone(),
      field_index: Some(field_idx),
    },
    location: None,
  }
}

fn make_struct_construct_from_params(
  sd: &Arc<CalcitStructDef>,
  struct_ty: &Arc<CalcitTypeAnnotation>,
  field_params: &[TypedParam],
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
) -> TypedExpr {
  let fields = sd
    .fields
    .iter()
    .zip(field_params.iter())
    .map(|(tag, p)| (tag.clone(), make_local_expr(p)))
    .collect();
  TypedExpr {
    ty: struct_ty.clone(),
    kind: TypedExprKind::StructConstruct {
      struct_def: Some(sd.clone()),
      fields,
    },
    location,
  }
}

struct ScalarAlias {
  struct_def: Arc<CalcitStructDef>,
  struct_ty: Arc<CalcitTypeAnnotation>,
  field_params: Vec<TypedParam>,
}

fn try_sroa_inline_loop(expr: &mut TypedExpr, current_ns: &Arc<str>, state: &mut OptState) {
  let slots = {
    let TypedExprKind::CallDynamic { callee, .. } = &expr.kind else {
      return;
    };
    let TypedExprKind::Lambda(f) = &callee.kind else {
      return;
    };
    analyze_sroa_slots(f, current_ns, state)
  };
  if slots.is_empty() {
    return;
  }

  let expr_ty = expr.ty.clone();
  let expr_loc = expr.location.clone();
  let TypedExprKind::CallDynamic { callee, args } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
  else {
    unreachable!();
  };
  let TypedExprKind::Lambda(mut f) = callee.kind else {
    unreachable!();
  };

  let mut new_params = Vec::new();
  let mut aliases: HashMap<LocalKey, ScalarAlias> = HashMap::new();
  for (param, slot_opt) in f.params.iter().zip(slots.iter()) {
    if let Some(slot) = slot_opt {
      new_params.extend(slot.field_params.iter().cloned());
      aliases.insert(
        (param.sym.clone(), param.idx),
        ScalarAlias {
          struct_def: slot.struct_def.clone(),
          struct_ty: param.ty.clone(),
          field_params: slot.field_params.clone(),
        },
      );
    } else {
      new_params.push(param.clone());
    }
  }

  rewrite_loop_body_sroa(&mut f.body, &slots, &mut aliases, state);
  f.params = new_params;

  // Expand initial loop arguments, binding pre-loop `let`s when needed to preserve
  // single-evaluation and exact left-to-right argument evaluation order.
  let mut pre_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
  let mut new_args: Vec<TypedExpr> = Vec::new();
  let needs_any_pre_let = args
    .iter()
    .zip(slots.iter())
    .any(|(a, s)| s.is_some() && !matches!(a.kind, TypedExprKind::Local { .. }));

  for (arg, slot_opt) in args.into_iter().zip(slots.iter()) {
    match slot_opt {
      None => {
        if needs_any_pre_let && !matches!(arg.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
          let tmp = state.fresh_param("arg", arg.ty.clone());
          new_args.push(make_local_expr(&tmp));
          pre_lets.push((tmp, arg));
        } else {
          new_args.push(arg);
        }
      }
      Some(slot) => match arg.kind {
        TypedExprKind::Local { .. } => {
          for fi in 0..slot.struct_def.fields.len() {
            new_args.push(make_struct_field_get(arg.clone(), &slot.struct_def, fi));
          }
        }
        TypedExprKind::StructConstruct { ref fields, .. } if struct_construct_matches_def(fields, &slot.struct_def.fields) => {
          let TypedExprKind::StructConstruct { fields, .. } = arg.kind else {
            unreachable!();
          };
          let mut ordered: Vec<Option<TypedExpr>> = vec![None; slot.struct_def.fields.len()];
          for (tag, val) in fields {
            let pos = slot.struct_def.fields.iter().position(|f| f == &tag).expect("matched");
            if matches!(val.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
              ordered[pos] = Some(val);
            } else {
              let tmp = state.fresh_param("initf", val.ty.clone());
              ordered[pos] = Some(make_local_expr(&tmp));
              pre_lets.push((tmp, val));
            }
          }
          for item in ordered {
            new_args.push(item.expect("all fields populated"));
          }
        }
        _ => {
          let tmp = state.fresh_param("sinit", arg.ty.clone());
          let tmp_local = make_local_expr(&tmp);
          pre_lets.push((tmp, arg));
          for fi in 0..slot.struct_def.fields.len() {
            new_args.push(make_struct_field_get(tmp_local.clone(), &slot.struct_def, fi));
          }
        }
      },
    }
  }

  let lambda_ty = typed_fn_type_annotation(&f);
  let mut out = TypedExpr {
    ty: expr_ty.clone(),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr {
        ty: lambda_ty,
        kind: TypedExprKind::Lambda(f),
        location: callee.location,
      }),
      args: new_args,
    },
    location: expr_loc.clone(),
  };

  for (binding, init) in pre_lets.into_iter().rev() {
    out = TypedExpr {
      ty: expr_ty.clone(),
      kind: TypedExprKind::Let {
        binding,
        init: Box::new(init),
        body: vec![out],
      },
      location: expr_loc.clone(),
    };
  }
  *expr = out;
}

fn try_sroa_top_level_fn(f: &mut TypedFn, current_ns: &Arc<str>, state: &mut OptState) {
  let slots = analyze_sroa_slots(f, current_ns, state);
  if slots.is_empty() {
    return;
  }

  let mut new_params = Vec::new();
  let mut init_args = Vec::new();
  let mut aliases: HashMap<LocalKey, ScalarAlias> = HashMap::new();

  for (param, slot_opt) in f.params.iter().zip(slots.iter()) {
    if let Some(slot) = slot_opt {
      let param_local = make_local_expr(param);
      for fi in 0..slot.struct_def.fields.len() {
        init_args.push(make_struct_field_get(param_local.clone(), &slot.struct_def, fi));
      }
      new_params.extend(slot.field_params.iter().cloned());
      aliases.insert(
        (param.sym.clone(), param.idx),
        ScalarAlias {
          struct_def: slot.struct_def.clone(),
          struct_ty: param.ty.clone(),
          field_params: slot.field_params.clone(),
        },
      );
    } else {
      let inner_param = TypedParam {
        sym: Arc::from(format!("{}_sroa_p{}", param.sym, state.sroa_counter)),
        idx: state.fresh_idx(),
        ty: param.ty.clone(),
      };
      state.sroa_counter += 1;
      init_args.push(make_local_expr(param));
      new_params.push(inner_param);
    }
  }

  let mut inner_body = std::mem::take(&mut f.body);
  // Rename non-SROA params inside inner_body to their fresh inner_param names so they don't
  // collide with the outer function's params.
  let mut rename_map: HashMap<LocalKey, LocalKey> = HashMap::new();
  let mut new_param_cursor = 0;
  for (param, slot_opt) in f.params.iter().zip(slots.iter()) {
    if let Some(slot) = slot_opt {
      new_param_cursor += slot.field_params.len();
    } else {
      let inner_p = &new_params[new_param_cursor];
      rename_map.insert((param.sym.clone(), param.idx), (inner_p.sym.clone(), inner_p.idx));
      new_param_cursor += 1;
    }
  }
  if !rename_map.is_empty() {
    for item in &mut inner_body {
      rename_locals_simple(item, &rename_map);
    }
  }

  rewrite_loop_body_sroa(&mut inner_body, &slots, &mut aliases, state);

  let inner_fn = TypedFn {
    params: new_params,
    rest_param: None,
    return_ty: f.return_ty.clone(),
    body: inner_body,
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let inner_fn_ty = typed_fn_type_annotation(&inner_fn);
  let call_expr = TypedExpr {
    ty: f.return_ty.clone(),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr {
        ty: inner_fn_ty,
        kind: TypedExprKind::Lambda(inner_fn),
        location: None,
      }),
      args: init_args,
    },
    location: None,
  };
  f.body = vec![call_expr];
}

fn rename_locals_simple(expr: &mut TypedExpr, map: &HashMap<LocalKey, LocalKey>) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some((ns, ni)) = map.get(&(sym.clone(), *idx)) {
        *sym = ns.clone();
        *idx = *ni;
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      rename_locals_simple(init, map);
      if !map.contains_key(&(binding.sym.clone(), binding.idx)) {
        for item in body {
          rename_locals_simple(item, map);
        }
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rename_locals_simple(scrutinee, map);
      for arm in arms {
        let mut sub = map.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            sub.remove(&(b.sym.clone(), b.idx));
          }
        }
        rename_locals_simple(&mut arm.body, &sub);
      }
    }
    TypedExprKind::Lambda(f) => {
      let mut sub = map.clone();
      for p in f.params.iter().chain(f.rest_param.iter()) {
        sub.remove(&(p.sym.clone(), p.idx));
      }
      for item in &mut f.body {
        rename_locals_simple(item, &sub);
      }
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rename_locals_simple(cond, map);
      rename_locals_simple(then_branch, map);
      rename_locals_simple(else_branch, map);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for item in xs {
        rename_locals_simple(item, map);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rename_locals_simple(callee, map);
      for arg in args {
        rename_locals_simple(arg, map);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rename_locals_simple(receiver, map);
      for arg in args {
        rename_locals_simple(arg, map);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rename_locals_simple(trait_ref, map);
      rename_locals_simple(receiver, map);
      for arg in args {
        rename_locals_simple(arg, map);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rename_locals_simple(v, map);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      rename_locals_simple(target, map);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      rename_locals_simple(target, map);
      for u in updates {
        rename_locals_simple(&mut u.value, map);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rename_locals_simple(k, map);
        rename_locals_simple(v, map);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      rename_locals_simple(target, map);
      rename_locals_simple(value, map);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| rename_locals_simple(child, map));
    }
  }
}

fn rewrite_loop_body_sroa(
  body: &mut [TypedExpr],
  slots: &[Option<SroaSlotInfo>],
  aliases: &mut HashMap<LocalKey, ScalarAlias>,
  state: &mut OptState,
) {
  let Some((last, prefix)) = body.split_last_mut() else {
    return;
  };
  for item in prefix {
    rewrite_expr_sroa(item, aliases);
  }
  rewrite_tail_sroa(last, slots, aliases, state);
}

fn rewrite_tail_sroa(
  expr: &mut TypedExpr,
  slots: &[Option<SroaSlotInfo>],
  aliases: &mut HashMap<LocalKey, ScalarAlias>,
  state: &mut OptState,
) {
  match &mut expr.kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rewrite_expr_sroa(cond, aliases);
      rewrite_tail_sroa(then_branch, slots, aliases, state);
      rewrite_tail_sroa(else_branch, slots, aliases, state);
    }
    TypedExprKind::Do(items) => {
      rewrite_loop_body_sroa(items, slots, aliases, state);
    }
    TypedExprKind::Let { .. } => {
      // Check if this `let` binds a struct constructed/updated from an aliased struct
      // (e.g. `let ((p2 (step-particle p i))) (recur (+ i 1) p2)`).
      let matching_slot = if let TypedExprKind::Let { binding, init, body } = &expr.kind {
        slots.iter().flatten().find_map(|slot| {
          if binding.sym.as_ref() != "_"
            && !exprs_mutate_local(body, binding)
            && expr_matches_scalarizable_struct_init(init, &slot.struct_def, aliases)
          {
            Some((slot.struct_def.clone(), slot.orig_param.ty.clone()))
          } else {
            None
          }
        })
      } else {
        None
      };

      if let Some((sd, struct_ty)) = matching_slot {
        let expr_ty = expr.ty.clone();
        let expr_loc = expr.location.clone();
        let TypedExprKind::Let { binding, init, mut body } =
          std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!();
        };

        let mut prefix_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
        let mut prefix_effects: Vec<TypedExpr> = Vec::new();
        let field_exprs = decompose_struct_expr(*init, &sd, aliases, &mut prefix_lets, &mut prefix_effects, state);

        let sroa_id = state.sroa_counter;
        state.sroa_counter += 1;
        let mut bound_field_params = Vec::with_capacity(sd.fields.len());
        for (fi, (f_expr, (f_tag, f_ty))) in field_exprs.into_iter().zip(sd.fields.iter().zip(sd.field_types.iter())).enumerate() {
          let fp = TypedParam {
            sym: Arc::from(format!("{}_sroa{sroa_id}_{fi}_{}", binding.sym, f_tag.ref_str())),
            idx: state.fresh_idx(),
            ty: f_ty.clone(),
          };
          prefix_lets.push((fp.clone(), f_expr));
          bound_field_params.push(fp);
        }

        let key = (binding.sym.clone(), binding.idx);
        let prev_alias = aliases.insert(
          key.clone(),
          ScalarAlias {
            struct_def: sd,
            struct_ty,
            field_params: bound_field_params,
          },
        );
        rewrite_loop_body_sroa(&mut body, slots, aliases, state);
        if let Some(prev) = prev_alias {
          aliases.insert(key, prev);
        } else {
          aliases.remove(&key);
        }

        let mut out = if body.len() == 1 {
          body.into_iter().next().expect("single")
        } else {
          TypedExpr {
            ty: expr_ty.clone(),
            kind: TypedExprKind::Do(body),
            location: expr_loc.clone(),
          }
        };
        if !prefix_effects.is_empty() {
          prefix_effects.push(out);
          out = TypedExpr {
            ty: expr_ty.clone(),
            kind: TypedExprKind::Do(prefix_effects),
            location: expr_loc.clone(),
          };
        }
        for (b, init_e) in prefix_lets.into_iter().rev() {
          out = TypedExpr {
            ty: expr_ty.clone(),
            kind: TypedExprKind::Let {
              binding: b,
              init: Box::new(init_e),
              body: vec![out],
            },
            location: expr_loc.clone(),
          };
        }
        *expr = out;
        return;
      }

      let TypedExprKind::Let { binding, init, body } = &mut expr.kind else {
        unreachable!();
      };
      rewrite_expr_sroa(init, aliases);
      let key = (binding.sym.clone(), binding.idx);
      let shadowed = aliases.remove(&key);
      rewrite_loop_body_sroa(body, slots, aliases, state);
      if let Some(prev) = shadowed {
        aliases.insert(key, prev);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rewrite_expr_sroa(scrutinee, aliases);
      for arm in arms {
        let mut shadowed = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.sym.clone(), b.idx);
            if let Some(prev) = aliases.remove(&key) {
              shadowed.push((key, prev));
            }
          }
        }
        rewrite_tail_sroa(&mut arm.body, slots, aliases, state);
        for (key, prev) in shadowed {
          aliases.insert(key, prev);
        }
      }
    }
    TypedExprKind::Recur(_) => {
      rewrite_recur_sroa(expr, slots, aliases, state);
    }
    _ => {
      rewrite_expr_sroa(expr, aliases);
    }
  }
}

fn expr_matches_scalarizable_struct_init(expr: &TypedExpr, sd: &CalcitStructDef, aliases: &HashMap<LocalKey, ScalarAlias>) -> bool {
  match &expr.kind {
    TypedExprKind::StructConstruct { fields, .. } => struct_construct_matches_def(fields, &sd.fields),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      updates.iter().all(|u| sd.fields.iter().any(|f| f == &u.field))
        && (matches!(&target.kind, TypedExprKind::Local { sym, idx } if aliases.get(&(sym.clone(), *idx)).is_some_and(|a| a.struct_def.fields == sd.fields))
          || expr_matches_scalarizable_struct_init(target, sd, aliases))
    }
    TypedExprKind::Let { body, .. } | TypedExprKind::Do(body) => body
      .last()
      .is_some_and(|last| expr_matches_scalarizable_struct_init(last, sd, aliases)),
    _ => false,
  }
}

fn rewrite_recur_sroa(
  expr: &mut TypedExpr,
  slots: &[Option<SroaSlotInfo>],
  aliases: &mut HashMap<LocalKey, ScalarAlias>,
  state: &mut OptState,
) {
  let expr_ty = expr.ty.clone();
  let expr_loc = expr.location.clone();
  let TypedExprKind::Recur(args) = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
    unreachable!();
  };

  // If an SROA slot arg is an `If`, push `Recur` into both branches so neither branch allocates
  // a temporary struct object.
  if let Some(if_pos) = args
    .iter()
    .enumerate()
    .position(|(i, a)| slots.get(i).and_then(Option::as_ref).is_some() && matches!(a.kind, TypedExprKind::If { .. }))
  {
    let after_small = args[if_pos + 1..].iter().all(|a| count_compound_nodes(a) <= 4);
    if after_small {
      let mut pre_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
      let mut prefix_args: Vec<TypedExpr> = Vec::with_capacity(if_pos);
      let mut iter = args.into_iter();
      for _ in 0..if_pos {
        let a = iter.next().expect("prefix arg");
        if matches!(a.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
          prefix_args.push(a);
        } else {
          let tmp = state.fresh_param("rarg", a.ty.clone());
          prefix_args.push(make_local_expr(&tmp));
          pre_lets.push((tmp, a));
        }
      }
      let if_arg = iter.next().expect("if arg");
      let suffix_args: Vec<TypedExpr> = iter.collect();
      let TypedExprKind::If {
        mut cond,
        then_branch,
        else_branch,
      } = if_arg.kind
      else {
        unreachable!();
      };
      rewrite_expr_sroa(&mut cond, aliases);

      let mut then_args = prefix_args.clone();
      then_args.push(*then_branch);
      then_args.extend(suffix_args.clone());
      let mut then_recur = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Recur(then_args),
        location: expr_loc.clone(),
      };
      rewrite_recur_sroa(&mut then_recur, slots, aliases, state);

      let mut else_args = prefix_args;
      else_args.push(*else_branch);
      else_args.extend(suffix_args);
      let mut else_recur = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Recur(else_args),
        location: expr_loc.clone(),
      };
      rewrite_recur_sroa(&mut else_recur, slots, aliases, state);

      let mut out = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::If {
          cond,
          then_branch: Box::new(then_recur),
          else_branch: Box::new(else_recur),
        },
        location: expr_loc.clone(),
      };
      for (b, mut init_e) in pre_lets.into_iter().rev() {
        rewrite_expr_sroa(&mut init_e, aliases);
        out = TypedExpr {
          ty: expr_ty.clone(),
          kind: TypedExprKind::Let {
            binding: b,
            init: Box::new(init_e),
            body: vec![out],
          },
          location: expr_loc.clone(),
        };
      }
      *expr = out;
      return;
    }
  }

  let mut pre_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
  let mut pre_effects: Vec<TypedExpr> = Vec::new();
  let mut new_args: Vec<TypedExpr> = Vec::new();

  // If any SROA slot needs to hoist `Let`/`Do` statements before `Recur`, bind earlier
  // non-trivial arguments into temps first so left-to-right evaluation order is preserved.
  let has_complex_sroa_arg = args
    .iter()
    .enumerate()
    .any(|(i, a)| slots.get(i).and_then(Option::as_ref).is_some() && !matches!(a.kind, TypedExprKind::Local { .. }));

  for (idx, mut arg) in args.into_iter().enumerate() {
    match slots.get(idx).and_then(Option::as_ref) {
      None => {
        rewrite_expr_sroa(&mut arg, aliases);
        if has_complex_sroa_arg && !matches!(arg.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
          let tmp = state.fresh_param("rarg", arg.ty.clone());
          new_args.push(make_local_expr(&tmp));
          pre_lets.push((tmp, arg));
        } else {
          new_args.push(arg);
        }
      }
      Some(slot) => {
        let field_exprs = decompose_struct_expr(arg, &slot.struct_def, aliases, &mut pre_lets, &mut pre_effects, state);
        new_args.extend(field_exprs);
      }
    }
  }

  let mut out = TypedExpr {
    ty: expr_ty.clone(),
    kind: TypedExprKind::Recur(new_args),
    location: expr_loc.clone(),
  };
  if !pre_effects.is_empty() {
    pre_effects.push(out);
    out = TypedExpr {
      ty: expr_ty.clone(),
      kind: TypedExprKind::Do(pre_effects),
      location: expr_loc.clone(),
    };
  }
  for (binding, init) in pre_lets.into_iter().rev() {
    out = TypedExpr {
      ty: expr_ty.clone(),
      kind: TypedExprKind::Let {
        binding,
        init: Box::new(init),
        body: vec![out],
      },
      location: expr_loc.clone(),
    };
  }
  *expr = out;
}

/// Decompose a struct-producing expression into `sd.fields.len()` scalar field expressions,
/// hoisting any `Let` / `Do` wrappers into `pre_lets` / `pre_effects` and rewriting all
/// nested field reads via `aliases`.
fn decompose_struct_expr(
  mut expr: TypedExpr,
  sd: &CalcitStructDef,
  aliases: &mut HashMap<LocalKey, ScalarAlias>,
  pre_lets: &mut Vec<(TypedParam, TypedExpr)>,
  pre_effects: &mut Vec<TypedExpr>,
  state: &mut OptState,
) -> Vec<TypedExpr> {
  match expr.kind {
    TypedExprKind::Local { ref sym, ref idx } => {
      if let Some(alias) = aliases.get(&(sym.clone(), *idx))
        && alias.struct_def.fields == sd.fields
      {
        return alias.field_params.iter().map(make_local_expr).collect();
      }
      (0..sd.fields.len()).map(|fi| make_struct_field_get(expr.clone(), sd, fi)).collect()
    }
    TypedExprKind::Let { binding, mut init, body } => {
      rewrite_expr_sroa(&mut init, aliases);
      pre_lets.push((binding.clone(), *init));
      let key = (binding.sym.clone(), binding.idx);
      let shadowed = aliases.remove(&key);
      let Some((last, prefix)) = body.split_last() else {
        if let Some(prev) = shadowed {
          aliases.insert(key, prev);
        }
        return Vec::new();
      };
      for p in prefix {
        let mut pe = p.clone();
        rewrite_expr_sroa(&mut pe, aliases);
        pre_effects.push(pe);
      }
      let result = decompose_struct_expr(last.clone(), sd, aliases, pre_lets, pre_effects, state);
      if let Some(prev) = shadowed {
        aliases.insert(key, prev);
      }
      result
    }
    TypedExprKind::Do(mut items) => {
      let Some(last) = items.pop() else {
        return Vec::new();
      };
      for mut p in items {
        rewrite_expr_sroa(&mut p, aliases);
        pre_effects.push(p);
      }
      decompose_struct_expr(last, sd, aliases, pre_lets, pre_effects, state)
    }
    TypedExprKind::StructConstruct { fields, .. } if struct_construct_matches_def(&fields, &sd.fields) => {
      let in_decl_order = fields.iter().enumerate().all(|(i, (tag, _))| sd.fields.get(i) == Some(tag));
      let mut ordered: Vec<Option<TypedExpr>> = vec![None; sd.fields.len()];
      for (tag, mut val) in fields {
        rewrite_expr_sroa(&mut val, aliases);
        let pos = sd.fields.iter().position(|f| f == &tag).expect("matched");
        if in_decl_order || matches!(val.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
          ordered[pos] = Some(val);
        } else {
          let tmp = state.fresh_param("sf", val.ty.clone());
          ordered[pos] = Some(make_local_expr(&tmp));
          pre_lets.push((tmp, val));
        }
      }
      ordered.into_iter().map(|e| e.expect("all fields")).collect()
    }
    TypedExprKind::StructFieldUpdate { target, updates } if updates.iter().all(|u| sd.fields.iter().any(|f| f == &u.field)) => {
      let mut base_fields = decompose_struct_expr(*target, sd, aliases, pre_lets, pre_effects, state);
      let need_temps = updates.len() > 1;
      for TypedStructFieldUpdate { field, mut value, .. } in updates {
        rewrite_expr_sroa(&mut value, aliases);
        let pos = sd.fields.iter().position(|f| f == &field).expect("matched");
        if need_temps && !matches!(value.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. }) {
          let tmp = state.fresh_param("su", value.ty.clone());
          base_fields[pos] = make_local_expr(&tmp);
          pre_lets.push((tmp, value));
        } else {
          base_fields[pos] = value;
        }
      }
      base_fields
    }
    _ => {
      rewrite_expr_sroa(&mut expr, aliases);
      let tmp = state.fresh_param("stmp", expr.ty.clone());
      let tmp_local = make_local_expr(&tmp);
      pre_lets.push((tmp, expr));
      (0..sd.fields.len())
        .map(|fi| make_struct_field_get(tmp_local.clone(), sd, fi))
        .collect()
    }
  }
}

/// Rewrite non-tail expressions inside a scalarized loop body:
/// - `StructFieldGet { target: Local(v), field }` -> `Local(scalar_field_param)`
/// - Any remaining `Local(v)` (e.g. on loop exit) -> materialized `StructConstruct`!
fn rewrite_expr_sroa(expr: &mut TypedExpr, aliases: &mut HashMap<LocalKey, ScalarAlias>) {
  // Fast path: field read of a scalarized struct local.
  if let TypedExprKind::StructFieldGet { target, field, .. } = &expr.kind
    && let TypedExprKind::Local { sym, idx } = &target.kind
    && let Some(alias) = aliases.get(&(sym.clone(), *idx))
    && let Some(pos) = alias.struct_def.fields.iter().position(|f| f == field)
  {
    let fp = &alias.field_params[pos];
    expr.kind = TypedExprKind::Local {
      sym: fp.sym.clone(),
      idx: fp.idx,
    };
    return;
  }

  // Remaining `Local(v)` in an aliased slot: materialize the `{ __struct: ... }` object.
  if let TypedExprKind::Local { sym, idx } = &expr.kind
    && let Some(alias) = aliases.get(&(sym.clone(), *idx))
  {
    *expr = make_struct_construct_from_params(&alias.struct_def, &alias.struct_ty, &alias.field_params, expr.location.clone());
    return;
  }

  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      rewrite_expr_sroa(init, aliases);
      let key = (binding.sym.clone(), binding.idx);
      let shadowed = aliases.remove(&key);
      for item in body {
        rewrite_expr_sroa(item, aliases);
      }
      if let Some(prev) = shadowed {
        aliases.insert(key, prev);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rewrite_expr_sroa(scrutinee, aliases);
      for arm in arms {
        let mut shadowed = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.sym.clone(), b.idx);
            if let Some(prev) = aliases.remove(&key) {
              shadowed.push((key, prev));
            }
          }
        }
        rewrite_expr_sroa(&mut arm.body, aliases);
        for (key, prev) in shadowed {
          aliases.insert(key, prev);
        }
      }
    }
    TypedExprKind::Lambda(f) => {
      let mut shadowed = Vec::new();
      for p in f.params.iter().chain(f.rest_param.iter()) {
        let key = (p.sym.clone(), p.idx);
        if let Some(prev) = aliases.remove(&key) {
          shadowed.push((key, prev));
        }
      }
      for item in &mut f.body {
        rewrite_expr_sroa(item, aliases);
      }
      for (key, prev) in shadowed {
        aliases.insert(key, prev);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rewrite_expr_sroa(cond, aliases);
      rewrite_expr_sroa(then_branch, aliases);
      rewrite_expr_sroa(else_branch, aliases);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for item in xs {
        rewrite_expr_sroa(item, aliases);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rewrite_expr_sroa(callee, aliases);
      for arg in args {
        rewrite_expr_sroa(arg, aliases);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rewrite_expr_sroa(receiver, aliases);
      for arg in args {
        rewrite_expr_sroa(arg, aliases);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rewrite_expr_sroa(trait_ref, aliases);
      rewrite_expr_sroa(receiver, aliases);
      for arg in args {
        rewrite_expr_sroa(arg, aliases);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rewrite_expr_sroa(v, aliases);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      rewrite_expr_sroa(target, aliases);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      rewrite_expr_sroa(target, aliases);
      for u in updates {
        rewrite_expr_sroa(&mut u.value, aliases);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rewrite_expr_sroa(k, aliases);
        rewrite_expr_sroa(v, aliases);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      rewrite_expr_sroa(target, aliases);
      rewrite_expr_sroa(value, aliases);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| rewrite_expr_sroa(child, aliases));
    }
  }
}
