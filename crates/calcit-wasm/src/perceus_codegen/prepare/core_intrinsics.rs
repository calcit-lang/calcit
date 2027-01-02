//! Static enum folding, HTTP/realtime scoping, core intrinsic registry, and nil-spread validation.

use super::*;

pub(in crate::perceus_codegen) fn collect_direct_def_refs_in_typed_expr(expr: &TypedExpr, out: &mut HashSet<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => {
      out.insert((ns.clone(), def.clone()));
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert((callee_ns.clone(), callee_def.clone()));
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_def_refs_in_typed_expr(init, out);
      for e in body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_def_refs_in_typed_expr(cond, out);
      collect_direct_def_refs_in_typed_expr(then_branch, out);
      collect_direct_def_refs_in_typed_expr(else_branch, out);
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items)
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        collect_direct_def_refs_in_typed_expr(it, out);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      collect_direct_def_refs_in_typed_expr(inner, out);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_def_refs_in_typed_expr(k, out);
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_direct_def_refs_in_typed_expr(v, out);
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      for u in updates {
        collect_direct_def_refs_in_typed_expr(&u.value, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_def_refs_in_typed_expr(scrutinee, out);
      for arm in arms {
        collect_direct_def_refs_in_typed_expr(&arm.body, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_def_refs_in_typed_expr(target, out);
      collect_direct_def_refs_in_typed_expr(value, out);
    }
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(callee, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_def_refs_in_typed_expr(trait_ref, out);
      collect_direct_def_refs_in_typed_expr(receiver, out);
      for a in args {
        collect_direct_def_refs_in_typed_expr(a, out);
      }
    }
    TypedExprKind::Lambda(inner_fn) => {
      for e in &inner_fn.body {
        collect_direct_def_refs_in_typed_expr(e, out);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

fn alloc_fold_param(
  prefix: &str,
  ty: Arc<CalcitTypeAnnotation>,
  alloc: &mut calcit_core::typed_ir::FreshLocalAlloc,
) -> Option<TypedParam> {
  let idx = alloc.alloc()?;
  Some(TypedParam {
    sym: Arc::from(format!("__fold_{prefix}_{idx}")),
    idx,
    ty,
  })
}

fn is_option_none(expr: &TypedExpr) -> bool {
  matches!(
    &expr.kind,
    TypedExprKind::EnumConstruct { variant, payloads, .. }
      if variant.ref_str() == "none" && payloads.is_empty()
  )
}

fn is_option_some_single(expr: &TypedExpr) -> bool {
  matches!(
    &expr.kind,
    TypedExprKind::EnumConstruct { variant, payloads, .. }
      if variant.ref_str() == "some" && payloads.len() == 1
  )
}

/// Returns `Some(true)` if `expr` is `If { then: EnumConstruct(:some, [p]), else: EnumConstruct(:none, []) }`,
/// `Some(false)` if `expr` is `If { then: EnumConstruct(:none, []), else: EnumConstruct(:some, [p]) }`,
/// or `None` otherwise.
fn option_if_some_in_then(expr: &TypedExpr) -> Option<bool> {
  let TypedExprKind::If {
    then_branch, else_branch, ..
  } = &expr.kind
  else {
    return None;
  };
  if is_option_some_single(then_branch) && is_option_none(else_branch) {
    Some(true)
  } else if is_option_none(then_branch) && is_option_some_single(else_branch) {
    Some(false)
  } else {
    None
  }
}

fn expr_mentions_local(expr: &TypedExpr, key: &(Arc<str>, u16)) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => *idx == key.1 && *sym == key.0,
    TypedExprKind::Let { binding, .. } if binding.idx == key.1 && binding.sym == key.0 => true,
    TypedExprKind::Match { arms, .. }
      if arms.iter().any(|arm| match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == key.1 && b.sym == key.0),
        TypedMatchPattern::Wildcard => false,
      }) =>
    {
      true
    }
    TypedExprKind::Lambda(lfn)
      if lfn.params.iter().any(|p| p.idx == key.1 && p.sym == key.0)
        || lfn.rest_param.as_ref().is_some_and(|rp| rp.idx == key.1 && rp.sym == key.0) =>
    {
      true
    }
    _ => {
      let mut found = false;
      expr.for_each_child(|child| {
        if !found && expr_mentions_local(child, key) {
          found = true;
        }
      });
      found
    }
  }
}

fn arms_mention_local(arms: &[calcit_core::typed_ir::TypedMatchArm], key: &(Arc<str>, u16)) -> bool {
  arms.iter().any(|arm| {
    let bound_in_pat = match &arm.pattern {
      TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == key.1 && b.sym == key.0),
      TypedMatchPattern::Wildcard => false,
    };
    bound_in_pat || expr_mentions_local(&arm.body, key)
  })
}

fn fold_let_body_with_known(
  binding: &TypedParam,
  init: &TypedExpr,
  body: &mut [TypedExpr],
  known_unit_variants: &mut HashMap<(Arc<str>, u16), EdnTag>,
  next_synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  let key = (binding.sym.clone(), binding.idx);
  let prev = if let TypedExprKind::EnumConstruct { variant, payloads, .. } = &init.kind
    && payloads.is_empty()
  {
    known_unit_variants.insert(key.clone(), variant.clone())
  } else {
    known_unit_variants.remove(&key)
  };
  for e in body {
    fold_static_enum_matches_in_expr(e, known_unit_variants, next_synth_idx);
  }
  match prev {
    Some(v) => {
      known_unit_variants.insert(key, v);
    }
    None => {
      known_unit_variants.remove(&key);
    }
  }
}

fn build_fused_option_unwrap_or(
  result_ty: Arc<CalcitTypeAnnotation>,
  location: Option<Arc<calcit_core::calcit::NodeLocation>>,
  opt_if: TypedExpr,
  some_in_then: bool,
  def_expr: TypedExpr,
  def_tmp: TypedParam,
) -> TypedExpr {
  let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = opt_if.kind
  else {
    unreachable!("option_if_some_in_then verified If")
  };
  let some_branch = if some_in_then { then_branch } else { else_branch };
  let TypedExprKind::EnumConstruct { mut payloads, .. } = some_branch.kind else {
    unreachable!("option_if_some_in_then verified :some EnumConstruct")
  };
  let payload = payloads.pop().expect("option_if_some_in_then verified single payload");
  let def_local = TypedExpr {
    ty: def_tmp.ty.clone(),
    kind: TypedExprKind::Local {
      sym: def_tmp.sym.clone(),
      idx: def_tmp.idx,
    },
    location: def_expr.location.clone(),
  };
  let (new_then, new_else) = if some_in_then { (payload, def_local) } else { (def_local, payload) };
  let fused_if = TypedExpr {
    ty: result_ty.clone(),
    kind: TypedExprKind::If {
      cond,
      then_branch: Box::new(new_then),
      else_branch: Box::new(new_else),
    },
    location: location.clone(),
  };
  TypedExpr {
    ty: result_ty,
    kind: TypedExprKind::Let {
      binding: def_tmp,
      init: Box::new(def_expr),
      body: vec![fused_if],
    },
    location,
  }
}

pub(in crate::perceus_codegen) fn fold_static_enum_matches_in_expr(
  expr: &mut TypedExpr,
  known_unit_variants: &mut HashMap<(Arc<str>, u16), EdnTag>,
  next_synth_idx: &mut calcit_core::typed_ir::FreshLocalAlloc,
) {
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      fold_static_enum_matches_in_expr(init, known_unit_variants, next_synth_idx);
      fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fold_static_enum_matches_in_expr(scrutinee, known_unit_variants, next_synth_idx);

      // Float single-body `Let` out of `Match.scrutinee` when its binding is not captured/bound in `arms`.
      let can_float_let = if let TypedExprKind::Let { binding, body, .. } = &scrutinee.kind {
        body.len() == 1 && !arms_mention_local(arms, &(binding.sym.clone(), binding.idx))
      } else {
        false
      };
      if can_float_let {
        let TypedExprKind::Match { scrutinee, enum_def, arms } =
          std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!()
        };
        let TypedExprKind::Let { binding, init, mut body } = scrutinee.kind else {
          unreachable!()
        };
        let inner_scrutinee = body.pop().expect("single-body Let");
        let inner_match = TypedExpr {
          ty: expr.ty.clone(),
          kind: TypedExprKind::Match {
            scrutinee: Box::new(inner_scrutinee),
            enum_def,
            arms,
          },
          location: expr.location.clone(),
        };
        expr.kind = TypedExprKind::Let {
          binding,
          init,
          body: vec![inner_match],
        };
        if let TypedExprKind::Let { binding, init, body } = &mut expr.kind {
          fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
        }
        return;
      }

      // Fold `Match` over a known unit-variant `Local`.
      if let TypedExprKind::Local { sym, idx } = &scrutinee.kind
        && let Some(tag) = known_unit_variants.get(&(sym.clone(), *idx)).cloned()
        && let Some(matched_idx) = arms.iter().position(|arm| match &arm.pattern {
          TypedMatchPattern::Variant {
            tag: arm_tag, bindings, ..
          } => *arm_tag == tag && bindings.is_empty(),
          TypedMatchPattern::Wildcard => true,
        })
      {
        let mut chosen = arms.swap_remove(matched_idx).body;
        fold_static_enum_matches_in_expr(&mut chosen, known_unit_variants, next_synth_idx);
        *expr = chosen;
        return;
      }

      // Fold `Match` over `EnumConstruct` with 0 or 1 payload (`bindings.len() == payloads.len()`).
      if let TypedExprKind::EnumConstruct { variant, payloads, .. } = &scrutinee.kind
        && payloads.len() <= 1
        && let Some(matched_idx) = arms.iter().position(|arm| match &arm.pattern {
          TypedMatchPattern::Variant {
            tag: arm_tag, bindings, ..
          } => *arm_tag == *variant && bindings.len() == payloads.len(),
          TypedMatchPattern::Wildcard => payloads.is_empty(),
        })
      {
        let TypedExprKind::Match { scrutinee, mut arms, .. } =
          std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!()
        };
        let chosen_arm = arms.swap_remove(matched_idx);
        let TypedExprKind::EnumConstruct { mut payloads, .. } = scrutinee.kind else {
          unreachable!()
        };
        if payloads.is_empty() {
          let mut chosen = chosen_arm.body;
          fold_static_enum_matches_in_expr(&mut chosen, known_unit_variants, next_synth_idx);
          *expr = chosen;
        } else {
          let payload = payloads.pop().expect("single payload");
          let TypedMatchPattern::Variant { mut bindings, .. } = chosen_arm.pattern else {
            unreachable!("single-payload match only selects Variant pattern")
          };
          let binding = bindings.pop().expect("single binding");
          expr.ty = chosen_arm.body.ty.clone();
          expr.kind = TypedExprKind::Let {
            binding,
            init: Box::new(payload),
            body: vec![chosen_arm.body],
          };
          if let TypedExprKind::Let { binding, init, body } = &mut expr.kind {
            fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
          }
        }
        return;
      }

      // Fold `Match` over `If { cond, :some [p], :none [] }` (in either branch order) directly into `If`.
      if let Some(some_in_then) = option_if_some_in_then(scrutinee) {
        let some_arm_idx = arms.iter().position(|arm| match &arm.pattern {
          TypedMatchPattern::Variant { tag, bindings, .. } => tag.ref_str() == "some" && bindings.len() == 1,
          TypedMatchPattern::Wildcard => true,
        });
        let none_arm_idx = arms.iter().position(|arm| match &arm.pattern {
          TypedMatchPattern::Variant { tag, bindings, .. } => tag.ref_str() == "none" && bindings.is_empty(),
          TypedMatchPattern::Wildcard => true,
        });
        if let (Some(si), Some(ni)) = (some_arm_idx, none_arm_idx)
          && si != ni
        {
          let TypedExprKind::Match { scrutinee, mut arms, .. } =
            std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
          else {
            unreachable!()
          };
          let (some_arm, mut none_arm) = if si > ni {
            let sa = arms.swap_remove(si);
            let na = arms.swap_remove(ni);
            (sa, na)
          } else {
            let na = arms.swap_remove(ni);
            let sa = arms.swap_remove(si);
            (sa, na)
          };
          let TypedExprKind::If {
            cond,
            then_branch,
            else_branch,
          } = scrutinee.kind
          else {
            unreachable!()
          };
          let some_ctor = if some_in_then { then_branch } else { else_branch };
          let TypedExprKind::EnumConstruct { mut payloads, .. } = some_ctor.kind else {
            unreachable!()
          };
          let payload = payloads.pop().expect("single :some payload");

          let mut some_branch = match some_arm.pattern {
            TypedMatchPattern::Variant { mut bindings, .. } => {
              let some_binding = bindings.pop().expect("single :some binding");
              TypedExpr {
                ty: some_arm.body.ty.clone(),
                kind: TypedExprKind::Let {
                  binding: some_binding,
                  init: Box::new(payload),
                  body: vec![some_arm.body],
                },
                location: expr.location.clone(),
              }
            }
            TypedMatchPattern::Wildcard => TypedExpr {
              ty: some_arm.body.ty.clone(),
              kind: TypedExprKind::Do(vec![payload, some_arm.body]),
              location: expr.location.clone(),
            },
          };

          match &mut some_branch.kind {
            TypedExprKind::Let { binding, init, body } => {
              fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
            }
            TypedExprKind::Do(items) => {
              if let Some(last) = items.last_mut() {
                fold_static_enum_matches_in_expr(last, known_unit_variants, next_synth_idx);
              }
            }
            _ => unreachable!(),
          }
          fold_static_enum_matches_in_expr(&mut none_arm.body, known_unit_variants, next_synth_idx);

          let (new_then, new_else) = if some_in_then {
            (some_branch, none_arm.body)
          } else {
            (none_arm.body, some_branch)
          };
          expr.kind = TypedExprKind::If {
            cond,
            then_branch: Box::new(new_then),
            else_branch: Box::new(new_else),
          };
          return;
        }
      }

      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings
            .iter()
            .map(|b| {
              let k = (b.sym.clone(), b.idx);
              let prev = known_unit_variants.remove(&k);
              (k, prev)
            })
            .collect::<Vec<_>>(),
          TypedMatchPattern::Wildcard => Vec::new(),
        };
        fold_static_enum_matches_in_expr(&mut arm.body, known_unit_variants, next_synth_idx);
        for (k, prev) in shadowed {
          match prev {
            Some(v) => {
              known_unit_variants.insert(k, v);
            }
            None => {
              known_unit_variants.remove(&k);
            }
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fold_static_enum_matches_in_expr(cond, known_unit_variants, next_synth_idx);
      fold_static_enum_matches_in_expr(then_branch, known_unit_variants, next_synth_idx);
      fold_static_enum_matches_in_expr(else_branch, known_unit_variants, next_synth_idx);

      // Collapse double-`:none` Option `If` trees:
      // `If(c1, :none, If(c2, some_br, :none))` -> `If(If(c1, false, c2), some_br, :none)`.
      let can_collapse = is_option_none(then_branch)
        && matches!(
          &else_branch.kind,
          TypedExprKind::If {
            else_branch: inner_else,
            ..
          } if is_option_none(inner_else)
        );
      if can_collapse {
        let TypedExprKind::If {
          cond: c1,
          else_branch: inner_if,
          ..
        } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!()
        };
        let TypedExprKind::If {
          cond: c2,
          then_branch: some_br,
          else_branch: none_br,
        } = inner_if.kind
        else {
          unreachable!()
        };
        let false_lit = TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Bool),
          TypedExprKind::Literal(TypedLiteral::Bool(false)),
        );
        let combined_cond = TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Bool),
          TypedExprKind::If {
            cond: c1,
            then_branch: Box::new(false_lit),
            else_branch: c2,
          },
        )
        .with_location(expr.location.clone());
        expr.kind = TypedExprKind::If {
          cond: Box::new(combined_cond),
          then_branch: some_br,
          else_branch: none_br,
        };
      }
    }
    TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::Recur(items) => {
      for e in items {
        fold_static_enum_matches_in_expr(e, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let is_opt_unwrap_or = callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "option:unwrap-or" && args.len() == 2;
      let is_opt_unwrap = callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "option:unwrap" && args.len() == 1;
      if is_opt_unwrap_or || is_opt_unwrap {
        fold_static_enum_matches_in_expr(&mut args[0], known_unit_variants, next_synth_idx);
        let can_float_let = if let TypedExprKind::Let { binding, body, .. } = &args[0].kind {
          let key = (binding.sym.clone(), binding.idx);
          body.len() == 1 && !args[1..].iter().any(|a| expr_mentions_local(a, &key))
        } else {
          false
        };
        if can_float_let {
          let TypedExprKind::CallDirect {
            callee_ns,
            callee_def,
            mut args,
          } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
          else {
            unreachable!()
          };
          let arg0 = args.remove(0);
          let TypedExprKind::Let { binding, init, mut body } = arg0.kind else {
            unreachable!()
          };
          let inner_arg0 = body.pop().expect("single-body Let");
          args.insert(0, inner_arg0);
          let inner_call = TypedExpr {
            ty: expr.ty.clone(),
            kind: TypedExprKind::CallDirect {
              callee_ns,
              callee_def,
              args,
            },
            location: expr.location.clone(),
          };
          expr.kind = TypedExprKind::Let {
            binding,
            init,
            body: vec![inner_call],
          };
          if let TypedExprKind::Let { binding, init, body } = &mut expr.kind {
            fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
          }
          return;
        }
        for a in &mut args[1..] {
          fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
        }
        if is_opt_unwrap_or
          && let Some(some_in_then) = option_if_some_in_then(&args[0])
          && let Some(def_tmp) = alloc_fold_param("opt_def", args[1].ty.clone(), next_synth_idx)
        {
          let TypedExprKind::CallDirect { mut args, .. } =
            std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
          else {
            unreachable!()
          };
          let def_expr = args.pop().expect("default arg");
          let opt_if = args.pop().expect("option arg");
          *expr = build_fused_option_unwrap_or(expr.ty.clone(), expr.location.clone(), opt_if, some_in_then, def_expr, def_tmp);
        }
      } else {
        for a in args {
          fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
        }
      }
    }
    TypedExprKind::CallProc { args, .. } => {
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      fold_static_enum_matches_in_expr(callee, known_unit_variants, next_synth_idx);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      fold_static_enum_matches_in_expr(receiver, known_unit_variants, next_synth_idx);
      let clean_method = method.trim_start_matches('.').trim_start_matches(':');
      let is_unwrap_or = clean_method == "unwrap-or" && args.len() == 1;
      let is_unwrap = clean_method == "unwrap" && args.is_empty();
      if is_unwrap_or || is_unwrap {
        let can_float_let = if let TypedExprKind::Let { binding, body, .. } = &receiver.kind {
          let key = (binding.sym.clone(), binding.idx);
          body.len() == 1 && !args.iter().any(|a| expr_mentions_local(a, &key))
        } else {
          false
        };
        if can_float_let {
          let TypedExprKind::CallMethod { receiver, method, args } =
            std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
          else {
            unreachable!()
          };
          let TypedExprKind::Let { binding, init, mut body } = receiver.kind else {
            unreachable!()
          };
          let inner_recv = body.pop().expect("single-body Let");
          let inner_call = TypedExpr {
            ty: expr.ty.clone(),
            kind: TypedExprKind::CallMethod {
              receiver: Box::new(inner_recv),
              method,
              args,
            },
            location: expr.location.clone(),
          };
          expr.kind = TypedExprKind::Let {
            binding,
            init,
            body: vec![inner_call],
          };
          if let TypedExprKind::Let { binding, init, body } = &mut expr.kind {
            fold_let_body_with_known(binding, init, body, known_unit_variants, next_synth_idx);
          }
          return;
        }
      }
      for a in args.iter_mut() {
        fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
      }
      if is_unwrap_or
        && let Some(some_in_then) = option_if_some_in_then(receiver)
        && let Some(def_tmp) = alloc_fold_param("opt_def", args[0].ty.clone(), next_synth_idx)
      {
        let TypedExprKind::CallMethod { receiver, mut args, .. } =
          std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!()
        };
        let def_expr = args.pop().expect("default arg");
        *expr = build_fused_option_unwrap_or(expr.ty.clone(), expr.location.clone(), *receiver, some_in_then, def_expr, def_tmp);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fold_static_enum_matches_in_expr(trait_ref, known_unit_variants, next_synth_idx);
      fold_static_enum_matches_in_expr(receiver, known_unit_variants, next_synth_idx);
      for a in args {
        fold_static_enum_matches_in_expr(a, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fold_static_enum_matches_in_expr(k, known_unit_variants, next_synth_idx);
        fold_static_enum_matches_in_expr(v, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fold_static_enum_matches_in_expr(v, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      fold_static_enum_matches_in_expr(inner, known_unit_variants, next_synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants, next_synth_idx);
      for u in updates {
        fold_static_enum_matches_in_expr(&mut u.value, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fold_static_enum_matches_in_expr(target, known_unit_variants, next_synth_idx);
      fold_static_enum_matches_in_expr(value, known_unit_variants, next_synth_idx);
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        fold_static_enum_matches_in_expr(p, known_unit_variants, next_synth_idx);
      }
    }
    TypedExprKind::Lambda(inner) => {
      let mut lambda_known = HashMap::new();
      for e in &mut inner.body {
        fold_static_enum_matches_in_expr(e, &mut lambda_known, next_synth_idx);
      }
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
}

pub(in crate::perceus_codegen) fn fold_static_type_predicates_in_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            fold_static_type_predicates_in_expr(e);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          fold_static_type_predicates_in_expr(init);
        }
        TypedDefKind::Const(init) => {
          fold_static_type_predicates_in_expr(init);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m) in &mut impl_def.methods {
            fold_static_type_predicates_in_expr(m);
          }
        }
        _ => {}
      }
    }
  }
}

fn eval_type_predicate_on_concrete_ty(pred: &str, raw_ty: &CalcitTypeAnnotation) -> Option<bool> {
  let unwrapped = unwrap_schema_alias(raw_ty);
  let ty = unwrapped.as_deref().unwrap_or(raw_ty);
  match ty {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::Any
    | CalcitTypeAnnotation::Never
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::TypeSlot(_)
    | CalcitTypeAnnotation::Nullable(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::OpenFamily(_)
    | CalcitTypeAnnotation::AssocType(_, _, _)
    | CalcitTypeAnnotation::JsObject
    | CalcitTypeAnnotation::JsPromise(_)
    | CalcitTypeAnnotation::Union(_)
    | CalcitTypeAnnotation::TypeRef(_, _) => return None,
    _ => {}
  }

  let res = match pred {
    "nil?" => match ty {
      CalcitTypeAnnotation::Nil => true,
      CalcitTypeAnnotation::Unit => return None,
      _ => false,
    },
    "number?" => matches!(ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)),
    "string?" => matches!(ty, CalcitTypeAnnotation::String),
    "bool?" => matches!(ty, CalcitTypeAnnotation::Bool),
    "tag?" => matches!(ty, CalcitTypeAnnotation::Tag),
    "symbol?" => matches!(ty, CalcitTypeAnnotation::Symbol),
    "list?" => matches!(ty, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)),
    "map?" => matches!(ty, CalcitTypeAnnotation::Map(_, _)),
    "set?" => matches!(ty, CalcitTypeAnnotation::Set(_)),
    "fn?" => matches!(ty, CalcitTypeAnnotation::Fn(_)),
    "struct?" => matches!(ty, CalcitTypeAnnotation::Struct(_, _)),
    "enum?" => matches!(ty, CalcitTypeAnnotation::Enum(_, _)),
    "tuple?" => matches!(ty, CalcitTypeAnnotation::Tuple(_)),
    "ref?" => matches!(ty, CalcitTypeAnnotation::Ref(_, _)),
    "buffer?" => matches!(ty, CalcitTypeAnnotation::Buffer),
    _ => return None,
  };
  Some(res)
}

