//! Control-flow type narrowing for `if` conditions and branch join fallback logic.

use std::sync::Arc;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation as Ty, OpenTypeFamily};
use crate::typed_ir::{TypedExpr, TypedExprKind as Kind, TypedJsHostOp, TypedLiteral, TypedTypeValue};

use super::defs::{FnVerifyCtx, LocalScope};
use super::env::CoreLintEnv;
use super::subtype::{contains_dynamic_type, same_enum_identity, same_struct_identity};

const FFI_RESOURCE_SHAPE_JSON: &str = r#"{"root":0,"nodes":[{"k":"ffi_resource"}]}"#;

pub(super) fn bind_fresh_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, ty: Arc<Ty>) {
  scope.remove(&(Arc::from(format!("#narrowed:{sym}")), idx));
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  let excl = format!("#union_excluded:{sym}:");
  scope.retain(|(k, i), _| !(*i == idx && k.starts_with(&excl)));
  scope.insert((sym.clone(), idx), ty);
}

pub(super) fn set_narrowed_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, narrowed_ty: Arc<Ty>) {
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  scope.insert((sym.clone(), idx), narrowed_ty);
  scope.insert((Arc::from(format!("#narrowed:{sym}")), idx), Arc::new(Ty::Bool));
}

fn unwrap_negated_cond(expr: &TypedExpr) -> Option<&TypedExpr> {
  match &expr.kind {
    Kind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => Some(&args[0]),
    Kind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => Some(&args[0]),
    _ => None,
  }
}

fn extract_typeof_tag_guard(expr: &TypedExpr) -> Option<(&Arc<str>, u16, &str)> {
  let Kind::CallProc {
    proc: CalcitProc::NativeEquals,
    args,
  } = &expr.kind
  else {
    return None;
  };
  let [lhs, rhs] = args.as_slice() else { return None };
  let Kind::CallProc {
    proc: CalcitProc::TypeOf,
    args: ta,
  } = &lhs.kind
  else {
    return None;
  };
  let Kind::Local { sym, idx } = &ta.first()?.kind else { return None };
  let Kind::Literal(TypedLiteral::Tag(t)) = &rhs.kind else {
    return None;
  };
  Some((sym, *idx, t.ref_str()))
}

fn canonical_type_predicate_call(expr: &TypedExpr) -> Option<(&'static str, &TypedExpr)> {
  const DIRECT: &[&str] = &[
    "nil?",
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
    Kind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && args.len() == 1 => {
      DIRECT.iter().copied().find(|&p| p == callee_def.as_ref()).map(|p| (p, &args[0]))
    }
    Kind::CallProc { proc, args } if args.len() == 1 => Some((
      match proc {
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
      },
      &args[0],
    )),
    _ => None,
  }
}

fn extract_def_ref_pair(expr: &TypedExpr) -> Option<(String, String)> {
  let split = |r: &str| r.split_once('/').map(|(n, d)| (n.to_owned(), d.to_owned()));
  match &expr.kind {
    Kind::GlobalRef { ns, def, .. } => Some((ns.to_string(), def.to_string())),
    Kind::TypeValue(TypedTypeValue::StructDef(s)) => s.definition_ref.as_deref().and_then(split),
    Kind::TypeValue(TypedTypeValue::EnumDef(e)) => e.definition_ref().and_then(|r| split(r.as_ref())),
    _ => None,
  }
}

fn narrow_primitive_by_tag(ctx: &FnVerifyCtx<'_, '_>, bound_ty: &Ty, tag: &str) -> Option<Arc<Ty>> {
  let prim = Ty::builtin_type_from_tag_name(tag)?;
  if !matches!(
    prim,
    Ty::Tag | Ty::String | Ty::Number | Ty::Bool | Ty::Symbol | Ty::Nil | Ty::Buffer | Ty::CirruQuote
  ) {
    return None;
  }
  find_union_member_by_kind(ctx.env, bound_ty, ctx.ns, |m| {
    m == &prim || (matches!(prim, Ty::Number) && matches!(m, Ty::Numeric(_)))
  })
  .or_else(|| match ctx.env.unfold_raw(bound_ty, ctx.ns).as_ref() {
    Ty::TypeVar(_) => Some(Arc::new(prim)),
    Ty::Dynamic if ctx.allow_decode_dyn => Some(Arc::new(prim)),
    _ => None,
  })
}

