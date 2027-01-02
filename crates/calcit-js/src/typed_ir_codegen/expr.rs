//! Statement, match, expression, JS host boundary, lambda, literal, and boolean condition emission.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use calcit_core::calcit::{CORE_NS, CalcitEnumDef, CalcitProc, CalcitTypeAnnotation};
use calcit_core::typed_ir::{
  TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedJsImportedBinding, TypedLiteral, TypedMatchArm,
  TypedMatchPattern, TypedParam, TypedProgram, TypedStructFieldUpdate, TypedTypeValue,
};

use super::EmitContext;
use super::defs::{body_has_recur, expr_has_await_js, expr_mutates_local, exprs_mutate_local, format_fn_params};
use super::fast_paths::{
  emit_option_or, emit_option_or_else, emit_option_unwrap_or, emit_option_unwrap_or_else, emit_result_unwrap_or, extract_list_get_args,
  extract_option_result_combinator, should_emit_init_as_stmt, try_emit_builtin_primitive_method_fast_path,
  try_emit_inline_list_hof_stmt_to_target, try_emit_inline_option_result_match_expr, try_emit_option_result_combinator_stmt_to_target,
  try_emit_option_result_match_stmt_to_target,
};
use super::mangle::{
  format_prop_access, is_valid_js_prop_ident, js_obj_literal_key, js_prop_key, js_string, mangle_ident, mangle_local,
};
use super::nominal::{
  DevirtResolution, DevirtTarget, concrete_nominal_struct_def, concrete_nominal_type_id, emit_calcit_impl_value, emit_enum_def_js,
  emit_struct_def_js, emit_trait_def_js, enum_id, impl_cmp_key_js, is_concrete_non_nominal_primitive, is_primitive_js_key_type,
  struct_id, trait_id,
};
use super::procs::{emit_calcit_test_call_direct, emit_call_proc, emit_core_call_direct, emit_core_global_ref};

/// Destination for a statement-lowered [`TypedExpr`]: function return, pre-declared local assignment
/// (optionally breaking out of an enclosing labeled loop/match block), or discarded effect.
#[derive(Clone, Copy)]
pub(super) enum StmtTarget<'a> {
  Return,
  Assign { lhs: &'a str, break_label: Option<&'a str> },
  Discard { break_label: Option<&'a str> },
}

pub(super) fn emit_leaf_to_target(expr_js: &str, target: StmtTarget<'_>, indent: usize, out: &mut String) {
  let pad = " ".repeat(indent);
  match target {
    StmtTarget::Return => {
      let _ = writeln!(out, "{pad}return {expr_js};");
    }
    StmtTarget::Assign { lhs, break_label } => {
      let _ = writeln!(out, "{pad}{lhs} = {expr_js};");
      if let Some(lbl) = break_label {
        let _ = writeln!(out, "{pad}break {lbl};");
      }
    }
    StmtTarget::Discard { break_label } => {
      if expr_js != "undefined" {
        let _ = writeln!(out, "{pad}{expr_js};");
      }
      if let Some(lbl) = break_label {
        let _ = writeln!(out, "{pad}break {lbl};");
      }
    }
  }
}

/// Match an inline tail-recursive `loop` lowered as `CallDynamic { callee: Lambda(f), args }`.
pub(super) fn extract_inline_loop_call(expr: &TypedExpr) -> Option<(&TypedFn, &[TypedExpr])> {
  if let TypedExprKind::CallDynamic { callee, args } = &expr.kind
    && let TypedExprKind::Lambda(f) = &callee.kind
    && !f.is_async
    && f.rest_param.is_none()
    && f.params.len() == args.len()
    && body_has_recur(&f.body)
  {
    Some((f, args))
  } else {
    None
  }
}

/// Emit an inline tail-recursive `loop` (`CallDynamic { callee: Lambda(f), args }`) as a
/// block-scoped `while (true)` loop. When `own_handoff` is `Some((inner_slot_idx, outer_own))`,
/// initializes the inner loop's COW ownership flag from `outer_own` and propagates ownership
/// back to `outer_own` upon loop exit.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_loop_stmt(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  own_handoff: Option<(usize, &str)>,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  emit_inline_loop_stmt_with_unboxed(expr, target, own_handoff, None, indent, bound, ctx, out);
}

#[allow(clippy::too_many_arguments)]
fn emit_inline_loop_stmt_with_unboxed(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  own_handoff: Option<(usize, &str)>,
  unboxed_target: Option<super::UnboxedListKind>,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let Some((f, args)) = extract_inline_loop_call(expr) else {
    unreachable!();
  };
  if own_handoff.is_none() && try_emit_counted_list_builder_js(f, args, unboxed_target, target, indent, ctx, out) {
    return;
  }
  let pad = " ".repeat(indent);
  let emitted_inits: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
  let loop_int_bounds = analyze_inline_loop_int_bounds(f, args, ctx);
  let prev_scope = ctx.in_scope.clone();
  let prev_renames = ctx.local_renames.clone();
  let prev_recur = ctx.recur_params.take();
  let prev_transferred = std::mem::take(&mut ctx.linear_transferred);
  let prev_int_bounds = ctx.local_int_bounds.clone();
  let prev_struct_field_int_bounds = ctx.local_struct_field_int_bounds.clone();
  let prev_bool_locals = ctx.proven_bool_locals.clone();
  let prev_int_elem_lists = ctx.local_int_elem_lists.clone();
  let prev_upper_bounds = ctx.local_numeric_upper_bounds.clone();
  let prev_fresh_locals = ctx.fresh_coll_locals.clone();

  let _ = writeln!(out, "{pad}{{");
  let inner_pad = " ".repeat(indent + 2);
  let mut inner_bound = bound.clone();
  let mut seen_params = HashSet::with_capacity(f.params.len());
  let mut fixed_params = Vec::with_capacity(f.params.len());

  for ((param, init_js), int_bound) in f.params.iter().zip(emitted_inits).zip(loop_int_bounds) {
    let key = (param.sym.clone(), param.idx);
    ctx.proven_bool_locals.remove(&key);
    ctx.local_struct_field_int_bounds.remove(&key);
    if let Some(b) = int_bound {
      ctx.local_int_bounds.insert(key, b);
    } else {
      ctx.local_int_bounds.remove(&key);
    }
    let bind_name = if param.sym.as_ref() == "_" {
      ctx.fresh_tmp("discard")
    } else {
      let raw_name = mangle_local(param);
      let top_level_collision = ctx
        .program
        .modules
        .get(&ctx.current_ns)
        .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == raw_name))
        || raw_name.contains("__");
      if inner_bound.contains(&raw_name)
        || ctx.in_scope.contains(&raw_name)
        || top_level_collision
        || !seen_params.insert(raw_name.clone())
      {
        let fresh = ctx.fresh_tmp(&raw_name);
        ctx.local_renames.insert((param.sym.clone(), param.idx), fresh.clone());
        fresh
      } else {
        ctx.local_renames.remove(&(param.sym.clone(), param.idx));
        raw_name
      }
    };
    let _ = writeln!(out, "{inner_pad}let {bind_name} = {init_js};");
    inner_bound.insert(bind_name.clone());
    ctx.in_scope.insert(bind_name.clone());
    fixed_params.push((bind_name, super::defs::is_core_option_param_type(&param.ty)));
  }

  let linear_slots = super::linear_loop::analyze_linear_loop_params(f, ctx);
  let slot_own_inits: Vec<Option<String>> = args
    .iter()
    .map(|arg| {
      if let TypedExprKind::Local { sym, idx } = &arg.kind
        && let Some(flag) = ctx.local_own_flags.get(&(sym.clone(), *idx))
      {
        return Some(flag.clone());
      }
      if super::linear_loop::is_fresh_container_expr(arg, &ctx.returns_fresh_coll, &ctx.fresh_coll_locals) {
        return Some("true".to_owned());
      }
      None
    })
    .collect();
  let slot_own_init_refs: Vec<Option<&str>> = slot_own_inits.iter().map(|o| o.as_deref()).collect();
  let active_handoff: Option<(usize, &str, String)> = own_handoff.and_then(|(h_idx, outer_own)| {
    linear_slots
      .get(h_idx)
      .and_then(Option::as_ref)
      .map(|slot| (h_idx, outer_own, slot.own_flag_ident.clone()))
  });

  // When propagating ownership back to an outer loop on exit, always break to a dedicated
  // inner loop label so `$own_outer = $own_inner;` runs on every exit path.
  let needs_backprop = active_handoff.is_some() && !matches!(target, StmtTarget::Return);
  let outer_break_label = match target {
    StmtTarget::Assign { break_label, .. } | StmtTarget::Discard { break_label } => break_label,
    StmtTarget::Return => None,
  };
  let fresh_loop_lbl = if needs_backprop {
    Some(ctx.fresh_tmp("loop"))
  } else {
    match target {
      StmtTarget::Assign { break_label: None, .. } | StmtTarget::Discard { break_label: None } => Some(ctx.fresh_tmp("loop")),
      _ => None,
    }
  };
  let body_target = match (&target, fresh_loop_lbl.as_deref()) {
    (StmtTarget::Return, _) => StmtTarget::Return,
    (StmtTarget::Assign { lhs, .. }, Some(new_lbl)) if needs_backprop => StmtTarget::Assign {
      lhs,
      break_label: Some(new_lbl),
    },
    (StmtTarget::Discard { .. }, Some(new_lbl)) if needs_backprop => StmtTarget::Discard {
      break_label: Some(new_lbl),
    },
    (StmtTarget::Assign { lhs, break_label }, new_lbl) => StmtTarget::Assign {
      lhs,
      break_label: break_label.or(new_lbl),
    },
    (StmtTarget::Discard { break_label }, new_lbl) => StmtTarget::Discard {
      break_label: break_label.or(new_lbl),
    },
  };

  ctx.recur_params = Some(super::RecurTarget {
    fixed_params,
    rest_param: None,
    linear_slots: linear_slots.clone(),
  });
  super::linear_loop::emit_own_flag_decls_with_inits(
    &linear_slots,
    active_handoff.as_ref().map(|(idx, outer_own, _)| (*idx, *outer_own)),
    &slot_own_init_refs,
    indent + 2,
    ctx,
    out,
  );
  if let Some(lbl) = &fresh_loop_lbl {
    let _ = writeln!(out, "{inner_pad}{lbl}: while (true) {{");
  } else {
    let _ = writeln!(out, "{inner_pad}while (true) {{");
  }
  emit_body_to_target(&f.body, body_target, indent + 4, &mut inner_bound, ctx, out);
  let _ = writeln!(out, "{inner_pad}}}");
  if needs_backprop && let Some((_, outer_own, inner_own)) = &active_handoff {
    let _ = writeln!(out, "{inner_pad}{outer_own} = {inner_own};");
    if let Some(outer_lbl) = outer_break_label {
      let _ = writeln!(out, "{inner_pad}break {outer_lbl};");
    }
  }
  let _ = writeln!(out, "{pad}}}");

  ctx.in_scope = prev_scope;
  ctx.local_renames = prev_renames;
  ctx.recur_params = prev_recur;
  ctx.linear_transferred = prev_transferred;
  ctx.local_int_bounds = prev_int_bounds;
  ctx.local_struct_field_int_bounds = prev_struct_field_int_bounds;
  ctx.proven_bool_locals = prev_bool_locals;
  ctx.local_int_elem_lists = prev_int_elem_lists;
  ctx.local_numeric_upper_bounds = prev_upper_bounds;
  ctx.fresh_coll_locals = prev_fresh_locals;
}

/// Emit a sequence of expressions in return (tail) position inside a function or IIFE.
pub(super) fn emit_body_return(
  body: &[TypedExpr],
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  emit_body_to_target(body, StmtTarget::Return, indent, bound, ctx, out);
}

pub(super) fn emit_body_to_target(
  body: &[TypedExpr],
  target: StmtTarget<'_>,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  if body.is_empty() {
    emit_leaf_to_target("undefined", target, indent, out);
    return;
  }
  for expr in &body[..body.len() - 1] {
    emit_stmt_effect(expr, indent, ctx, out);
  }
  emit_stmt_to_target(&body[body.len() - 1], target, indent, bound, ctx, out);
}

/// Emit an expression evaluated only for its side effect.
pub(super) fn emit_stmt_effect(expr: &TypedExpr, indent: usize, ctx: &mut EmitContext<'_>, out: &mut String) {
  let sm_start = ctx.body_line_before(out);
  emit_stmt_effect_inner(expr, indent, ctx, out);
  ctx.record_stmt_location(sm_start, out, expr.location.as_deref());
}

fn emit_stmt_effect_inner(expr: &TypedExpr, indent: usize, ctx: &mut EmitContext<'_>, out: &mut String) {
  let pad = " ".repeat(indent);
  match &expr.kind {
    TypedExprKind::Do(items) => {
      for item in items {
        emit_stmt_effect(item, indent, ctx, out);
      }
    }
    _ if extract_inline_loop_call(expr).is_some() || should_emit_init_as_stmt(expr, ctx) => {
      let prev_recur = ctx.recur_params.take();
      let prev_scope = ctx.in_scope.clone();
      let prev_renames = ctx.local_renames.clone();
      let prev_int_bounds = ctx.local_int_bounds.clone();
      let prev_struct_field_int_bounds = ctx.local_struct_field_int_bounds.clone();
      let prev_bool_locals = ctx.proven_bool_locals.clone();
      let mut effect_bound = ctx.in_scope.clone();
      let needs_block = matches!(expr.kind, TypedExprKind::Let { .. } | TypedExprKind::Do(_));
      let inner_indent = if needs_block {
        let _ = writeln!(out, "{pad}{{");
        indent + 2
      } else {
        indent
      };
      emit_stmt_to_target(
        expr,
        StmtTarget::Discard { break_label: None },
        inner_indent,
        &mut effect_bound,
        ctx,
        out,
      );
      if needs_block {
        let _ = writeln!(out, "{pad}}}");
      }
      ctx.in_scope = prev_scope;
      ctx.local_renames = prev_renames;
      ctx.recur_params = prev_recur;
      ctx.local_int_bounds = prev_int_bounds;
      ctx.local_struct_field_int_bounds = prev_struct_field_int_bounds;
      ctx.proven_bool_locals = prev_bool_locals;
    }
    _ => {
      let expr_js = emit_expr(expr, ctx);
      let _ = writeln!(out, "{pad}{expr_js};");
    }
  }
}

/// Emit a single expression in return (tail) position, avoiding unnecessary IIFEs
/// and propagating tail position into `let`, `if`, `match`, `do`, and `recur`.
pub(super) fn emit_stmt_return(
  expr: &TypedExpr,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  emit_stmt_to_target(expr, StmtTarget::Return, indent, bound, ctx, out);
}

pub(super) fn emit_stmt_to_target(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let sm_start = ctx.body_line_before(out);
  emit_stmt_to_target_inner(expr, target, indent, bound, ctx, out);
  ctx.record_stmt_location(sm_start, out, expr.location.as_deref());
}

