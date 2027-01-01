//! Pre-Perceus struct field projection hoisting for [`TypedProgram`].
//!
//! When an immutable nominal `Struct` local (e.g. `LruCache`) is only accessed via
//! `StructFieldGet` projections in a scope `S` — even across calls, `let` bindings,
//! branches, or nested `loop` `Lambda`s — hoisting all distinct projected fields to
//! leading `Let` bindings at the top of `S` ends the struct's lifetime immediately
//! before any downstream `assoc`/`dissoc` or loop body runs. Perceus then inserts
//! `Drop` / `DropReuse` on the struct container right after the projections, dropping
//! inner collection field refcounts back to `rc == 1` and unlocking in-place reuse.

use super::*;

// Disjoint from `inline.rs` (40_000..53_500), `core_intrinsics.rs` (54_000..55_900),
// `loop_sroa.rs` (56_000..57_xxx), `monomorphize.rs` (59_500..59_600), and `variadic.rs` (60_000+).
const FIELD_HOIST_SYNTH_IDX_START: u16 = 58_000;
const FIELD_HOIST_SYNTH_IDX_LIMIT: u16 = 59_499;

type LocalKey = (u16, Arc<str>);
type StructLocalEntry = Option<(Arc<CalcitTypeAnnotation>, CalcitStructDef)>;
type StructLocalEnv = BTreeMap<LocalKey, Vec<StructLocalEntry>>;

pub(super) fn hoist_struct_field_projections_in_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut synth_idx = FIELD_HOIST_SYNTH_IDX_START;
      let mut struct_env = StructLocalEnv::new();
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          push_fn_params(&mut struct_env, tf);
          hoist_in_block(&mut tf.body, &mut struct_env, &mut synth_idx);
          pop_fn_params(&mut struct_env, tf);
        }
        TypedDefKind::GlobalRef { init, .. } => {
          hoist_in_expr_children(init, &mut struct_env, &mut synth_idx);
        }
        TypedDefKind::Const(init) => {
          hoist_in_expr_children(init, &mut struct_env, &mut synth_idx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            hoist_in_expr_children(m_expr, &mut struct_env, &mut synth_idx);
          }
        }
        _ => {}
      }
    }
  }
}

fn is_cow_collection_ty(ty: &CalcitTypeAnnotation) -> bool {
  matches!(
    ty,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::BufList(_)
  )
}

fn struct_has_cow_collection_field(sdef: &CalcitStructDef, struct_ty: &CalcitTypeAnnotation) -> bool {
  if sdef.field_types.iter().any(|ft| is_cow_collection_ty(ft.as_ref())) {
    return true;
  }
  if let CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) = struct_ty
    && args.iter().any(|a| is_cow_collection_ty(a.as_ref()))
  {
    return true;
  }
  false
}

fn resolve_nominal_struct_ty(ty: &CalcitTypeAnnotation) -> Option<CalcitStructDef> {
  if matches!(ty, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeSlot(_)) {
    return None;
  }
  let sdef = ty.resolve_to_struct()?;
  struct_has_cow_collection_field(&sdef, ty).then_some(sdef)
}

fn push_param(env: &mut StructLocalEnv, param: &TypedParam) {
  let key = (param.idx, param.sym.clone());
  let entry = resolve_nominal_struct_ty(param.ty.as_ref()).map(|sdef| (param.ty.clone(), sdef));
  env.entry(key).or_default().push(entry);
}

fn pop_param(env: &mut StructLocalEnv, param: &TypedParam) {
  let key = (param.idx, param.sym.clone());
  if let Some(stack) = env.get_mut(&key) {
    stack.pop();
    if stack.is_empty() {
      env.remove(&key);
    }
  }
}

fn push_fn_params(env: &mut StructLocalEnv, tf: &TypedFn) {
  for p in &tf.params {
    push_param(env, p);
  }
  if let Some(rp) = &tf.rest_param {
    push_param(env, rp);
  }
}

fn pop_fn_params(env: &mut StructLocalEnv, tf: &TypedFn) {
  if let Some(rp) = &tf.rest_param {
    pop_param(env, rp);
  }
  for p in tf.params.iter().rev() {
    pop_param(env, p);
  }
}

fn live_struct_locals(env: &StructLocalEnv) -> Vec<(LocalKey, Arc<CalcitTypeAnnotation>, CalcitStructDef)> {
  let mut out = Vec::new();
  for (key, stack) in env {
    if let Some(Some((ty, sdef))) = stack.last() {
      out.push((key.clone(), ty.clone(), sdef.clone()));
    }
  }
  out
}

fn is_matching_local(expr: &TypedExpr, target: &LocalKey) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
}

struct ProjectedField {
  field: EdnTag,
  field_index: Option<usize>,
  resolved_index: usize,
  field_ty: Arc<CalcitTypeAnnotation>,
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
  first_seen: usize,
}

fn is_cow_mutating_proc(proc: CalcitProc) -> bool {
  matches!(
    proc,
    CalcitProc::NativeMapAssoc
      | CalcitProc::NativeMapDissoc
      | CalcitProc::NativeMerge
      | CalcitProc::NativeListAssoc
      | CalcitProc::NativeListAppend
      | CalcitProc::NativeListPrepend
      | CalcitProc::Append
      | CalcitProc::Prepend
      | CalcitProc::Butlast
      | CalcitProc::NativeListAssocBefore
      | CalcitProc::NativeListAssocAfter
      | CalcitProc::NativeListDissoc
      | CalcitProc::NativeListRest
      | CalcitProc::NativeListButlast
      | CalcitProc::NativeListSlice
      | CalcitProc::NativeListReverse
      | CalcitProc::NativeListConcat
      | CalcitProc::NativeInclude
      | CalcitProc::NativeExclude
      | CalcitProc::NativeDifference
      | CalcitProc::NativeUnion
      | CalcitProc::NativeSetIntersection
  )
}

struct ScanState<'a> {
  target: &'a LocalKey,
  struct_def: &'a CalcitStructDef,
  invalid: bool,
  total_projections: usize,
  single_at_immediate_top: bool,
  seen_non_trivial_before: bool,
  seen_cow_mutation: bool,
  seen_cow_mutation_before_projection: bool,
  lambda_depth: usize,
  projected_inside_lambda: bool,
  control_depth: usize,
  fields: HashMap<EdnTag, ProjectedField>,
  next_order: usize,
}