fn unambiguous_union_members(env: &CoreLintEnv<'_>, bound_ty: &Ty, ns: &str) -> Option<Vec<(Arc<Ty>, Arc<Ty>)>> {
  let unfolded = env.unfold_raw(bound_ty, ns);
  let Ty::TypeRef(name, args) = unfolded.as_ref() else { return None };
  if !args.is_empty() {
    return None;
  }
  let (_, members) = env.resolve_union_members_flat(name, ns)?;
  let out: Vec<_> = members.into_iter().map(|m| (env.unfold_type_alias(&m, ns), m)).collect();
  (!out
    .iter()
    .any(|(um, _)| matches!(um.as_ref(), Ty::Dynamic | Ty::TypeVar(_) | Ty::DynTrait(_) | Ty::Any)))
  .then_some(out)
}

fn narrow_to_struct(env: &CoreLintEnv<'_>, bound_ty: &Ty, ns: &str, def_ns: &str, def_name: &str) -> Option<Arc<Ty>> {
  let full = format!("{def_ns}/{def_name}");
  let target = env.lookup_struct_by_name(&full, ns);
  find_union_member_by_kind(env, bound_ty, ns, |m| {
    env.resolve_struct(m, ns).is_some_and(|(s, _)| {
      target.as_ref().is_some_and(|t| same_struct_identity(&s, t))
        || s.definition_ref.as_deref() == Some(full.as_str())
        || (target.is_none() && s.name.ref_str() == def_name)
    })
  })
  .or_else(|| target.filter(|s| s.generics.is_empty()).map(|s| Arc::new(Ty::struct_type(s))))
}

fn narrow_to_enum(ctx: &FnVerifyCtx<'_, '_>, bound_ty: &Arc<Ty>, def_ns: &str, def_name: &str) -> Option<Arc<Ty>> {
  let (env, ns) = (ctx.env, ctx.ns);
  let full = format!("{def_ns}/{def_name}");
  find_union_member_by_kind(env, bound_ty, ns, |m| {
    env
      .resolve_enum(m, ns)
      .is_some_and(|(e, _)| e.definition_ref().map(AsRef::as_ref) == Some(full.as_str()) || e.name().ref_str() == def_name)
  })
  .or_else(|| {
    let e = env.lookup_enum_by_name(&full, ns)?;
    let cand = match env.unfold_type_alias(bound_ty, ns).as_ref() {
      Ty::Nullable(inner) => inner.clone(),
      _ => bound_ty.clone(),
    };
    if let Some((ee, ea)) = env.resolve_enum(&cand, ns)
      && same_enum_identity(&ee, &e)
      && (e.generics().is_empty() || ea.len() == e.generics().len())
    {
      return Some(cand);
    }
    if e.generics().is_empty() {
      Some(Arc::new(Ty::enum_type(e)))
    } else if ctx.allow_decode_dyn {
      let dyn_ty = Arc::new(Ty::Dynamic);
      Some(Arc::new(Ty::Enum(e.clone(), Arc::new(vec![dyn_ty; e.generics().len()]))))
    } else {
      None
    }
  })
}

pub(super) fn find_union_member_by_kind(env: &CoreLintEnv<'_>, bound_ty: &Ty, ns: &str, pred: impl Fn(&Ty) -> bool) -> Option<Arc<Ty>> {
  let mut found: Vec<Arc<Ty>> = Vec::new();
  for (um, m) in unambiguous_union_members(env, bound_ty, ns)? {
    if pred(&um) && !found.iter().any(|f| env.types_equivalent(f, &m, ns)) {
      found.push(m);
    }
  }
  (found.len() == 1).then(|| found.pop().expect("len == 1"))
}