fn emit_stmt_to_target_inner(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  bound: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  match &expr.kind {
    TypedExprKind::Do(items) => {
      emit_body_to_target(items, target, indent, bound, ctx, out);
    }
    TypedExprKind::Let { binding, init, body } => {
      let init_as_stmt = should_emit_init_as_stmt(init, ctx);
      if binding.sym.as_ref() == "_" {
        if init_as_stmt {
          let prev_recur = ctx.recur_params.take();
          let prev_scope = ctx.in_scope.clone();
          let prev_renames = ctx.local_renames.clone();
          let mut init_bound = bound.clone();
          let needs_block = matches!(init.kind, TypedExprKind::Let { .. } | TypedExprKind::Do(_));
          let inner_indent = if needs_block {
            let _ = writeln!(out, "{pad}{{");
            indent + 2
          } else {
            indent
          };
          emit_stmt_to_target(
            init,
            StmtTarget::Discard { break_label: None },
            inner_indent,
            &mut init_bound,
            ctx,
            out,
          );
          if needs_block {
            let _ = writeln!(out, "{pad}}}");
          }
          ctx.in_scope = prev_scope;
          ctx.local_renames = prev_renames;
          ctx.recur_params = prev_recur;
        } else {
          let init_js = emit_expr(init, ctx);
          let _ = writeln!(out, "{pad}{init_js};");
        }
        emit_body_to_target(body, target, indent, bound, ctx, out);
        return;
      }

      let raw_name = mangle_local(binding);
      let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
      let bind_name = if collides_recur { ctx.fresh_tmp(&raw_name) } else { raw_name };
      let is_mutated = exprs_mutate_local(body, binding);
      let init_int_bound = if !is_mutated { expr_int_abs_bound(init, ctx) } else { None };
      let init_struct_field_bounds = if !is_mutated {
        extract_struct_field_int_bounds(init, ctx)
      } else {
        None
      };
      let init_is_bool = !is_mutated && expr_is_guaranteed_js_boolean(init, ctx);
      let binding_key = (binding.sym.clone(), binding.idx);
      let decl_kw = if is_mutated { "let" } else { "const" };
      let top_level_collision = ctx
        .program
        .modules
        .get(&ctx.current_ns)
        .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == bind_name))
        || bind_name.contains("__");
      let shadowing = bound.contains(&bind_name) || ctx.in_scope.contains(&bind_name) || top_level_collision;

      if init_as_stmt {
        // Emit statement-level `init` BEFORE activating `binding`'s rename/scope so any
        // outer binding with the same name remains visible inside `init` without TDZ hazards.
        // If `init` itself introduces a local binding with the same JS name, assign into a
        // fresh temp first so the inner binding cannot shadow `dest_lhs`.
        let init_shadows_dest = expr_binds_ident(init, &bind_name);
        let dest_lhs = if shadowing || init_shadows_dest {
          ctx.fresh_tmp("let")
        } else {
          bind_name.clone()
        };
        let init_handoff: Option<(usize, usize, String)> = if extract_inline_loop_call(init).is_some()
          && !exprs_mutate_local(body, binding)
          && let Some(rp) = ctx.recur_params.as_ref()
        {
          let mut found = None;
          for (slot_idx, slot_opt) in rp.linear_slots.iter().enumerate() {
            let Some(slot) = slot_opt else { continue };
            let outer_dead_after = (slot.param.idx == binding.idx && slot.param.sym == binding.sym)
              || !body.iter().any(|e| super::linear_loop::expr_mentions_local(e, &slot.param));
            if outer_dead_after
              && let Some(inner_idx) =
                super::linear_loop::match_linear_inner_loop_handoff_with_ctx(init, &slot.param, slot.kind, &ctx.cow_companions)
            {
              found = Some((slot_idx, inner_idx, slot.own_flag_ident.clone()));
              break;
            }
          }
          if found.is_none() {
            for ((t_sym, t_idx), &slot_idx) in &ctx.linear_transferred {
              let Some(Some(slot)) = rp.linear_slots.get(slot_idx) else {
                continue;
              };
              let alias_param = TypedParam {
                sym: t_sym.clone(),
                idx: *t_idx,
                ty: slot.param.ty.clone(),
              };
              let alias_dead_after = (alias_param.idx == binding.idx && alias_param.sym == binding.sym)
                || !body.iter().any(|e| super::linear_loop::expr_mentions_local(e, &alias_param));
              if alias_dead_after
                && let Some(inner_idx) =
                  super::linear_loop::match_linear_inner_loop_handoff_with_ctx(init, &alias_param, slot.kind, &ctx.cow_companions)
              {
                found = Some((slot_idx, inner_idx, slot.own_flag_ident.clone()));
                break;
              }
            }
          }
          found
        } else {
          None
        };

        // Sequential loop ownership propagation (outside an active loop handoff):
        // e.g. `let after_vel = (loop (bs bodies) ...); (loop (out after_vel) ...)`.
        let seq_loop_own: Option<(usize, String, String)> = if init_handoff.is_none()
          && !is_mutated
          && count_local_uses_in_body(body, binding) <= 1
          && let Some((inner_fn, inner_args)) = extract_inline_loop_call(init)
        {
          let mut hit = None;
          for (idx, a) in inner_args.iter().enumerate() {
            if let TypedExprKind::Local { sym, idx: lidx } = &a.kind
              && let Some(in_flag) = ctx.local_own_flags.get(&(sym.clone(), *lidx)).cloned()
              && let Some(p) = inner_fn.params.get(idx)
              && super::linear_loop::match_linear_inner_loop_handoff_with_ctx(
                init,
                &TypedParam {
                  sym: sym.clone(),
                  idx: *lidx,
                  ty: p.ty.clone(),
                },
                if matches!(
                  CalcitTypeAnnotation::expand_schema_alias(&p.ty).as_ref(),
                  CalcitTypeAnnotation::List(_)
                ) {
                  super::linear_loop::LinearCollKind::List
                } else {
                  continue;
                },
                &ctx.cow_companions,
              ) == Some(idx)
            {
              let seq_flag = ctx.fresh_tmp("own");
              hit = Some((idx, seq_flag, in_flag));
              break;
            }
          }
          hit
        } else {
          None
        };

        let unboxed_family = if init_handoff.is_none()
          && seq_loop_own.is_none()
          && !is_mutated
          && extract_counted_list_builder_spec_from_expr(init).is_some()
        {
          analyze_unboxed_list_family_for_let(binding, body, ctx)
        } else {
          None
        };

        let _ = writeln!(out, "{pad}let {dest_lhs};");
        if let Some((ub_kind, _)) = &unboxed_family {
          let mut init_bound = bound.clone();
          init_bound.insert(dest_lhs.clone());
          emit_inline_loop_stmt_with_unboxed(
            init,
            StmtTarget::Assign {
              lhs: &dest_lhs,
              break_label: None,
            },
            None,
            Some(*ub_kind),
            indent,
            &mut init_bound,
            ctx,
            out,
          );
        } else if let Some((_, inner_idx, ref outer_own)) = init_handoff {
          let mut init_bound = bound.clone();
          init_bound.insert(dest_lhs.clone());
          emit_inline_loop_stmt(
            init,
            StmtTarget::Assign {
              lhs: &dest_lhs,
              break_label: None,
            },
            Some((inner_idx, outer_own.as_str())),
            indent,
            &mut init_bound,
            ctx,
            out,
          );
        } else if let Some((inner_idx, ref seq_flag, ref in_flag)) = seq_loop_own {
          let _ = writeln!(out, "{pad}let {seq_flag} = {in_flag};");
          let mut init_bound = bound.clone();
          init_bound.insert(dest_lhs.clone());
          init_bound.insert(seq_flag.clone());
          emit_inline_loop_stmt(
            init,
            StmtTarget::Assign {
              lhs: &dest_lhs,
              break_label: None,
            },
            Some((inner_idx, seq_flag.as_str())),
            indent,
            &mut init_bound,
            ctx,
            out,
          );
        } else {
          let prev_recur = ctx.recur_params.take();
          let prev_transferred = std::mem::take(&mut ctx.linear_transferred);
          let prev_scope = ctx.in_scope.clone();
          let prev_renames = ctx.local_renames.clone();
          let mut init_bound = bound.clone();
          init_bound.insert(dest_lhs.clone());
          let needs_block = matches!(init.kind, TypedExprKind::Let { .. } | TypedExprKind::Do(_));
          let inner_indent = if needs_block {
            let _ = writeln!(out, "{pad}{{");
            indent + 2
          } else {
            indent
          };
          emit_stmt_to_target(
            init,
            StmtTarget::Assign {
              lhs: &dest_lhs,
              break_label: None,
            },
            inner_indent,
            &mut init_bound,
            ctx,
            out,
          );
          if needs_block {
            let _ = writeln!(out, "{pad}}}");
          }
          ctx.in_scope = prev_scope;
          ctx.local_renames = prev_renames;
          ctx.recur_params = prev_recur;
          ctx.linear_transferred = prev_transferred;
        }

        let prev_transferred_entry = init_handoff
          .as_ref()
          .map(|(slot_idx, _, _)| ctx.linear_transferred.insert((binding.sym.clone(), binding.idx), *slot_idx));
        let prev_seq_own = seq_loop_own
          .as_ref()
          .map(|(_, seq_flag, _)| ctx.local_own_flags.insert(binding_key.clone(), seq_flag.clone()));
        let prev_unboxed_entries: Vec<(LocalKey, Option<super::UnboxedListKind>)> =
          if let Some((ub_kind, ref fam_keys)) = unboxed_family {
            fam_keys
              .iter()
              .map(|k| (k.clone(), ctx.unboxed_list_locals.insert(k.clone(), ub_kind)))
              .collect()
          } else {
            Vec::new()
          };

        let prev_rename = if collides_recur {
          ctx.local_renames.insert((binding.sym.clone(), binding.idx), bind_name.clone())
        } else {
          ctx.local_renames.remove(&(binding.sym.clone(), binding.idx))
        };
        let prev_int_bound = if let Some(b) = init_int_bound {
          ctx.local_int_bounds.insert(binding_key.clone(), b)
        } else {
          ctx.local_int_bounds.remove(&binding_key)
        };
        let prev_struct_fields = if let Some(fields) = init_struct_field_bounds {
          ctx.local_struct_field_int_bounds.insert(binding_key.clone(), fields)
        } else {
          ctx.local_struct_field_int_bounds.remove(&binding_key)
        };
        let prev_bool_local = if init_is_bool {
          !ctx.proven_bool_locals.insert(binding_key.clone())
        } else {
          ctx.proven_bool_locals.remove(&binding_key)
        };
        let init_int_elem_list = if decl_kw == "const" {
          expr_int_elem_list_bound(init, ctx)
        } else {
          None
        };
        let prev_int_elem_list = if let Some(b) = init_int_elem_list {
          ctx.local_int_elem_lists.insert(binding_key.clone(), b)
        } else {
          ctx.local_int_elem_lists.remove(&binding_key)
        };
        let init_is_fresh_coll = decl_kw == "const"
          && super::linear_loop::is_fresh_container_expr(init, &ctx.returns_fresh_coll, &ctx.fresh_coll_locals)
          && count_local_uses_in_body(body, binding) <= 1;
        let prev_fresh_coll = if init_is_fresh_coll {
          !ctx.fresh_coll_locals.insert(binding_key.clone())
        } else {
          ctx.fresh_coll_locals.remove(&binding_key)
        };
        let array_bound_local = extract_array_length_upper_bound_local(init);
        let prev_upper_bound = array_bound_local
          .as_ref()
          .map(|k| (k.clone(), ctx.local_numeric_upper_bounds.insert(k.clone(), 4_294_967_295)));
        if shadowing {
          let _ = writeln!(out, "{pad}{{");
          let _ = writeln!(out, "{pad}  {decl_kw} {bind_name} = {dest_lhs};");
          let prev_scope = ctx.in_scope.clone();
          let mut inner_bound = bound.clone();
          inner_bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
          emit_body_to_target(body, target, indent + 2, &mut inner_bound, ctx, out);
          ctx.in_scope = prev_scope;
          let _ = writeln!(out, "{pad}}}");
        } else {
          if init_shadows_dest {
            let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {dest_lhs};");
          }
          let prev_scope = ctx.in_scope.clone();
          bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
          emit_body_to_target(body, target, indent, bound, ctx, out);
          ctx.in_scope = prev_scope;
        }
        if let Some(prev_b) = prev_int_bound {
          ctx.local_int_bounds.insert(binding_key.clone(), prev_b);
        } else {
          ctx.local_int_bounds.remove(&binding_key);
        }
        if let Some(prev_sf) = prev_struct_fields {
          ctx.local_struct_field_int_bounds.insert(binding_key.clone(), prev_sf);
        } else {
          ctx.local_struct_field_int_bounds.remove(&binding_key);
        }
        if prev_bool_local {
          ctx.proven_bool_locals.insert(binding_key.clone());
        } else {
          ctx.proven_bool_locals.remove(&binding_key);
        }
        if let Some(prev_iel) = prev_int_elem_list {
          ctx.local_int_elem_lists.insert(binding_key.clone(), prev_iel);
        } else {
          ctx.local_int_elem_lists.remove(&binding_key);
        }
        if prev_fresh_coll {
          ctx.fresh_coll_locals.insert(binding_key.clone());
        } else {
          ctx.fresh_coll_locals.remove(&binding_key);
        }
        if let Some((k, prev_ub)) = prev_upper_bound {
          if let Some(ub) = prev_ub {
            ctx.local_numeric_upper_bounds.insert(k, ub);
          } else {
            ctx.local_numeric_upper_bounds.remove(&k);
          }
        }
        if let Some(prev_slot) = prev_transferred_entry {
          if let Some(ps) = prev_slot {
            ctx.linear_transferred.insert((binding.sym.clone(), binding.idx), ps);
          } else {
            ctx.linear_transferred.remove(&(binding.sym.clone(), binding.idx));
          }
        }
        if let Some(prev_so) = prev_seq_own {
          if let Some(f) = prev_so {
            ctx.local_own_flags.insert(binding_key, f);
          } else {
            ctx.local_own_flags.remove(&binding_key);
          }
        }
        for (k, prev_ub) in prev_unboxed_entries {
          if let Some(u) = prev_ub {
            ctx.unboxed_list_locals.insert(k, u);
          } else {
            ctx.unboxed_list_locals.remove(&k);
          }
        }
        if let Some(prev) = prev_rename {
          ctx.local_renames.insert((binding.sym.clone(), binding.idx), prev);
        } else {
          ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
        }
        return;
      }

      // In-loop `let` linear COW step transfer (`let p2 = rotate_left(p1, r)` or `let cc2 = .assoc cc r c_val`)
      // when the source slot param is dead in `body`.
      if !shadowing
        && !is_mutated
        && let Some(rp) = ctx.recur_params.clone()
      {
        let mut linear_let_hit = None;
        for (slot_idx, slot_opt) in rp.linear_slots.iter().enumerate() {
          let Some(slot) = slot_opt else { continue };
          let dead_after = (slot.param.idx == binding.idx && slot.param.sym == binding.sym)
            || !body.iter().any(|e| super::linear_loop::expr_mentions_local(e, &slot.param));
          if !dead_after {
            continue;
          }
          if let Some((c_ns, c_def, c_args, _)) =
            super::linear_loop::match_cow_companion_call(init, &slot.param, slot.kind, &ctx.cow_companions)
          {
            linear_let_hit = Some((
              slot_idx,
              slot.own_flag_ident.clone(),
              Ok((c_ns.clone(), c_def.clone(), c_args.to_vec())),
            ));
            break;
          }
          if slot.kind == super::linear_loop::LinearCollKind::List
            && let Some((idx_e, val_e)) = super::linear_loop::match_single_list_assoc_on_param(init, &slot.param)
            && let Some((lhs_name, _)) = rp.fixed_params.get(slot_idx)
          {
            linear_let_hit = Some((
              slot_idx,
              slot.own_flag_ident.clone(),
              Err((lhs_name.clone(), idx_e.clone(), val_e.clone())),
            ));
            break;
          }
        }
        if let Some((slot_idx, own_ident, kind)) = linear_let_hit {
          match kind {
            Ok((c_ns, c_def, c_args)) => {
              let callee_cow_js = ctx.cow_companion_ident(&c_ns, &c_def);
              let mut emitted_args: Vec<String> = c_args.iter().map(|a| emit_expr(a, ctx)).collect();
              emitted_args.push(own_ident.clone());
              ctx.record_opt(super::JsOptFlag::InterproceduralCowHandoff);
              let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {callee_cow_js}({});", emitted_args.join(", "));
              let _ = writeln!(out, "{pad}{own_ident} = $cowState.own;");
            }
            Err((lhs_name, idx_e, val_e)) => {
              super::linear_loop::emit_let_linear_list_assoc(
                &lhs_name, &own_ident, &idx_e, &val_e, &bind_name, decl_kw, indent, ctx, out,
              );
            }
          }
          let prev_transferred_entry = ctx.linear_transferred.insert(binding_key.clone(), slot_idx);
          let prev_rename = if collides_recur {
            ctx.local_renames.insert(binding_key.clone(), bind_name.clone())
          } else {
            ctx.local_renames.remove(&binding_key)
          };
          let prev_scope = ctx.in_scope.clone();
          bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
          emit_body_to_target(body, target, indent, bound, ctx, out);
          ctx.in_scope = prev_scope;
          if let Some(ps) = prev_transferred_entry {
            ctx.linear_transferred.insert(binding_key.clone(), ps);
          } else {
            ctx.linear_transferred.remove(&binding_key);
          }
          if let Some(prev) = prev_rename {
            ctx.local_renames.insert(binding_key, prev);
          } else {
            ctx.local_renames.remove(&binding_key);
          }
          return;
        }
      }

      // Check for non-escaping fixed-size constant-fill TypedArray specialization
      // (e.g. `let init-tape = (make-number-list 256 0)` -> `new Float64Array(256)`).
      if !shadowing
        && !is_mutated
        && let TypedExprKind::CallDirect {
          callee_ns,
          callee_def,
          args: fill_args,
        } = &init.kind
        && fill_args.len() == 2
        && ctx.returns_param_fill_list.get(&(callee_ns.clone(), callee_def.clone())) == Some(&1)
        && let Some((ub_kind, fam_keys)) = analyze_unboxed_list_family_for_let(binding, body, ctx)
      {
        let n_js = emit_expr(&fill_args[0], ctx);
        let val_js = emit_expr(&fill_args[1], ctx);
        let cnt_tmp = ctx.fresh_tmp("cnt");
        let _ = writeln!(out, "{pad}const {cnt_tmp} = Math.max(0, Math.ceil({n_js}));");
        ctx.record_opt(super::JsOptFlag::UnboxedTypedArrayBacking);
        let ctor = ub_kind.js_ctor();
        let is_zero_fill = matches!(&fill_args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(v)) if *v == 0.0)
          || matches!(&fill_args[1].kind, TypedExprKind::Literal(TypedLiteral::Bool(false)));
        if is_zero_fill {
          let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = new {ctor}({cnt_tmp});");
        } else {
          let fill_expr = if ub_kind == super::UnboxedListKind::BoolU8 {
            format!("(({val_js}) ? 1 : 0)")
          } else {
            val_js
          };
          let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = new {ctor}({cnt_tmp}).fill({fill_expr});");
        }
        let prev_unboxed_entries: Vec<(LocalKey, Option<super::UnboxedListKind>)> = fam_keys
          .iter()
          .map(|k| (k.clone(), ctx.unboxed_list_locals.insert(k.clone(), ub_kind)))
          .collect();
        let prev_rename = if collides_recur {
          ctx.local_renames.insert(binding_key.clone(), bind_name.clone())
        } else {
          ctx.local_renames.remove(&binding_key)
        };
        let prev_scope = ctx.in_scope.clone();
        bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_to_target(body, target, indent, bound, ctx, out);
        ctx.in_scope = prev_scope;
        for (k, prev_ub) in prev_unboxed_entries {
          if let Some(u) = prev_ub {
            ctx.unboxed_list_locals.insert(k, u);
          } else {
            ctx.unboxed_list_locals.remove(&k);
          }
        }
        if let Some(prev) = prev_rename {
          ctx.local_renames.insert(binding_key, prev);
        } else {
          ctx.local_renames.remove(&binding_key);
        }
        return;
      }

      let init_js = emit_expr(init, ctx);
      let prev_rename = if collides_recur {
        ctx.local_renames.insert((binding.sym.clone(), binding.idx), bind_name.clone())
      } else {
        ctx.local_renames.remove(&(binding.sym.clone(), binding.idx))
      };
      let prev_int_bound = if let Some(b) = init_int_bound {
        ctx.local_int_bounds.insert(binding_key.clone(), b)
      } else {
        ctx.local_int_bounds.remove(&binding_key)
      };
      let prev_struct_fields = if let Some(fields) = init_struct_field_bounds {
        ctx.local_struct_field_int_bounds.insert(binding_key.clone(), fields)
      } else {
        ctx.local_struct_field_int_bounds.remove(&binding_key)
      };
      let prev_bool_local = if init_is_bool {
        !ctx.proven_bool_locals.insert(binding_key.clone())
      } else {
        ctx.proven_bool_locals.remove(&binding_key)
      };
      let init_int_elem_list = if decl_kw == "const" {
        expr_int_elem_list_bound(init, ctx)
      } else {
        None
      };
      let prev_int_elem_list = if let Some(b) = init_int_elem_list {
        ctx.local_int_elem_lists.insert(binding_key.clone(), b)
      } else {
        ctx.local_int_elem_lists.remove(&binding_key)
      };
      let init_is_fresh_coll = decl_kw == "const"
        && super::linear_loop::is_fresh_container_expr(init, &ctx.returns_fresh_coll, &ctx.fresh_coll_locals)
        && count_local_uses_in_body(body, binding) <= 1;
      let prev_fresh_coll = if init_is_fresh_coll {
        !ctx.fresh_coll_locals.insert(binding_key.clone())
      } else {
        ctx.fresh_coll_locals.remove(&binding_key)
      };
      let array_bound_local = extract_array_length_upper_bound_local(init);
      let prev_upper_bound = array_bound_local
        .as_ref()
        .map(|k| (k.clone(), ctx.local_numeric_upper_bounds.insert(k.clone(), 4_294_967_295)));
      if shadowing {
        // Evaluate `init` in the outer block before opening the shadowing block
        // so referencing the outer binding in `init` never triggers a JS TDZ error.
        let tmp = ctx.fresh_tmp("let");
        let _ = writeln!(out, "{pad}const {tmp} = {init_js};");
        let _ = writeln!(out, "{pad}{{");
        let _ = writeln!(out, "{pad}  {decl_kw} {bind_name} = {tmp};");
        let prev_scope = ctx.in_scope.clone();
        let mut inner_bound = bound.clone();
        inner_bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_to_target(body, target, indent + 2, &mut inner_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}}}");
      } else {
        let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {init_js};");
        let prev_scope = ctx.in_scope.clone();
        bound.insert(bind_name.clone());
        ctx.in_scope.insert(bind_name);
        emit_body_to_target(body, target, indent, bound, ctx, out);
        ctx.in_scope = prev_scope;
      }
      if let Some(prev_b) = prev_int_bound {
        ctx.local_int_bounds.insert(binding_key.clone(), prev_b);
      } else {
        ctx.local_int_bounds.remove(&binding_key);
      }
      if let Some(prev_sf) = prev_struct_fields {
        ctx.local_struct_field_int_bounds.insert(binding_key.clone(), prev_sf);
      } else {
        ctx.local_struct_field_int_bounds.remove(&binding_key);
      }
      if prev_bool_local {
        ctx.proven_bool_locals.insert(binding_key.clone());
      } else {
        ctx.proven_bool_locals.remove(&binding_key);
      }
      if let Some(prev_iel) = prev_int_elem_list {
        ctx.local_int_elem_lists.insert(binding_key.clone(), prev_iel);
      } else {
        ctx.local_int_elem_lists.remove(&binding_key);
      }
      if prev_fresh_coll {
        ctx.fresh_coll_locals.insert(binding_key.clone());
      } else {
        ctx.fresh_coll_locals.remove(&binding_key);
      }
      if let Some((k, prev_ub)) = prev_upper_bound {
        if let Some(ub) = prev_ub {
          ctx.local_numeric_upper_bounds.insert(k, ub);
        } else {
          ctx.local_numeric_upper_bounds.remove(&k);
        }
      }
      if let Some(prev) = prev_rename {
        ctx.local_renames.insert((binding.sym.clone(), binding.idx), prev);
      } else {
        ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_checked_bool_cond(cond, ctx);
      let _ = writeln!(out, "{pad}if ({cond_js}) {{");
      let mut then_bound = bound.clone();
      emit_stmt_to_target(then_branch, target, indent + 2, &mut then_bound, ctx, out);
      let _ = writeln!(out, "{pad}}} else {{");
      let mut else_bound = bound.clone();
      emit_stmt_to_target(else_branch, target, indent + 2, &mut else_bound, ctx, out);
      let _ = writeln!(out, "{pad}}}");
    }
    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      emit_match_stmt_to_target(scrutinee, enum_def.as_ref(), arms, target, indent, bound, ctx, out);
    }
    TypedExprKind::CallMethod { .. } | TypedExprKind::CallDirect { .. } | TypedExprKind::CallProc { .. }
      if try_emit_inline_list_hof_stmt_to_target(expr, target, indent, bound, ctx, out) => {}
    TypedExprKind::CallMethod { .. } | TypedExprKind::CallDirect { .. }
      if try_emit_option_result_combinator_stmt_to_target(expr, target, indent, bound, ctx, out) => {}
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && callee_def.as_ref() == "&try-catch"
      && args.len() == 2
      && matches!(&args[0].kind, TypedExprKind::Lambda(f) if f.params.is_empty()) =>
    {
      let TypedExprKind::Lambda(f) = &args[0].kind else {
        unreachable!();
      };
      let handler_js = emit_expr(&args[1], ctx);
      let catch_err = ctx.fresh_tmp("err");
      let _ = writeln!(out, "{pad}try {{");
      let mut try_bound = bound.clone();
      emit_body_to_target(&f.body, target, indent + 2, &mut try_bound, ctx, out);
      let _ = writeln!(out, "{pad}}} catch ({catch_err}) {{");
      let catch_call =
        format!("({handler_js})(typeof {catch_err}?.message === \"string\" ? {catch_err}.message : String({catch_err}))");
      emit_leaf_to_target(&catch_call, target, indent + 2, out);
      let _ = writeln!(out, "{pad}}}");
    }
    _ if extract_inline_loop_call(expr).is_some() => {
      let tail_handoff: Option<(usize, String)> = if matches!(target, StmtTarget::Return)
        && let Some(rp) = ctx.recur_params.as_ref()
      {
        rp.linear_slots.iter().flatten().find_map(|slot| {
          super::linear_loop::match_linear_inner_loop_handoff(expr, &slot.param, slot.kind)
            .map(|inner_idx| (inner_idx, slot.own_flag_ident.clone()))
        })
      } else {
        None
      };
      emit_inline_loop_stmt(
        expr,
        target,
        tail_handoff.as_ref().map(|(idx, own)| (*idx, own.as_str())),
        indent,
        bound,
        ctx,
        out,
      );
    }
    TypedExprKind::Recur(args) => {
      let Some(target_recur) = ctx.recur_params.clone() else {
        ctx.push_error("`recur` encountered outside of a tail-recursive function body");
        return;
      };
      let min_required = target_recur
        .fixed_params
        .iter()
        .rposition(|(_, is_opt)| !*is_opt)
        .map_or(0, |idx| idx + 1);
      let arity_ok = if target_recur.rest_param.is_some() {
        args.len() >= min_required
      } else {
        args.len() >= min_required && args.len() <= target_recur.fixed_params.len()
      };
      if !arity_ok {
        ctx.push_error(format!(
          "`recur` arity mismatch: expected {} argument(s), got {}",
          target_recur.fixed_params.len(),
          args.len()
        ));
        return;
      }
      if target_recur.has_linear_slots() {
        super::linear_loop::emit_linear_recur(args, &target_recur.fixed_params, &target_recur.linear_slots, indent, ctx, out);
        return;
      }
      struct ChangedRecurSlot<'a> {
        lhs: String,
        rhs_js: String,
        rhs_ast: &'a [TypedExpr],
      }
      let emitted_args: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      let mut changed: Vec<ChangedRecurSlot<'_>> =
        Vec::with_capacity(target_recur.fixed_params.len() + usize::from(target_recur.rest_param.is_some()));
      for (idx, (name, _)) in target_recur.fixed_params.iter().enumerate() {
        if let Some(arg) = args.get(idx) {
          let rhs_js = emitted_args[idx].clone();
          if matches!(arg.kind, TypedExprKind::Local { .. }) && rhs_js == *name {
            continue;
          }
          changed.push(ChangedRecurSlot {
            lhs: name.clone(),
            rhs_js,
            rhs_ast: &args[idx..=idx],
          });
        } else {
          changed.push(ChangedRecurSlot {
            lhs: name.clone(),
            rhs_js: "$none".to_owned(),
            rhs_ast: &[],
          });
        }
      }
      if let Some(rest_name) = &target_recur.rest_param {
        let tail_start = target_recur.fixed_params.len().min(emitted_args.len());
        changed.push(ChangedRecurSlot {
          lhs: rest_name.clone(),
          rhs_js: format!("[{}]", emitted_args[tail_start..].join(", ")),
          rhs_ast: &args[tail_start..],
        });
      }
      match changed.as_slice() {
        [] => {
          let _ = writeln!(out, "{pad}continue;");
        }
        [only] => {
          let _ = writeln!(out, "{pad}{} = {};", only.lhs, only.rhs_js);
          let _ = writeln!(out, "{pad}continue;");
        }
        _ => {
          let mut deferred: Vec<(&str, String)> = Vec::new();
          for i in 0..changed.len() {
            let read_later = changed[i + 1..]
              .iter()
              .any(|later| later.rhs_ast.iter().any(|e| expr_may_reference_ident(e, &changed[i].lhs, ctx)));
            if read_later {
              let tmp = ctx.fresh_tmp("rn");
              let _ = writeln!(out, "{pad}const {tmp} = {};", changed[i].rhs_js);
              deferred.push((&changed[i].lhs, tmp));
            } else {
              let _ = writeln!(out, "{pad}{} = {};", changed[i].lhs, changed[i].rhs_js);
            }
          }
          for (lhs, tmp) in deferred {
            let _ = writeln!(out, "{pad}{lhs} = {tmp};");
          }
          let _ = writeln!(out, "{pad}continue;");
        }
      }
    }
    _ => {
      if super::linear_loop::try_emit_linear_tail_exit_list_assoc(expr, target, indent, ctx, out) {
        return;
      }
      if ctx.cow_return_mode && matches!(target, StmtTarget::Return) {
        if let TypedExprKind::Local { sym, idx } = &expr.kind {
          let own_expr: Option<String> = ctx
            .recur_params
            .as_ref()
            .and_then(|rp| {
              rp.linear_slots
                .iter()
                .flatten()
                .find(|s| s.param.sym == *sym && s.param.idx == *idx)
                .map(|s| s.own_flag_ident.clone())
            })
            .or_else(|| ctx.local_own_flags.get(&(sym.clone(), *idx)).cloned())
            .or_else(|| {
              super::linear_loop::is_fresh_container_expr(expr, &ctx.returns_fresh_coll, &ctx.fresh_coll_locals)
                .then(|| "true".to_owned())
            });
          let flag_js = own_expr.as_deref().unwrap_or("false");
          let _ = writeln!(out, "{pad}$cowState.own = {flag_js};");
        } else {
          let flag_js = if super::linear_loop::is_fresh_container_expr(expr, &ctx.returns_fresh_coll, &ctx.fresh_coll_locals) {
            "true"
          } else {
            "false"
          };
          let _ = writeln!(out, "{pad}$cowState.own = {flag_js};");
        }
      }
      let expr_js = emit_expr(expr, ctx);
      emit_leaf_to_target(&expr_js, target, indent, out);
    }
  }
}