impl<'a> ScanState<'a> {
  fn new(target: &'a LocalKey, struct_def: &'a CalcitStructDef) -> Self {
    Self {
      target,
      struct_def,
      invalid: false,
      total_projections: 0,
      single_at_immediate_top: false,
      seen_non_trivial_before: false,
      seen_cow_mutation: false,
      seen_cow_mutation_before_projection: false,
      lambda_depth: 0,
      projected_inside_lambda: false,
      control_depth: 0,
      fields: HashMap::new(),
      next_order: 0,
    }
  }

  fn scan_block(&mut self, block: &[TypedExpr]) {
    for expr in block {
      if self.invalid {
        return;
      }
      self.scan_expr(expr);
    }
  }

  fn scan_expr(&mut self, expr: &TypedExpr) {
    if self.invalid {
      return;
    }
    match &expr.kind {
      TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
      TypedExprKind::Local { sym, idx } => {
        if *idx == self.target.0 && *sym == self.target.1 {
          self.invalid = true;
        }
      }
      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        if is_matching_local(target, self.target) {
          let resolved_index = field_index
            .filter(|&i| i < self.struct_def.fields.len())
            .or_else(|| self.struct_def.fields.iter().position(|f| f == field));
          let Some(resolved_index) = resolved_index else {
            self.invalid = true;
            return;
          };
          self.total_projections += 1;
          if self.lambda_depth > 0 {
            self.projected_inside_lambda = true;
          }
          if self.seen_cow_mutation {
            self.seen_cow_mutation_before_projection = true;
          }
          if self.total_projections == 1 {
            self.single_at_immediate_top = self.control_depth == 0 && !self.seen_non_trivial_before;
          } else {
            self.single_at_immediate_top = false;
          }
          if let Some(existing) = self.fields.get_mut(field) {
            if matches!(existing.field_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
              && !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
            {
              existing.field_ty = expr.ty.clone();
            }
          } else {
            let order = self.next_order;
            self.next_order += 1;
            self.fields.insert(
              field.clone(),
              ProjectedField {
                field: field.clone(),
                field_index: (*field_index).or(Some(resolved_index)),
                resolved_index,
                field_ty: expr.ty.clone(),
                location: expr.location.clone(),
                first_seen: order,
              },
            );
          }
          self.seen_non_trivial_before = true;
        } else {
          self.scan_expr(target);
          self.seen_non_trivial_before = true;
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        self.scan_expr(init);
        self.seen_non_trivial_before = true;
        if !(binding.idx == self.target.0 && binding.sym == self.target.1) {
          self.control_depth += 1;
          self.scan_block(body);
          self.control_depth -= 1;
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.scan_expr(cond);
        self.seen_non_trivial_before = true;
        self.control_depth += 1;
        self.scan_expr(then_branch);
        self.scan_expr(else_branch);
        self.control_depth -= 1;
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.scan_expr(scrutinee);
        self.seen_non_trivial_before = true;
        self.control_depth += 1;
        for arm in arms {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == self.target.0 && b.sym == self.target.1),
            TypedMatchPattern::Wildcard => false,
          };
          if !shadowed {
            self.scan_expr(&arm.body);
          }
        }
        self.control_depth -= 1;
      }
      TypedExprKind::Lambda(lfn) => {
        self.seen_non_trivial_before = true;
        let shadowed = lfn.params.iter().any(|p| p.idx == self.target.0 && p.sym == self.target.1)
          || lfn
            .rest_param
            .as_ref()
            .is_some_and(|p| p.idx == self.target.0 && p.sym == self.target.1);
        if !shadowed {
          self.control_depth += 1;
          self.lambda_depth += 1;
          self.scan_block(&lfn.body);
          self.lambda_depth -= 1;
          self.control_depth -= 1;
        }
      }
      TypedExprKind::Do(xs) => {
        self.scan_block(xs);
      }
      TypedExprKind::CallProc { proc, args } => {
        for x in args {
          self.scan_expr(x);
        }
        if is_cow_mutating_proc(*proc) {
          self.seen_cow_mutation = true;
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::Recur(xs)
      | TypedExprKind::CallDirect { args: xs, .. }
      | TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          self.scan_expr(x);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::CallDynamic { callee, args } => {
        self.scan_expr(callee);
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        self.scan_expr(receiver);
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        self.scan_expr(trait_ref);
        self.scan_expr(receiver);
        for a in args {
          self.scan_expr(a);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          self.scan_expr(v);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::StructFieldUpdate { target, updates } => {
        self.scan_expr(target);
        for u in updates {
          self.scan_expr(&u.value);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::TupleNth { tuple: inner, .. }
      | TypedExprKind::DynBox { value: inner, .. }
      | TypedExprKind::AnyBox { value: inner, .. }
      | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
        self.scan_expr(inner);
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          self.scan_expr(k);
          self.scan_expr(v);
        }
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::ResetRef { target, value } => {
        self.scan_expr(target);
        self.scan_expr(value);
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::JsHostBoundary(op) => {
        op.for_each_child(|c| self.scan_expr(c));
        self.seen_non_trivial_before = true;
      }
      TypedExprKind::Opaque(_) => {
        self.invalid = true;
      }
    }
  }
}

fn expr_mentions_free_local(expr: &TypedExpr, target: &LocalKey) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Local { sym, idx } => *idx == target.0 && *sym == target.1,
    TypedExprKind::Opaque(_) => true,
    TypedExprKind::Let { binding, init, body } => {
      expr_mentions_free_local(init, target)
        || (!(binding.idx == target.0 && binding.sym == target.1) && block_mentions_free_local(body, target))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_mentions_free_local(cond, target)
        || expr_mentions_free_local(then_branch, target)
        || expr_mentions_free_local(else_branch, target)
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_free_local(scrutinee, target)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_mentions_free_local(&arm.body, target)
        })
    }
    TypedExprKind::Lambda(lfn) => {
      let shadowed = lfn.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || lfn.rest_param.as_ref().is_some_and(|p| p.idx == target.0 && p.sym == target.1);
      !shadowed && block_mentions_free_local(&lfn.body, target)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_mentions_free_local(x, target)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_mentions_free_local(callee, target) || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_free_local(receiver, target) || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_free_local(trait_ref, target)
        || expr_mentions_free_local(receiver, target)
        || args.iter().any(|a| expr_mentions_free_local(a, target))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mentions_free_local(v, target)),
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => expr_mentions_free_local(inner, target),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expr_mentions_free_local(inner, target) || updates.iter().any(|u| expr_mentions_free_local(&u.value, target))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_free_local(k, target) || expr_mentions_free_local(v, target)),
    TypedExprKind::ResetRef { target: inner, value } => {
      expr_mentions_free_local(inner, target) || expr_mentions_free_local(value, target)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| {
        if expr_mentions_free_local(c, target) {
          found = true;
        }
      });
      found
    }
  }
}

