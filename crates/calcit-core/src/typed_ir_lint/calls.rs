//! Direct call, `try`/`catch`, spread call, and data-shape intrinsic verification.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation, FnOpenReason};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral};

use super::defs::{FnVerifyCtx, push_err};
use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, check_where_bounds, extract_non_negative_int_literal, resolve_enum_homogeneous_slot_type};
use super::methods::{check_fn_signature_call, join_homogeneous_elements, verify_method_call};
use super::procs::{compute_dissoc_in_lint_type, verify_proc_call};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{
  contains_dynamic_type, core_option_type, fn_type_from_typed_fn, is_any_enum_type, is_any_fn_type, is_any_struct_type,
};
use super::{CoreLintError, CoreLintErrorKind};

/// When `func` is exactly `(fn (a b ...) (proc a b ...))` and the proc accepts fewer arguments
/// than the wrapper declares, return the proc's runtime arity.
pub(super) fn proc_forwarder_arity(func: &TypedFn) -> Option<crate::calcit::ProcArity> {
  if func.rest_param.is_some() || func.body.len() != 1 {
    return None;
  }
  let TypedExprKind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len()
    || !args
      .iter()
      .zip(func.params.iter())
      .all(|(a, p)| matches!(&a.kind, TypedExprKind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
  {
    return None;
  }
  let arity = proc.arity()?;
  (arity.min < func.params.len() && arity.max.is_none_or(|max| max >= func.params.len())).then_some(crate::calcit::ProcArity {
    min: arity.min,
    max: Some(func.params.len()),
  })
}

pub(super) fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let found = lookup_global_value_type_raw(env, ns, def_name)?;
  // A lowered `calcit.core` builtin keeps its schema but not the proc's runtime arity
  // (optional trailing parameters); recover it from the core index.
  if ns == CORE_NS
    && let CalcitTypeAnnotation::Fn(sig) = found.as_ref()
    && sig.runtime_arity.is_none()
    && let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(ns), Arc::from(def_name)))
    && let CalcitTypeAnnotation::Fn(core_sig) = core_ty.as_ref()
    && core_sig.runtime_arity.is_some()
    && core_sig.arg_types.len() == sig.arg_types.len()
  {
    let mut sig = sig.as_ref().clone();
    sig.runtime_arity = core_sig.runtime_arity;
    return Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(sig))));
  }
  Some(found)
}

pub(super) fn lookup_global_value_type_raw(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  if let Some(def) = env.defs.get(&key) {
    return Some(match &def.kind {
      TypedDefKind::Function(f) => {
        if env.resolve_to_fn(&def.schema, ns).is_some() {
          def.schema.clone()
        } else {
          fn_type_from_typed_fn(f)
        }
      }
      TypedDefKind::GlobalRef { value_ty, .. } => Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default())),
      TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
      TypedDefKind::ImplDef(_) => def.schema.clone(),
      TypedDefKind::Const(expr) => {
        if let Some(t) = env.traits.get(&format!("{ns}/{def_name}")) {
          return Some(Arc::new(CalcitTypeAnnotation::Trait(t.clone())));
        }
        // Prefer the verified value type when it refines the schema family
        // (e.g. `struct-def Point` for a `def PointAlias Point` declared as `StructDef`).
        if !contains_dynamic_type(&expr.ty)
          && (matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) || env.is_subtype(&expr.ty, &def.schema, ns))
        {
          expr.ty.clone()
        } else if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
          def.schema.clone()
        } else {
          expr.ty.clone()
        }
      }
    });
  }

  let full_name = format!("{ns}/{def_name}");
  if let Some(s) = CORE_STDLIB_INDEX.structs.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::StructDef(s.clone())));
  }
  if let Some(e) = CORE_STDLIB_INDEX.enums.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())));
  }
  if let Some(t) = CORE_STDLIB_INDEX.traits.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::Trait(t.clone())));
  }
  if let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&key) {
    return Some(core_ty.clone());
  }
  if ns != CORE_NS
    && ns != "calcit.internal"
    && let Some(ext_schema) = env.external_schemas.get(&key)
  {
    return Some(ext_schema.clone());
  }
  None
}

#[derive(Clone, Copy)]
pub(super) struct CallLintArgs<'a> {
  pub(super) raw_args: Option<&'a [TypedExpr]>,
  pub(super) arg_tys: &'a [Arc<CalcitTypeAnnotation>],
  pub(super) scope: &'a HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
}

