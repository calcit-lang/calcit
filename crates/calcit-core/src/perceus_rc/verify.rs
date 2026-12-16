//! Static ownership and `RefSafe` acyclicity verifier for [`PerceusProgram`].

use std::collections::{BTreeMap, BTreeSet};

use crate::calcit::{CalcitProc, CalcitTypeAnnotation};

use super::ir::{
  ParamOwnership, PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusLocal, PerceusMatchPattern, PerceusParam,
  PerceusProgram, ReuseAllocKind, ReuseToken, proc_arg_supports_borrow,
};
use super::ownership::{classify_ownership, ref_payload_cycle_violation};

/// Verification failure reported by [`verify_perceus_program`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PerceusVerifyError {
  pub owner: String,
  pub message: String,
}

impl std::fmt::Display for PerceusVerifyError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}: {}", self.owner, self.message)
  }
}

/// Statically verify ownership invariants across an entire [`PerceusProgram`]:
/// - No use-after-drop / use-after-move
/// - No double-drop
/// - No leaked heap-managed locals or reuse tokens
/// - No `Dup`/`Drop`/`DropReuse` targeting `UnboxedScalar` values
/// - Balanced ownership across all `If` and `Match` branches
pub fn verify_perceus_program(program: &PerceusProgram) -> Result<(), Vec<PerceusVerifyError>> {
  let mut errors = Vec::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      let owner = format!("{ns}/{name}");
      verify_ref_safe_in_annotation(&owner, def.schema.as_ref(), Some(program), &mut errors);
      match &def.kind {
        PerceusDefKind::Function(func) => {
          verify_ref_safe_in_fn(&owner, func, Some(program), &mut errors);
          verify_perceus_fn_in_program(&owner, func, &[], Some(program), &mut errors);
        }
        PerceusDefKind::GlobalRef { init, value_ty } => {
          if let Some(reason) = ref_payload_cycle_violation(value_ty.as_ref(), Some(program)) {
            errors.push(PerceusVerifyError {
              owner: owner.clone(),
              message: format!("RefSafe violation on `defref` payload `{}`: {reason}", value_ty.to_brief_string()),
            });
          }
          verify_ref_safe_in_expr(&owner, init, Some(program), &mut errors);
          verify_standalone_expr(&owner, init, Some(program), &mut errors);
        }
        PerceusDefKind::ImplDef(impl_def) => {
          for (method_tag, expr) in &impl_def.methods {
            let method_owner = format!("{owner}.{}", method_tag.ref_str());
            verify_ref_safe_in_expr(&method_owner, expr, Some(program), &mut errors);
            verify_standalone_expr(&method_owner, expr, Some(program), &mut errors);
          }
        }
        PerceusDefKind::Const(expr) => {
          verify_ref_safe_in_expr(&owner, expr, Some(program), &mut errors);
          verify_standalone_expr(&owner, expr, Some(program), &mut errors);
        }
        PerceusDefKind::StructDef(struct_def) => {
          if struct_def.generics.is_empty() {
            for field_ty in struct_def.field_types.iter() {
              verify_ref_safe_in_annotation(&owner, field_ty.as_ref(), Some(program), &mut errors);
            }
          }
        }
        PerceusDefKind::EnumDef(enum_def) => {
          if enum_def.generics().is_empty() {
            for variant in enum_def.variants() {
              for pt in variant.payload_types() {
                verify_ref_safe_in_annotation(&owner, pt.as_ref(), Some(program), &mut errors);
              }
            }
          }
        }
        PerceusDefKind::TraitDef(_) => {}
      }
    }
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}

fn push_unique_error(errors: &mut Vec<PerceusVerifyError>, owner: &str, message: String) {
  if !errors.iter().any(|e| e.owner == owner && e.message == message) {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message,
    });
  }
}

fn verify_ref_safe_in_annotation(
  owner: &str,
  ty: &CalcitTypeAnnotation,
  program_ctx: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  ty.walk_components(&mut |component| {
    if let CalcitTypeAnnotation::Ref(inner, _) = component {
      if let Some(reason) = ref_payload_cycle_violation(inner.as_ref(), program_ctx) {
        let msg = format!("RefSafe violation on `Ref<{}>`: {reason}", inner.to_brief_string());
        push_unique_error(errors, owner, msg);
      }
      false
    } else {
      true
    }
  });
}