/// Resolve a concrete nominal `CalcitEnumDef` from a type annotation (checking both
/// `program.modules` and `expand_schema_alias(...).resolve_to_enum()`).
fn resolve_concrete_nominal_enum_def(
  program: &TypedProgram,
  current_ns: &Arc<str>,
  ty: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitEnumDef>> {
  use CalcitTypeAnnotation as T;
  if let T::TypeRef(name, _) = ty.as_ref() {
    let stripped = name.trim_start_matches('\'');
    if let Some((ns, def_name)) = stripped.split_once('/') {
      if let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
        && let TypedDefKind::EnumDef(e) = &def.kind
      {
        return Some(e.clone());
      }
    } else if let Some(def) = program.modules.get(current_ns.as_ref()).and_then(|m| m.defs.get(stripped))
      && let TypedDefKind::EnumDef(e) = &def.kind
    {
      return Some(e.clone());
    }
  }
  let expanded = T::expand_schema_alias(ty);
  match expanded.as_ref() {
    T::Enum(e, _) => Some(e.clone()),
    _ => expanded.resolve_to_enum().map(Arc::new),
  }
}

/// Returns `true` if `expr` may read the JS local `target_ident` (directly, via a captured
/// lambda, or conservatively through a host boundary / opaque expression).
fn expr_may_reference_ident(expr: &TypedExpr, target_ident: &str, ctx: &EmitContext<'_>) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => ctx.resolve_local(sym, *idx) == target_ident,
    TypedExprKind::JsHostBoundary(_) | TypedExprKind::Opaque(_) => true,
    _ => {
      let mut found = false;
      expr.for_each_child(|child| {
        if !found && expr_may_reference_ident(child, target_ident, ctx) {
          found = true;
        }
      });
      found
    }
  }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_match_stmt_to_target(
  scrutinee: &TypedExpr,
  match_enum_def: Option<&Arc<CalcitEnumDef>>,
  arms: &[TypedMatchArm],
  target: StmtTarget<'_>,
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args: destruct_args,
  } = &scrutinee.kind
    && callee_ns.as_ref() == CORE_NS
    && callee_def.as_ref() == "destruct-list"
    && destruct_args.len() == 1
  {
    let mut none_arm: Option<&TypedExpr> = None;
    let mut some_arm: Option<(&[TypedParam], &TypedExpr)> = None;
    let mut wildcard_arm: Option<&TypedExpr> = None;
    for arm in arms {
      match &arm.pattern {
        TypedMatchPattern::Variant { tag, bindings, .. } if tag.ref_str() == "none" && bindings.is_empty() && none_arm.is_none() => {
          none_arm = Some(&arm.body);
        }
        TypedMatchPattern::Variant { tag, bindings, .. } if tag.ref_str() == "some" && bindings.len() == 2 && some_arm.is_none() => {
          some_arm = Some((bindings.as_slice(), &arm.body));
        }
        TypedMatchPattern::Wildcard => {
          if wildcard_arm.is_none() {
            wildcard_arm = Some(&arm.body);
          }
          break;
        }
        _ => {}
      }
    }
    if let (Some(none_body), Some((some_bindings, some_body))) = (none_arm.or(wildcard_arm), some_arm)
      && let TypedExprKind::Local { .. } = &destruct_args[0].kind
    {
      let list_ref = emit_expr(&destruct_args[0], ctx);
      let head_ident = some_bindings.first().filter(|b| b.sym.as_ref() != "_").map(mangle_local);
      let tail_ident = some_bindings.get(1).filter(|b| b.sym.as_ref() != "_").map(mangle_local);
      let shadows_subject = head_ident.as_deref() == Some(list_ref.as_str()) || tail_ident.as_deref() == Some(list_ref.as_str());
      let dup_binders = head_ident.is_some() && head_ident == tail_ident;
      let collides_recur = ctx.recur_params.as_ref().is_some_and(|rt| {
        head_ident.as_deref().is_some_and(|h| rt.contains_ident(h)) || tail_ident.as_deref().is_some_and(|t| rt.contains_ident(t))
      });
      if !shadows_subject && !dup_binders && !collides_recur {
        let _ = writeln!(out, "{pad}if (({list_ref}).length === 0) {{");
        let mut none_bound = outer_bound.clone();
        emit_stmt_to_target(none_body, target, indent + 2, &mut none_bound, ctx, out);
        let _ = writeln!(out, "{pad}}} else {{");
        let prev_scope = ctx.in_scope.clone();
        let mut some_bound = outer_bound.clone();
        if let Some(head_name) = head_ident {
          let decl_kw = if expr_mutates_local(some_body, &some_bindings[0]) {
            "let"
          } else {
            "const"
          };
          let _ = writeln!(out, "{pad}  {decl_kw} {head_name} = ({list_ref})[0];");
          some_bound.insert(head_name.clone());
          ctx.in_scope.insert(head_name);
        }
        if let Some(tail_name) = tail_ident {
          let decl_kw = if expr_mutates_local(some_body, &some_bindings[1]) {
            "let"
          } else {
            "const"
          };
          let _ = writeln!(out, "{pad}  {decl_kw} {tail_name} = ({list_ref}).slice(1);");
          some_bound.insert(tail_name.clone());
          ctx.in_scope.insert(tail_name);
        }
        emit_stmt_to_target(some_body, target, indent + 2, &mut some_bound, ctx, out);
        ctx.in_scope = prev_scope;
        let _ = writeln!(out, "{pad}}}");
        return;
      }
    }
  }
  if try_emit_option_result_match_stmt_to_target(scrutinee, arms, target, indent, outer_bound, ctx, out) {
    return;
  }
  let scrut_js = emit_expr(scrutinee, ctx);
  let scrut_shadowed_by_arm = arms.iter().any(|arm| {
    matches!(
      &arm.pattern,
      TypedMatchPattern::Variant { bindings, .. }
        if bindings.iter().any(|b| b.sym.as_ref() != "_" && mangle_local(b) == scrut_js)
    )
  });
  let scrut_ref = if matches!(scrutinee.kind, TypedExprKind::Local { .. }) && !scrut_shadowed_by_arm {
    scrut_js
  } else {
    let tmp = ctx.fresh_tmp("match");
    let _ = writeln!(out, "{pad}const {tmp} = {scrut_js};");
    tmp
  };
  let resolved_enum_def = match_enum_def
    .cloned()
    .or_else(|| resolve_concrete_nominal_enum_def(ctx.program, &ctx.current_ns, &scrutinee.ty));

  let mut seen_tags = HashSet::new();
  let mut distinct_variant_tags = true;
  let mut variant_count = 0usize;
  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, .. } => {
        variant_count += 1;
        if !seen_tags.insert(tag.ref_str()) {
          distinct_variant_tags = false;
        }
      }
      TypedMatchPattern::Wildcard => break,
    }
  }

  if distinct_variant_tags && variant_count > 0 {
    // When `target` assigns/discards without an enclosing break label, wrap `switch` + fallback
    // in a labeled block so matched arms exit cleanly past the post-switch wildcard/throw.
    let switch_lbl = match target {
      StmtTarget::Assign { break_label: None, .. } | StmtTarget::Discard { break_label: None } => Some(ctx.fresh_tmp("match_end")),
      _ => None,
    };
    let arm_target = match (&target, switch_lbl.as_deref()) {
      (StmtTarget::Return, _) => StmtTarget::Return,
      (StmtTarget::Assign { lhs, break_label }, new_lbl) => StmtTarget::Assign {
        lhs,
        break_label: break_label.or(new_lbl),
      },
      (StmtTarget::Discard { break_label }, new_lbl) => StmtTarget::Discard {
        break_label: break_label.or(new_lbl),
      },
    };
    let sw_indent = if let Some(lbl) = &switch_lbl {
      let _ = writeln!(out, "{pad}{lbl}: {{");
      indent + 2
    } else {
      indent
    };
    let sw_pad = " ".repeat(sw_indent);

    let _ = writeln!(out, "{sw_pad}switch ({scrut_ref}.tag) {{");
    let mut wildcard_body: Option<&TypedExpr> = None;
    for arm in arms {
      match &arm.pattern {
        TypedMatchPattern::Variant { tag, bindings, .. } => {
          let arity_proven = resolved_enum_def
            .as_ref()
            .and_then(|ed| ed.find_variant(tag))
            .is_some_and(|v| v.arity() == bindings.len());
          let _ = writeln!(out, "{sw_pad}  case {}: {{", js_string(tag.ref_str()));
          let body_indent = if arity_proven {
            sw_indent + 4
          } else {
            let _ = writeln!(out, "{sw_pad}    if ($enumArity({scrut_ref}) === {}) {{", bindings.len());
            sw_indent + 6
          };
          let body_pad = " ".repeat(body_indent);
          let prev_scope = ctx.in_scope.clone();
          let prev_renames = ctx.local_renames.clone();
          let mut arm_bound = outer_bound.clone();
          let mut last_idx_for_ident: BTreeMap<String, usize> = BTreeMap::new();
          for (idx, binding) in bindings.iter().enumerate() {
            if binding.sym.as_ref() != "_" {
              last_idx_for_ident.insert(mangle_local(binding), idx);
            }
          }
          for (idx, binding) in bindings.iter().enumerate() {
            if binding.sym.as_ref() == "_" {
              continue;
            }
            let raw_name = mangle_local(binding);
            if last_idx_for_ident.get(&raw_name) != Some(&idx) {
              continue;
            }
            let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
            let bind_name = if collides_recur {
              let fresh = ctx.fresh_tmp(&raw_name);
              ctx.local_renames.insert((binding.sym.clone(), binding.idx), fresh.clone());
              fresh
            } else {
              ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
              raw_name
            };
            let decl_kw = if expr_mutates_local(&arm.body, binding) { "let" } else { "const" };
            let _ = writeln!(out, "{body_pad}{decl_kw} {bind_name} = {scrut_ref}.${idx};");
            arm_bound.insert(bind_name.clone());
            ctx.in_scope.insert(bind_name);
          }
          emit_stmt_to_target(&arm.body, arm_target, body_indent, &mut arm_bound, ctx, out);
          ctx.in_scope = prev_scope;
          ctx.local_renames = prev_renames;
          if !arity_proven {
            let _ = writeln!(out, "{sw_pad}    }}");
          }
          let _ = writeln!(out, "{sw_pad}    break;");
          let _ = writeln!(out, "{sw_pad}  }}");
        }
        TypedMatchPattern::Wildcard => {
          wildcard_body = Some(&arm.body);
          break;
        }
      }
    }
    let _ = writeln!(out, "{sw_pad}}}");
    if let Some(body) = wildcard_body {
      let _ = writeln!(out, "{sw_pad}{{");
      let mut arm_bound = outer_bound.clone();
      emit_stmt_to_target(body, target, sw_indent + 2, &mut arm_bound, ctx, out);
      let _ = writeln!(out, "{sw_pad}}}");
    } else {
      let _ = writeln!(out, "{sw_pad}throw {};", ctx.non_exhaustive_match_err_js(&scrut_ref));
    }
    if switch_lbl.is_some() {
      let _ = writeln!(out, "{pad}}}");
    }
    return;
  }

  let mut has_wildcard = false;
  let mut first_arm = true;
  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, bindings, .. } => {
        let arity_proven = resolved_enum_def
          .as_ref()
          .and_then(|ed| ed.find_variant(tag))
          .is_some_and(|v| v.arity() == bindings.len());
        let kw = if first_arm { "if" } else { "else if" };
        first_arm = false;
        if arity_proven {
          let _ = writeln!(out, "{pad}{kw} ({scrut_ref}.tag === {}) {{", js_string(tag.ref_str()));
        } else {
          let _ = writeln!(
            out,
            "{pad}{kw} ({scrut_ref}.tag === {} && $enumArity({scrut_ref}) === {}) {{",
            js_string(tag.ref_str()),
            bindings.len()
          );
        }
        let prev_scope = ctx.in_scope.clone();
        let prev_renames = ctx.local_renames.clone();
        let mut arm_bound = outer_bound.clone();
        let mut last_idx_for_ident: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, binding) in bindings.iter().enumerate() {
          if binding.sym.as_ref() != "_" {
            last_idx_for_ident.insert(mangle_local(binding), idx);
          }
        }
        for (idx, binding) in bindings.iter().enumerate() {
          if binding.sym.as_ref() == "_" {
            continue;
          }
          let raw_name = mangle_local(binding);
          if last_idx_for_ident.get(&raw_name) != Some(&idx) {
            continue;
          }
          let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
          let bind_name = if collides_recur {
            let fresh = ctx.fresh_tmp(&raw_name);
            ctx.local_renames.insert((binding.sym.clone(), binding.idx), fresh.clone());
            fresh
          } else {
            ctx.local_renames.remove(&(binding.sym.clone(), binding.idx));
            raw_name
          };
          let decl_kw = if expr_mutates_local(&arm.body, binding) { "let" } else { "const" };
          let _ = writeln!(out, "{pad}  {decl_kw} {bind_name} = {scrut_ref}.${idx};");
          arm_bound.insert(bind_name.clone());
          ctx.in_scope.insert(bind_name);
        }
        emit_stmt_to_target(&arm.body, target, indent + 2, &mut arm_bound, ctx, out);
        ctx.in_scope = prev_scope;
        ctx.local_renames = prev_renames;
        let _ = writeln!(out, "{pad}}}");
      }
      TypedMatchPattern::Wildcard => {
        has_wildcard = true;
        if first_arm {
          let _ = writeln!(out, "{pad}{{");
        } else {
          let _ = writeln!(out, "{pad}else {{");
        }
        let mut arm_bound = outer_bound.clone();
        emit_stmt_to_target(&arm.body, target, indent + 2, &mut arm_bound, ctx, out);
        let _ = writeln!(out, "{pad}}}");
        break;
      }
    }
  }

  if !has_wildcard {
    let err_js = ctx.non_exhaustive_match_err_js(&scrut_ref);
    if first_arm {
      let _ = writeln!(out, "{pad}throw {err_js};");
    } else {
      let _ = writeln!(out, "{pad}else {{ throw {err_js}; }}");
    }
  }
}

