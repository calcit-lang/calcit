//! Nominal type IDs, structural comparison keys, and runtime struct/enum/trait/impl metadata emitters.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use calcit_core::calcit::{CORE_NS, CalcitEnumDef, CalcitNumericRefinement, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation};
use calcit_core::typed_ir::{TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedLiteral, TypedProgram};

use super::EmitContext;
use super::defs::infer_impl_target_type_id;
use super::expr::emit_literal;
use super::mangle::js_string;
use super::procs::{emit_call_proc, emit_core_global_ref};

pub(super) fn is_primitive_js_key_type(ty: &calcit_core::calcit::CalcitTypeAnnotation) -> bool {
  use calcit_core::calcit::CalcitTypeAnnotation as T;
  matches!(
    T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(),
    T::Unit | T::Nil | T::Bool | T::Number | T::Numeric(_) | T::String | T::Tag | T::Never
  )
}

/// Returns `true` when `ty` is a primitive JS value that can never be `NaN` or an object,
/// so JS `===` has 100% identical semantics to `$eq`.
pub(super) fn is_non_nan_primitive_eq_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  matches!(
    T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(),
    T::Unit | T::Nil | T::Bool | T::String | T::Tag | T::Never
  )
}

pub(super) fn is_numeric_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  matches!(T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(), T::Number | T::Numeric(_))
}

/// Returns `true` when `ty` is a refined numeric type whose domain rejects `NaN`
/// (all `CalcitNumericRefinement` variants except `Float64`, which accepts `NaN`).
pub(super) fn is_non_nan_numeric_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  matches!(
    T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(),
    T::Numeric(r) if !r.accepts(f64::NAN)
  )
}

/// Returns `true` when `expr` is statically proven to evaluate to an integer in
/// `-2147483648..=4294967295` (matching `$assertI32`), so JS bitwise ops can be emitted
/// directly without `$bitOp` / `$bitNot` runtime range checks.
pub(super) fn is_proven_32bit_int_expr(expr: &TypedExpr) -> bool {
  use CalcitNumericRefinement as R;
  use CalcitTypeAnnotation as T;
  use calcit_core::calcit::CalcitProc as P;
  if matches!(
    T::expand_schema_alias(&expr.ty).as_ref(),
    T::Numeric(R::Int8 | R::Int16 | R::Int32 | R::UInt8 | R::UInt16 | R::UInt32 | R::Char)
  ) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n)) => {
      n.is_finite() && n.fract() == 0.0 && (-2_147_483_648.0..=4_294_967_295.0).contains(n)
    }
    TypedExprKind::CallProc {
      proc: P::BitAnd | P::BitOr | P::BitXor | P::BitShl | P::BitShr | P::BitUshr | P::BitImul,
      args,
    } => args.len() == 2,
    TypedExprKind::CallProc { proc: P::BitNot, args } => args.len() == 1,
    _ => false,
  }
}

pub(super) fn is_string_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  matches!(T::expand_schema_alias(&Arc::new(ty.clone())).as_ref(), T::String)
}

pub(super) fn is_non_nan_number_literal(expr: &TypedExpr) -> bool {
  matches!(&expr.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if !n.is_nan())
}

/// Returns `true` when JS `===` is guaranteed to match `$eq(lhs, rhs)` exactly,
/// preserving Calcit's `(= NaN NaN) => true` and `(= -0 0) => true` semantics.
pub(super) fn can_use_strict_js_eq(lhs: &TypedExpr, rhs: &TypedExpr) -> bool {
  if is_non_nan_primitive_eq_type(&lhs.ty) && is_non_nan_primitive_eq_type(&rhs.ty) {
    return true;
  }
  if is_numeric_type(&lhs.ty)
    && is_numeric_type(&rhs.ty)
    && (is_non_nan_numeric_type(&lhs.ty)
      || is_non_nan_numeric_type(&rhs.ty)
      || is_non_nan_number_literal(lhs)
      || is_non_nan_number_literal(rhs))
  {
    return true;
  }
  false
}

/// Returns `true` when a map key expression (or the map's static key type) is a primitive JS key,
/// making native `Map.prototype.{has,get,set,delete}` 100% identical to `$mapFindKey`.
pub(super) fn is_primitive_map_key(map_expr: &TypedExpr, key_expr: &TypedExpr) -> bool {
  if is_primitive_js_key_type(&key_expr.ty) {
    return true;
  }
  matches!(
    CalcitTypeAnnotation::expand_schema_alias(&map_expr.ty).as_ref(),
    CalcitTypeAnnotation::Map(k_ty, _) if is_primitive_js_key_type(k_ty)
  )
}

