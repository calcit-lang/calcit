//! Counted list-builder pre-allocation (Step 5A) and closed-world non-escaping
//! `List Bool` -> 1-byte `DESC_BUFFER` specialization (Step 5B) for WASM Perceus codegen.

use super::*;

#[derive(Clone, Copy, Debug)]
pub(in crate::perceus_codegen) enum BuilderLimit {
  Const(f64),
  Param(usize),
}

pub(in crate::perceus_codegen) struct CountedListBuilderPlan<'a> {
  pub(in crate::perceus_codegen) i_pos: usize,
  pub(in crate::perceus_codegen) acc_pos: usize,
  pub(in crate::perceus_codegen) limit: BuilderLimit,
  pub(in crate::perceus_codegen) inclusive_end: bool,
  pub(in crate::perceus_codegen) elem_ty: Arc<CalcitTypeAnnotation>,
  pub(in crate::perceus_codegen) elem_val_ty: ValType,
  pub(in crate::perceus_codegen) elem_is_heap: bool,
  pub(in crate::perceus_codegen) then_branch: &'a PerceusExpr,
  pub(in crate::perceus_codegen) elem_expr: &'a PerceusExpr,
}

#[derive(Default)]
pub(in crate::perceus_codegen) struct PackedBoolProgramPlan {
  pub(in crate::perceus_codegen) packed_return_fns: HashSet<(String, String)>,
  pub(in crate::perceus_codegen) packed_fn_locals: HashMap<(String, String), HashSet<PerceusLocal>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CmpOp {
  Lt,
  Le,
  Gt,
  Ge,
}

fn classify_cmp(expr: &PerceusExpr) -> Option<(CmpOp, &PerceusExpr, &PerceusExpr)> {
  if let PerceusExprKind::CallProc {
    proc: CalcitProc::Not,
    args,
  } = &expr.kind
    && args.len() == 1
  {
    let (op, lhs, rhs) = classify_cmp(&args[0])?;
    let flipped = match op {
      CmpOp::Lt => CmpOp::Ge,
      CmpOp::Le => CmpOp::Gt,
      CmpOp::Gt => CmpOp::Le,
      CmpOp::Ge => CmpOp::Lt,
    };
    return Some((flipped, lhs, rhs));
  }
  match &expr.kind {
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeLessThan,
      args,
    } if args.len() == 2 => Some((CmpOp::Lt, &args[0], &args[1])),
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeGreaterThan,
      args,
    } if args.len() == 2 => Some((CmpOp::Gt, &args[0], &args[1])),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && args.len() == 2 => match callee_def.as_ref() {
      "<" | "&<" => Some((CmpOp::Lt, &args[0], &args[1])),
      "<=" | "&<=" => Some((CmpOp::Le, &args[0], &args[1])),
      ">" | "&>" => Some((CmpOp::Gt, &args[0], &args[1])),
      ">=" | "&>=" => Some((CmpOp::Ge, &args[0], &args[1])),
      _ => None,
    },
    _ => None,
  }
}

fn peel_dup_local(expr: &PerceusExpr) -> Option<PerceusLocal> {
  match &expr.kind {
    PerceusExprKind::Local { sym, idx } => Some(PerceusLocal {
      sym: sym.clone(),
      idx: *idx,
    }),
    PerceusExprKind::Dup { body, .. } => peel_dup_local(body),
    _ => None,
  }
}

fn is_local_exact(expr: &PerceusExpr, local: &PerceusLocal) -> bool {
  matches!(&expr.kind, PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym)
}

fn is_local_plus_one(expr: &PerceusExpr, local: &PerceusLocal) -> bool {
  let args = match &expr.kind {
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeAdd,
      args,
    } if args.len() == 2 => args,
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "+" | "&+") && args.len() == 2 => args,
    _ => return false,
  };
  let is_one = |e: &PerceusExpr| matches!(&e.kind, PerceusExprKind::Literal(TypedLiteral::Number(v)) if *v == 1.0);
  (is_local_exact(&args[0], local) && is_one(&args[1])) || (is_one(&args[0]) && is_local_exact(&args[1], local))
}

fn extract_list_append(expr: &PerceusExpr) -> Option<(&PerceusExpr, &PerceusExpr)> {
  match &expr.kind {
    PerceusExprKind::CallMethod { receiver, method, args } if method.as_ref() == "append" && args.len() == 1 => {
      Some((receiver.as_ref(), &args[0]))
    }
    PerceusExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "append" && args.len() == 1 => {
      Some((receiver.as_ref(), &args[0]))
    }
    PerceusExprKind::CallProc {
      proc: CalcitProc::Append | CalcitProc::NativeListAppend,
      args,
    } if args.len() == 2 => Some((&args[0], &args[1])),
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" && matches!(callee_def.as_ref(), "append" | "&list:append") && args.len() == 2 => {
      Some((&args[0], &args[1]))
    }
    _ => None,
  }
}

fn is_drops_returning_local(expr: &PerceusExpr, target: &PerceusLocal) -> bool {
  match &expr.kind {
    PerceusExprKind::Local { sym, idx } => *idx == target.idx && sym == &target.sym,
    PerceusExprKind::Drop { local, body, .. } => local != target && is_drops_returning_local(body, target),
    _ => false,
  }
}