fn block_mentions_free_local(block: &[TypedExpr], target: &LocalKey) -> bool {
  block.iter().any(|e| expr_mentions_free_local(e, target))
}

fn is_already_leading_projection_prefix(block: &[TypedExpr], target: &LocalKey) -> bool {
  let mut cur: &[TypedExpr] = block;
  let mut peeled = 0usize;
  while cur.len() == 1 {
    if let TypedExprKind::Let { binding, init, body } = &cur[0].kind
      && let TypedExprKind::StructFieldGet { target: get_target, .. } = &init.kind
      && is_matching_local(get_target, target)
    {
      peeled += 1;
      if binding.idx == target.0 && binding.sym == target.1 {
        return true;
      }
      cur = body.as_slice();
    } else {
      break;
    }
  }
  peeled > 0 && !block_mentions_free_local(cur, target)
}

fn rewrite_field_gets_in_block(block: &mut [TypedExpr], target: &LocalKey, replacements: &HashMap<EdnTag, LocalKey>) {
  for expr in block {
    rewrite_field_gets_in_expr(expr, target, replacements);
  }
}

fn rewrite_field_gets_in_expr(expr: &mut TypedExpr, target: &LocalKey, replacements: &HashMap<EdnTag, LocalKey>) {
  if let TypedExprKind::StructFieldGet {
    target: get_target, field, ..
  } = &expr.kind
    && is_matching_local(get_target, target)
    && let Some((fresh_idx, fresh_sym)) = replacements.get(field)
  {
    expr.kind = TypedExprKind::Local {
      sym: fresh_sym.clone(),
      idx: *fresh_idx,
    };
    return;
  }

  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      rewrite_field_gets_in_expr(init, target, replacements);
      if !(binding.idx == target.0 && binding.sym == target.1) {
        rewrite_field_gets_in_block(body, target, replacements);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      rewrite_field_gets_in_expr(cond, target, replacements);
      rewrite_field_gets_in_expr(then_branch, target, replacements);
      rewrite_field_gets_in_expr(else_branch, target, replacements);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      rewrite_field_gets_in_expr(scrutinee, target, replacements);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          rewrite_field_gets_in_expr(&mut arm.body, target, replacements);
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      let shadowed = lfn.params.iter().any(|p| p.idx == target.0 && p.sym == target.1)
        || lfn.rest_param.as_ref().is_some_and(|p| p.idx == target.0 && p.sym == target.1);
      if !shadowed {
        rewrite_field_gets_in_block(&mut lfn.body, target, replacements);
      }
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      rewrite_field_gets_in_block(xs, target, replacements);
    }
    TypedExprKind::CallDynamic { callee, args } => {
      rewrite_field_gets_in_expr(callee, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      rewrite_field_gets_in_expr(receiver, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      rewrite_field_gets_in_expr(trait_ref, target, replacements);
      rewrite_field_gets_in_expr(receiver, target, replacements);
      rewrite_field_gets_in_block(args, target, replacements);
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        rewrite_field_gets_in_expr(v, target, replacements);
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
      for u in updates {
        rewrite_field_gets_in_expr(&mut u.value, target, replacements);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        rewrite_field_gets_in_expr(k, target, replacements);
        rewrite_field_gets_in_expr(v, target, replacements);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      rewrite_field_gets_in_expr(inner, target, replacements);
      rewrite_field_gets_in_expr(value, target, replacements);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| rewrite_field_gets_in_expr(c, target, replacements));
    }
  }
}

fn try_hoist_candidates_in_slice(
  slice: &mut [TypedExpr],
  struct_env: &StructLocalEnv,
  synth_idx: &mut u16,
) -> Vec<(TypedParam, TypedExpr)> {
  let mut hoisted_bindings: Vec<(TypedParam, TypedExpr)> = Vec::new();
  let candidates = live_struct_locals(struct_env);

  for (local_key, local_ty, struct_def) in candidates {
    if is_already_leading_projection_prefix(slice, &local_key) {
      continue;
    }

    let mut scan = ScanState::new(&local_key, &struct_def);
    scan.scan_block(slice);

    if scan.invalid
      || scan.total_projections == 0
      || scan.single_at_immediate_top
      || (scan.total_projections == 1 && !scan.projected_inside_lambda && !scan.seen_cow_mutation_before_projection)
    {
      continue;
    }

    let mut fields: Vec<ProjectedField> = scan.fields.into_values().collect();
    fields.sort_by_key(|f| (f.resolved_index, f.first_seen));

    if usize::from(*synth_idx) + fields.len() > usize::from(FIELD_HOIST_SYNTH_IDX_LIMIT) {
      continue;
    }

    let mut replacements: HashMap<EdnTag, LocalKey> = HashMap::with_capacity(fields.len());
    for proj in fields {
      let idx = *synth_idx;
      *synth_idx += 1;
      let clean_field = proj.field.ref_str().trim_start_matches(':');
      let sym: Arc<str> = Arc::from(format!("__proj{idx}_{clean_field}"));
      let fresh = TypedParam {
        sym: sym.clone(),
        idx,
        ty: proj.field_ty.clone(),
      };
      let field_get = TypedExpr {
        ty: proj.field_ty,
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(TypedExpr {
            ty: local_ty.clone(),
            kind: TypedExprKind::Local {
              sym: local_key.1.clone(),
              idx: local_key.0,
            },
            location: proj.location.clone(),
          }),
          field: proj.field.clone(),
          field_index: proj.field_index,
        },
        location: proj.location,
      };
      replacements.insert(proj.field, (idx, sym));
      hoisted_bindings.push((fresh, field_get));
    }

    rewrite_field_gets_in_block(slice, &local_key, &replacements);
  }

  hoisted_bindings
}