fn eval_static_type_predicate_cond(expr: &TypedExpr) -> Option<bool> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => eval_static_type_predicate_cond(&args[0]).map(|b| !b),
    TypedExprKind::CallProc { proc, args }
      if args.len() == 1 && matches!(args[0].kind, TypedExprKind::Local { .. } | TypedExprKind::Literal(_)) =>
    {
      let pred = match proc {
        CalcitProc::NilQuestion => "nil?",
        CalcitProc::NumberQuestion => "number?",
        CalcitProc::StringQuestion => "string?",
        CalcitProc::BoolQuestion => "bool?",
        CalcitProc::TagQuestion => "tag?",
        CalcitProc::SymbolQuestion => "symbol?",
        CalcitProc::ListQuestion => "list?",
        CalcitProc::MapQuestion => "map?",
        CalcitProc::SetQuestion => "set?",
        CalcitProc::FnQuestion => "fn?",
        CalcitProc::StructQuestion => "struct?",
        CalcitProc::EnumQuestion => "enum?",
        _ => return None,
      };
      eval_type_predicate_on_concrete_ty(pred, args[0].ty.as_ref())
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core"
      && args.len() == 1
      && matches!(args[0].kind, TypedExprKind::Local { .. } | TypedExprKind::Literal(_)) =>
    {
      eval_type_predicate_on_concrete_ty(callee_def.as_ref(), args[0].ty.as_ref())
    }
    _ => None,
  }
}