/// Emit a [`TypedExpr`] in JavaScript expression position.
pub(super) fn emit_expr(expr: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  match &expr.kind {
    TypedExprKind::Literal(lit) => emit_literal(lit),
    TypedExprKind::Local { sym, idx } => ctx.resolve_local(sym, *idx),
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if ctx.program.modules.get(ns).is_some_and(|m| m.defs.contains_key(def)) {
        ctx.top_level_ident(ns, def)
      } else if ns.as_ref() == CORE_NS {
        emit_core_global_ref(def.as_ref(), ctx)
      } else if ns.as_ref() == calcit_core::calcit::CALCIT_INTERNAL_NS {
        if def.as_ref() == "&core-debug-value" {
          "$toStr".to_owned()
        } else {
          ctx.push_error(format!(
            "unsupported `calcit.internal/{def}` value reference in typed-ir JS codegen"
          ));
          "undefined".to_owned()
        }
      } else {
        ctx.top_level_ident(ns, def)
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if let Some(inline_js) = try_emit_inline_option_result_match_expr(scrutinee, arms, ctx) {
        return inline_js;
      }
      let mut block = String::new();
      let mut bound = HashSet::new();
      let prev_fn_map = ctx.active_fn_map.take();
      let prev_recur = ctx.recur_params.take();
      let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
      emit_stmt_return(expr, 2, &mut bound, ctx, &mut block);
      ctx.active_fn_map = prev_fn_map;
      let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
      ctx.hoisted_temps = prev_hoisted;
      ctx.recur_params = prev_recur;
      let hoisted_prefix = if hoisted.is_empty() {
        String::new()
      } else {
        format!("  let {};\n", hoisted.join(", "))
      };
      if expr_has_await_js(expr) {
        format!("(await (async () => {{\n{hoisted_prefix}{block}}})())")
      } else {
        format!("(() => {{\n{hoisted_prefix}{block}}})()")
      }
    }
    TypedExprKind::Let { .. } | TypedExprKind::Do(_) => {
      let mut block = String::new();
      let mut bound = HashSet::new();
      let prev_fn_map = ctx.active_fn_map.take();
      let prev_recur = ctx.recur_params.take();
      let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
      emit_stmt_return(expr, 2, &mut bound, ctx, &mut block);
      ctx.active_fn_map = prev_fn_map;
      let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
      ctx.hoisted_temps = prev_hoisted;
      ctx.recur_params = prev_recur;
      let hoisted_prefix = if hoisted.is_empty() {
        String::new()
      } else {
        format!("  let {};\n", hoisted.join(", "))
      };
      if expr_has_await_js(expr) {
        format!("(await (async () => {{\n{hoisted_prefix}{block}}})())")
      } else {
        format!("(() => {{\n{hoisted_prefix}{block}}})()")
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let cond_js = emit_checked_bool_cond(cond, ctx);
      let then_js = emit_expr(then_branch, ctx);
      let else_js = emit_expr(else_branch, ctx);
      format!("({cond_js} ? {then_js} : {else_js})")
    }
    TypedExprKind::Recur(_) => {
      ctx.push_error("`recur` cannot appear in non-tail expression position");
      "undefined".to_owned()
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if ctx.program.modules.get(callee_ns).is_some_and(|m| m.defs.contains_key(callee_def)) {
        let callee_js = ctx.top_level_ident(callee_ns, callee_def);
        let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
        format!("{callee_js}({})", args_js.join(", "))
      } else if callee_ns.as_ref() == CORE_NS {
        emit_core_call_direct(callee_def.as_ref(), args, ctx)
      } else if callee_ns.as_ref() == "calcit.test" {
        emit_calcit_test_call_direct(callee_def.as_ref(), args, ctx)
      } else if callee_ns.as_ref() == calcit_core::calcit::CALCIT_INTERNAL_NS {
        if callee_def.as_ref() == "&core-debug-value" && args.len() == 1 {
          format!("$toStr({})", emit_expr(&args[0], ctx))
        } else {
          emit_core_call_direct(callee_def.as_ref(), args, ctx)
        }
      } else {
        let callee_js = ctx.top_level_ident(callee_ns, callee_def);
        let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
        format!("{callee_js}({})", args_js.join(", "))
      }
    }
    TypedExprKind::CallProc { proc, args } => emit_call_proc(*proc, args, ctx),
    TypedExprKind::CallDynamic { callee, args } => {
      let callee_js = emit_expr(callee, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("({callee_js})({})", args_js.join(", "))
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      if let Some(direct) = try_emit_devirtualized_method_call(receiver, method, args, ctx) {
        direct
      } else {
        let recv_js = emit_expr(receiver, ctx);
        let mut call_args = vec![recv_js, js_string(method)];
        for arg in args {
          call_args.push(emit_expr(arg, ctx));
        }
        format!("$callMethod({})", call_args.join(", "))
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      if let Some(direct) = try_emit_devirtualized_trait_call(trait_def.as_deref(), method.ref_str(), receiver, args, ctx) {
        direct
      } else {
        let trait_expr = match trait_def {
          Some(t) => {
            let id = trait_id(t, "", t.name.ref_str());
            ctx.note_type_owner_module(&id);
            js_string(&id)
          }
          None => format!("({}).name", emit_expr(trait_ref, ctx)),
        };
        let recv_js = emit_expr(receiver, ctx);
        let mut call_args = vec![trait_expr, js_string(method.ref_str()), recv_js];
        for arg in args {
          call_args.push(emit_expr(arg, ctx));
        }
        format!("$traitCall({})", call_args.join(", "))
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      let id = struct_def
        .as_ref()
        .map(|s| struct_id(s, None, None))
        .unwrap_or_else(|| "AnonymousStruct".to_owned());
      ctx.note_type_owner_module(&id);
      let mut entries = vec![format!("__struct: {}", js_string(&id))];
      for (field_tag, val_expr) in fields {
        let key = js_obj_literal_key(field_tag.ref_str());
        let val = emit_expr(val_expr, ctx);
        entries.push(format!("{key}: {val}"));
      }
      if let Some(s) = struct_def
        && (s.definition_ref.is_none() || id.starts_with("calcit.core/"))
      {
        format!(
          "$withStructDef({{ {} }}, {})",
          entries.join(", "),
          emit_struct_def_js(s, None, None, false)
        )
      } else {
        format!("({{ {} }})", entries.join(", "))
      }
    }
    TypedExprKind::StructFieldGet { target, field, .. } => {
      let target_js = emit_expr(target, ctx);
      format_prop_access(&target_js, field.ref_str())
    }
    TypedExprKind::StructFieldUpdate { target, updates } => emit_struct_field_update(target, updates, ctx),
    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      payloads,
      ..
    } => {
      let id = enum_def
        .as_ref()
        .map(|e| enum_id(e, None, None))
        .unwrap_or_else(|| "AnonymousEnum".to_owned());
      if id == "calcit.core/Option" {
        if variant.ref_str() == "none" && payloads.is_empty() {
          return "$noneVal()".to_owned();
        }
        if variant.ref_str() == "some" && payloads.len() == 1 {
          return format!("$some({})", emit_expr(&payloads[0], ctx));
        }
      }
      if id == "calcit.core/Result" && payloads.len() == 1 {
        if variant.ref_str() == "ok" {
          return format!("$ok({})", emit_expr(&payloads[0], ctx));
        }
        if variant.ref_str() == "err" {
          return format!("$err({})", emit_expr(&payloads[0], ctx));
        }
      }
      ctx.note_type_owner_module(&id);
      if payloads.is_empty() {
        if let Some((owner_ns, owner_def)) = id.split_once('/')
          && (ctx.current_module_only.is_none() || ctx.current_module_only.as_deref() == Some(owner_ns))
          && let Some((ns_arc, module)) = ctx.program.modules.get_key_value(owner_ns)
          && let Some((def_arc, d)) = module.defs.get_key_value(owner_def)
          && matches!(&d.kind, calcit_core::typed_ir::TypedDefKind::EnumDef(ed) if ed.find_variant(variant).is_some_and(|v| v.arity() == 0))
          && ctx.is_def_guaranteed_emitted(ns_arc, def_arc)
        {
          ctx.record_opt(super::JsOptFlag::ZeroArityEnumSingleton);
          let enum_js = ctx.top_level_ident(ns_arc, def_arc);
          let v_ident = super::mangle::mangle_ident(variant.ref_str());
          return format!("{enum_js}$v_{v_ident}");
        }
        ctx.record_opt(super::JsOptFlag::FlatPrototypeEnum);
        return format!("(new $Enum0({}, {}))", js_string(&id), js_string(variant.ref_str()));
      }
      ctx.record_opt(super::JsOptFlag::FlatPrototypeEnum);
      let payload_js: Vec<String> = payloads.iter().map(|p| emit_expr(p, ctx)).collect();
      match payload_js.len() {
        1 => format!(
          "(new $Enum1({}, {}, {}))",
          js_string(&id),
          js_string(variant.ref_str()),
          payload_js[0]
        ),
        2 => format!(
          "(new $Enum2({}, {}, {}, {}))",
          js_string(&id),
          js_string(variant.ref_str()),
          payload_js[0],
          payload_js[1]
        ),
        3 => format!(
          "(new $Enum3({}, {}, {}, {}, {}))",
          js_string(&id),
          js_string(variant.ref_str()),
          payload_js[0],
          payload_js[1],
          payload_js[2]
        ),
        4 => format!(
          "(new $Enum4({}, {}, {}, {}, {}, {}))",
          js_string(&id),
          js_string(variant.ref_str()),
          payload_js[0],
          payload_js[1],
          payload_js[2],
          payload_js[3]
        ),
        _ => format!(
          "(new $EnumN({}, {}, [{}]))",
          js_string(&id),
          js_string(variant.ref_str()),
          payload_js.join(", ")
        ),
      }
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => {
      let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
      format!("[{}]", elems_js.join(", "))
    }
    TypedExprKind::TupleNth { tuple, index } => {
      let tuple_js = emit_expr(tuple, ctx);
      format!("({tuple_js})[{index}]")
    }
    TypedExprKind::MapLiteral { key_ty, entries, .. } => {
      if entries.is_empty() {
        "new Map()".to_owned()
      } else if is_primitive_js_key_type(key_ty) {
        let pairs: Vec<String> = entries
          .iter()
          .map(|(k, v)| format!("[{}, {}]", emit_expr(k, ctx), emit_expr(v, ctx)))
          .collect();
        format!("new Map([{}])", pairs.join(", "))
      } else {
        let mut flat = Vec::with_capacity(entries.len() * 2);
        for (k, v) in entries {
          flat.push(emit_expr(k, ctx));
          flat.push(emit_expr(v, ctx));
        }
        format!("$mapAssoc(new Map(), {})", flat.join(", "))
      }
    }
    TypedExprKind::SetLiteral { elem_ty, elements } => {
      if elements.is_empty() {
        "new Set()".to_owned()
      } else if is_primitive_js_key_type(elem_ty) {
        let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
        format!("new Set([{}])", elems_js.join(", "))
      } else {
        let elems_js: Vec<String> = elements.iter().map(|e| emit_expr(e, ctx)).collect();
        format!("$setInclude(new Set(), {})", elems_js.join(", "))
      }
    }
    TypedExprKind::TypeValue(tv) => match tv {
      TypedTypeValue::StructDef(s) => {
        let id = struct_id(s, None, None);
        ctx.note_type_owner_module(&id);
        emit_struct_def_js(s, None, None, s.definition_ref.is_some())
      }
      TypedTypeValue::EnumDef(e) => {
        let id = enum_id(e, None, None);
        ctx.note_type_owner_module(&id);
        emit_enum_def_js(e, None, None, e.definition_ref().is_some())
      }
      TypedTypeValue::Trait(t) => {
        let id = trait_id(t, "", t.name.ref_str());
        ctx.note_type_owner_module(&id);
        emit_trait_def_js(t, "", t.name.ref_str())
      }
      TypedTypeValue::Impl(imp) => {
        if imp.fields.len() != imp.values.len() {
          ctx.push_error(format!(
            "impl literal `{}` has {} field(s) but {} method value(s)",
            imp.name,
            imp.fields.len(),
            imp.values.len()
          ));
          return "undefined".to_owned();
        }
        let mut sorted_pairs: Vec<(&str, &calcit_core::calcit::Calcit)> =
          imp.fields.iter().zip(imp.values.iter()).map(|(f, v)| (f.ref_str(), v)).collect();
        sorted_pairs.sort_by(|a, b| a.0.cmp(b.0));
        let fields_js: Vec<String> = sorted_pairs.iter().map(|(f, _)| js_string(f)).collect();
        let mut method_entries: Vec<String> = Vec::with_capacity(sorted_pairs.len());
        for (f, v) in sorted_pairs {
          let val_js = emit_calcit_impl_value(f, v, ctx);
          method_entries.push(format!("{}: {val_js}", js_obj_literal_key(f)));
        }
        let origin_js = match &imp.origin {
          Some(t) => emit_trait_def_js(t, "", t.name.ref_str()),
          None => "null".to_owned(),
        };
        if method_entries.is_empty() {
          format!(
            "$makeImplDef({}, {origin_js}, [{}], {}, {{}})",
            js_string(imp.name.ref_str()),
            fields_js.join(", "),
            impl_cmp_key_js(imp)
          )
        } else {
          format!(
            "$makeImplDef({}, {origin_js}, [{}], {}, {{ {} }})",
            js_string(imp.name.ref_str()),
            fields_js.join(", "),
            impl_cmp_key_js(imp),
            method_entries.join(", ")
          )
        }
      }
    },
    TypedExprKind::DynBox { value, trait_def } => {
      let val_js = emit_expr(value, ctx);
      let id = trait_id(trait_def, "", trait_def.name.ref_str());
      ctx.note_type_owner_module(&id);
      format!("$dynBox({val_js}, {})", js_string(&id))
    }
    TypedExprKind::AnyBox {
      value,
      type_key,
      type_hash,
    } => {
      let val_js = emit_expr(value, ctx);
      format!("$anyBox({val_js}, {}, {})", js_string(type_key), js_string(&type_hash.to_string()))
    }
    TypedExprKind::AnyDowncast {
      boxed,
      type_key,
      type_hash,
      ..
    } => {
      let boxed_js = emit_expr(boxed, ctx);
      format!(
        "$anyDowncast({boxed_js}, {}, {})",
        js_string(type_key),
        js_string(&type_hash.to_string())
      )
    }
    TypedExprKind::Lambda(typed_fn) => emit_lambda_expr(typed_fn, ctx),
    TypedExprKind::ResetRef { target, value } => {
      let target_js = emit_expr(target, ctx);
      let value_js = emit_expr(value, ctx);
      format!("$resetRef({target_js}, {value_js})")
    }
    TypedExprKind::JsHostBoundary(op) => emit_js_host_boundary(op, ctx),
    TypedExprKind::Opaque(raw) => {
      ctx.push_error(format!("cannot emit Opaque expression in typed-ir JS codegen: {raw}"));
      "undefined".to_owned()
    }
  }
}

/// Qualify a JS global expression (`js/<name>`) via `globalThis.<name>` so local
/// bindings (including same-block `const`/`let` TDZ declarations) and module
/// definitions can never shadow or trigger Temporal Dead Zone errors.
pub(super) fn qualify_js_global(code: &str) -> String {
  let root = code.split(['.', '?', '[']).next().unwrap_or(code);
  if root.is_empty() || root == "globalThis" || !is_valid_js_prop_ident(root) {
    return code.to_owned();
  }
  format!("globalThis.{code}")
}

pub(super) fn emit_js_host_boundary(op: &TypedJsHostOp, ctx: &mut EmitContext<'_>) -> String {
  match op {
    TypedJsHostOp::Global { name } => qualify_js_global(name),
    TypedJsHostOp::GlobalCall { name, args } => {
      let callee = qualify_js_global(name);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("{callee}({})", args_js.join(", "))
    }
    TypedJsHostOp::Typeof(inner) => format!("(typeof ({}))", emit_expr(inner, ctx)),
    TypedJsHostOp::ModuleImport { specifier, binding, alias } => {
      let local_ident = format!("$js_mod_{}", mangle_ident(alias));
      let spec_str = js_string(specifier);
      let import_line = match binding {
        TypedJsImportedBinding::Default => format!("import {local_ident} from {spec_str};"),
        TypedJsImportedBinding::Namespace => format!("import * as {local_ident} from {spec_str};"),
        TypedJsImportedBinding::Named(named) => {
          let export_name = js_prop_key(named);
          format!("import {{ {export_name} as {local_ident} }} from {spec_str};")
        }
      };
      ctx.js_module_imports.insert(import_line);
      local_ident
    }
    TypedJsHostOp::New { ctor, args } => {
      let ctor_js = emit_expr(ctor, ctx);
      let args_js: Vec<String> = args.iter().map(|a| emit_expr(a, ctx)).collect();
      format!("(new ({ctor_js})({}))", args_js.join(", "))
    }
    TypedJsHostOp::ObjectLiteral(pairs) => {
      if pairs.is_empty() {
        "({})".to_owned()
      } else {
        let mut flat = Vec::with_capacity(pairs.len() * 2);
        for (k, v) in pairs {
          flat.push(emit_expr(k, ctx));
          flat.push(emit_expr(v, ctx));
        }
        format!("$jsObject({})", flat.join(", "))
      }
    }
    TypedJsHostOp::ArrayLiteral(elems) => {
      let elems_js: Vec<String> = elems.iter().map(|e| emit_expr(e, ctx)).collect();
      format!("[{}]", elems_js.join(", "))
    }
    TypedJsHostOp::PropGet { target, prop, optional } => {
      let target_js = emit_expr(target, ctx);
      if *optional {
        if is_valid_js_prop_ident(prop) {
          format!("(({target_js})?.{prop} ?? null)")
        } else {
          format!("(({target_js})?.[{}] ?? null)", js_string(prop))
        }
      } else {
        format_prop_access(&target_js, prop)
      }
    }
    TypedJsHostOp::IndexGet {
      target,
      key,
      nullish_coalesce,
    } => {
      let target_js = emit_expr(target, ctx);
      let key_js = emit_expr(key, ctx);
      format!("$jsIndexGet({target_js}, {key_js}, {nullish_coalesce})")
    }
    TypedJsHostOp::PropSet { target, prop, value } => {
      let target_js = emit_expr(target, ctx);
      let value_js = emit_expr(value, ctx);
      format!("({} = ({value_js}))", format_prop_access(&target_js, prop))
    }
    TypedJsHostOp::IndexSet { target, key, value } => {
      let target_js = emit_expr(target, ctx);
      let key_js = emit_expr(key, ctx);
      let value_js = emit_expr(value, ctx);
      format!("$jsIndexSet({target_js}, {key_js}, {value_js})")
    }
    TypedJsHostOp::MethodCall {
      receiver,
      method,
      args,
      spread_indices,
      optional,
    } => {
      let recv_js = emit_expr(receiver, ctx);
      let args_js: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(idx, a)| {
          let code = emit_expr(a, ctx);
          if spread_indices.contains(&idx) {
            format!("...({code})")
          } else {
            code
          }
        })
        .collect();
      let args_str = args_js.join(", ");
      if *optional {
        if is_valid_js_prop_ident(method) {
          format!("(({recv_js})?.{method}?.({args_str}) ?? null)")
        } else {
          format!("(({recv_js})?.[{}]?.({args_str}) ?? null)", js_string(method))
        }
      } else if is_valid_js_prop_ident(method) {
        format!("({recv_js}).{method}({args_str})")
      } else {
        format!("({recv_js})[{}]({args_str})", js_string(method))
      }
    }
    TypedJsHostOp::JsCast {
      value,
      trait_label,
      required_fields,
      required_methods,
      ..
    } => {
      let val_js = emit_expr(value, ctx);
      let fields_js: Vec<String> = required_fields.iter().map(|f| js_string(f)).collect();
      let methods_js: Vec<String> = required_methods.iter().map(|m| js_string(m)).collect();
      format!(
        "$jsCast({val_js}, {}, [{}], [{}]{})",
        js_string(trait_label),
        fields_js.join(", "),
        methods_js.join(", "),
        ctx.site_arg_suffix()
      )
    }
    TypedJsHostOp::TryJsCast {
      value,
      trait_label,
      required_fields,
      required_methods,
      ..
    } => {
      let val_js = emit_expr(value, ctx);
      let fields_js: Vec<String> = required_fields.iter().map(|f| js_string(f)).collect();
      let methods_js: Vec<String> = required_methods.iter().map(|m| js_string(m)).collect();
      format!(
        "$tryJsCast({val_js}, {}, [{}], [{}])",
        js_string(trait_label),
        fields_js.join(", "),
        methods_js.join(", ")
      )
    }
    TypedJsHostOp::JsCastFn {
      value,
      fn_sig,
      sig_label,
      is_try,
    } => {
      let val_js = emit_expr(value, ctx);
      let returns_unit = matches!(fn_sig.return_type.as_ref(), calcit_core::calcit::CalcitTypeAnnotation::Unit);
      let is_async = fn_sig.is_async_invocation();
      if *is_try {
        format!("$tryJsCastFn({val_js}, {returns_unit}, {is_async})")
      } else {
        format!(
          "$jsCastFn({val_js}, {}, {returns_unit}, {is_async}{})",
          js_string(sig_label),
          ctx.site_arg_suffix()
        )
      }
    }
    TypedJsHostOp::TryJs { body, is_async } => {
      let body_js = emit_expr(body, ctx);
      if *is_async || expr_has_await_js(body) {
        format!("(await $tryJsAsync(async () => ({body_js})))")
      } else {
        format!("$tryJs(() => ({body_js}))")
      }
    }
    TypedJsHostOp::JsDictEncode { value, plan } => emit_js_dict_encode(value, plan, ctx),
    TypedJsHostOp::JsStrCheck(val) => format!("$jsStrCheck({})", emit_expr(val, ctx)),
    TypedJsHostOp::UnsafeCoerce(val) => emit_expr(val, ctx),
    TypedJsHostOp::JsStringNew(val) => format!(
      "Object.freeze({{ __struct: \"calcit.core/JsString\", value: $jsStrCheck({}) }})",
      emit_expr(val, ctx)
    ),
    TypedJsHostOp::JsStrToUpperCase { value, unwrap_js_string } => {
      format!("$jsStrUpper({}, {unwrap_js_string})", emit_expr(value, ctx))
    }
    TypedJsHostOp::JsStrToLowerCase { value, unwrap_js_string } => {
      format!("$jsStrLower({}, {unwrap_js_string})", emit_expr(value, ctx))
    }
    TypedJsHostOp::JsStrReplace {
      value,
      pattern,
      replacement,
      unwrap_js_string,
    } => format!(
      "$jsStrReplace({}, {}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(pattern, ctx),
      emit_expr(replacement, ctx)
    ),
    TypedJsHostOp::JsStrReplaceRegex {
      value,
      regex,
      callback,
      unwrap_js_string,
    } => format!(
      "$jsStrReplaceRegex({}, {}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(regex, ctx),
      emit_expr(callback, ctx)
    ),
    TypedJsHostOp::JsStrCharCodeAt {
      value,
      index,
      unwrap_js_string,
    } => format!(
      "$jsStrCharCodeAt({}, {}, {unwrap_js_string})",
      emit_expr(value, ctx),
      emit_expr(index, ctx)
    ),
    TypedJsHostOp::JsCallableCheck(val) => format!("$jsCallableCheck({})", emit_expr(val, ctx)),
    TypedJsHostOp::InstanceOf { ctor, value } => {
      format!("(({}) instanceof ({}))", emit_expr(value, ctx), emit_expr(ctor, ctx))
    }
    TypedJsHostOp::NullishCheck { value, negate } => format!("$jsNullish({}, {negate})", emit_expr(value, ctx)),
    TypedJsHostOp::NullishToOption(val) => format!("$jsNullishToOption({})", emit_expr(val, ctx)),
    TypedJsHostOp::Await(val) => format!("(await ({}))", emit_expr(val, ctx)),
    TypedJsHostOp::ForAwait { iterable, callback } => {
      format!("(await $jsForAwait({}, {}))", emit_expr(iterable, ctx), emit_expr(callback, ctx))
    }
    TypedJsHostOp::Delete { target, key } => format!("$jsDelete({}, {})", emit_expr(target, ctx), emit_expr(key, ctx)),
    TypedJsHostOp::Exists(inner) => match &inner.kind {
      TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name }) => {
        format!("(typeof {} !== \"undefined\")", qualify_js_global(name))
      }
      _ => format!("(typeof ({}) !== \"undefined\")", emit_expr(inner, ctx)),
    },
    TypedJsHostOp::SetVar { target, value } => format!("({} = ({}))", emit_expr(target, ctx), emit_expr(value, ctx)),
    TypedJsHostOp::RawCode(raw) => format!("({raw})"),
    TypedJsHostOp::TimeoutCall { ms, callback } => {
      format!(
        "((($ms, $cb) => (setTimeout($cb, $ms), undefined))({}, {}))",
        emit_expr(ms, ctx),
        emit_expr(callback, ctx)
      )
    }
    TypedJsHostOp::ToJsData { value, options } => match options {
      Some(opt) => format!("$toJsData({}, {})", emit_expr(value, ctx), emit_expr(opt, ctx)),
      None => format!("$toJsData({})", emit_expr(value, ctx)),
    },
    TypedJsHostOp::ToCalcitData { value, no_keyword } => match no_keyword {
      Some(nk) => format!("$toCalcitData({}, {})", emit_expr(value, ctx), emit_expr(nk, ctx)),
      None => format!("$toCalcitData({})", emit_expr(value, ctx)),
    },
    TypedJsHostOp::ToCirruEdn(value) => format!("$toCirruEdnTree({})", emit_expr(value, ctx)),
    TypedJsHostOp::ExtractCirruEdn { value, options } => match options {
      Some(opt) => format!(
        "(($x, _$opt) => $evalEdnNode($x))({}, {})",
        emit_expr(value, ctx),
        emit_expr(opt, ctx)
      ),
      None => format!("$evalEdnNode({})", emit_expr(value, ctx)),
    },
  }
}

fn emit_devirt_target_call(
  target: &DevirtTarget,
  receiver: &TypedExpr,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  let callee_js = match target {
    DevirtTarget::GlobalFn { ns, def } => {
      if !ctx.is_def_guaranteed_emitted(ns, def) {
        return None;
      }
      ctx.top_level_ident(ns, def)
    }
    DevirtTarget::ImplLambda { impl_ns, impl_def, method } => {
      if !ctx.is_def_guaranteed_emitted(impl_ns, impl_def) {
        return None;
      }
      ctx.ref_impl_method_ident(impl_ns, impl_def, method)
    }
  };
  let mut call_args = Vec::with_capacity(args.len() + 1);
  call_args.push(emit_expr(receiver, ctx));
  for arg in args {
    call_args.push(emit_expr(arg, ctx));
  }
  Some(format!("{callee_js}({})", call_args.join(", ")))
}

fn try_emit_builtin_trait_fast_path(
  trait_id: &str,
  method: &str,
  receiver: &TypedExpr,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  let (helper, expected_args) = match (trait_id, method) {
    ("calcit.core/Hash", "hash") => ("$hash", 0),
    ("calcit.core/Debug", "debug") => ("$toStr", 0),
    ("calcit.core/Show" | "calcit.core/ToString", "to-string" | "show") => ("$turnStr", 0),
    ("calcit.core/Eq", "eq?") => ("$eq", 1),
    ("calcit.core/Compare", "compare") => ("$compare", 1),
    ("calcit.core/Countable" | "calcit.core/Len", "len" | "count") => ("$count", 0),
    ("calcit.core/Empty", "empty?") => ("$isEmpty", 0),
    ("calcit.core/Empty", "empty") => ("$emptyColl", 0),
    ("calcit.core/Contains", "contains?") => ("$builtinContains", 1),
    ("calcit.core/Mappend", "mappend" | "add") => ("$mappend", 1),
    _ => return None,
  };
  if args.len() != expected_args {
    return None;
  }
  let mut call_args = Vec::with_capacity(args.len() + 1);
  call_args.push(emit_expr(receiver, ctx));
  for arg in args {
    call_args.push(emit_expr(arg, ctx));
  }
  Some(format!("{helper}({})", call_args.join(", ")))
}

fn try_emit_devirtualized_trait_call(
  trait_def: Option<&calcit_core::calcit::CalcitTrait>,
  method: &str,
  receiver: &TypedExpr,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  if let Some(t) = trait_def
    && let Some(type_id) = concrete_nominal_type_id(ctx.program, &receiver.ty)
  {
    let tid = trait_id(t, "", t.name.ref_str());
    match ctx.devirt.resolve_trait_method(&type_id, &tid, method) {
      DevirtResolution::Unique(target) => {
        return emit_devirt_target_call(&target, receiver, args, ctx);
      }
      DevirtResolution::NotFound => {
        if tid.starts_with("calcit.core/") {
          return try_emit_builtin_trait_fast_path(&tid, method, receiver, args, ctx);
        }
      }
      DevirtResolution::DynamicFallback => {}
    }
    return None;
  }
  if matches!(
    CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
    CalcitTypeAnnotation::List(_)
  ) && method.trim_start_matches('.').trim_start_matches(':') == "get-or"
    && args.len() == 2
  {
    return Some(super::fast_paths::emit_list_get_or(receiver, &args[0], &args[1], ctx));
  }
  if is_concrete_non_nominal_primitive(&receiver.ty) {
    let (helper, expected_args) = match method {
      "eq?" => ("$eq", 1),
      "compare" => ("$compare", 1),
      "len" | "count" => ("$count", 0),
      "to-string" => ("$turnStr", 0),
      _ => return None,
    };
    if args.len() != expected_args {
      return None;
    }
    let mut call_args = Vec::with_capacity(args.len() + 1);
    call_args.push(emit_expr(receiver, ctx));
    for arg in args {
      call_args.push(emit_expr(arg, ctx));
    }
    return Some(format!("{helper}({})", call_args.join(", ")));
  }
  None
}

fn try_emit_builtin_nominal_method_fast_path(
  type_id: &str,
  method: &str,
  receiver: &TypedExpr,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  match (type_id, method, args.len()) {
    ("calcit.core/Option", "some?", 0) => Some(format!("(({}).tag === \"some\")", emit_expr(receiver, ctx))),
    ("calcit.core/Option", "none?", 0) => Some(format!("(({}).tag === \"none\")", emit_expr(receiver, ctx))),
    ("calcit.core/Option", "unwrap", 0) => Some(format!("$optionUnwrap({})", emit_expr(receiver, ctx))),
    ("calcit.core/Option", "unwrap-or", 1) => Some(emit_option_unwrap_or(receiver, &args[0], ctx)),
    ("calcit.core/Option", "unwrap-or-else", 1) => Some(emit_option_unwrap_or_else(receiver, &args[0], ctx)),
    ("calcit.core/Option", "or", 1) => Some(emit_option_or(receiver, &args[0], ctx)),
    ("calcit.core/Option", "or-else", 1) => Some(emit_option_or_else(receiver, &args[0], ctx)),
    ("calcit.core/Option", "filter", 1) => Some(format!("$optionFilter({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Option", "zip", 1) => Some(format!("$optionZip({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Option", "ok-or", 1) => Some(format!("$optionOkOr({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Option", "ok-or-else", 1) => Some(format!(
      "$optionOkOrElse({}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx)
    )),
    ("calcit.core/Option", "fold", 2) => Some(format!(
      "$optionFold({}, {}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx),
      emit_expr(&args[1], ctx)
    )),
    ("calcit.core/Option", "foldl", 2) => Some(format!(
      "((($o, $acc, $f) => $o.tag === \"some\" ? $f($acc, $o.$0) : $acc)({}, {}, {}))",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx),
      emit_expr(&args[1], ctx)
    )),
    ("calcit.core/Option", "map", 1) => Some(format!("$optionMap({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Option", "and-then", 1) => Some(format!(
      "$optionAndThen({}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx)
    )),
    ("calcit.core/Option", "eq?", 1) => Some(format!("$eq({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Result", "ok?", 0) => Some(format!("(({}).tag === \"ok\")", emit_expr(receiver, ctx))),
    ("calcit.core/Result", "err?", 0) => Some(format!("(({}).tag === \"err\")", emit_expr(receiver, ctx))),
    ("calcit.core/Result", "unwrap", 0) => Some(format!("$resultUnwrap({})", emit_expr(receiver, ctx))),
    ("calcit.core/Result", "unwrap-err", 0) => Some(format!("$resultUnwrapErr({})", emit_expr(receiver, ctx))),
    ("calcit.core/Result", "unwrap-or", 1) => Some(emit_result_unwrap_or(receiver, &args[0], ctx)),
    ("calcit.core/Result", "unwrap-or-else", 1) => Some(format!(
      "$resultUnwrapOrElse({}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx)
    )),
    ("calcit.core/Result", "ok", 0) => {
      if matches!(receiver.kind, TypedExprKind::Local { .. }) {
        let r = emit_expr(receiver, ctx);
        Some(format!("(({r}).tag === \"ok\" ? $some(({r}).$0) : $none)"))
      } else {
        Some(format!("$resultOk({})", emit_expr(receiver, ctx)))
      }
    }
    ("calcit.core/Result", "err", 0) => {
      if matches!(receiver.kind, TypedExprKind::Local { .. }) {
        let r = emit_expr(receiver, ctx);
        Some(format!("(({r}).tag === \"err\" ? $some(({r}).$0) : $none)"))
      } else {
        Some(format!("$resultErr({})", emit_expr(receiver, ctx)))
      }
    }
    ("calcit.core/Result", "map", 1) => Some(format!("$resultMap({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Result", "map-err", 1) => Some(format!("$resultMapErr({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Result", "and-then", 1) => Some(format!(
      "$resultAndThen({}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx)
    )),
    ("calcit.core/Result", "or", 1) => Some(format!("$resultOr({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Result", "or-else", 1) => Some(format!("$resultOrElse({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    ("calcit.core/Result", "fold", 2) => Some(format!(
      "$resultFold({}, {}, {})",
      emit_expr(receiver, ctx),
      emit_expr(&args[0], ctx),
      emit_expr(&args[1], ctx)
    )),
    ("calcit.core/Result", "eq?", 1) => Some(format!("$eq({}, {})", emit_expr(receiver, ctx), emit_expr(&args[0], ctx))),
    _ => None,
  }
}

fn try_emit_devirtualized_method_call(
  receiver: &TypedExpr,
  method: &str,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  if let Some(type_id) = concrete_nominal_type_id(ctx.program, &receiver.ty) {
    return match ctx.devirt.resolve_nominal_method(&type_id, method) {
      DevirtResolution::Unique(target) => emit_devirt_target_call(&target, receiver, args, ctx),
      DevirtResolution::NotFound => try_emit_builtin_nominal_method_fast_path(&type_id, method, receiver, args, ctx),
      DevirtResolution::DynamicFallback => None,
    };
  }
  try_emit_builtin_primitive_method_fast_path(receiver, method, args, ctx)
}

pub(super) fn emit_struct_field_update(target: &TypedExpr, updates: &[TypedStructFieldUpdate], ctx: &mut EmitContext<'_>) -> String {
  if let Some(struct_def) = concrete_nominal_struct_def(ctx.program, &ctx.current_ns, &target.ty)
    && struct_def.definition_ref.is_some()
  {
    let id = struct_id(&struct_def, None, None);
    if !id.starts_with("calcit.core/") {
      ctx.note_type_owner_module(&id);

      // Fast path 1: when `target` is an unmutated local binding and all updates
      // target distinct declared fields in field-declaration order (or a single field),
      // emit a monomorphic frozen object literal matching `StructConstruct`'s exact shape.
      if let TypedExprKind::Local { sym, idx } = &target.kind {
        let local_param = TypedParam {
          sym: sym.clone(),
          idx: *idx,
          ty: target.ty.clone(),
        };
        let target_mutated = updates.iter().any(|u| expr_mutates_local(&u.value, &local_param));
        if !target_mutated {
          let mut update_by_field_idx: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
          let mut prev_pos: Option<usize> = None;
          let mut can_emit_monomorphic = true;
          for update in updates {
            let Some(pos) = struct_def.fields.iter().position(|f| f == &update.field) else {
              can_emit_monomorphic = false;
              break;
            };
            if update_by_field_idx.contains_key(&pos) {
              can_emit_monomorphic = false;
              break;
            }
            if updates.len() > 1 && prev_pos.is_some_and(|p| pos <= p) {
              // Preserve exact left-to-right evaluation order of multi-field updates.
              can_emit_monomorphic = false;
              break;
            }
            prev_pos = Some(pos);
            update_by_field_idx.insert(pos, &update.value);
          }
          if can_emit_monomorphic {
            let target_js = emit_expr(target, ctx);
            let mut entries = Vec::with_capacity(struct_def.fields.len() + 1);
            entries.push(format!("__struct: {}", js_string(&id)));
            for (pos, field_tag) in struct_def.fields.iter().enumerate() {
              let key = js_obj_literal_key(field_tag.ref_str());
              let val = if let Some(val_expr) = update_by_field_idx.get(&pos) {
                emit_expr(val_expr, ctx)
              } else {
                format_prop_access(&target_js, field_tag.ref_str())
              };
              entries.push(format!("{key}: {val}"));
            }
            return format!("({{ {} }})", entries.join(", "));
          }
        }
      }

      // Fast path 2: known non-core nominal struct without `$STRUCT_DEF_SYM`.
      // Inline object spread directly to avoid `$cloneStruct` helper + temporary patch object.
      let target_js = emit_expr(target, ctx);
      let mut parts = Vec::with_capacity(updates.len() + 1);
      if matches!(target.kind, TypedExprKind::Local { .. }) {
        parts.push(format!("...{target_js}"));
      } else {
        parts.push(format!("...({target_js})"));
      }
      for update in updates {
        let key = js_obj_literal_key(update.field.ref_str());
        let val = emit_expr(&update.value, ctx);
        parts.push(format!("{key}: {val}"));
      }
      return format!("({{ {} }})", parts.join(", "));
    }
  }

  let target_js = emit_expr(target, ctx);
  let mut parts = Vec::with_capacity(updates.len());
  for update in updates {
    let key = js_obj_literal_key(update.field.ref_str());
    let val = emit_expr(&update.value, ctx);
    parts.push(format!("{key}: {val}"));
  }
  format!("$cloneStruct({target_js}, {{ {} }})", parts.join(", "))
}

/// Returns `true` if `expr` (when lowered in statement position) could declare a JS local
/// binding with identifier `target_ident` in a scope that would shadow an outer `dest_lhs`.
fn expr_binds_ident(expr: &TypedExpr, target_ident: &str) -> bool {
  match &expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      (binding.sym.as_ref() != "_" && mangle_local(binding) == target_ident)
        || expr_binds_ident(init, target_ident)
        || body.iter().any(|e| expr_binds_ident(e, target_ident))
    }
    TypedExprKind::Do(items) => items.iter().any(|e| expr_binds_ident(e, target_ident)),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_binds_ident(cond, target_ident) || expr_binds_ident(then_branch, target_ident) || expr_binds_ident(else_branch, target_ident)
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_binds_ident(scrutinee, target_ident)
        || arms.iter().any(|arm| {
          let pattern_binds = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => {
              bindings.iter().any(|b| b.sym.as_ref() != "_" && mangle_local(b) == target_ident)
            }
            TypedMatchPattern::Wildcard => false,
          };
          pattern_binds || expr_binds_ident(&arm.body, target_ident)
        })
    }
    TypedExprKind::CallDynamic { callee, args } => {
      if let TypedExprKind::Lambda(f) = &callee.kind {
        f.params.iter().any(|p| p.sym.as_ref() != "_" && mangle_local(p) == target_ident)
          || f.body.iter().any(|e| expr_binds_ident(e, target_ident))
          || args.iter().any(|a| expr_binds_ident(a, target_ident))
      } else {
        false
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_binds_ident(receiver, target_ident) || args.iter().any(|a| expr_or_inline_lambda_binds_ident(a, target_ident))
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      args.iter().any(|a| expr_or_inline_lambda_binds_ident(a, target_ident))
    }
    _ => false,
  }
}

fn expr_or_inline_lambda_binds_ident(expr: &TypedExpr, target_ident: &str) -> bool {
  match &expr.kind {
    TypedExprKind::Lambda(f) => {
      f.params.iter().any(|p| p.sym.as_ref() != "_" && mangle_local(p) == target_ident)
        || f.body.iter().any(|e| expr_binds_ident(e, target_ident))
    }
    _ => expr_binds_ident(expr, target_ident),
  }
}

/// Returns `true` if `raw` JS source contains `ident` as a standalone identifier token.
fn js_raw_contains_ident(raw: &str, ident: &str) -> bool {
  let bytes = raw.as_bytes();
  let ident_bytes = ident.as_bytes();
  if ident_bytes.is_empty() || bytes.len() < ident_bytes.len() {
    return false;
  }
  let is_ident_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
  let mut idx = 0;
  while let Some(pos) = raw[idx..].find(ident) {
    let start = idx + pos;
    let end = start + ident_bytes.len();
    let left_ok = start == 0 || !is_ident_char(bytes[start - 1]);
    let right_ok = end == bytes.len() || !is_ident_char(bytes[end]);
    if left_ok && right_ok {
      return true;
    }
    idx = start + 1;
  }
  false
}

/// Returns `true` if any expression in `exprs` (including nested lambdas, since nested arrows
/// inherit lexical `this`/`arguments` from their enclosing function) may reference JS `this`,
/// `arguments`, or `super`.
fn exprs_reference_js_this_or_arguments(exprs: &[TypedExpr]) -> bool {
  exprs.iter().any(expr_references_js_this_or_arguments)
}

fn expr_references_js_this_or_arguments(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::JsHostBoundary(op) => {
      match op {
        TypedJsHostOp::Global { name } | TypedJsHostOp::GlobalCall { name, .. } => {
          let root = name.split(['.', '?', '[']).next().unwrap_or(name);
          if matches!(root, "this" | "arguments" | "super") {
            return true;
          }
        }
        TypedJsHostOp::RawCode(raw)
          if js_raw_contains_ident(raw, "this") || js_raw_contains_ident(raw, "arguments") || js_raw_contains_ident(raw, "super") =>
        {
          return true;
        }
        _ => {}
      }
      let mut hit = false;
      op.for_each_child(|child| {
        if !hit && expr_references_js_this_or_arguments(child) {
          hit = true;
        }
      });
      hit
    }
    TypedExprKind::Lambda(f) => exprs_reference_js_this_or_arguments(&f.body),
    TypedExprKind::Let { init, body, .. } => expr_references_js_this_or_arguments(init) || exprs_reference_js_this_or_arguments(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_references_js_this_or_arguments(cond)
        || expr_references_js_this_or_arguments(then_branch)
        || expr_references_js_this_or_arguments(else_branch)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => exprs_reference_js_this_or_arguments(xs),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_references_js_this_or_arguments(callee) || exprs_reference_js_this_or_arguments(args)
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_references_js_this_or_arguments(receiver) || exprs_reference_js_this_or_arguments(args)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_references_js_this_or_arguments(trait_ref)
        || expr_references_js_this_or_arguments(receiver)
        || exprs_reference_js_this_or_arguments(args)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_references_js_this_or_arguments(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_references_js_this_or_arguments(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_references_js_this_or_arguments(target) || updates.iter().any(|u| expr_references_js_this_or_arguments(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_references_js_this_or_arguments(scrutinee) || arms.iter().any(|a| expr_references_js_this_or_arguments(&a.body))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_references_js_this_or_arguments(k) || expr_references_js_this_or_arguments(v)),
    TypedExprKind::ResetRef { target, value } => {
      expr_references_js_this_or_arguments(target) || expr_references_js_this_or_arguments(value)
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
  }
}

pub(super) fn emit_lambda_expr(typed_fn: &TypedFn, ctx: &mut EmitContext<'_>) -> String {
  let fn_name = if !ctx.current_owner.is_empty() && !exprs_reference_js_this_or_arguments(&typed_fn.body) {
    ctx.next_lambda_name()
  } else {
    None
  };
  let (params_str, param_names, mut recur_target) = format_fn_params(typed_fn);
  let has_recur = body_has_recur(&typed_fn.body);
  let prev_recur = ctx.recur_params.take();
  if has_recur {
    recur_target.linear_slots = super::linear_loop::analyze_linear_loop_params(typed_fn, ctx);
    ctx.recur_params = Some(recur_target.clone());
  }

  let mut body_out = String::new();
  let prev_fn_map = ctx.active_fn_map.take();
  let prev_scope = ctx.in_scope.clone();
  let prev_int_bounds = ctx.local_int_bounds.clone();
  let prev_struct_field_int_bounds = ctx.local_struct_field_int_bounds.clone();
  let prev_bool_locals = ctx.proven_bool_locals.clone();
  let prev_int_elem_lists = ctx.local_int_elem_lists.clone();
  let prev_upper_bounds = ctx.local_numeric_upper_bounds.clone();
  let prev_fresh_locals = ctx.fresh_coll_locals.clone();
  let prev_cow_ret = std::mem::replace(&mut ctx.cow_return_mode, false);
  let prev_hoisted = ctx.hoisted_temps.replace(Vec::new());
  for p in &typed_fn.params {
    let key = (p.sym.clone(), p.idx);
    ctx.local_int_bounds.remove(&key);
    ctx.local_struct_field_int_bounds.remove(&key);
    ctx.proven_bool_locals.remove(&key);
  }
  if let Some(rp) = &typed_fn.rest_param {
    let key = (rp.sym.clone(), rp.idx);
    ctx.local_int_bounds.remove(&key);
    ctx.local_struct_field_int_bounds.remove(&key);
    ctx.proven_bool_locals.remove(&key);
  }
  let mut bound: HashSet<String> = param_names.into_iter().collect();
  ctx.in_scope.extend(bound.iter().cloned());
  if has_recur {
    super::linear_loop::emit_own_flag_decls(&recur_target.linear_slots, 2, ctx, &mut body_out);
    body_out.push_str("  while (true) {\n");
    emit_body_return(&typed_fn.body, 4, &mut bound, ctx, &mut body_out);
    body_out.push_str("  }\n");
  } else {
    emit_body_return(&typed_fn.body, 2, &mut bound, ctx, &mut body_out);
  }
  ctx.active_fn_map = prev_fn_map;
  let hoisted = ctx.hoisted_temps.take().unwrap_or_default();
  ctx.hoisted_temps = prev_hoisted;
  ctx.in_scope = prev_scope;
  ctx.local_int_bounds = prev_int_bounds;
  ctx.local_struct_field_int_bounds = prev_struct_field_int_bounds;
  ctx.proven_bool_locals = prev_bool_locals;
  ctx.local_int_elem_lists = prev_int_elem_lists;
  ctx.local_numeric_upper_bounds = prev_upper_bounds;
  ctx.fresh_coll_locals = prev_fresh_locals;
  ctx.cow_return_mode = prev_cow_ret;
  ctx.recur_params = prev_recur;
  let hoisted_prefix = if hoisted.is_empty() {
    String::new()
  } else {
    format!("  let {};\n", hoisted.join(", "))
  };
  let async_kw = if typed_fn.is_async { "async " } else { "" };
  if let Some(name) = fn_name {
    format!("({async_kw}function {name}({params_str}) {{\n{hoisted_prefix}{body_out}}})")
  } else {
    format!("({async_kw}({params_str}) => {{\n{hoisted_prefix}{body_out}}})")
  }
}

pub(super) fn emit_literal(lit: &TypedLiteral) -> String {
  match lit {
    TypedLiteral::Unit => "undefined".to_owned(),
    TypedLiteral::Nil => "null".to_owned(),
    TypedLiteral::Bool(true) => "true".to_owned(),
    TypedLiteral::Bool(false) => "false".to_owned(),
    TypedLiteral::Number(n) => {
      if n.is_nan() {
        "NaN".to_owned()
      } else if n.is_infinite() {
        if n.is_sign_positive() {
          "Infinity".to_owned()
        } else {
          "-Infinity".to_owned()
        }
      } else if n.fract() == 0.0 && n.abs() < 1e15 {
        if *n == 0.0 && n.is_sign_negative() {
          "-0".to_owned()
        } else {
          format!("{}", *n as i64)
        }
      } else {
        format!("{n}")
      }
    }
    TypedLiteral::Str(s) => js_string(s),
    TypedLiteral::Tag(t) => format!("Symbol.for({})", js_string(&format!(":{}", t.ref_str()))),
    TypedLiteral::Buffer(bytes) => {
      let nums: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
      format!("new Uint8Array([{}])", nums.join(", "))
    }
  }
}

pub(super) fn emit_checked_bool_cond(cond: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  let raw = emit_expr(cond, ctx);
  let is_builtin_opt_res_bool = if let TypedExprKind::CallMethod { receiver, method, args } = &cond.kind
    && args.is_empty()
    && let Some(type_id) = concrete_nominal_type_id(ctx.program, &receiver.ty)
    && matches!(ctx.devirt.resolve_nominal_method(&type_id, method), DevirtResolution::NotFound)
  {
    matches!(
      (type_id.as_str(), method.as_ref()),
      ("calcit.core/Option", "some?" | "none?") | ("calcit.core/Result", "ok?" | "err?")
    )
  } else {
    false
  };
  if is_builtin_opt_res_bool || expr_is_guaranteed_js_boolean(cond, ctx) {
    raw
  } else {
    format!("$assertBool({raw})")
  }
}

pub(super) const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

fn is_safe_int_literal(expr: &TypedExpr) -> Option<i64> {
  if let TypedExprKind::Literal(TypedLiteral::Number(n)) = &expr.kind
    && n.fract() == 0.0
    && n.is_finite()
    && !(*n == 0.0 && n.is_sign_negative())
    && n.abs() <= (MAX_SAFE_INT as f64)
  {
    Some(*n as i64)
  } else {
    None
  }
}

fn is_count_target_type(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  matches!(
    CalcitTypeAnnotation::expand_schema_alias(ty).as_ref(),
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Buffer
  )
}

fn extract_struct_field_int_bounds(expr: &TypedExpr, ctx: &EmitContext<'_>) -> Option<HashMap<Arc<str>, i64>> {
  let TypedExprKind::StructConstruct { fields, .. } = &expr.kind else {
    return None;
  };
  let mut out = HashMap::new();
  for (field_tag, val_expr) in fields {
    if let Some(b) = expr_int_abs_bound(val_expr, ctx) {
      out.insert(Arc::from(field_tag.ref_str()), b);
    }
  }
  (!out.is_empty()).then_some(out)
}

type LocalKey = (Arc<str>, u16);
type StructFieldBoundsMap = HashMap<LocalKey, HashMap<Arc<str>, i64>>;

fn numeric_refinement_int_bound(ty: &calcit_core::calcit::CalcitTypeAnnotation) -> Option<i64> {
  use calcit_core::calcit::{CalcitNumericRefinement as R, CalcitTypeAnnotation as T};
  match T::expand_schema_alias(&Arc::new(ty.clone())).as_ref() {
    T::Numeric(R::Int8) => Some(128),
    T::Numeric(R::UInt8) => Some(255),
    T::Numeric(R::Int16) => Some(32_768),
    T::Numeric(R::UInt16) => Some(65_535),
    T::Numeric(R::Int32) => Some(2_147_483_648),
    T::Numeric(R::UInt32 | R::Char) => Some(4_294_967_295),
    _ => None,
  }
}

fn list_elem_int_bound(list_expr: &TypedExpr, int_elem_lists: &HashMap<LocalKey, i64>) -> Option<i64> {
  use calcit_core::calcit::CalcitTypeAnnotation as T;
  if let T::List(elem_ty) = T::expand_schema_alias(&list_expr.ty).as_ref()
    && let Some(b) = numeric_refinement_int_bound(elem_ty.as_ref())
  {
    return Some(b);
  }
  if let TypedExprKind::Local { sym, idx } = &list_expr.kind
    && let Some(&b) = int_elem_lists.get(&(sym.clone(), *idx))
  {
    return Some(b);
  }
  None
}

fn extract_option_unwrap_or_list_get(expr: &TypedExpr) -> Option<(&TypedExpr, &TypedExpr)> {
  let (opt_expr, fallback) = match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "unwrap-or" && args.len() == 1 => {
      (receiver.as_ref(), &args[0])
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "unwrap-or" && args.len() == 1 => {
      (receiver.as_ref(), &args[0])
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "option:unwrap-or" && args.len() == 2 => (&args[0], &args[1]),
    _ => return None,
  };
  let list_recv = match &opt_expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } if matches!(method.as_ref(), "get" | "nth") && args.len() == 1 => {
      receiver.as_ref()
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if matches!(method.ref_str().trim_start_matches('.').trim_start_matches(':'), "get" | "nth") && args.len() == 1 => {
      receiver.as_ref()
    }
    _ => return None,
  };
  Some((list_recv, fallback))
}

fn expr_int_abs_bound_inner(
  expr: &TypedExpr,
  base: &HashMap<LocalKey, i64>,
  struct_fields: &StructFieldBoundsMap,
  int_elem_lists: &HashMap<LocalKey, i64>,
  overlay: &mut HashMap<LocalKey, Option<i64>>,
  let_inits: Option<&HashMap<LocalKey, &TypedExpr>>,
  depth: usize,
) -> Option<i64> {
  if depth > 16 {
    return None;
  }
  if let Some(b) = numeric_refinement_int_bound(expr.ty.as_ref()) {
    return Some(b);
  }
  if let Some((list_recv, fallback)) = extract_option_unwrap_or_list_get(expr)
    && let Some(b_el) = list_elem_int_bound(list_recv, int_elem_lists)
    && let Some(b_fb) = expr_int_abs_bound_inner(fallback, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
  {
    return Some(b_el.max(b_fb));
  }
  use CalcitProc::*;
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n))
      if n.fract() == 0.0 && n.is_finite() && !(*n == 0.0 && n.is_sign_negative()) && n.abs() <= (MAX_SAFE_INT as f64) =>
    {
      Some(n.abs() as i64)
    }
    TypedExprKind::Local { sym, idx } => {
      let key = (sym.clone(), *idx);
      if let Some(entry) = overlay.get(&key) {
        return *entry;
      }
      if let Some(&b) = base.get(&key) {
        return Some(b);
      }
      if let Some(inits) = let_inits
        && let Some(init_expr) = inits.get(&key)
      {
        return expr_int_abs_bound_inner(init_expr, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1);
      }
      None
    }
    TypedExprKind::StructFieldGet { target, field, .. } => match &target.kind {
      TypedExprKind::Local { sym, idx } => {
        let key = (sym.clone(), *idx);
        if let Some(fields) = struct_fields.get(&key)
          && let Some(&b) = fields.get(field.ref_str())
        {
          return Some(b);
        }
        if let Some(inits) = let_inits
          && let Some(TypedExpr {
            kind: TypedExprKind::StructConstruct { fields, .. },
            ..
          }) = inits.get(&key)
        {
          return fields
            .iter()
            .find(|(tag, _)| tag.ref_str() == field.ref_str())
            .and_then(|(_, v)| expr_int_abs_bound_inner(v, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1));
        }
        None
      }
      TypedExprKind::StructConstruct { fields, .. } => fields
        .iter()
        .find(|(tag, _)| tag.ref_str() == field.ref_str())
        .and_then(|(_, v)| expr_int_abs_bound_inner(v, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)),
      _ => None,
    },
    TypedExprKind::CallProc { proc, args } => match (proc, args.as_slice()) {
      (NativeListCount | NativeStrCount | NativeMapCount | NativeSetCount | NativeBufferCount, [_]) => Some(2_147_483_647),
      (NativeNumberRem, [_, rhs]) => {
        let d = is_safe_int_literal(rhs)?;
        (d != 0 && d.abs() <= 2_147_483_647).then_some(d.abs())
      }
      (BitAnd | BitOr | BitXor | BitNot | BitShl | BitShr, _) => Some(2_147_483_648),
      (NativeAdd | NativeMinus, [a, b]) => {
        let b1 = expr_int_abs_bound_inner(a, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
        let b2 = expr_int_abs_bound_inner(b, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
        b1.checked_add(b2).filter(|&b| b <= MAX_SAFE_INT)
      }
      (NativeMultiply, [a, b]) => {
        let b1 = expr_int_abs_bound_inner(a, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
        let b2 = expr_int_abs_bound_inner(b, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
        b1.checked_mul(b2).filter(|&b| b <= MAX_SAFE_INT)
      }
      (Floor, [inner]) => expr_floor_arg_abs_bound_inner(inner, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1),
      _ => None,
    },
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "count" && args.len() == 1 => {
      is_count_target_type(&args[0].ty).then_some(2_147_483_647)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "floor" && args.len() == 1 => {
      expr_floor_arg_abs_bound_inner(&args[0], base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
    }
    TypedExprKind::CallMethod { receiver, method, args } => {
      let m = method.as_ref();
      if matches!(m, "len" | "count") && args.is_empty() && is_count_target_type(&receiver.ty) {
        Some(2_147_483_647)
      } else if m == "rem"
        && args.len() == 1
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        )
      {
        let d = is_safe_int_literal(&args[0])?;
        (d != 0 && d.abs() <= 2_147_483_647).then_some(d.abs())
      } else if m == "floor"
        && args.is_empty()
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        )
      {
        expr_floor_arg_abs_bound_inner(receiver, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
      } else {
        None
      }
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } => {
      let m = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      if matches!(m, "len" | "count") && args.is_empty() && is_count_target_type(&receiver.ty) {
        Some(2_147_483_647)
      } else if m == "rem"
        && args.len() == 1
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        )
      {
        let d = is_safe_int_literal(&args[0])?;
        (d != 0 && d.abs() <= 2_147_483_647).then_some(d.abs())
      } else if m == "floor"
        && args.is_empty()
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        )
      {
        expr_floor_arg_abs_bound_inner(receiver, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
      } else {
        None
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      let bt = expr_int_abs_bound_inner(then_branch, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      let be = expr_int_abs_bound_inner(else_branch, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      Some(bt.max(be))
    }
    TypedExprKind::Do(items) => items
      .last()
      .and_then(|tail| expr_int_abs_bound_inner(tail, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)),
    TypedExprKind::Let { binding, init, body } => {
      let init_b = if exprs_mutate_local(body, binding) {
        None
      } else {
        expr_int_abs_bound_inner(init, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
      };
      let key = (binding.sym.clone(), binding.idx);
      let prev = overlay.insert(key.clone(), init_b);
      let res = body
        .last()
        .and_then(|tail| expr_int_abs_bound_inner(tail, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1));
      if let Some(p) = prev {
        overlay.insert(key, p);
      } else {
        overlay.remove(&key);
      }
      res
    }
    _ => None,
  }
}

fn expr_floor_arg_abs_bound_inner(
  expr: &TypedExpr,
  base: &HashMap<LocalKey, i64>,
  struct_fields: &StructFieldBoundsMap,
  int_elem_lists: &HashMap<LocalKey, i64>,
  overlay: &mut HashMap<LocalKey, Option<i64>>,
  let_inits: Option<&HashMap<LocalKey, &TypedExpr>>,
  depth: usize,
) -> Option<i64> {
  if depth > 16 {
    return None;
  }
  if let Some(b) = expr_int_abs_bound_inner(expr, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1) {
    return Some(b);
  }
  use CalcitProc::*;
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n)) if n.is_finite() => {
      let floored = n.floor().abs();
      (floored <= MAX_SAFE_INT as f64).then_some(floored as i64)
    }
    TypedExprKind::CallProc { proc: NativeDivide, args } if args.len() == 2 => {
      let b_num = expr_int_abs_bound_inner(&args[0], base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      let d = is_safe_int_literal(&args[1])?;
      let d_abs = d.checked_abs()?;
      if d_abs > 0 {
        (b_num / d_abs).checked_add(1).filter(|&b| b <= MAX_SAFE_INT)
      } else {
        None
      }
    }
    TypedExprKind::CallProc {
      proc: NativeAdd | NativeMinus,
      args,
    } if args.len() == 2 => {
      let b1 = expr_floor_arg_abs_bound_inner(&args[0], base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      let b2 = expr_floor_arg_abs_bound_inner(&args[1], base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      b1.checked_add(b2).and_then(|s| s.checked_add(1)).filter(|&v| v <= MAX_SAFE_INT)
    }
    TypedExprKind::Local { sym, idx } => {
      let key = (sym.clone(), *idx);
      if let Some(inits) = let_inits
        && let Some(init_expr) = inits.get(&key)
      {
        return expr_floor_arg_abs_bound_inner(init_expr, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1);
      }
      None
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      let bt = expr_floor_arg_abs_bound_inner(then_branch, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      let be = expr_floor_arg_abs_bound_inner(else_branch, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)?;
      Some(bt.max(be))
    }
    TypedExprKind::Do(items) => items
      .last()
      .and_then(|tail| expr_floor_arg_abs_bound_inner(tail, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)),
    TypedExprKind::Let { binding, init, body } => {
      let init_b = if exprs_mutate_local(body, binding) {
        None
      } else {
        expr_int_abs_bound_inner(init, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1)
      };
      let key = (binding.sym.clone(), binding.idx);
      let prev = overlay.insert(key.clone(), init_b);
      let res = body
        .last()
        .and_then(|tail| expr_floor_arg_abs_bound_inner(tail, base, struct_fields, int_elem_lists, overlay, let_inits, depth + 1));
      if let Some(p) = prev {
        overlay.insert(key, p);
      } else {
        overlay.remove(&key);
      }
      res
    }
    _ => None,
  }
}

/// Returns a conservative upper bound `B >= 0` (`B <= MAX_SAFE_INT`) on `|val|` when `expr`
/// is statically proven to evaluate to a JS safe integer.
pub(super) fn expr_int_abs_bound(expr: &TypedExpr, ctx: &EmitContext<'_>) -> Option<i64> {
  let mut overlay = HashMap::new();
  expr_int_abs_bound_inner(
    expr,
    &ctx.local_int_bounds,
    &ctx.local_struct_field_int_bounds,
    &ctx.local_int_elem_lists,
    &mut overlay,
    None,
    0,
  )
}

fn count_local_uses_in_expr(expr: &TypedExpr, target: &TypedParam) -> usize {
  if !super::linear_loop::expr_mentions_local(expr, target) {
    return 0;
  }
  match &expr.kind {
    TypedExprKind::Local { sym, idx } if *idx == target.idx && sym == &target.sym => 1,
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      count_local_uses_in_expr(cond, target)
        + count_local_uses_in_expr(then_branch, target)
        + count_local_uses_in_expr(else_branch, target)
    }
    TypedExprKind::Let { binding, init, body } => {
      let mut n = count_local_uses_in_expr(init, target);
      if binding.idx != target.idx || binding.sym != target.sym {
        n += count_local_uses_in_body(body, target);
      }
      n
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().map(|x| count_local_uses_in_expr(x, target)).sum(),
    TypedExprKind::CallDynamic { callee, args } => {
      count_local_uses_in_expr(callee, target) + args.iter().map(|a| count_local_uses_in_expr(a, target)).sum::<usize>()
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      count_local_uses_in_expr(receiver, target) + args.iter().map(|a| count_local_uses_in_expr(a, target)).sum::<usize>()
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      count_local_uses_in_expr(trait_ref, target)
        + count_local_uses_in_expr(receiver, target)
        + args.iter().map(|a| count_local_uses_in_expr(a, target)).sum::<usize>()
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_local_uses_in_expr(v, target)).sum(),
    TypedExprKind::StructFieldGet { target: t, .. }
    | TypedExprKind::TupleNth { tuple: t, .. }
    | TypedExprKind::DynBox { value: t, .. }
    | TypedExprKind::AnyBox { value: t, .. }
    | TypedExprKind::AnyDowncast { boxed: t, .. } => count_local_uses_in_expr(t, target),
    TypedExprKind::StructFieldUpdate { target: t, updates } => {
      count_local_uses_in_expr(t, target) + updates.iter().map(|u| count_local_uses_in_expr(&u.value, target)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_local_uses_in_expr(k, target) + count_local_uses_in_expr(v, target))
      .sum(),
    TypedExprKind::ResetRef { target: t, value } => count_local_uses_in_expr(t, target) + count_local_uses_in_expr(value, target),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_local_uses_in_expr(scrutinee, target)
        + arms
          .iter()
          .map(|a| match &a.pattern {
            TypedMatchPattern::Variant { bindings, .. } if bindings.iter().any(|b| b.idx == target.idx && b.sym == target.sym) => 0,
            _ => count_local_uses_in_expr(&a.body, target),
          })
          .sum::<usize>()
    }
    // Conservatively treat lambdas and host ops as potentially multi-use.
    _ => 2,
  }
}

fn count_local_uses_in_body(body: &[TypedExpr], target: &TypedParam) -> usize {
  body.iter().map(|e| count_local_uses_in_expr(e, target)).sum()
}

/// If `expr` is an array-building loop `loop (i 0, acc []) (if (> i n) acc (recur (+ i 1) (.append acc _)))`
/// (or `(>= i n)`), returning from it without throwing `RangeError` guarantees `n <= 4_294_967_295`.
fn extract_array_length_upper_bound_local(expr: &TypedExpr) -> Option<LocalKey> {
  let (f, args) = extract_inline_loop_call(expr)?;
  if f.params.len() != 2 || args.len() != 2 {
    return None;
  }
  let (i_idx, acc_idx) = if is_safe_int_literal(&args[0]).is_some_and(|c| (0..=16).contains(&c))
    && matches!(args[1].kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty())
  {
    (0, 1)
  } else if is_safe_int_literal(&args[1]).is_some_and(|c| (0..=16).contains(&c))
    && matches!(args[0].kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty())
  {
    (1, 0)
  } else {
    return None;
  };
  let i_param = &f.params[i_idx];
  let acc_param = &f.params[acc_idx];
  let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &f.body.last()?.kind
  else {
    return None;
  };
  // Exit branch returns `acc`.
  if !super::linear_loop::is_local_param(then_branch, acc_param) {
    return None;
  }
  // Guard must be `(> i limit)` or `(>= i limit)` where `limit` is a Local.
  let limit_key = match &cond.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeGreaterThan,
      args: cmp_args,
    } if cmp_args.len() == 2 && super::linear_loop::is_local_param(&cmp_args[0], i_param) => {
      if let TypedExprKind::Local { sym, idx } = &cmp_args[1].kind {
        (sym.clone(), *idx)
      } else {
        return None;
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args: not_args,
    } if not_args.len() == 1 => {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeLessThan,
        args: cmp_args,
      } = &not_args[0].kind
        && cmp_args.len() == 2
        && super::linear_loop::is_local_param(&cmp_args[0], i_param)
        && let TypedExprKind::Local { sym, idx } = &cmp_args[1].kind
      {
        (sym.clone(), *idx)
      } else {
        return None;
      }
    }
    _ => return None,
  };
  // Else branch must recur with `(+ i 1)` and `(.append acc _)`.
  let TypedExprKind::Recur(r_args) = &else_branch.kind else {
    return None;
  };
  if r_args.len() != 2 {
    return None;
  }
  let step_ok = matches!(
    &r_args[i_idx].kind,
    TypedExprKind::CallProc { proc: CalcitProc::NativeAdd, args: add_args }
      if add_args.len() == 2
        && super::linear_loop::is_local_param(&add_args[0], i_param)
        && is_safe_int_literal(&add_args[1]) == Some(1)
  );
  let append_ok = match &r_args[acc_idx].kind {
    TypedExprKind::CallMethod {
      receiver,
      method,
      args: m_args,
    } if method.as_ref() == "append" && m_args.len() == 1 && super::linear_loop::is_local_param(receiver, acc_param) => true,
    TypedExprKind::TraitCall {
      receiver,
      method,
      args: m_args,
      ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "append"
      && m_args.len() == 1
      && super::linear_loop::is_local_param(receiver, acc_param) =>
    {
      true
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAppend,
      args: p_args,
    } if p_args.len() == 2 && super::linear_loop::is_local_param(&p_args[0], acc_param) => true,
    _ => false,
  };
  (step_ok && append_ok).then_some(limit_key)
}

pub(super) type IntElemListFnAnalysis = (HashMap<(Arc<str>, Arc<str>), i64>, HashMap<(Arc<str>, Arc<str>), usize>);

/// Whole-program analysis of top-level functions returning `List<Number>` with proven-integer
/// elements, plus parametric constant-fill list builders (like `make-number-list(n, val)`).
pub(super) fn analyze_int_elem_list_fns(program: &calcit_core::typed_ir::TypedProgram) -> IntElemListFnAnalysis {
  use calcit_core::typed_ir::{TypedDefKind, TypedExportKind};
  let mut fixed_int_lists: HashMap<(Arc<str>, Arc<str>), i64> = HashMap::new();
  let mut param_fill_lists: HashMap<(Arc<str>, Arc<str>), usize> = HashMap::new();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let TypedDefKind::Function(tf) = &def.kind else {
        continue;
      };
      if !matches!(tf.export_kind, TypedExportKind::Normal | TypedExportKind::WasmExport { .. })
        || tf.is_async
        || tf.rest_param.is_some()
      {
        continue;
      }
      let is_num_list = matches!(
        CalcitTypeAnnotation::expand_schema_alias(&tf.return_ty).as_ref(),
        CalcitTypeAnnotation::List(el) if matches!(CalcitTypeAnnotation::expand_schema_alias(el).as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
      );
      if !is_num_list {
        continue;
      }
      if let Some(p_idx) = detect_param_fill_list_fn(tf) {
        param_fill_lists.insert((ns.clone(), def_name.clone()), p_idx);
      } else if let Some(b) = detect_fixed_int_elem_list_fn(tf) {
        fixed_int_lists.insert((ns.clone(), def_name.clone()), b);
      }
    }
  }
  (fixed_int_lists, param_fill_lists)
}

fn detect_param_fill_list_fn(tf: &TypedFn) -> Option<usize> {
  let tail = tf.body.last()?;
  let (inner_fn, args) = extract_inline_loop_call(tail)?;
  let acc_idx = args
    .iter()
    .position(|a| matches!(a.kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty()))?;
  let acc_param = inner_fn.params.get(acc_idx)?;
  let mut let_inits = HashMap::new();
  let mut recur_sites = Vec::new();
  for item in &inner_fn.body {
    collect_loop_recur_sites(item, &mut let_inits, &mut recur_sites);
  }
  if recur_sites.is_empty() {
    return None;
  }
  let mut found_param_idx: Option<usize> = None;
  for (r_args, _) in &recur_sites {
    let slot_arg = r_args.get(acc_idx)?;
    let appended = match &slot_arg.kind {
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "append" && args.len() == 1 && super::linear_loop::is_local_param(receiver, acc_param) =>
      {
        &args[0]
      }
      TypedExprKind::TraitCall {
        receiver, method, args, ..
      } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "append"
        && args.len() == 1
        && super::linear_loop::is_local_param(receiver, acc_param) =>
      {
        &args[0]
      }
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAppend,
        args,
      } if args.len() == 2 && super::linear_loop::is_local_param(&args[0], acc_param) => &args[1],
      _ => return None,
    };
    let p_idx = tf.params.iter().position(|p| super::linear_loop::is_local_param(appended, p))?;
    if let Some(prev) = found_param_idx {
      if prev != p_idx {
        return None;
      }
    } else {
      found_param_idx = Some(p_idx);
    }
  }
  found_param_idx
}

fn detect_fixed_int_elem_list_fn(tf: &TypedFn) -> Option<i64> {
  // Peel outer `let` bindings wrapping a loop that starts with `[]` or a constant-int list
  // and only appends/assocs proven-integer values (e.g. `build-range-list`, `bf-parse-code`, `bf-build-jumps`).
  fn check_tail(expr: &TypedExpr, int_locals: &mut HashMap<LocalKey, i64>, int_lists: &mut HashMap<LocalKey, i64>) -> Option<i64> {
    match &expr.kind {
      TypedExprKind::Let { binding, init, body } => {
        let key = (binding.sym.clone(), binding.idx);
        let mut overlay = HashMap::new();
        let empty_sf = HashMap::new();
        if let Some(b) = expr_int_abs_bound_inner(init, int_locals, &empty_sf, int_lists, &mut overlay, None, 0) {
          int_locals.insert(key, b);
        } else if matches!(init.kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty()) {
          int_lists.insert(key, 0);
        } else if let TypedExprKind::CallDirect { args, .. } = &init.kind
          && args.len() == 2
          && let Some(b) = is_safe_int_literal(&args[1])
        {
          int_lists.insert(key, b.abs());
        }
        body.last().and_then(|t| check_tail(t, int_locals, int_lists))
      }
      _ => {
        let (inner_fn, args) = extract_inline_loop_call(expr)?;
        let mut loop_int_locals = int_locals.clone();
        let mut loop_int_lists = int_lists.clone();
        let mut acc_idx = None;
        let mut max_elem_b = 0i64;
        for (idx, (p, a)) in inner_fn.params.iter().zip(args.iter()).enumerate() {
          if let Some(c) = is_safe_int_literal(a) {
            loop_int_locals.insert((p.sym.clone(), p.idx), c.abs() + 1_000_000_000_000);
          } else if matches!(a.kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty()) {
            loop_int_lists.insert((p.sym.clone(), p.idx), 0);
            acc_idx.get_or_insert(idx);
          } else if let TypedExprKind::Local { sym, idx: lidx } = &a.kind
            && let Some(&b) = int_lists.get(&(sym.clone(), *lidx))
          {
            loop_int_lists.insert((p.sym.clone(), p.idx), b);
            acc_idx.get_or_insert(idx);
            max_elem_b = max_elem_b.max(b);
          }
        }
        let acc_idx = acc_idx?;
        let acc_param = inner_fn.params.get(acc_idx)?;
        let mut let_inits = HashMap::new();
        let mut recur_sites = Vec::new();
        for item in &inner_fn.body {
          collect_loop_recur_sites(item, &mut let_inits, &mut recur_sites);
        }
        if recur_sites.is_empty() {
          return None;
        }
        let empty_sf = HashMap::new();
        for (r_args, site_lets) in &recur_sites {
          let slot_arg = r_args.get(acc_idx)?;
          if super::linear_loop::is_local_param(slot_arg, acc_param) {
            continue;
          }
          // Walk chained `.append` / `.assoc` on `acc_param` and verify every written value is a proven int.
          let mut cur = slot_arg;
          let mut matched = false;
          loop {
            if super::linear_loop::is_local_param(cur, acc_param) {
              matched = true;
              break;
            }
            let (recv, val) = match &cur.kind {
              TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "append" && args.len() == 1 => {
                (receiver.as_ref(), &args[0])
              }
              TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "assoc" && args.len() == 2 => {
                (receiver.as_ref(), &args[1])
              }
              TypedExprKind::TraitCall {
                receiver, method, args, ..
              } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "append" && args.len() == 1 => {
                (receiver.as_ref(), &args[0])
              }
              TypedExprKind::TraitCall {
                receiver, method, args, ..
              } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "assoc" && args.len() == 2 => {
                (receiver.as_ref(), &args[1])
              }
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeListAppend,
                args,
              } if args.len() == 2 => (&args[0], &args[1]),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeListAssoc,
                args,
              } if args.len() == 3 => (&args[0], &args[2]),
              _ => break,
            };
            let mut overlay = HashMap::new();
            let b = expr_int_abs_bound_inner(val, &loop_int_locals, &empty_sf, &loop_int_lists, &mut overlay, Some(site_lets), 0)
              .or_else(|| {
                // `get-char-code` always returns an integer Unicode codepoint <= 0x10FFFF.
                matches!(
                  &val.kind,
                  TypedExprKind::CallDirect { callee_ns, callee_def, .. }
                    if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "get-char-code"
                )
                .then_some(1_114_111)
              })?;
            max_elem_b = max_elem_b.max(b);
            cur = recv;
          }
          if !matched {
            return None;
          }
        }
        Some(max_elem_b.min(2_000_000_000_000))
      }
    }
  }
  let mut int_locals = HashMap::new();
  let mut int_lists = HashMap::new();
  tf.body.last().and_then(|t| check_tail(t, &mut int_locals, &mut int_lists))
}

fn expr_int_elem_list_bound(expr: &TypedExpr, ctx: &EmitContext<'_>) -> Option<i64> {
  match &expr.kind {
    TypedExprKind::ListLiteral { elements, .. } => {
      let mut max_b = 0i64;
      for el in elements {
        max_b = max_b.max(expr_int_abs_bound(el, ctx)?);
      }
      Some(max_b)
    }
    TypedExprKind::Local { sym, idx } => ctx.local_int_elem_lists.get(&(sym.clone(), *idx)).copied(),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let key = (callee_ns.clone(), callee_def.clone());
      if let Some(&b) = ctx.returns_int_elem_list.get(&key) {
        return Some(b);
      }
      if let Some(&p_idx) = ctx.returns_param_fill_list.get(&key)
        && let Some(fill_arg) = args.get(p_idx)
      {
        return expr_int_abs_bound(fill_arg, ctx);
      }
      None
    }
    _ => None,
  }
}

type RecurSite<'a> = (&'a [TypedExpr], HashMap<(Arc<str>, u16), &'a TypedExpr>);

fn collect_loop_recur_sites<'a>(
  expr: &'a TypedExpr,
  let_inits: &mut HashMap<(Arc<str>, u16), &'a TypedExpr>,
  out: &mut Vec<RecurSite<'a>>,
) {
  if extract_inline_loop_call(expr).is_some() {
    return;
  }
  match &expr.kind {
    TypedExprKind::Recur(args) => {
      out.push((args.as_slice(), let_inits.clone()));
    }
    TypedExprKind::Lambda(_) => {}
    TypedExprKind::Let { binding, init, body } => {
      let key = (binding.sym.clone(), binding.idx);
      let mutated = exprs_mutate_local(body, binding);
      let prev = if !mutated && binding.sym.as_ref() != "_" {
        let_inits.insert(key.clone(), init.as_ref())
      } else {
        let_inits.remove(&key)
      };
      for item in body {
        collect_loop_recur_sites(item, let_inits, out);
      }
      if let Some(p) = prev {
        let_inits.insert(key, p);
      } else {
        let_inits.remove(&key);
      }
    }
    TypedExprKind::Do(items) => {
      for item in items {
        collect_loop_recur_sites(item, let_inits, out);
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      collect_loop_recur_sites(then_branch, let_inits, out);
      collect_loop_recur_sites(else_branch, let_inits, out);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        collect_loop_recur_sites(&arm.body, let_inits, out);
      }
    }
    _ => {}
  }
}

fn resolve_through_let_inits<'a>(mut expr: &'a TypedExpr, let_inits: &HashMap<(Arc<str>, u16), &'a TypedExpr>) -> &'a TypedExpr {
  for _ in 0..8 {
    if let TypedExprKind::Local { sym, idx } = &expr.kind
      && let Some(next) = let_inits.get(&(sym.clone(), *idx))
    {
      expr = next;
    } else {
      break;
    }
  }
  expr
}

fn is_param_local(expr: &TypedExpr, param: &TypedParam, let_inits: &HashMap<(Arc<str>, u16), &TypedExpr>) -> bool {
  let resolved = resolve_through_let_inits(expr, let_inits);
  matches!(&resolved.kind, TypedExprKind::Local { sym, idx } if sym == &param.sym && *idx == param.idx)
}

fn is_small_step_of_param(expr: &TypedExpr, param: &TypedParam, let_inits: &HashMap<(Arc<str>, u16), &TypedExpr>) -> bool {
  let resolved = resolve_through_let_inits(expr, let_inits);
  let TypedExprKind::CallProc { proc, args } = &resolved.kind else {
    return false;
  };
  match (proc, args.as_slice()) {
    (CalcitProc::NativeAdd, [a, b]) => {
      (is_param_local(a, param, let_inits) && is_safe_int_literal(b).is_some_and(|c| c.abs() <= 16))
        || (is_param_local(b, param, let_inits) && is_safe_int_literal(a).is_some_and(|c| c.abs() <= 16))
    }
    (CalcitProc::NativeMinus, [a, b]) => is_param_local(a, param, let_inits) && is_safe_int_literal(b).is_some_and(|c| c.abs() <= 16),
    _ => false,
  }
}

fn analyze_inline_loop_int_bounds(f: &TypedFn, args: &[TypedExpr], ctx: &EmitContext<'_>) -> Vec<Option<i64>> {
  let n = f.params.len();
  let mut proven = vec![None; n];
  let mut let_inits = HashMap::new();
  let mut recur_sites = Vec::new();
  for item in &f.body {
    collect_loop_recur_sites(item, &mut let_inits, &mut recur_sites);
  }
  if recur_sites.is_empty() {
    return proven;
  }

  let init_bounds: Vec<Option<i64>> = args.iter().map(|a| expr_int_abs_bound(a, ctx)).collect();
  let param_mutated: Vec<bool> = f.params.iter().map(|p| exprs_mutate_local(&f.body, p)).collect();

  let max_iters = n.clamp(1, 4);
  for _ in 0..max_iters {
    let mut candidate_base = ctx.local_int_bounds.clone();
    for (k, p) in f.params.iter().enumerate() {
      let key = (p.sym.clone(), p.idx);
      if let Some(b) = proven[k] {
        candidate_base.insert(key, b);
      } else {
        candidate_base.remove(&key);
      }
    }

    let mut changed = false;
    for k in 0..n {
      if proven[k].is_some() || param_mutated[k] || f.params[k].sym.as_ref() == "_" {
        continue;
      }
      let Some(b_init) = init_bounds[k] else {
        continue;
      };

      // Rule 1: Direct invariant bound (`b_init <= 2_000_000_000` and every recur arg is
      // either self pass-through or bounded `<= 2_000_000_000`).
      if b_init <= 2_000_000_000 {
        let mut all_ok = true;
        let mut max_b = b_init;
        for (recur_args, site_lets) in &recur_sites {
          let Some(arg) = recur_args.get(k) else {
            all_ok = false;
            break;
          };
          if is_param_local(arg, &f.params[k], site_lets) {
            continue;
          }
          let mut overlay = HashMap::new();
          if let Some(b) = expr_int_abs_bound_inner(
            arg,
            &candidate_base,
            &ctx.local_struct_field_int_bounds,
            &ctx.local_int_elem_lists,
            &mut overlay,
            Some(site_lets),
            0,
          ) && b <= 2_000_000_000
          {
            max_b = max_b.max(b);
          } else {
            all_ok = false;
            break;
          }
        }
        if all_ok {
          proven[k] = Some(max_b);
          changed = true;
          continue;
        }
      }

      // Rule 1b: Square-guarded positive small-step induction (`if (> (* p p) limit) exit ...`,
      // e.g. `sieve` outer prime loop where `limit <= 4_294_967_295` implies `p <= 65_536`).
      if b_init <= 65_535
        && let Some(sq_limit) = extract_loop_param_square_upper_bound(f, &f.params[k], ctx)
        && sq_limit <= 4_294_967_296
        && recur_sites.iter().all(|(r_args, site_lets)| {
          r_args
            .get(k)
            .is_some_and(|a| is_param_local(a, &f.params[k], site_lets) || is_small_step_of_param(a, &f.params[k], site_lets))
        })
      {
        let root = ((sq_limit as f64).sqrt().ceil() as i64).saturating_add(16);
        proven[k] = Some(b_init.max(root));
        changed = true;
        continue;
      }

      // Rule 2: Monotone small-step induction counter (`b_init <= 2_000_000_000_000`, every recur arg
      // is self pass-through, bounded `<= 2_000_000_000_000`, or `param_k +/- c` with `|c| <= 16`).
      // Bound is `max_base + 1_000_000_000_000` (`<= 3e12 << MAX_SAFE_INT`) so nested loops
      // initialized from outer counters (e.g. `j = i + 1`) inherit proven-integer status.
      if b_init <= 2_000_000_000_000 {
        let mut all_ok = true;
        let mut max_base = b_init;
        for (recur_args, site_lets) in &recur_sites {
          let Some(arg) = recur_args.get(k) else {
            all_ok = false;
            break;
          };
          if is_param_local(arg, &f.params[k], site_lets) || is_small_step_of_param(arg, &f.params[k], site_lets) {
            continue;
          }
          let mut overlay = HashMap::new();
          if let Some(b) = expr_int_abs_bound_inner(
            arg,
            &candidate_base,
            &ctx.local_struct_field_int_bounds,
            &ctx.local_int_elem_lists,
            &mut overlay,
            Some(site_lets),
            0,
          ) && b <= 2_000_000_000_000
          {
            max_base = max_base.max(b);
          } else {
            all_ok = false;
            break;
          }
        }
        if all_ok {
          proven[k] = Some(max_base + 1_000_000_000_000);
          changed = true;
          continue;
        }
      }

      // Rule 3: Upper-bound-guarded variable-step induction (`if (> j limit) exit ...`,
      // stepping by `j + step` where `step` is loop-invariant proven int <= 2e9 and
      // `limit <= 4_294_967_295`, e.g. `sieve` inner marking loop `j = p*p; j += p`).
      if b_init <= 4_294_967_296
        && let Some(lim) = extract_loop_param_linear_upper_bound(f, &f.params[k], ctx)
        && lim <= 4_294_967_296
      {
        let mut all_ok = true;
        let mut max_step = 0i64;
        for (recur_args, site_lets) in &recur_sites {
          let Some(arg) = recur_args.get(k) else {
            all_ok = false;
            break;
          };
          if is_param_local(arg, &f.params[k], site_lets) {
            continue;
          }
          if let Some(step_expr) = extract_param_add_step(arg, &f.params[k], site_lets)
            && !super::linear_loop::expr_mentions_local(step_expr, &f.params[k])
          {
            let mut overlay = HashMap::new();
            if let Some(sb) = expr_int_abs_bound_inner(
              step_expr,
              &candidate_base,
              &ctx.local_struct_field_int_bounds,
              &ctx.local_int_elem_lists,
              &mut overlay,
              Some(site_lets),
              0,
            ) && sb <= 2_000_000_000
            {
              max_step = max_step.max(sb);
              continue;
            }
          }
          all_ok = false;
          break;
        }
        if all_ok {
          proven[k] = Some(b_init.max(lim.saturating_add(max_step)));
          changed = true;
        }
      }
    }
    if !changed {
      break;
    }
  }

  proven
}

fn lookup_numeric_upper_bound(expr: &TypedExpr, ctx: &EmitContext<'_>) -> Option<i64> {
  if let Some(b) = expr_int_abs_bound(expr, ctx) {
    return Some(b);
  }
  if let TypedExprKind::Local { sym, idx } = &expr.kind {
    return ctx.local_numeric_upper_bounds.get(&(sym.clone(), *idx)).copied();
  }
  None
}

fn extract_leading_gt_exit_cond(f: &TypedFn) -> Option<(&TypedExpr, &TypedExpr)> {
  let TypedExprKind::If {
    cond,
    then_branch,
    else_branch: _,
  } = &f.body.last()?.kind
  else {
    return None;
  };
  if super::defs::expr_has_recur(then_branch) {
    return None;
  }
  match &cond.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeGreaterThan,
      args,
    } if args.len() == 2 => Some((&args[0], &args[1])),
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeLessThan,
        args: inner,
      } = &args[0].kind
        && inner.len() == 2
      {
        Some((&inner[0], &inner[1]))
      } else {
        None
      }
    }
    _ => None,
  }
}

fn extract_loop_param_square_upper_bound(f: &TypedFn, param: &TypedParam, ctx: &EmitContext<'_>) -> Option<i64> {
  let (lhs, rhs) = extract_leading_gt_exit_cond(f)?;
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeMultiply,
    args,
  } = &lhs.kind
    && args.len() == 2
    && super::linear_loop::is_local_param(&args[0], param)
    && super::linear_loop::is_local_param(&args[1], param)
  {
    return lookup_numeric_upper_bound(rhs, ctx);
  }
  None
}

fn extract_loop_param_linear_upper_bound(f: &TypedFn, param: &TypedParam, ctx: &EmitContext<'_>) -> Option<i64> {
  let (lhs, rhs) = extract_leading_gt_exit_cond(f)?;
  if super::linear_loop::is_local_param(lhs, param) {
    return lookup_numeric_upper_bound(rhs, ctx);
  }
  None
}

fn extract_param_add_step<'a>(
  expr: &'a TypedExpr,
  param: &TypedParam,
  let_inits: &HashMap<(Arc<str>, u16), &'a TypedExpr>,
) -> Option<&'a TypedExpr> {
  let resolved = resolve_through_let_inits(expr, let_inits);
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeAdd,
    args,
  } = &resolved.kind
    && args.len() == 2
  {
    if is_param_local(&args[0], param, let_inits) {
      return Some(&args[1]);
    }
    if is_param_local(&args[1], param, let_inits) {
      return Some(&args[0]);
    }
  }
  None
}

fn is_option_of_bool_expr(opt: &TypedExpr) -> bool {
  use CalcitTypeAnnotation as T;
  match T::expand_schema_alias(&opt.ty).as_ref() {
    T::Enum(e, args) if e.name().ref_str() == "Option" && args.len() == 1 => {
      if matches!(T::expand_schema_alias(&args[0]).as_ref(), T::Bool) {
        return true;
      }
    }
    T::TypeRef(name, args) if matches!(name.trim_start_matches('\''), "Option" | "calcit.core/Option") && args.len() == 1 => {
      if matches!(T::expand_schema_alias(&args[0]).as_ref(), T::Bool) {
        return true;
      }
    }
    _ => {}
  }
  if let Some((xs, _)) = extract_list_get_args(opt)
    && let T::List(el_ty) = T::expand_schema_alias(&xs.ty).as_ref()
    && matches!(T::expand_schema_alias(el_ty).as_ref(), T::Bool)
  {
    return true;
  }
  match &opt.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeMapGet,
      args,
    } if args.len() == 2 => matches!(
      T::expand_schema_alias(&args[0].ty).as_ref(),
      T::Map(_, v_ty) if matches!(T::expand_schema_alias(v_ty).as_ref(), T::Bool)
    ),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "get" && args.len() == 2 => matches!(
      T::expand_schema_alias(&args[0].ty).as_ref(),
      T::Map(_, v_ty) if matches!(T::expand_schema_alias(v_ty).as_ref(), T::Bool)
    ),
    TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "get" && args.len() == 1 => matches!(
      T::expand_schema_alias(&receiver.ty).as_ref(),
      T::Map(_, v_ty) if matches!(T::expand_schema_alias(v_ty).as_ref(), T::Bool)
    ),
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "get" && args.len() == 1 => matches!(
      T::expand_schema_alias(&receiver.ty).as_ref(),
      T::Map(_, v_ty) if matches!(T::expand_schema_alias(v_ty).as_ref(), T::Bool)
    ),
    _ => false,
  }
}

