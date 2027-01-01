//! Core expression and direct-call lowering for [`FnLowerCtx`].

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::calcit::CalcitTypeAnnotation;
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral, TypedParam};

use super::super::ir::{ParamOwnership, PerceusExpr, PerceusExprKind, PerceusLocal, PerceusParam, proc_arg_supports_borrow};
use super::super::ownership::{RcOwnershipClass, classify_ownership};
use super::super::reuse::{ReuseCandidate, collect_free_locals_in_fn, is_cow_collection_type};
use super::{FnLowerCtx, LiveSet, lower_perceus_fn_with_defs, merge_stats, wrap_expr_with_drops, wrap_sequence_with_drops};

impl<'a> FnLowerCtx<'a> {
  pub(super) fn lower_expr(&mut self, expr: &TypedExpr, live_out: &LiveSet, reuse: Option<&ReuseCandidate>) -> (PerceusExpr, LiveSet) {
    match &expr.kind {
      TypedExprKind::Literal(lit) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Literal(lit.clone())),
        live_out.clone(),
      ),

      TypedExprKind::GlobalRef { ns, def, def_id } => {
        let ownership = if self.static_type_defs.contains(&(ns.clone(), def.clone())) {
          RcOwnershipClass::UnboxedScalar
        } else {
          classify_ownership(expr.ty.as_ref())
        };
        (
          PerceusExpr::with_ownership(
            expr.ty.clone(),
            ownership,
            PerceusExprKind::GlobalRef {
              ns: ns.clone(),
              def: def.clone(),
              def_id: *def_id,
            },
          ),
          live_out.clone(),
        )
      }