fn verify_ref_safe_in_fn(owner: &str, func: &PerceusFn, program_ctx: Option<&PerceusProgram>, errors: &mut Vec<PerceusVerifyError>) {
  for param in func.params.iter().chain(func.rest_param.iter()) {
    verify_ref_safe_in_annotation(owner, param.ty.as_ref(), program_ctx, errors);
  }
  verify_ref_safe_in_annotation(owner, func.return_ty.as_ref(), program_ctx, errors);
  for expr in &func.body {
    verify_ref_safe_in_expr(owner, expr, program_ctx, errors);
  }
}

fn verify_ref_safe_in_expr(
  owner: &str,
  expr: &PerceusExpr,
  program_ctx: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  verify_ref_safe_in_annotation(owner, expr.ty.as_ref(), program_ctx, errors);
  match &expr.kind {
    PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
      verify_ref_safe_in_annotation(owner, ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, body, program_ctx, errors);
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          verify_ref_safe_in_expr(owner, &u.value, program_ctx, errors);
        }
      }
      ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          verify_ref_safe_in_expr(owner, v, program_ctx, errors);
        }
      }
      ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          verify_ref_safe_in_expr(owner, p, program_ctx, errors);
        }
      }
    },
    PerceusExprKind::Let { binding, init, body } => {
      verify_ref_safe_in_annotation(owner, binding.ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, init, program_ctx, errors);
      for item in body {
        verify_ref_safe_in_expr(owner, item, program_ctx, errors);
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      verify_ref_safe_in_expr(owner, cond, program_ctx, errors);
      verify_ref_safe_in_expr(owner, then_branch, program_ctx, errors);
      verify_ref_safe_in_expr(owner, else_branch, program_ctx, errors);
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        verify_ref_safe_in_expr(owner, x, program_ctx, errors);
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      if *proc == CalcitProc::Ref
        && let Some(arg) = args.first()
        && let Some(reason) = ref_payload_cycle_violation(arg.ty.as_ref(), program_ctx)
      {
        let msg = format!("RefSafe violation on `(ref ...)` payload `{}`: {reason}", arg.ty.to_brief_string());
        push_unique_error(errors, owner, msg);
      }
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      verify_ref_safe_in_expr(owner, callee, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      verify_ref_safe_in_expr(owner, receiver, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      verify_ref_safe_in_expr(owner, trait_ref, program_ctx, errors);
      verify_ref_safe_in_expr(owner, receiver, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        verify_ref_safe_in_expr(owner, v, program_ctx, errors);
      }
    }
    PerceusExprKind::StructFieldGet { target, .. }
    | PerceusExprKind::DynBox { value: target, .. }
    | PerceusExprKind::AnyBox { value: target, .. } => {
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
    }
    PerceusExprKind::AnyDowncast { boxed, target_ty, .. } => {
      verify_ref_safe_in_annotation(owner, target_ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, boxed, program_ctx, errors);
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
      for u in updates {
        verify_ref_safe_in_expr(owner, &u.value, program_ctx, errors);
      }
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        verify_ref_safe_in_expr(owner, p, program_ctx, errors);
      }
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      verify_ref_safe_in_expr(owner, scrutinee, program_ctx, errors);
      for arm in arms {
        if let PerceusMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            verify_ref_safe_in_annotation(owner, b.ty.as_ref(), program_ctx, errors);
          }
        }
        verify_ref_safe_in_expr(owner, &arm.body, program_ctx, errors);
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        verify_ref_safe_in_expr(owner, k, program_ctx, errors);
        verify_ref_safe_in_expr(owner, v, program_ctx, errors);
      }
    }
    PerceusExprKind::Lambda { captures, func } => {
      for c in captures {
        verify_ref_safe_in_annotation(owner, c.ty.as_ref(), program_ctx, errors);
      }
      let lambda_owner = format!("{owner}::<lambda>");
      verify_ref_safe_in_fn(&lambda_owner, func, program_ctx, errors);
    }
    PerceusExprKind::ResetRef { target, value } => {
      if let Some(reason) = ref_payload_cycle_violation(value.ty.as_ref(), program_ctx) {
        let msg = format!("RefSafe violation on `reset!` value `{}`: {reason}", value.ty.to_brief_string());
        push_unique_error(errors, owner, msg);
      }
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
      verify_ref_safe_in_expr(owner, value, program_ctx, errors);
    }
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => {}
  }
}