fn hoist_in_block(block: &mut Vec<TypedExpr>, struct_env: &mut StructLocalEnv, synth_idx: &mut u16) {
  if block.is_empty() {
    return;
  }

  let hoisted_bindings = try_hoist_candidates_in_slice(block.as_mut_slice(), struct_env, synth_idx);

  for (param, _) in &hoisted_bindings {
    push_param(struct_env, param);
  }
  for expr in block.iter_mut() {
    hoist_in_expr_children(expr, struct_env, synth_idx);
  }
  for (param, _) in hoisted_bindings.iter().rev() {
    pop_param(struct_env, param);
  }

  if !hoisted_bindings.is_empty() {
    let block_ty = block
      .last()
      .map(|e| e.ty.clone())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
    let block_loc = block.first().and_then(|e| e.location.clone());
    let mut wrapped = std::mem::take(block);
    for (fresh, init) in hoisted_bindings.into_iter().rev() {
      wrapped = vec![TypedExpr {
        ty: block_ty.clone(),
        kind: TypedExprKind::Let {
          binding: fresh,
          init: Box::new(init),
          body: wrapped,
        },
        location: block_loc.clone(),
      }];
    }
    *block = wrapped;
  }
}

fn hoist_in_scope_expr(expr: &mut TypedExpr, struct_env: &mut StructLocalEnv, synth_idx: &mut u16) {
  let hoisted_bindings = try_hoist_candidates_in_slice(std::slice::from_mut(expr), struct_env, synth_idx);

  for (param, _) in &hoisted_bindings {
    push_param(struct_env, param);
  }
  hoist_in_expr_children(expr, struct_env, synth_idx);
  for (param, _) in hoisted_bindings.iter().rev() {
    pop_param(struct_env, param);
  }

  if !hoisted_bindings.is_empty() {
    let expr_ty = expr.ty.clone();
    let expr_loc = expr.location.clone();
    let mut wrapped = std::mem::replace(
      expr,
      TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: expr_loc.clone(),
      },
    );
    for (fresh, init) in hoisted_bindings.into_iter().rev() {
      wrapped = TypedExpr {
        ty: expr_ty.clone(),
        kind: TypedExprKind::Let {
          binding: fresh,
          init: Box::new(init),
          body: vec![wrapped],
        },
        location: expr_loc.clone(),
      };
    }
    *expr = wrapped;
  }
}

