//! Nominal struct/enum lowering, `Match` lowering, and in-place reuse hoisting.

use std::collections::HashSet;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedMatchArm, TypedMatchPattern, TypedParam, TypedStructFieldUpdate};

use super::super::ir::{
  PerceusExpr, PerceusExprKind, PerceusLocal, PerceusMatchArm, PerceusMatchPattern, PerceusParam, PerceusStructFieldUpdate,
  ReuseAllocKind, ReuseLayout,
};
use super::super::ownership::{RcOwnershipClass, classify_ownership};
use super::super::reuse::{
  ReuseCandidate, expr_consumes_local, expr_mentions_local, expr_mutates_direct_cow_projection, for_each_non_binding_typed_expr_child,
  insert_match_arm_bindings, let_mutates_projected_cow_field, same_nominal_enum, same_nominal_struct, tail_can_reuse_candidate,
  tail_constructs_same_struct,
};
use super::{FnLowerCtx, LiveSet, wrap_expr_with_drops};

struct HoistReuseSpec<'a> {
  expr_ty: &'a Arc<CalcitTypeAnnotation>,
  reuse_local: PerceusLocal,
  reuse_ty: Arc<CalcitTypeAnnotation>,
  layout: ReuseLayout,
  temp_prefix: &'a str,
}

impl<'a> FnLowerCtx<'a> {
  /// Hoist operand expressions into temporary `Let` bindings *before* `DropReuse`
  /// so operands may borrow `reuse_local` while alive without forfeiting in-place reuse.
  fn lower_hoisted_reuse(
    &mut self,
    spec: HoistReuseSpec<'_>,
    operands: &[&TypedExpr],
    build_kind: impl FnOnce(Vec<PerceusExpr>) -> ReuseAllocKind,
    live_out: &LiveSet,
  ) -> (PerceusExpr, LiveSet) {
    let mut temp_params: Vec<(PerceusParam, &TypedExpr)> = Vec::with_capacity(operands.len());
    let mut temp_locals: Vec<PerceusExpr> = Vec::with_capacity(operands.len());
    for &val in operands {
      let tmp = self.alloc_temp_param(spec.temp_prefix, val.ty.clone());
      temp_locals.push(PerceusExpr::new(
        val.ty.clone(),
        PerceusExprKind::Local {
          sym: tmp.sym.clone(),
          idx: tmp.idx,
        },
      ));
      temp_params.push((tmp, val));
    }

    let token = self.alloc_reuse_token();
    self.stats.total_reuses += 1;
    let alloc = PerceusExpr::new(
      spec.expr_ty.clone(),
      PerceusExprKind::ReuseAlloc {
        token,
        layout: spec.layout,
        kind: build_kind(temp_locals),
      },
    );
    let mut current_expr = PerceusExpr::new(
      spec.expr_ty.clone(),
      PerceusExprKind::DropReuse {
        local: spec.reuse_local.clone(),
        ty: spec.reuse_ty,
        token,
        body: Box::new(alloc),
      },
    );

    let mut current_live = live_out.clone();
    current_live.insert(spec.reuse_local);
    for (tmp, _) in &temp_params {
      current_live.insert(tmp.local());
    }

    for (tmp, val) in temp_params.into_iter().rev() {
      let tmp_local = tmp.local();
      current_live.remove(&tmp_local);
      let (init_p, live_before_init) = self.lower_expr(val, &current_live, None);
      current_live = live_before_init;
      current_expr = PerceusExpr::new(
        spec.expr_ty.clone(),
        PerceusExprKind::Let {
          binding: tmp,
          init: Box::new(init_p),
          body: vec![current_expr],
        },
      );
    }

    (current_expr, current_live)
  }

