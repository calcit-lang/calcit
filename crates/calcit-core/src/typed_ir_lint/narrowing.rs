//! Control-flow type narrowing for `if` conditions and branch join fallback logic.

use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral, TypedTypeValue};

use super::defs::{FnVerifyCtx, LocalScope};
use super::env::CoreLintEnv;
use super::subtype::{
  contains_dynamic_type, is_any_enum_type, is_any_fn_type, is_any_struct_type, same_enum_identity, same_struct_identity,
};

pub(super) fn set_narrowed_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, narrowed_ty: Arc<CalcitTypeAnnotation>) {
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  scope.insert((sym.clone(), idx), narrowed_ty);
  scope.insert((Arc::from(format!("#narrowed:{sym}")), idx), Arc::new(CalcitTypeAnnotation::Bool));
}

pub(super) fn extract_def_ref_pair(expr: &TypedExpr) -> Option<(String, String)> {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => Some((ns.to_string(), def.to_string())),
    TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)) => s
      .definition_ref
      .as_deref()
      .and_then(|r| r.split_once('/').map(|(n, d)| (n.to_owned(), d.to_owned()))),
    TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => e
      .definition_ref()
      .and_then(|r| r.split_once('/').map(|(n, d)| (n.to_owned(), d.to_owned()))),
    _ => None,
  }
}

/// Data-shape JSON emitted for the `FfiResource` union member guard
/// (`result:ok? (try-decode-map-as v 'FfiResource)`).
pub(super) const FFI_RESOURCE_SHAPE_JSON: &str = r#"{"root":0,"nodes":[{"k":"ffi_resource"}]}"#;

/// Narrow a primitive runtime predicate (`number?`, `string?`, ...): pick the unique matching union
/// member, or narrow a type variable (and `Dynamic` at a decode boundary) to the primitive itself.
pub(super) fn narrow_primitive_guard<F>(
  ctx: &FnVerifyCtx<'_, '_>,
  bound_ty: &CalcitTypeAnnotation,
  primitive: CalcitTypeAnnotation,
  pred: F,
) -> Option<Arc<CalcitTypeAnnotation>>
where
  F: Fn(&CalcitTypeAnnotation) -> bool,
{
  find_union_member_by_kind(ctx.env, bound_ty, ctx.ns, pred).or_else(|| match ctx.env.unfold_raw(bound_ty, ctx.ns).as_ref() {
    CalcitTypeAnnotation::TypeVar(_) => Some(Arc::new(primitive)),
    CalcitTypeAnnotation::Dynamic if ctx.allow_decode_dyn => Some(Arc::new(primitive)),
    _ => None,
  })
}

pub(super) fn find_union_member_by_kind<F>(
  env: &CoreLintEnv<'_>,
  bound_ty: &CalcitTypeAnnotation,
  current_ns: &str,
  pred: F,
) -> Option<Arc<CalcitTypeAnnotation>>
where
  F: Fn(&CalcitTypeAnnotation) -> bool,
{
  let unfolded = env.unfold_raw(bound_ty, current_ns);
  let CalcitTypeAnnotation::TypeRef(name, args) = unfolded.as_ref() else {
    return None;
  };
  if !args.is_empty() {
    return None;
  }
  let (_, members) = env.resolve_union_members_flat(name, current_ns)?;
  let unfolded_members: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> =
    members.into_iter().map(|m| (env.unfold_type_alias(&m, current_ns), m)).collect();
  // A member whose runtime shape may overlap any guard makes every narrowing ambiguous.
  if unfolded_members.iter().any(|(um, _)| {
    matches!(
      um.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::DynTrait(_) | CalcitTypeAnnotation::Any
    )
  }) {
    return None;
  }
  // Narrow only when exactly one distinct member matches the runtime guard.
  let mut found: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  for (um, m) in unfolded_members {
    if pred(&um) && !found.iter().any(|f| env.types_equivalent(f, &m, current_ns)) {
      found.push(m);
    }
  }
  if found.len() == 1 { found.pop() } else { None }
}