fn expr_is_guaranteed_js_boolean_inner(
  expr: &TypedExpr,
  ctx: &EmitContext<'_>,
  overlay: &mut HashMap<(Arc<str>, u16), bool>,
  depth: usize,
) -> bool {
  if depth > 16 {
    return false;
  }
  if let Some((true, "unwrap-or", opt, [fallback])) = extract_option_result_combinator(expr, ctx) {
    return is_option_of_bool_expr(opt) && expr_is_guaranteed_js_boolean_inner(fallback, ctx, overlay, depth + 1);
  }
  use calcit_core::calcit::CalcitProc::*;
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(_)) => true,
    TypedExprKind::Local { sym, idx } => {
      let key = (sym.clone(), *idx);
      if let Some(&b) = overlay.get(&key) {
        b
      } else {
        ctx.proven_bool_locals.contains(&key)
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      expr_is_guaranteed_js_boolean_inner(then_branch, ctx, overlay, depth + 1)
        && expr_is_guaranteed_js_boolean_inner(else_branch, ctx, overlay, depth + 1)
    }
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|tail| expr_is_guaranteed_js_boolean_inner(tail, ctx, overlay, depth + 1)),
    TypedExprKind::Let { binding, init, body } => {
      let init_bool = !exprs_mutate_local(body, binding) && expr_is_guaranteed_js_boolean_inner(init, ctx, overlay, depth + 1);
      let key = (binding.sym.clone(), binding.idx);
      let prev = overlay.insert(key.clone(), init_bool);
      let res = body
        .last()
        .is_some_and(|tail| expr_is_guaranteed_js_boolean_inner(tail, ctx, overlay, depth + 1));
      if let Some(p) = prev {
        overlay.insert(key, p);
      } else {
        overlay.remove(&key);
      }
      res
    }
    TypedExprKind::CallProc { proc, .. } => matches!(
      proc,
      Not
        | Identical
        | NativeEquals
        | NativeLessThan
        | NativeGreaterThan
        | NilQuestion
        | BoolQuestion
        | NumberQuestion
        | StringQuestion
        | TagQuestion
        | SymbolQuestion
        | ListQuestion
        | NativeListQ
        | MapQuestion
        | SetQuestion
        | FnQuestion
        | StructQuestion
        | EnumQuestion
        | NativeEnumDefHasVariant
        | NativeStructMatches
        | NativeListEmpty
        | NativeListContains
        | NativeListIncludes
        | NativeMapEmpty
        | NativeMapContains
        | NativeMapIncludes
        | NativeSetEmpty
        | NativeSetIncludes
        | NativeStrEmpty
        | NativeStrIncludes
        | NativeStrContains
        | StartsWith
        | EndsWith
        | IsBlank
        | IsInteger
        | NativeStructContains
    ),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } if callee_ns.as_ref() == CORE_NS => matches!(
      callee_def.as_ref(),
      "<="
        | ">="
        | "not="
        | "/="
        | "empty?"
        | "contains?"
        | "includes?"
        | "starts-with?"
        | "ends-with?"
        | "blank?"
        | "integer?"
        | "list?"
        | "map?"
        | "set?"
        | "number?"
        | "string?"
        | "bool?"
        | "nil?"
        | "tag?"
        | "fn?"
        | "struct?"
        | "enum?"
        | "buffer?"
        | "non-nil?"
        | "any?"
        | "every?"
        | "subset?"
        | "superset?"
        | "disjoint?"
        | "option:some?"
        | "option:none?"
        | "result:ok?"
        | "result:err?"
        | "contains-field?"
        | "contains-index?"
    ),
    TypedExprKind::CallMethod { receiver, method, .. } => {
      is_concrete_non_nominal_primitive(&receiver.ty)
        && matches!(
          method.as_ref(),
          "empty?"
            | "blank?"
            | "contains?"
            | "contains-key?"
            | "contains-index?"
            | "includes?"
            | "starts-with?"
            | "ends-with?"
            | "integer?"
            | "eq?"
        )
    }
    _ => false,
  }
}