fn apply_union_complement_narrowing(
  env: &CoreLintEnv<'_>,
  ns: &str,
  base: &LocalScope,
  then_sc: &LocalScope,
  else_sc: &mut LocalScope,
) {
  let narrowed_vars: Vec<_> = then_sc
    .keys()
    .filter_map(|(key, idx)| {
      let sym: Arc<str> = Arc::from(key.strip_prefix("#narrowed:")?);
      if else_sc.contains_key(&(key.clone(), *idx)) {
        return None;
      }
      let (bt, mt) = (base.get(&(sym.clone(), *idx))?, then_sc.get(&(sym.clone(), *idx))?);
      (!env.types_equivalent(bt, mt, ns)).then(|| (sym, *idx, bt.clone(), mt.clone()))
    })
    .collect();
  for (sym, idx, bound_ty, matched_ty) in narrowed_vars {
    let Some(members) = unambiguous_union_members(env, &bound_ty, ns) else {
      continue;
    };
    let prefix = format!("#union_excluded:{sym}:");
    let mut excluded: Vec<_> = else_sc
      .iter()
      .filter(|((k, i), _)| *i == idx && k.starts_with(&prefix))
      .map(|(_, t)| t.clone())
      .collect();
    else_sc.insert((Arc::from(format!("{prefix}{}", excluded.len())), idx), matched_ty.clone());
    excluded.push(matched_ty);
    let mut rem: Vec<Arc<Ty>> = Vec::new();
    for (_, m) in members {
      if !excluded.iter().any(|ex| env.types_equivalent(ex, &m, ns)) && !rem.iter().any(|r| env.types_equivalent(r, &m, ns)) {
        rem.push(m);
      }
    }
    if rem.len() == 1 {
      set_narrowed_local(else_sc, &sym, idx, rem.pop().expect("len == 1"));
    }
  }
}

pub(super) fn narrow_scopes_for_if(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  let (then_sc, mut else_sc) = narrow_scopes_for_if_inner(ctx, cond, scope);
  apply_union_complement_narrowing(ctx.env, ctx.ns, scope, &then_sc, &mut else_sc);
  (then_sc, else_sc)
}

