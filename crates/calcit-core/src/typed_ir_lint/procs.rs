//! Builtin `CalcitProc` call verification and `dissoc-in` structural type computation.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral};

use super::calls::CallLintArgs;
use super::defs::{FnVerifyCtx, push_err};
use super::env::CoreLintEnv;
use super::generics::{
  build_enum_type_var_subst, collect_shortcut_payload_types, extract_non_negative_int_literal, instantiate_poly_fn_against,
  join_nullable_aware, substitute_enum_slot_ty, typed_shortcut_payload_is_proven,
};
use super::methods::{check_fn_signature_call, join_homogeneous_elements};
use super::stdlib::CORE_STDLIB_INDEX;
use super::subtype::{contains_dynamic_type, core_option_type, is_anonymous_enum_def, is_any_enum_type, is_any_struct_type};
use super::{CoreLintError, CoreLintErrorKind};

pub(super) fn verify_proc_call(
  ctx: &FnVerifyCtx<'_, '_>,
  proc: CalcitProc,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if let Some(arity) = proc.arity()
    && (arg_tys.len() < arity.min || arity.max.is_some_and(|max| arg_tys.len() > max))
  {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects {}..{} argument(s), got {}",
        arity.min,
        arity.max.map_or_else(|| "*".to_owned(), |m| m.to_string()),
        arg_tys.len()
      ),
    );
    return None;
  }

  // `foldl` walks maps as `Tuple<K, V>` entries and sets as their elements at runtime.
  let foldl_normalized: Vec<Arc<CalcitTypeAnnotation>>;
  let arg_tys: &[Arc<CalcitTypeAnnotation>] = if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
    && let Some(coll) = arg_tys.first()
  {
    let elem = match ctx.env.unfold_type_alias(coll, ctx.ns).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])))),
      CalcitTypeAnnotation::Set(item) => Some(item.clone()),
      _ => None,
    };
    match elem {
      Some(elem) => {
        let mut normalized = arg_tys.to_vec();
        normalized[0] = Arc::new(CalcitTypeAnnotation::List(elem));
        foldl_normalized = normalized;
        &foldl_normalized
      }
      None => arg_tys,
    }
  } else {
    arg_tys
  };

  // Handle collection/ref/equality procs with exact structural rules matching `typed_ir`.
  match proc {
    CalcitProc::List => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(CalcitTypeAnnotation::List(elem)));
    }
    CalcitProc::Set => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(CalcitTypeAnnotation::Set(elem)));
    }
    CalcitProc::AtomDeref => {
      let first = arg_tys.first()?;
      let unfolded = ctx.env.unfold_type_alias(first, ctx.ns);
      match unfolded.as_ref() {
        CalcitTypeAnnotation::Ref(inner, _) => return Some(inner.clone()),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`deref` (`@`) expects `Ref<T>`, got `{}`", first.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::Ref => {
      let first = arg_tys.first()?;
      // A fresh cell may be allocated at the annotated `Ref<U>` when the initial value fits `U`;
      // `Ref` itself stays invariant once allocated.
      if let CalcitTypeAnnotation::Ref(expected_inner, _) = ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref()
        && !contains_dynamic_type(expected_inner)
        && ctx.env.is_subtype(first, expected_inner, ctx.ns)
      {
        return Some(expected_ret_hint.clone());
      }
      return Some(Arc::new(CalcitTypeAnnotation::Ref(first.clone(), Default::default())));
    }
    CalcitProc::NativeListNth => {
      let list_arg = arg_tys.first()?;
      let idx_arg = arg_tys.get(1)?;
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&list:nth` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      let unfolded_list = ctx.env.unfold_type_alias(list_arg, ctx.ns);
      match unfolded_list.as_ref() {
        CalcitTypeAnnotation::List(elem) => return Some(elem.clone()),
        CalcitTypeAnnotation::Tuple(items) => {
          if let Some(TypedExprKind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|a| a.get(1)).map(|e| &e.kind) {
            if *n >= 0.0 && n.fract() == 0.0 {
              if let Some(slot) = items.get(*n as usize) {
                return Some(slot.clone());
              }
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!("`&list:nth` tuple index {n} out of bounds for tuple of length {}", items.len()),
              );
              return None;
            }
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!("`&list:nth` tuple index `{n}` must be a non-negative integer"),
            );
            return None;
          }
          return join_homogeneous_elements(ctx, label, items, errors);
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&list:nth` expects `List<T>`, got `{}`", list_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeListFirst | CalcitProc::NativeListLast => {
      let list_arg = arg_tys.first()?;
      let unfolded_list = ctx.env.unfold_type_alias(list_arg, ctx.ns);
      match unfolded_list.as_ref() {
        CalcitTypeAnnotation::List(elem) => return Some(core_option_type(elem.clone())),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("{label} expects `List<T>`, got `{}`", list_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapGet => {
      let map_arg = arg_tys.first()?;
      let key_arg = arg_tys.get(1)?;
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          // An empty `Map<Never, Never>` accepts any closed key and yields `none`.
          let key_ok = if ctx.allow_decode_dyn && matches!(k_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
            true
          } else if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) {
            !contains_dynamic_type(key_arg)
          } else {
            ctx.env.is_subtype(key_arg, k_ty, ctx.ns)
          };
          if !key_ok {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&map:get` key synthesizes `{}`, expected map key type `{}`",
                key_arg.to_brief_string(),
                k_ty.to_brief_string()
              ),
            );
          }
          return Some(core_option_type(v_ty.clone()));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:get` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapAssoc => {
      let map_arg = arg_tys.first()?;
      let rest = &arg_tys[1..];
      if !rest.len().is_multiple_of(2) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&map:assoc` expects key/value pairs after map, got {} extra arg(s)", rest.len()),
        );
        return None;
      }
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          let mut cur_k = k_ty.clone();
          let mut cur_v = v_ty.clone();
          for pair in rest.as_chunks::<2>().0 {
            cur_k = if ctx.allow_decode_dyn && matches!(k_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              cur_k
            } else {
              match ctx.env.join_types(&cur_k, &pair[0], ctx.ns) {
                Some(joined) if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) || ctx.env.is_subtype(&pair[0], k_ty, ctx.ns) => {
                  joined
                }
                _ => {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`&map:assoc` key `{}` is incompatible with map key `{}`",
                      pair[0].to_brief_string(),
                      k_ty.to_brief_string()
                    ),
                  );
                  cur_k
                }
              }
            };
            cur_v = if ctx.allow_decode_dyn && matches!(v_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              cur_v
            } else {
              match ctx.env.join_types(&cur_v, &pair[1], ctx.ns) {
                Some(joined) if matches!(v_ty.as_ref(), CalcitTypeAnnotation::Never) || ctx.env.is_subtype(&pair[1], v_ty, ctx.ns) => {
                  joined
                }
                _ => {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`&map:assoc` value `{}` is incompatible with map value `{}`",
                      pair[1].to_brief_string(),
                      v_ty.to_brief_string()
                    ),
                  );
                  cur_v
                }
              }
            };
          }
          return Some(Arc::new(CalcitTypeAnnotation::Map(cur_k, cur_v)));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:assoc` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapDissoc => {
      let map_arg = arg_tys.first()?;
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, _) => {
          for key_arg in &arg_tys[1..] {
            let key_ok = if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) {
              !contains_dynamic_type(key_arg)
            } else {
              ctx.env.is_subtype(key_arg, k_ty, ctx.ns)
            };
            if !key_ok {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "`&map:dissoc` key `{}` is incompatible with map key `{}`",
                  key_arg.to_brief_string(),
                  k_ty.to_brief_string()
                ),
              );
            }
          }
          return Some(map_arg.clone());
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:dissoc` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeListCount => {
      let coll_arg = arg_tys.first()?;
      let expanded = ctx.env.unfold_type_alias(coll_arg, ctx.ns);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => {
          return Some(Arc::new(CalcitTypeAnnotation::Number));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&list:count` expects `List<T>` or `Tuple`, got `{}`", coll_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeBufListToList => {
      let buf_arg = arg_tys.first()?;
      if !ctx.env.is_subtype(buf_arg, &CalcitTypeAnnotation::BufList, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&buf-list:to-list` expects `BufList`, got `{}`", buf_arg.to_brief_string()),
        );
        return None;
      }
      if let Some(TypedExprKind::Local { sym, idx }) = raw_args.and_then(|a| a.first()).map(|e| &e.kind)
        && let Some(elem_ty) = scope.get(&(Arc::from(format!("#buflist:{sym}")), *idx))
      {
        return Some(Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())));
      }
    }
    CalcitProc::NativeStructCount => {
      let s_arg = arg_tys.first()?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:count` expects struct, got `{}`", s_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Number));
    }
    CalcitProc::NativeStructGetName => {
      let s_arg = arg_tys.first()?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:get-name` expects struct, got `{}`", s_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeStructFieldTag => {
      let s_arg = arg_tys.first()?;
      let idx_arg = arg_tys.get(1)?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:field-tag` expects struct, got `{}`", s_arg.to_brief_string()),
        );
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:field-tag` expects `Number` index, got `{}`", idx_arg.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeStructMatches => {
      let a = arg_tys.first()?;
      let b = arg_tys.get(1)?;
      let is_struct = |t: &CalcitTypeAnnotation| is_any_struct_type(t) || ctx.env.resolve_struct(t, ctx.ns).is_some();
      // The second operand names the target struct: a `StructDef` value (or another struct value).
      let is_struct_def = |t: &CalcitTypeAnnotation| {
        matches!(t, CalcitTypeAnnotation::StructDef(_))
          || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct-def"))
      };
      let b_unfolded = ctx.env.unfold_type_alias(b, ctx.ns);
      if !is_struct(a) || !(is_struct_def(&b_unfolded) || is_struct(&b_unfolded)) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "`&struct:matches?` expects struct operands, got `{}` and `{}`",
            a.to_brief_string(),
            b.to_brief_string()
          ),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeStructContains => {
      let a = arg_tys.first()?;
      if !is_any_struct_type(a) && ctx.env.resolve_struct(a, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:contains?` expects struct receiver, got `{}`", a.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeStructDefinition => {
      let a = arg_tys.first()?;
      if let Some((struct_def, _)) = ctx.env.resolve_struct(a, ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&struct:definition` expects nominal struct, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeStructToMap => {
      let a = arg_tys.first()?;
      if let Some((struct_def, type_args)) = ctx.env.resolve_struct(a, ctx.ns) {
        let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();
        let field_tys: Vec<Arc<CalcitTypeAnnotation>> = struct_def
          .field_types
          .iter()
          .map(|ft| {
            if bindings.is_empty() {
              ft.clone()
            } else {
              ft.substitute_type_vars(&bindings)
            }
          })
          .collect();
        let mut field_join_errs = Vec::new();
        if let Some(val_ty) = join_homogeneous_elements(ctx, label, &field_tys, &mut field_join_errs)
          && field_join_errs.is_empty()
        {
          return Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)));
        }
        if ctx.allow_decode_dyn {
          return Some(Arc::new(CalcitTypeAnnotation::Map(
            Arc::new(CalcitTypeAnnotation::Tag),
            Arc::new(CalcitTypeAnnotation::Dynamic),
          )));
        }
        errors.extend(field_join_errs);
        return None;
      }
      let unfolded_a = ctx.env.unfold_type_alias(a, ctx.ns);
      if ctx.allow_decode_dyn && is_any_struct_type(&unfolded_a) {
        return Some(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        )));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&struct:to-map` expects nominal struct, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeStructTryToMap => {
      let _ = arg_tys.first()?;
      if ctx.allow_decode_dyn {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        ))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::DynamicLeakage,
        "`&struct:try-to-map` returns `Option (Map Tag Dynamic)` and must be isolated with `(:open :decode)`",
      );
      return None;
    }
    CalcitProc::NativeStructTryWith => {
      if arg_tys.len() < 3 || !(arg_tys.len() - 1).is_multiple_of(2) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "`&struct:try-with` expects a struct and one or more key/value pairs, got {} argument(s)",
            arg_tys.len()
          ),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![arg_tys[0].clone(), Arc::new(CalcitTypeAnnotation::String)]),
      )));
    }
    CalcitProc::NativeEnumDefinition => {
      let a = arg_tys.first()?;
      let unfolded_a = ctx.env.unfold_type_alias(a, ctx.ns);
      if let Some((enum_def, _)) = ctx.env.resolve_enum(&unfolded_a, ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))));
      }
      let is_enum_union = match unfolded_a.as_ref() {
        CalcitTypeAnnotation::TypeRef(name, _) => {
          ctx
            .env
            .resolve_union_members_flat(name.as_ref(), ctx.ns)
            .is_some_and(|(_, members)| {
              !members.is_empty()
                && members
                  .iter()
                  .all(|m| ctx.env.resolve_enum(m, ctx.ns).is_some() || is_any_enum_type(m))
            })
        }
        _ => false,
      };
      if is_any_enum_type(&unfolded_a) || is_enum_union {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(
          EdnTag::new("enum-def"),
        ))))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&enum:definition` expects enum, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeEnum => {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }
    CalcitProc::NativeEnumCount => {
      let e_arg = arg_tys.first()?;
      let trusted_core_typevar =
        matches!(e_arg.as_ref(), CalcitTypeAnnotation::TypeVar(_)) && matches!(ctx.ns, CORE_NS | crate::calcit::CALCIT_INTERNAL_NS);
      if !is_any_enum_type(e_arg) && !trusted_core_typevar && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:count` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Number));
    }
    CalcitProc::NativeEnumAssoc => {
      if arg_tys.len() != 3 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&enum:assoc` expects 3 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      let e_arg = &arg_tys[0];
      let idx_arg = &arg_tys[1];
      let val_arg = &arg_tys[2];
      if !is_any_enum_type(e_arg) && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:assoc` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:assoc` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
      if lit_idx == Some(0) {
        if !ctx.env.is_subtype(val_arg, &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&enum:assoc` at index 0 expects `Tag`, got `{}`", val_arg.to_brief_string()),
          );
        }
      } else if let Some((enum_def, type_args)) = ctx.env.resolve_enum(e_arg, ctx.ns)
        && !is_anonymous_enum_def(&enum_def)
      {
        let subst = build_enum_type_var_subst(&enum_def, &type_args);
        if let Some(k) = lit_idx {
          let slot = k - 1;
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if slot_tys.is_empty() {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidEnumOp,
              format!("`&enum:assoc` index {k} is out of range for enum `{}`", enum_def.name()),
            );
            return None;
          }
          if !slot_tys.iter().all(|st| ctx.env.is_subtype(val_arg, st, ctx.ns)) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&enum:assoc` payload `{}` is incompatible with slot #{slot} of `{}`",
                val_arg.to_brief_string(),
                enum_def.name()
              ),
            );
          }
        } else {
          let all_slots: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .flat_map(|v| v.payload_types().iter().map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if !all_slots.is_empty()
            && !ctx.env.is_subtype(val_arg, &CalcitTypeAnnotation::Tag, ctx.ns)
            && !all_slots.iter().all(|st| ctx.env.is_subtype(val_arg, st, ctx.ns))
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&enum:assoc` payload `{}` is incompatible with variant payload slots of `{}`",
                val_arg.to_brief_string(),
                enum_def.name()
              ),
            );
          }
        }
      }
      return Some(e_arg.clone());
    }
    CalcitProc::NativeEnumNth => {
      if arg_tys.len() != 2 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&enum:nth` expects 2 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      let e_arg = &arg_tys[0];
      let idx_arg = &arg_tys[1];
      if !is_any_enum_type(e_arg) && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:nth` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:nth` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
      if lit_idx == Some(0) {
        if let Some(TypedExpr {
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeEnum,
            args: ctor_args,
          },
          ..
        }) = raw_args.and_then(|a| a.first())
          && let Some(head_arg) = ctor_args.first()
        {
          return Some(head_arg.ty.clone());
        }
        return Some(Arc::new(CalcitTypeAnnotation::Tag));
      }
      if let Some((enum_def, type_args)) = ctx.env.resolve_enum(e_arg, ctx.ns) {
        let subst = build_enum_type_var_subst(&enum_def, &type_args);
        if let Some(k) = lit_idx {
          let slot = k - 1;
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if slot_tys.is_empty() {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidEnumOp,
              format!("`&enum:nth` index {k} is out of range for enum `{}`", enum_def.name()),
            );
            return None;
          }
          return join_homogeneous_elements(ctx, label, &slot_tys, errors);
        }
        if enum_def.variants().len() == 1 && !enum_def.variants()[0].payload_types().is_empty() {
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def.variants()[0]
            .payload_types()
            .iter()
            .map(|pt| substitute_enum_slot_ty(pt, &subst))
            .collect();
          return join_homogeneous_elements(ctx, label, &slot_tys, errors);
        }
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::InvalidEnumOp,
        format!(
          "`&enum:nth` on `{}` cannot statically synthesize a closed slot type without `match`",
          e_arg.to_brief_string()
        ),
      );
      return None;
    }
    CalcitProc::FormatCirru | CalcitProc::FormatCirruOneLiner => {
      let min_args = 1;
      let max_args = if proc == CalcitProc::FormatCirru { 2 } else { 1 };
      if arg_tys.len() < min_args || arg_tys.len() > max_args {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects {min_args}..{max_args} argument(s), got {}", arg_tys.len()),
        );
        return None;
      }
      let tree_ty = &arg_tys[0];
      if !ctx.allow_decode_dyn && contains_dynamic_type(tree_ty) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} argument #0 carries unsealed dynamic type `{}`", tree_ty.to_brief_string()),
        );
        return None;
      }
      if !matches!(
        ctx.env.unfold_type_alias(tree_ty, ctx.ns).as_ref(),
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
      ) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #0 synthesizes `{}`, expected `List` or `Tuple`",
            tree_ty.to_brief_string()
          ),
        );
        return None;
      }
      if let Some(opt_ty) = arg_tys.get(1)
        && !ctx.env.is_subtype(opt_ty, &CalcitTypeAnnotation::Bool, ctx.ns)
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} argument #1 synthesizes `{}`, expected `Bool`", opt_ty.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::String));
    }
    CalcitProc::NativeImplNew => {
      if arg_tys.is_empty() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects at least 1 argument, got 0"),
        );
        return None;
      }
      if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} carries unsealed `Dynamic` operand"),
        );
        return None;
      }
      fn is_valid_impl_head_type(env: &CoreLintEnv<'_>, ty: &Arc<CalcitTypeAnnotation>, ns: &str, depth: usize) -> bool {
        if depth > 32 {
          return false;
        }
        let unfolded = env.unfold_type_alias(ty, ns);
        match unfolded.as_ref() {
          CalcitTypeAnnotation::Trait(_)
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Symbol
          | CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Never => true,
          CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "trait") => true,
          CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::UnionDef(_)) => {
            let Calcit::UnionDef(u) = c.as_ref() else {
              return false;
            };
            if u.name.ref_str() != "BranchJoin" {
              return false;
            }
            let members = u.members();
            !members.is_empty() && members.iter().all(|m| is_valid_impl_head_type(env, m, ns, depth + 1))
          }
          CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
            if let Some((union_key, members)) = env.resolve_union_members_flat(name, ns) {
              let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns);
              !members.is_empty() && members.iter().all(|m| is_valid_impl_head_type(env, m, decl_ns, depth + 1))
            } else {
              false
            }
          }
          _ => false,
        }
      }
      let valid_head = is_valid_impl_head_type(ctx.env, &arg_tys[0], ctx.ns, 0);
      if !valid_head {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #0 must be a trait or impl name (`Trait`/`Tag`/`Symbol`/`String`), got `{}`",
            arg_tys[0].to_brief_string()
          ),
        );
        return None;
      }
      if matches!(expected_ret_hint.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Impl(_))) {
        return Some(expected_ret_hint.clone());
      }
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("impl"))))));
    }
    CalcitProc::NativeListFoldlShortcut => {
      if arg_tys.len() != 4 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects 4 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} carries unsealed `Dynamic` operand"),
        );
        return None;
      }
      let coll_unfolded = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
      let elem_ty = match (proc, coll_unfolded.as_ref()) {
        (_, CalcitTypeAnnotation::List(elem)) => elem.clone(),
        (CalcitProc::NativeListFoldlShortcut, CalcitTypeAnnotation::Set(elem)) => elem.clone(),
        (CalcitProc::NativeListFoldlShortcut, CalcitTypeAnnotation::Map(k, v)) => {
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])))
        }
        (_, CalcitTypeAnnotation::Tuple(slots)) => {
          if slots.is_empty() {
            Arc::new(CalcitTypeAnnotation::Never)
          } else {
            join_homogeneous_elements(ctx, label, slots, errors)?
          }
        }
        (_, CalcitTypeAnnotation::Never) => Arc::new(CalcitTypeAnnotation::Never),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} collection argument must be a compatible collection, got `{}`",
              arg_tys[0].to_brief_string()
            ),
          );
          return None;
        }
      };
      let init_ty = arg_tys[1].clone();
      let default_ty = arg_tys[2].clone();
      let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[3], ctx.ns) else {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} reducer must have `Fn` type, got `{}`", arg_tys[3].to_brief_string()),
        );
        return None;
      };
      if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "{label} reducer must accept exactly 2 arguments (accumulator, element), got `{}`",
            arg_tys[3].to_brief_string()
          ),
        );
        return None;
      }
      let (cont_tys, initial_shortcut_tys) = raw_args
        .and_then(|rs| rs.get(3))
        .map(|reducer_expr| collect_shortcut_payload_types(ctx, reducer_expr, &cb_sig, &init_ty, &elem_ty, scope))
        .unwrap_or_default();
      let acc_hint_ty = if !cont_tys.is_empty() {
        let mut acc_candidates = Vec::with_capacity(1 + cont_tys.len());
        acc_candidates.push(init_ty.clone());
        acc_candidates.extend(cont_tys);
        let mut scratch_errs = Vec::new();
        join_nullable_aware(ctx, label, &acc_candidates, &mut scratch_errs).unwrap_or_else(|| init_ty.clone())
      } else {
        init_ty.clone()
      };
      let expected_cb_sig = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![acc_hint_ty.clone(), elem_ty.clone()],
        return_type: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      };
      let eff_cb: CalcitFnTypeAnnotation = if !cb_sig.generics.is_empty() {
        let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &expected_cb_sig, &HashSet::new(), 3, true) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} polymorphic reducer `{}` failed constraints for `({}, {})`",
              arg_tys[3].to_brief_string(),
              acc_hint_ty.to_brief_string(),
              elem_ty.to_brief_string()
            ),
          );
          return None;
        };
        inst
      } else {
        cb_sig.as_ref().clone()
      };
      let shortcut_tys = raw_args
        .and_then(|rs| rs.get(3))
        .map(|reducer_expr| collect_shortcut_payload_types(ctx, reducer_expr, &cb_sig, &eff_cb.arg_types[0], &elem_ty, scope).1)
        .unwrap_or(initial_shortcut_tys);
      let mut res_candidates = Vec::with_capacity(1 + shortcut_tys.len());
      res_candidates.push(default_ty.clone());
      res_candidates.extend(shortcut_tys);
      let mut res_scratch_errs = Vec::new();
      let res_ty = join_nullable_aware(ctx, label, &res_candidates, &mut res_scratch_errs).unwrap_or(default_ty);
      if !ctx.env.is_subtype(&init_ty, &eff_cb.arg_types[0], ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer parameter #0 expects `{}`, initializer synthesizes `{}`",
            eff_cb.arg_types[0].to_brief_string(),
            init_ty.to_brief_string()
          ),
        );
      }
      if !ctx.env.is_subtype(&elem_ty, &eff_cb.arg_types[1], ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer parameter #1 expects `{}`, element synthesizes `{}`",
            eff_cb.arg_types[1].to_brief_string(),
            elem_ty.to_brief_string()
          ),
        );
      }
      if !matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never)
        && !is_any_enum_type(&eff_cb.return_type)
        && ctx.env.resolve_enum(&eff_cb.return_type, ctx.ns).is_none()
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer must return an enum (`:: bool acc`), got `{}`",
            eff_cb.return_type.to_brief_string()
          ),
        );
      }
      if let Some(reducer_expr) = raw_args.and_then(|rs| rs.get(3))
        && typed_shortcut_payload_is_proven(ctx, reducer_expr, &eff_cb, &eff_cb.arg_types[0], &res_ty, &init_ty, &elem_ty, scope)
      {
        return Some(res_ty);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    }
    CalcitProc::TypeOf => {
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeEquals | CalcitProc::Identical => {
      // `&=` and `identical?` are open value-level comparisons over any two closed static types
      // (unlike trait-bounded `=`); only unsealed `Dynamic` operands are rejected.
      if let (Some(a), Some(b)) = (arg_tys.first(), arg_tys.get(1))
        && !ctx.allow_decode_dyn
        && (contains_dynamic_type(a) || contains_dynamic_type(b))
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "{label} compares unsealed dynamic operands `{}` and `{}`",
            a.to_brief_string(),
            b.to_brief_string()
          ),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeFsReadDir => {
      let r_proto = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
      let p_proto = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
      for (idx, actual_arg) in [(2usize, &arg_tys[2]), (3usize, &arg_tys[3])] {
        if !ctx.env.is_subtype(actual_arg, &CalcitTypeAnnotation::String, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("{label} argument #{idx} expects `String`, got `{}`", actual_arg.to_brief_string()),
          );
        }
      }
      if let Some(recursive_arg) = arg_tys.get(4)
        && !ctx.env.is_subtype(recursive_arg, &CalcitTypeAnnotation::Bool, ctx.ns)
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} argument #4 expects `Bool`, got `{}`", recursive_arg.to_brief_string()),
        );
      }
      if let Some(ret_ty) = crate::typed_ir::synthesize_fs_read_dir_type_from_prototypes(&r_proto, &p_proto) {
        return Some(ret_ty);
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} expects `(Result-enum-def, FsPath-struct-def, ...)` prototypes, got `({}, {})`",
          arg_tys[0].to_brief_string(),
          arg_tys[1].to_brief_string()
        ),
      );
      return None;
    }
    CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    _ => {}
  }

  let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
  if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&core_key)
    && let Some(fn_sig) = core_schema.resolve_to_fn()
  {
    return check_fn_signature_call(ctx, &fn_sig, proc.arity(), true, arg_tys, expected_ret_hint, label, errors);
  }

  if let Some(proc_sig) = proc.get_type_signature() {
    for (idx, (actual_arg, expected_arg)) in arg_tys.iter().zip(proc_sig.arg_types.iter()).enumerate() {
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
    return Some(proc_sig.return_type.clone());
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::UnresolvedGlobal,
    format!("{label} has no static signature available in Typed Core"),
  );
  None
}

pub(super) fn compute_dissoc_in_lint_type(
  env: &CoreLintEnv<'_>,
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  current_ns: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  compute_dissoc_in_lint_type_inner(env, coll_ty, steps, current_ns, false)
}

pub(super) fn compute_dissoc_in_lint_type_inner(
  env: &CoreLintEnv<'_>,
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  current_ns: &str,
  is_nested: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let is_raising_leaf = |t: &CalcitTypeAnnotation| {
    matches!(
      t,
      CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
        | CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Fn(_)
        | CalcitTypeAnnotation::Struct(..)
        | CalcitTypeAnnotation::StructValue(_)
    ) || env.resolve_struct(t, current_ns).is_some()
  };

  fn may_reach_nested_tuple(
    env: &CoreLintEnv<'_>,
    ty: &Arc<CalcitTypeAnnotation>,
    ns: &str,
    active_refs: &mut HashSet<String>,
    depth: usize,
  ) -> bool {
    if depth > 32 {
      return true;
    }
    if let Some((enum_def, type_args)) = env.resolve_enum(ty, ns) {
      if is_anonymous_enum_def(&enum_def) || enum_def.generics().len() != type_args.len() {
        return true;
      }
      let enum_ns = enum_def
        .definition_ref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or(ns);
      let bindings: HashMap<_, _> = enum_def.generics().iter().cloned().zip(type_args).collect();
      return enum_def.variants_in_declaration_order().into_iter().any(|variant| {
        variant.payload_types.iter().any(|payload| {
          let qualified = env.qualify_type_refs_in_ns(payload, enum_ns);
          let instantiated = qualified.substitute_type_vars(&bindings);
          may_reach_nested_tuple(env, &instantiated, ns, active_refs, depth + 1)
        })
      });
    }
    if let CalcitTypeAnnotation::TypeRef(name, args) = ty.as_ref()
      && args.is_empty()
    {
      let ref_key = format!("{ns}::{name}");
      if !active_refs.insert(ref_key) {
        return false;
      }
      let unfolded = env.unfold_type_alias(ty, ns);
      return match unfolded.as_ref() {
        CalcitTypeAnnotation::Tuple(_) => true,
        CalcitTypeAnnotation::Map(_, v) => may_reach_nested_tuple(env, v, ns, active_refs, depth + 1),
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => {
          may_reach_nested_tuple(env, elem, ns, active_refs, depth + 1)
        }
        CalcitTypeAnnotation::TypeRef(u_name, u_args) => {
          if env.resolve_struct(&unfolded, ns).is_some() {
            false
          } else if u_args.is_empty()
            && let Some((union_key, members)) = env.resolve_union_members_flat(u_name, ns)
          {
            let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns).to_owned();
            if !active_refs.insert(union_key) {
              return false;
            }
            members
              .iter()
              .any(|m| may_reach_nested_tuple(env, m, &decl_ns, active_refs, depth + 1))
          } else {
            true
          }
        }
        _ => may_reach_nested_tuple(env, &unfolded, ns, active_refs, depth + 1),
      };
    }
    let unfolded = env.unfold_type_alias(ty, ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Tuple(_) => true,
      CalcitTypeAnnotation::Map(_, v) => may_reach_nested_tuple(env, v, ns, active_refs, depth + 1),
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => {
        may_reach_nested_tuple(env, elem, ns, active_refs, depth + 1)
      }
      CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::CirruQuote
      | CalcitTypeAnnotation::Fn(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Ref(_, _)
      | CalcitTypeAnnotation::Struct(..)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::Never => false,
      CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::UnionDef(_)) => {
        let Calcit::UnionDef(u) = c.as_ref() else {
          return true;
        };
        u.members()
          .iter()
          .any(|m| may_reach_nested_tuple(env, m, ns, active_refs, depth + 1))
      }
      CalcitTypeAnnotation::TypeRef(name, args) => {
        if env.resolve_struct(&unfolded, ns).is_some() {
          false
        } else if args.is_empty()
          && let Some((union_key, members)) = env.resolve_union_members_flat(name, ns)
        {
          let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns).to_owned();
          if !active_refs.insert(union_key) {
            return false;
          }
          members
            .iter()
            .any(|m| may_reach_nested_tuple(env, m, &decl_ns, active_refs, depth + 1))
        } else {
          true
        }
      }
      _ => true,
    }
  }

  let unfolded = env.unfold_type_alias(coll_ty, current_ns);
  match steps {
    Some(0) => Some(coll_ty.clone()),
    Some(1) => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) => Some(coll_ty.clone()),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .cloned()
        .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    Some(n) => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(k, v) => {
        let next_v = compute_dissoc_in_lint_type_inner(env, v, Some(n - 1), current_ns, true)?;
        if next_v == *v {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), next_v)))
        }
      }
      CalcitTypeAnnotation::List(elem) => {
        let next_elem = compute_dissoc_in_lint_type_inner(env, elem, Some(n - 1), current_ns, true)?;
        if next_elem == *elem {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(next_elem)))
        }
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let item = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
        let next_item = compute_dissoc_in_lint_type_inner(env, item, Some(n - 1), current_ns, true)?;
        if next_item == *item {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![next_item; slots.len()]))))
        }
      }
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    None => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_)
        if !may_reach_nested_tuple(env, coll_ty, current_ns, &mut HashSet::new(), 0) =>
      {
        Some(coll_ty.clone())
      }
      _ => None,
    },
  }
}