      TypedExprKind::TypeValue(tv) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::TypeValue(tv.clone())),
        live_out.clone(),
      ),

      TypedExprKind::Opaque(raw) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Opaque(raw.clone())),
        live_out.clone(),
      ),

      TypedExprKind::Local { sym, idx } => {
        let (local, bound_ty, ownership) = self.resolve_local_binding(sym, *idx, &expr.ty);
        let base = PerceusExpr::with_ownership(
          expr.ty.clone(),
          ownership,
          PerceusExprKind::Local {
            sym: sym.clone(),
            idx: *idx,
          },
        );
        let mut live_in = live_out.clone();
        let still_live_after = live_out.contains(&local);
        live_in.insert(local.clone());

        if still_live_after {
          if ownership.is_heap_managed() {
            self.stats.total_dups += 1;
            let dupped = PerceusExpr::with_ownership(
              expr.ty.clone(),
              RcOwnershipClass::HeapManaged,
              PerceusExprKind::Dup {
                local,
                ty: bound_ty,
                body: Box::new(base),
              },
            );
            (dupped, live_in)
          } else {
            self.stats.scalar_elided_ops += 1;
            (base, live_in)
          }
        } else {
          (base, live_in)
        }
      }

      TypedExprKind::Let { binding, init, body } => {
        // Seed a `ReuseCandidate` before binding `binding_local` if `reuse` is empty and `init`
        // borrows a last-use nominal `Struct` local that is reconstructed in tail position of `body`.
        let p_binding = PerceusParam::from_typed(binding);
        let binding_local = p_binding.local();
        let seeded_reuse = if reuse.is_none() {
          self.find_let_struct_reuse_candidate(init, body, binding, &binding_local, live_out)
        } else {
          None
        };

        let prev_type = self.local_types.insert(binding_local.clone(), binding.ty.clone());
        let shadowed_borrowed = self.borrowed_params.remove(&binding_local);
        let prev_cow_origin = self.cow_field_origins.remove(&binding_local);
        let shadowed_target_origins: Vec<(PerceusLocal, PerceusLocal)> = self
          .cow_field_origins
          .iter()
          .filter(|(_, src)| **src == binding_local)
          .map(|(k, v)| (k.clone(), v.clone()))
          .collect();
        for (k, _) in &shadowed_target_origins {
          self.cow_field_origins.remove(k);
        }
        if let TypedExprKind::StructFieldGet { target, .. } = &init.kind
          && let TypedExprKind::Local { sym, idx } = &target.kind
          && (is_cow_collection_type(&binding.ty) || is_cow_collection_type(&init.ty))
        {
          let src_local = PerceusLocal::new(sym.clone(), *idx);
          if src_local != binding_local {
            self.cow_field_origins.insert(binding_local.clone(), src_local);
          }
        }

        // Handle shadowing: if an outer local with the same id is live after this `Let`,
        // hide it from `body` and restore it into `live_after_init`.
        let shadowed_outer = live_out.contains(&binding_local);
        let mut body_live_out = live_out.clone();
        if shadowed_outer {
          body_live_out.remove(&binding_local);
        }

        // Only forward `reuse` into `body` if `binding` does not shadow the reuse local.
        let body_reuse = reuse.filter(|cand| cand.local != binding_local).or(seeded_reuse.as_ref());
        let (mut lowered_body, mut live_body) = self.lower_sequence(body, &body_live_out, body_reuse);
        if lowered_body.is_empty() {
          lowered_body.push(PerceusExpr::new(
            Arc::new(CalcitTypeAnnotation::Unit),
            PerceusExprKind::Literal(TypedLiteral::Unit),
          ));
        }

        // If the binding is never used in `body`, drop it immediately (if heap-managed).
        if !live_body.contains(&binding_local) {
          if p_binding.ownership.is_heap_managed() {
            lowered_body = wrap_sequence_with_drops(lowered_body, &[(binding_local.clone(), binding.ty.clone())], &mut self.stats);
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }

        // Restore outer scope type, borrowed flag, and liveness for `init`.
        live_body.remove(&binding_local);
        if shadowed_outer {
          live_body.insert(binding_local.clone());
        }
        if shadowed_borrowed {
          self.borrowed_params.insert(binding_local.clone());
        }
        if let Some(old_ty) = prev_type {
          self.local_types.insert(binding_local.clone(), old_ty);
        } else {
          self.local_types.remove(&binding_local);
        }
        self.cow_field_origins.remove(&binding_local);
        for (k, v) in shadowed_target_origins {
          self.cow_field_origins.insert(k, v);
        }
        if let Some(old_origin) = prev_cow_origin {
          self.cow_field_origins.insert(binding_local, old_origin);
        }

        let (lowered_init, live_in) = self.lower_expr(init, &live_body, None);
        let tail_own = lowered_body
          .last()
          .map(|e| e.ownership)
          .unwrap_or_else(|| classify_ownership(expr.ty.as_ref()));
        let node = PerceusExpr::with_ownership(
          expr.ty.clone(),
          tail_own,
          PerceusExprKind::Let {
            binding: p_binding,
            init: Box::new(lowered_init),
            body: lowered_body,
          },
        );
        (node, live_in)
      }

      TypedExprKind::Do(items) => {
        let (lowered_items, live_in) = self.lower_sequence(items, live_out, reuse);
        let tail_own = lowered_items.last().map(|e| e.ownership).unwrap_or(RcOwnershipClass::UnboxedScalar);
        (
          PerceusExpr::with_ownership(expr.ty.clone(), tail_own, PerceusExprKind::Do(lowered_items)),
          live_in,
        )
      }

      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let (mut then_p, live_then) = self.lower_expr(then_branch, live_out, reuse);
        let (mut else_p, live_else) = self.lower_expr(else_branch, live_out, reuse);

        let mut live_branches: LiveSet = live_then.union(&live_else).cloned().collect();

        // Balance ownership across asymmetric branches: drop heap locals live in one branch
        // at entry to the other branch where they are dead.
        let mut drops_for_else = Vec::new();
        for local in live_then.difference(&live_else) {
          if self.is_heap_local(local) {
            drops_for_else.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !drops_for_else.is_empty() {
          else_p = wrap_expr_with_drops(else_p, &drops_for_else, &mut self.stats);
        }

        let mut drops_for_then = Vec::new();
        for local in live_else.difference(&live_then) {
          if self.is_heap_local(local) {
            drops_for_then.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !drops_for_then.is_empty() {
          then_p = wrap_expr_with_drops(then_p, &drops_for_then, &mut self.stats);
        }

        // Preserve any outer live variables across `cond`.
        live_branches.extend(live_then.iter().cloned());
        live_branches.extend(live_else.iter().cloned());

        let (cond_p, live_in) = self.lower_expr(cond, &live_branches, None);
        let node = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::If {
            cond: Box::new(cond_p),
            then_branch: Box::new(then_p),
            else_branch: Box::new(else_p),
          },
        );
        (node, live_in)
      }

      TypedExprKind::Recur(args) => {
        // `Recur` diverges to the enclosing function header; nothing after `Recur` is live.
        let mut current_live = LiveSet::new();
        let mut lowered_rev = Vec::with_capacity(args.len());
        let has_matching_ownerships = self.current_fn_param_ownerships.len() == args.len();
        for (i, arg) in args.iter().enumerate().rev() {
          if has_matching_ownerships
            && self.current_fn_param_ownerships[i].is_borrowed()
            && let TypedExprKind::Local { sym, idx } = &arg.kind
          {
            let local = PerceusLocal::new(sym.clone(), *idx);
            if self.borrowed_params.contains(&local) {
              lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
              continue;
            }
          }
          let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
          current_live = next_live;
          lowered_rev.push(lowered);
        }
        lowered_rev.reverse();
        (PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Recur(lowered_rev)), current_live)
      }

      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => self.lower_call_direct(expr, callee_ns, callee_def, args, live_out),

      TypedExprKind::CallProc { proc, args } => {
        let mut current_live = live_out.clone();
        let mut lowered_rev = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate().rev() {
          if proc_arg_supports_borrow(*proc, i, args.len())
            && let TypedExprKind::Local { sym, idx } = &arg.kind
          {
            let (local, _, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
            if own.is_heap_managed() && (self.borrowed_params.contains(&local) || current_live.contains(&local)) {
              lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
              continue;
            }
          }
          let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
          current_live = next_live;
          lowered_rev.push(lowered);
        }
        lowered_rev.reverse();
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallProc {
              proc: *proc,
              args: lowered_rev,
            },
          ),
          current_live,
        )
      }

      TypedExprKind::CallDynamic { callee, args } => {
        let (lowered_args, live_after_callee) = self.lower_expr_list(args, live_out);
        let (lowered_callee, live_in) = self.lower_expr(callee, &live_after_callee, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallDynamic {
              callee: Box::new(lowered_callee),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::CallMethod { receiver, method, args } => {
        let (lowered_args, live_after_recv) = self.lower_expr_list(args, live_out);
        let (lowered_recv, live_in) = self.lower_expr(receiver, &live_after_recv, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallMethod {
              receiver: Box::new(lowered_recv),
              method: method.clone(),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let (lowered_args, live_after_recv) = self.lower_expr_list(args, live_out);
        let (lowered_recv, live_after_trait) = self.lower_expr(receiver, &live_after_recv, None);
        let (mut lowered_trait, live_in) = self.lower_expr(trait_ref, &live_after_trait, None);
        if matches!(
          lowered_trait.kind,
          PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_)
        ) {
          lowered_trait.ownership = RcOwnershipClass::UnboxedScalar;
        }
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::TraitCall {
              trait_def: trait_def.clone(),
              trait_ref: Box::new(lowered_trait),
              method: method.clone(),
              receiver: Box::new(lowered_recv),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::StructConstruct { struct_def, fields } => self.lower_struct_construct(expr, struct_def, fields, live_out, reuse),

      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        // Borrowing optimization: when reading a field from a `HeapManaged` local,
        // borrow the local (zero `Dup`!). If the local is dead after this read,
        // bind the projected field and explicitly `Drop` the local afterward.
        if let TypedExprKind::Local { sym, idx } = &target.kind {
          let (target_local, bound_ty, target_own) = self.resolve_local_binding(sym, *idx, &target.ty);
          if target_own.is_heap_managed() {
            let get_expr = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::StructFieldGet {
                target: Box::new(PerceusExpr::borrowed_local(target.ty.clone(), sym.clone(), *idx)),
                field: field.clone(),
                field_index: *field_index,
              },
            );

            if self.borrowed_params.contains(&target_local) {
              return (get_expr, live_out.clone());
            }

            let mut live_in = live_out.clone();
            let still_live_after = live_out.contains(&target_local);
            live_in.insert(target_local.clone());

            if still_live_after {
              return (get_expr, live_in);
            }
            let tmp = self.alloc_temp_param("field", expr.ty.clone());
            let tmp_local = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Local {
                sym: tmp.sym.clone(),
                idx: tmp.idx,
              },
            );
            self.stats.total_drops += 1;
            let drop_then_return = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Drop {
                local: target_local,
                ty: bound_ty,
                body: Box::new(tmp_local),
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Let {
                binding: tmp,
                init: Box::new(get_expr),
                body: vec![drop_then_return],
              },
            );
            return (wrapped, live_in);
          }
        }
        let (lowered_target, live_in) = self.lower_expr(target, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::StructFieldGet {
              target: Box::new(lowered_target),
              field: field.clone(),
              field_index: *field_index,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::StructFieldUpdate { target, updates } => self.lower_struct_field_update(expr, target, updates, live_out),

      TypedExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => self.lower_enum_construct(expr, enum_def, variant, *variant_index, payloads, live_out, reuse),

      TypedExprKind::Match { scrutinee, enum_def, arms } => self.lower_match(expr, scrutinee, enum_def, arms, live_out, reuse),

      TypedExprKind::ListLiteral { elem_ty, elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::ListLiteral {
              elem_ty: elem_ty.clone(),
              elements: lowered_elements,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::TupleLiteral { elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        let expanded_ty = CalcitTypeAnnotation::expand_schema_alias(&expr.ty);
        let kind = if let CalcitTypeAnnotation::Tuple(slots) = expanded_ty.as_ref()
          && let Some(item_ty) = CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        {
          PerceusExprKind::ListLiteral {
            elem_ty: item_ty.clone(),
            elements: lowered_elements,
          }
        } else {
          PerceusExprKind::CallDirect {
            callee_ns: Arc::from(crate::calcit::CORE_NS),
            callee_def: Arc::from("&tuple"),
            args: lowered_elements,
          }
        };
        (PerceusExpr::new(expr.ty.clone(), kind), live_in)
      }

      TypedExprKind::TupleNth { tuple, index } => {
        let (lowered_tuple, live_in) = self.lower_expr(tuple, live_out, None);
        let idx_expr = PerceusExpr::new(
          Arc::new(CalcitTypeAnnotation::Number),
          PerceusExprKind::Literal(TypedLiteral::Number(*index as f64)),
        );
        let expanded_tuple_ty = CalcitTypeAnnotation::expand_schema_alias(&tuple.ty);
        let kind = if let CalcitTypeAnnotation::Tuple(slots) = expanded_tuple_ty.as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
        {
          PerceusExprKind::CallProc {
            proc: crate::calcit::CalcitProc::NativeListNth,
            args: vec![lowered_tuple, idx_expr],
          }
        } else {
          PerceusExprKind::CallDirect {
            callee_ns: Arc::from(crate::calcit::CORE_NS),
            callee_def: Arc::from("&tuple:nth"),
            args: vec![lowered_tuple, idx_expr],
          }
        };
        (PerceusExpr::new(expr.ty.clone(), kind), live_in)
      }

      TypedExprKind::SetLiteral { elem_ty, elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::SetLiteral {
              elem_ty: elem_ty.clone(),
              elements: lowered_elements,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
        let mut current_live = live_out.clone();
        let mut lowered_rev = Vec::with_capacity(entries.len());
        for (k, v) in entries.iter().rev() {
          let (v_p, live_after_k) = self.lower_expr(v, &current_live, None);
          let (k_p, live_before_k) = self.lower_expr(k, &live_after_k, None);
          current_live = live_before_k;
          lowered_rev.push((k_p, v_p));
        }
        lowered_rev.reverse();
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::MapLiteral {
              key_ty: key_ty.clone(),
              val_ty: val_ty.clone(),
              entries: lowered_rev,
            },
          ),
          current_live,
        )
      }

      TypedExprKind::DynBox { value, trait_def } => {
        let (lowered_val, live_in) = self.lower_expr(value, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::DynBox {
              value: Box::new(lowered_val),
              trait_def: trait_def.clone(),
            },
          ),
          live_in,
        )
      }

      TypedExprKind::AnyBox {
        value,
        type_key,
        type_hash,
      } => {
        let (lowered_val, live_in) = self.lower_expr(value, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::AnyBox {
              value: Box::new(lowered_val),
              type_key: type_key.clone(),
              type_hash: *type_hash,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        type_hash,
      } => {
        let (lowered_boxed, live_in) = self.lower_expr(boxed, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::AnyDowncast {
              boxed: Box::new(lowered_boxed),
              target_ty: target_ty.clone(),
              type_key: type_key.clone(),
              type_hash: *type_hash,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::Lambda(lambda_fn) => {
        // Compute captured free locals from the enclosing function scope.
        let free_locals = collect_free_locals_in_fn(lambda_fn);
        let mut captures: Vec<PerceusParam> = Vec::with_capacity(free_locals.len());
        let mut dup_captures: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = Vec::new();
        let mut live_in = live_out.clone();

        for (local, fallback_ty) in free_locals {
          let ty = self.local_types.get(&local).cloned().unwrap_or(fallback_ty);
          let ownership = classify_ownership(ty.as_ref());
          if live_out.contains(&local) {
            if ownership.is_heap_managed() {
              dup_captures.push((local.clone(), ty.clone()));
            } else {
              self.stats.scalar_elided_ops += 1;
            }
          }
          live_in.insert(local.clone());
          captures.push(PerceusParam {
            sym: local.sym,
            idx: local.idx,
            ty,
            ownership,
            param_ownership: ParamOwnership::Owned,
          });
        }

        let lowered_fn = lower_perceus_fn_with_defs(lambda_fn, &captures, self.static_type_defs, self.fn_borrow_sigs, &[]);
        merge_stats(&mut self.stats, &lowered_fn.stats);

        let mut node = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::Lambda {
            captures,
            func: Box::new(lowered_fn),
          },
        );
        // Emit `Dup` for captured heap locals that remain live after the closure literal.
        for (local, ty) in dup_captures.into_iter().rev() {
          self.stats.total_dups += 1;
          node = PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::Dup {
              local,
              ty,
              body: Box::new(node),
            },
          );
        }
        (node, live_in)
      }

      TypedExprKind::ResetRef { target, value } => {
        let (lowered_val, live_after_target) = self.lower_expr(value, live_out, None);
        let (lowered_target, live_in) = self.lower_expr(target, &live_after_target, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::ResetRef {
              target: Box::new(lowered_target),
              value: Box::new(lowered_val),
            },
          ),
          live_in,
        )
      }
      TypedExprKind::JsHostBoundary(op) => {
        let mut children = Vec::new();
        op.for_each_child(|c| children.push(c.clone()));
        let (lowered_children, live_in) = self.lower_expr_list(&children, live_out);
        (PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Do(lowered_children)), live_in)
      }
    }
  }

  fn lower_call_direct(
    &mut self,
    expr: &TypedExpr,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    args: &[TypedExpr],
    live_out: &LiveSet,
  ) -> (PerceusExpr, LiveSet) {
    if let Some(callee_sig) = self.fn_borrow_sigs.get(&(callee_ns.clone(), callee_def.clone()))
      && callee_sig.len() == args.len()
      && callee_sig.iter().any(|o| o.is_borrowed())
    {
      // Invariant D (Ullrich & de Moura §3.2):
      // 1. Hoist any non-`Local` argument passed to a `Borrowed` slot into synthetic
      //    `Let` bindings while preserving left-to-right evaluation order.
      let last_hoist = args
        .iter()
        .enumerate()
        .filter(|(i, arg)| callee_sig[*i].is_borrowed() && !matches!(arg.kind, TypedExprKind::Local { .. }))
        .map(|(i, _)| i)
        .max();
      if let Some(hoist_end) = last_hoist {
        let mut new_args = args.to_vec();
        let mut hoisted: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(hoist_end + 1);
        for (i, arg) in args[..=hoist_end].iter().enumerate() {
          if matches!(arg.kind, TypedExprKind::Local { .. }) {
            continue;
          }
          let tmp = self.alloc_temp_param("barg", arg.ty.clone());
          new_args[i] = TypedExpr {
            ty: arg.ty.clone(),
            kind: TypedExprKind::Local {
              sym: tmp.sym.clone(),
              idx: tmp.idx,
            },
            location: arg.location.clone(),
          };
          hoisted.push((
            TypedParam {
              sym: tmp.sym,
              idx: tmp.idx,
              ty: tmp.ty,
            },
            arg.clone(),
          ));
        }
        let mut synth = TypedExpr {
          ty: expr.ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: callee_ns.clone(),
            callee_def: callee_def.clone(),
            args: new_args,
          },
          location: expr.location.clone(),
        };
        for (binding, init) in hoisted.into_iter().rev() {
          synth = TypedExpr {
            ty: expr.ty.clone(),
            kind: TypedExprKind::Let {
              binding,
              init: Box::new(init),
              body: vec![synth],
            },
            location: expr.location.clone(),
          };
        }
        return self.lower_expr(&synth, live_out, None);
      }

      // 2. Collect unique caller-owned dead locals passed to `Borrowed` slots so they
      //    stay live across the call (forcing `Dup` on any aliased `Owned` slot!) and
      //    are dropped immediately after the call returns.
      let mut caller_owned_dead_locals: BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>> = BTreeMap::new();
      let mut live_after_call = live_out.clone();
      for (i, arg) in args.iter().enumerate() {
        if callee_sig[i].is_borrowed()
          && let TypedExprKind::Local { sym, idx } = &arg.kind
        {
          let (local, bound_ty, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
          if own.is_heap_managed() && !self.borrowed_params.contains(&local) {
            if !live_out.contains(&local) {
              caller_owned_dead_locals.insert(local.clone(), bound_ty);
            }
            live_after_call.insert(local);
          }
        }
      }

      // 3. Lower arguments right-to-left starting from `live_after_call`.
      let mut current_live = live_after_call;
      let mut lowered_rev = Vec::with_capacity(args.len());
      for (i, arg) in args.iter().enumerate().rev() {
        if callee_sig[i].is_borrowed()
          && let TypedExprKind::Local { sym, idx } = &arg.kind
        {
          let (local, _, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
          if own.is_heap_managed() {
            if !self.borrowed_params.contains(&local) {
              current_live.insert(local);
            }
            lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
            continue;
          }
        }
        let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
        current_live = next_live;
        lowered_rev.push(lowered);
      }
      lowered_rev.reverse();

      let call_node = PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::CallDirect {
          callee_ns: callee_ns.clone(),
          callee_def: callee_def.clone(),
          args: lowered_rev,
        },
      );

      if caller_owned_dead_locals.is_empty() {
        return (call_node, current_live);
      }

      let tmp = self.alloc_temp_param("call", expr.ty.clone());
      let tmp_local = PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::Local {
          sym: tmp.sym.clone(),
          idx: tmp.idx,
        },
      );
      let drops: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = caller_owned_dead_locals.into_iter().collect();
      let drop_then_return = wrap_expr_with_drops(tmp_local, &drops, &mut self.stats);
      let wrapped = PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::Let {
          binding: tmp,
          init: Box::new(call_node),
          body: vec![drop_then_return],
        },
      );
      return (wrapped, current_live);
    }

    let (lowered_args, live_in) = self.lower_expr_list(args, live_out);
    (
      PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::CallDirect {
          callee_ns: callee_ns.clone(),
          callee_def: callee_def.clone(),
          args: lowered_args,
        },
      ),
      live_in,
    )
  }
}