#[derive(Clone, Copy)]
struct VerifyCtx<'a> {
  program: Option<&'a PerceusProgram>,
  current_fn_param_ownerships: &'a [ParamOwnership],
}

fn reject_borrowed_expr(owner: &str, site: &str, expr: &PerceusExpr, errors: &mut Vec<PerceusVerifyError>) {
  if expr.borrowed {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("illegal borrowed expression in owned position ({site})"),
    });
  }
}

fn verify_standalone_expr(owner: &str, expr: &PerceusExpr, program: Option<&PerceusProgram>, errors: &mut Vec<PerceusVerifyError>) {
  let ctx = VerifyCtx {
    program,
    current_fn_param_ownerships: &[],
  };
  let state = VerifyState::default();
  reject_borrowed_expr(owner, "top-level expression", expr, errors);
  if let VerifyOutcome::Normal(end_state) = verify_expr(owner, expr, state, ctx, errors) {
    check_state_drained(owner, "top-level expression exit", &end_state, errors);
  }
}

/// Verify a single [`PerceusFn`] (optionally with captured outer locals).
pub fn verify_perceus_fn(owner: &str, func: &PerceusFn, captures: &[PerceusParam], errors: &mut Vec<PerceusVerifyError>) {
  verify_perceus_fn_in_program(owner, func, captures, None, errors);
}

fn verify_perceus_fn_in_program(
  owner: &str,
  func: &PerceusFn,
  captures: &[PerceusParam],
  program: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  if func.body.is_empty() {
    return;
  }
  let mut state = VerifyState::default();
  let param_ownerships: Vec<ParamOwnership> = func.params.iter().map(|p| p.param_ownership).collect();
  for param in &func.params {
    if param.param_ownership.is_borrowed() {
      if !param.ownership.is_heap_managed() {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!(
            "UnboxedScalar parameter `{}` (idx {}) cannot be marked Borrowed",
            param.sym, param.idx
          ),
        });
      } else {
        state.borrowed_params.insert(param.local());
      }
    } else if param.ownership.is_heap_managed() {
      state.owned.insert(param.local(), 1);
    }
  }
  for param in func.rest_param.iter().chain(captures.iter()) {
    if param.param_ownership.is_borrowed() {
      errors.push(PerceusVerifyError {
        owner: owner.to_owned(),
        message: format!(
          "rest parameter or capture `{}` (idx {}) cannot be marked Borrowed",
          param.sym, param.idx
        ),
      });
    }
    if param.ownership.is_heap_managed() {
      state.owned.insert(param.local(), 1);
    }
  }
  if let Some(last) = func.body.last() {
    reject_borrowed_expr(owner, "function return", last, errors);
  }
  let ctx = VerifyCtx {
    program,
    current_fn_param_ownerships: &param_ownerships,
  };
  if let VerifyOutcome::Normal(end_state) = verify_sequence(owner, &func.body, state, ctx, errors) {
    check_state_drained(owner, "function exit", &end_state, errors);
  }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct VerifyState {
  /// Owned reference counts for currently-in-scope `HeapManaged` locals.
  owned: BTreeMap<PerceusLocal, usize>,
  /// Currently-in-scope `HeapManaged` borrowed parameters (`+0`, owned by caller).
  borrowed_params: BTreeSet<PerceusLocal>,
  /// Currently active `ReuseToken`s awaiting a matching `ReuseAlloc`.
  active_tokens: BTreeSet<ReuseToken>,
}

#[derive(Clone, Debug)]
enum VerifyOutcome {
  Normal(VerifyState),
  Diverged,
}

fn check_state_drained(owner: &str, site: &str, state: &VerifyState, errors: &mut Vec<PerceusVerifyError>) {
  for (local, &count) in &state.owned {
    if count > 0 {
      errors.push(PerceusVerifyError {
        owner: owner.to_owned(),
        message: format!(
          "leaked heap-managed local `{}` (idx {}) at {site} with remaining refcount {count}",
          local.sym, local.idx
        ),
      });
    }
  }
  for token in &state.active_tokens {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("leaked ReuseToken({}) at {site}", token.0),
    });
  }
}