fn hoist_in_expr_children(expr: &mut TypedExpr, struct_env: &mut StructLocalEnv, synth_idx: &mut u16) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      hoist_in_expr_children(init, struct_env, synth_idx);
      push_param(struct_env, binding);
      hoist_in_block(body, struct_env, synth_idx);
      pop_param(struct_env, binding);
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      hoist_in_expr_children(cond, struct_env, synth_idx);
      hoist_in_scope_expr(then_branch, struct_env, synth_idx);
      hoist_in_scope_expr(else_branch, struct_env, synth_idx);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      hoist_in_expr_children(scrutinee, struct_env, synth_idx);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            push_param(struct_env, b);
          }
        }
        hoist_in_scope_expr(&mut arm.body, struct_env, synth_idx);
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings.iter().rev() {
            pop_param(struct_env, b);
          }
        }
      }
    }
    TypedExprKind::Lambda(lfn) => {
      push_fn_params(struct_env, lfn);
      hoist_in_block(&mut lfn.body, struct_env, synth_idx);
      pop_fn_params(struct_env, lfn);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        hoist_in_expr_children(x, struct_env, synth_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      hoist_in_expr_children(callee, struct_env, synth_idx);
      for a in args {
        hoist_in_expr_children(a, struct_env, synth_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      hoist_in_expr_children(receiver, struct_env, synth_idx);
      for a in args {
        hoist_in_expr_children(a, struct_env, synth_idx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      hoist_in_expr_children(trait_ref, struct_env, synth_idx);
      hoist_in_expr_children(receiver, struct_env, synth_idx);
      for a in args {
        hoist_in_expr_children(a, struct_env, synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        hoist_in_expr_children(v, struct_env, synth_idx);
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      hoist_in_expr_children(inner, struct_env, synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      hoist_in_expr_children(inner, struct_env, synth_idx);
      for u in updates {
        hoist_in_expr_children(&mut u.value, struct_env, synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        hoist_in_expr_children(k, struct_env, synth_idx);
        hoist_in_expr_children(v, struct_env, synth_idx);
      }
    }
    TypedExprKind::ResetRef { target: inner, value } => {
      hoist_in_expr_children(inner, struct_env, synth_idx);
      hoist_in_expr_children(value, struct_env, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| hoist_in_expr_children(c, struct_env, synth_idx));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::CalcitStructDef;
  use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, lower_perceus_program, verify_perceus_program};
  use calcit_core::typed_ir::{TypedDef, TypedEffects, TypedExportKind, TypedMatchArm, TypedModule};

  fn ty_num() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn ty_str() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::String)
  }

  fn ty_bool() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn ty_map(k: Arc<CalcitTypeAnnotation>, v: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Map(k, v))
  }

  fn make_lru_entry_struct() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("test.lru/LruEntry")),
      name: EdnTag::new("LruEntry"),
      fields: Arc::new(vec![EdnTag::new("tick"), EdnTag::new("value")]),
      declaration_fields: None,
      field_types: Arc::new(vec![ty_num(), ty_str()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn make_lru_cache_struct(entry_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("test.lru/LruCache")),
      name: EdnTag::new("LruCache"),
      fields: Arc::new(vec![
        EdnTag::new("capacity"),
        EdnTag::new("entries"),
        EdnTag::new("min-tick"),
        EdnTag::new("next-tick"),
        EdnTag::new("ticks"),
      ]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        ty_num(),
        ty_map(ty_str(), entry_ty),
        ty_num(),
        ty_num(),
        ty_map(ty_num(), ty_str()),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn ty_option(inner_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![inner_ty]),
    ))
  }

  fn local_expr(sym: &str, idx: u16, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::Local { sym: Arc::from(sym), idx },
      location: None,
    }
  }

  fn field_get(target: TypedExpr, field: &str, field_index: usize, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::StructFieldGet {
        target: Box::new(target),
        field: EdnTag::new(field),
        field_index: Some(field_index),
      },
      location: None,
    }
  }

  fn proc_call(proc: CalcitProc, args: Vec<TypedExpr>, ty: Arc<CalcitTypeAnnotation>) -> TypedExpr {
    TypedExpr {
      ty,
      kind: TypedExprKind::CallProc { proc, args },
      location: None,
    }
  }

  fn num_lit(v: f64) -> TypedExpr {
    TypedExpr {
      ty: ty_num(),
      kind: TypedExprKind::Literal(TypedLiteral::Number(v)),
      location: None,
    }
  }

  fn wrap_program(ns: &str, defs: Vec<(&str, TypedFn)>) -> TypedProgram {
    let mut mod_defs = BTreeMap::new();
    for (name, tf) in defs {
      let schema = make_plain_fn_ty(tf.params.iter().map(|p| p.ty.clone()).collect(), None, tf.return_ty.clone());
      mod_defs.insert(
        Arc::from(name),
        TypedDef {
          ns: Arc::from(ns),
          name: Arc::from(name),
          schema,
          effects: TypedEffects::default(),
          kind: TypedDefKind::Function(tf),
        },
      );
    }
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from(ns),
      TypedModule {
        namespace: Arc::from(ns),
        defs: mod_defs,
      },
    );
    TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    }
  }

  /// Walk a Perceus expression and verify that along any path reaching a `CallProc`
  /// matching `target_proc`, `dropped_sym` has ALREADY been `Drop`ped or `DropReuse`d
  /// before that `CallProc` executes.
  fn assert_local_dropped_before_proc(
    expr: &PerceusExpr,
    dropped_sym: &str,
    target_proc: CalcitProc,
    already_dropped: bool,
    saw_proc: &mut bool,
  ) -> bool {
    match &expr.kind {
      PerceusExprKind::Drop { local, body, .. } | PerceusExprKind::DropReuse { local, body, .. } => {
        let now_dropped = already_dropped || local.sym.as_ref() == dropped_sym;
        assert_local_dropped_before_proc(body, dropped_sym, target_proc, now_dropped, saw_proc)
      }
      PerceusExprKind::Dup { body, .. } => assert_local_dropped_before_proc(body, dropped_sym, target_proc, already_dropped, saw_proc),
      PerceusExprKind::Let { init, body, .. } => {
        let mut dropped = assert_local_dropped_before_proc(init, dropped_sym, target_proc, already_dropped, saw_proc);
        for e in body {
          dropped = assert_local_dropped_before_proc(e, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let after_cond = assert_local_dropped_before_proc(cond, dropped_sym, target_proc, already_dropped, saw_proc);
        let d_then = assert_local_dropped_before_proc(then_branch, dropped_sym, target_proc, after_cond, saw_proc);
        let d_else = assert_local_dropped_before_proc(else_branch, dropped_sym, target_proc, after_cond, saw_proc);
        d_then && d_else
      }
      PerceusExprKind::Match { scrutinee, arms, .. } => {
        let after_scrut = assert_local_dropped_before_proc(scrutinee, dropped_sym, target_proc, already_dropped, saw_proc);
        let mut all_dropped = true;
        for arm in arms {
          all_dropped &= assert_local_dropped_before_proc(&arm.body, dropped_sym, target_proc, after_scrut, saw_proc);
        }
        all_dropped
      }
      PerceusExprKind::Lambda { func, .. } => {
        let mut dropped = already_dropped;
        for e in &func.body {
          dropped = assert_local_dropped_before_proc(e, dropped_sym, target_proc, dropped, saw_proc);
        }
        already_dropped
      }
      PerceusExprKind::CallProc { proc, args } => {
        let mut dropped = already_dropped;
        for a in args {
          dropped = assert_local_dropped_before_proc(a, dropped_sym, target_proc, dropped, saw_proc);
        }
        if *proc == target_proc {
          *saw_proc = true;
          assert!(
            dropped,
            "expected `{dropped_sym}` to be dropped/drop-reused BEFORE `{target_proc:?}`, but it was still live!\nexpr={expr:#?}"
          );
        }
        dropped
      }
      PerceusExprKind::Do(xs)
      | PerceusExprKind::Recur(xs)
      | PerceusExprKind::CallDirect { args: xs, .. }
      | PerceusExprKind::ListLiteral { elements: xs, .. }
      | PerceusExprKind::SetLiteral { elements: xs, .. }
      | PerceusExprKind::EnumConstruct { payloads: xs, .. } => {
        let mut dropped = already_dropped;
        for x in xs {
          dropped = assert_local_dropped_before_proc(x, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        let mut dropped = assert_local_dropped_before_proc(callee, dropped_sym, target_proc, already_dropped, saw_proc);
        for a in args {
          dropped = assert_local_dropped_before_proc(a, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::StructConstruct { fields, .. } => {
        let mut dropped = already_dropped;
        for (_, v) in fields {
          dropped = assert_local_dropped_before_proc(v, dropped_sym, target_proc, dropped, saw_proc);
        }
        dropped
      }
      PerceusExprKind::ReuseAlloc { kind, .. } => {
        let mut dropped = already_dropped;
        match kind {
          calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
            for (_, v) in fields {
              dropped = assert_local_dropped_before_proc(v, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
            for p in payloads {
              dropped = assert_local_dropped_before_proc(p, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
          calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates, .. } => {
            for u in updates {
              dropped = assert_local_dropped_before_proc(&u.value, dropped_sym, target_proc, dropped, saw_proc);
            }
          }
        }
        dropped
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        assert_local_dropped_before_proc(target, dropped_sym, target_proc, already_dropped, saw_proc)
      }
      _ => already_dropped,
    }
  }

  #[test]
  fn hoists_lru_get_some_arm_so_cache_drops_before_assoc() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def.clone(), Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_entry_ty = ty_option(entry_ty.clone());

    let entries_ty = ty_map(ty_str(), entry_ty.clone());
    let ticks_ty = ty_map(ty_num(), ty_str());

    // LruCache-shaped `get`:
    // match (&map:get (:entries cache) k)
    //   (:some entry) ->
    //     let new-entries = (&map:assoc (:entries cache) k (LruEntry (:next-tick cache) (:value entry)))
    //     let new-ticks = (&map:assoc (&map:dissoc (:ticks cache) (:tick entry)) (:next-tick cache) k)
    //     (LruCache (:capacity cache) new-entries (:min-tick cache) (+ (:next-tick cache) 1) new-ticks)
    //   (:none) -> cache
    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let k_var = || local_expr("k", 1, ty_str());
    let entry_var = || local_expr("entry", 2, entry_ty.clone());

    let new_entry = TypedExpr {
      ty: entry_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(entry_def),
        fields: vec![
          (EdnTag::new("tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
          (EdnTag::new("value"), field_get(entry_var(), "value", 1, ty_str())),
        ],
      },
      location: None,
    };

    let new_entries_init = proc_call(
      CalcitProc::NativeMapAssoc,
      vec![field_get(cache_var(), "entries", 1, entries_ty.clone()), k_var(), new_entry],
      entries_ty.clone(),
    );
    let dissoc_ticks = proc_call(
      CalcitProc::NativeMapDissoc,
      vec![
        field_get(cache_var(), "ticks", 4, ticks_ty.clone()),
        field_get(entry_var(), "tick", 0, ty_num()),
      ],
      ticks_ty.clone(),
    );
    let new_ticks_init = proc_call(
      CalcitProc::NativeMapAssoc,
      vec![dissoc_ticks, field_get(cache_var(), "next-tick", 3, ty_num()), k_var()],
      ticks_ty.clone(),
    );
    let next_tick_plus_1 = proc_call(
      CalcitProc::NativeAdd,
      vec![field_get(cache_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
      ty_num(),
    );
    let rebuilt_cache = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(cache_def),
        fields: vec![
          (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
          (EdnTag::new("entries"), local_expr("new-entries", 3, entries_ty.clone())),
          (EdnTag::new("min-tick"), field_get(cache_var(), "min-tick", 2, ty_num())),
          (EdnTag::new("next-tick"), next_tick_plus_1),
          (EdnTag::new("ticks"), local_expr("new-ticks", 4, ticks_ty.clone())),
        ],
      },
      location: None,
    };

    let some_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("new-entries"),
          idx: 3,
          ty: entries_ty.clone(),
        },
        init: Box::new(new_entries_init),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("new-ticks"),
              idx: 4,
              ty: ticks_ty,
            },
            init: Box::new(new_ticks_init),
            body: vec![rebuilt_cache],
          },
          location: None,
        }],
      },
      location: None,
    };

    let get_fn = TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("cache"),
          idx: 0,
          ty: cache_ty.clone(),
        },
        TypedParam {
          sym: Arc::from("k"),
          idx: 1,
          ty: ty_str(),
        },
      ],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(proc_call(
            CalcitProc::NativeMapGet,
            vec![field_get(cache_var(), "entries", 1, entries_ty), k_var()],
            opt_entry_ty,
          )),
          enum_def: None,
          arms: vec![
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("some"),
                variant_index: Some(1),
                bindings: vec![TypedParam {
                  sym: Arc::from("entry"),
                  idx: 2,
                  ty: entry_ty.clone(),
                }],
              },
              body: some_body,
            },
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("none"),
                variant_index: Some(0),
                bindings: vec![],
              },
              body: cache_var(),
            },
          ],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("lru-get", get_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after field hoisting");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["lru-get"].kind else {
      panic!("expected function");
    };
    let mut saw_assoc = false;
    let mut saw_dissoc = false;
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapAssoc, false, &mut saw_assoc);
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapDissoc, false, &mut saw_dissoc);
    assert!(saw_assoc && saw_dissoc, "expected both assoc and dissoc in lru-get");
  }

  #[test]
  fn hoists_lru_put_some_arm_and_none_base_let_body() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def.clone(), Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_entry_ty = ty_option(entry_ty.clone());

    let entries_ty = ty_map(ty_str(), entry_ty.clone());
    let ticks_ty = ty_map(ty_num(), ty_str());

    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let k_var = || local_expr("k", 1, ty_str());
    let v_var = || local_expr("v", 2, ty_str());
    let existing_var = || local_expr("existing", 3, entry_ty.clone());
    let base_var = || local_expr("base", 4, cache_ty.clone());

    // :some existing arm: uses only projections of `cache` and `existing`
    let some_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("new-entries"),
          idx: 5,
          ty: entries_ty.clone(),
        },
        init: Box::new(proc_call(
          CalcitProc::NativeMapAssoc,
          vec![
            field_get(cache_var(), "entries", 1, entries_ty.clone()),
            k_var(),
            TypedExpr {
              ty: entry_ty.clone(),
              kind: TypedExprKind::StructConstruct {
                struct_def: Some(entry_def.clone()),
                fields: vec![
                  (EdnTag::new("tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                  (EdnTag::new("value"), v_var()),
                ],
              },
              location: None,
            },
          ],
          entries_ty.clone(),
        )),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(cache_def.clone()),
            fields: vec![
              (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
              (EdnTag::new("entries"), local_expr("new-entries", 5, entries_ty.clone())),
              (EdnTag::new("min-tick"), field_get(cache_var(), "min-tick", 2, ty_num())),
              (
                EdnTag::new("next-tick"),
                proc_call(
                  CalcitProc::NativeAdd,
                  vec![field_get(cache_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
                  ty_num(),
                ),
              ),
              (
                EdnTag::new("ticks"),
                proc_call(
                  CalcitProc::NativeMapDissoc,
                  vec![
                    field_get(cache_var(), "ticks", 4, ticks_ty.clone()),
                    field_get(existing_var(), "tick", 0, ty_num()),
                  ],
                  ticks_ty.clone(),
                ),
              ),
            ],
          },
          location: None,
        }],
      },
      location: None,
    };

    // :none arm:
    // let base = (if (>= (&map:count (:entries cache)) (:capacity cache)) (evict-oldest cache) cache)
    // in let new-entries = (&map:assoc (:entries base) k ...)
    //    (LruCache (:capacity base) new-entries (:min-tick base) (+ (:next-tick base) 1) (:ticks base))
    let base_init = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(proc_call(
          CalcitProc::NativeGreaterThan,
          vec![
            proc_call(
              CalcitProc::NativeMapCount,
              vec![field_get(cache_var(), "entries", 1, entries_ty.clone())],
              ty_num(),
            ),
            field_get(cache_var(), "capacity", 0, ty_num()),
          ],
          ty_bool(),
        )),
        then_branch: Box::new(TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from("test.lru"),
            callee_def: Arc::from("evict-oldest"),
            args: vec![cache_var()],
          },
          location: None,
        }),
        else_branch: Box::new(cache_var()),
      },
      location: None,
    };

    let none_body = TypedExpr {
      ty: cache_ty.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("base"),
          idx: 4,
          ty: cache_ty.clone(),
        },
        init: Box::new(base_init),
        body: vec![TypedExpr {
          ty: cache_ty.clone(),
          kind: TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("new-entries"),
              idx: 6,
              ty: entries_ty.clone(),
            },
            init: Box::new(proc_call(
              CalcitProc::NativeMapAssoc,
              vec![
                field_get(base_var(), "entries", 1, entries_ty.clone()),
                k_var(),
                TypedExpr {
                  ty: entry_ty.clone(),
                  kind: TypedExprKind::StructConstruct {
                    struct_def: Some(entry_def),
                    fields: vec![
                      (EdnTag::new("tick"), field_get(base_var(), "next-tick", 3, ty_num())),
                      (EdnTag::new("value"), v_var()),
                    ],
                  },
                  location: None,
                },
              ],
              entries_ty.clone(),
            )),
            body: vec![TypedExpr {
              ty: cache_ty.clone(),
              kind: TypedExprKind::StructConstruct {
                struct_def: Some(cache_def),
                fields: vec![
                  (EdnTag::new("capacity"), field_get(base_var(), "capacity", 0, ty_num())),
                  (EdnTag::new("entries"), local_expr("new-entries", 6, entries_ty.clone())),
                  (EdnTag::new("min-tick"), field_get(base_var(), "min-tick", 2, ty_num())),
                  (
                    EdnTag::new("next-tick"),
                    proc_call(
                      CalcitProc::NativeAdd,
                      vec![field_get(base_var(), "next-tick", 3, ty_num()), num_lit(1.0)],
                      ty_num(),
                    ),
                  ),
                  (EdnTag::new("ticks"), field_get(base_var(), "ticks", 4, ticks_ty)),
                ],
              },
              location: None,
            }],
          },
          location: None,
        }],
      },
      location: None,
    };

    let put_fn = TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("cache"),
          idx: 0,
          ty: cache_ty.clone(),
        },
        TypedParam {
          sym: Arc::from("k"),
          idx: 1,
          ty: ty_str(),
        },
        TypedParam {
          sym: Arc::from("v"),
          idx: 2,
          ty: ty_str(),
        },
      ],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(proc_call(
            CalcitProc::NativeMapGet,
            vec![field_get(cache_var(), "entries", 1, entries_ty), k_var()],
            opt_entry_ty,
          )),
          enum_def: None,
          arms: vec![
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("some"),
                variant_index: Some(1),
                bindings: vec![TypedParam {
                  sym: Arc::from("existing"),
                  idx: 3,
                  ty: entry_ty.clone(),
                }],
              },
              body: some_body,
            },
            TypedMatchArm {
              pattern: TypedMatchPattern::Variant {
                tag: EdnTag::new("none"),
                variant_index: Some(0),
                bindings: vec![],
              },
              body: none_body,
            },
          ],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let evict_stub = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("cache"),
        idx: 0,
        ty: cache_ty.clone(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![cache_var()],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("lru-put", put_fn), ("evict-oldest", evict_stub)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after field hoisting");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["lru-put"].kind else {
      panic!("expected function");
    };
    fn find_match_arms(expr: &PerceusExpr) -> Option<&[calcit_core::perceus_rc::PerceusMatchArm]> {
      match &expr.kind {
        PerceusExprKind::Match { arms, .. } => Some(arms),
        PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } | PerceusExprKind::Dup { body, .. } => {
          find_match_arms(body)
        }
        PerceusExprKind::Let { body, .. } => body.last().and_then(find_match_arms),
        _ => None,
      }
    }
    let arms = find_match_arms(&pfn.body[0]).expect("expected match in lru-put");
    // `:some` arm drops `cache` before `assoc` and `dissoc`
    let mut saw_some_assoc = false;
    let mut saw_some_dissoc = false;
    assert_local_dropped_before_proc(&arms[0].body, "cache", CalcitProc::NativeMapAssoc, false, &mut saw_some_assoc);
    assert_local_dropped_before_proc(&arms[0].body, "cache", CalcitProc::NativeMapDissoc, false, &mut saw_some_dissoc);
    assert!(saw_some_assoc && saw_some_dissoc);

    // `:none` arm drops `base` before `assoc`
    let mut saw_none_assoc = false;
    assert_local_dropped_before_proc(&arms[1].body, "base", CalcitProc::NativeMapAssoc, false, &mut saw_none_assoc);
    assert!(saw_none_assoc);
  }

  #[test]
  fn hoists_evict_oldest_fields_out_of_nested_loop_lambda() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def, Arc::new(vec![])));
    let cache_def = make_lru_cache_struct(entry_ty.clone());
    let cache_ty = Arc::new(CalcitTypeAnnotation::Struct(cache_def.clone(), Arc::new(vec![])));
    let opt_str_ty = ty_option(ty_str());

    let entries_ty = ty_map(ty_str(), entry_ty);
    let ticks_ty = ty_map(ty_num(), ty_str());

    let cache_var = || local_expr("cache", 0, cache_ty.clone());
    let ticks_var = || local_expr("ticks", 1, ticks_ty.clone());
    let t_var = || local_expr("t", 2, ty_num());
    let k_var = || local_expr("k", 3, ty_str());

    // evict-oldest(cache):
    //   let ticks = (:ticks cache)
    //   ((fn (t)
    //      (if (>= t (:next-tick cache))
    //        (LruCache (:capacity cache) (:entries cache) t (:next-tick cache) ticks)
    //        (match (&map:get ticks t)
    //          (:some k)
    //            (LruCache (:capacity cache) (&map:dissoc (:entries cache) k) (+ t 1) (:next-tick cache) (&map:dissoc ticks t))
    //          (:none)
    //            (recur (+ t 1)))))
    //    (:min-tick cache))
    let loop_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("t"),
        idx: 2,
        ty: ty_num(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(proc_call(
            CalcitProc::NativeGreaterThan,
            vec![t_var(), field_get(cache_var(), "next-tick", 3, ty_num())],
            ty_bool(),
          )),
          then_branch: Box::new(TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::StructConstruct {
              struct_def: Some(cache_def.clone()),
              fields: vec![
                (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
                (EdnTag::new("entries"), field_get(cache_var(), "entries", 1, entries_ty.clone())),
                (EdnTag::new("min-tick"), t_var()),
                (EdnTag::new("next-tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                (EdnTag::new("ticks"), ticks_var()),
              ],
            },
            location: None,
          }),
          else_branch: Box::new(TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::Match {
              scrutinee: Box::new(proc_call(CalcitProc::NativeMapGet, vec![ticks_var(), t_var()], opt_str_ty)),
              enum_def: None,
              arms: vec![
                TypedMatchArm {
                  pattern: TypedMatchPattern::Variant {
                    tag: EdnTag::new("some"),
                    variant_index: Some(1),
                    bindings: vec![TypedParam {
                      sym: Arc::from("k"),
                      idx: 3,
                      ty: ty_str(),
                    }],
                  },
                  body: TypedExpr {
                    ty: cache_ty.clone(),
                    kind: TypedExprKind::StructConstruct {
                      struct_def: Some(cache_def),
                      fields: vec![
                        (EdnTag::new("capacity"), field_get(cache_var(), "capacity", 0, ty_num())),
                        (
                          EdnTag::new("entries"),
                          proc_call(
                            CalcitProc::NativeMapDissoc,
                            vec![field_get(cache_var(), "entries", 1, entries_ty.clone()), k_var()],
                            entries_ty,
                          ),
                        ),
                        (
                          EdnTag::new("min-tick"),
                          proc_call(CalcitProc::NativeAdd, vec![t_var(), num_lit(1.0)], ty_num()),
                        ),
                        (EdnTag::new("next-tick"), field_get(cache_var(), "next-tick", 3, ty_num())),
                        (
                          EdnTag::new("ticks"),
                          proc_call(CalcitProc::NativeMapDissoc, vec![ticks_var(), t_var()], ticks_ty.clone()),
                        ),
                      ],
                    },
                    location: None,
                  },
                },
                TypedMatchArm {
                  pattern: TypedMatchPattern::Variant {
                    tag: EdnTag::new("none"),
                    variant_index: Some(0),
                    bindings: vec![],
                  },
                  body: TypedExpr {
                    ty: cache_ty.clone(),
                    kind: TypedExprKind::Recur(vec![proc_call(CalcitProc::NativeAdd, vec![t_var(), num_lit(1.0)], ty_num())]),
                    location: None,
                  },
                },
              ],
            },
            location: None,
          }),
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let evict_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("cache"),
        idx: 0,
        ty: cache_ty.clone(),
      }],
      rest_param: None,
      return_ty: cache_ty.clone(),
      body: vec![TypedExpr {
        ty: cache_ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("ticks"),
            idx: 1,
            ty: ticks_ty,
          },
          init: Box::new(field_get(cache_var(), "ticks", 4, ty_map(ty_num(), ty_str()))),
          body: vec![TypedExpr {
            ty: cache_ty.clone(),
            kind: TypedExprKind::CallDynamic {
              callee: Box::new(TypedExpr {
                ty: make_plain_fn_ty(vec![ty_num()], None, cache_ty.clone()),
                kind: TypedExprKind::Lambda(loop_fn),
                location: None,
              }),
              args: vec![field_get(cache_var(), "min-tick", 2, ty_num())],
            },
            location: None,
          }],
        },
        location: None,
      }],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("evict-oldest", evict_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    // Confirm `cache` is no longer referenced inside the `loop` Lambda after hoisting.
    let TypedDefKind::Function(tf) = &prog.modules["test.lru"].defs["evict-oldest"].kind else {
      panic!("expected function");
    };
    let cache_key = (0u16, Arc::from("cache"));
    assert!(
      is_already_leading_projection_prefix(&tf.body, &cache_key),
      "expected evict-oldest body to start with hoisted field projections after which `cache` has 0 remaining uses"
    );

    let perceus = lower_perceus_program(&prog);
    verify_perceus_program(&perceus).expect("perceus program should verify after hoisting out of loop lambda");

    let PerceusDefKind::Function(pfn) = &perceus.modules["test.lru"].defs["evict-oldest"].kind else {
      panic!("expected function");
    };
    let mut saw_dissoc = false;
    assert_local_dropped_before_proc(&pfn.body[0], "cache", CalcitProc::NativeMapDissoc, false, &mut saw_dissoc);
    assert!(saw_dissoc, "expected dissoc in evict-oldest");
  }

  #[test]
  fn skips_single_immediate_top_level_getter_and_whole_value_uses() {
    let entry_def = make_lru_entry_struct();
    let entry_ty = Arc::new(CalcitTypeAnnotation::Struct(entry_def, Arc::new(vec![])));
    let entry_var = || local_expr("entry", 0, entry_ty.clone());

    let getter_fn = TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("entry"),
        idx: 0,
        ty: entry_ty.clone(),
      }],
      rest_param: None,
      return_ty: ty_num(),
      body: vec![field_get(entry_var(), "tick", 0, ty_num())],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    };

    let mut prog = wrap_program("test.lru", vec![("get-tick", getter_fn)]);
    hoist_struct_field_projections_in_program(&mut prog);

    let TypedDefKind::Function(tf) = &prog.modules["test.lru"].defs["get-tick"].kind else {
      panic!("expected function");
    };
    assert!(
      matches!(tf.body[0].kind, TypedExprKind::StructFieldGet { .. }),
      "single immediate top-level getter should NOT be wrapped in a redundant Let"
    );
  }
}