fn expr_mentions_local_or_control(expr: &PerceusExpr, target: &PerceusLocal) -> bool {
  match &expr.kind {
    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      false
    }
    PerceusExprKind::Local { sym, idx } => *idx == target.idx && sym == &target.sym,
    PerceusExprKind::Recur(_) | PerceusExprKind::Lambda { .. } => true,
    PerceusExprKind::Dup { local, body, .. }
    | PerceusExprKind::Drop { local, body, .. }
    | PerceusExprKind::DropReuse { local, body, .. } => local == target || expr_mentions_local_or_control(body, target),
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| expr_mentions_local_or_control(&u.value, target)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, e)| expr_mentions_local_or_control(e, target)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(|e| expr_mentions_local_or_control(e, target)),
    },
    PerceusExprKind::Let { binding, init, body } => {
      expr_mentions_local_or_control(init, target)
        || (binding.local() != *target && body.iter().any(|e| expr_mentions_local_or_control(e, target)))
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_mentions_local_or_control(cond, target)
        || expr_mentions_local_or_control(then_branch, target)
        || expr_mentions_local_or_control(else_branch, target)
    }
    PerceusExprKind::Do(items)
    | PerceusExprKind::ListLiteral { elements: items, .. }
    | PerceusExprKind::SetLiteral { elements: items, .. } => items.iter().any(|e| expr_mentions_local_or_control(e, target)),
    PerceusExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_local_or_control(k, target) || expr_mentions_local_or_control(v, target)),
    PerceusExprKind::CallDirect { args, .. } | PerceusExprKind::CallProc { args, .. } => {
      args.iter().any(|a| expr_mentions_local_or_control(a, target))
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      expr_mentions_local_or_control(callee, target) || args.iter().any(|a| expr_mentions_local_or_control(a, target))
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_local_or_control(receiver, target) || args.iter().any(|a| expr_mentions_local_or_control(a, target))
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_local_or_control(trait_ref, target)
        || expr_mentions_local_or_control(receiver, target)
        || args.iter().any(|a| expr_mentions_local_or_control(a, target))
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, e)| expr_mentions_local_or_control(e, target)),
    PerceusExprKind::StructFieldGet { target: t, .. } => expr_mentions_local_or_control(t, target),
    PerceusExprKind::StructFieldUpdate { target: t, updates } => {
      expr_mentions_local_or_control(t, target) || updates.iter().any(|u| expr_mentions_local_or_control(&u.value, target))
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|e| expr_mentions_local_or_control(e, target)),
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_local_or_control(scrutinee, target)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            PerceusMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.local() == *target),
            PerceusMatchPattern::Wildcard => false,
          };
          !shadowed && expr_mentions_local_or_control(&arm.body, target)
        })
    }
    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => expr_mentions_local_or_control(value, target),
    PerceusExprKind::AnyDowncast { boxed, .. } => expr_mentions_local_or_control(boxed, target),
    PerceusExprKind::ResetRef { target: t, value } => {
      expr_mentions_local_or_control(t, target) || expr_mentions_local_or_control(value, target)
    }
  }
}