fn fold_static_type_predicates_in_expr(expr: &mut TypedExpr) {
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      fold_static_type_predicates_in_expr(init);
      for e in body {
        fold_static_type_predicates_in_expr(e);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fold_static_type_predicates_in_expr(cond);
      if let Some(decision) = eval_static_type_predicate_cond(cond) {
        let orig_ty = expr.ty.clone();
        let TypedExprKind::If {
          then_branch, else_branch, ..
        } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
        else {
          unreachable!();
        };
        let mut chosen = if decision { *then_branch } else { *else_branch };
        fold_static_type_predicates_in_expr(&mut chosen);
        if matches!(chosen.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          chosen.ty = orig_ty;
        }
        *expr = chosen;
        return;
      }
      fold_static_type_predicates_in_expr(then_branch);
      fold_static_type_predicates_in_expr(else_branch);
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
        fold_static_type_predicates_in_expr(x);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      fold_static_type_predicates_in_expr(callee);
      for a in args {
        fold_static_type_predicates_in_expr(a);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      fold_static_type_predicates_in_expr(receiver);
      for a in args {
        fold_static_type_predicates_in_expr(a);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fold_static_type_predicates_in_expr(trait_ref);
      fold_static_type_predicates_in_expr(receiver);
      for a in args {
        fold_static_type_predicates_in_expr(a);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fold_static_type_predicates_in_expr(v);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => fold_static_type_predicates_in_expr(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fold_static_type_predicates_in_expr(target);
      for u in updates {
        fold_static_type_predicates_in_expr(&mut u.value);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fold_static_type_predicates_in_expr(k);
        fold_static_type_predicates_in_expr(v);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fold_static_type_predicates_in_expr(scrutinee);
      for arm in arms {
        fold_static_type_predicates_in_expr(&mut arm.body);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &mut func.body {
        fold_static_type_predicates_in_expr(e);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fold_static_type_predicates_in_expr(target);
      fold_static_type_predicates_in_expr(value);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(fold_static_type_predicates_in_expr);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

pub(in crate::perceus_codegen) fn fold_static_enum_matches_in_typed_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut known = HashMap::new();
      let mut next_synth_idx = calcit_core::typed_ir::FreshLocalAlloc::for_def(def);
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            fold_static_enum_matches_in_expr(e, &mut known, &mut next_synth_idx);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          fold_static_enum_matches_in_expr(init, &mut known, &mut next_synth_idx);
        }
        TypedDefKind::Const(e) => {
          fold_static_enum_matches_in_expr(e, &mut known, &mut next_synth_idx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m) in &mut impl_def.methods {
            fold_static_enum_matches_in_expr(m, &mut known, &mut next_synth_idx);
          }
        }
        _ => {}
      }
    }
  }
}

pub(in crate::perceus_codegen) fn prune_unreachable_http_functions(program: &mut TypedProgram, options: &PerceusWasmOptions) {
  let Some((entry_ns, entry_def)) = options.entry.as_ref() else {
    return;
  };
  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  let entry_key = (Arc::from(entry_ns.as_str()), Arc::from(entry_def.as_str()));
  if reached.insert(entry_key.clone()) {
    queue.push(entry_key);
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let is_root = matches!(
        &def.kind,
        TypedDefKind::GlobalRef { .. } | TypedDefKind::Const(_) | TypedDefKind::ImplDef(_)
      ) || matches!(
        &def.kind,
        TypedDefKind::Function(tf) if matches!(tf.export_kind, TypedExportKind::WasmExport { .. })
      );
      if is_root {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m, &mut edges);
        }
      }
      _ => {}
    }
    for edge in edges {
      if reached.insert(edge.clone()) {
        queue.push(edge);
      }
    }
  }
  for (ns, module) in &mut program.modules {
    module.defs.retain(|def_name, def| match &def.kind {
      TypedDefKind::Function(tf) if matches!(tf.export_kind, TypedExportKind::Normal) => {
        reached.contains(&(ns.clone(), def_name.clone()))
      }
      _ => true,
    });
  }
}

pub(in crate::perceus_codegen) fn scope_realtime_foreign_exports_and_imports(
  program: &TypedProgram,
  options: &PerceusWasmOptions,
) -> TypedProgram {
  let Some((entry_ns, _)) = options.entry.as_ref() else {
    return program.clone();
  };
  if !options.wasi
    || !matches!(
      options.world,
      crate::WasiWorld::Realtime | crate::WasiWorld::Component | crate::WasiWorld::Http
    )
    || entry_ns.is_empty()
  {
    return program.clone();
  }
  let is_entry_pkg = |ns: &str| -> bool {
    if let Some(owned) = options.entry_package_namespaces.as_ref() {
      owned.contains(ns)
    } else {
      crate::realtime_server::same_package(ns, entry_ns)
    }
  };
  let has_foreign = program.modules.keys().any(|ns| !is_entry_pkg(ns));
  if !has_foreign {
    return program.clone();
  }

  let mut reached: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = Vec::new();
  for (ns, module) in &program.modules {
    let in_entry_pkg = is_entry_pkg(ns);
    for (def_name, def) in &module.defs {
      // Seed entry-package definitions plus all unconditionally retained foreign
      // definitions (such as `defimpl` methods and helper functions) so any foreign
      // `defwasm-export` / `defwasm-import` they call is retained rather than pruned.
      let is_foreign_prunable = !in_entry_pkg
        && matches!(
          &def.kind,
          TypedDefKind::Function(tf)
            if matches!(
              tf.export_kind,
              TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
            )
        );
      if !is_foreign_prunable {
        let key = (ns.clone(), def_name.clone());
        if reached.insert(key.clone()) {
          queue.push(key);
        }
      }
    }
  }
  while let Some((cur_ns, cur_def)) = queue.pop() {
    let Some(def) = program.modules.get(&cur_ns).and_then(|m| m.defs.get(&cur_def)) else {
      continue;
    };
    let mut edges = HashSet::new();
    match &def.kind {
      TypedDefKind::Function(tf) => {
        for e in &tf.body {
          collect_direct_def_refs_in_typed_expr(e, &mut edges);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => collect_direct_def_refs_in_typed_expr(init, &mut edges),
      TypedDefKind::Const(e) => collect_direct_def_refs_in_typed_expr(e, &mut edges),
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m_expr) in &impl_def.methods {
          collect_direct_def_refs_in_typed_expr(m_expr, &mut edges);
        }
      }
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }
    for next in edges {
      if reached.insert(next.clone()) {
        queue.push(next);
      }
    }
  }

  let mut out = program.clone();
  for (ns, module) in &mut out.modules {
    if is_entry_pkg(ns) {
      continue;
    }
    module.defs.retain(|def_name, def| {
      if let TypedDefKind::Function(tf) = &def.kind
        && matches!(
          tf.export_kind,
          TypedExportKind::WasmExport { .. } | TypedExportKind::WasmImport { .. }
        )
      {
        return reached.contains(&(ns.clone(), def_name.clone()));
      }
      true
    });
    for def in module.defs.values_mut() {
      if let TypedDefKind::Function(tf) = &mut def.kind
        && matches!(tf.export_kind, TypedExportKind::WasmExport { .. })
      {
        tf.export_kind = TypedExportKind::Normal;
      }
    }
  }
  out
}

/// Single source of truth for remaining `calcit.core` direct calls lowered inline
/// by `emit_core_call` after Core IR desugaring (`calcit_core::typed_ir::desugar`).
/// Both `is_perceus_core_intrinsic` and `emit_core_call` dispatch through this enum so they
/// cannot silently drift out of sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::perceus_codegen) enum CoreCallIntrinsic {
  Le,
  Ge,
  Sub,
  Lt,
  Gt,
  Eq,
  Abs,
  Min,
  Max,
  AssertEq,
  Nth,
  Contains,
  Concat,
  Str,
  StrSpaced,
  InternalStrSpaced,
  StdioLine,
  Swap,
  IsRef,
  Repeat,
  DestructList,
  DestructStr,
  JoinString,
  TupleConstruct,
  TupleNth,
  ListMapPair,
  ListFilterPair,
  DecodeMapAs,
  TryParseCirruEdnAs,
  NumberConvert,
  AssertNumeric,
  ApplyProc,
}