/// Returns `true` when values of static type `ty` are guaranteed NEVER to evaluate to JS `undefined`.
///
/// Only `Unit` lowers to `undefined` directly; `Dynamic`, `JsObject`, `Any`, `Nullable`,
/// `calcit.core/JsValue`, `Union`, `TypeVar`, `AssocType`, `DynTrait`, `TraitSet`, `OpenFamily`,
/// `TypeSlot`, and unresolved `TypeRef` are conservatively excluded because they may carry `undefined`.
pub(super) fn is_never_js_undefined_type(program: &TypedProgram, ty: &Arc<CalcitTypeAnnotation>) -> bool {
  use CalcitTypeAnnotation as T;
  if let Some(id) = concrete_nominal_type_id(program, ty) {
    return id != "calcit.core/JsValue";
  }
  match T::expand_schema_alias(ty).as_ref() {
    T::Never
    | T::Bool
    | T::Number
    | T::Numeric(_)
    | T::String
    | T::Nil
    | T::Tag
    | T::Symbol
    | T::List(_)
    | T::Tuple(_)
    | T::Map(_, _)
    | T::Set(_)
    | T::Buffer
    | T::BufList(_)
    | T::CirruQuote
    | T::Fn(_)
    | T::DynFn
    | T::Ref(_, _)
    | T::JsPromise(_)
    | T::StructDef(_)
    | T::EnumDef(_)
    | T::TraitDef(_)
    | T::ImplDef(_)
    | T::Enum(_, _) => true,
    T::Struct(s, _) => struct_id(s, None, None) != "calcit.core/JsValue" && s.name.ref_str() != "JsValue",
    _ => false,
  }
}

pub(super) fn map_value_never_js_undefined(program: &TypedProgram, map_expr: &TypedExpr) -> bool {
  matches!(
    CalcitTypeAnnotation::expand_schema_alias(&map_expr.ty).as_ref(),
    CalcitTypeAnnotation::Map(_, v_ty) if is_never_js_undefined_type(program, v_ty)
  )
}

/// Returns `true` when an expression is trivially pure and cheap to evaluate conditionally
/// (no side effects, no exceptions, no allocations).
pub(super) fn is_simple_pure_expr(expr: &TypedExpr) -> bool {
  matches!(expr.kind, TypedExprKind::Literal(_) | TypedExprKind::Local { .. })
}

pub(super) fn struct_id(s: &CalcitStructDef, fallback_ns: Option<&str>, fallback_name: Option<&str>) -> String {
  if let Some(def_ref) = s.definition_ref.as_deref() {
    def_ref.to_owned()
  } else if let (Some(ns), Some(name)) = (fallback_ns, fallback_name) {
    format!("{ns}/{name}")
  } else {
    s.name.ref_str().to_owned()
  }
}

pub(super) fn enum_id(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>) -> String {
  if let Some(def_ref) = e.definition_ref() {
    if def_ref.as_ref() == "calcit.core/AnonymousEnum" {
      return "AnonymousEnum".to_owned();
    }
    def_ref.to_string()
  } else if let (Some(ns), Some(name)) = (fallback_ns, fallback_name) {
    format!("{ns}/{name}")
  } else {
    e.name().ref_str().to_owned()
  }
}

pub(super) fn trait_id(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  if let Some(def_ref) = t.definition_ref.as_deref() {
    def_ref.to_owned()
  } else if !fallback_ns.is_empty() {
    format!("{fallback_ns}/{fallback_name}")
  } else {
    t.name.ref_str().to_owned()
  }
}