/// Recognizes a counted list-builder `PerceusFn`:
/// ```cirru
/// if (>= i limit) acc (recur (+ i 1) (.append acc elem) ...invariant_params)
/// ```
pub(in crate::perceus_codegen) fn analyze_counted_list_builder(perceus_fn: &PerceusFn) -> Option<CountedListBuilderPlan<'_>> {
  if perceus_fn.body.len() != 1 || perceus_fn.params.len() < 2 {
    return None;
  }
  let PerceusExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &perceus_fn.body[0].kind
  else {
    return None;
  };
  let PerceusExprKind::Recur(recur_args) = &else_branch.kind else {
    return None;
  };
  if recur_args.len() != perceus_fn.params.len() {
    return None;
  }

  let (cmp_op, lhs, rhs) = classify_cmp(cond)?;
  // Normalize comparison so `i` is on the LHS and exit triggers on `i >= limit` or `i > limit`.
  let (i_expr, lim_expr, inclusive_end) = match cmp_op {
    CmpOp::Ge => (lhs, rhs, false),
    CmpOp::Gt => (lhs, rhs, true),
    CmpOp::Le => (rhs, lhs, false),
    CmpOp::Lt => (rhs, lhs, true),
  };

  let i_local = peel_dup_local(i_expr)?;
  let i_pos = perceus_fn.params.iter().position(|p| p.local() == i_local)?;
  if wasm_val_type(perceus_fn.params[i_pos].ty.as_ref()) != ValType::F64 {
    return None;
  }
  if !is_local_plus_one(&recur_args[i_pos], &i_local) {
    return None;
  }

  let limit = if let PerceusExprKind::Literal(TypedLiteral::Number(c)) = &lim_expr.kind
    && c.is_finite()
  {
    BuilderLimit::Const(*c)
  } else {
    let lim_local = peel_dup_local(lim_expr)?;
    let lim_pos = perceus_fn.params.iter().position(|p| p.local() == lim_local)?;
    if lim_pos == i_pos || wasm_val_type(perceus_fn.params[lim_pos].ty.as_ref()) != ValType::F64 {
      return None;
    }
    BuilderLimit::Param(lim_pos)
  };

  // Find the `acc` parameter (List<E>) that is appended to on recur and returned in `then_branch`.
  let mut acc_found: Option<(usize, &PerceusExpr)> = None;
  for (pos, param) in perceus_fn.params.iter().enumerate() {
    if pos == i_pos {
      continue;
    }
    let p_local = param.local();
    if let Some((recv, elem_expr)) = extract_list_append(&recur_args[pos])
      && is_local_exact(recv, &p_local)
      && !recv.borrowed
    {
      if acc_found.is_some() {
        return None;
      }
      acc_found = Some((pos, elem_expr));
    } else if !is_local_exact(&recur_args[pos], &p_local) {
      return None;
    }
  }
  let (acc_pos, elem_expr) = acc_found?;
  if matches!(limit, BuilderLimit::Param(lp) if lp == acc_pos) {
    return None;
  }

  let acc_local = perceus_fn.params[acc_pos].local();
  if !is_drops_returning_local(then_branch, &acc_local) {
    return None;
  }
  if expr_mentions_local_or_control(elem_expr, &acc_local) {
    return None;
  }

  // Verify `acc` and return type are a concrete non-nullable, non-union `List<E>`.
  let elem_ty =
    extract_list_elem_type(perceus_fn.params[acc_pos].ty.as_ref()).or_else(|| extract_list_elem_type(perceus_fn.return_ty.as_ref()))?;
  let elem_expanded = CalcitTypeAnnotation::expand_schema_alias(&elem_ty);
  if matches!(
    elem_expanded.as_ref(),
    CalcitTypeAnnotation::Nullable(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never
  ) || resolve_union_def(elem_expanded.as_ref()).is_some()
  {
    return None;
  }
  let elem_val_ty = wasm_val_type(elem_expanded.as_ref());
  let expr_val_ty = wasm_val_type(elem_expr.ty.as_ref());
  if elem_val_ty != expr_val_ty {
    return None;
  }
  let elem_is_heap = classify_ownership(elem_expanded.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;

  Some(CountedListBuilderPlan {
    i_pos,
    acc_pos,
    limit,
    inclusive_end,
    elem_ty: elem_expanded,
    elem_val_ty,
    elem_is_heap,
    then_branch,
    elem_expr,
  })
}

// ---------------------------------------------------------------------------
// Step 5B: Closed-world non-escaping `List Bool` -> 1-byte `DESC_BUFFER`
// ---------------------------------------------------------------------------

fn collect_global_refs_in_expr(expr: &PerceusExpr, out: &mut HashSet<(String, String)>) {
  match &expr.kind {
    PerceusExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.to_string(), def.to_string()));
    }
    PerceusExprKind::Literal(_) | PerceusExprKind::Local { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {}
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      collect_global_refs_in_expr(body, out);
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          collect_global_refs_in_expr(&u.value, out);
        }
      }
      ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, e) in fields {
          collect_global_refs_in_expr(e, out);
        }
      }
      ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for e in payloads {
          collect_global_refs_in_expr(e, out);
        }
      }
    },
    PerceusExprKind::Let { init, body, .. } => {
      collect_global_refs_in_expr(init, out);
      for e in body {
        collect_global_refs_in_expr(e, out);
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_global_refs_in_expr(cond, out);
      collect_global_refs_in_expr(then_branch, out);
      collect_global_refs_in_expr(else_branch, out);
    }
    PerceusExprKind::Recur(args)
    | PerceusExprKind::Do(args)
    | PerceusExprKind::ListLiteral { elements: args, .. }
    | PerceusExprKind::SetLiteral { elements: args, .. }
    | PerceusExprKind::CallDirect { args, .. }
    | PerceusExprKind::CallProc { args, .. }
    | PerceusExprKind::EnumConstruct { payloads: args, .. } => {
      for a in args {
        collect_global_refs_in_expr(a, out);
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_global_refs_in_expr(k, out);
        collect_global_refs_in_expr(v, out);
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      collect_global_refs_in_expr(callee, out);
      for a in args {
        collect_global_refs_in_expr(a, out);
      }
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      collect_global_refs_in_expr(receiver, out);
      for a in args {
        collect_global_refs_in_expr(a, out);
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_global_refs_in_expr(trait_ref, out);
      collect_global_refs_in_expr(receiver, out);
      for a in args {
        collect_global_refs_in_expr(a, out);
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, e) in fields {
        collect_global_refs_in_expr(e, out);
      }
    }
    PerceusExprKind::StructFieldGet { target, .. } => collect_global_refs_in_expr(target, out),
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      collect_global_refs_in_expr(target, out);
      for u in updates {
        collect_global_refs_in_expr(&u.value, out);
      }
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      collect_global_refs_in_expr(scrutinee, out);
      for arm in arms {
        collect_global_refs_in_expr(&arm.body, out);
      }
    }
    PerceusExprKind::Lambda { func, .. } => {
      for e in &func.body {
        collect_global_refs_in_expr(e, out);
      }
    }
    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => collect_global_refs_in_expr(value, out),
    PerceusExprKind::AnyDowncast { boxed, .. } => collect_global_refs_in_expr(boxed, out),
    PerceusExprKind::ResetRef { target, value } => {
      collect_global_refs_in_expr(target, out);
      collect_global_refs_in_expr(value, out);
    }
  }
}