  pub(super) fn lower_struct_construct(
    &mut self,
    expr: &TypedExpr,
    struct_def: &Option<Arc<CalcitStructDef>>,
    fields: &[(EdnTag, TypedExpr)],
    live_out: &LiveSet,
    reuse: Option<&ReuseCandidate>,
  ) -> (PerceusExpr, LiveSet) {
    let chosen_cand = reuse
      .filter(|cand| {
        !live_out.contains(&cand.local)
          && same_nominal_struct(cand.struct_def.as_ref(), &cand.ty, struct_def.as_ref(), &expr.ty)
          && !fields
            .iter()
            .any(|(_, v)| expr_consumes_local(v, &cand.local) || expr_mutates_direct_cow_projection(v, &cand.local))
      })
      .cloned()
      .or_else(|| self.find_fields_struct_reuse_candidate(fields, struct_def.as_ref(), &expr.ty, live_out));

    if let Some(cand) = chosen_cand {
      let any_field_borrows_cand = fields.iter().any(|(_, v)| expr_mentions_local(v, &cand.local));
      let layout = ReuseLayout::Struct {
        struct_def: struct_def.clone(),
        ty: expr.ty.clone(),
      };
      if !any_field_borrows_cand {
        let mut current_live = live_out.clone();
        let mut lowered_fields_rev = Vec::with_capacity(fields.len());
        for (tag, val) in fields.iter().rev() {
          let (lowered_val, next_live) = self.lower_expr(val, &current_live, None);
          current_live = next_live;
          lowered_fields_rev.push((tag.clone(), lowered_val));
        }
        lowered_fields_rev.reverse();

        let token = self.alloc_reuse_token();
        self.stats.total_reuses += 1;
        current_live.insert(cand.local.clone());
        let alloc = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::ReuseAlloc {
            token,
            layout,
            kind: ReuseAllocKind::StructConstruct {
              struct_def: struct_def.clone(),
              fields: lowered_fields_rev,
            },
          },
        );
        let wrapped = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::DropReuse {
            local: cand.local,
            ty: cand.ty,
            token,
            body: Box::new(alloc),
          },
        );
        (wrapped, current_live)
      } else {
        let operands: Vec<&TypedExpr> = fields.iter().map(|(_, v)| v).collect();
        self.lower_hoisted_reuse(
          HoistReuseSpec {
            expr_ty: &expr.ty,
            reuse_local: cand.local,
            reuse_ty: cand.ty,
            layout,
            temp_prefix: "fld",
          },
          &operands,
          |temp_locals| ReuseAllocKind::StructConstruct {
            struct_def: struct_def.clone(),
            fields: fields
              .iter()
              .zip(temp_locals)
              .map(|((tag, _), local_expr)| (tag.clone(), local_expr))
              .collect(),
          },
          live_out,
        )
      }
    } else {
      let mut current_live = live_out.clone();
      let mut lowered_fields_rev = Vec::with_capacity(fields.len());
      for (tag, val) in fields.iter().rev() {
        let (lowered_val, next_live) = self.lower_expr(val, &current_live, None);
        current_live = next_live;
        lowered_fields_rev.push((tag.clone(), lowered_val));
      }
      lowered_fields_rev.reverse();
      (
        PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::StructConstruct {
            struct_def: struct_def.clone(),
            fields: lowered_fields_rev,
          },
        ),
        current_live,
      )
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn lower_enum_construct(
    &mut self,
    expr: &TypedExpr,
    enum_def: &Option<Arc<CalcitEnumDef>>,
    variant: &EdnTag,
    variant_index: Option<usize>,
    payloads: &[TypedExpr],
    live_out: &LiveSet,
    reuse: Option<&ReuseCandidate>,
  ) -> (PerceusExpr, LiveSet) {
    let can_reuse = reuse.filter(|cand| {
      !live_out.contains(&cand.local)
        && same_nominal_enum(cand.enum_def.as_ref(), &cand.ty, enum_def.as_ref(), &expr.ty)
        && !payloads.iter().any(|p| expr_consumes_local(p, &cand.local))
    });

    if let Some(cand) = can_reuse {
      let any_payload_borrows_cand = payloads.iter().any(|p| expr_mentions_local(p, &cand.local));
      let layout = ReuseLayout::Enum {
        enum_def: enum_def.clone(),
        variant: variant.clone(),
        variant_index,
        ty: expr.ty.clone(),
      };
      if !any_payload_borrows_cand {
        let (lowered_payloads, mut live_in) = self.lower_expr_list(payloads, live_out);
        let token = self.alloc_reuse_token();
        self.stats.total_reuses += 1;
        live_in.insert(cand.local.clone());
        let alloc = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::ReuseAlloc {
            token,
            layout,
            kind: ReuseAllocKind::EnumConstruct {
              enum_def: enum_def.clone(),
              variant: variant.clone(),
              variant_index,
              payloads: lowered_payloads,
            },
          },
        );
        let wrapped = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::DropReuse {
            local: cand.local.clone(),
            ty: cand.ty.clone(),
            token,
            body: Box::new(alloc),
          },
        );
        (wrapped, live_in)
      } else {
        let operands: Vec<&TypedExpr> = payloads.iter().collect();
        self.lower_hoisted_reuse(
          HoistReuseSpec {
            expr_ty: &expr.ty,
            reuse_local: cand.local.clone(),
            reuse_ty: cand.ty.clone(),
            layout,
            temp_prefix: "pay",
          },
          &operands,
          |temp_locals| ReuseAllocKind::EnumConstruct {
            enum_def: enum_def.clone(),
            variant: variant.clone(),
            variant_index,
            payloads: temp_locals,
          },
          live_out,
        )
      }
    } else {
      // If this `EnumConstruct` does not consume `reuse` itself (e.g. `Result :ok (Manifest ...)`
      // inside a `Let` that seeded a `Struct` candidate), forward `reuse` to the final payload
      // when earlier payloads do not consume `cand.local`.
      let tail_reuse = reuse
        .filter(|cand| !payloads.is_empty() && !payloads[..payloads.len() - 1].iter().any(|p| expr_consumes_local(p, &cand.local)));
      let mut current_live = live_out.clone();
      let mut lowered_rev = Vec::with_capacity(payloads.len());
      for (idx, p) in payloads.iter().enumerate().rev() {
        let p_reuse = if idx + 1 == payloads.len() { tail_reuse } else { None };
        let (lowered_p, next_live) = self.lower_expr(p, &current_live, p_reuse);
        current_live = next_live;
        lowered_rev.push(lowered_p);
      }
      lowered_rev.reverse();
      (
        PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::EnumConstruct {
            enum_def: enum_def.clone(),
            variant: variant.clone(),
            variant_index,
            payloads: lowered_rev,
          },
        ),
        current_live,
      )
    }
  }

  /// Lower `StructFieldUpdate`, emitting `DropReuse` + `ReuseAlloc` when `target`
  /// is a `HeapManaged` local at its last use (and not consumed by any update value).
  pub(super) fn lower_struct_field_update(
    &mut self,
    expr: &TypedExpr,
    target: &TypedExpr,
    updates: &[TypedStructFieldUpdate],
    live_out: &LiveSet,
  ) -> (PerceusExpr, LiveSet) {
    if let TypedExprKind::Local { sym, idx } = &target.kind {
      let (target_local, bound_ty, target_own) = self.resolve_local_binding(sym, *idx, &target.ty);
      if target_own.is_heap_managed() {
        let target_live_after = live_out.contains(&target_local);
        let any_update_consumes_target = updates.iter().any(|u| expr_consumes_local(&u.value, &target_local));

        if !target_live_after && !any_update_consumes_target {
          // Safe in-place reuse!
          let struct_def = target
            .ty
            .resolve_to_struct()
            .or_else(|| bound_ty.resolve_to_struct())
            .or_else(|| expr.ty.resolve_to_struct())
            .map(Arc::new);
          let layout = ReuseLayout::Struct {
            struct_def,
            ty: expr.ty.clone(),
          };
          let any_update_borrows_target = updates.iter().any(|u| expr_mentions_local(&u.value, &target_local));

          if !any_update_borrows_target {
            // None of the update values touch `target_local`; lower updates directly
            // inside `DropReuse` + `ReuseAlloc`.
            let mut current_live = live_out.clone();
            let mut lowered_updates_rev = Vec::with_capacity(updates.len());
            for upd in updates.iter().rev() {
              let (val_p, next_live) = self.lower_expr(&upd.value, &current_live, None);
              current_live = next_live;
              lowered_updates_rev.push(PerceusStructFieldUpdate {
                field: upd.field.clone(),
                field_index: upd.field_index,
                value: val_p,
              });
            }
            lowered_updates_rev.reverse();

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            current_live.insert(target_local.clone());

            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout,
                kind: ReuseAllocKind::StructUpdate {
                  updates: lowered_updates_rev,
                },
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: target_local,
                ty: bound_ty,
                token,
                body: Box::new(alloc),
              },
            );
            return (wrapped, current_live);
          } else {
            // One or more update values borrow `target_local` (e.g. `&struct:with p :y (+ (:y p) 1)`).
            let operands: Vec<&TypedExpr> = updates.iter().map(|u| &u.value).collect();
            return self.lower_hoisted_reuse(
              HoistReuseSpec {
                expr_ty: &expr.ty,
                reuse_local: target_local,
                reuse_ty: bound_ty,
                layout,
                temp_prefix: "upd",
              },
              &operands,
              |temp_locals| ReuseAllocKind::StructUpdate {
                updates: updates
                  .iter()
                  .zip(temp_locals)
                  .map(|(upd, value)| PerceusStructFieldUpdate {
                    field: upd.field.clone(),
                    field_index: upd.field_index,
                    value,
                  })
                  .collect(),
              },
              live_out,
            );
          }
        }
      }
    }

    // Fallback: fresh struct allocation (`target` is still live afterward, or consumed
    // inside `updates`, or is a non-local expression).
    let mut current_live = live_out.clone();
    let mut lowered_updates_rev = Vec::with_capacity(updates.len());
    for upd in updates.iter().rev() {
      let (val_p, next_live) = self.lower_expr(&upd.value, &current_live, None);
      current_live = next_live;
      lowered_updates_rev.push(PerceusStructFieldUpdate {
        field: upd.field.clone(),
        field_index: upd.field_index,
        value: val_p,
      });
    }
    lowered_updates_rev.reverse();

    let (target_p, live_in) = self.lower_expr(target, &current_live, None);
    (
      PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::StructFieldUpdate {
          target: Box::new(target_p),
          updates: lowered_updates_rev,
        },
      ),
      live_in,
    )
  }

  /// Lower `Match` with exact arm ownership balancing and in-place reuse when
  /// the scrutinee is a `HeapManaged` local at its last use.
  pub(super) fn lower_match(
    &mut self,
    expr: &TypedExpr,
    scrutinee: &TypedExpr,
    enum_def: &Option<Arc<CalcitEnumDef>>,
    arms: &[TypedMatchArm],
    live_out: &LiveSet,
    outer_reuse: Option<&ReuseCandidate>,
  ) -> (PerceusExpr, LiveSet) {
    let non_local_scrut_ownership = match &scrutinee.kind {
      TypedExprKind::TypeValue(_) => RcOwnershipClass::UnboxedScalar,
      _ => classify_ownership(scrutinee.ty.as_ref()),
    };

    // If a heap-managed scrutinee is not a plain `Local`, bind it to a temporary
    // local first so every arm can drop or reuse it cleanly.
    if non_local_scrut_ownership.is_heap_managed() && !matches!(scrutinee.kind, TypedExprKind::Local { .. }) {
      let tmp = self.alloc_temp_param("scrut", scrutinee.ty.clone());
      let synth_scrut = TypedExpr {
        ty: scrutinee.ty.clone(),
        kind: TypedExprKind::Local {
          sym: tmp.sym.clone(),
          idx: tmp.idx,
        },
        location: None,
      };
      let synth_match = TypedExpr {
        ty: expr.ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(synth_scrut),
          enum_def: enum_def.clone(),
          arms: arms.to_vec(),
        },
        location: None,
      };
      let synth_let = TypedExpr {
        ty: expr.ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: tmp.sym,
            idx: tmp.idx,
            ty: tmp.ty,
          },
          init: Box::new(scrutinee.clone()),
          body: vec![synth_match],
        },
        location: None,
      };
      return self.lower_expr(&synth_let, live_out, outer_reuse);
    }

    let scrut_local_and_ty = match &scrutinee.kind {
      TypedExprKind::Local { sym, idx } => {
        let (local, bound_ty, own) = self.resolve_local_binding(sym, *idx, &scrutinee.ty);
        own.is_heap_managed().then_some((local, bound_ty))
      }
      _ => None,
    };

    let scrut_is_borrowed_param = scrut_local_and_ty.as_ref().is_some_and(|(l, _)| self.borrowed_params.contains(l));
    let scrut_last_use = !scrut_is_borrowed_param && scrut_local_and_ty.as_ref().is_some_and(|(l, _)| !live_out.contains(l));
    let scrut_reuse_cand = if scrut_last_use {
      scrut_local_and_ty.as_ref().map(|(local, bound_ty)| ReuseCandidate {
        local: local.clone(),
        ty: bound_ty.clone(),
        enum_def: enum_def
          .clone()
          .or_else(|| scrutinee.ty.resolve_to_enum().map(Arc::new))
          .or_else(|| bound_ty.resolve_to_enum().map(Arc::new)),
        struct_def: scrutinee
          .ty
          .resolve_to_struct()
          .or_else(|| bound_ty.resolve_to_struct())
          .map(Arc::new),
      })
    } else {
      None
    };

    let mut lowered_arms: Vec<(PerceusMatchPattern, PerceusExpr, LiveSet)> = Vec::with_capacity(arms.len());

    for arm in arms {
      let (p_pattern, bound_params): (PerceusMatchPattern, Vec<PerceusParam>) = match &arm.pattern {
        TypedMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          // If a variant pattern repeats the same binding symbol (most commonly `_`),
          // only the rightmost occurrence can be referenced in `arm.body`; give any
          // earlier shadowed occurrence a unique temp local so its payload is dropped
          // independently without colliding in ownership state or WASM local maps.
          let mut p_bindings: Vec<PerceusParam> = Vec::with_capacity(bindings.len());
          for (i, b) in bindings.iter().enumerate() {
            let shadowed_later_in_pat = bindings[i + 1..].iter().any(|later| later.idx == b.idx && later.sym == b.sym);
            if shadowed_later_in_pat {
              p_bindings.push(self.alloc_temp_param("pat_shadow", b.ty.clone()));
            } else {
              p_bindings.push(PerceusParam::from_typed(b));
            }
          }
          (
            PerceusMatchPattern::Variant {
              tag: tag.clone(),
              variant_index: *variant_index,
              bindings: p_bindings.clone(),
            },
            p_bindings,
          )
        }
        TypedMatchPattern::Wildcard => (PerceusMatchPattern::Wildcard, Vec::new()),
      };

      // Save shadowed outer types/borrowed flags/liveness for pattern bindings.
      let mut saved_types: Vec<(PerceusLocal, Option<Arc<CalcitTypeAnnotation>>)> = Vec::new();
      let mut saved_cow_origins: Vec<(PerceusLocal, PerceusLocal)> = Vec::new();
      let mut shadowed_borrowed: Vec<PerceusLocal> = Vec::new();
      let mut shadowed_live: Vec<PerceusLocal> = Vec::new();
      let mut arm_live_out = live_out.clone();
      for b in &bound_params {
        let local = b.local();
        let prev = self.local_types.insert(local.clone(), b.ty.clone());
        saved_types.push((local.clone(), prev));
        if let Some(orig) = self.cow_field_origins.remove(&local) {
          saved_cow_origins.push((local.clone(), orig));
        }
        let target_hits: Vec<(PerceusLocal, PerceusLocal)> = self
          .cow_field_origins
          .iter()
          .filter(|(_, src)| **src == local)
          .map(|(k, v)| (k.clone(), v.clone()))
          .collect();
        for (k, v) in target_hits {
          self.cow_field_origins.remove(&k);
          saved_cow_origins.push((k, v));
        }
        if self.borrowed_params.remove(&local) {
          shadowed_borrowed.push(local.clone());
        }
        if arm_live_out.remove(&local) {
          shadowed_live.push(local);
        }
      }

      // Prefer reusing the last-use scrutinee when this arm can actually reuse it and it is
      // not shadowed by pattern bindings; otherwise preserve an outer reuse candidate (such
      // as a `Let`-seeded nominal `Struct`) when not shadowed.
      let arm_reuse = scrut_reuse_cand
        .as_ref()
        .filter(|cand| !bound_params.iter().any(|b| b.local() == cand.local) && tail_can_reuse_candidate(&arm.body, cand))
        .or_else(|| outer_reuse.filter(|cand| !bound_params.iter().any(|b| b.local() == cand.local)));

      let (mut arm_body, mut live_arm) = self.lower_expr(&arm.body, &arm_live_out, arm_reuse);

      // Drop any unused heap-managed pattern bindings at arm entry.
      let mut unused_binding_drops = Vec::new();
      for b in &bound_params {
        let local = b.local();
        if !live_arm.contains(&local) {
          if b.ownership.is_heap_managed() {
            unused_binding_drops.push((local, b.ty.clone()));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
      }
      if !unused_binding_drops.is_empty() {
        unused_binding_drops.sort_by(|a, b| a.0.cmp(&b.0));
        arm_body = wrap_expr_with_drops(arm_body, &unused_binding_drops, &mut self.stats);
      }

      // Remove pattern bindings from arm's live-in and restore shadowed outer locals.
      for b in &bound_params {
        live_arm.remove(&b.local());
      }
      for shadowed in shadowed_live {
        live_arm.insert(shadowed);
      }
      for shadowed in shadowed_borrowed {
        self.borrowed_params.insert(shadowed);
      }
      for (local, prev) in saved_types.into_iter().rev() {
        if let Some(old_ty) = prev {
          self.local_types.insert(local, old_ty);
        } else {
          self.local_types.remove(&local);
        }
      }
      for (k, v) in saved_cow_origins.into_iter().rev() {
        self.cow_field_origins.insert(k, v);
      }

      // If `scrut_local` is at its last use and this arm neither consumed nor reused it,
      // drop `scrut_local` at arm entry.
      if scrut_last_use
        && let Some((ref s_local, ref s_bound_ty)) = scrut_local_and_ty
        && !live_arm.contains(s_local)
      {
        arm_body = wrap_expr_with_drops(arm_body, &[(s_local.clone(), s_bound_ty.clone())], &mut self.stats);
        live_arm.insert(s_local.clone());
      }

      lowered_arms.push((p_pattern, arm_body, live_arm));
    }

    // Balance ownership across all match arms.
    let mut live_arms = LiveSet::new();
    for (_, _, arm_live) in &lowered_arms {
      live_arms.extend(arm_live.iter().cloned());
    }
    if !scrut_is_borrowed_param && let Some((ref s_local, _)) = scrut_local_and_ty {
      live_arms.insert(s_local.clone());
    }

    let final_arms: Vec<PerceusMatchArm> = lowered_arms
      .into_iter()
      .map(|(pattern, mut body, arm_live)| {
        let mut arm_drops = Vec::new();
        for local in live_arms.difference(&arm_live) {
          if self.is_heap_local(local) {
            arm_drops.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !arm_drops.is_empty() {
          body = wrap_expr_with_drops(body, &arm_drops, &mut self.stats);
        }
        PerceusMatchArm { pattern, body }
      })
      .collect();

    // Scrutinee: if it is a `HeapManaged` local, `Match` borrows it for tag dispatch
    // while ownership flows into the arms (already accounted for in `live_arms`).
    let (scrut_p, live_in) = if let Some((ref s_local, _)) = scrut_local_and_ty {
      let mut live = live_arms;
      if !scrut_is_borrowed_param {
        live.insert(s_local.clone());
      }
      (
        PerceusExpr::borrowed_local(scrutinee.ty.clone(), s_local.sym.clone(), s_local.idx),
        live,
      )
    } else {
      self.lower_expr(scrutinee, &live_arms, None)
    };

    let node = PerceusExpr::new(
      expr.ty.clone(),
      PerceusExprKind::Match {
        scrutinee: Box::new(scrut_p),
        enum_def: enum_def.clone(),
        arms: final_arms,
      },
    );
    (node, live_in)
  }

  fn collect_borrowed_struct_candidates(
    &self,
    expr: &TypedExpr,
    shadowed: &HashSet<PerceusLocal>,
    seen: &mut HashSet<PerceusLocal>,
    out: &mut Vec<ReuseCandidate>,
  ) {
    match &expr.kind {
      TypedExprKind::StructFieldGet { target, .. } => {
        if let TypedExprKind::Local { sym, idx } = &target.kind {
          let local = PerceusLocal::new(sym.clone(), *idx);
          if !shadowed.contains(&local) && !seen.contains(&local) {
            let bound_ty = self.local_types.get(&local).cloned().unwrap_or_else(|| target.ty.clone());
            if classify_ownership(bound_ty.as_ref()).is_heap_managed() {
              let struct_def = target.ty.resolve_to_struct().or_else(|| bound_ty.resolve_to_struct()).map(Arc::new);
              if struct_def.is_some() {
                seen.insert(local.clone());
                out.push(ReuseCandidate {
                  local,
                  ty: bound_ty,
                  enum_def: None,
                  struct_def,
                });
              }
            }
          }
        } else {
          self.collect_borrowed_struct_candidates(target, shadowed, seen, out);
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        self.collect_borrowed_struct_candidates(init, shadowed, seen, out);
        let mut inner_shadowed = shadowed.clone();
        inner_shadowed.insert(PerceusLocal::from_param(binding));
        for e in body {
          self.collect_borrowed_struct_candidates(e, &inner_shadowed, seen, out);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.collect_borrowed_struct_candidates(scrutinee, shadowed, seen, out);
        for arm in arms {
          let mut arm_shadowed = shadowed.clone();
          insert_match_arm_bindings(&arm.pattern, &mut arm_shadowed);
          self.collect_borrowed_struct_candidates(&arm.body, &arm_shadowed, seen, out);
        }
      }
      _ => for_each_non_binding_typed_expr_child(expr, |c| {
        self.collect_borrowed_struct_candidates(c, shadowed, seen, out);
      }),
    }
  }

  fn find_fields_struct_reuse_candidate(
    &self,
    fields: &[(EdnTag, TypedExpr)],
    struct_def: Option<&Arc<CalcitStructDef>>,
    expr_ty: &Arc<CalcitTypeAnnotation>,
    live_out: &LiveSet,
  ) -> Option<ReuseCandidate> {
    let shadowed = HashSet::new();
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for (_, val) in fields {
      self.collect_borrowed_struct_candidates(val, &shadowed, &mut seen, &mut candidates);
    }
    candidates.into_iter().find(|cand| {
      !live_out.contains(&cand.local)
        && same_nominal_struct(cand.struct_def.as_ref(), &cand.ty, struct_def, expr_ty)
        && !fields
          .iter()
          .any(|(_, v)| expr_consumes_local(v, &cand.local) || expr_mutates_direct_cow_projection(v, &cand.local))
    })
  }

  fn expr_self_reuses_struct_candidate(&self, expr: &TypedExpr, cand: &ReuseCandidate) -> bool {
    match &expr.kind {
      TypedExprKind::StructConstruct { struct_def, fields } => {
        if !same_nominal_struct(cand.struct_def.as_ref(), &cand.ty, struct_def.as_ref(), &expr.ty)
          || fields.iter().any(|(_, v)| expr_consumes_local(v, &cand.local))
        {
          return false;
        }
        let shadowed = HashSet::new();
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for (_, val) in fields {
          self.collect_borrowed_struct_candidates(val, &shadowed, &mut seen, &mut candidates);
        }
        candidates.iter().any(|c| c.local == cand.local)
      }
      TypedExprKind::StructFieldUpdate { target, updates } => {
        matches!(&target.kind, TypedExprKind::Local { sym, idx } if *idx == cand.local.idx && *sym == cand.local.sym)
          && !updates.iter().any(|u| expr_consumes_local(&u.value, &cand.local))
      }
      TypedExprKind::Let { binding, init, body } => {
        if PerceusLocal::from_param(binding) == cand.local || expr_consumes_local(init, &cand.local) {
          return false;
        }
        let Some((tail, pre_tail)) = body.split_last() else {
          return false;
        };
        if pre_tail.iter().any(|e| expr_consumes_local(e, &cand.local)) {
          return false;
        }
        if !body.iter().any(|e| expr_mentions_local(e, &cand.local)) && self.expr_self_reuses_struct_candidate(init, cand) {
          return true;
        }
        let shadowed = HashSet::new();
        let mut seen = HashSet::new();
        let mut init_cands = Vec::new();
        self.collect_borrowed_struct_candidates(init, &shadowed, &mut seen, &mut init_cands);
        if init_cands.iter().any(|c| c.local == cand.local)
          && tail_constructs_same_struct(tail, &cand.local, cand.struct_def.as_ref(), &cand.ty)
        {
          return true;
        }
        self.expr_self_reuses_struct_candidate(tail, cand)
      }
      TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
        !pre.iter().any(|e| expr_consumes_local(e, &cand.local)) && self.expr_self_reuses_struct_candidate(tail, cand)
      }),
      _ => false,
    }
  }

  pub(super) fn find_let_struct_reuse_candidate(
    &self,
    init: &TypedExpr,
    body: &[TypedExpr],
    binding: &TypedParam,
    binding_local: &PerceusLocal,
    live_out: &LiveSet,
  ) -> Option<ReuseCandidate> {
    let tail = body.last()?;
    let pre_tail = &body[..body.len() - 1];
    let shadowed = HashSet::new();
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    self.collect_borrowed_struct_candidates(init, &shadowed, &mut seen, &mut candidates);
    candidates.into_iter().find(|cand| {
      if cand.local == *binding_local
        || live_out.contains(&cand.local)
        || expr_consumes_local(init, &cand.local)
        || pre_tail.iter().any(|e| expr_consumes_local(e, &cand.local))
        || (!body.iter().any(|e| expr_mentions_local(e, &cand.local)) && self.expr_self_reuses_struct_candidate(init, cand))
      {
        return false;
      }
      let outer_cow_locals: HashSet<PerceusLocal> = self
        .cow_field_origins
        .iter()
        .filter(|(_, src)| **src == cand.local)
        .map(|(k, _)| k.clone())
        .collect();
      !let_mutates_projected_cow_field(init, binding, body, &cand.local, &outer_cow_locals)
        && tail_constructs_same_struct(tail, &cand.local, cand.struct_def.as_ref(), &cand.ty)
    })
  }
}