pub(super) fn apply_union_complement_narrowing(
  env: &CoreLintEnv<'_>,
  current_ns: &str,
  base_scope: &LocalScope,
  then_scope: &LocalScope,
  else_scope: &mut LocalScope,
) {
  let mut narrowed_vars = Vec::new();
  for (key, idx) in then_scope.keys() {
    let Some(sym) = key.strip_prefix("#narrowed:") else {
      continue;
    };
    let sym_arc: Arc<str> = Arc::from(sym);
    if else_scope.contains_key(&(key.clone(), *idx)) {
      continue;
    }
    let Some(bound_ty) = base_scope.get(&(sym_arc.clone(), *idx)) else {
      continue;
    };
    let Some(matched_ty) = then_scope.get(&(sym_arc.clone(), *idx)) else {
      continue;
    };
    if env.types_equivalent(bound_ty, matched_ty, current_ns) {
      continue;
    }
    narrowed_vars.push((sym_arc, *idx, bound_ty.clone(), matched_ty.clone()));
  }

  for (sym, idx, bound_ty, matched_ty) in narrowed_vars {
    let unfolded = env.unfold_raw(&bound_ty, current_ns);
    let CalcitTypeAnnotation::TypeRef(name, args) = unfolded.as_ref() else {
      continue;
    };
    if !args.is_empty() {
      continue;
    }
    let Some((_, members)) = env.resolve_union_members_flat(name, current_ns) else {
      continue;
    };
    let unfolded_members: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> =
      members.into_iter().map(|m| (env.unfold_type_alias(&m, current_ns), m)).collect();
    if unfolded_members.iter().any(|(um, _)| {
      matches!(
        um.as_ref(),
        CalcitTypeAnnotation::Dynamic
          | CalcitTypeAnnotation::TypeVar(_)
          | CalcitTypeAnnotation::DynTrait(_)
          | CalcitTypeAnnotation::Any
      )
    }) {
      continue;
    }
    let prefix = format!("#union_excluded:{sym}:");
    let mut excluded: Vec<Arc<CalcitTypeAnnotation>> = else_scope
      .iter()
      .filter(|((k, i), _)| *i == idx && k.starts_with(&prefix))
      .map(|(_, ty)| ty.clone())
      .collect();
    let next_index = excluded.len();
    excluded.push(matched_ty.clone());
    else_scope.insert((Arc::from(format!("{prefix}{next_index}")), idx), matched_ty);

    let mut remaining: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
    for (_, m) in unfolded_members {
      if !excluded.iter().any(|ex| env.types_equivalent(ex, &m, current_ns))
        && !remaining.iter().any(|r| env.types_equivalent(r, &m, current_ns))
      {
        remaining.push(m);
      }
    }
    if remaining.len() == 1 {
      set_narrowed_local(else_scope, &sym, idx, remaining.pop().expect("single remaining member"));
    }
  }
}

pub(super) fn narrow_scopes_for_if(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  let (then_scope, mut else_scope) = narrow_scopes_for_if_inner(ctx, cond, scope);
  apply_union_complement_narrowing(ctx.env, ctx.ns, scope, &then_scope, &mut else_scope);
  (then_scope, else_scope)
}