pub(super) fn verify_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_ns: &str,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if callee_ns == CORE_NS {
    match callee_def {
      "nil->option" if arg_tys.len() == 1 => {
        if !ctx.allow_decode_dyn && contains_dynamic_type(&arg_tys[0]) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`nil->option` operand carries unsealed dynamic type `{}`",
              arg_tys[0].to_brief_string()
            ),
          );
          return None;
        }
        return Some(match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
          CalcitTypeAnnotation::Nil => core_option_type(Arc::new(CalcitTypeAnnotation::Never)),
          CalcitTypeAnnotation::Nullable(inner, _) => core_option_type(inner.clone()),
          _ => core_option_type(arg_tys[0].clone()),
        });
      }
      "dissoc-in" if arg_tys.len() == 2 => {
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`dissoc-in` operands (`{}`, `{}`) carry unsealed `Dynamic`",
              arg_tys[0].to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
          return None;
        }
        let path_unfolded = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
        if matches!(
          path_unfolded.as_ref(),
          CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
        ) {
          let lit_path_len = match raw_args.and_then(|rs| rs.get(1)).map(|e| &e.kind) {
            Some(TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements }) => Some(elements.len()),
            _ => match path_unfolded.as_ref() {
              CalcitTypeAnnotation::Tuple(slots) => Some(slots.len()),
              _ => None,
            },
          };
          if let Some(ret_ty) = compute_dissoc_in_lint_type(ctx.env, &arg_tys[0], lit_path_len, ctx.ns) {
            return Some(ret_ty);
          }
        }
      }
      "println" | "echo" | "eprintln" => {
        return Some(Arc::new(CalcitTypeAnnotation::Unit));
      }
      "&call-spread" | "apply" => {
        if let Some(TypedExprKind::ListLiteral { elements, .. }) = raw_args.and_then(|rs| rs.last()).map(|expr| &expr.kind)
          && !arg_tys.is_empty()
        {
          let mut exact_arg_tys = arg_tys.to_vec();
          let slots = Arc::new(elements.iter().map(|elem| elem.ty.clone()).collect::<Vec<_>>());
          *exact_arg_tys.last_mut().expect("non-empty arg_tys") = Arc::new(CalcitTypeAnnotation::Tuple(slots));
          return verify_call_spread_direct_call(ctx, &exact_arg_tys, expected_ret_hint, label, errors);
        }
        return verify_call_spread_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&assert-numeric" => {
        if arg_tys.len() != 1 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 1 argument, got {}", arg_tys.len()),
          );
          return None;
        }
        let target_ty = expected_ret_hint.clone();
        let unfolded_target = ctx.env.unfold_type_alias(&target_ty, ctx.ns);
        if !matches!(unfolded_target.as_ref(), CalcitTypeAnnotation::Numeric(_)) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} requires a refined `Numeric` target type, got `{}`",
              target_ty.to_brief_string()
            ),
          );
          return None;
        }
        let arg_ty = &arg_tys[0];
        let unfolded_arg = ctx.env.unfold_type_alias(arg_ty, ctx.ns);
        if !matches!(
          unfolded_arg.as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::Never
        ) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} requires a `Number` or `Numeric` operand, got `{}`",
              arg_ty.to_brief_string()
            ),
          );
        }
        return Some(target_ty);
      }
      "&try-catch" | "&try-catch-async" => {
        return verify_try_catch_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&method-spread" | "&apply-proc" => {
        return verify_spread_intrinsic_direct_call(
          ctx,
          callee_def,
          CallLintArgs { raw_args, arg_tys, scope },
          expected_ret_hint,
          label,
          errors,
        );
      }
      "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as" => {
        return verify_data_shape_direct_call(ctx, callee_def, arg_tys, expected_ret_hint, label, errors);
      }
      "contains-field?" => {
        if arg_tys.len() != 2 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 2 arguments, got {}", arg_tys.len()),
          );
          return None;
        }
        if !is_any_struct_type(&arg_tys[0]) && ctx.env.resolve_struct(&arg_tys[0], ctx.ns).is_none() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-field?` expects struct receiver, got `{}`", arg_tys[0].to_brief_string()),
          );
        }
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-field?` expects `Tag` field key, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "contains-index?" => {
        if arg_tys.len() != 2 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 2 arguments, got {}", arg_tys.len()),
          );
          return None;
        }
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Number, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-index?` expects `Number` index, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "update"
        if arg_tys.len() == 3
          && (arg_tys[0].has_attached_trait_impl(&crate::calcit::CalcitTrait::new_reference("calcit.core/Updatable"))
            || matches!(arg_tys[0].as_ref(), CalcitTypeAnnotation::TypeVar(_))) =>
      {
        let updatable_trait = crate::calcit::CalcitTrait::new_reference("calcit.core/Updatable");
        if !ctx
          .env
          .type_implements_trait(&arg_tys[0], &updatable_trait, ctx.ns, &ctx.type_var_bounds)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` receiver `{}` does not implement `Updatable`",
              arg_tys[0].to_brief_string()
            ),
          );
          return None;
        }
        let key_ty = CalcitTypeAnnotation::project_associated_type_for_trait(
          arg_tys[0].clone(),
          cirru_edn::EdnTag::new("Key"),
          Some("calcit.core/Updatable"),
        );
        let val_ty = CalcitTypeAnnotation::project_associated_type_for_trait(
          arg_tys[0].clone(),
          cirru_edn::EdnTag::new("Value"),
          Some("calcit.core/Updatable"),
        );
        if !ctx.env.is_subtype(&arg_tys[1], &key_ty, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` expects `Updatable::Key` (`{}`), got `{}`",
              key_ty.to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        if cb_sig.arg_types.len() != 1 || cb_sig.rest_type.is_some() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("`update` callback expects 1 parameter, got {}", cb_sig.arg_types.len()),
          );
          return None;
        }
        if !ctx.env.is_subtype(&val_ty, &cb_sig.arg_types[0], ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` callback parameter expects `{}`, cannot accept `Updatable::Value` (`{}`)",
              cb_sig.arg_types[0].to_brief_string(),
              val_ty.to_brief_string()
            ),
          );
        }
        if !ctx.env.is_subtype(&cb_sig.return_type, &val_ty, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` callback returns `{}`, expected `Updatable::Value` (`{}`)",
              cb_sig.return_type.to_brief_string(),
              val_ty.to_brief_string()
            ),
          );
        }
        return Some(arg_tys[0].clone());
      }
      "update" if arg_tys.len() == 3 && (is_any_struct_type(&arg_tys[0]) || ctx.env.resolve_struct(&arg_tys[0], ctx.ns).is_some()) => {
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` on struct expects `Tag` field key, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        if cb_sig.arg_types.len() != 1 || cb_sig.rest_type.is_some() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("`update` callback expects 1 parameter, got {}", cb_sig.arg_types.len()),
          );
          return None;
        }
        let lit_tag = raw_args.and_then(|a| a.get(1)).and_then(|e| match &e.kind {
          TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t.ref_str()),
          _ => None,
        });
        if let Some((struct_def, type_args)) = ctx.env.resolve_struct(&arg_tys[0], ctx.ns)
          && let Some(field_name) = lit_tag
        {
          match struct_def.index_of(field_name) {
            None => push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidStructOp,
              format!("`update` field `:{field_name}` does not exist on struct `{}`", struct_def.name),
            ),
            Some(field_idx) => {
              if let Some(raw_field_ty) = struct_def.field_types.get(field_idx) {
                let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
                  struct_def.generics.iter().cloned().zip(type_args).collect();
                let field_ty = if bindings.is_empty() {
                  raw_field_ty.clone()
                } else {
                  raw_field_ty.substitute_type_vars(&bindings)
                };
                if !ctx.env.is_subtype(&field_ty, &cb_sig.arg_types[0], ctx.ns) {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`update` struct field `:{field_name}` (`{}`) is incompatible with callback parameter `{}`",
                      field_ty.to_brief_string(),
                      cb_sig.arg_types[0].to_brief_string()
                    ),
                  );
                }
                if !ctx.env.is_subtype(&cb_sig.return_type, &field_ty, ctx.ns) {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`update` callback return `{}` is incompatible with struct field `:{field_name}` (`{}`)",
                      cb_sig.return_type.to_brief_string(),
                      field_ty.to_brief_string()
                    ),
                  );
                }
              }
            }
          }
        }
        return Some(arg_tys[0].clone());
      }
      "update" if arg_tys.len() == 3 && (is_any_enum_type(&arg_tys[0]) || ctx.env.resolve_enum(&arg_tys[0], ctx.ns).is_some()) => {
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Number, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` on enum expects `Number` index, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        if cb_sig.arg_types.len() != 1 || cb_sig.rest_type.is_some() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("`update` callback expects 1 parameter, got {}", cb_sig.arg_types.len()),
          );
          return None;
        }
        let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
        if let Some((enum_def, type_args)) = ctx.env.resolve_enum(&arg_tys[0], ctx.ns)
          && let Some(slot_ty) = resolve_enum_homogeneous_slot_type(ctx, &enum_def, &type_args, lit_idx)
        {
          if !ctx.env.is_subtype(&slot_ty, &cb_sig.arg_types[0], ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` enum slot `{}` is incompatible with callback parameter `{}`",
                slot_ty.to_brief_string(),
                cb_sig.arg_types[0].to_brief_string()
              ),
            );
          }
          if !ctx.env.is_subtype(&cb_sig.return_type, &slot_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` callback return `{}` is incompatible with enum slot `{}`",
                cb_sig.return_type.to_brief_string(),
                slot_ty.to_brief_string()
              ),
            );
          }
        }
        return Some(arg_tys[0].clone());
      }
      "update" if arg_tys.len() == 3 => {
        enum UpdateKind {
          Map,
          List,
          Tuple(usize),
        }
        let coll = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
        let (kind, key_expected, slot_ty) = match coll.as_ref() {
          CalcitTypeAnnotation::Map(k, v) => (UpdateKind::Map, k.clone(), v.clone()),
          CalcitTypeAnnotation::List(item) => (UpdateKind::List, Arc::new(CalcitTypeAnnotation::Number), item.clone()),
          CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
            Some(item) => (UpdateKind::Tuple(slots.len()), Arc::new(CalcitTypeAnnotation::Number), item.clone()),
            None => {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "`update` expects a homogeneous `Tuple`, `List<T>`, `Map<K, V>`, struct or enum, got `{}`",
                  arg_tys[0].to_brief_string()
                ),
              );
              return None;
            }
          },
          _ => {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` expects a struct, enum, `Map<K, V>` or `List<T>`, got `{}`",
                arg_tys[0].to_brief_string()
              ),
            );
            return None;
          }
        };
        let key_ok = if matches!(key_expected.as_ref(), CalcitTypeAnnotation::Never) {
          !contains_dynamic_type(&arg_tys[1])
        } else {
          ctx.env.is_subtype(&arg_tys[1], &key_expected, ctx.ns)
        };
        if !key_ok {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` key `{}` is incompatible with `{}`",
              arg_tys[1].to_brief_string(),
              key_expected.to_brief_string()
            ),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        let cb_ret = if matches!(slot_ty.as_ref(), CalcitTypeAnnotation::Never) {
          let cb_arity = cb_sig.call_arity();
          if cb_arity.min > 1 || cb_arity.max.is_some_and(|max| max < 1) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::ArityMismatch,
              format!("`update` callback must accept 1 argument, got `{}`", arg_tys[2].to_brief_string()),
            );
            return None;
          }
          cb_sig.return_type.clone()
        } else {
          check_fn_signature_call(
            ctx,
            &cb_sig,
            None,
            false,
            std::slice::from_ref(&slot_ty),
            &slot_ty,
            "`update` callback",
            errors,
          )?
        };
        // A missing key leaves the collection unchanged, so the slot type joins the callback result.
        let Some(joined_slot) = ctx.env.join_types(&slot_ty, &cb_ret, ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` callback return `{}` is incompatible with slot `{}`",
              cb_ret.to_brief_string(),
              slot_ty.to_brief_string()
            ),
          );
          return None;
        };
        return Some(Arc::new(match kind {
          UpdateKind::Map => CalcitTypeAnnotation::Map(key_expected, joined_slot),
          UpdateKind::List => CalcitTypeAnnotation::List(joined_slot),
          UpdateKind::Tuple(len) => CalcitTypeAnnotation::Tuple(Arc::new(vec![joined_slot; len])),
        }));
      }
      "includes?"
        if arg_tys.len() == 2
          && matches!(
            ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          ) =>
      {
        // Membership in a heterogeneous tuple is an open value comparison, like `&=`.
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`includes?` compares unsealed dynamic operands `{}` and `{}`",
              arg_tys[0].to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "contains-in?" if arg_tys.len() == 2 => {
        if !ctx.allow_decode_dyn && contains_dynamic_type(&arg_tys[0]) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!("`contains-in?` target has unsealed dynamic type `{}`", arg_tys[0].to_brief_string()),
          );
        }
        let path = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
        let path_ok = match path.as_ref() {
          CalcitTypeAnnotation::List(item) => !contains_dynamic_type(item),
          CalcitTypeAnnotation::Tuple(items) => items.iter().all(|t| !contains_dynamic_type(t)),
          _ => false,
        };
        if !path_ok {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`contains-in?` path must be a closed `List` or `Tuple`, got `{}`",
              arg_tys[1].to_brief_string()
            ),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "nil->option" if arg_tys.len() == 1 => {
        let inner = match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
          CalcitTypeAnnotation::Nil => Arc::new(CalcitTypeAnnotation::Never),
          CalcitTypeAnnotation::Nullable(inner, _) => inner.clone(),
          _ => arg_tys[0].clone(),
        };
        if !ctx.allow_decode_dyn && contains_dynamic_type(&inner) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!("`nil->option` operand has unsealed dynamic type `{}`", arg_tys[0].to_brief_string()),
          );
        }
        return Some(core_option_type(inner));
      }
      _ => {}
    }
  }

  let key = (Arc::from(callee_ns), Arc::from(callee_def));
  if let Some(def) = ctx.env.defs.get(&key) {
    let fn_ty = match &def.kind {
      TypedDefKind::Function(f) => {
        if ctx.env.resolve_to_fn(&def.schema, callee_ns).is_some() {
          def.schema.clone()
        } else {
          fn_type_from_typed_fn(f)
        }
      }
      TypedDefKind::Const(c) => c.ty.clone(),
      _ => {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} targets non-callable definition `{callee_ns}/{callee_def}`"),
        );
        return None;
      }
    };
    let Some(fn_sig) = ctx.env.resolve_to_fn(&fn_ty, callee_ns) else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} callee `{callee_ns}/{callee_def}` does not have a `Fn` schema (`{}`)",
          fn_ty.to_brief_string()
        ),
      );
      return None;
    };
    let mut sub_ctx = FnVerifyCtx {
      env: ctx.env,
      ns: callee_ns,
      owner: ctx.owner,
      recur_target: ctx.recur_target,
      type_var_bounds: ctx.type_var_bounds.clone(),
      js_target_mode: ctx.js_target_mode,
      allow_decode_dyn: ctx.allow_decode_dyn,
    };
    // Evaluate caller compatibility in caller's namespace, resolving callee TypeRefs in `callee_ns` if needed.
    sub_ctx.ns = ctx.ns;
    return check_fn_signature_call(&sub_ctx, &fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
  }

  if (callee_ns == CORE_NS || callee_ns == "calcit.internal")
    && let Ok(proc) = CalcitProc::from_str(callee_def)
    && proc.has_type_signature()
  {
    return verify_proc_call(ctx, proc, call_args, expected_ret_hint, label, errors);
  }

  let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&key) else {
    if callee_ns != CORE_NS
      && callee_ns != "calcit.internal"
      && let Some(ext_schema) = ctx.env.external_schemas.get(&key)
      && let Some(ext_fn_sig) = ctx.env.resolve_to_fn(ext_schema, callee_ns)
      && (!contains_dynamic_type(ext_schema)
        || (ctx.js_target_mode
          && ext_fn_sig.open_reason.0 == Some(FnOpenReason::Decode)
          && !contains_dynamic_type(&ext_fn_sig.return_type)))
    {
      return check_fn_signature_call(ctx, &ext_fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
    }
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::UnresolvedGlobal,
      format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
    );
    return None;
  };
  let Some(fn_sig) = ctx.env.resolve_to_fn(core_schema, CORE_NS) else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} stdlib entry `{callee_ns}/{callee_def}` is not a callable function (`{}`)",
        core_schema.to_brief_string()
      ),
    );
    return None;
  };

  let checked_ret = check_fn_signature_call(ctx, &fn_sig, None, true, arg_tys, expected_ret_hint, label, errors)?;
  if callee_ns == CORE_NS {
    match callee_def {
      "map" | "&list:map" | "map-indexed" if arg_tys.len() == 2 => {
        if let CalcitTypeAnnotation::Tuple(slots) = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
          && let CalcitTypeAnnotation::List(elem_ty) = ctx.env.unfold_type_alias(&checked_ret, ctx.ns).as_ref()
        {
          return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![elem_ty.clone(); slots.len()]))));
        }
      }
      "zip-with" if arg_tys.len() == 3 => {
        if let (CalcitTypeAnnotation::Tuple(left_slots), CalcitTypeAnnotation::Tuple(right_slots)) = (
          ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
          ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(),
        ) && CalcitTypeAnnotation::homogeneous_tuple_item(left_slots).is_some()
          && CalcitTypeAnnotation::homogeneous_tuple_item(right_slots).is_some()
          && let CalcitTypeAnnotation::List(elem_ty) = ctx.env.unfold_type_alias(&checked_ret, ctx.ns).as_ref()
        {
          let out_len = left_slots.len().min(right_slots.len());
          return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![elem_ty.clone(); out_len]))));
        }
      }
      _ => {}
    }
  }
  Some(checked_ret)
}