fn narrow_then_target<'a>(
  ctx: &FnVerifyCtx<'_, '_>,
  cond: &'a TypedExpr,
  scope: &LocalScope,
) -> Option<(&'a Arc<str>, u16, Arc<Ty>, bool)> {
  let (env, ns) = (ctx.env, ctx.ns);
  // 1. Compound union nominal guards lowered by `union_types.rs`.
  if let Kind::If {
    cond: outer,
    then_branch: inner,
    else_branch,
  } = &cond.kind
    && matches!(&else_branch.kind, Kind::Literal(TypedLiteral::Bool(false)))
    && let Kind::CallProc { proc, args } = &outer.kind
    && let Some(Kind::Local { sym, idx }) = args.first().map(|e| &e.kind)
    && let Some(bt) = scope.get(&(sym.clone(), *idx))
  {
    let same = |e: &TypedExpr| matches!(&e.kind, Kind::Local { sym: s2, idx: i2 } if s2 == sym && i2 == idx);
    let ty = match (proc, &inner.kind) {
      (
        CalcitProc::StructQuestion,
        Kind::CallProc {
          proc: CalcitProc::NativeStructMatches,
          args: a,
        },
      ) if a.len() == 2 && same(&a[0]) => extract_def_ref_pair(&a[1]).and_then(|(n, d)| narrow_to_struct(env, bt, ns, &n, &d)),
      (
        CalcitProc::EnumQuestion,
        Kind::CallProc {
          proc: CalcitProc::NativeEquals,
          args: a,
        },
      ) if a.len() == 2
        && matches!(&a[0].kind, Kind::CallProc { proc: CalcitProc::NativeEnumDefinition, args: d } if d.len() == 1 && same(&d[0])) =>
      {
        match &a[1].kind {
          Kind::EnumConstruct { variant, payloads, .. } if variant.ref_str() == "some" && payloads.len() == 1 => {
            extract_def_ref_pair(&payloads[0]).and_then(|(n, d)| narrow_to_enum(ctx, bt, &n, &d))
          }
          _ => None,
        }
      }
      _ => None,
    };
    if let Some(t) = ty {
      return Some((sym, *idx, t, false));
    }
  }
  // 2. Direct nominal struct guard (`&struct:matches? v Target`).
  if let Kind::CallProc {
    proc: CalcitProc::NativeStructMatches,
    args,
  } = &cond.kind
    && args.len() == 2
    && let Kind::Local { sym, idx } = &args[0].kind
    && let Some((n, d)) = extract_def_ref_pair(&args[1])
    && let Some(bt) = scope.get(&(sym.clone(), *idx))
  {
    return narrow_to_struct(env, bt, ns, &n, &d).map(|t| (sym, *idx, t, false));
  }
  // 3. `(&= (type-of v) :tag)` runtime tag guard.
  if let Some((sym, idx, tag)) = extract_typeof_tag_guard(cond)
    && let Some(bt) = scope.get(&(sym.clone(), idx))
  {
    let ty = if tag == "js-object" {
      find_union_member_by_kind(env, bt, ns, |m| matches!(m, Ty::JsObject) || env.resolve_trait(m, ns).is_some())
    } else {
      narrow_primitive_by_tag(ctx, bt, tag)
    };
    if let Some(t) = ty {
      return Some((sym, idx, t, false));
    }
  }
  // 4. `(try-decode-map-as v FFI_RESOURCE_SHAPE_JSON) .ok?` / `result:ok? (...)` union guard.
  let ok_target = match &cond.kind {
    Kind::CallMethod { receiver, method, args } if method.as_ref() == "ok?" && args.is_empty() => Some(receiver.as_ref()),
    Kind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "result:ok?" && args.len() == 1 => Some(&args[0]),
    _ => None,
  };
  if let Some(target_expr) = ok_target
    && let Kind::CallDirect {
      callee_ns: d_ns,
      callee_def: d_def,
      args: d_args,
    } = &target_expr.kind
    && d_ns.as_ref() == CORE_NS
    && d_def.as_ref() == "try-decode-map-as"
    && let [target_arg, shape_arg] = d_args.as_slice()
    && matches!(&shape_arg.kind, Kind::Literal(TypedLiteral::Str(s)) if s.as_ref() == FFI_RESOURCE_SHAPE_JSON)
    && let Kind::Local { sym, idx } = &target_arg.kind
    && let Some(bt) = scope.get(&(sym.clone(), *idx))
  {
    return find_union_member_by_kind(env, bt, ns, |m| matches!(m, Ty::FfiResource)).map(|t| (sym, *idx, t, false));
  }
  // 5. Single-argument type predicates (`bool?`, `list?`, `nil?`, `&enum?`, etc.).
  let (pred, target_expr) = canonical_type_predicate_call(cond)?;
  let Kind::Local { sym, idx } = &target_expr.kind else { return None };
  let bt = scope.get(&(sym.clone(), *idx))?;
  let u_bt = env.unfold_type_alias(bt, ns);
  match pred {
    "ref?" => find_union_member_by_kind(env, bt, ns, |t| matches!(t, Ty::Ref(_, _))).map(|t| (sym, *idx, t, false)),
    "bool?" | "number?" | "string?" | "tag?" | "symbol?" | "buffer?" | "cirru-quote?" => {
      narrow_primitive_by_tag(ctx, bt, pred.trim_end_matches('?')).map(|t| (sym, *idx, t, false))
    }
    "list?" | "map?" | "set?" => find_union_member_by_kind(env, bt, ns, |t| match pred {
      "list?" => matches!(t, Ty::List(_) | Ty::Tuple(_)),
      "map?" => matches!(t, Ty::Map(_, _)),
      _ => matches!(t, Ty::Set(_)),
    })
    .or_else(|| {
      let mk = |l: &str| match u_bt.as_ref() {
        Ty::TypeVar(_) => Some(Arc::new(Ty::TypeVar(Arc::from(format!("#{l}_{sym}_{idx}"))))),
        Ty::Dynamic if ctx.allow_decode_dyn => Some(Arc::new(Ty::Dynamic)),
        _ => None,
      };
      Some(Arc::new(match pred {
        "list?" => Ty::List(mk("list_elem")?),
        "map?" => Ty::Map(mk("map_key")?, mk("map_val")?),
        _ => Ty::Set(mk("set_elem")?),
      }))
    })
    .map(|t| (sym, *idx, t, false)),
    "fn?" => {
      if let Some(m) = find_union_member_by_kind(env, bt, ns, |t| env.resolve_to_fn(t, ns).is_some() || t.is_any_fn_family()) {
        return Some((sym, *idx, m, false));
      }
      let is_js = ctx.js_target_mode && matches!(u_bt.as_ref(), Ty::JsObject);
      let from_open = ctx.allow_decode_dyn && (matches!(u_bt.as_ref(), Ty::Dynamic) || is_js);
      (from_open || is_js || matches!(u_bt.as_ref(), Ty::TypeVar(_))).then(|| (sym, *idx, Arc::new(Ty::DynFn), from_open))
    }
    "struct?" if env.resolve_struct(bt, ns).is_none() && !u_bt.is_any_struct_family() => Some((
      sym,
      *idx,
      find_union_member_by_kind(env, bt, ns, |t| env.resolve_struct(t, ns).is_some() || t.is_any_struct_family())
        .unwrap_or_else(|| Arc::new(Ty::OpenFamily(OpenTypeFamily::Struct))),
      false,
    )),
    "enum?" if env.resolve_enum(bt, ns).is_none() && !u_bt.is_any_enum_family() => find_union_member_by_kind(env, bt, ns, |t| {
      env.resolve_enum(t, ns).is_some()
    })
    .or_else(|| {
      let allow_anon = (ctx.allow_decode_dyn && matches!(u_bt.as_ref(), Ty::Dynamic | Ty::TypeVar(_)))
        || matches!(u_bt.as_ref(), Ty::TypeRef(name, args) if args.is_empty() && env.resolve_union_members_flat(name, ns).is_some());
      allow_anon.then(|| Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def())))
    })
    .map(|t| (sym, *idx, t, false)),
    _ => None,
  }
}

