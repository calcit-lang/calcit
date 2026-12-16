//! Control-flow type narrowing for `if` conditions and branch join fallback logic.

use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral, TypedTypeValue};

use super::defs::{FnVerifyCtx, LocalScope};
use super::env::CoreLintEnv;
use super::subtype::{contains_dynamic_type, same_enum_identity, same_struct_identity};

pub(super) fn bind_fresh_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, ty: Arc<CalcitTypeAnnotation>) {
  scope.remove(&(Arc::from(format!("#narrowed:{sym}")), idx));
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  let excl_prefix = format!("#union_excluded:{sym}:");
  scope.retain(|(k, i), _| !(*i == idx && k.starts_with(&excl_prefix)));
  scope.insert((sym.clone(), idx), ty);
}

pub(super) fn set_narrowed_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, narrowed_ty: Arc<CalcitTypeAnnotation>) {
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  scope.insert((sym.clone(), idx), narrowed_ty);
  scope.insert((Arc::from(format!("#narrowed:{sym}")), idx), Arc::new(CalcitTypeAnnotation::Bool));
}

pub(super) fn unwrap_negated_cond(expr: &TypedExpr) -> Option<&TypedExpr> {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => Some(&args[0]),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => Some(&args[0]),
    _ => None,
  }
}

pub(super) fn extract_typeof_tag_guard(expr: &TypedExpr) -> Option<(&Arc<str>, u16, &str)> {
  let TypedExprKind::CallProc {
    proc: CalcitProc::NativeEquals,
    args,
  } = &expr.kind
  else {
    return None;
  };
  if args.len() != 2 {
    return None;
  }
  let TypedExprKind::CallProc {
    proc: CalcitProc::TypeOf,
    args: typeof_args,
  } = &args[0].kind
  else {
    return None;
  };
  let Some(TypedExprKind::Local { sym, idx }) = typeof_args.first().map(|e| &e.kind) else {
    return None;
  };
  let TypedExprKind::Literal(TypedLiteral::Tag(t)) = &args[1].kind else {
    return None;
  };
  Some((sym, *idx, t.ref_str()))
}

/// Extract a canonical single-argument runtime type predicate name and operand from either
/// a `calcit.core` direct call or a builtin `CalcitProc` call.
pub(super) fn canonical_type_predicate_call(expr: &TypedExpr) -> Option<(&'static str, &TypedExpr)> {
  const DIRECT_PREDS: &[&str] = &[
    "nil?",
    "some?",
    "ref?",
    "buffer?",
    "cirru-quote?",
    "list?",
    "bool?",
    "number?",
    "string?",
    "tag?",
    "symbol?",
    "map?",
    "set?",
    "fn?",
  ];
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && args.len() == 1 => DIRECT_PREDS
      .iter()
      .copied()
      .find(|&p| p == callee_def.as_ref())
      .map(|p| (p, &args[0])),
    TypedExprKind::CallProc { proc, args } if args.len() == 1 => {
      let canonical = match proc {
        CalcitProc::NilQuestion => "nil?",
        CalcitProc::StructQuestion => "struct?",
        CalcitProc::EnumQuestion => "enum?",
        CalcitProc::BoolQuestion => "bool?",
        CalcitProc::NumberQuestion => "number?",
        CalcitProc::StringQuestion => "string?",
        CalcitProc::TagQuestion => "tag?",
        CalcitProc::SymbolQuestion => "symbol?",
        CalcitProc::ListQuestion | CalcitProc::NativeListQ => "list?",
        CalcitProc::MapQuestion => "map?",
        CalcitProc::SetQuestion => "set?",
        CalcitProc::FnQuestion => "fn?",
        _ => return None,
      };
      Some((canonical, &args[0]))
    }
    _ => None,
  }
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

fn narrow_primitive_by_tag(ctx: &FnVerifyCtx<'_, '_>, bound_ty: &CalcitTypeAnnotation, tag: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let prim = match tag {
    "tag" => CalcitTypeAnnotation::Tag,
    "string" => CalcitTypeAnnotation::String,
    "number" => CalcitTypeAnnotation::Number,
    "bool" => CalcitTypeAnnotation::Bool,
    "symbol" => CalcitTypeAnnotation::Symbol,
    "nil" => CalcitTypeAnnotation::Nil,
    "buffer" => CalcitTypeAnnotation::Buffer,
    "cirru-quote" => CalcitTypeAnnotation::CirruQuote,
    _ => return None,
  };
  narrow_primitive_guard(ctx, bound_ty, prim.clone(), |m| {
    m == &prim || (matches!(prim, CalcitTypeAnnotation::Number) && matches!(m, CalcitTypeAnnotation::Numeric(_)))
  })
}