pub(super) fn verify_try_catch_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() != 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects body thunk and handler (2 args), got {}", arg_tys.len()),
    );
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  let Some(thunk_sig) = arg_tys[0].resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} body thunk must have `Fn` type, got `{}`", arg_tys[0].to_brief_string()),
    );
    return None;
  };
  if !thunk_sig.arg_types.is_empty() {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} body thunk must take 0 arguments, got {}", thunk_sig.arg_types.len()),
    );
    return None;
  }
  // A diverging handler factory (e.g. `raise`) is only evaluated on failure and never returns.
  if matches!(ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(), CalcitTypeAnnotation::Never) {
    return Some(thunk_sig.return_type.clone());
  }
  let Some(handler_sig) = arg_tys[1].resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} handler must have `Fn` type, got `{}`", arg_tys[1].to_brief_string()),
    );
    return None;
  };
  let handler_ret = check_fn_signature_call(
    ctx,
    &handler_sig,
    None,
    false,
    &[Arc::new(CalcitTypeAnnotation::String)],
    expected_ret_hint,
    &format!("{label} handler"),
    errors,
  )?;
  let body_ret = &thunk_sig.return_type;
  let handler_ret = &handler_ret;
  if let Some(joined) = ctx.env.join_types(body_ret, handler_ret, ctx.ns)
    && !contains_dynamic_type(&joined)
  {
    return Some(joined);
  }
  if !contains_dynamic_type(body_ret)
    && !contains_dynamic_type(handler_ret)
    && ctx.env.is_subtype(body_ret, expected_ret_hint, ctx.ns)
    && ctx.env.is_subtype(handler_ret, expected_ret_hint, ctx.ns)
  {
    return Some(expected_ret_hint.clone());
  }
  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::TypeMismatch,
    format!(
      "incompatible `try` body (`{}`) and handler (`{}`) return types",
      body_ret.to_brief_string(),
      handler_ret.to_brief_string()
    ),
  );
  None
}