pub(super) fn expr_is_guaranteed_js_boolean(expr: &TypedExpr, ctx: &EmitContext<'_>) -> bool {
  let mut overlay = HashMap::new();
  expr_is_guaranteed_js_boolean_inner(expr, ctx, &mut overlay, 0)
}

fn emit_js_dict_encode(
  value: &TypedExpr,
  plan: &calcit_core::calcit::js_dict_plan::JsDictEncodePlan,
  ctx: &mut EmitContext<'_>,
) -> String {
  use calcit_core::calcit::js_dict_plan::JsDictEncodeNode;

  for node in &plan.nodes {
    match node {
      JsDictEncodeNode::Struct { type_id, .. } | JsDictEncodeNode::ScalarTrait { type_id } => {
        ctx.note_type_owner_module(type_id);
      }
      _ => {}
    }
  }

  let val_js = emit_expr(value, ctx);
  let cyclic = plan.cyclic_nodes();
  if cyclic.is_empty() {
    emit_js_dict_node(plan.root, &val_js, plan, &cyclic, 0, ctx)
  } else {
    let mut cyclic_structs: Vec<usize> = cyclic
      .iter()
      .copied()
      .filter(|&idx| matches!(plan.nodes[idx], JsDictEncodeNode::Struct { .. }))
      .collect();
    cyclic_structs.sort_unstable();
    let mut defs = Vec::with_capacity(cyclic_structs.len());
    for idx in cyclic_structs {
      let body = emit_js_dict_struct_body(idx, "$v", plan, &cyclic, 0, ctx);
      defs.push(format!("const $jsDict{idx} = ($v) => {body};"));
    }
    let root_call = emit_js_dict_node(plan.root, &val_js, plan, &cyclic, 0, ctx);
    format!("(() => {{ {} return {root_call}; }})()", defs.join(" "))
  }
}