pub(super) fn narrow_scopes_for_if_inner(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  let mut then_scope = scope.clone();
  let mut else_scope = scope.clone();
  let env = ctx.env;
  let ns = ctx.ns;

  // 0. Negated guard (`not P`): swap narrowed `then` and `else` environments.
  match &cond.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => {
      let (inner_then, inner_else) = narrow_scopes_for_if(ctx, &args[0], scope);
      return (inner_else, inner_then);
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => {
      let (inner_then, inner_else) = narrow_scopes_for_if(ctx, &args[0], scope);
      return (inner_else, inner_then);
    }
    _ => {}
  }

  // 1. Compound union nominal guards lowered by `union_types.rs`:
  //    `(if (&struct? v) (&struct:matches? v TargetStruct) false)`
  //    `(if (&enum? v) (&= (&enum:definition v) (Option :some TargetEnum)) false)`
  if let TypedExprKind::If {
    cond: outer_cond,
    then_branch: inner_cond,
    else_branch,
  } = &cond.kind
    && matches!(&else_branch.kind, TypedExprKind::Literal(TypedLiteral::Bool(false)))
  {
    if let TypedExprKind::CallProc {
      proc: CalcitProc::StructQuestion,
      args,
    } = &outer_cond.kind
      && let Some(TypedExprKind::Local { sym, idx }) = args.first().map(|e| &e.kind)
      && let TypedExprKind::CallProc {
        proc: CalcitProc::NativeStructMatches,
        args: inner_args,
      } = &inner_cond.kind
      && inner_args.len() == 2
      && matches!(&inner_args[0].kind, TypedExprKind::Local { sym: s2, idx: i2 } if s2 == sym && i2 == idx)
      && let Some((def_ns, def_name)) = extract_def_ref_pair(&inner_args[1])
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let full = format!("{def_ns}/{def_name}");
      let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
        env
          .resolve_struct(m, ns)
          .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some(full.as_str()) || s.name.ref_str() == def_name)
      })
      .or_else(|| {
        // Without a union member, only a non-generic struct has a unique static type.
        env
          .lookup_struct_by_name(&full, ns)
          .filter(|s| s.generics.is_empty())
          .map(|s| Arc::new(CalcitTypeAnnotation::StructValue(s)))
      });
      if let Some(target_ty) = narrowed {
        set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      }
      return (then_scope, else_scope);
    }

    if let TypedExprKind::CallProc {
      proc: CalcitProc::EnumQuestion,
      args,
    } = &outer_cond.kind
      && let Some(TypedExprKind::Local { sym, idx }) = args.first().map(|e| &e.kind)
      && let TypedExprKind::CallProc {
        proc: CalcitProc::NativeEquals,
        args: eq_args,
      } = &inner_cond.kind
      && eq_args.len() == 2
      && matches!(
        &eq_args[0].kind,
        TypedExprKind::CallProc { proc: CalcitProc::NativeEnumDefinition, args: def_args }
          if def_args.len() == 1
            && matches!(&def_args[0].kind, TypedExprKind::Local { sym: s2, idx: i2 } if s2 == sym && i2 == idx)
      )
      && let TypedExprKind::EnumConstruct { variant, payloads, .. } = &eq_args[1].kind
      && variant.ref_str() == "some"
      && payloads.len() == 1
      && let Some((def_ns, def_name)) = extract_def_ref_pair(&payloads[0])
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let full = format!("{def_ns}/{def_name}");
      let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
        env
          .resolve_enum(m, ns)
          .is_some_and(|(e, _)| e.definition_ref().map(AsRef::as_ref) == Some(full.as_str()) || e.name().ref_str() == def_name)
      })
      .or_else(|| {
        // Preserve an existing instantiation of the same enum (e.g. `Option<Number>`) before
        // falling back to `Dynamic` generic arguments on `(:open :decode|:reflect)` boundaries.
        env.lookup_enum_by_name(&full, ns).and_then(|e| {
          let candidate_bound = match env.unfold_type_alias(bound_ty, ns).as_ref() {
            CalcitTypeAnnotation::Nullable(inner, _) => inner.clone(),
            _ => bound_ty.clone(),
          };
          if let Some((existing_e, existing_args)) = env.resolve_enum(&candidate_bound, ns)
            && same_enum_identity(&existing_e, &e)
            && (e.generics().is_empty() || existing_args.len() == e.generics().len())
          {
            return Some(candidate_bound);
          }
          if e.generics().is_empty() {
            Some(Arc::new(CalcitTypeAnnotation::EnumValue(e)))
          } else if ctx.allow_decode_dyn {
            let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
            let dyn_args = vec![dyn_ty; e.generics().len()];
            Some(Arc::new(CalcitTypeAnnotation::Enum(e, Arc::new(dyn_args))))
          } else {
            None
          }
        })
      });
      if let Some(target_ty) = narrowed {
        set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      }
      return (then_scope, else_scope);
    }
  }

  // 2. JS nullish / present guard (`js-nullish?` / `js-present?`).
  if let TypedExprKind::JsHostBoundary(crate::typed_ir::TypedJsHostOp::NullishCheck { value, negate }) = &cond.kind
    && let TypedExprKind::Local { sym, idx } = &value.kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    && let CalcitTypeAnnotation::Nullable(inner, _) = env.unfold_type_alias(bound_ty, ns).as_ref()
  {
    if *negate {
      set_narrowed_local(&mut then_scope, sym, *idx, inner.clone());
    } else {
      set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
    }
    return (then_scope, else_scope);
  }

  // 2b. Direct nominal struct guard (`struct-match` / `&struct:matches? v Target`).
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeStructMatches,
    args,
  } = &cond.kind
    && args.len() == 2
    && let TypedExprKind::Local { sym, idx } = &args[0].kind
    && let Some((def_ns, def_name)) = extract_def_ref_pair(&args[1])
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let full = format!("{def_ns}/{def_name}");
    let target = env.lookup_struct_by_name(&full, ns);
    let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
      env
        .resolve_struct(m, ns)
        .is_some_and(|(s, _)| target.as_ref().is_some_and(|t| same_struct_identity(&s, t)))
    })
    .or_else(|| {
      target
        .filter(|s| s.generics.is_empty())
        .map(|s| Arc::new(CalcitTypeAnnotation::StructValue(s)))
    });
    if let Some(target_ty) = narrowed {
      set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
    }
    return (then_scope, else_scope);
  }

  // 3. `(&= (type-of v) :tag)` runtime tag guard (external-object union member or primitive tag).
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeEquals,
    args,
  } = &cond.kind
    && args.len() == 2
    && let TypedExprKind::CallProc {
      proc: CalcitProc::TypeOf,
      args: typeof_args,
    } = &args[0].kind
    && let Some(TypedExprKind::Local { sym, idx }) = typeof_args.first().map(|e| &e.kind)
    && let TypedExprKind::Literal(TypedLiteral::Tag(t)) = &args[1].kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let narrowed = match t.ref_str() {
      "js-object" => find_union_member_by_kind(env, bound_ty, ns, |m| {
        matches!(m, CalcitTypeAnnotation::JsObject) || env.resolve_trait(m, ns).is_some()
      }),
      "tag" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |m| matches!(m, CalcitTypeAnnotation::Tag)),
      "string" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |m| {
        matches!(m, CalcitTypeAnnotation::String)
      }),
      "number" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |m| {
        matches!(m, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
      }),
      "bool" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |m| {
        matches!(m, CalcitTypeAnnotation::Bool)
      }),
      "symbol" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |m| {
        matches!(m, CalcitTypeAnnotation::Symbol)
      }),
      "nil" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Nil, |m| matches!(m, CalcitTypeAnnotation::Nil)),
      _ => None,
    };
    if let Some(target_ty) = narrowed {
      set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      return (then_scope, else_scope);
    }
  }

  // 4. Direct predicate calls (`bool?`, `list?`, `ref?`, `buffer?`, `cirru-quote?`, `result:ok?`, `nil?`, `some?`).
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &cond.kind
    && callee_ns.as_ref() == CORE_NS
    && args.len() == 1
  {
    if callee_def.as_ref() == "result:ok?"
      && let TypedExprKind::CallDirect {
        callee_ns: dec_ns,
        callee_def: dec_def,
        args: dec_args,
      } = &args[0].kind
      && dec_ns.as_ref() == CORE_NS
      && dec_def.as_ref() == "try-decode-map-as"
      && dec_args.len() == 2
      && matches!(&dec_args[1].kind, TypedExprKind::Literal(TypedLiteral::Str(shape)) if shape.as_ref() == FFI_RESOURCE_SHAPE_JSON)
      && let TypedExprKind::Local { sym, idx } = &dec_args[0].kind
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
      && let Some(narrowed) = find_union_member_by_kind(env, bound_ty, ns, |m| matches!(m, CalcitTypeAnnotation::FfiResource))
    {
      set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
      return (then_scope, else_scope);
    }

    if let TypedExprKind::Local { sym, idx } = &args[0].kind
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let unfolded_bound = env.unfold_type_alias(bound_ty, ns);
      match callee_def.as_ref() {
        "nil?" => {
          if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
            set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
          }
        }
        "some?" => {
          if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
            set_narrowed_local(&mut then_scope, sym, *idx, inner.clone());
          }
        }
        "ref?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Ref(_, _))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "buffer?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Buffer, |t| {
            matches!(t, CalcitTypeAnnotation::Buffer)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "cirru-quote?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::CirruQuote, |t| {
            matches!(t, CalcitTypeAnnotation::CirruQuote)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "list?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| {
            matches!(t, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_))
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                format!("#list_elem_{sym}_{idx}"),
              ))))),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
            );
          }
        }
        "bool?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |t| {
            matches!(t, CalcitTypeAnnotation::Bool)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "number?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |t| {
            matches!(t, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "string?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |t| {
            matches!(t, CalcitTypeAnnotation::String)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "tag?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |t| matches!(t, CalcitTypeAnnotation::Tag))
          {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "symbol?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |t| {
            matches!(t, CalcitTypeAnnotation::Symbol)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "map?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Map(_, _))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Map(
                Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_key_{sym}_{idx}")))),
                Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_val_{sym}_{idx}")))),
              )),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Map(dyn_ty.clone(), dyn_ty)),
            );
          }
        }
        "set?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Set(_))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                format!("#set_elem_{sym}_{idx}"),
              ))))),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Dynamic))),
            );
          }
        }
        "fn?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_to_fn(t, ns).is_some() || is_any_fn_type(t)) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else {
            let from_open_decode_callee = ctx.allow_decode_dyn
              && (matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic)
                || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject)));
            if from_open_decode_callee
              || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject))
              || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_))
            {
              set_narrowed_local(&mut then_scope, sym, *idx, Arc::new(CalcitTypeAnnotation::DynFn));
              if from_open_decode_callee {
                then_scope.insert(
                  (Arc::from(format!("#narrowed_open_fn:{sym}")), *idx),
                  Arc::new(CalcitTypeAnnotation::Bool),
                );
              }
            }
          }
        }
        _ => {}
      }
      return (then_scope, else_scope);
    }
  }

  // 5. Builtin proc predicates (`&bool?`, `&number?`, `&enum?`, `&struct?`, `&list?`, `&nil?`, etc.).
  if let TypedExprKind::CallProc { proc, args } = &cond.kind
    && args.len() == 1
    && let TypedExprKind::Local { sym, idx } = &args[0].kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let unfolded_bound = env.unfold_type_alias(bound_ty, ns);
    match proc {
      CalcitProc::NilQuestion => {
        if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
          set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
        }
      }
      CalcitProc::StructQuestion => {
        if env.resolve_struct(bound_ty, ns).is_none() && !is_any_struct_type(&unfolded_bound) {
          let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_struct(t, ns).is_some() || is_any_struct_type(t))
            .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
          set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
        }
      }
      CalcitProc::EnumQuestion => {
        if env.resolve_enum(bound_ty, ns).is_none() && !is_any_enum_type(&unfolded_bound) {
          let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_enum(t, ns).is_some()).or_else(|| {
            if (ctx.allow_decode_dyn
              && matches!(
                unfolded_bound.as_ref(),
                CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
              ))
              || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() && env.resolve_union_members_flat(name, ns).is_some())
            {
              Some(Arc::new(CalcitTypeAnnotation::EnumValue(
                crate::calcit::internal_anonymous_enum_def(),
              )))
            } else {
              None
            }
          });
          if let Some(narrowed) = narrowed {
            set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
          }
        }
      }
      CalcitProc::BoolQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |t| {
          matches!(t, CalcitTypeAnnotation::Bool)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::NumberQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |t| {
          matches!(t, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::StringQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |t| {
          matches!(t, CalcitTypeAnnotation::String)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::TagQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |t| matches!(t, CalcitTypeAnnotation::Tag)) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::SymbolQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |t| {
          matches!(t, CalcitTypeAnnotation::Symbol)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::ListQuestion | CalcitProc::NativeListQ => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| {
          matches!(t, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_))
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
              format!("#list_elem_{sym}_{idx}"),
            ))))),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
          );
        }
      }
      CalcitProc::MapQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Map(_, _))) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Map(
              Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_key_{sym}_{idx}")))),
              Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_val_{sym}_{idx}")))),
            )),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Map(dyn_ty.clone(), dyn_ty)),
          );
        }
      }
      CalcitProc::SetQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Set(_))) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
              format!("#set_elem_{sym}_{idx}"),
            ))))),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Dynamic))),
          );
        }
      }
      CalcitProc::FnQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_to_fn(t, ns).is_some() || is_any_fn_type(t)) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else {
          let from_open_decode_callee = ctx.allow_decode_dyn
            && (matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic)
              || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject)));
          if from_open_decode_callee
            || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject))
            || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          {
            set_narrowed_local(&mut then_scope, sym, *idx, Arc::new(CalcitTypeAnnotation::DynFn));
            if from_open_decode_callee {
              then_scope.insert(
                (Arc::from(format!("#narrowed_open_fn:{sym}")), *idx),
                Arc::new(CalcitTypeAnnotation::Bool),
              );
            }
          }
        }
      }
      _ => {}
    }
  }

  (then_scope, else_scope)
}

pub(super) fn join_branches_with_decode_fallback(
  ctx: &FnVerifyCtx<'_, '_>,
  expected_expr_ty: &Arc<CalcitTypeAnnotation>,
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let env = ctx.env;
  let ns = ctx.ns;
  env.join_types_with_expected(expected_expr_ty, left, right, ns).or_else(|| {
    if !ctx.allow_decode_dyn || (!contains_dynamic_type(left) && !contains_dynamic_type(right)) {
      return None;
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (env.resolve_enum(left, ns), env.resolve_enum(right, ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let joined_args: Vec<Arc<CalcitTypeAnnotation>> = a1
        .iter()
        .zip(a2.iter())
        .map(|(x, y)| env.join_types(x, y, ns).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic)))
        .collect();
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, Arc::new(joined_args))));
    }
    if contains_dynamic_type(expected_expr_ty) {
      return Some(expected_expr_ty.clone());
    }
    Some(Arc::new(CalcitTypeAnnotation::Dynamic))
  })
}
