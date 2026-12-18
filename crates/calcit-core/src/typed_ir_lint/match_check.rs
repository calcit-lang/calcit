//! Pattern matching (`match`) verification: enum/option/union/primitive/list
//! pattern typing, payload binding, and exhaustiveness checks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CalcitEnumDef, CalcitTypeAnnotation as Ty};
use crate::typed_ir::{TypedExpr, TypedMatchArm, TypedMatchPattern};

use super::CoreLintErrorKind as ErrKind;
use super::defs::{Linter, LocalScope};
use super::env::def_owner_ns;
use super::narrowing::{bind_fresh_local, join_branches_with_decode_fallback};

impl Linter<'_, '_> {
  pub(super) fn verify_match_expr(
    &mut self,
    expr: &TypedExpr,
    scrutinee: &TypedExpr,
    explicit_enum_def: Option<&Arc<CalcitEnumDef>>,
    arms: &[TypedMatchArm],
    scope: &LocalScope,
  ) -> Option<Arc<Ty>> {
    let (env, ns) = (self.env, self.ns);
    let scrut_ty = self.verify_expr(scrutinee, scope)?;
    let unfolded = env.unfold_type_alias(&scrut_ty, ns);
    if matches!(unfolded.as_ref(), Ty::Never) {
      for arm in arms {
        let mut arm_scope = scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          bindings.iter().for_each(|b| {
            arm_scope.insert((b.sym.clone(), b.idx), b.ty.clone());
          });
        }
        let _ = self.verify_expr(&arm.body, &arm_scope);
      }
      return Some(Arc::new(Ty::Never));
    }

    let is_open = unfolded.is_any_enum_family()
      || matches!(unfolded.as_ref(), Ty::TypeRef(n, a) if a.is_empty() && matches!(n.as_ref(), "calcit.core/AnonymousEnum" | "AnonymousEnum"));
    let Some((resolved, enum_args)) = env.resolve_enum(&scrut_ty, ns).or_else(|| {
      is_open.then(|| {
        let anon = env
          .lookup_enum_by_name("calcit.core/AnonymousEnum", ns)
          .unwrap_or_else(crate::calcit::internal_anonymous_enum_def);
        (anon, vec![])
      })
    }) else {
      return self.fail_expect(ErrKind::InvalidMatch, "`match` scrutinee", &scrut_ty, "nominal enum");
    };

    let en = resolved.name();
    if let Some(ed) = explicit_enum_def
      && !CalcitEnumDef::same_identity(ed, &resolved)
      && !(Ty::is_anonymous_enum_def(ed) && Ty::is_anonymous_enum_def(&resolved))
    {
      self.match_err(format!(
        "`match` carries enum_def `{}`, which disagrees with scrutinee enum `{en}`",
        ed.name()
      ));
    }
    if arms.is_empty() {
      return self.fail(ErrKind::InvalidMatch, format!("`match` on enum `{en}` has zero arms"));
    }

    let gen_bindings: HashMap<Arc<str>, Arc<Ty>> = resolved.generics().iter().cloned().zip(enum_args).collect();
    let is_open_adhoc = Ty::is_anonymous_enum_def(&resolved);
    let enum_ns = def_owner_ns(resolved.definition_ref().map(AsRef::as_ref));
    let (mut covered, mut covered_open) = (HashSet::<EdnTag>::new(), HashSet::<(EdnTag, usize)>::new());
    let (mut has_wildcard, mut joined_ty) = (false, None::<Arc<Ty>>);

    for (arm_idx, arm) in arms.iter().enumerate() {
      let mut arm_scope = scope.clone();
      match &arm.pattern {
        TypedMatchPattern::Wildcard => has_wildcard = true,
        TypedMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          let known_idx = resolved.variants().iter().position(|v| v.tag == *tag);
          let closed_payloads = if let Some(exp_idx) = known_idx.filter(|_| !is_open_adhoc) {
            let subj = format!("`match` arm #{arm_idx} variant `:{tag}` on `{en}`");
            self.check_recorded_index(ErrKind::InvalidMatch, &subj, exp_idx, *variant_index);
            if !covered.insert(tag.clone()) {
              self.match_err(format!("duplicate `match` arm for variant `:{tag}` on enum `{en}`"));
            }
            let var_def = &resolved.variants()[exp_idx];
            let (bn, va) = (bindings.len(), var_def.arity());
            if bn != va {
              self.match_err(format!(
                "`match` arm `:{tag}` binds {bn} variable(s), but variant on `{en}` carries {va} payload(s)"
              ));
            }
            Some(var_def.payload_types())
          } else if is_open_adhoc {
            if !covered_open.insert((tag.clone(), bindings.len())) {
              self.match_err(format!(
                "duplicate `match` arm for variant `:{tag}` (arity {}) on enum `{en}`",
                bindings.len()
              ));
            }
            if known_idx.is_some_and(|k| resolved.variants()[k].payload_types().len() == bindings.len()) {
              covered.insert(tag.clone());
            }
            None
          } else {
            self.match_err(format!("`match` arm #{arm_idx} references unknown variant `:{tag}` on enum `{en}`"));
            continue;
          };

          for (b_idx, b) in bindings.iter().enumerate() {
            let display_sym = crate::typed_ir::sanitize_diagnostic_local_name(&b.sym);
            if b.ty.contains_dynamic() {
              self.check_no_dynamic(
                &b.ty,
                self.allow_decode_dyn,
                &format!("`match` arm `:{tag}` binding `{display_sym}`"),
              );
            } else if let Some(raw_pt) = closed_payloads.and_then(|ps| ps.get(b_idx)) {
              let exp_ty =
                crate::calcit::type_annotation::instantiate_nominal_member_type(Some(enum_ns), raw_pt, &gen_bindings, |t, n| {
                  env.qualify_type_refs_in_ns(t, n)
                });
              if !matches!(exp_ty.as_ref(), Ty::Never) && !env.types_equivalent(&b.ty, &exp_ty, ns) {
                let desc = format!("`match` arm `:{tag}` binding `{display_sym}` (#{b_idx})");
                self.expect_ty(ErrKind::InvalidMatch, &desc, &b.ty, &exp_ty);
              }
            }
            bind_fresh_local(&mut arm_scope, &b.sym, b.idx, b.ty.clone());
          }
        }
      }

      if let Some(arm_ty) = self.verify_expr(&arm.body, &arm_scope) {
        joined_ty = Some(match joined_ty {
          None => arm_ty,
          Some(prev) => match join_branches_with_decode_fallback(self.ctx, &expr.ty, &prev, &arm_ty) {
            Some(next) => next,
            None => {
              let (pb, ab) = (prev.to_brief_string(), arm_ty.to_brief_string());
              self.type_err(format!("incompatible `match` arm types: previous `{pb}`, arm #{arm_idx} `{ab}`"));
              prev
            }
          },
        });
      }
    }

    if !has_wildcard {
      let missing: Vec<_> = resolved
        .variants()
        .iter()
        .filter(|v| !covered.contains(&v.tag))
        .map(|v| format!(":{}", v.tag))
        .collect();
      if !missing.is_empty() {
        self.match_err(format!(
          "non-exhaustive `match` on enum `{en}`: missing variant(s) {}",
          missing.join(", ")
        ));
      }
    }
    self.finish_annotated("`match` expression", &expr.ty, joined_ty?)
  }
}
