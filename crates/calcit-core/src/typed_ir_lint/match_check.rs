//! Pattern matching (`match`) verification: enum/option/union/primitive/list
//! pattern typing, payload binding, and exhaustiveness checks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CalcitEnumDef, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedMatchArm, TypedMatchPattern};

use super::defs::{FnVerifyCtx, LocalScope, push_err};
use super::expr::{check_node_annotation, verify_expr};
use super::narrowing::join_branches_with_decode_fallback;
use super::subtype::{contains_dynamic_type, is_anonymous_enum_def, is_any_enum_type, same_enum_identity};
use super::{CoreLintError, CoreLintErrorKind, CoreLintReport};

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
  let env = ctx.env;
  let ns = ctx.ns;
  let owner = ctx.owner;

  let scrut_ty = verify_expr(ctx, scrutinee, scope, report, errors)?;
  // A diverging scrutinee (e.g. `raise` or an uninhabited payload) makes every arm unreachable.
  if matches!(env.unfold_type_alias(&scrut_ty, ns).as_ref(), CalcitTypeAnnotation::Never) {
    for arm in arms {
      let mut arm_scope = scope.clone();
      if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
        for binding in bindings {
          arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
        }
      }
      let _ = verify_expr(ctx, &arm.body, &arm_scope, report, errors);
    }
    return Some(Arc::new(CalcitTypeAnnotation::Never));
  }
  let unfolded_scrut = env.unfold_type_alias(&scrut_ty, ns);
  let is_open_enum_scrut = is_any_enum_type(&unfolded_scrut)
    || matches!(
      unfolded_scrut.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if args.is_empty() && matches!(name.as_ref(), "calcit.core/AnonymousEnum" | "AnonymousEnum")
    );
  let Some((resolved_enum, enum_type_args)) = env.resolve_enum(&scrut_ty, ns).or_else(|| {
    is_open_enum_scrut.then(|| {
      let anon = env
        .lookup_enum_by_name("calcit.core/AnonymousEnum", ns)
        .unwrap_or_else(crate::calcit::internal_anonymous_enum_def);
      (anon, vec![])
    })
  }) else {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!(
        "`match` scrutinee must synthesize a nominal enum type, got `{}`",
        scrut_ty.to_brief_string()
      ),
    );
    return None;
  };

  if let Some(explicit_def) = explicit_enum_def
    && !same_enum_identity(explicit_def, &resolved_enum)
    && !(is_anonymous_enum_def(explicit_def) && is_anonymous_enum_def(&resolved_enum))
  {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!(
        "`match` carries enum_def `{}`, which disagrees with scrutinee enum `{}`",
        explicit_def.name(),
        resolved_enum.name()
      ),
    );
  }

  if arms.is_empty() {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!("`match` on enum `{}` has zero arms", resolved_enum.name()),
    );
    return None;
  }

  let generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
    resolved_enum.generics().iter().cloned().zip(enum_type_args).collect();

  let is_open_adhoc_enum = is_anonymous_enum_def(&resolved_enum);

  let mut covered_variants: HashSet<EdnTag> = HashSet::new();
  let mut covered_open_variants: HashSet<(EdnTag, usize)> = HashSet::new();
  let mut has_wildcard = false;
  let mut joined_arm_ty: Option<Arc<CalcitTypeAnnotation>> = None;

  for (arm_idx, arm) in arms.iter().enumerate() {
    let mut arm_scope = scope.clone();
    match &arm.pattern {
      TypedMatchPattern::Wildcard => {
        has_wildcard = true;
      }
      TypedMatchPattern::Variant {
        tag,
        variant_index,
        bindings,
      } => {
        let known_idx = resolved_enum.variants().iter().position(|v| v.tag == *tag);
        let Some(expected_idx) = known_idx.filter(|_| !is_open_adhoc_enum) else {
          if is_open_adhoc_enum {
            if !covered_open_variants.insert((tag.clone(), bindings.len())) {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::InvalidMatch,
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
            for binding in bindings {
              if !ctx.allow_decode_dyn && contains_dynamic_type(&binding.ty) {
                push_err(
                  errors,
                  owner,
                  CoreLintErrorKind::DynamicLeakage,
                  format!(
                    "`match` arm `:{tag}` binding `{}` has unsealed dynamic type `{}`",
                    binding.sym,
                    binding.ty.to_brief_string()
                  ),
                );
              }
              arm_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
              arm_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
              arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
            }
            if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
              joined_arm_ty = match joined_arm_ty {
                None => Some(arm_ty),
                Some(prev) => match join_branches_with_decode_fallback(ctx, &expr.ty, &prev, &arm_ty) {
                  Some(next) => Some(next),
                  None => {
                    push_err(
                      errors,
                      owner,
                      CoreLintErrorKind::TypeMismatch,
                      format!(
                        "incompatible `match` arm types: previous arms synthesize `{}`, arm #{arm_idx} synthesizes `{}`",
                        prev.to_brief_string(),
                        arm_ty.to_brief_string()
                      ),
                    );
                    Some(prev)
                  }
                },
              };
            }
            continue;
          }
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm #{arm_idx} references unknown variant `:{tag}` on enum `{}`",
              resolved_enum.name()
            ),
          );
          continue;
        };
        if let Some(actual_idx) = variant_index
          && *actual_idx != expected_idx
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm #{arm_idx} variant `:{tag}` has index {expected_idx} on `{}`, but IR recorded {actual_idx}",
              resolved_enum.name()
            ),
          );
        }
        if !covered_variants.insert(tag.clone()) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!("duplicate `match` arm for variant `:{tag}` on enum `{}`", resolved_enum.name()),
          );
        }

        let var_def = &resolved_enum.variants()[expected_idx];
        if bindings.len() != var_def.arity() {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm `:{tag}` binds {} variable(s), but variant on `{}` carries {} payload(s)",
              bindings.len(),
              resolved_enum.name(),
              var_def.arity()
            ),
          );
        }

        for (b_idx, (binding, raw_payload_ty)) in bindings.iter().zip(var_def.payload_types().iter()).enumerate() {
          if contains_dynamic_type(&binding.ty) {
            if !ctx.allow_decode_dyn {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::DynamicLeakage,
                format!(
                  "`match` arm `:{tag}` binding `{}` has unsealed dynamic type `{}`",
                  binding.sym,
                  binding.ty.to_brief_string()
                ),
              );
            }
          } else {
            let enum_owner_ns = resolved_enum
              .definition_ref()
              .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
              .unwrap_or("")
              .to_owned();
            let qual_payload_ty = env.qualify_type_refs_in_ns(raw_payload_ty, &enum_owner_ns);
            let expected_b_ty = if generic_bindings.is_empty() {
              qual_payload_ty
            } else {
              qual_payload_ty.substitute_type_vars(&generic_bindings)
            };
            // When matching an enum whose unused variant generic slot stayed `Never` (e.g. `Result<Number, Never>`),
            // `expected_b_ty` is `Never`, which is a subtype of any concrete `binding.ty`.
            if !matches!(expected_b_ty.as_ref(), CalcitTypeAnnotation::Never) && !env.types_equivalent(&binding.ty, &expected_b_ty, ns)
            {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::InvalidMatch,
                format!(
                  "`match` arm `:{tag}` binding `{}` (#{b_idx}) has type `{}`, expected payload type `{}`",
                  binding.sym,
                  binding.ty.to_brief_string(),
                  expected_b_ty.to_brief_string()
                ),
              );
            }
          }
          arm_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
          arm_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
          arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
        }
      }
    }

    if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
      joined_arm_ty = match joined_arm_ty {
        None => Some(arm_ty),
        Some(prev) => match join_branches_with_decode_fallback(ctx, &expr.ty, &prev, &arm_ty) {
          Some(next) => Some(next),
          None => {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "incompatible `match` arm types: previous arms synthesize `{}`, arm #{arm_idx} synthesizes `{}`",
                prev.to_brief_string(),
                arm_ty.to_brief_string()
              ),
            );
            Some(prev)
          }
        },
      };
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
      push_err(
        errors,
        owner,
        CoreLintErrorKind::InvalidMatch,
        format!(
          "non-exhaustive `match` on enum `{}`: missing variant(s) {}",
          resolved_enum.name(),
          missing.join(", ")
        ),
      );
    }
  }

  let synth = joined_arm_ty?;
  check_node_annotation(ctx, "`match` expression", &expr.ty, &synth, true, errors);
  if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
    Some(expr.ty.clone())
  } else {
    Some(synth)
  }
}