pub(super) fn trait_cmp_key_js(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  if let Some(rid) = t.runtime_id {
    return format!("[1, 0, {rid}]");
  }
  let owner = t
    .definition_ref
    .as_deref()
    .map(str::to_owned)
    .or_else(|| (!fallback_ns.is_empty()).then(|| format!("{fallback_ns}/{fallback_name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  let methods: Vec<String> = t.methods.iter().map(|m| js_string(m.ref_str())).collect();
  format!("[0, {owner_js}, {}, [{}]]", js_string(t.name.ref_str()), methods.join(", "))
}

pub(super) fn impl_cmp_key_js(imp: &calcit_core::calcit::CalcitImpl) -> String {
  let origin_js = match &imp.origin {
    Some(t) => trait_cmp_key_js(t, "", t.name.ref_str()),
    None => "null".to_owned(),
  };
  let fields: Vec<String> = imp.fields.iter().map(|f| js_string(f.ref_str())).collect();
  format!("[{}, {origin_js}, [{}]]", js_string(imp.name.ref_str()), fields.join(", "))
}

pub(super) fn default_val_cmp_key_js(v: &Option<calcit_core::calcit::Calcit>) -> String {
  use calcit_core::calcit::Calcit;
  match v {
    None => "null".to_owned(),
    Some(Calcit::Bool(b)) => format!("[1, {b}]"),
    Some(Calcit::Number(n)) => format!("[2, {}]", emit_literal(&TypedLiteral::Number(*n))),
    Some(Calcit::Str(s)) => format!("[3, {}]", js_string(s)),
    Some(Calcit::Tag(t)) => format!("[4, {}]", js_string(t.ref_str())),
    Some(Calcit::List(_)) => "[5]".to_owned(),
    Some(Calcit::Map(_)) => "[6]".to_owned(),
    Some(Calcit::Set(_)) => "[7]".to_owned(),
    Some(other) => format!("[8, {}]", js_string(&other.lisp_str())),
  }
}

pub(super) fn type_cmp_key_js(ty: &calcit_core::calcit::CalcitTypeAnnotation, depth: usize) -> String {
  use calcit_core::calcit::{CalcitTypeAnnotation as T, SchemaKind};
  if depth > 12 {
    return "[99]".to_owned();
  }
  match ty {
    T::Dynamic => "[0]".to_owned(),
    T::Nil => "[1, \"Nil\"]".to_owned(),
    T::Unit => "[1, \"Unit\"]".to_owned(),
    T::Bool => "[1, \"Bool\"]".to_owned(),
    T::Number => "[1, \"Number\"]".to_owned(),
    T::Numeric(k) => format!("[2, {}]", js_string(k.tag_name())),
    T::String => "[1, \"String\"]".to_owned(),
    T::Symbol => "[1, \"Symbol\"]".to_owned(),
    T::Tag => "[1, \"Tag\"]".to_owned(),
    T::Buffer => "[1, \"Buffer\"]".to_owned(),
    T::BufList(inner) => format!("[25, {}]", type_cmp_key_js(inner, depth + 1)),
    T::CirruQuote => "[1, \"CirruQuote\"]".to_owned(),
    T::Method => "[1, \"Method\"]".to_owned(),
    T::FfiResource => "[1, \"FfiResource\"]".to_owned(),
    T::Any => "[1, \"Any\"]".to_owned(),
    T::JsObject => "[1, \"JsObject\"]".to_owned(),
    T::Never => "[1, \"Never\"]".to_owned(),
    T::DynFn => "[3]".to_owned(),
    T::TypeVar(v) => format!("[4, {}]", js_string(v)),
    T::AssocType(base, assoc, args) => {
      let projected = T::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
      if projected.as_ref() != ty {
        type_cmp_key_js(projected.as_ref(), depth + 1)
      } else if args.is_empty() {
        format!("[24, {}, {}]", type_cmp_key_js(base, depth + 1), js_string(assoc.ref_str()))
      } else {
        let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
        format!(
          "[24, {}, {}, [{}]]",
          type_cmp_key_js(base, depth + 1),
          js_string(assoc.ref_str()),
          items.join(", ")
        )
      }
    }
    T::List(inner) => format!("[5, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Set(inner) => format!("[6, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Map(k, v) => format!("[7, {}, {}]", type_cmp_key_js(k, depth + 1), type_cmp_key_js(v, depth + 1)),
    T::Tuple(slots) => {
      let items: Vec<String> = slots.iter().map(|s| type_cmp_key_js(s, depth + 1)).collect();
      format!("[8, [{}]]", items.join(", "))
    }
    T::Ref(inner, _) => format!("[9, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Variadic(inner) => format!("[10, {}]", type_cmp_key_js(inner, depth + 1)),
    T::Nullable(inner) => format!("[11, \"js-host\", {}]", type_cmp_key_js(inner, depth + 1)),
    T::JsPromise(inner) => format!("[26, {}]", type_cmp_key_js(inner, depth + 1)),
    T::OpenFamily(f) => format!("[12, {}]", js_string(&format!(":{}", f.tag_name()))),
    T::Union(u) => format!("[12, {}]", js_string(&calcit_core::Calcit::UnionDef(u.clone()).lisp_str())),
    T::TraitDef(t) => format!("[12, {}]", js_string(&calcit_core::Calcit::Trait(t.clone()).lisp_str())),
    T::ImplDef(i) => format!("[12, {}]", js_string(&calcit_core::Calcit::Impl(i.clone()).lisp_str())),
    T::Struct(s, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      format!("[13, {}, [{}]]", struct_cmp_key_js(s, None, None, depth + 1), items.join(", "))
    }
    T::Enum(e, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      format!("[14, {}, [{}]]", enum_cmp_key_js(e, None, None, depth + 1), items.join(", "))
    }
    T::StructDef(s) => format!("[15, {}]", struct_cmp_key_js(s, None, None, depth + 1)),
    T::EnumDef(e) => format!("[16, {}]", enum_cmp_key_js(e, None, None, depth + 1)),
    T::DynTrait(t) => format!("[18, {}]", trait_cmp_key_js(t, "", t.name.ref_str())),
    T::TraitSet(ts) => match ts.as_slice() {
      [t] => format!("[17, {}]", trait_cmp_key_js(t, "", t.name.ref_str())),
      _ => {
        let items: Vec<String> = ts.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
        format!("[19, [{}]]", items.join(", "))
      }
    },
    T::TypeRef(name, args) => {
      let items: Vec<String> = args.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      if let Some(s) = ty.resolve_to_struct() {
        format!("[13, {}, [{}]]", struct_cmp_key_js(&s, None, None, depth + 1), items.join(", "))
      } else if let Some(e) = ty.resolve_to_enum() {
        format!("[14, {}, [{}]]", enum_cmp_key_js(&e, None, None, depth + 1), items.join(", "))
      } else {
        format!("[20, {}, [{}]]", js_string(name.trim_start_matches('\'')), items.join(", "))
      }
    }
    T::TypeSlot(name) => format!("[21, {}]", js_string(name)),
    T::Syntax(_) => format!("[23, {}]", js_string(&ty.to_brief_string())),
    T::Macro(_) => format!("[24, {}]", js_string(&ty.to_brief_string())),
    T::Fn(info) => {
      let generics: Vec<String> = info.generics.iter().map(|g| js_string(g)).collect();
      let bounds: Vec<String> = info
        .where_bounds
        .iter()
        .map(|b| {
          let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
          format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
        })
        .collect();
      let args: Vec<String> = info.arg_types.iter().map(|a| type_cmp_key_js(a, depth + 1)).collect();
      let ret = type_cmp_key_js(&info.return_type, depth + 1);
      let kind_str = if matches!(info.fn_kind, SchemaKind::Macro) {
        "\"macro\""
      } else {
        "\"fn\""
      };
      let rest_js = info
        .rest_type
        .as_ref()
        .map_or_else(|| "null".to_owned(), |r| type_cmp_key_js(r, depth + 1));
      let is_async = info.is_async_invocation();
      let mut feats: Vec<String> = info.features.iter().map(|f| f.ref_str().to_owned()).collect();
      feats.sort();
      let feats_js: Vec<String> = feats.iter().map(|f| js_string(f)).collect();
      let open_js = info.open_reason.0.map_or_else(|| "null".to_owned(), |r| js_string(r.as_str()));
      format!(
        "[22, [{}], [{}], [{}], {ret}, {kind_str}, {rest_js}, {is_async}, [{}], {open_js}]",
        generics.join(", "),
        bounds.join(", "),
        args.join(", "),
        feats_js.join(", ")
      )
    }
  }
}

pub(super) fn struct_cmp_key_js(s: &CalcitStructDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, depth: usize) -> String {
  let owner = s
    .definition_ref
    .as_deref()
    .map(str::to_owned)
    .or_else(|| fallback_ns.zip(fallback_name).map(|(ns, name)| format!("{ns}/{name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  let fields: Vec<String> = s.fields.iter().map(|f| js_string(f.ref_str())).collect();
  if depth > 4 {
    return format!("[{owner_js}, {}, [{}]]", js_string(s.name.ref_str()), fields.join(", "));
  }
  let field_tys: Vec<String> = s.field_types.iter().map(|t| type_cmp_key_js(t, depth + 1)).collect();
  let generics: Vec<String> = s.generics.iter().map(|g| js_string(g)).collect();
  let bounds: Vec<String> = s
    .where_bounds
    .iter()
    .map(|b| {
      let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
      format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
    })
    .collect();
  let defaults: Vec<String> = s.field_defaults.iter().map(default_val_cmp_key_js).collect();
  let impls: Vec<String> = s.impls.iter().map(|i| impl_cmp_key_js(i)).collect();
  format!(
    "[{owner_js}, {}, [{}], [{}], [{}], [{}], [{}], [{}]]",
    js_string(s.name.ref_str()),
    fields.join(", "),
    field_tys.join(", "),
    generics.join(", "),
    bounds.join(", "),
    defaults.join(", "),
    impls.join(", ")
  )
}

pub(super) fn enum_cmp_key_js(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, depth: usize) -> String {
  let owner = e
    .definition_ref()
    .map(ToString::to_string)
    .or_else(|| fallback_ns.zip(fallback_name).map(|(ns, name)| format!("{ns}/{name}")));
  let owner_js = owner.as_deref().map_or_else(|| "null".to_owned(), js_string);
  if depth > 4 {
    return format!("[{owner_js}, {}]", js_string(e.name().ref_str()));
  }
  let generics: Vec<String> = e.generics().iter().map(|g| js_string(g)).collect();
  let bounds: Vec<String> = e
    .where_bounds()
    .iter()
    .map(|b| {
      let traits: Vec<String> = b.traits.iter().map(|t| trait_cmp_key_js(t, "", t.name.ref_str())).collect();
      format!("[{}, [{}]]", js_string(&b.name), traits.join(", "))
    })
    .collect();
  let variants: Vec<String> = e
    .variants()
    .iter()
    .map(|v| {
      let payloads: Vec<String> = v.payload_types().iter().map(|t| type_cmp_key_js(t, depth + 1)).collect();
      format!("[{}, [{}]]", js_string(v.tag.ref_str()), payloads.join(", "))
    })
    .collect();
  let impls: Vec<String> = e.impls.iter().map(|i| impl_cmp_key_js(i)).collect();
  format!(
    "[{owner_js}, {}, [{}], [{}], [{}], [{}]]",
    js_string(e.name().ref_str()),
    generics.join(", "),
    bounds.join(", "),
    variants.join(", "),
    impls.join(", ")
  )
}

pub(super) fn emit_calcit_impl_value(field_name: &str, val: &calcit_core::calcit::Calcit, ctx: &mut EmitContext<'_>) -> String {
  use calcit_core::calcit::Calcit;
  match val {
    Calcit::Nil => "null".to_owned(),
    Calcit::Unit => "undefined".to_owned(),
    Calcit::Bool(b) => b.to_string(),
    Calcit::Number(n) => emit_literal(&TypedLiteral::Number(*n)),
    Calcit::Str(s) => js_string(s),
    Calcit::Tag(t) => format!("Symbol.for({})", js_string(&format!(":{}", t.ref_str()))),
    Calcit::Symbol { sym, .. } => format!("$sym({})", js_string(sym)),
    Calcit::Import(imp) => {
      if ctx.program.modules.get(&imp.ns).is_some_and(|m| m.defs.contains_key(&imp.def)) {
        ctx.top_level_ident(&imp.ns, &imp.def)
      } else if imp.ns.as_ref() == CORE_NS {
        emit_core_global_ref(imp.def.as_ref(), ctx)
      } else {
        ctx.top_level_ident(&imp.ns, &imp.def)
      }
    }
    Calcit::Proc(proc) => {
      if let Some(arity) = proc.arity()
        && Some(arity.min) == arity.max
      {
        let mut params = Vec::with_capacity(arity.min);
        let mut args = Vec::with_capacity(arity.min);
        for i in 0..arity.min {
          let sym: Arc<str> = Arc::from(format!("_p{i}"));
          let idx = (60_900 + i) as u16;
          params.push(format!("_p{i}"));
          args.push(TypedExpr {
            ty: calcit_core::calcit::DYNAMIC_TYPE.clone(),
            kind: TypedExprKind::Local { sym, idx },
            location: None,
          });
        }
        let body_js = emit_call_proc(*proc, &args, ctx);
        format!("(({}) => {body_js})", params.join(", "))
      } else {
        format!("((..._xs) => $applyProc({}, _xs))", js_string(proc.as_ref()))
      }
    }
    other => {
      ctx.push_error(format!(
        "impl literal method `:{field_name}` carries unlowered value `{}` that cannot be emitted directly",
        other.lisp_str()
      ));
      "undefined".to_owned()
    }
  }
}

pub(super) fn emit_trait_def_js(t: &CalcitTrait, fallback_ns: &str, fallback_name: &str) -> String {
  let id = trait_id(t, fallback_ns, fallback_name);
  let has_owner = t.definition_ref.is_some() || !fallback_ns.is_empty();
  let runtime_id = t.runtime_id.map_or_else(|| "null".to_owned(), |r| r.to_string());
  let methods: Vec<String> = t.methods.iter().map(|m| js_string(m.ref_str())).collect();
  let cmp_key = trait_cmp_key_js(t, fallback_ns, fallback_name);
  format!(
    "Object.freeze({{ __kind: \"trait-def\", name: {}, shortName: {}, hasOwner: {has_owner}, runtimeSource: 0, runtimeId: {runtime_id}, methods: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(t.name.ref_str()),
    methods.join(", ")
  )
}

pub(super) fn emit_struct_def_js(
  s: &CalcitStructDef,
  fallback_ns: Option<&str>,
  fallback_name: Option<&str>,
  register: bool,
) -> String {
  let id = struct_id(s, fallback_ns, fallback_name);
  let has_owner = s.definition_ref.is_some() || (fallback_ns.is_some() && fallback_name.is_some());
  let fields: Vec<String> = s.fields.iter().map(|f| js_string(f.ref_str())).collect();
  let cmp_key = struct_cmp_key_js(s, fallback_ns, fallback_name, 0);
  let obj = format!(
    "Object.freeze({{ __kind: \"struct-def\", name: {}, shortName: {}, hasOwner: {has_owner}, fields: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(s.name.ref_str()),
    fields.join(", ")
  );
  if register { format!("$regStructDef({obj})") } else { obj }
}

pub(super) fn emit_enum_def_js(e: &CalcitEnumDef, fallback_ns: Option<&str>, fallback_name: Option<&str>, register: bool) -> String {
  let id = enum_id(e, fallback_ns, fallback_name);
  let has_owner = e.definition_ref().is_some() || (fallback_ns.is_some() && fallback_name.is_some());
  let variants: Vec<String> = e
    .variants()
    .iter()
    .map(|v| {
      let payloads: Vec<String> = v.payload_types().iter().map(|t| js_string(&t.to_brief_string())).collect();
      format!("[{}, [{}]]", js_string(v.tag.ref_str()), payloads.join(", "))
    })
    .collect();
  let cmp_key = enum_cmp_key_js(e, fallback_ns, fallback_name, 0);
  let obj = format!(
    "Object.freeze({{ __kind: \"enum-def\", name: {}, shortName: {}, hasOwner: {has_owner}, variants: [{}], cmpKey: {cmp_key} }})",
    js_string(&id),
    js_string(e.name().ref_str()),
    variants.join(", ")
  );
  if register { format!("$regEnumDef({obj})") } else { obj }
}

/// Resolve a statically known concrete nominal `defstruct` definition from a type annotation.
///
/// Returns `None` for open/polymorphic/host types (`DynTrait`, `TraitSet`, `TypeVar`, `Union`,
/// `Dynamic`, `JsObject`, etc.).
pub(super) fn concrete_nominal_struct_def(
  program: &TypedProgram,
  current_ns: &Arc<str>,
  ty: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitStructDef>> {
  use CalcitTypeAnnotation as T;
  // Check qualified/current-ns `TypeRef` against `program.modules` BEFORE `expand_schema_alias`,
  // because `expand_schema_alias` may expand a `TypeRef` into an unqualified `T::Struct`
  // lacking `definition_ref`.
  if let T::TypeRef(name, _) = ty.as_ref() {
    let stripped = name.trim_start_matches('\'');
    if let Some((ns, def_name)) = stripped.split_once('/') {
      if let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
        && let TypedDefKind::StructDef(s) = &def.kind
      {
        return Some(s.clone());
      }
    } else if let Some(def) = program.modules.get(current_ns.as_ref()).and_then(|m| m.defs.get(stripped))
      && let TypedDefKind::StructDef(s) = &def.kind
    {
      return Some(s.clone());
    }
  }
  let expanded = T::expand_schema_alias(ty);
  match expanded.as_ref() {
    T::Struct(s, _) => {
      if s.definition_ref.is_some() {
        return Some(s.clone());
      }
      if let T::TypeRef(name, _) = ty.as_ref()
        && let Some((ns, def_name)) = name.trim_start_matches('\'').split_once('/')
      {
        return Some(Arc::new(s.as_ref().clone().with_definition_ref(ns, def_name)));
      }
      Some(s.clone())
    }
    T::TypeRef(name, _) => {
      let stripped = name.trim_start_matches('\'');
      if let Some((ns, def_name)) = stripped.split_once('/')
        && let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
        && let TypedDefKind::StructDef(s) = &def.kind
      {
        return Some(s.clone());
      }
      if let Some(mut s) = expanded.resolve_to_struct() {
        if s.definition_ref.is_none()
          && let Some((ns, def_name)) = stripped.split_once('/')
        {
          s = s.with_definition_ref(ns, def_name);
        }
        return Some(Arc::new(s));
      }
      None
    }
    _ => None,
  }
}

/// Resolve a statically proven concrete nominal type ID (`"<ns>/<Name>"`) from a type annotation.
///
/// Only concrete nominal structs and enums with a qualified definition identity match;
/// existential `DynTrait`, `TraitSet`, `TypeVar`, `Union`, `Dynamic`, `Any`, `Nullable`, and
/// `JsObject` always return `None` so dynamic dispatch and FFI boundaries remain untouched.
pub(super) fn concrete_nominal_type_id(program: &TypedProgram, ty: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  use CalcitTypeAnnotation as T;
  if let T::TypeRef(name, _) = ty.as_ref() {
    let stripped = name.trim_start_matches('\'');
    if matches!(stripped, "Option" | "calcit.core/Option") {
      return Some("calcit.core/Option".to_owned());
    }
    if matches!(stripped, "Result" | "calcit.core/Result") {
      return Some("calcit.core/Result".to_owned());
    }
    if let Some((ns, def_name)) = stripped.split_once('/')
      && let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
    {
      match &def.kind {
        TypedDefKind::StructDef(s) => return Some(struct_id(s, Some(ns), Some(def_name))),
        TypedDefKind::EnumDef(e) => return Some(enum_id(e, Some(ns), Some(def_name))),
        _ => {}
      }
    }
  }
  let expanded = T::expand_schema_alias(ty);
  match expanded.as_ref() {
    T::Struct(s, _) if s.definition_ref.is_some() => Some(struct_id(s, None, None)),
    T::Enum(e, _) => {
      if e.definition_ref().is_some() {
        let id = enum_id(e, None, None);
        if id != "AnonymousEnum" {
          return Some(id);
        }
      } else if e.name().ref_str() == "Option" {
        return Some("calcit.core/Option".to_owned());
      } else if e.name().ref_str() == "Result" {
        return Some("calcit.core/Result".to_owned());
      }
      None
    }
    T::TypeRef(name, _) => {
      if let Some(s) = expanded.resolve_to_struct()
        && s.definition_ref.is_some()
      {
        return Some(struct_id(&s, None, None));
      }
      if let Some(e) = expanded.resolve_to_enum()
        && e.definition_ref().is_some()
      {
        let id = enum_id(&e, None, None);
        if id != "AnonymousEnum" {
          return Some(id);
        }
      }
      let stripped = name.trim_start_matches('\'');
      if matches!(stripped, "Option" | "calcit.core/Option") {
        return Some("calcit.core/Option".to_owned());
      }
      if matches!(stripped, "Result" | "calcit.core/Result") {
        return Some("calcit.core/Result".to_owned());
      }
      if let Some((ns, def_name)) = stripped.split_once('/')
        && let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
      {
        match &def.kind {
          TypedDefKind::StructDef(s) => return Some(struct_id(s, Some(ns), Some(def_name))),
          TypedDefKind::EnumDef(e) => return Some(enum_id(e, Some(ns), Some(def_name))),
          _ => {}
        }
      }
      None
    }
    _ => None,
  }
}

/// Returns `true` when `ty` is a concrete built-in non-nominal type that is guaranteed
/// at runtime never to be a `dyn` wrapper or nominal `__struct`/`__enum` object.
pub(super) fn is_concrete_non_nominal_primitive(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  use CalcitTypeAnnotation as T;
  matches!(
    T::expand_schema_alias(ty).as_ref(),
    T::Unit
      | T::Nil
      | T::Bool
      | T::Number
      | T::Numeric(_)
      | T::String
      | T::Symbol
      | T::Tag
      | T::Buffer
      | T::List(_)
      | T::Set(_)
      | T::Map(_, _)
  )
}

/// Static devirtualization target for a concrete `defimpl` method.
#[derive(Clone, Debug)]
pub(super) enum DevirtTarget {
  /// Direct call to an existing hoisted top-level function referenced by the `defimpl`.
  GlobalFn { ns: Arc<str>, def: Arc<str> },
  /// Direct call to the hoisted helper function emitted alongside `defimpl` for an inline lambda.
  ImplLambda {
    impl_ns: Arc<str>,
    impl_def: Arc<str>,
    method: Arc<str>,
  },
}

/// Result of looking up a trait method or dot-method in [`DevirtIndex`].
#[derive(Clone, Debug)]
pub(super) enum DevirtResolution {
  /// Exactly one `defimpl` matched and can be called directly.
  Unique(DevirtTarget),
  /// No matching `defimpl` exists in the program (safe to try built-in fast paths).
  NotFound,
  /// Multiple impls matched (ambiguous) or the method expression is not directly callable;
  /// must fall back to dynamic runtime dispatch (`$traitCall` / `$callMethod`).
  DynamicFallback,
}

struct ImplEntry {
  trait_label: String,
  methods: BTreeMap<String, Option<DevirtTarget>>,
}

/// Program-wide index of `TypedDefKind::ImplDef` definitions keyed by concrete nominal type ID,
/// used to devirtualize statically proven `TraitCall` and `CallMethod` sites in JS codegen.
pub(super) struct DevirtIndex {
  by_type: HashMap<String, Vec<ImplEntry>>,
}

impl DevirtIndex {
  pub(super) fn build(program: &TypedProgram) -> Self {
    let mut by_type: HashMap<String, Vec<ImplEntry>> = HashMap::new();
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let TypedDefKind::ImplDef(impl_def) = &def.kind else {
          continue;
        };
        let Some(qualified_type) = infer_impl_target_type_id(program, def, impl_def) else {
          continue;
        };
        let trait_label = impl_def
          .origin
          .as_ref()
          .map(|t| trait_id(t, &def.ns, t.name.ref_str()))
          .unwrap_or_else(|| impl_def.name.ref_str().to_owned());

        let mut methods = BTreeMap::new();
        for (method_tag, method_expr) in &impl_def.methods {
          let target = match &method_expr.kind {
            TypedExprKind::GlobalRef {
              ns: fn_ns, def: fn_def, ..
            } => {
              let is_hoisted_js_fn = program.modules.get(fn_ns).and_then(|m| m.defs.get(fn_def)).is_some_and(|d| {
                matches!(
                  &d.kind,
                  TypedDefKind::Function(f) if !matches!(f.export_kind, TypedExportKind::WasmImport { .. })
                )
              });
              if is_hoisted_js_fn {
                Some(DevirtTarget::GlobalFn {
                  ns: fn_ns.clone(),
                  def: fn_def.clone(),
                })
              } else {
                None
              }
            }
            TypedExprKind::Lambda(_) => Some(DevirtTarget::ImplLambda {
              impl_ns: ns.clone(),
              impl_def: def_name.clone(),
              method: Arc::from(method_tag.ref_str()),
            }),
            _ => None,
          };
          methods.insert(method_tag.ref_str().to_owned(), target);
        }

        by_type.entry(qualified_type).or_default().push(ImplEntry { trait_label, methods });
      }
    }
    Self { by_type }
  }

  /// Resolve `(&trait-call Trait :method receiver ...)` for a concrete nominal receiver type.
  pub(super) fn resolve_trait_method(&self, type_id: &str, trait_id: &str, method: &str) -> DevirtResolution {
    let Some(entries) = self.by_type.get(type_id) else {
      return DevirtResolution::NotFound;
    };
    let mut matched: Option<&ImplEntry> = None;
    for entry in entries {
      if entry.trait_label == trait_id {
        if matched.is_some() {
          return DevirtResolution::DynamicFallback;
        }
        matched = Some(entry);
      }
    }
    let Some(entry) = matched else {
      return DevirtResolution::NotFound;
    };
    match entry.methods.get(method) {
      Some(Some(target)) => DevirtResolution::Unique(target.clone()),
      _ => DevirtResolution::DynamicFallback,
    }
  }

  /// Resolve `(.method receiver ...)` for a concrete nominal receiver type.
  pub(super) fn resolve_nominal_method(&self, type_id: &str, method: &str) -> DevirtResolution {
    let Some(entries) = self.by_type.get(type_id) else {
      return DevirtResolution::NotFound;
    };
    let mut matched: Option<&Option<DevirtTarget>> = None;
    for entry in entries {
      if let Some(target_opt) = entry.methods.get(method) {
        if matched.is_some() {
          // Ambiguous method across multiple impls: let runtime `$callMethod` report it.
          return DevirtResolution::DynamicFallback;
        }
        matched = Some(target_opt);
      }
    }
    match matched {
      None => DevirtResolution::NotFound,
      Some(Some(target)) => DevirtResolution::Unique(target.clone()),
      Some(None) => DevirtResolution::DynamicFallback,
    }
  }
}