impl CoreCallIntrinsic {
  pub(in crate::perceus_codegen) fn from_name(name: &str) -> Option<Self> {
    match name {
      "<=" => Some(Self::Le),
      ">=" => Some(Self::Ge),
      "-" => Some(Self::Sub),
      "<" => Some(Self::Lt),
      ">" => Some(Self::Gt),
      "=" => Some(Self::Eq),
      "abs" => Some(Self::Abs),
      "min" | "&min" => Some(Self::Min),
      "max" | "&max" => Some(Self::Max),
      "assert=" => Some(Self::AssertEq),
      "nth" => Some(Self::Nth),
      "contains?" => Some(Self::Contains),
      "concat" => Some(Self::Concat),
      "str" => Some(Self::Str),
      "str-spaced" => Some(Self::StrSpaced),
      "&str-spaced" => Some(Self::InternalStrSpaced),
      "println" | "echo" | "eprintln" => Some(Self::StdioLine),
      "swap!" => Some(Self::Swap),
      "ref?" => Some(Self::IsRef),
      "repeat" => Some(Self::Repeat),
      "destruct-list" => Some(Self::DestructList),
      "destruct-str" => Some(Self::DestructStr),
      "join-string" => Some(Self::JoinString),
      "&tuple" => Some(Self::TupleConstruct),
      "&tuple:nth" => Some(Self::TupleNth),
      "&list:map-pair" => Some(Self::ListMapPair),
      "&list:filter-pair" => Some(Self::ListFilterPair),
      "decode-map-as" => Some(Self::DecodeMapAs),
      "try-parse-cirru-edn-as" => Some(Self::TryParseCirruEdnAs),
      "number->int8" | "number->int16" | "number->int32" | "number->int64" | "number->uint8" | "number->uint16" | "number->uint32"
      | "number->uint64" | "number->float32" | "number->float64" => Some(Self::NumberConvert),
      "&assert-numeric" => Some(Self::AssertNumeric),
      "&apply-proc" => Some(Self::ApplyProc),
      _ => None,
    }
  }
}