fn check_producer_call_sites_in_expr(
  expr: &PerceusExpr,
  target: &(String, String),
  i_pos: usize,
  acc_pos: usize,
  call_count: &mut usize,
) -> bool {
  match &expr.kind {
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == target.0 && callee_def.as_ref() == target.1 {
        *call_count += 1;
        let acc_empty = args
          .get(acc_pos)
          .is_some_and(|a| matches!(&a.kind, PerceusExprKind::ListLiteral { elements, .. } if elements.is_empty()));
        let start_finite = args
          .get(i_pos)
          .is_some_and(|a| matches!(&a.kind, PerceusExprKind::Literal(TypedLiteral::Number(v)) if v.is_finite()));
        if !acc_empty || !start_finite {
          return false;
        }
      }
      args
        .iter()
        .all(|a| check_producer_call_sites_in_expr(a, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => true,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      check_producer_call_sites_in_expr(body, target, i_pos, acc_pos, call_count)
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => updates
        .iter()
        .all(|u| check_producer_call_sites_in_expr(&u.value, target, i_pos, acc_pos, call_count)),
      ReuseAllocKind::StructConstruct { fields, .. } => fields
        .iter()
        .all(|(_, e)| check_producer_call_sites_in_expr(e, target, i_pos, acc_pos, call_count)),
      ReuseAllocKind::EnumConstruct { payloads, .. } => payloads
        .iter()
        .all(|e| check_producer_call_sites_in_expr(e, target, i_pos, acc_pos, call_count)),
    },
    PerceusExprKind::Let { init, body, .. } => {
      check_producer_call_sites_in_expr(init, target, i_pos, acc_pos, call_count)
        && body
          .iter()
          .all(|e| check_producer_call_sites_in_expr(e, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_producer_call_sites_in_expr(cond, target, i_pos, acc_pos, call_count)
        && check_producer_call_sites_in_expr(then_branch, target, i_pos, acc_pos, call_count)
        && check_producer_call_sites_in_expr(else_branch, target, i_pos, acc_pos, call_count)
    }
    PerceusExprKind::Recur(args)
    | PerceusExprKind::Do(args)
    | PerceusExprKind::ListLiteral { elements: args, .. }
    | PerceusExprKind::SetLiteral { elements: args, .. }
    | PerceusExprKind::CallProc { args, .. }
    | PerceusExprKind::EnumConstruct { payloads: args, .. } => args
      .iter()
      .all(|a| check_producer_call_sites_in_expr(a, target, i_pos, acc_pos, call_count)),
    PerceusExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| {
      check_producer_call_sites_in_expr(k, target, i_pos, acc_pos, call_count)
        && check_producer_call_sites_in_expr(v, target, i_pos, acc_pos, call_count)
    }),
    PerceusExprKind::CallDynamic { callee, args } => {
      check_producer_call_sites_in_expr(callee, target, i_pos, acc_pos, call_count)
        && args
          .iter()
          .all(|a| check_producer_call_sites_in_expr(a, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      check_producer_call_sites_in_expr(receiver, target, i_pos, acc_pos, call_count)
        && args
          .iter()
          .all(|a| check_producer_call_sites_in_expr(a, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_producer_call_sites_in_expr(trait_ref, target, i_pos, acc_pos, call_count)
        && check_producer_call_sites_in_expr(receiver, target, i_pos, acc_pos, call_count)
        && args
          .iter()
          .all(|a| check_producer_call_sites_in_expr(a, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::StructConstruct { fields, .. } => fields
      .iter()
      .all(|(_, e)| check_producer_call_sites_in_expr(e, target, i_pos, acc_pos, call_count)),
    PerceusExprKind::StructFieldGet { target: t, .. } => check_producer_call_sites_in_expr(t, target, i_pos, acc_pos, call_count),
    PerceusExprKind::StructFieldUpdate { target: t, updates } => {
      check_producer_call_sites_in_expr(t, target, i_pos, acc_pos, call_count)
        && updates
          .iter()
          .all(|u| check_producer_call_sites_in_expr(&u.value, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      check_producer_call_sites_in_expr(scrutinee, target, i_pos, acc_pos, call_count)
        && arms
          .iter()
          .all(|arm| check_producer_call_sites_in_expr(&arm.body, target, i_pos, acc_pos, call_count))
    }
    PerceusExprKind::Lambda { func, .. } => func
      .body
      .iter()
      .all(|e| check_producer_call_sites_in_expr(e, target, i_pos, acc_pos, call_count)),
    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => {
      check_producer_call_sites_in_expr(value, target, i_pos, acc_pos, call_count)
    }
    PerceusExprKind::AnyDowncast { boxed, .. } => check_producer_call_sites_in_expr(boxed, target, i_pos, acc_pos, call_count),
    PerceusExprKind::ResetRef { target: t, value } => {
      check_producer_call_sites_in_expr(t, target, i_pos, acc_pos, call_count)
        && check_producer_call_sites_in_expr(value, target, i_pos, acc_pos, call_count)
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SinkKind {
  /// Value is NOT allowed to be a packed `List Bool` (normal expression position).
  None,
  /// Value flows into a `Let` binding / `Recur` param / internal `CallDirect` param / internal fn return.
  PackedValue,
}

fn is_list_len_or_empty_op(expr: &PerceusExpr) -> Option<&PerceusExpr> {
  match &expr.kind {
    PerceusExprKind::CallMethod { receiver, method, args }
      if matches!(method.as_ref(), "len" | "count" | "empty?") && args.is_empty() =>
    {
      Some(receiver.as_ref())
    }
    PerceusExprKind::TraitCall {
      receiver, method, args, ..
    } if matches!(
      method.ref_str().trim_start_matches('.').trim_start_matches(':'),
      "len" | "count" | "empty?"
    ) && args.is_empty() =>
    {
      Some(receiver.as_ref())
    }
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeListCount | CalcitProc::NativeListEmpty,
      args,
    } if args.len() == 1 => Some(&args[0]),
    _ => None,
  }
}

fn is_list_get_op(expr: &PerceusExpr) -> Option<(&PerceusExpr, &PerceusExpr)> {
  match &expr.kind {
    PerceusExprKind::CallMethod { receiver, method, args } if method.as_ref() == "get" && args.len() == 1 => {
      Some((receiver.as_ref(), &args[0]))
    }
    PerceusExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "get" && args.len() == 1 => {
      Some((receiver.as_ref(), &args[0]))
    }
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeListNth,
      args,
    } if args.len() == 2 => Some((&args[0], &args[1])),
    _ => None,
  }
}

fn is_list_assoc_op(expr: &PerceusExpr) -> Option<(&PerceusExpr, &PerceusExpr, &PerceusExpr)> {
  match &expr.kind {
    PerceusExprKind::CallMethod { receiver, method, args } if method.as_ref() == "assoc" && args.len() == 2 => {
      Some((receiver.as_ref(), &args[0], &args[1]))
    }
    PerceusExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "assoc" && args.len() == 2 => {
      Some((receiver.as_ref(), &args[0], &args[1]))
    }
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeListAssoc,
      args,
    } if args.len() == 3 => Some((&args[0], &args[1], &args[2])),
    _ => None,
  }
}

struct PackedValidateCtx<'a> {
  fn_map: &'a HashMap<(String, String), &'a PerceusFn>,
  internal_fns: &'a HashSet<(String, String)>,
  comp_fns: &'a mut HashSet<(String, String)>,
  comp_locals: &'a mut HashMap<(String, String), HashSet<PerceusLocal>>,
  changed: bool,
}

impl<'a> PackedValidateCtx<'a> {
  fn is_packed_local(&self, fn_key: &(String, String), local: &PerceusLocal) -> bool {
    self.comp_locals.get(fn_key).is_some_and(|s| s.contains(local))
  }

  fn mark_packed_local(&mut self, fn_key: &(String, String), local: PerceusLocal) {
    if self.comp_locals.entry(fn_key.clone()).or_default().insert(local) {
      self.changed = true;
    }
  }

  fn mark_packed_fn(&mut self, fn_key: &(String, String)) {
    if self.comp_fns.insert(fn_key.clone()) {
      self.changed = true;
    }
  }

  fn expr_produces_packed(&self, fn_key: &(String, String), expr: &PerceusExpr) -> bool {
    match &expr.kind {
      PerceusExprKind::Local { sym, idx } => self.is_packed_local(
        fn_key,
        &PerceusLocal {
          sym: sym.clone(),
          idx: *idx,
        },
      ),
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
        self.expr_produces_packed(fn_key, body)
      }
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. } => {
        self.comp_fns.contains(&(callee_ns.to_string(), callee_def.to_string()))
      }
      PerceusExprKind::If {
        then_branch, else_branch, ..
      } => self.expr_produces_packed(fn_key, then_branch) || self.expr_produces_packed(fn_key, else_branch),
      PerceusExprKind::Let { body, .. } | PerceusExprKind::Do(body) => {
        body.last().is_some_and(|e| self.expr_produces_packed(fn_key, e))
      }
      _ => is_list_assoc_op(expr)
        .and_then(|(recv, _, _)| peel_dup_local(recv))
        .is_some_and(|loc| self.is_packed_local(fn_key, &loc)),
    }
  }

  /// Validates `expr` inside `fn_key` (`cur_fn` is `Some` for top-level `PerceusFn`, `None` for impl/lambda).
  /// Returns `false` if any packed `List Bool` escapes or is used in an unsupported operation.
  fn validate_expr(&mut self, fn_key: &(String, String), cur_fn: Option<&PerceusFn>, expr: &PerceusExpr, sink: SinkKind) -> bool {
    // Closed read: `.len` / `.count` / `.empty?`
    if let Some(recv) = is_list_len_or_empty_op(expr)
      && peel_dup_local(recv).is_some_and(|loc| self.is_packed_local(fn_key, &loc))
    {
      return true;
    }

    // Closed read: `.get` / `NativeListNth`
    if let Some((recv, idx)) = is_list_get_op(expr)
      && peel_dup_local(recv).is_some_and(|loc| self.is_packed_local(fn_key, &loc))
    {
      return self.validate_expr(fn_key, cur_fn, idx, SinkKind::None);
    }

    // Closed update: `.assoc` / `NativeListAssoc`
    if let Some((recv, idx, val)) = is_list_assoc_op(expr)
      && peel_dup_local(recv).is_some_and(|loc| self.is_packed_local(fn_key, &loc))
    {
      if sink != SinkKind::PackedValue {
        return false;
      }
      return self.validate_expr(fn_key, cur_fn, idx, SinkKind::None) && self.validate_expr(fn_key, cur_fn, val, SinkKind::None);
    }

    match &expr.kind {
      PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
        true
      }
      PerceusExprKind::Local { sym, idx } => {
        let loc = PerceusLocal {
          sym: sym.clone(),
          idx: *idx,
        };
        if self.is_packed_local(fn_key, &loc) {
          sink == SinkKind::PackedValue
        } else {
          true
        }
      }
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
        self.validate_expr(fn_key, cur_fn, body, sink)
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_packed = self.expr_produces_packed(fn_key, init);
        if init_packed {
          if !self.validate_expr(fn_key, cur_fn, init, SinkKind::PackedValue) {
            return false;
          }
          self.mark_packed_local(fn_key, binding.local());
        } else if !self.validate_expr(fn_key, cur_fn, init, SinkKind::None) {
          return false;
        }
        self.validate_block(fn_key, cur_fn, body, sink)
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        if !self.validate_expr(fn_key, cur_fn, cond, SinkKind::None) {
          return false;
        }
        let then_p = self.expr_produces_packed(fn_key, then_branch);
        let else_p = self.expr_produces_packed(fn_key, else_branch);
        if then_p || else_p {
          if sink != SinkKind::PackedValue {
            return false;
          }
          // Both branches of an `If` returning a packed `List Bool` must be packed (no mixed representation!).
          if !(then_p && else_p) {
            return false;
          }
          self.validate_expr(fn_key, cur_fn, then_branch, SinkKind::PackedValue)
            && self.validate_expr(fn_key, cur_fn, else_branch, SinkKind::PackedValue)
        } else {
          self.validate_expr(fn_key, cur_fn, then_branch, sink) && self.validate_expr(fn_key, cur_fn, else_branch, sink)
        }
      }
      PerceusExprKind::Do(items) => self.validate_block(fn_key, cur_fn, items, sink),
      PerceusExprKind::Recur(args) => {
        let Some(pfn) = cur_fn else {
          return args.iter().all(|a| self.validate_expr(fn_key, cur_fn, a, SinkKind::None));
        };
        for (idx, arg) in args.iter().enumerate() {
          let arg_packed = self.expr_produces_packed(fn_key, arg);
          let param_packed = pfn.params.get(idx).is_some_and(|p| self.is_packed_local(fn_key, &p.local()));
          if arg_packed || param_packed {
            if !(arg_packed && param_packed) {
              if arg_packed && let Some(p) = pfn.params.get(idx) {
                self.mark_packed_local(fn_key, p.local());
              } else {
                return false;
              }
            }
            if !self.validate_expr(fn_key, cur_fn, arg, SinkKind::PackedValue) {
              return false;
            }
          } else if !self.validate_expr(fn_key, cur_fn, arg, SinkKind::None) {
            return false;
          }
        }
        true
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        let callee_key = (callee_ns.to_string(), callee_def.to_string());
        if self.comp_fns.contains(&callee_key) && sink != SinkKind::PackedValue {
          return false;
        }
        let callee_fn = self.fn_map.get(&callee_key).copied();
        let callee_is_internal = self.internal_fns.contains(&callee_key);
        for (idx, arg) in args.iter().enumerate() {
          let arg_packed = self.expr_produces_packed(fn_key, arg);
          let param_packed = callee_fn
            .and_then(|cf| cf.params.get(idx))
            .is_some_and(|p| self.is_packed_local(&callee_key, &p.local()));
          if arg_packed || param_packed {
            if !callee_is_internal {
              return false;
            }
            let Some(cf) = callee_fn else {
              return false;
            };
            let Some(param) = cf.params.get(idx) else {
              return false;
            };
            if !arg_packed {
              return false;
            }
            self.mark_packed_local(&callee_key, param.local());
            if !self.validate_expr(fn_key, cur_fn, arg, SinkKind::PackedValue) {
              return false;
            }
          } else if !self.validate_expr(fn_key, cur_fn, arg, SinkKind::None) {
            return false;
          }
        }
        true
      }
      PerceusExprKind::CallProc { args, .. }
      | PerceusExprKind::ListLiteral { elements: args, .. }
      | PerceusExprKind::SetLiteral { elements: args, .. }
      | PerceusExprKind::EnumConstruct { payloads: args, .. } => {
        args.iter().all(|a| self.validate_expr(fn_key, cur_fn, a, SinkKind::None))
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        self.validate_expr(fn_key, cur_fn, callee, SinkKind::None)
          && args.iter().all(|a| self.validate_expr(fn_key, cur_fn, a, SinkKind::None))
      }
      PerceusExprKind::CallMethod { receiver, args, .. } => {
        self.validate_expr(fn_key, cur_fn, receiver, SinkKind::None)
          && args.iter().all(|a| self.validate_expr(fn_key, cur_fn, a, SinkKind::None))
      }
      PerceusExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        self.validate_expr(fn_key, cur_fn, trait_ref, SinkKind::None)
          && self.validate_expr(fn_key, cur_fn, receiver, SinkKind::None)
          && args.iter().all(|a| self.validate_expr(fn_key, cur_fn, a, SinkKind::None))
      }
      PerceusExprKind::MapLiteral { entries, .. } => entries
        .iter()
        .all(|(k, v)| self.validate_expr(fn_key, cur_fn, k, SinkKind::None) && self.validate_expr(fn_key, cur_fn, v, SinkKind::None)),
      PerceusExprKind::StructConstruct { fields, .. } => {
        fields.iter().all(|(_, e)| self.validate_expr(fn_key, cur_fn, e, SinkKind::None))
      }
      PerceusExprKind::StructFieldGet { target, .. } => self.validate_expr(fn_key, cur_fn, target, SinkKind::None),
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        self.validate_expr(fn_key, cur_fn, target, SinkKind::None)
          && updates.iter().all(|u| self.validate_expr(fn_key, cur_fn, &u.value, SinkKind::None))
      }
      PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
        ReuseAllocKind::StructUpdate { updates } => {
          updates.iter().all(|u| self.validate_expr(fn_key, cur_fn, &u.value, SinkKind::None))
        }
        ReuseAllocKind::StructConstruct { fields, .. } => {
          fields.iter().all(|(_, e)| self.validate_expr(fn_key, cur_fn, e, SinkKind::None))
        }
        ReuseAllocKind::EnumConstruct { payloads, .. } => {
          payloads.iter().all(|e| self.validate_expr(fn_key, cur_fn, e, SinkKind::None))
        }
      },
      PerceusExprKind::Match { scrutinee, arms, .. } => {
        if !self.validate_expr(fn_key, cur_fn, scrutinee, SinkKind::None) {
          return false;
        }
        arms.iter().all(|arm| self.validate_expr(fn_key, cur_fn, &arm.body, SinkKind::None))
      }
      PerceusExprKind::Lambda { captures, func } => {
        if captures.iter().any(|c| self.is_packed_local(fn_key, &c.local())) {
          return false;
        }
        self.validate_block(fn_key, None, &func.body, SinkKind::None)
      }
      PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => {
        self.validate_expr(fn_key, cur_fn, value, SinkKind::None)
      }
      PerceusExprKind::AnyDowncast { boxed, .. } => self.validate_expr(fn_key, cur_fn, boxed, SinkKind::None),
      PerceusExprKind::ResetRef { target, value } => {
        self.validate_expr(fn_key, cur_fn, target, SinkKind::None) && self.validate_expr(fn_key, cur_fn, value, SinkKind::None)
      }
    }
  }

  fn validate_block(&mut self, fn_key: &(String, String), cur_fn: Option<&PerceusFn>, stmts: &[PerceusExpr], sink: SinkKind) -> bool {
    let Some((last, init)) = stmts.split_last() else {
      return true;
    };
    for e in init {
      if !self.validate_expr(fn_key, cur_fn, e, SinkKind::None) {
        return false;
      }
    }
    self.validate_expr(fn_key, cur_fn, last, sink)
  }
}

pub(in crate::perceus_codegen) fn analyze_packed_bool_program(
  fn_entries: &[(String, String, &PerceusFn)],
  exported_fns: &HashSet<(String, String)>,
  registry: &TypeRegistry,
) -> PackedBoolProgramPlan {
  let mut plan = PackedBoolProgramPlan::default();
  let mut fn_map: HashMap<(String, String), &PerceusFn> = HashMap::with_capacity(fn_entries.len());
  for &(ref ns, ref def, pfn) in fn_entries {
    fn_map.insert((ns.clone(), def.clone()), pfn);
  }

  let mut global_refs: HashSet<(String, String)> = HashSet::new();
  for wrapper in &registry.global_fn_wrappers {
    global_refs.insert((wrapper.target_ns.clone(), wrapper.target_def.clone()));
  }
  for &(_, _, pfn) in fn_entries {
    for e in &pfn.body {
      collect_global_refs_in_expr(e, &mut global_refs);
    }
  }
  for impl_entry in &registry.impl_method_fns {
    for e in &impl_entry.func.body {
      collect_global_refs_in_expr(e, &mut global_refs);
    }
  }
  for lam in &registry.lambdas {
    for e in &lam.func.body {
      collect_global_refs_in_expr(e, &mut global_refs);
    }
  }

  let mut internal_fns: HashSet<(String, String)> = HashSet::new();
  for &(ref ns, ref def, pfn) in fn_entries {
    let key = (ns.clone(), def.clone());
    if def.contains("$loop$")
      && !exported_fns.contains(&key)
      && !global_refs.contains(&key)
      && matches!(pfn.export_kind, TypedExportKind::Normal)
    {
      internal_fns.insert(key);
    }
  }

  let mut candidates: Vec<(String, String)> = Vec::new();
  for &(ref ns, ref def, pfn) in fn_entries {
    let key = (ns.clone(), def.clone());
    if !internal_fns.contains(&key) {
      continue;
    }
    let Some(bplan) = analyze_counted_list_builder(pfn) else {
      continue;
    };
    if !matches!(bplan.elem_ty.as_ref(), CalcitTypeAnnotation::Bool) {
      continue;
    }
    let mut call_count = 0usize;
    let mut all_ok = true;
    for &(_, _, caller_fn) in fn_entries {
      if !caller_fn
        .body
        .iter()
        .all(|e| check_producer_call_sites_in_expr(e, &key, bplan.i_pos, bplan.acc_pos, &mut call_count))
      {
        all_ok = false;
        break;
      }
    }
    if all_ok {
      for impl_entry in &registry.impl_method_fns {
        if !impl_entry
          .func
          .body
          .iter()
          .all(|e| check_producer_call_sites_in_expr(e, &key, bplan.i_pos, bplan.acc_pos, &mut call_count))
        {
          all_ok = false;
          break;
        }
      }
    }
    if all_ok {
      for lam in &registry.lambdas {
        if !lam
          .func
          .body
          .iter()
          .all(|e| check_producer_call_sites_in_expr(e, &key, bplan.i_pos, bplan.acc_pos, &mut call_count))
        {
          all_ok = false;
          break;
        }
      }
    }
    if all_ok && call_count > 0 {
      candidates.push(key);
    }
  }

  for cand in candidates {
    let mut comp_fns: HashSet<(String, String)> = HashSet::new();
    let mut comp_locals: HashMap<(String, String), HashSet<PerceusLocal>> = HashMap::new();
    comp_fns.insert(cand.clone());

    let mut valid = true;
    for _iter in 0..16 {
      let mut vctx = PackedValidateCtx {
        fn_map: &fn_map,
        internal_fns: &internal_fns,
        comp_fns: &mut comp_fns,
        comp_locals: &mut comp_locals,
        changed: false,
      };
      for &(ref ns, ref def, pfn) in fn_entries {
        let fn_key = (ns.clone(), def.clone());
        if fn_key == cand {
          continue;
        }
        let tail_produces_packed = pfn.body.last().is_some_and(|e| vctx.expr_produces_packed(&fn_key, e));
        let sink = if tail_produces_packed {
          if !internal_fns.contains(&fn_key) {
            valid = false;
            break;
          }
          vctx.mark_packed_fn(&fn_key);
          SinkKind::PackedValue
        } else {
          SinkKind::None
        };
        if !vctx.validate_block(&fn_key, Some(pfn), &pfn.body, sink) {
          valid = false;
          break;
        }
      }
      if !valid {
        break;
      }
      let dummy_key = (String::new(), String::new());
      for impl_entry in &registry.impl_method_fns {
        if !vctx.validate_block(&dummy_key, None, &impl_entry.func.body, SinkKind::None) {
          valid = false;
          break;
        }
      }
      if !valid {
        break;
      }
      for lam in &registry.lambdas {
        if !vctx.validate_block(&dummy_key, None, &lam.func.body, SinkKind::None) {
          valid = false;
          break;
        }
      }
      if !valid || !vctx.changed {
        break;
      }
    }

    if valid {
      plan.packed_return_fns.insert(cand);
      for (k, locs) in comp_locals {
        plan.packed_fn_locals.entry(k).or_default().extend(locs);
      }
    }
  }

  plan
}

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn is_packed_bool_expr(&self, expr: &PerceusExpr) -> bool {
    let Some(packed) = self.packed_bool_locals else {
      return false;
    };
    peel_dup_local(expr).is_some_and(|loc| packed.contains(&loc))
  }

  /// Emits an all-paths 1-byte `DESC_BUFFER` counted builder for a validated non-escaping
  /// `List Bool` producer (`packed_return_fns`).
  pub(in crate::perceus_codegen) fn emit_packed_bool_builder_fn(
    &mut self,
    perceus_fn: &PerceusFn,
    plan: &CountedListBuilderPlan<'_>,
  ) -> Result<(), PerceusCodegenError> {
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    let i_wasm = self.param_base + (plan.i_pos as u32);
    let acc_wasm = self.param_base + (plan.acc_pos as u32);

    self.emit_rc_drop(acc_wasm);

    let lim_f64 = self.alloc_local(ValType::F64);
    match plan.limit {
      BuilderLimit::Const(c) => {
        self.emit(Instruction::F64Const(Ieee64::from(c)));
        self.emit(Instruction::LocalSet(lim_f64));
      }
      BuilderLimit::Param(lp) => {
        self.emit(Instruction::LocalGet(self.param_base + (lp as u32)));
        self.emit(Instruction::LocalSet(lim_f64));
      }
    }

    self.emit(Instruction::LocalGet(i_wasm));
    self.emit(Instruction::LocalGet(lim_f64));
    self.emit(if plan.inclusive_end {
      Instruction::F64Gt
    } else {
      Instruction::F64Ge
    });
    self.emit(Instruction::If(BlockType::Result(ret_ty)));
    self.block_depth += 1;
    {
      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let dst = self.emit_alloc_bytes_of_len(zero, DESC_BUFFER);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(acc_wasm));
      self.emit_expr(plan.then_branch)?;
    }
    self.emit(Instruction::Else);
    {
      let diff_f64 = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(lim_f64));
      self.emit(Instruction::LocalGet(i_wasm));
      self.emit(Instruction::F64Sub);
      self.emit(Instruction::LocalTee(diff_f64));
      self.emit(Instruction::F64Const(Ieee64::from(2_147_483_600.0)));
      self.emit(Instruction::F64Le);
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let count_i32 = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(diff_f64));
      if plan.inclusive_end {
        self.emit(Instruction::F64Floor);
        self.emit(Instruction::I32TruncF64U);
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
      } else {
        self.emit(Instruction::F64Ceil);
        self.emit(Instruction::I32TruncF64U);
      }
      self.emit(Instruction::LocalSet(count_i32));

      let dst = self.emit_alloc_bytes_of_len(count_i32, DESC_BUFFER);
      self.emit_builder_fill_loop(perceus_fn, plan, i_wasm, count_i32, dst, true)?;

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(acc_wasm));
      self.emit_expr(plan.then_branch)?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Emits a runtime-guarded pre-allocated builder fast path for regular `List<E>`,
  /// falling back to `emit_fallback` when `acc` is non-empty, shared, or bounds are out of range.
  pub(in crate::perceus_codegen) fn emit_guarded_counted_list_builder_fn<F>(
    &mut self,
    perceus_fn: &PerceusFn,
    plan: &CountedListBuilderPlan<'_>,
    emit_fallback: F,
  ) -> Result<(), PerceusCodegenError>
  where
    F: FnOnce(&mut Self) -> Result<(), PerceusCodegenError>,
  {
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    let i_wasm = self.param_base + (plan.i_pos as u32);
    let acc_wasm = self.param_base + (plan.acc_pos as u32);

    let start_i64 = self.alloc_local(ValType::I64);
    let lim_i64 = self.alloc_local(ValType::I64);
    let count_i64 = self.alloc_local(ValType::I64);

    // Guard 1: `acc.len == 0 && acc.rc == 1`
    self.emit(Instruction::LocalGet(acc_wasm));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Eqz);

    self.emit(Instruction::LocalGet(acc_wasm));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::I32And);

    // Guard 2: `start` is exact integer in `[-16_777_216, 16_777_216]` and not `-0.0`
    self.emit(Instruction::LocalGet(i_wasm));
    self.emit(Instruction::I64TruncSatF64S);
    self.emit(Instruction::LocalTee(start_i64));
    self.emit(Instruction::F64ConvertI64S);
    self.emit(Instruction::LocalGet(i_wasm));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(start_i64));
    self.emit(Instruction::I64Const(16_777_216));
    self.emit(Instruction::I64Add);
    self.emit(Instruction::I64Const(33_554_432));
    self.emit(Instruction::I64LeU);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(i_wasm));
    self.emit(Instruction::I64ReinterpretF64);
    self.emit(Instruction::I64Const(i64::MIN));
    self.emit(Instruction::I64Ne);
    self.emit(Instruction::I32And);

    // Guard 3: `limit` is exact integer in `[-16_777_216, 16_777_216]`
    match plan.limit {
      BuilderLimit::Const(c) => {
        let c_i64 = c as i64;
        if (c_i64 as f64) == c && (-16_777_216..=16_777_216).contains(&c_i64) {
          self.emit(Instruction::I64Const(c_i64));
          self.emit(Instruction::LocalSet(lim_i64));
        } else {
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32And);
        }
      }
      BuilderLimit::Param(lp) => {
        let lim_wasm = self.param_base + (lp as u32);
        self.emit(Instruction::LocalGet(lim_wasm));
        self.emit(Instruction::I64TruncSatF64S);
        self.emit(Instruction::LocalTee(lim_i64));
        self.emit(Instruction::F64ConvertI64S);
        self.emit(Instruction::LocalGet(lim_wasm));
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32And);

        self.emit(Instruction::LocalGet(lim_i64));
        self.emit(Instruction::I64Const(16_777_216));
        self.emit(Instruction::I64Add);
        self.emit(Instruction::I64Const(33_554_432));
        self.emit(Instruction::I64LeU);
        self.emit(Instruction::I32And);
      }
    }

    // Guard 4: `0 < count <= 16_777_216`
    self.emit(Instruction::LocalGet(lim_i64));
    self.emit(Instruction::LocalGet(start_i64));
    self.emit(Instruction::I64Sub);
    if plan.inclusive_end {
      self.emit(Instruction::I64Const(1));
      self.emit(Instruction::I64Add);
    }
    self.emit(Instruction::LocalTee(count_i64));
    self.emit(Instruction::I64Const(1));
    self.emit(Instruction::I64Sub);
    self.emit(Instruction::I64Const(16_777_215));
    self.emit(Instruction::I64LeU);
    self.emit(Instruction::I32And);

    self.emit(Instruction::If(BlockType::Result(ret_ty)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(acc_wasm);
      let count_i32 = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(count_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(count_i32));

      let desc_id = if plan.elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
      let dst = self.emit_alloc_list_of_len(count_i32, desc_id);
      self.emit_builder_fill_loop(perceus_fn, plan, i_wasm, count_i32, dst, false)?;

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(acc_wasm));
      self.emit_expr(plan.then_branch)?;
    }
    self.emit(Instruction::Else);
    {
      emit_fallback(self)?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_builder_fill_loop(
    &mut self,
    perceus_fn: &PerceusFn,
    plan: &CountedListBuilderPlan<'_>,
    i_wasm: u32,
    count_i32: u32,
    dst: u32,
    packed_bool: bool,
  ) -> Result<(), PerceusCodegenError> {
    let k_i32 = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(k_i32));

    let i_param_local = perceus_fn.params[plan.i_pos].local();
    let elem_uses_i = expr_mentions_local_or_control(plan.elem_expr, &i_param_local);

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(k_i32));
      self.emit(Instruction::LocalGet(count_i32));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let elem_tmp = self.alloc_local(plan.elem_val_ty);
      self.emit_expr(plan.elem_expr)?;
      self.emit(Instruction::LocalSet(elem_tmp));

      if packed_bool {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(k_i32));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::I32Store8(mem_u8(12)));
      } else {
        self.emit_slot_addr(dst, k_i32, 3);
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit_store_slot(16, plan.elem_val_ty);
      }

      if elem_uses_i {
        self.emit(Instruction::LocalGet(i_wasm));
        self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        self.emit(Instruction::F64Add);
        self.emit(Instruction::LocalSet(i_wasm));
      }

      self.emit_inc_i32(k_i32);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;
    Ok(())
  }
}