fn verify_sequence(
  owner: &str,
  exprs: &[PerceusExpr],
  mut state: VerifyState,
  ctx: VerifyCtx<'_>,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  for expr in exprs {
    match verify_expr(owner, expr, state, ctx, errors) {
      VerifyOutcome::Normal(next) => state = next,
      VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
    }
  }
  VerifyOutcome::Normal(state)
}

#[derive(Clone, Copy)]
enum RcOpKind {
  Dup,
  Drop,
  DropReuse,
}

fn verify_rc_op(
  owner: &str,
  kind: RcOpKind,
  local: &PerceusLocal,
  ty: &CalcitTypeAnnotation,
  state: &mut VerifyState,
  errors: &mut Vec<PerceusVerifyError>,
) {
  let (op_name, unowned_prefix, delta) = match kind {
    RcOpKind::Dup => ("Dup", "Dup on dropped/unowned local", 1isize),
    RcOpKind::Drop => ("Drop", "double Drop or Drop on unowned local", -1isize),
    RcOpKind::DropReuse => ("DropReuse", "DropReuse on dropped/unowned local", -1isize),
  };
  if classify_ownership(ty).is_scalar() {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("illegal {op_name} on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
    });
  } else if state.borrowed_params.contains(local) {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("illegal {op_name} on borrowed parameter `{}` (idx {})", local.sym, local.idx),
    });
  } else {
    let count = state.owned.get(local).copied().unwrap_or(0);
    if count == 0 {
      errors.push(PerceusVerifyError {
        owner: owner.to_owned(),
        message: format!("{unowned_prefix} `{}` (idx {})", local.sym, local.idx),
      });
    } else {
      let updated = if delta >= 0 {
        count + delta as usize
      } else {
        count - (-delta) as usize
      };
      state.owned.insert(local.clone(), updated);
    }
  }
}