pub(in crate::perceus_codegen) fn is_perceus_core_intrinsic(name: &str) -> bool {
  // Pre-pass / CallDirect-dispatch intrinsics handled outside `emit_core_call`:
  // - `&call-spread`: rewritten in `rewrite_variadic_calls_in_expr`
  matches!(name, "&call-spread")
    || CoreCallIntrinsic::from_name(name).is_some()
    || crate::perceus_codecs::is_codec_core_intrinsic(name)
    || crate::perceus_component::is_wasi_core_intrinsic(name)
}

pub(in crate::perceus_codegen) fn pull_reachable_core_defs_for_perceus(out: &mut TypedProgram) {
  let is_pullable_builtin_ns =
    |ns: &str, def: &str| -> bool { (ns == "calcit.core" && !is_perceus_core_intrinsic(def)) || ns == "calcit.test" };

  let mut refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for module in out.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            collect_direct_def_refs_in_typed_expr(e, &mut refs);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::Const(init) => {
          collect_direct_def_refs_in_typed_expr(init, &mut refs);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, m_expr) in &imp.methods {
            collect_direct_def_refs_in_typed_expr(m_expr, &mut refs);
          }
        }
        _ => {}
      }
    }
  }

  let mut visited: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for ns_name in ["calcit.core", "calcit.test"] {
    if let Some(m) = out.modules.get(ns_name) {
      let ns_arc: Arc<str> = Arc::from(ns_name);
      for def_name in m.defs.keys() {
        visited.insert((ns_arc.clone(), def_name.clone()));
      }
    }
  }

  let mut worklist: Vec<(Arc<str>, Arc<str>)> = refs
    .into_iter()
    .filter(|(ns, def)| is_pullable_builtin_ns(ns.as_ref(), def.as_ref()) && !visited.contains(&(ns.clone(), def.clone())))
    .collect();
  if worklist.is_empty() {
    return;
  }
  worklist.sort();
  worklist.dedup();

  let Ok(compiled) = calcit_core::program::clone_entry_compiled_program_snapshot() else {
    return;
  };
  let mut pulled: BTreeMap<Arc<str>, BTreeMap<Arc<str>, TypedDef>> = BTreeMap::new();

  while let Some((ns, def_name)) = worklist.pop() {
    if !visited.insert((ns.clone(), def_name.clone())) {
      continue;
    }
    let Some(file_entry) = compiled.get(ns.as_ref()) else {
      continue;
    };
    let Some(entry) = file_entry.defs.get(def_name.as_ref()) else {
      continue;
    };
    let Ok(mut lowered) = calcit_core::typed_ir::lower_definition(&ns, &def_name, entry, &compiled) else {
      continue;
    };
    calcit_core::typed_ir::desugar_typed_def(&mut lowered);
    let TypedDefKind::Function(ref tf) = lowered.kind else {
      continue;
    };
    let mut sub_refs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
    for e in &tf.body {
      collect_direct_def_refs_in_typed_expr(e, &mut sub_refs);
    }
    for (sub_ns, sub_def) in sub_refs {
      if is_pullable_builtin_ns(sub_ns.as_ref(), sub_def.as_ref()) && !visited.contains(&(sub_ns.clone(), sub_def.clone())) {
        worklist.push((sub_ns, sub_def));
      }
    }
    pulled.entry(ns).or_default().insert(def_name, lowered);
  }

  for (ns, defs) in pulled {
    let mod_entry = out.modules.entry(ns.clone()).or_insert_with(|| calcit_core::typed_ir::TypedModule {
      namespace: ns,
      defs: BTreeMap::new(),
    });
    for (name, def) in defs {
      mod_entry.defs.entry(name).or_insert(def);
    }
  }
}