pub(super) fn verify_call_spread_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() < 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects callee and spread list (at least 2 args), got {}", arg_tys.len()),
    );
    return None;
  }
  let callee_ty = &arg_tys[0];
  let fixed_args = &arg_tys[1..arg_tys.len() - 1];
  let spread_ty = &arg_tys[arg_tys.len() - 1];
  let unfolded_callee = ctx.env.unfold_type_alias(callee_ty, ctx.ns);
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if ctx.allow_decode_dyn && (matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::Dynamic) || is_any_fn_type(&unfolded_callee)) {
    if fixed_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never))
      || matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)
    {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    if matches!(
      expanded_spread.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Dynamic
    ) {
      return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    }
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ),
    );
    return None;
  }
  let Some(fn_sig) = ctx.env.resolve_to_fn(callee_ty, ctx.ns) else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} target must have a closed `Fn` type, got `{}`", callee_ty.to_brief_string()),
    );
    return None;
  };
  match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => {
      let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
      all_args.extend(fixed_args.iter().cloned());
      all_args.extend(slots.iter().cloned());
      check_fn_signature_call(ctx, &fn_sig, None, false, &all_args, expected_ret_hint, label, errors)
    }
    CalcitTypeAnnotation::List(spread_elem) => {
      if !fn_sig.cases.is_empty() {
        let can_fit_fixed = fn_sig
          .cases
          .iter()
          .any(|c| c.rest_type.is_some() || fixed_args.len() <= c.arg_types.len());
        if !can_fit_fixed {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!(
              "{label} passes {} fixed argument(s), exceeding all {} overload case(s)",
              fixed_args.len(),
              fn_sig.cases.len()
            ),
          );
          return None;
        }
        let mut all_args = fixed_args.to_vec();
        if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          all_args.push(spread_elem.clone());
        }
        return check_fn_signature_call(ctx, &fn_sig, None, false, &all_args, expected_ret_hint, label, errors);
      }
      if fn_sig.rest_type.is_none() && fixed_args.len() > fn_sig.arg_types.len() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "{label} passes {} fixed argument(s) to function expecting at most {}",
            fixed_args.len(),
            fn_sig.arg_types.len()
          ),
        );
        return None;
      }
      let generics: &[Arc<str>] = fn_sig.generics.as_slice();
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, actual_arg) in fixed_args.iter().enumerate() {
        let expected_tmpl = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref());
        if let Some(tmpl) = expected_tmpl {
          let _ = bind_generic_vars(ctx.env, tmpl, actual_arg, generics, &mut bindings, ctx.ns);
        }
      }
      for rem_tmpl in fn_sig.arg_types.iter().skip(fixed_args.len()) {
        let _ = bind_generic_vars(ctx.env, rem_tmpl, spread_elem, generics, &mut bindings, ctx.ns);
      }
      if let Some(rest_tmpl) = &fn_sig.rest_type {
        let _ = bind_generic_vars(ctx.env, rest_tmpl, spread_elem, generics, &mut bindings, ctx.ns);
      }
      if !generics.is_empty() && !contains_dynamic_type(expected_ret_hint) {
        let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, expected_ret_hint, generics, &mut bindings, ctx.ns);
      }
      for (idx, actual_arg) in fixed_args.iter().enumerate() {
        if let Some(tmpl) = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref()) {
          let expected_ty = if bindings.is_empty() {
            tmpl.clone()
          } else {
            tmpl.substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
          };
          if !ctx.env.is_subtype(actual_arg, &expected_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} fixed argument #{idx} synthesizes `{}`, expected `{}`",
                actual_arg.to_brief_string(),
                expected_ty.to_brief_string()
              ),
            );
          }
        }
      }
      if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
        for (idx, rem_tmpl) in fn_sig.arg_types.iter().enumerate().skip(fixed_args.len()) {
          let expected_ty = if bindings.is_empty() {
            rem_tmpl.clone()
          } else {
            rem_tmpl.substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
          };
          if !ctx.env.is_subtype(spread_elem, &expected_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} spread element `{}` is incompatible with parameter #{idx} `{}`",
                spread_elem.to_brief_string(),
                expected_ty.to_brief_string()
              ),
            );
          }
        }
        if let Some(rest_tmpl) = &fn_sig.rest_type {
          let expected_rest = if bindings.is_empty() {
            rest_tmpl.clone()
          } else {
            rest_tmpl.substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
          };
          if !ctx.env.is_subtype(spread_elem, &expected_rest, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} spread element `{}` is incompatible with rest parameter `{}`",
                spread_elem.to_brief_string(),
                expected_rest.to_brief_string()
              ),
            );
          }
        }
      }
      check_where_bounds(ctx, &fn_sig.where_bounds, &bindings, label, errors);
      Some(if bindings.is_empty() {
        fn_sig.return_type.clone()
      } else {
        fn_sig
          .return_type
          .substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
      })
    }
    _ => {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
          spread_ty.to_brief_string()
        ),
      );
      None
    }
  }
}

