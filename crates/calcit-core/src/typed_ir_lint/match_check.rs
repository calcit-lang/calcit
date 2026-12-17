//! Pattern matching (`match`) verification: enum/option/union/primitive/list
//! pattern typing, payload binding, and exhaustiveness checks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CalcitEnumDef, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedMatchArm, TypedMatchPattern};

use super::defs::{FnVerifyCtx, LocalScope};
use super::env::def_owner_ns;
use super::expr::{check_recorded_index, finish_annotated, qualify_and_subst, verify_expr};
use super::narrowing::{bind_fresh_local, join_branches_with_decode_fallback};
use super::subtype::{contains_dynamic_type, same_enum_identity};
use super::{CoreLintError, CoreLintReport};

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_match_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scrutinee: &TypedExpr,
  explicit_enum_def: Option<&Arc<CalcitEnumDef>>,
  arms: &[TypedMatchArm],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (env, ns) = (ctx.env, ctx.ns);
  let scrut_ty = verify_expr(ctx, scrutinee, scope, report, errors)?;
  if matches!(env.unfold_type_alias(&scrut_ty, ns).as_ref(), CalcitTypeAnnotation::Never) {
    for arm in arms {
      let mut arm_scope = scope.clone();
      if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
        for b in bindings {
          arm_scope.insert((b.sym.clone(), b.idx), b.ty.clone());
        }
      }
      let _ = verify_expr(ctx, &arm.body, &arm_scope, report, errors);
    }
    return Some(Arc::new(CalcitTypeAnnotation::Never));
  }

  let unfolded_scrut = env.unfold_type_alias(&scrut_ty, ns);
  let is_open_enum = unfolded_scrut.is_any_enum_family()
    || matches!(
      unfolded_scrut.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if args.is_empty() && matches!(name.as_ref(), "calcit.core/AnonymousEnum" | "AnonymousEnum")
    );
  let Some((resolved_enum, enum_type_args)) = env.resolve_enum(&scrut_ty, ns).or_else(|| {
    is_open_enum.then(|| {
      let anon = env
        .lookup_enum_by_name("calcit.core/AnonymousEnum", ns)
        .unwrap_or_else(crate::calcit::internal_anonymous_enum_def);
      (anon, vec![])
    })
  }) else {
    ctx.match_err(
      errors,
      format!(
        "`match` scrutinee must synthesize a nominal enum type, got `{}`",
        scrut_ty.to_brief_string()
      ),
    );
    return None;
  };

  if let Some(explicit_def) = explicit_enum_def
    && !same_enum_identity(explicit_def, &resolved_enum)
    && !(CalcitTypeAnnotation::is_anonymous_enum_def(explicit_def) && CalcitTypeAnnotation::is_anonymous_enum_def(&resolved_enum))
  {
    ctx.match_err(
      errors,
      format!(
        "`match` carries enum_def `{}`, which disagrees with scrutinee enum `{}`",
        explicit_def.name(),
        resolved_enum.name()
      ),
    );
  }
  if arms.is_empty() {
    ctx.match_err(errors, format!("`match` on enum `{}` has zero arms", resolved_enum.name()));
    return None;
  }

  let generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
    resolved_enum.generics().iter().cloned().zip(enum_type_args).collect();
  let is_open_adhoc = CalcitTypeAnnotation::is_anonymous_enum_def(&resolved_enum);
  let enum_owner_ns = def_owner_ns(resolved_enum.definition_ref().map(AsRef::as_ref));
  let (mut covered_variants, mut covered_open) = (HashSet::<EdnTag>::new(), HashSet::<(EdnTag, usize)>::new());
  let (mut has_wildcard, mut joined_arm_ty) = (false, None::<Arc<CalcitTypeAnnotation>>);

  for (arm_idx, arm) in arms.iter().enumerate() {
    let mut arm_scope = scope.clone();
    match &arm.pattern {
      TypedMatchPattern::Wildcard => has_wildcard = true,
      TypedMatchPattern::Variant {
        tag,
        variant_index,
        bindings,
      } => {
        let known_idx = resolved_enum.variants().iter().position(|v| v.tag == *tag);
        let closed_payloads = if let Some(expected_idx) = known_idx.filter(|_| !is_open_adhoc) {
          check_recorded_index(
            ctx,
            super::CoreLintErrorKind::InvalidMatch,
            &format!("`match` arm #{arm_idx} variant `:{tag}` on `{}`", resolved_enum.name()),
            expected_idx,
            *variant_index,
            errors,
          );
          if !covered_variants.insert(tag.clone()) {
            ctx.match_err(
              errors,
              format!("duplicate `match` arm for variant `:{tag}` on enum `{}`", resolved_enum.name()),
            );
          }
          let var_def = &resolved_enum.variants()[expected_idx];
          if bindings.len() != var_def.arity() {
            ctx.match_err(
              errors,
              format!(
                "`match` arm `:{tag}` binds {} variable(s), but variant on `{}` carries {} payload(s)",
                bindings.len(),
                resolved_enum.name(),
                var_def.arity()
              ),
            );
          }
          Some(var_def.payload_types())
        } else if is_open_adhoc {
          if !covered_open.insert((tag.clone(), bindings.len())) {
            ctx.match_err(
              errors,
              format!(
                "duplicate `match` arm for variant `:{tag}` (arity {}) on enum `{}`",
                bindings.len(),
                resolved_enum.name()
              ),
            );
          }
          if known_idx.is_some_and(|k| resolved_enum.variants()[k].payload_types().len() == bindings.len()) {
            covered_variants.insert(tag.clone());
          }
          None
        } else {
          ctx.match_err(
            errors,
            format!(
              "`match` arm #{arm_idx} references unknown variant `:{tag}` on enum `{}`",
              resolved_enum.name()
            ),
          );
          continue;
        };

        for (b_idx, binding) in bindings.iter().enumerate() {
          if contains_dynamic_type(&binding.ty) {
            ctx.check_no_dynamic(
              errors,
              &binding.ty,
              ctx.allow_decode_dyn,
              &format!("`match` arm `:{tag}` binding `{}`", binding.sym),
            );
          } else if let Some(raw_pt) = closed_payloads.and_then(|ps| ps.get(b_idx)) {
            let expected_ty = qualify_and_subst(env, enum_owner_ns, raw_pt, &generic_bindings);
            if !matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Never) && !env.types_equivalent(&binding.ty, &expected_ty, ns) {
              ctx.match_err(
                errors,
                format!(
                  "`match` arm `:{tag}` binding `{}` (#{b_idx}) has type `{}`, expected payload type `{}`",
                  binding.sym,
                  binding.ty.to_brief_string(),
                  expected_ty.to_brief_string()
                ),
              );
            }
          }
          bind_fresh_local(&mut arm_scope, &binding.sym, binding.idx, binding.ty.clone());
        }
      }
    }

    if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
      joined_arm_ty = Some(match joined_arm_ty {
        None => arm_ty,
        Some(prev) => match join_branches_with_decode_fallback(ctx, &expr.ty, &prev, &arm_ty) {
          Some(next) => next,
          None => {
            ctx.type_err(
              errors,
              format!(
                "incompatible `match` arm types: previous arms synthesize `{}`, arm #{arm_idx} synthesizes `{}`",
                prev.to_brief_string(),
                arm_ty.to_brief_string()
              ),
            );
            prev
          }
        },
      });
    }
  }

  if !has_wildcard {
    let missing: Vec<String> = resolved_enum
      .variants()
      .iter()
      .filter(|v| !covered_variants.contains(&v.tag))
      .map(|v| format!(":{}", v.tag))
      .collect();
    if !missing.is_empty() {
      ctx.match_err(
        errors,
        format!(
          "non-exhaustive `match` on enum `{}`: missing variant(s) {}",
          resolved_enum.name(),
          missing.join(", ")
        ),
      );
    }
  }

  let synth = joined_arm_ty?;
  finish_annotated(ctx, "`match` expression", &expr.ty, synth, errors)
}