fn verify_expr(
  owner: &str,
  expr: &PerceusExpr,
  mut state: VerifyState,
  ctx: VerifyCtx<'_>,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  match &expr.kind {
    PerceusExprKind::Dup { local, ty, body } => {
      verify_rc_op(owner, RcOpKind::Dup, local, ty.as_ref(), &mut state, errors);
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::Drop { local, ty, body } => {
      verify_rc_op(owner, RcOpKind::Drop, local, ty.as_ref(), &mut state, errors);
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::DropReuse { local, ty, token, body } => {
      verify_rc_op(owner, RcOpKind::DropReuse, local, ty.as_ref(), &mut state, errors);
      if !state.active_tokens.insert(*token) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("duplicate ReuseToken({}) introduced by DropReuse", token.0),
        });
      }
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::ReuseAlloc { token, kind, .. } => {
      let next_state = match kind {
        ReuseAllocKind::StructUpdate { updates } => {
          let mut cur = state;
          for u in updates {
            reject_borrowed_expr(owner, "ReuseAlloc::StructUpdate", &u.value, errors);
            match verify_expr(owner, &u.value, cur, ctx, errors) {
              VerifyOutcome::Normal(s) => cur = s,
              VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
            }
          }
          cur
        }
        ReuseAllocKind::StructConstruct { fields, .. } => {
          let mut cur = state;
          for (_, v) in fields {
            reject_borrowed_expr(owner, "ReuseAlloc::StructConstruct", v, errors);
            match verify_expr(owner, v, cur, ctx, errors) {
              VerifyOutcome::Normal(s) => cur = s,
              VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
            }
          }
          cur
        }
        ReuseAllocKind::EnumConstruct { payloads, .. } => {
          for p in payloads {
            reject_borrowed_expr(owner, "ReuseAlloc::EnumConstruct", p, errors);
          }
          match verify_sequence(owner, payloads, state, ctx, errors) {
            VerifyOutcome::Normal(s) => s,
            VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
          }
        }
      };
      let mut final_state = next_state;
      if !final_state.active_tokens.remove(token) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("ReuseAlloc consumed inactive or unknown ReuseToken({})", token.0),
        });
      }
      VerifyOutcome::Normal(final_state)
    }

    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if expr.borrowed {
        if !expr.ownership.is_heap_managed() {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("borrowed flag set on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
          if !is_alive {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("borrowed use of dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
            });
          }
        }
      } else if expr.ownership.is_heap_managed() {
        if state.borrowed_params.contains(&local) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("consuming use of borrowed parameter `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          let count = state.owned.get(&local).copied().unwrap_or(0);
          if count == 0 {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("use-after-drop/move of heap local `{}` (idx {})", local.sym, local.idx),
            });
          } else {
            state.owned.insert(local, count - 1);
          }
        }
      }
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::Let { binding, init, body } => {
      reject_borrowed_expr(owner, "Let init", init, errors);
      let mut after_init = match verify_expr(owner, init, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let local = binding.local();
      let saved_outer = after_init.owned.remove(&local);
      let saved_borrowed = after_init.borrowed_params.remove(&local);
      if binding.ownership.is_heap_managed() {
        after_init.owned.insert(local.clone(), 1);
      }

      match verify_sequence(owner, body, after_init, ctx, errors) {
        VerifyOutcome::Diverged => VerifyOutcome::Diverged,
        VerifyOutcome::Normal(mut after_body) => {
          if binding.ownership.is_heap_managed() {
            let rem = after_body.owned.remove(&local).unwrap_or(0);
            if rem > 0 {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!(
                  "leaked let-bound heap local `{}` (idx {}) with remaining refcount {rem}",
                  local.sym, local.idx
                ),
              });
            }
          }
          if let Some(outer_count) = saved_outer {
            after_body.owned.insert(local.clone(), outer_count);
          }
          if saved_borrowed {
            after_body.borrowed_params.insert(local);
          }
          VerifyOutcome::Normal(after_body)
        }
      }
    }

    PerceusExprKind::Do(items) => verify_sequence(owner, items, state, ctx, errors),

    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let after_cond = match verify_expr(owner, cond, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let then_out = verify_expr(owner, then_branch, after_cond.clone(), ctx, errors);
      let else_out = verify_expr(owner, else_branch, after_cond, ctx, errors);
      join_branch_outcomes(owner, "if branches", then_out, else_out, errors)
    }

    PerceusExprKind::Recur(args) => {
      if !ctx.current_fn_param_ownerships.is_empty() && ctx.current_fn_param_ownerships.len() == args.len() {
        for (i, arg) in args.iter().enumerate() {
          let expected_borrowed = ctx.current_fn_param_ownerships[i].is_borrowed();
          if arg.borrowed != expected_borrowed {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!(
                "Recur argument {i} borrow mismatch: expected borrowed={expected_borrowed}, got {}",
                arg.borrowed
              ),
            });
          }
          if expected_borrowed {
            let valid_borrow_local = matches!(
              &arg.kind,
              PerceusExprKind::Local { sym, idx } if state.borrowed_params.contains(&PerceusLocal::new(sym.clone(), *idx))
            );
            if !valid_borrow_local {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!("Recur argument {i} for Borrowed slot must be an unshadowed Borrowed parameter"),
              });
            }
          }
        }
      }
      let after_args = match verify_sequence(owner, args, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      check_state_drained(owner, "recur tail jump", &after_args, errors);
      VerifyOutcome::Diverged
    }

    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if let Some(program) = ctx.program
        && let Some(module) = program.modules.get(callee_ns)
        && let Some(def) = module.defs.get(callee_def)
        && let PerceusDefKind::Function(callee_fn) = &def.kind
        && callee_fn.params.len() == args.len()
      {
        for (i, arg) in args.iter().enumerate() {
          let expected_borrowed = callee_fn.params[i].param_ownership.is_borrowed();
          if arg.borrowed != expected_borrowed {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!(
                "CallDirect `{callee_ns}/{callee_def}` argument {i} borrow mismatch: expected borrowed={expected_borrowed}, got {}",
                arg.borrowed
              ),
            });
          }
        }
      } else {
        for arg in args {
          reject_borrowed_expr(owner, "CallDirect", arg, errors);
        }
      }
      verify_sequence(owner, args, state, ctx, errors)
    }

    PerceusExprKind::CallProc { proc, args } => {
      for (i, arg) in args.iter().enumerate() {
        if arg.borrowed && !proc_arg_supports_borrow(*proc, i, args.len()) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("CallProc `{proc:?}` argument {i} does not support borrowed convention"),
          });
        }
      }
      verify_sequence(owner, args, state, ctx, errors)
    }

    PerceusExprKind::CallDynamic { callee, args } => {
      reject_borrowed_expr(owner, "CallDynamic callee", callee, errors);
      for arg in args {
        reject_borrowed_expr(owner, "CallDynamic arg", arg, errors);
      }
      let after_callee = match verify_expr(owner, callee, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, after_callee, ctx, errors)
    }

    PerceusExprKind::CallMethod { receiver, args, .. } => {
      reject_borrowed_expr(owner, "CallMethod receiver", receiver, errors);
      for arg in args {
        reject_borrowed_expr(owner, "CallMethod arg", arg, errors);
      }
      let after_recv = match verify_expr(owner, receiver, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, after_recv, ctx, errors)
    }

    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      reject_borrowed_expr(owner, "TraitCall receiver", receiver, errors);
      for arg in args {
        reject_borrowed_expr(owner, "TraitCall arg", arg, errors);
      }
      let s1 = match verify_expr(owner, trait_ref, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let s2 = match verify_expr(owner, receiver, s1, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, s2, ctx, errors)
    }

    PerceusExprKind::StructConstruct { fields, .. } => {
      let mut cur = state;
      for (_, val) in fields {
        reject_borrowed_expr(owner, "StructConstruct field", val, errors);
        match verify_expr(owner, val, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => cur = s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::StructFieldGet { target, .. } => {
      // Field projection on a `HeapManaged` local is a read-only borrow.
      if let PerceusExprKind::Local { sym, idx } = &target.kind
        && target.ownership.is_heap_managed()
      {
        let local = PerceusLocal::new(sym.clone(), *idx);
        let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
        if !is_alive {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!(
              "StructFieldGet borrow on dropped/unowned heap local `{}` (idx {})",
              local.sym, local.idx
            ),
          });
        }
        VerifyOutcome::Normal(state)
      } else {
        verify_expr(owner, target, state, ctx, errors)
      }
    }

    PerceusExprKind::StructFieldUpdate { target, updates } => {
      reject_borrowed_expr(owner, "StructFieldUpdate target", target, errors);
      let mut cur = match verify_expr(owner, target, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      for upd in updates {
        reject_borrowed_expr(owner, "StructFieldUpdate value", &upd.value, errors);
        match verify_expr(owner, &upd.value, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => cur = s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        reject_borrowed_expr(owner, "EnumConstruct payload", p, errors);
      }
      verify_sequence(owner, payloads, state, ctx, errors)
    }

    PerceusExprKind::Match { scrutinee, arms, .. } => {
      let after_scrut = if let PerceusExprKind::Local { sym, idx } = &scrutinee.kind
        && scrutinee.ownership.is_heap_managed()
      {
        let local = PerceusLocal::new(sym.clone(), *idx);
        let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
        if !is_alive {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("Match on dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
          });
        }
        state
      } else {
        match verify_expr(owner, scrutinee, state, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      };

      let mut joined: Option<VerifyOutcome> = None;
      for arm in arms {
        let mut arm_state = after_scrut.clone();
        let mut saved_outer: Vec<(PerceusLocal, Option<usize>, bool)> = Vec::new();
        let bound_params: &[PerceusParam] = match &arm.pattern {
          PerceusMatchPattern::Variant { bindings, .. } => bindings,
          PerceusMatchPattern::Wildcard => &[],
        };
        for b in bound_params {
          let local = b.local();
          let prev = arm_state.owned.remove(&local);
          let prev_borrowed = arm_state.borrowed_params.remove(&local);
          saved_outer.push((local.clone(), prev, prev_borrowed));
          if b.ownership.is_heap_managed() {
            arm_state.owned.insert(local, 1);
          }
        }

        let arm_out = match verify_expr(owner, &arm.body, arm_state, ctx, errors) {
          VerifyOutcome::Diverged => VerifyOutcome::Diverged,
          VerifyOutcome::Normal(mut end) => {
            for b in bound_params {
              if b.ownership.is_heap_managed() {
                let local = b.local();
                let rem = end.owned.remove(&local).unwrap_or(0);
                if rem > 0 {
                  errors.push(PerceusVerifyError {
                    owner: owner.to_owned(),
                    message: format!(
                      "leaked match binding `{}` (idx {}) with remaining refcount {rem}",
                      local.sym, local.idx
                    ),
                  });
                }
              }
            }
            for (local, prev, prev_borrowed) in saved_outer.into_iter().rev() {
              if let Some(count) = prev {
                end.owned.insert(local.clone(), count);
              }
              if prev_borrowed {
                end.borrowed_params.insert(local);
              }
            }
            VerifyOutcome::Normal(end)
          }
        };

        joined = Some(match joined {
          None => arm_out,
          Some(prev) => join_branch_outcomes(owner, "match arms", prev, arm_out, errors),
        });
      }

      joined.unwrap_or(VerifyOutcome::Normal(after_scrut))
    }

    PerceusExprKind::ListLiteral { elements, .. } | PerceusExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        reject_borrowed_expr(owner, "collection literal element", elem, errors);
      }
      verify_sequence(owner, elements, state, ctx, errors)
    }

    PerceusExprKind::MapLiteral { entries, .. } => {
      let mut cur = state;
      for (k, v) in entries {
        reject_borrowed_expr(owner, "MapLiteral key", k, errors);
        reject_borrowed_expr(owner, "MapLiteral value", v, errors);
        cur = match verify_expr(owner, k, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        };
        cur = match verify_expr(owner, v, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        };
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => {
      reject_borrowed_expr(owner, "box operand", value, errors);
      verify_expr(owner, value, state, ctx, errors)
    }

    PerceusExprKind::AnyDowncast { boxed, .. } => {
      reject_borrowed_expr(owner, "AnyDowncast operand", boxed, errors);
      verify_expr(owner, boxed, state, ctx, errors)
    }

    PerceusExprKind::Lambda { captures, func } => {
      // Closure creation consumes one owned reference per heap-managed capture.
      for cap in captures {
        if cap.ownership.is_heap_managed() {
          let local = cap.local();
          if state.borrowed_params.contains(&local) {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("closure cannot capture borrowed parameter `{}` (idx {})", local.sym, local.idx),
            });
          } else {
            let count = state.owned.get(&local).copied().unwrap_or(0);
            if count == 0 {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!("closure capture of dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
              });
            } else {
              state.owned.insert(local, count - 1);
            }
          }
        }
      }
      let lambda_owner = format!("{owner}::<lambda>");
      verify_perceus_fn_in_program(&lambda_owner, func, captures, ctx.program, errors);
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::ResetRef { target, value } => {
      reject_borrowed_expr(owner, "ResetRef target", target, errors);
      reject_borrowed_expr(owner, "ResetRef value", value, errors);
      let s1 = match verify_expr(owner, target, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_expr(owner, value, s1, ctx, errors)
    }
  }
}

fn join_branch_outcomes(
  owner: &str,
  label: &str,
  a: VerifyOutcome,
  b: VerifyOutcome,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  match (a, b) {
    (VerifyOutcome::Diverged, other) | (other, VerifyOutcome::Diverged) => other,
    (VerifyOutcome::Normal(sa), VerifyOutcome::Normal(sb)) => {
      let mut all_locals: BTreeSet<PerceusLocal> = sa.owned.keys().cloned().collect();
      all_locals.extend(sb.owned.keys().cloned());
      for local in all_locals {
        let ca = sa.owned.get(&local).copied().unwrap_or(0);
        let cb = sb.owned.get(&local).copied().unwrap_or(0);
        if ca != cb {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!(
              "unbalanced ownership across {label} for local `{}` (idx {}): {ca} vs {cb}",
              local.sym, local.idx
            ),
          });
        }
      }
      if sa.active_tokens != sb.active_tokens {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!(
            "unbalanced ReuseTokens across {label}: {:?} vs {:?}",
            sa.active_tokens, sb.active_tokens
          ),
        });
      }
      VerifyOutcome::Normal(sa)
    }
  }
}