fn emit_js_dict_struct_body(
  node_idx: usize,
  val_var: &str,
  plan: &calcit_core::calcit::js_dict_plan::JsDictEncodePlan,
  cyclic: &std::collections::HashSet<usize>,
  depth: usize,
  ctx: &mut EmitContext<'_>,
) -> String {
  use calcit_core::calcit::js_dict_plan::JsDictEncodeNode;

  let JsDictEncodeNode::Struct { fields, .. } = &plan.nodes[node_idx] else {
    unreachable!("emit_js_dict_struct_body requires Struct node");
  };
  let mut required_entries = Vec::new();
  let mut optional_stmts = Vec::new();
  let obj_var = format!("$o{depth}");

  for field in fields {
    let field_access = format_prop_access(val_var, field.calcit_field.ref_str());
    if let JsDictEncodeNode::Option { inner } = plan.nodes[field.value_node] {
      let payload_access = format!("{field_access}.$0");
      let encoded = emit_js_dict_node(inner, &payload_access, plan, cyclic, depth + 1, ctx);
      let target_prop = format_prop_access(&obj_var, &field.js_key);
      optional_stmts.push(format!("if ({field_access}.tag === \"some\") {{ {target_prop} = {encoded}; }}"));
    } else {
      let encoded = emit_js_dict_node(field.value_node, &field_access, plan, cyclic, depth + 1, ctx);
      let key = js_obj_literal_key(&field.js_key);
      required_entries.push(format!("{key}: {encoded}"));
    }
  }

  let lit = if required_entries.is_empty() {
    "{}".to_owned()
  } else {
    format!("{{ {} }}", required_entries.join(", "))
  };
  if optional_stmts.is_empty() {
    format!("({lit})")
  } else {
    format!("{{ const {obj_var} = {lit}; {} return {obj_var}; }}", optional_stmts.join(" "))
  }
}