pub(super) fn verify_spread_intrinsic_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if arg_tys.len() < 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects target name and spread tail (at least 2 args), got {}",
        arg_tys.len()
      ),
    );
    return None;
  }
  if !ctx.env.is_subtype(&arg_tys[0], &CalcitTypeAnnotation::String, ctx.ns) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} target name must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      ),
    );
    return None;
  }
  let fixed_args = &arg_tys[1..arg_tys.len() - 1];
  let spread_ty = &arg_tys[arg_tys.len() - 1];
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if !matches!(
    expanded_spread.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
  ) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ),
    );
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }

  let literal_target = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
    TypedExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
    _ => None,
  });

  if callee_def == "&method-spread" {
    let Some(method_name) = literal_target else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("{label} target must be a string literal method name"),
      );
      return None;
    };
    if matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(expanded_spread);
    }
    if fixed_args.is_empty() && matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Tuple(slots) if slots.is_empty()) {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::ArityMismatch,
        format!("{label} requires a receiver argument"),
      );
      return None;
    }
    match expanded_spread.as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
        all_args.extend(fixed_args.iter().cloned());
        all_args.extend(slots.iter().cloned());
        if all_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if let Some((recv, m_args)) = all_args.split_first() {
          let synth_ret = verify_method_call(ctx, recv, method_name, m_args, expected_ret_hint, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        }
      }
      CalcitTypeAnnotation::List(spread_elem) => {
        if matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)
          || fixed_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never))
        {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if let Some((recv, prefix_m_args)) = fixed_args.split_first() {
          if contains_dynamic_type(recv) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::DynamicLeakage,
              format!("{label} receiver `{}` contains `Dynamic`", recv.to_brief_string()),
            );
            return None;
          }
          let mut m_args = prefix_m_args.to_vec();
          if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
            m_args.push(spread_elem.clone());
          }
          let synth_ret = verify_method_call(ctx, recv, method_name, &m_args, expected_ret_hint, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        } else if matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} requires a receiver argument"),
          );
          return None;
        }
      }
      _ => {}
    }
    return Some(expected_ret_hint.clone());
  }

  let Some(proc_name) = literal_target else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} target must be a string literal proc name"),
    );
    return None;
  };
  {
    let Ok(proc) = proc_name.parse::<CalcitProc>() else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&apply-proc` targets unknown proc `{proc_name}`"),
      );
      return None;
    };
    if fixed_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    match expanded_spread.as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
        all_args.extend(fixed_args.iter().cloned());
        all_args.extend(slots.iter().cloned());
        if all_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if proc == CalcitProc::List
          && matches!(
            ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          )
        {
          let synth_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(all_args)));
          if !ctx.env.is_subtype(&synth_tuple, expected_ret_hint, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_tuple.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(synth_tuple);
        }
        let unpacked_raw: Option<Vec<TypedExpr>> = raw_args.and_then(|ra| {
          let tail_expr = ra.last()?;
          let TypedExprKind::TupleLiteral { elements } = &tail_expr.kind else {
            return None;
          };
          if elements.len() != slots.len() || ra.len() < 2 {
            return None;
          }
          let mut out = Vec::with_capacity(ra.len() - 2 + elements.len());
          out.extend(ra[1..ra.len() - 1].iter().cloned());
          out.extend(elements.iter().cloned());
          Some(out)
        });
        let synth_ret = verify_proc_call(
          ctx,
          proc,
          CallLintArgs {
            raw_args: unpacked_raw.as_deref(),
            arg_tys: &all_args,
            scope,
          },
          expected_ret_hint,
          label,
          errors,
        )?;
        if !contains_dynamic_type(&synth_ret)
          && !synth_ret.contains_type_var()
          && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} synthesizes `{}`, expected `{}`",
              synth_ret.to_brief_string(),
              expected_ret_hint.to_brief_string()
            ),
          );
          return None;
        }
        return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
          expected_ret_hint.clone()
        } else {
          synth_ret
        });
      }
      CalcitTypeAnnotation::List(spread_elem) => {
        if let Some(arity) = proc.arity()
          && let Some(max) = arity.max
          && fixed_args.len() > max
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!(
              "{label} passes {} fixed argument(s) to `{proc_name}` expecting at most {max}",
              fixed_args.len()
            ),
          );
          return None;
        }
        let mut candidate_args = fixed_args.to_vec();
        if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          candidate_args.push(spread_elem.clone());
        }
        match proc {
          CalcitProc::List => {
            let elem = join_homogeneous_elements(ctx, label, &candidate_args, errors)?;
            let synth_list = Arc::new(CalcitTypeAnnotation::List(elem));
            if !ctx.env.is_subtype(&synth_list, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  synth_list.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(synth_list);
          }
          CalcitProc::Set => {
            let elem = join_homogeneous_elements(ctx, label, &candidate_args, errors)?;
            let synth_set = Arc::new(CalcitTypeAnnotation::Set(elem));
            if !ctx.env.is_subtype(&synth_set, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  synth_set.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(synth_set);
          }
          _ => {}
        }
        let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
        if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&core_key)
          && core_schema.resolve_to_fn().is_some()
          && !contains_dynamic_type(core_schema)
        {
          let mut spread_call_args = Vec::with_capacity(2 + fixed_args.len());
          spread_call_args.push(core_schema.clone());
          spread_call_args.extend(fixed_args.iter().cloned());
          spread_call_args.push(spread_ty.clone());
          let synth_ret = verify_call_spread_direct_call(ctx, &spread_call_args, expected_ret_hint, label, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        }
        if let Some(proc_sig) = proc.get_type_signature() {
          for (idx, actual_arg) in candidate_args.iter().enumerate() {
            let expected_arg = proc_sig.arg_types.get(idx).or_else(|| {
              proc_sig
                .arg_types
                .last()
                .filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Variadic(_)))
            });
            if let Some(expected_arg) = expected_arg {
              let target = match expected_arg.as_ref() {
                CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
                other => other,
              };
              if !contains_dynamic_type(target) && !target.contains_type_var() && !ctx.env.is_subtype(actual_arg, target, ctx.ns) {
                push_err(
                  errors,
                  ctx.owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "{label} argument #{idx} synthesizes `{}`, expected `{}`",
                    actual_arg.to_brief_string(),
                    target.to_brief_string()
                  ),
                );
              }
            }
          }
          if !contains_dynamic_type(&proc_sig.return_type) && !proc_sig.return_type.contains_type_var() {
            if !ctx.env.is_subtype(&proc_sig.return_type, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  proc_sig.return_type.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(proc_sig.return_type.clone());
          }
        }
      }
      _ => {}
    }
  }

  Some(expected_ret_hint.clone())
}

pub(super) fn verify_data_shape_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() != 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects 2 arguments (input and shape descriptor), got {}", arg_tys.len()),
    );
    return None;
  }
  if matches!(callee_def, "parse-cirru-edn-as" | "try-parse-cirru-edn-as")
    && !ctx.env.is_subtype(&arg_tys[0], &CalcitTypeAnnotation::String, ctx.ns)
  {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "`{callee_def}` input must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      ),
    );
  }
  if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::String, ctx.ns) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "`{callee_def}` shape descriptor must synthesize `String`, got `{}`",
        arg_tys[1].to_brief_string()
      ),
    );
  }
  if !ctx.allow_decode_dyn && contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "`{callee_def}` return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  Some(expected_ret_hint.clone())
}