fn unambiguous_union_members(
  env: &CoreLintEnv<'_>,
  bound_ty: &CalcitTypeAnnotation,
  current_ns: &str,
) -> Option<Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)>> {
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
  Some(unfolded_members)
}

fn narrow_to_struct(
  env: &CoreLintEnv<'_>,
  bound_ty: &CalcitTypeAnnotation,
  ns: &str,
  def_ns: &str,
  def_name: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let full = format!("{def_ns}/{def_name}");
  let target = env.lookup_struct_by_name(&full, ns);
  find_union_member_by_kind(env, bound_ty, ns, |m| {
    env.resolve_struct(m, ns).is_some_and(|(s, _)| {
      target.as_ref().is_some_and(|t| same_struct_identity(&s, t))
        || s.definition_ref.as_deref() == Some(full.as_str())
        || (target.is_none() && s.name.ref_str() == def_name)
    })
  })
  .or_else(|| {
    // Without a union member, only a non-generic struct has a unique static type.
    target
      .filter(|s| s.generics.is_empty())
      .map(|s| Arc::new(CalcitTypeAnnotation::struct_type(s)))
  })
}

fn narrow_to_enum(
  ctx: &FnVerifyCtx<'_, '_>,
  bound_ty: &Arc<CalcitTypeAnnotation>,
  def_ns: &str,
  def_name: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (env, ns) = (ctx.env, ctx.ns);
  let full = format!("{def_ns}/{def_name}");
  find_union_member_by_kind(env, bound_ty, ns, |m| {
    env
      .resolve_enum(m, ns)
      .is_some_and(|(e, _)| e.definition_ref().map(AsRef::as_ref) == Some(full.as_str()) || e.name().ref_str() == def_name)
  })
  .or_else(|| {
    let e = env.lookup_enum_by_name(&full, ns)?;
    let candidate = match env.unfold_type_alias(bound_ty, ns).as_ref() {
      CalcitTypeAnnotation::Nullable(inner) => inner.clone(),
      _ => bound_ty.clone(),
    };
    if let Some((existing_e, existing_args)) = env.resolve_enum(&candidate, ns)
      && same_enum_identity(&existing_e, &e)
      && (e.generics().is_empty() || existing_args.len() == e.generics().len())
    {
      return Some(candidate);
    }
    if e.generics().is_empty() {
      Some(Arc::new(CalcitTypeAnnotation::enum_type(e)))
    } else if ctx.allow_decode_dyn {
      let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
      Some(Arc::new(CalcitTypeAnnotation::Enum(
        e.clone(),
        Arc::new(vec![dyn_ty; e.generics().len()]),
      )))
    } else {
      None
    }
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
  let unfolded_members = unambiguous_union_members(env, bound_ty, current_ns)?;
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
  let narrowed_vars: Vec<_> = then_scope
    .keys()
    .filter_map(|(key, idx)| {
      let sym: Arc<str> = Arc::from(key.strip_prefix("#narrowed:")?);
      if else_scope.contains_key(&(key.clone(), *idx)) {
        return None;
      }
      let bound_ty = base_scope.get(&(sym.clone(), *idx))?;
      let matched_ty = then_scope.get(&(sym.clone(), *idx))?;
      (!env.types_equivalent(bound_ty, matched_ty, current_ns)).then(|| (sym, *idx, bound_ty.clone(), matched_ty.clone()))
    })
    .collect();

  for (sym, idx, bound_ty, matched_ty) in narrowed_vars {
    let Some(unfolded_members) = unambiguous_union_members(env, &bound_ty, current_ns) else {
      continue;
    };
    let prefix = format!("#union_excluded:{sym}:");
    let mut excluded: Vec<Arc<CalcitTypeAnnotation>> = else_scope
      .iter()
      .filter(|((k, i), _)| *i == idx && k.starts_with(&prefix))
      .map(|(_, ty)| ty.clone())
      .collect();
    else_scope.insert((Arc::from(format!("{prefix}{}", excluded.len())), idx), matched_ty.clone());
    excluded.push(matched_ty);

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
  if let Some(inner) = unwrap_negated_cond(cond) {
    let (inner_then, inner_else) = narrow_scopes_for_if(ctx, inner, scope);
    return (inner_else, inner_then);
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
      if let Some(target_ty) = narrow_to_struct(env, bound_ty, ns, &def_ns, &def_name) {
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
      if let Some(target_ty) = narrow_to_enum(ctx, bound_ty, &def_ns, &def_name) {
        set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      }
      return (then_scope, else_scope);
    }
  }

  // 2. JS nullish / present guard (`js-nullish?` / `js-present?`).
  if let TypedExprKind::JsHostBoundary(crate::typed_ir::TypedJsHostOp::NullishCheck { value, negate }) = &cond.kind
    && let TypedExprKind::Local { sym, idx } = &value.kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    && let CalcitTypeAnnotation::Nullable(inner) = env.unfold_type_alias(bound_ty, ns).as_ref()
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
    if let Some(target_ty) = narrow_to_struct(env, bound_ty, ns, &def_ns, &def_name) {
      set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
    }
    return (then_scope, else_scope);
  }

  // 3. `(&= (type-of v) :tag)` runtime tag guard (external-object union member or primitive tag).
  if let Some((sym, idx, tag_str)) = extract_typeof_tag_guard(cond)
    && let Some(bound_ty) = scope.get(&(sym.clone(), idx))
  {
    let narrowed = if tag_str == "js-object" {
      find_union_member_by_kind(env, bound_ty, ns, |m| {
        matches!(m, CalcitTypeAnnotation::JsObject) || env.resolve_trait(m, ns).is_some()
      })
    } else {
      narrow_primitive_by_tag(ctx, bound_ty, tag_str)
    };
    if let Some(target_ty) = narrowed {
      set_narrowed_local(&mut then_scope, sym, idx, target_ty);
      return (then_scope, else_scope);
    }
  }

  // 4. `result:ok? (try-decode-map-as v FFI_RESOURCE_SHAPE_JSON)` union guard.
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &cond.kind
    && callee_ns.as_ref() == CORE_NS
    && callee_def.as_ref() == "result:ok?"
    && args.len() == 1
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

  // 5. Direct & builtin proc single-argument type predicates (`bool?`, `list?`, `nil?`, `&enum?`, etc.).
  if let Some((pred_name, target_expr)) = canonical_type_predicate_call(cond)
    && let TypedExprKind::Local { sym, idx } = &target_expr.kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let unfolded_bound = env.unfold_type_alias(bound_ty, ns);
    match pred_name {
      "ref?" => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Ref(_, _))) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      "bool?" | "number?" | "string?" | "tag?" | "symbol?" | "buffer?" | "cirru-quote?" => {
        if let Some(m) = narrow_primitive_by_tag(ctx, bound_ty, pred_name.trim_end_matches('?')) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      "list?" | "map?" | "set?" => {
        let union_hit = find_union_member_by_kind(env, bound_ty, ns, |t| match pred_name {
          "list?" => matches!(t, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)),
          "map?" => matches!(t, CalcitTypeAnnotation::Map(_, _)),
          _ => matches!(t, CalcitTypeAnnotation::Set(_)),
        });
        let narrowed = union_hit.or_else(|| {
          let mk_slot = |label: &str| match unfolded_bound.as_ref() {
            CalcitTypeAnnotation::TypeVar(_) => {
              Some(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#{label}_{sym}_{idx}")))))
            }
            CalcitTypeAnnotation::Dynamic if ctx.allow_decode_dyn => Some(Arc::new(CalcitTypeAnnotation::Dynamic)),
            _ => None,
          };
          Some(Arc::new(match pred_name {
            "list?" => CalcitTypeAnnotation::List(mk_slot("list_elem")?),
            "map?" => CalcitTypeAnnotation::Map(mk_slot("map_key")?, mk_slot("map_val")?),
            _ => CalcitTypeAnnotation::Set(mk_slot("set_elem")?),
          }))
        });
        if let Some(m) = narrowed {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      "fn?" => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_to_fn(t, ns).is_some() || t.is_any_fn_family()) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else {
          let is_js_obj = ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject);
          let from_open_decode =
            ctx.allow_decode_dyn && (matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) || is_js_obj);
          if from_open_decode || is_js_obj || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(&mut then_scope, sym, *idx, Arc::new(CalcitTypeAnnotation::DynFn));
            if from_open_decode {
              then_scope.insert(
                (Arc::from(format!("#narrowed_open_fn:{sym}")), *idx),
                Arc::new(CalcitTypeAnnotation::Bool),
              );
            }
          }
        }
      }
      "struct?" => {
        if env.resolve_struct(bound_ty, ns).is_none() && !unfolded_bound.is_any_struct_family() {
          let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| {
            env.resolve_struct(t, ns).is_some() || t.is_any_struct_family()
          })
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
          set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
        }
      }
      "enum?" if env.resolve_enum(bound_ty, ns).is_none() && !unfolded_bound.is_any_enum_family() => {
        let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_enum(t, ns).is_some()).or_else(|| {
          if (ctx.allow_decode_dyn
            && matches!(
              unfolded_bound.as_ref(),
              CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
            ))
            || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() && env.resolve_union_members_flat(name, ns).is_some())
          {
            Some(Arc::new(CalcitTypeAnnotation::enum_type(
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