fn emit_js_dict_node(
  node_idx: usize,
  expr_js: &str,
  plan: &calcit_core::calcit::js_dict_plan::JsDictEncodePlan,
  cyclic: &std::collections::HashSet<usize>,
  depth: usize,
  ctx: &mut EmitContext<'_>,
) -> String {
  use calcit_core::calcit::js_dict_plan::JsDictEncodeNode;

  match &plan.nodes[node_idx] {
    JsDictEncodeNode::Primitive | JsDictEncodeNode::Passthrough => expr_js.to_owned(),
    JsDictEncodeNode::ScalarTrait { type_id } => {
      if let DevirtResolution::Unique(target) = ctx.devirt.resolve_trait_method(type_id, "calcit.core/JsDictScalar", "to-js-scalar") {
        let callee_js = match &target {
          DevirtTarget::GlobalFn { ns, def } if ctx.is_def_guaranteed_emitted(ns, def) => Some(ctx.top_level_ident(ns, def)),
          DevirtTarget::ImplLambda { impl_ns, impl_def, method } if ctx.is_def_guaranteed_emitted(impl_ns, impl_def) => {
            Some(ctx.ref_impl_method_ident(impl_ns, impl_def, method))
          }
          _ => None,
        };
        if let Some(callee_js) = callee_js {
          return format!("{callee_js}({expr_js})");
        }
      }
      format!("$traitCall(\"calcit.core/JsDictScalar\", \"to-js-scalar\", {expr_js})")
    }
    JsDictEncodeNode::Option { inner } => {
      let opt_var = format!("$opt{depth}");
      let payload = format!("{opt_var}.$0");
      let inner_js = emit_js_dict_node(*inner, &payload, plan, cyclic, depth + 1, ctx);
      format!("(({opt_var}) => ({opt_var}.tag === \"some\" ? ({inner_js}) : undefined))({expr_js})")
    }
    JsDictEncodeNode::List { elem } => {
      if matches!(plan.nodes[*elem], JsDictEncodeNode::Primitive | JsDictEncodeNode::Passthrough) {
        format!("({expr_js}).slice()")
      } else {
        let elem_var = format!("$e{depth}");
        let elem_js = emit_js_dict_node(*elem, &elem_var, plan, cyclic, depth + 1, ctx);
        format!("({expr_js}).map(({elem_var}) => ({elem_js}))")
      }
    }
    JsDictEncodeNode::Struct { .. } => {
      if cyclic.contains(&node_idx) {
        format!("$jsDict{node_idx}({expr_js})")
      } else {
        let val_var = format!("$d{depth}");
        let body = emit_js_dict_struct_body(node_idx, &val_var, plan, cyclic, depth, ctx);
        format!("(({val_var}) => {body})({expr_js})")
      }
    }
  }
}

struct CountedListBuilderSpec<'a> {
  i_param: &'a TypedParam,
  start_expr: &'a TypedExpr,
  limit_expr: &'a TypedExpr,
  inclusive_end: bool,
  elem_expr: &'a TypedExpr,
}

fn extract_counted_list_builder_spec<'a>(f: &'a TypedFn, args: &'a [TypedExpr]) -> Option<CountedListBuilderSpec<'a>> {
  if f.params.len() != 2 || args.len() != 2 || f.body.len() != 1 {
    return None;
  }
  let is_empty_list = |e: &TypedExpr| matches!(e.kind, TypedExprKind::ListLiteral { ref elements, .. } if elements.is_empty());
  let (i_idx, acc_idx) = if is_empty_list(&args[1]) {
    (0, 1)
  } else if is_empty_list(&args[0]) {
    (1, 0)
  } else {
    return None;
  };
  let i_param = &f.params[i_idx];
  let acc_param = &f.params[acc_idx];
  if i_param.sym.as_ref() == "_" || acc_param.sym.as_ref() == "_" {
    return None;
  }
  if exprs_mutate_local(&f.body, i_param) || exprs_mutate_local(&f.body, acc_param) {
    return None;
  }
  let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &f.body[0].kind
  else {
    return None;
  };
  if !super::linear_loop::is_local_param(then_branch, acc_param) {
    return None;
  }
  let (limit_expr, inclusive_end) = match &cond.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeGreaterThan,
      args: cmp_args,
    } if cmp_args.len() == 2
      && super::linear_loop::is_local_param(&cmp_args[0], i_param)
      && !super::linear_loop::expr_mentions_local(&cmp_args[1], i_param)
      && !super::linear_loop::expr_mentions_local(&cmp_args[1], acc_param) =>
    {
      (&cmp_args[1], true)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args: cmp_args,
    } if callee_ns.as_ref() == CORE_NS
      && matches!(callee_def.as_ref(), ">=" | ">" | "&>")
      && cmp_args.len() == 2
      && super::linear_loop::is_local_param(&cmp_args[0], i_param)
      && !super::linear_loop::expr_mentions_local(&cmp_args[1], i_param)
      && !super::linear_loop::expr_mentions_local(&cmp_args[1], acc_param) =>
    {
      (&cmp_args[1], callee_def.as_ref() != ">=")
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args: not_args,
    } if not_args.len() == 1 => {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeLessThan,
        args: cmp_args,
      } = &not_args[0].kind
        && cmp_args.len() == 2
        && super::linear_loop::is_local_param(&cmp_args[0], i_param)
        && !super::linear_loop::expr_mentions_local(&cmp_args[1], i_param)
        && !super::linear_loop::expr_mentions_local(&cmp_args[1], acc_param)
      {
        (&cmp_args[1], false)
      } else {
        return None;
      }
    }
    _ => return None,
  };
  let TypedExprKind::Recur(r_args) = &else_branch.kind else {
    return None;
  };
  if r_args.len() != 2 {
    return None;
  }
  let step_ok = matches!(
    &r_args[i_idx].kind,
    TypedExprKind::CallProc { proc: CalcitProc::NativeAdd, args: add_args }
      if add_args.len() == 2
        && super::linear_loop::is_local_param(&add_args[0], i_param)
        && is_safe_int_literal(&add_args[1]) == Some(1)
  );
  if !step_ok {
    return None;
  }
  let elem_expr = match &r_args[acc_idx].kind {
    TypedExprKind::CallMethod {
      receiver,
      method,
      args: m_args,
    } if method.as_ref() == "append" && m_args.len() == 1 && super::linear_loop::is_local_param(receiver, acc_param) => &m_args[0],
    TypedExprKind::TraitCall {
      receiver,
      method,
      args: m_args,
      ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "append"
      && m_args.len() == 1
      && super::linear_loop::is_local_param(receiver, acc_param) =>
    {
      &m_args[0]
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAppend,
      args: p_args,
    } if p_args.len() == 2 && super::linear_loop::is_local_param(&p_args[0], acc_param) => &p_args[1],
    _ => return None,
  };
  if super::linear_loop::expr_mentions_local(elem_expr, acc_param) || super::defs::expr_has_await_js(elem_expr) {
    return None;
  }
  // Only specialize when `elem_expr` is an expression (not containing inline loops/lets that need statements).
  if matches!(
    elem_expr.kind,
    TypedExprKind::Let { .. } | TypedExprKind::Do(_) | TypedExprKind::Match { .. }
  ) || extract_inline_loop_call(elem_expr).is_some()
  {
    return None;
  }
  Some(CountedListBuilderSpec {
    i_param,
    start_expr: &args[i_idx],
    limit_expr,
    inclusive_end,
    elem_expr,
  })
}

fn extract_counted_list_builder_spec_from_expr(expr: &TypedExpr) -> Option<CountedListBuilderSpec<'_>> {
  let (f, args) = extract_inline_loop_call(expr)?;
  extract_counted_list_builder_spec(f, args)
}

#[allow(clippy::too_many_arguments)]
fn try_emit_counted_list_builder_js(
  f: &TypedFn,
  args: &[TypedExpr],
  unboxed_target: Option<super::UnboxedListKind>,
  target: StmtTarget<'_>,
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> bool {
  let Some(spec) = extract_counted_list_builder_spec(f, args) else {
    return false;
  };
  // Preserve `expr_int_abs_bound` on `start_expr` / simple pure check.
  let start_zero = is_safe_int_literal(spec.start_expr) == Some(0);
  if !start_zero && expr_int_abs_bound(spec.start_expr, ctx).is_none() {
    return false;
  }
  let pad = " ".repeat(indent);
  let start_js = emit_expr(spec.start_expr, ctx);
  let limit_js = emit_expr(spec.limit_expr, ctx);
  let cnt_tmp = ctx.fresh_tmp("cnt");
  let diff_expr = if start_zero {
    limit_js
  } else {
    format!("(({limit_js}) - ({start_js}))")
  };
  let raw_cnt = if spec.inclusive_end {
    format!("(Math.floor({diff_expr}) + 1)")
  } else {
    format!("Math.ceil({diff_expr})")
  };
  let _ = writeln!(
    out,
    "{pad}const {cnt_tmp} = ({diff_expr} >= 0 && Number.isFinite({diff_expr})) ? Math.max(0, {raw_cnt}) : 0;"
  );
  let arr_tmp = ctx.fresh_tmp("arr");

  let elem_invariant =
    super::nominal::is_simple_pure_expr(spec.elem_expr) && !super::linear_loop::expr_mentions_local(spec.elem_expr, spec.i_param);
  if let Some(ub) = unboxed_target {
    ctx.record_opt(super::JsOptFlag::UnboxedTypedArrayBacking);
    let ctor = ub.js_ctor();
    let _ = writeln!(out, "{pad}const {arr_tmp} = new {ctor}({cnt_tmp});");
    if elem_invariant {
      let is_zero_fill = matches!(&spec.elem_expr.kind, TypedExprKind::Literal(TypedLiteral::Number(v)) if *v == 0.0)
        || matches!(&spec.elem_expr.kind, TypedExprKind::Literal(TypedLiteral::Bool(false)));
      if !is_zero_fill {
        let val_js = emit_expr(spec.elem_expr, ctx);
        let fill_v = if ub == super::UnboxedListKind::BoolU8 {
          format!("(({val_js}) ? 1 : 0)")
        } else {
          val_js
        };
        let _ = writeln!(out, "{pad}{arr_tmp}.fill({fill_v});");
      }
    } else {
      let k_tmp = ctx.fresh_tmp("k");
      let prev_rename = ctx.local_renames.insert(
        (spec.i_param.sym.clone(), spec.i_param.idx),
        if start_zero {
          k_tmp.clone()
        } else {
          format!("(({start_js}) + {k_tmp})")
        },
      );
      let elem_js = emit_expr(spec.elem_expr, ctx);
      if let Some(pr) = prev_rename {
        ctx.local_renames.insert((spec.i_param.sym.clone(), spec.i_param.idx), pr);
      } else {
        ctx.local_renames.remove(&(spec.i_param.sym.clone(), spec.i_param.idx));
      }
      let store_js = if ub == super::UnboxedListKind::BoolU8 {
        format!("(({elem_js}) ? 1 : 0)")
      } else {
        elem_js
      };
      let _ = writeln!(
        out,
        "{pad}for (let {k_tmp} = 0; {k_tmp} < {cnt_tmp}; {k_tmp}++) {{ {arr_tmp}[{k_tmp}] = {store_js}; }}"
      );
    }
  } else if elem_invariant {
    let val_js = emit_expr(spec.elem_expr, ctx);
    let _ = writeln!(
      out,
      "{pad}const {arr_tmp} = {cnt_tmp} > 0 ? new Array({cnt_tmp}).fill({val_js}) : [];"
    );
  } else {
    let k_tmp = ctx.fresh_tmp("k");
    let _ = writeln!(out, "{pad}const {arr_tmp} = new Array({cnt_tmp});");
    let prev_rename = ctx.local_renames.insert(
      (spec.i_param.sym.clone(), spec.i_param.idx),
      if start_zero {
        k_tmp.clone()
      } else {
        format!("(({start_js}) + {k_tmp})")
      },
    );
    let elem_js = emit_expr(spec.elem_expr, ctx);
    if let Some(pr) = prev_rename {
      ctx.local_renames.insert((spec.i_param.sym.clone(), spec.i_param.idx), pr);
    } else {
      ctx.local_renames.remove(&(spec.i_param.sym.clone(), spec.i_param.idx));
    }
    let _ = writeln!(
      out,
      "{pad}for (let {k_tmp} = 0; {k_tmp} < {cnt_tmp}; {k_tmp}++) {{ {arr_tmp}[{k_tmp}] = {elem_js}; }}"
    );
  }
  if ctx.cow_return_mode && matches!(target, StmtTarget::Return) {
    let _ = writeln!(out, "{pad}$cowState.own = true;");
  }
  emit_leaf_to_target(&arr_tmp, target, indent, out);
  true
}

fn classify_unboxed_list_kind(ty: &Arc<CalcitTypeAnnotation>) -> Option<super::UnboxedListKind> {
  use calcit_core::calcit::{CalcitNumericRefinement as R, CalcitTypeAnnotation as T};
  let expanded = T::expand_schema_alias(ty);
  let T::List(elem_ty) = expanded.as_ref() else {
    return None;
  };
  match T::expand_schema_alias(elem_ty).as_ref() {
    T::Bool => Some(super::UnboxedListKind::BoolU8),
    T::Number | T::Numeric(R::Float64) => Some(super::UnboxedListKind::Float64),
    T::Numeric(R::Int32) => Some(super::UnboxedListKind::Int32),
    T::Numeric(R::UInt8) => Some(super::UnboxedListKind::UInt8),
    _ => None,
  }
}

/// Analyze whether a freshly allocated fixed-length homogeneous scalar `List` bound by `root`
/// never escapes `body`, never resizes, and is only accessed via closed read/linear-assoc ops.
/// Returns `(UnboxedListKind, all_family_local_keys)` when safe.
fn analyze_unboxed_list_family_for_let(
  root: &TypedParam,
  body: &[TypedExpr],
  ctx: &EmitContext<'_>,
) -> Option<(super::UnboxedListKind, Vec<LocalKey>)> {
  let kind = classify_unboxed_list_kind(&root.ty)?;
  let mut family: HashSet<LocalKey> = HashSet::new();
  family.insert((root.sym.clone(), root.idx));

  fn validate_expr(expr: &TypedExpr, family: &mut HashSet<LocalKey>, in_tail_return: bool) -> bool {
    // Check if `expr` is a closed read (`count`/`.len`/`.empty?` or `.unwrap-or (.get fam i) fb`).
    if let Some((xs, idx)) = super::fast_paths::extract_list_get_args(expr)
      && matches!(&xs.kind, TypedExprKind::Local { sym, idx: lidx } if family.contains(&(sym.clone(), *lidx)))
    {
      // Bare `.get` is only allowed inside `.unwrap-or`; handled by parent check below.
      let _ = idx;
      return false;
    }
    if let Some((opt, fb)) = match &expr.kind {
      TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "unwrap-or" && args.len() == 1 => {
        Some((receiver.as_ref(), &args[0]))
      }
      TypedExprKind::TraitCall {
        receiver, method, args, ..
      } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "unwrap-or" && args.len() == 1 => {
        Some((receiver.as_ref(), &args[0]))
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "option:unwrap-or" && args.len() == 2 => Some((&args[0], &args[1])),
      _ => None,
    } && let Some((xs, idx)) = super::fast_paths::extract_list_get_args(opt)
      && matches!(&xs.kind, TypedExprKind::Local { sym, idx: lidx } if family.contains(&(sym.clone(), *lidx)))
    {
      return validate_expr(idx, family, false) && validate_expr(fb, family, false);
    }

    match &expr.kind {
      TypedExprKind::Local { sym, idx } => {
        if family.contains(&(sym.clone(), *idx)) {
          // A family local may only appear bare as a loop-exit value (not function return!).
          !in_tail_return
        } else {
          true
        }
      }
      TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => true,
      TypedExprKind::CallMethod { receiver, method, args } => {
        if let TypedExprKind::Local { sym, idx } = &receiver.kind
          && family.contains(&(sym.clone(), *idx))
        {
          let m = method.as_ref();
          if matches!(m, "len" | "count" | "empty?") && args.is_empty() {
            return true;
          }
          if m == "get-or" && args.len() == 2 {
            return validate_expr(&args[0], family, false) && validate_expr(&args[1], family, false);
          }
          if m == "assoc" && args.len() == 2 {
            return !in_tail_return && validate_expr(&args[0], family, false) && validate_expr(&args[1], family, false);
          }
          return false;
        }
        validate_expr(receiver, family, false) && args.iter().all(|a| validate_expr(a, family, false))
      }
      TypedExprKind::TraitCall {
        trait_ref,
        receiver,
        method,
        args,
        ..
      } => {
        if let TypedExprKind::Local { sym, idx } = &receiver.kind
          && family.contains(&(sym.clone(), *idx))
        {
          let m = method.ref_str().trim_start_matches('.').trim_start_matches(':');
          if matches!(m, "len" | "count" | "empty?") && args.is_empty() {
            return validate_expr(trait_ref, family, false);
          }
          if m == "get-or" && args.len() == 2 {
            return validate_expr(trait_ref, family, false)
              && validate_expr(&args[0], family, false)
              && validate_expr(&args[1], family, false);
          }
          if m == "assoc" && args.len() == 2 {
            return !in_tail_return
              && validate_expr(trait_ref, family, false)
              && validate_expr(&args[0], family, false)
              && validate_expr(&args[1], family, false);
          }
          return false;
        }
        validate_expr(trait_ref, family, false)
          && validate_expr(receiver, family, false)
          && args.iter().all(|a| validate_expr(a, family, false))
      }
      TypedExprKind::CallProc { proc, args } => {
        if matches!(proc, CalcitProc::NativeListCount | CalcitProc::NativeListEmpty)
          && args.len() == 1
          && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
        {
          return true;
        }
        if *proc == CalcitProc::NativeListAssoc
          && args.len() == 3
          && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
        {
          return !in_tail_return && validate_expr(&args[1], family, false) && validate_expr(&args[2], family, false);
        }
        args.iter().all(|a| validate_expr(a, family, false))
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == CORE_NS
          && callee_def.as_ref() == "count"
          && args.len() == 1
          && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
        {
          return true;
        }
        if callee_ns.as_ref() == CORE_NS
          && callee_def.as_ref() == "list:get-or"
          && args.len() == 3
          && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
        {
          return validate_expr(&args[1], family, false) && validate_expr(&args[2], family, false);
        }
        // Any other direct call taking a family local escapes it -> reject.
        args.iter().all(|a| {
          !matches!(&a.kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
            && validate_expr(a, family, false)
        })
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        validate_expr(cond, family, false)
          && validate_expr(then_branch, family, in_tail_return)
          && validate_expr(else_branch, family, in_tail_return)
      }
      TypedExprKind::Do(xs) => {
        let Some((last, prefix)) = xs.split_last() else {
          return true;
        };
        prefix.iter().all(|e| validate_expr(e, family, false)) && validate_expr(last, family, in_tail_return)
      }
      TypedExprKind::Let { binding, init, body } => {
        let init_yields_family = match &init.kind {
          TypedExprKind::Local { sym, idx } => family.contains(&(sym.clone(), *idx)),
          _ => {
            if let Some((loop_fn, loop_args)) = extract_inline_loop_call(init) {
              loop_args.iter().enumerate().any(|(i, a)| {
                matches!(&a.kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
                  && loop_fn.params.get(i).is_some_and(|p| {
                    loop_fn.body.last().is_some_and(|t| {
                      // Loop exits with `p`
                      matches!(&t.kind, TypedExprKind::If { then_branch, .. } if super::linear_loop::is_local_param(then_branch, p))
                    })
                  })
              })
            } else {
              false
            }
          }
        };
        if !validate_expr(init, family, false) {
          return false;
        }
        if init_yields_family && binding.sym.as_ref() != "_" {
          family.insert((binding.sym.clone(), binding.idx));
        }
        let Some((last, prefix)) = body.split_last() else {
          return true;
        };
        prefix.iter().all(|e| validate_expr(e, family, false)) && validate_expr(last, family, in_tail_return)
      }
      TypedExprKind::Recur(args) => args.iter().all(|a| validate_expr(a, family, false)),
      TypedExprKind::CallDynamic { callee, args } => {
        if let Some((loop_fn, loop_args)) = extract_inline_loop_call(expr) {
          for (i, a) in loop_args.iter().enumerate() {
            if let TypedExprKind::Local { sym, idx } = &a.kind
              && family.contains(&(sym.clone(), *idx))
            {
              let Some(p) = loop_fn.params.get(i) else {
                return false;
              };
              if p.sym.as_ref() == "_" || exprs_mutate_local(&loop_fn.body, p) {
                return false;
              }
              family.insert((p.sym.clone(), p.idx));
            } else if !validate_expr(a, family, false) {
              return false;
            }
          }
          let Some((last, prefix)) = loop_fn.body.split_last() else {
            return true;
          };
          prefix.iter().all(|e| validate_expr(e, family, false)) && validate_expr(last, family, in_tail_return)
        } else {
          validate_expr(callee, family, false)
            && args.iter().all(|a| {
              !matches!(&a.kind, TypedExprKind::Local { sym, idx } if family.contains(&(sym.clone(), *idx)))
                && validate_expr(a, family, false)
            })
        }
      }
      TypedExprKind::Lambda(_)
      | TypedExprKind::StructConstruct { .. }
      | TypedExprKind::StructFieldUpdate { .. }
      | TypedExprKind::EnumConstruct { .. }
      | TypedExprKind::ListLiteral { .. }
      | TypedExprKind::TupleLiteral { .. }
      | TypedExprKind::MapLiteral { .. }
      | TypedExprKind::SetLiteral { .. }
      | TypedExprKind::ResetRef { .. }
      | TypedExprKind::JsHostBoundary(_) => {
        // Reject if any family local is referenced inside escaping constructs/closures.
        !family.iter().any(|(sym, idx)| {
          super::linear_loop::expr_mentions_local(
            expr,
            &TypedParam {
              sym: sym.clone(),
              idx: *idx,
              ty: root_dummy_ty(),
            },
          )
        })
      }
      _ => true,
    }
  }

  fn root_dummy_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Never)
  }

  let _ = ctx;
  let (last, prefix) = body.split_last()?;
  let ok = prefix.iter().all(|e| validate_expr(e, &mut family, false)) && validate_expr(last, &mut family, true);
  if ok { Some((kind, family.into_iter().collect())) } else { None }
}