pub(in crate::perceus_codegen) fn expr_contains_nil_predicate(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NilQuestion,
      ..
    } => true,
    TypedExprKind::CallDirect { args, .. } => args.iter().any(expr_contains_nil_predicate),
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_contains_nil_predicate(init) || body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_nil_predicate(cond) || expr_contains_nil_predicate(then_branch) || expr_contains_nil_predicate(else_branch),
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => items.iter().any(expr_contains_nil_predicate),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_contains_nil_predicate(k) || expr_contains_nil_predicate(v)),
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => expr_contains_nil_predicate(tuple),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_nil_predicate(v)),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_nil_predicate(target) || updates.iter().any(|u| expr_contains_nil_predicate(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_nil_predicate(scrutinee) || arms.iter().any(|arm| expr_contains_nil_predicate(&arm.body))
    }
    TypedExprKind::ResetRef { target, value } => expr_contains_nil_predicate(target) || expr_contains_nil_predicate(value),
    TypedExprKind::Lambda(lfn) => lfn.body.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallDynamic { callee, args } => expr_contains_nil_predicate(callee) || args.iter().any(expr_contains_nil_predicate),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_contains_nil_predicate(trait_ref) || expr_contains_nil_predicate(receiver) || args.iter().any(expr_contains_nil_predicate)
    }
  }
}