fn narrow_scopes_for_if_inner(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  if let Some(inner) = unwrap_negated_cond(cond) {
    let (inner_then, inner_else) = narrow_scopes_for_if(ctx, inner, scope);
    return (inner_else, inner_then);
  }
  let (mut then_sc, mut else_sc) = (scope.clone(), scope.clone());
  if let Kind::JsHostBoundary(TypedJsHostOp::NullishCheck { value, negate }) = &cond.kind
    && let Kind::Local { sym, idx } = &value.kind
    && let Some(bt) = scope.get(&(sym.clone(), *idx))
    && let Ty::Nullable(inner) = ctx.env.unfold_type_alias(bt, ctx.ns).as_ref()
  {
    set_narrowed_local(if *negate { &mut then_sc } else { &mut else_sc }, sym, *idx, inner.clone());
    return (then_sc, else_sc);
  }
  if let Some((sym, idx, ty, open_fn)) = narrow_then_target(ctx, cond, scope) {
    set_narrowed_local(&mut then_sc, sym, idx, ty);
    if open_fn {
      then_sc.insert((Arc::from(format!("#narrowed_open_fn:{sym}")), idx), Arc::new(Ty::Bool));
    }
  }
  (then_sc, else_sc)
}

pub(super) fn eval_static_type_predicate(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> Option<bool> {
  if let Kind::Literal(TypedLiteral::Bool(b)) = &cond.kind {
    return Some(*b);
  }
  if let Some(inner) = unwrap_negated_cond(cond) {
    return eval_static_type_predicate(ctx, inner, scope).map(|b| !b);
  }
  let (sym, idx, tag) = extract_typeof_tag_guard(cond).or_else(|| {
    let (pred, target) = canonical_type_predicate_call(cond)?;
    let Kind::Local { sym, idx } = &target.kind else { return None };
    let tag = pred.strip_suffix('?')?;
    matches!(
      tag,
      "list" | "string" | "number" | "map" | "set" | "nil" | "bool" | "tag" | "symbol" | "fn"
    )
    .then_some((sym, *idx, tag))
  })?;
  let actual = match ctx.env.unfold_type_alias(scope.get(&(sym.clone(), idx))?, ctx.ns).as_ref() {
    Ty::List(_) | Ty::Tuple(_) => "list",
    Ty::String => "string",
    Ty::Number | Ty::Numeric(_) => "number",
    Ty::Map(_, _) => "map",
    Ty::Set(_) => "set",
    Ty::Nil => "nil",
    Ty::Bool => "bool",
    Ty::Tag => "tag",
    Ty::Symbol => "symbol",
    Ty::Fn(_) | Ty::DynFn => "fn",
    Ty::Struct(_, _) => "struct",
    Ty::Enum(_, _) => "enum",
    _ => return None,
  };
  Some(actual == tag)
}

pub(super) fn join_branches_with_decode_fallback(
  ctx: &FnVerifyCtx<'_, '_>,
  expected: &Arc<Ty>,
  left: &Arc<Ty>,
  right: &Arc<Ty>,
) -> Option<Arc<Ty>> {
  let (env, ns) = (ctx.env, ctx.ns);
  env.join_types_with_expected(expected, left, right, ns).or_else(|| {
    if !ctx.allow_decode_dyn || (!contains_dynamic_type(left) && !contains_dynamic_type(right)) {
      return None;
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (env.resolve_enum(left, ns), env.resolve_enum(right, ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let args: Vec<_> = a1
        .iter()
        .zip(a2)
        .map(|(x, y)| env.join_types(x, &y, ns).unwrap_or_else(|| Arc::new(Ty::Dynamic)))
        .collect();
      return Some(Arc::new(Ty::Enum(e1, Arc::new(args))));
    }
    Some(if contains_dynamic_type(expected) {
      expected.clone()
    } else {
      Arc::new(Ty::Dynamic)
    })
  })
}