pub(in crate::perceus_codegen) fn check_no_poly_nil_spread_in_expr(
  expr: &TypedExpr,
  caller: &str,
  poly_nil_defs: &HashSet<(Arc<str>, Arc<str>)>,
) -> Result<(), PerceusCodegenError> {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core"
        && callee_def.as_ref() == "&call-spread"
        && let Some(first) = args.first()
        && let TypedExprKind::GlobalRef {
          ns: target_ns,
          def: target_def,
          ..
        } = &first.kind
        && poly_nil_defs.contains(&(target_ns.clone(), target_def.clone()))
      {
        return Err(PerceusCodegenError::new(
          caller.to_owned(),
          format!(
            "E_WASM_TARGET: `{target_ns}/{target_def}` cannot be called through a spread call before its generic argument type is known"
          ),
        ));
      }
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      check_no_poly_nil_spread_in_expr(init, caller, poly_nil_defs)?;
      for e in body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_no_poly_nil_spread_in_expr(cond, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(then_branch, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(else_branch, caller, poly_nil_defs)?;
    }
    TypedExprKind::Do(items)
    | TypedExprKind::Recur(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::EnumConstruct { payloads: items, .. }
    | TypedExprKind::CallProc { args: items, .. } => {
      for it in items {
        check_no_poly_nil_spread_in_expr(it, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        check_no_poly_nil_spread_in_expr(k, caller, poly_nil_defs)?;
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TupleNth { tuple, .. }
    | TypedExprKind::StructFieldGet { target: tuple, .. }
    | TypedExprKind::DynBox { value: tuple, .. }
    | TypedExprKind::AnyBox { value: tuple, .. }
    | TypedExprKind::AnyDowncast { boxed: tuple, .. } => {
      check_no_poly_nil_spread_in_expr(tuple, caller, poly_nil_defs)?;
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        check_no_poly_nil_spread_in_expr(v, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      for u in updates {
        check_no_poly_nil_spread_in_expr(&u.value, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      check_no_poly_nil_spread_in_expr(scrutinee, caller, poly_nil_defs)?;
      for arm in arms {
        check_no_poly_nil_spread_in_expr(&arm.body, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      check_no_poly_nil_spread_in_expr(target, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(value, caller, poly_nil_defs)?;
    }
    TypedExprKind::Lambda(lfn) => {
      for e in &lfn.body {
        check_no_poly_nil_spread_in_expr(e, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      check_no_poly_nil_spread_in_expr(callee, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_no_poly_nil_spread_in_expr(trait_ref, caller, poly_nil_defs)?;
      check_no_poly_nil_spread_in_expr(receiver, caller, poly_nil_defs)?;
      for a in args {
        check_no_poly_nil_spread_in_expr(a, caller, poly_nil_defs)?;
      }
    }
    TypedExprKind::Local { .. }
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => {}
  }
  Ok(())
}

pub(in crate::perceus_codegen) fn validate_no_polymorphic_nil_spread_calls(program: &TypedProgram) -> Result<(), PerceusCodegenError> {
  let mut poly_nil_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind
        && is_polymorphic_template_def(def, tf)
        && tf.body.iter().any(expr_contains_nil_predicate)
      {
        poly_nil_defs.insert((ns.clone(), def_name.clone()));
      }
    }
  }
  if poly_nil_defs.is_empty() {
    return Ok(());
  }
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let caller = format!("{ns}/{def_name}");
      match &def.kind {
        TypedDefKind::Function(tf) => {
          for e in &tf.body {
            check_no_poly_nil_spread_in_expr(e, &caller, &poly_nil_defs)?;
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::Const(init) => {
          check_no_poly_nil_spread_in_expr(init, &caller, &poly_nil_defs)?;
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &impl_def.methods {
            check_no_poly_nil_spread_in_expr(m_expr, &caller, &poly_nil_defs)?;
          }
        }
        _ => {}
      }
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::typed_ir::TypedMatchArm;

  fn num_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn bool_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn opt_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Dynamic)
  }

  fn num_lit(v: f64) -> TypedExpr {
    TypedExpr::new(num_ty(), TypedExprKind::Literal(TypedLiteral::Number(v)))
  }

  fn bool_local(name: &str, idx: u16) -> TypedExpr {
    TypedExpr::new(bool_ty(), TypedExprKind::Local { sym: Arc::from(name), idx })
  }

  fn num_local(name: &str, idx: u16) -> TypedExpr {
    TypedExpr::new(num_ty(), TypedExprKind::Local { sym: Arc::from(name), idx })
  }

  fn num_param(name: &str, idx: u16) -> TypedParam {
    TypedParam {
      sym: Arc::from(name),
      idx,
      ty: num_ty(),
    }
  }

  fn enum_none() -> TypedExpr {
    TypedExpr::new(
      opt_ty(),
      TypedExprKind::EnumConstruct {
        enum_def: None,
        variant: EdnTag::new("none"),
        variant_index: None,
        payloads: vec![],
      },
    )
  }

  fn enum_some(payload: TypedExpr) -> TypedExpr {
    TypedExpr::new(
      opt_ty(),
      TypedExprKind::EnumConstruct {
        enum_def: None,
        variant: EdnTag::new("some"),
        variant_index: None,
        payloads: vec![payload],
      },
    )
  }

  fn contains_enum_construct(expr: &TypedExpr) -> bool {
    if matches!(expr.kind, TypedExprKind::EnumConstruct { .. }) {
      return true;
    }
    let mut found = false;
    expr.for_each_child(|c| {
      if !found && contains_enum_construct(c) {
        found = true;
      }
    });
    found
  }

  fn run_fold(expr: &mut TypedExpr) {
    let mut known = HashMap::new();
    let mut next_synth_idx = calcit_core::typed_ir::FreshLocalAlloc::for_expr(expr);
    fold_static_enum_matches_in_expr(expr, &mut known, &mut next_synth_idx);
  }

  #[test]
  fn collapses_double_none_option_if_tree() {
    let mut expr = TypedExpr::new(
      opt_ty(),
      TypedExprKind::If {
        cond: Box::new(bool_local("c1", 1)),
        then_branch: Box::new(enum_none()),
        else_branch: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::If {
            cond: Box::new(bool_local("c2", 2)),
            then_branch: Box::new(enum_some(num_lit(42.0))),
            else_branch: Box::new(enum_none()),
          },
        )),
      },
    );
    run_fold(&mut expr);

    let TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } = &expr.kind
    else {
      panic!("expected collapsed If, got {:?}", expr.kind);
    };
    let TypedExprKind::If {
      cond: inner_c1,
      then_branch: inner_then,
      else_branch: inner_c2,
    } = &cond.kind
    else {
      panic!("expected short-circuit If in cond, got {:?}", cond.kind);
    };
    assert!(matches!(&inner_c1.kind, TypedExprKind::Local { sym, idx: 1 } if sym.as_ref() == "c1"));
    assert!(matches!(inner_then.kind, TypedExprKind::Literal(TypedLiteral::Bool(false))));
    assert!(matches!(&inner_c2.kind, TypedExprKind::Local { sym, idx: 2 } if sym.as_ref() == "c2"));
    assert!(is_option_some_single(then_branch));
    assert!(is_option_none(else_branch));
  }

  #[test]
  fn folds_single_payload_enum_match_into_let() {
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Match {
        scrutinee: Box::new(enum_some(num_lit(7.0))),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("some"),
              variant_index: None,
              bindings: vec![num_param("v", 10)],
            },
            body: num_local("v", 10),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("none"),
              variant_index: None,
              bindings: vec![],
            },
            body: num_lit(0.0),
          },
        ],
      },
    );
    run_fold(&mut expr);

    let TypedExprKind::Let { binding, init, body } = &expr.kind else {
      panic!("expected Let, got {:?}", expr.kind);
    };
    assert_eq!(binding.sym.as_ref(), "v");
    assert_eq!(binding.idx, 10);
    assert!(matches!(init.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 7.0));
    assert_eq!(body.len(), 1);
    assert!(matches!(&body[0].kind, TypedExprKind::Local { sym, idx: 10 } if sym.as_ref() == "v"));
    assert!(!contains_enum_construct(&expr));
  }

  #[test]
  fn fuses_nested_let_double_none_list_get_with_match() {
    let opt_tree = TypedExpr::new(
      opt_ty(),
      TypedExprKind::Let {
        binding: num_param("r", 1),
        init: Box::new(num_lit(100.0)),
        body: vec![TypedExpr::new(
          opt_ty(),
          TypedExprKind::Let {
            binding: num_param("i", 2),
            init: Box::new(num_lit(3.0)),
            body: vec![TypedExpr::new(
              opt_ty(),
              TypedExprKind::If {
                cond: Box::new(bool_local("c1", 3)),
                then_branch: Box::new(enum_none()),
                else_branch: Box::new(TypedExpr::new(
                  opt_ty(),
                  TypedExprKind::If {
                    cond: Box::new(bool_local("c2", 4)),
                    then_branch: Box::new(enum_some(num_local("r", 1))),
                    else_branch: Box::new(enum_none()),
                  },
                )),
              },
            )],
          },
        )],
      },
    );
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Match {
        scrutinee: Box::new(opt_tree),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("some"),
              variant_index: None,
              bindings: vec![num_param("v", 5)],
            },
            body: num_local("v", 5),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("none"),
              variant_index: None,
              bindings: vec![],
            },
            body: num_lit(-1.0),
          },
        ],
      },
    );
    run_fold(&mut expr);

    assert!(!contains_enum_construct(&expr));
    let TypedExprKind::Let {
      binding: b1, body: body1, ..
    } = &expr.kind
    else {
      panic!("expected outer Let(r), got {:?}", expr.kind);
    };
    assert_eq!((b1.sym.as_ref(), b1.idx), ("r", 1));
    let TypedExprKind::Let {
      binding: b2, body: body2, ..
    } = &body1[0].kind
    else {
      panic!("expected inner Let(i), got {:?}", body1[0].kind);
    };
    assert_eq!((b2.sym.as_ref(), b2.idx), ("i", 2));
    let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &body2[0].kind
    else {
      panic!("expected fused If, got {:?}", body2[0].kind);
    };
    assert!(matches!(&then_branch.kind, TypedExprKind::Let { binding, .. } if binding.sym.as_ref() == "v" && binding.idx == 5));
    assert!(matches!(else_branch.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == -1.0));
  }

  #[test]
  fn folds_match_over_swapped_none_then_option_if() {
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Match {
        scrutinee: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::If {
            cond: Box::new(bool_local("is_empty", 1)),
            then_branch: Box::new(enum_none()),
            else_branch: Box::new(enum_some(num_lit(9.0))),
          },
        )),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("some"),
              variant_index: None,
              bindings: vec![num_param("x", 2)],
            },
            body: num_local("x", 2),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("none"),
              variant_index: None,
              bindings: vec![],
            },
            body: num_lit(0.0),
          },
        ],
      },
    );
    run_fold(&mut expr);

    assert!(!contains_enum_construct(&expr));
    let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &expr.kind
    else {
      panic!("expected If, got {:?}", expr.kind);
    };
    assert!(matches!(then_branch.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 0.0));
    assert!(matches!(&else_branch.kind, TypedExprKind::Let { binding, .. } if binding.sym.as_ref() == "x" && binding.idx == 2));
  }

  #[test]
  fn does_not_float_let_from_match_scrutinee_on_arm_collision() {
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::Match {
        scrutinee: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::Let {
            binding: num_param("x", 1),
            init: Box::new(num_lit(1.0)),
            body: vec![enum_some(num_local("x", 1))],
          },
        )),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("some"),
              variant_index: None,
              bindings: vec![num_param("v", 2)],
            },
            body: num_local("x", 1),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Wildcard,
            body: num_lit(0.0),
          },
        ],
      },
    );
    run_fold(&mut expr);
    assert!(matches!(expr.kind, TypedExprKind::Match { .. }));
  }

  #[test]
  fn fuses_unwrap_or_method_and_direct_over_option_if_and_floats_let() {
    // 1) CallMethod `.unwrap-or` over Let-wrapped double-none Option If
    let mut method_expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallMethod {
        receiver: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::Let {
            binding: num_param("r", 1),
            init: Box::new(num_lit(10.0)),
            body: vec![TypedExpr::new(
              opt_ty(),
              TypedExprKind::If {
                cond: Box::new(bool_local("c1", 2)),
                then_branch: Box::new(enum_none()),
                else_branch: Box::new(TypedExpr::new(
                  opt_ty(),
                  TypedExprKind::If {
                    cond: Box::new(bool_local("c2", 3)),
                    then_branch: Box::new(enum_some(num_local("r", 1))),
                    else_branch: Box::new(enum_none()),
                  },
                )),
              },
            )],
          },
        )),
        method: Arc::from("unwrap-or"),
        args: vec![num_lit(99.0)],
      },
    );
    run_fold(&mut method_expr);

    assert!(!contains_enum_construct(&method_expr));
    let TypedExprKind::Let {
      binding: r_bind,
      body: r_body,
      ..
    } = &method_expr.kind
    else {
      panic!("expected floated Let(r), got {:?}", method_expr.kind);
    };
    assert_eq!((r_bind.sym.as_ref(), r_bind.idx), ("r", 1));
    let TypedExprKind::Let {
      binding: def_bind,
      init: def_init,
      body: def_body,
    } = &r_body[0].kind
    else {
      panic!("expected outer Let(def_tmp), got {:?}", r_body[0].kind);
    };
    assert!(matches!(def_init.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 99.0));
    let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &def_body[0].kind
    else {
      panic!("expected fused If, got {:?}", def_body[0].kind);
    };
    assert!(matches!(&then_branch.kind, TypedExprKind::Local { sym, idx: 1 } if sym.as_ref() == "r"));
    assert!(matches!(&else_branch.kind, TypedExprKind::Local { sym, idx } if *sym == def_bind.sym && *idx == def_bind.idx));

    // 2) CallDirect `calcit.core/option:unwrap-or` over swapped (:none in then) Option If
    let mut direct_expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from("calcit.core"),
        callee_def: Arc::from("option:unwrap-or"),
        args: vec![
          TypedExpr::new(
            opt_ty(),
            TypedExprKind::If {
              cond: Box::new(bool_local("empty", 4)),
              then_branch: Box::new(enum_none()),
              else_branch: Box::new(enum_some(num_lit(5.0))),
            },
          ),
          num_lit(0.0),
        ],
      },
    );
    run_fold(&mut direct_expr);
    assert!(!contains_enum_construct(&direct_expr));
    let TypedExprKind::Let {
      binding: def_bind,
      body: def_body,
      ..
    } = &direct_expr.kind
    else {
      panic!("expected outer Let(def_tmp), got {:?}", direct_expr.kind);
    };
    let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &def_body[0].kind
    else {
      panic!("expected fused If, got {:?}", def_body[0].kind);
    };
    assert!(matches!(&then_branch.kind, TypedExprKind::Local { sym, idx } if *sym == def_bind.sym && *idx == def_bind.idx));
    assert!(matches!(else_branch.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 5.0));
  }

  #[test]
  fn does_not_float_let_from_unwrap_or_when_arg_collides() {
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallMethod {
        receiver: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::Let {
            binding: num_param("k", 1),
            init: Box::new(num_lit(1.0)),
            body: vec![TypedExpr::new(
              opt_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeMapGet,
                args: vec![num_local("m", 2), num_local("k", 1)],
              },
            )],
          },
        )),
        method: Arc::from("unwrap-or"),
        args: vec![num_local("k", 1)],
      },
    );
    run_fold(&mut expr);
    assert!(matches!(expr.kind, TypedExprKind::CallMethod { .. }));
  }

  #[test]
  fn floats_let_out_of_map_get_unwrap_and_unwrap_or() {
    let mut expr = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallMethod {
        receiver: Box::new(TypedExpr::new(
          opt_ty(),
          TypedExprKind::Let {
            binding: num_param("r", 1),
            init: Box::new(num_local("m", 10)),
            body: vec![TypedExpr::new(
              opt_ty(),
              TypedExprKind::Let {
                binding: num_param("k", 2),
                init: Box::new(num_lit(3.0)),
                body: vec![TypedExpr::new(
                  opt_ty(),
                  TypedExprKind::CallProc {
                    proc: CalcitProc::NativeMapGet,
                    args: vec![num_local("r", 1), num_local("k", 2)],
                  },
                )],
              },
            )],
          },
        )),
        method: Arc::from("unwrap"),
        args: vec![],
      },
    );
    run_fold(&mut expr);

    let TypedExprKind::Let {
      binding: b1, body: body1, ..
    } = &expr.kind
    else {
      panic!("expected outer Let(r), got {:?}", expr.kind);
    };
    assert_eq!((b1.sym.as_ref(), b1.idx), ("r", 1));
    let TypedExprKind::Let {
      binding: b2, body: body2, ..
    } = &body1[0].kind
    else {
      panic!("expected inner Let(k), got {:?}", body1[0].kind);
    };
    assert_eq!((b2.sym.as_ref(), b2.idx), ("k", 2));
    assert!(matches!(
      &body2[0].kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "unwrap"
          && args.is_empty()
          && matches!(receiver.kind, TypedExprKind::CallProc { proc: CalcitProc::NativeMapGet, .. })
    ));
  }

  #[test]
  fn folds_static_number_and_list_predicates_for_numeric_and_tuple() {
    // 1) `(if (number? x) 1 0)` specialized to Numeric(Int32) folds to `1`.
    let i32_ty = Arc::new(CalcitTypeAnnotation::Numeric(calcit_core::calcit::CalcitNumericRefinement::Int32));
    let mut num_pred_if = TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Bool),
          TypedExprKind::CallProc {
            proc: CalcitProc::NumberQuestion,
            args: vec![TypedExpr::new(
              i32_ty,
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            )],
          },
        )),
        then_branch: Box::new(num_lit(1.0)),
        else_branch: Box::new(num_lit(0.0)),
      },
    );
    fold_static_type_predicates_in_expr(&mut num_pred_if);
    assert!(
      matches!(num_pred_if.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 1.0),
      "expected (if (number? i32) 1 0) to fold to 1, got {:?}",
      num_pred_if.kind
    );

    // 2) `(if (list? x) 1 0)` specialized to Tuple folds to `1`.
    let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), num_ty()])));
    let mut list_pred_if = TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Bool),
          TypedExprKind::CallProc {
            proc: CalcitProc::ListQuestion,
            args: vec![TypedExpr::new(
              tuple_ty,
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            )],
          },
        )),
        then_branch: Box::new(num_lit(1.0)),
        else_branch: Box::new(num_lit(0.0)),
      },
    );
    fold_static_type_predicates_in_expr(&mut list_pred_if);
    assert!(
      matches!(list_pred_if.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if n == 1.0),
      "expected (if (list? tuple) 1 0) to fold to 1, got {:?}",
      list_pred_if.kind
    );
  }

  #[test]
  fn folds_static_type_predicate_preserving_never_on_selected_recur_branch() {
    // `(if (list? x) (recur x) 0)` specialized to `List<Number>` folds to `Recur(x)`
    // and MUST keep `CalcitTypeAnnotation::Never` (not overwrite with `Number`).
    let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty()));
    let mut loop_if = TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Bool),
          TypedExprKind::CallProc {
            proc: CalcitProc::ListQuestion,
            args: vec![TypedExpr::new(
              list_num_ty.clone(),
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            )],
          },
        )),
        then_branch: Box::new(TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Never),
          TypedExprKind::Recur(vec![TypedExpr::new(
            list_num_ty,
            TypedExprKind::Local {
              sym: Arc::from("x"),
              idx: 0,
            },
          )]),
        )),
        else_branch: Box::new(num_lit(0.0)),
      },
    );
    fold_static_type_predicates_in_expr(&mut loop_if);
    assert!(
      matches!(loop_if.kind, TypedExprKind::Recur(_)),
      "expected (if (list? xs) (recur xs) 0) to fold to Recur, got {:?}",
      loop_if.kind
    );
    assert_eq!(
      loop_if.ty.as_ref(),
      &CalcitTypeAnnotation::Never,
      "selected Recur branch must preserve CalcitTypeAnnotation::Never"
    );
  }
}
