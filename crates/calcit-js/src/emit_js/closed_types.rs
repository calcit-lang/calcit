use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::Arc;

use cirru_edn::EdnTag;

use calcit_core::builtins::meta::js_gensym;
use calcit_core::calcit::data_shape::DataShapeGraph;
use calcit_core::calcit::{
  self, Calcit, CalcitEnumDef, CalcitImport, CalcitList, CalcitProc, CalcitStructDef, CalcitTypeAnnotation, ImportInfo,
};
use calcit_core::runner::preprocess::infer_static_type_from_expr;

use super::args::{gen_fixed_args_with_temps, is_complex_syntax};
use super::symbols::escape_var;
use super::tags;
use super::{ImportsDict, detect_await, detect_await_node, get_proc_prefix, has_spread_arg, to_js_code, wrap_call_with_prelude};

/// Shared emission context passed to closed-type JS specializations.
pub(super) struct ClosedEmitCtx<'a> {
  pub ns: &'a str,
  pub local_defs: &'a HashSet<Arc<str>>,
  pub file_imports: &'a RefCell<ImportsDict>,
  pub tags: &'a RefCell<HashSet<EdnTag>>,
  pub return_label: Option<&'a str>,
  pub inline_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosedScalarEq {
  /// JS `===` matches Calcit `&=` on Bool, String, Tag, Nil, and Unit.
  TripleEq,
  /// Numbers need `NaN === NaN` to hold (`0 === -0` already holds under `===`).
  NumberNaNSafe,
}

#[derive(Debug, Clone)]
enum ClosedEqualityKind {
  /// At least one side or both proven types guarantee plain `===` is exact.
  StrictTripleEq,
  /// Both sides are proven `Number`/`Numeric` without a non-NaN literal.
  NumberNaNSafe,
  /// Comparing a proven closed `Enum` (including `Option`) against a pure nullary variant.
  NullaryEnumTag { enum_is_lhs: bool, tag: EdnTag },
  /// Comparing two proven `Option<T>` values with a closed scalar payload.
  ClosedOptionScalar(ClosedScalarEq),
  /// Comparing two proven instances of the same closed `Struct` with scalar fields.
  ClosedSameStruct(Vec<ClosedScalarEq>),
  /// Comparing two proven `Tuple` values of equal arity with scalar slots.
  ClosedTuple(Vec<ClosedScalarEq>),
}

/// Maximum number of scalar slots unrolled inline for closed Struct/Tuple equality.
const MAX_UNROLLED_EQ_SLOTS: usize = 4;

/// Resolve the expanded non-nullable static type of an already-preprocessed expression.
fn closed_value_type(expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  let inferred = infer_static_type_from_expr(expr)?;
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&inferred);
  if matches!(
    expanded.as_ref(),
    CalcitTypeAnnotation::Nullable(..) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
  ) {
    return None;
  }
  Some(expanded)
}

fn scalar_eq_kind(ty: &CalcitTypeAnnotation) -> Option<ClosedScalarEq> {
  match ty {
    CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Tag
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::Unit => Some(ClosedScalarEq::TripleEq),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(ClosedScalarEq::NumberNaNSafe),
    _ => None,
  }
}

fn is_strict_triple_eq_literal(expr: &Calcit) -> bool {
  match expr {
    Calcit::Bool(_) | Calcit::Str(_) | Calcit::Tag(_) | Calcit::Nil | Calcit::Unit => true,
    Calcit::Number(n) => !n.is_nan(),
    _ => false,
  }
}

fn is_option_annotation(ty: &CalcitTypeAnnotation) -> bool {
  ty.is_option_type()
    || matches!(
      ty,
      CalcitTypeAnnotation::EnumValue(def) if def.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Option")
    )
}

fn is_result_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let name = name.trim_start_matches('\'').trim_start_matches(':');
      args.len() == 2 && matches!(name, "Result" | "calcit.core/Result")
    }
    CalcitTypeAnnotation::Enum(base, args) => {
      args.len() == 2 && base.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Result")
    }
    CalcitTypeAnnotation::EnumValue(base) => base.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Result"),
    _ => false,
  }
}

/// Whether `expr` is proven to be a non-nullable `calcit.core/Option<T>` value.
pub(super) fn is_proven_option_expr(expr: &Calcit) -> bool {
  closed_value_type(expr).is_some_and(|ty| is_option_annotation(ty.as_ref()))
}

/// Whether `expr` is proven to be a non-nullable `calcit.core/Result<T, E>` value.
pub(super) fn is_proven_result_expr(expr: &Calcit) -> bool {
  closed_value_type(expr).is_some_and(|ty| is_result_annotation(ty.as_ref()))
}

/// Whether `expr` is proven to be a non-nullable enum matching `expected_def`.
pub(super) fn expr_is_proven_enum_def(expr: &Calcit, expected_def: &CalcitEnumDef) -> bool {
  let Some(ty) = closed_value_type(expr) else {
    return false;
  };
  let Some(actual_def) = ty.resolve_to_enum() else {
    return false;
  };
  same_enum_def(&actual_def, expected_def)
}

fn same_enum_def(actual: &CalcitEnumDef, expected: &CalcitEnumDef) -> bool {
  actual.same_nominal_definition(expected)
    || actual.shares_local_definition_storage(expected)
    || (actual.definition_ref().is_some() && actual.definition_ref() == expected.definition_ref() && actual.name() == expected.name())
}

fn same_struct_def(actual: &CalcitStructDef, expected: &CalcitStructDef) -> bool {
  actual.same_nominal_definition(expected)
    || actual.shares_local_definition_storage(expected)
    || (actual.definition_ref.is_some() && actual.definition_ref == expected.definition_ref && actual.name == expected.name)
}

fn struct_fields_are_canonical(struct_def: &CalcitStructDef) -> bool {
  struct_def.fields.windows(2).all(|pair| pair[0].ref_str() < pair[1].ref_str())
}

fn contains_open_or_unproven_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::Nullable(..)
    | CalcitTypeAnnotation::JsObject
    | CalcitTypeAnnotation::Custom(_)
    | CalcitTypeAnnotation::Trait(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::Method
    | CalcitTypeAnnotation::AnonymousEnum
    | CalcitTypeAnnotation::Any
    | CalcitTypeAnnotation::TypeSlot(_) => true,
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Ref(inner, _) => {
      contains_open_or_unproven_type(inner.as_ref())
    }
    CalcitTypeAnnotation::Variadic(inner) => contains_open_or_unproven_type(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => contains_open_or_unproven_type(k.as_ref()) || contains_open_or_unproven_type(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| contains_open_or_unproven_type(item.as_ref())),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.iter().any(|arg| contains_open_or_unproven_type(arg.as_ref()))
    }
    _ => false,
  }
}

/// Whether `expr` can be referenced more than once in emitted JS without
/// duplicating side effects or changing evaluation order.
fn is_js_reusable_atom(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::Local(_) | Calcit::Number(_) | Calcit::Bool(_) | Calcit::Str(_) | Calcit::Tag(_) | Calcit::Nil | Calcit::Unit
  )
}

fn is_reusable_proto_ref(expr: &Calcit, current_ns: &str) -> bool {
  match expr {
    Calcit::Local(_) => true,
    Calcit::Import(item) => {
      item.ns.as_ref() == current_ns
        || matches!(
          item.info.as_ref(),
          ImportInfo::Core { .. } | ImportInfo::SameFile { .. } | ImportInfo::NsAs { .. }
        )
    }
    _ => false,
  }
}

fn emit_reusable_proto(expr: &Calcit, ctx: &ClosedEmitCtx<'_>, prelude: &mut String) -> Result<String, String> {
  if is_reusable_proto_ref(expr, ctx.ns) {
    to_js_code(expr, ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)
  } else {
    emit_reusable_arg(expr, ctx, prelude)
  }
}

fn emit_reusable_arg(expr: &Calcit, ctx: &ClosedEmitCtx<'_>, prelude: &mut String) -> Result<String, String> {
  if is_js_reusable_atom(expr) && !is_complex_syntax(expr) {
    to_js_code(expr, ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)
  } else {
    let tmp = escape_var(&js_gensym("tmp"));
    let value = to_js_code(expr, ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)?;
    writeln!(prelude, "let {tmp} = {value};").expect("write");
    Ok(tmp)
  }
}

fn register_tag(tag: &EdnTag, tags: &RefCell<HashSet<EdnTag>>) -> String {
  tags.borrow_mut().insert(tag.to_owned());
  tags::tag_access(tag.ref_str())
}

fn is_pure_enum_proto_node(expr: &Calcit) -> bool {
  matches!(expr, Calcit::Local(_) | Calcit::Import(_) | Calcit::EnumDef(_))
}

/// Recognizes a side-effect-free nullary enum literal (`None`, `(:none)`, `Option :none`, ...).
fn match_pure_nullary_enum_literal(expr: &Calcit) -> Option<(CalcitEnumDef, EdnTag)> {
  match expr {
    Calcit::Enum(enum_val) if enum_val.extra.is_empty() => {
      let enum_def = enum_val.sum_type.as_ref()?.as_ref().clone();
      let Calcit::Tag(tag) = &*enum_val.tag else {
        return None;
      };
      Some((enum_def, tag.clone()))
    }
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "None" => {
      let ty = closed_value_type(expr)?;
      let enum_def = ty.resolve_to_enum()?;
      Some((enum_def, EdnTag::from("none")))
    }
    Calcit::List(items) if items.len() == 3 && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))) => {
      let proto = items.get(1)?;
      if !is_pure_enum_proto_node(proto) {
        return None;
      }
      let Calcit::Tag(tag) = items.get(2)? else {
        return None;
      };
      let proto_ty = closed_value_type(proto)?;
      let CalcitTypeAnnotation::EnumDef(enum_def) = proto_ty.as_ref() else {
        return None;
      };
      let variant = enum_def.find_variant(tag)?;
      if variant.arity() != 0 {
        return None;
      }
      Some((enum_def.as_ref().clone(), tag.clone()))
    }
    _ => None,
  }
}

fn classify_closed_equality(lhs: &Calcit, rhs: &Calcit) -> Option<ClosedEqualityKind> {
  if is_strict_triple_eq_literal(lhs) || is_strict_triple_eq_literal(rhs) {
    return Some(ClosedEqualityKind::StrictTripleEq);
  }

  let lhs_ty = closed_value_type(lhs);
  let rhs_ty = closed_value_type(rhs);

  if let (Some(lt), Some(rt)) = (&lhs_ty, &rhs_ty) {
    match (scalar_eq_kind(lt.as_ref()), scalar_eq_kind(rt.as_ref())) {
      (Some(ClosedScalarEq::TripleEq), Some(ClosedScalarEq::TripleEq)) if lt.as_ref() == rt.as_ref() => {
        return Some(ClosedEqualityKind::StrictTripleEq);
      }
      (Some(ClosedScalarEq::NumberNaNSafe), Some(ClosedScalarEq::NumberNaNSafe)) => {
        return Some(ClosedEqualityKind::NumberNaNSafe);
      }
      _ => {}
    }

    if is_option_annotation(lt.as_ref())
      && is_option_annotation(rt.as_ref())
      && let (Some(li), Some(ri)) = (lt.option_payload(), rt.option_payload())
    {
      let li = CalcitTypeAnnotation::expand_value_type_aliases(&li);
      let ri = CalcitTypeAnnotation::expand_value_type_aliases(&ri);
      if let (Some(lk), Some(rk)) = (scalar_eq_kind(li.as_ref()), scalar_eq_kind(ri.as_ref()))
        && lk == rk
      {
        return Some(ClosedEqualityKind::ClosedOptionScalar(lk));
      }
    }

    if let (Some(ls), Some(rs)) = (lt.resolve_to_struct(), rt.resolve_to_struct())
      && same_struct_def(&ls, &rs)
      && ls.definition_ref.is_some()
      && ls.fields.len() <= MAX_UNROLLED_EQ_SLOTS
      && ls.field_types.len() == ls.fields.len()
      && struct_fields_are_canonical(&ls)
      && let Some(field_kinds) = ls
        .field_types
        .iter()
        .map(|ft| scalar_eq_kind(CalcitTypeAnnotation::expand_value_type_aliases(ft).as_ref()))
        .collect::<Option<Vec<_>>>()
    {
      return Some(ClosedEqualityKind::ClosedSameStruct(field_kinds));
    }

    if let (CalcitTypeAnnotation::Tuple(la), CalcitTypeAnnotation::Tuple(rb)) = (lt.as_ref(), rt.as_ref())
      && la.len() == rb.len()
      && la.len() <= MAX_UNROLLED_EQ_SLOTS
      && let Some(slot_kinds) = la
        .iter()
        .zip(rb.iter())
        .map(|(a, b)| {
          let ka = scalar_eq_kind(CalcitTypeAnnotation::expand_value_type_aliases(a).as_ref())?;
          let kb = scalar_eq_kind(CalcitTypeAnnotation::expand_value_type_aliases(b).as_ref())?;
          (ka == kb).then_some(ka)
        })
        .collect::<Option<Vec<_>>>()
    {
      return Some(ClosedEqualityKind::ClosedTuple(slot_kinds));
    }
  }

  if let Some((rhs_def, tag)) = match_pure_nullary_enum_literal(rhs)
    && expr_is_proven_enum_def(lhs, &rhs_def)
  {
    return Some(ClosedEqualityKind::NullaryEnumTag { enum_is_lhs: true, tag });
  }
  if let Some((lhs_def, tag)) = match_pure_nullary_enum_literal(lhs)
    && expr_is_proven_enum_def(rhs, &lhs_def)
  {
    return Some(ClosedEqualityKind::NullaryEnumTag { enum_is_lhs: false, tag });
  }

  None
}

fn emit_slot_eq(lhs_slot: &str, rhs_slot: &str, kind: ClosedScalarEq) -> String {
  match kind {
    ClosedScalarEq::TripleEq => format!("({lhs_slot} === {rhs_slot})"),
    ClosedScalarEq::NumberNaNSafe => {
      format!("({lhs_slot} === {rhs_slot} || (Number.isNaN({lhs_slot}) && Number.isNaN({rhs_slot})))")
    }
  }
}

fn try_emit_closed_equality(lhs: &Calcit, rhs: &Calcit, negated: bool, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  let Some(kind) = classify_closed_equality(lhs, rhs) else {
    return Ok(None);
  };
  let has_await = detect_await_node(lhs) || detect_await_node(rhs);

  match kind {
    ClosedEqualityKind::StrictTripleEq => {
      let args_slice = [lhs.clone(), rhs.clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let op = if negated { "!==" } else { "===" };
      let expr = format!("({} {op} {})", arg_codes[0], arg_codes[1]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    ClosedEqualityKind::NumberNaNSafe => {
      let mut prelude = String::new();
      let va = emit_reusable_arg(lhs, ctx, &mut prelude)?;
      let vb = emit_reusable_arg(rhs, ctx, &mut prelude)?;
      let eq_expr = format!("({va} === {vb} || (Number.isNaN({va}) && Number.isNaN({vb})))");
      let expr = if negated { format!("(!{eq_expr})") } else { eq_expr };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    ClosedEqualityKind::NullaryEnumTag { enum_is_lhs, tag } => {
      let mut prelude = String::new();
      let target = if enum_is_lhs { lhs } else { rhs };
      let val_code = emit_reusable_arg(target, ctx, &mut prelude)?;
      let tag_code = register_tag(&tag, ctx.tags);
      let expr = if negated {
        format!("({val_code}.tag !== {tag_code} || {val_code}.extra.length !== 0)")
      } else {
        format!("({val_code}.tag === {tag_code} && {val_code}.extra.length === 0)")
      };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    ClosedEqualityKind::ClosedOptionScalar(inner_kind) => {
      let mut prelude = String::new();
      let va = emit_reusable_arg(lhs, ctx, &mut prelude)?;
      let vb = emit_reusable_arg(rhs, ctx, &mut prelude)?;
      let payload_eq = emit_slot_eq(&format!("{va}.extra[0]"), &format!("{vb}.extra[0]"), inner_kind);
      let eq_expr = format!(
        "({va} === {vb} || ({va}.tag === {vb}.tag && {va}.extra.length === {vb}.extra.length && ({va}.extra.length === 0 || {payload_eq})))"
      );
      let expr = if negated { format!("(!{eq_expr})") } else { eq_expr };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    ClosedEqualityKind::ClosedSameStruct(field_kinds) => {
      let mut prelude = String::new();
      let va = emit_reusable_arg(lhs, ctx, &mut prelude)?;
      let vb = emit_reusable_arg(rhs, ctx, &mut prelude)?;
      let n = field_kinds.len();
      let mut checks = vec![
        format!("{va}.name === {vb}.name"),
        format!("{va}.structRef.definitionRef === {vb}.structRef.definitionRef"),
        format!("{va}.values.length === {n}"),
        format!("{vb}.values.length === {n}"),
      ];
      for (idx, kind) in field_kinds.iter().enumerate() {
        checks.push(emit_slot_eq(&format!("{va}.values[{idx}]"), &format!("{vb}.values[{idx}]"), *kind));
      }
      let eq_expr = format!("({va} === {vb} || ({}))", checks.join(" && "));
      let expr = if negated { format!("(!{eq_expr})") } else { eq_expr };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    ClosedEqualityKind::ClosedTuple(slot_kinds) => {
      let mut prelude = String::new();
      let va = emit_reusable_arg(lhs, ctx, &mut prelude)?;
      let vb = emit_reusable_arg(rhs, ctx, &mut prelude)?;
      let n = slot_kinds.len();
      let mut checks = vec![format!("{va}.len() === {n}"), format!("{vb}.len() === {n}")];
      for (idx, kind) in slot_kinds.iter().enumerate() {
        checks.push(emit_slot_eq(&format!("{va}.get({idx})"), &format!("{vb}.get({idx})"), *kind));
      }
      let eq_expr = format!("({va} === {vb} || ({}))", checks.join(" && "));
      let expr = if negated { format!("(!{eq_expr})") } else { eq_expr };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
  }
}

fn core_import_name(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => Some(def.as_ref()),
    _ => None,
  }
}

/// Whether `condition` is guaranteed to emit a plain JS `boolean` via closed-type specialization.
pub(super) fn is_closed_guaranteed_js_bool_call(items: &CalcitList, current_ns: &str) -> bool {
  let Some(head) = items.first() else {
    return false;
  };
  let body = items.drop_left();
  if has_spread_arg(&body) {
    return false;
  }
  match head {
    Calcit::Proc(CalcitProc::NativeEquals) if body.len() == 2 => classify_closed_equality(&body[0], &body[1]).is_some(),
    Calcit::Method(name, calcit::MethodKind::Invoke(_))
      if current_ns != calcit::CORE_NS
        && body.len() == 1
        && ((matches!(name.as_ref(), "some?" | "none?") && is_proven_option_expr(&body[0]))
          || (matches!(name.as_ref(), "ok?" | "err?") && is_proven_result_expr(&body[0]))) =>
    {
      if let Some(receiver_ty) = closed_value_type(&body[0])
        && let Ok(Some(callable)) =
          calcit_core::runner::preprocess::resolve_runtime_method_callable(receiver_ty.as_ref(), true, name.as_ref(), current_ns)
      {
        matches!(
          core_import_name(&callable),
          Some("option:some?" | "option:none?" | "result:ok?" | "result:err?")
        )
      } else {
        false
      }
    }
    Calcit::Proc(CalcitProc::NativeListEmpty) if body.len() == 1 => closed_value_type(&body[0])
      .is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_))),
    Calcit::Proc(CalcitProc::NativeStrEmpty) if body.len() == 1 => {
      closed_value_type(&body[0]).is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::String))
    }
    _ if current_ns != calcit::CORE_NS => match core_import_name(head) {
      Some("=" | "not=" | "/=") if body.len() == 2 => classify_closed_equality(&body[0], &body[1]).is_some(),
      Some("option:some?" | "option:none?") if body.len() == 1 => is_proven_option_expr(&body[0]),
      Some("result:ok?" | "result:err?") if body.len() == 1 => is_proven_result_expr(&body[0]),
      Some("empty?") if body.len() == 1 => closed_value_type(&body[0])
        .is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_))),
      _ => false,
    },
    _ => false,
  }
}

fn emit_variant_tag_predicate(arg: &Calcit, variant: &str, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  let args_slice = [arg.clone()];
  let (prelude, arg_codes) = gen_fixed_args_with_temps(
    &args_slice,
    ctx.ns,
    ctx.local_defs,
    ctx.file_imports,
    ctx.tags,
    ctx.return_label.is_some(),
    ctx.inline_all,
  )?;
  let tag_code = register_tag(&EdnTag::from(variant), ctx.tags);
  let expr = format!("({}.tag === {tag_code})", arg_codes[0]);
  Ok(Some(wrap_call_with_prelude(
    prelude,
    expr,
    ctx.return_label,
    detect_await_node(arg),
  )))
}

fn emit_variant_unwrap_or(args: &CalcitList, variant: &str, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  let mut prelude = String::new();
  let enum_v = emit_reusable_arg(&args[0], ctx, &mut prelude)?;
  let fallback_v = to_js_code(&args[1], ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)?;
  // Preserve eager call evaluation order: evaluate fallback before branching if non-atom.
  let fallback_code = if is_js_reusable_atom(&args[1]) && !is_complex_syntax(&args[1]) {
    fallback_v
  } else {
    let tmp = escape_var(&js_gensym("tmp"));
    writeln!(prelude, "let {tmp} = {fallback_v};").expect("write");
    tmp
  };
  let variant_tag = register_tag(&EdnTag::from(variant), ctx.tags);
  let expr = format!("({enum_v}.tag === {variant_tag} && {enum_v}.extra.length === 1 ? {enum_v}.extra[0] : {fallback_code})");
  Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, detect_await(args))))
}

fn emit_unary_closed_expr(
  arg: &Calcit,
  ctx: &ClosedEmitCtx<'_>,
  format_expr: impl FnOnce(&str) -> String,
) -> Result<Option<String>, String> {
  let args_slice = [arg.clone()];
  let (prelude, arg_codes) = gen_fixed_args_with_temps(
    &args_slice,
    ctx.ns,
    ctx.local_defs,
    ctx.file_imports,
    ctx.tags,
    ctx.return_label.is_some(),
    ctx.inline_all,
  )?;
  let expr = format_expr(&arg_codes[0]);
  Ok(Some(wrap_call_with_prelude(
    prelude,
    expr,
    ctx.return_label,
    detect_await_node(arg),
  )))
}

fn try_emit_closed_count(arg: &Calcit, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  let Some(ty) = closed_value_type(arg) else {
    return Ok(None);
  };
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_)) {
    emit_unary_closed_expr(arg, ctx, |v| format!("{v}.len()"))
  } else {
    Ok(None)
  }
}

fn try_emit_closed_empty(arg: &Calcit, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  let Some(ty) = closed_value_type(arg) else {
    return Ok(None);
  };
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_)) {
    emit_unary_closed_expr(arg, ctx, |v| format!("{v}.isEmpty()"))
  } else {
    Ok(None)
  }
}

/// Specializes calls to `calcit.core` functions (`=`, `not=`, `/=`, `Some`, `option:*`, `result:*`,
/// `count`, `empty?`) when called either directly or via static method / trait resolution.
pub(super) fn try_emit_core_callable_specialized_js(
  callable: &Calcit,
  args: &CalcitList,
  ctx: &ClosedEmitCtx<'_>,
) -> Result<Option<String>, String> {
  if ctx.ns == calcit::CORE_NS || has_spread_arg(args) {
    return Ok(None);
  }
  let Some(def_name) = core_import_name(callable) else {
    return Ok(None);
  };
  let proc_prefix = get_proc_prefix(ctx.ns);
  let has_await = detect_await(args);

  match def_name {
    "=" if args.len() == 2 => try_emit_closed_equality(&args[0], &args[1], false, ctx),
    "not=" | "/=" if args.len() == 2 => try_emit_closed_equality(&args[0], &args[1], true, ctx),
    "count" if args.len() == 1 => try_emit_closed_count(&args[0], ctx),
    "empty?" if args.len() == 1 => try_emit_closed_empty(&args[0], ctx),
    "Some" if args.len() == 1 => {
      let args_slice = [args[0].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let tag_code = register_tag(&EdnTag::from("some"), ctx.tags);
      let expr = format!("new {proc_prefix}CalcitEnumValue({tag_code}, [{}], $clt.Option)", arg_codes[0]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }
    "option:some?" if args.len() == 1 && is_proven_option_expr(&args[0]) => emit_variant_tag_predicate(&args[0], "some", ctx),
    "option:none?" if args.len() == 1 && is_proven_option_expr(&args[0]) => emit_variant_tag_predicate(&args[0], "none", ctx),
    "option:unwrap" if args.len() == 1 && is_proven_option_expr(&args[0]) => {
      let mut prelude = String::new();
      let opt_v = emit_reusable_arg(&args[0], ctx, &mut prelude)?;
      let some_tag = register_tag(&EdnTag::from("some"), ctx.tags);
      let err_var = js_gensym("err");
      if let Some(label) = ctx.return_label {
        let stmt = format!(
          "if ({opt_v}.tag === {some_tag} && {opt_v}.extra.length === 1) {{ {label}{opt_v}.extra[0] }} else {{ let {err_var} = new Error(\"option:unwrap-received-none\"); {err_var}.data = null; throw {err_var}; }}"
        );
        Ok(Some(format!("{prelude}{stmt}")))
      } else {
        let expr = format!(
          "({opt_v}.tag === {some_tag} && {opt_v}.extra.length === 1 ? {opt_v}.extra[0] : (() => {{ let {err_var} = new Error(\"option:unwrap-received-none\"); {err_var}.data = null; throw {err_var}; }})())"
        );
        Ok(Some(wrap_call_with_prelude(prelude, expr, None, has_await)))
      }
    }
    "option:unwrap-or" if args.len() == 2 && is_proven_option_expr(&args[0]) => emit_variant_unwrap_or(args, "some", ctx),
    "result:ok?" if args.len() == 1 && is_proven_result_expr(&args[0]) => emit_variant_tag_predicate(&args[0], "ok", ctx),
    "result:err?" if args.len() == 1 && is_proven_result_expr(&args[0]) => emit_variant_tag_predicate(&args[0], "err", ctx),
    "result:unwrap-or" if args.len() == 2 && is_proven_result_expr(&args[0]) => emit_variant_unwrap_or(args, "ok", ctx),
    _ => Ok(None),
  }
}

fn enum_payloads_require_no_runtime_validation(
  enum_def: &CalcitEnumDef,
  variant_tag: &EdnTag,
  payload_args: &[Calcit],
  fallback_ns: &str,
) -> bool {
  let Some(variant) = enum_def.find_variant(variant_tag) else {
    return false;
  };
  if variant.arity() != payload_args.len() {
    return false;
  }
  if payload_args.is_empty() || enum_def.definition_ref().is_none() {
    return true;
  }
  let owner_ns = enum_def
    .definition_ref()
    .and_then(|path| path.rsplit_once('/'))
    .map_or(fallback_ns, |(ns, _)| ns);

  variant.payload_types().iter().zip(payload_args.iter()).all(|(expected, arg)| {
    let has_no_validator =
      matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic) || DataShapeGraph::build_open(expected, owner_ns).is_err();
    if has_no_validator {
      return true;
    }
    let Some(actual) = closed_value_type(arg) else {
      return false;
    };
    !contains_open_or_unproven_type(actual.as_ref())
      && !contains_open_or_unproven_type(expected.as_ref())
      && actual.is_proven_for(expected)
  })
}

fn struct_fields_require_no_runtime_validation(struct_def: &CalcitStructDef, ordered_values: &[&Calcit]) -> bool {
  ordered_values.iter().zip(struct_def.field_types.iter()).all(|(arg, expected)| {
    if matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) {
      return true;
    }
    let Some(actual) = closed_value_type(arg) else {
      return false;
    };
    !contains_open_or_unproven_type(actual.as_ref())
      && !contains_open_or_unproven_type(expected.as_ref())
      && actual.is_proven_for(expected)
  })
}

const JS_MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn non_negative_literal_index(expr: &Calcit) -> Option<usize> {
  let Calcit::Number(n) = expr else {
    return None;
  };
  if n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= JS_MAX_SAFE_INTEGER && *n <= (usize::MAX as f64) {
    Some(*n as usize)
  } else {
    None
  }
}

fn static_field_name(expr: &Calcit) -> Option<&str> {
  match expr {
    Calcit::Tag(tag) => Some(tag.ref_str()),
    Calcit::Str(s) => Some(s.as_ref()),
    _ => None,
  }
}

/// Specializes `CalcitProc` calls when static type evidence proves closed types.
pub(super) fn try_emit_closed_proc_js(proc: CalcitProc, body: &CalcitList, ctx: &ClosedEmitCtx<'_>) -> Result<Option<String>, String> {
  if has_spread_arg(body) {
    return Ok(None);
  }
  let proc_prefix = get_proc_prefix(ctx.ns);
  let has_await = detect_await(body);

  match proc {
    CalcitProc::NativeEquals if body.len() == 2 => try_emit_closed_equality(&body[0], &body[1], false, ctx),

    CalcitProc::NativeNamedEnumNew if body.len() >= 2 => {
      let Some(proto_ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      let CalcitTypeAnnotation::EnumDef(enum_def) = proto_ty.as_ref() else {
        return Ok(None);
      };
      let Calcit::Tag(tag) = &body[1] else {
        return Ok(None);
      };
      let payload_args: Vec<Calcit> = body.iter().skip(2).cloned().collect();
      if !enum_payloads_require_no_runtime_validation(enum_def.as_ref(), tag, &payload_args, ctx.ns) {
        return Ok(None);
      }

      // Preserve left-to-right evaluation order (`proto`, then payloads).
      let mut eval_args = Vec::with_capacity(1 + payload_args.len());
      eval_args.push(body[0].clone());
      eval_args.extend(payload_args);
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &eval_args,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let tag_code = register_tag(tag, ctx.tags);
      let payloads_code = arg_codes[1..].join(", ");
      let expr = format!("new {proc_prefix}CalcitEnumValue({tag_code}, [{payloads_code}], {})", arg_codes[0]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeEnumCount if body.len() == 1 => {
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(
        ty.as_ref(),
        CalcitTypeAnnotation::Enum(..) | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::AnonymousEnum
      ) && ty.resolve_to_enum().is_none()
      {
        return Ok(None);
      }
      let args_slice = [body[0].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("({}.extra.length + 1)", arg_codes[0]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeEnumNth if body.len() == 2 => {
      let Some(idx) = non_negative_literal_index(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(
        ty.as_ref(),
        CalcitTypeAnnotation::Enum(..) | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::AnonymousEnum
      ) && ty.resolve_to_enum().is_none()
      {
        return Ok(None);
      }
      let args_slice = [body[0].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = if idx == 0 {
        format!("{}.tag", arg_codes[0])
      } else {
        format!("{}.get({idx})", arg_codes[0])
      };
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeEnumAssoc if body.len() == 3 => {
      let Some(idx) = non_negative_literal_index(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(
        ty.as_ref(),
        CalcitTypeAnnotation::Enum(..) | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::AnonymousEnum
      ) && ty.resolve_to_enum().is_none()
      {
        return Ok(None);
      }
      let args_slice = [body[0].clone(), body[2].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("{}.assoc({idx}, {})", arg_codes[0], arg_codes[1]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeStruct if !body.is_empty() && (body.len() - 1).is_multiple_of(2) => {
      let Some(proto_ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      let CalcitTypeAnnotation::StructDef(struct_def) = proto_ty.as_ref() else {
        return Ok(None);
      };
      if !struct_fields_are_canonical(struct_def.as_ref()) {
        return Ok(None);
      }
      let pair_count = (body.len() - 1) / 2;
      if pair_count != struct_def.fields.len() {
        return Ok(None);
      }

      let mut slot_exprs: Vec<Option<&Calcit>> = vec![None; pair_count];
      let mut source_to_slot: Vec<usize> = Vec::with_capacity(pair_count);
      for i in 0..pair_count {
        let Some(field_name) = static_field_name(&body[1 + i * 2]) else {
          return Ok(None);
        };
        let Some(slot) = struct_def.index_of(field_name) else {
          return Ok(None);
        };
        if slot_exprs[slot].is_some() {
          return Ok(None);
        }
        let val_expr = &body[2 + i * 2];
        slot_exprs[slot] = Some(val_expr);
        source_to_slot.push(slot);
      }
      let Some(ordered_refs) = slot_exprs.into_iter().collect::<Option<Vec<_>>>() else {
        return Ok(None);
      };
      if !struct_fields_require_no_runtime_validation(struct_def.as_ref(), &ordered_refs) {
        return Ok(None);
      }

      // Evaluate `proto` and field values in source left-to-right order so any
      // side effects keep exact declaration-site evaluation ordering.
      let in_source_order = source_to_slot.iter().enumerate().all(|(i, slot)| i == *slot);
      if in_source_order {
        let mut prelude = String::new();
        let proto_code = emit_reusable_proto(&body[0], ctx, &mut prelude)?;
        let eval_vals: Vec<Calcit> = ordered_refs.iter().map(|&expr| expr.clone()).collect();
        let (args_prelude, val_codes) = gen_fixed_args_with_temps(
          &eval_vals,
          ctx.ns,
          ctx.local_defs,
          ctx.file_imports,
          ctx.tags,
          ctx.return_label.is_some(),
          ctx.inline_all,
        )?;
        prelude.push_str(&args_prelude);
        let expr = format!(
          "new {proc_prefix}CalcitStructValue({proto_code}.name, {proto_code}.fields, [{}], {proto_code}, true)",
          val_codes.join(", ")
        );
        Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
      } else {
        let mut prelude = String::new();
        let proto_code = emit_reusable_proto(&body[0], ctx, &mut prelude)?;
        let mut ordered_codes = vec![String::new(); pair_count];
        for (src_idx, &slot) in source_to_slot.iter().enumerate() {
          let val_expr = &body[2 + src_idx * 2];
          ordered_codes[slot] = emit_reusable_arg(val_expr, ctx, &mut prelude)?;
        }
        let expr = format!(
          "new {proc_prefix}CalcitStructValue({proto_code}.name, {proto_code}.fields, [{}], {proto_code}, true)",
          ordered_codes.join(", ")
        );
        Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
      }
    }

    CalcitProc::NativeStructCount if body.len() == 1 => {
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if ty.resolve_to_struct().is_none() {
        return Ok(None);
      }
      emit_unary_closed_expr(&body[0], ctx, |v| format!("{v}.values.length"))
    }

    CalcitProc::NativeStructGet if body.len() == 2 => {
      let Some(field_name) = static_field_name(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      let Some(struct_def) = ty.resolve_to_struct() else {
        return Ok(None);
      };
      if !struct_fields_are_canonical(&struct_def) {
        return Ok(None);
      }
      let Some(idx) = struct_def.index_of(field_name) else {
        return Ok(None);
      };
      let args_slice = [body[0].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let tag_code = register_tag(&EdnTag::from(field_name), ctx.tags);
      let expr = format!("{}.nthAt({idx}, {tag_code})", arg_codes[0]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeStructContains if body.len() == 2 => {
      let Some(field_name) = static_field_name(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      let Some(struct_def) = ty.resolve_to_struct() else {
        return Ok(None);
      };
      if !struct_fields_are_canonical(&struct_def) {
        return Ok(None);
      }
      let contains = struct_def.index_of(field_name).is_some();
      let mut prelude = String::new();
      if !is_js_reusable_atom(&body[0]) {
        let evaluated = to_js_code(&body[0], ctx.ns, ctx.local_defs, ctx.file_imports, ctx.tags, None)?;
        let tmp = escape_var(&js_gensym("tmp"));
        writeln!(prelude, "let {tmp} = {evaluated};").expect("write");
      }
      let expr = if contains { "true" } else { "false" }.to_owned();
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeListNth if body.len() == 2 => {
      let Some(idx) = non_negative_literal_index(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      let CalcitTypeAnnotation::Tuple(slots) = ty.as_ref() else {
        return Ok(None);
      };
      if idx >= slots.len() {
        return Ok(None);
      }
      let args_slice = [body[0].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("{}.get({idx})", arg_codes[0]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeListCount if body.len() == 1 => {
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_)) {
        return Ok(None);
      }
      emit_unary_closed_expr(&body[0], ctx, |v| format!("{v}.len()"))
    }

    CalcitProc::NativeListEmpty if body.len() == 1 => {
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_)) {
        return Ok(None);
      }
      emit_unary_closed_expr(&body[0], ctx, |v| format!("{v}.isEmpty()"))
    }

    CalcitProc::NativeListAssoc if body.len() == 3 => {
      let Some(idx) = non_negative_literal_index(&body[1]) else {
        return Ok(None);
      };
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_)) {
        return Ok(None);
      }
      let args_slice = [body[0].clone(), body[2].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("{}.assoc({idx}, {})", arg_codes[0], arg_codes[1]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeStrConcat if body.len() == 2 => {
      let (Some(lt), Some(rt)) = (closed_value_type(&body[0]), closed_value_type(&body[1])) else {
        return Ok(None);
      };
      if !matches!(lt.as_ref(), CalcitTypeAnnotation::String) || !matches!(rt.as_ref(), CalcitTypeAnnotation::String) {
        return Ok(None);
      }
      let args_slice = [body[0].clone(), body[1].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("({} + {})", arg_codes[0], arg_codes[1]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    CalcitProc::NativeStrEmpty if body.len() == 1 => {
      let Some(ty) = closed_value_type(&body[0]) else {
        return Ok(None);
      };
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::String) {
        return Ok(None);
      }
      emit_unary_closed_expr(&body[0], ctx, |v| format!("({v}.length === 0)"))
    }

    CalcitProc::NativeStrIncludes if body.len() == 2 => {
      let (Some(lt), Some(rt)) = (closed_value_type(&body[0]), closed_value_type(&body[1])) else {
        return Ok(None);
      };
      if !matches!(lt.as_ref(), CalcitTypeAnnotation::String) || !matches!(rt.as_ref(), CalcitTypeAnnotation::String) {
        return Ok(None);
      }
      let args_slice = [body[0].clone(), body[1].clone()];
      let (prelude, arg_codes) = gen_fixed_args_with_temps(
        &args_slice,
        ctx.ns,
        ctx.local_defs,
        ctx.file_imports,
        ctx.tags,
        ctx.return_label.is_some(),
        ctx.inline_all,
      )?;
      let expr = format!("{}.includes({})", arg_codes[0], arg_codes[1]);
      Ok(Some(wrap_call_with_prelude(prelude, expr, ctx.return_label, has_await)))
    }

    _ => Ok(None),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::emit_js::gen_indexed_match_code_with_enum;
  use calcit_core::calcit::{CalcitLocal, CalcitSymbolInfo, CalcitSyntax, NullableOrigin};

  fn typed_local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.closed"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info,
    })
  }

  fn core_import(def: &str) -> Calcit {
    Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from(def),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.closed"),
      }),
      def_id: None,
    })
  }

  fn emit_expr(expr: &Calcit, locals: &[&str]) -> String {
    let local_defs: HashSet<Arc<str>> = locals.iter().map(|s| Arc::from(*s)).collect();
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    to_js_code(expr, "tests.closed", &local_defs, &file_imports, &tags, None).expect("emit js")
  }

  fn option_of(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![inner]),
    ))
  }

  fn result_of(ok: Arc<CalcitTypeAnnotation>, err: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![ok, err]),
    ))
  }

  #[test]
  fn closed_scalar_equality_specializes_without_polymorphic_helper() {
    let num_a = typed_local("a", Arc::new(CalcitTypeAnnotation::Number));
    let num_b = typed_local("b", Arc::new(CalcitTypeAnnotation::Number));
    let str_a = typed_local("sa", Arc::new(CalcitTypeAnnotation::String));
    let str_b = typed_local("sb", Arc::new(CalcitTypeAnnotation::String));
    let bool_a = typed_local("ba", Arc::new(CalcitTypeAnnotation::Bool));
    let bool_b = typed_local("bb", Arc::new(CalcitTypeAnnotation::Bool));
    let tag_a = typed_local("ta", Arc::new(CalcitTypeAnnotation::Tag));
    let tag_b = typed_local("tb", Arc::new(CalcitTypeAnnotation::Tag));
    let dyn_x = typed_local("dx", calcit::DYNAMIC_TYPE.clone());
    let dyn_y = typed_local("dy", calcit::DYNAMIC_TYPE.clone());

    let eq_nums = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), num_a.clone(), num_b]);
    let code_nums = emit_expr(&eq_nums, &["a", "b"]);
    assert!(code_nums.contains("Number.isNaN(a) && Number.isNaN(b)"), "{code_nums}");
    assert!(!code_nums.contains("_$n__$e_"), "{code_nums}");

    let eq_num_lit = Calcit::from(vec![core_import("="), num_a, Calcit::Number(0.0)]);
    assert_eq!(emit_expr(&eq_num_lit, &["a"]), "(a === 0)");

    let eq_str = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), str_a, str_b]);
    assert_eq!(emit_expr(&eq_str, &["sa", "sb"]), "(sa === sb)");

    let neq_bool = Calcit::from(vec![core_import("not="), bool_a, bool_b]);
    assert_eq!(emit_expr(&neq_bool, &["ba", "bb"]), "(ba !== bb)");

    let eq_tag = Calcit::from(vec![core_import("="), tag_a, tag_b]);
    assert_eq!(emit_expr(&eq_tag, &["ta", "tb"]), "(ta === tb)");

    // Dynamic vs Dynamic keeps generic `_$n__$e_`.
    let eq_dyn = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), dyn_x.clone(), dyn_y]);
    assert_eq!(emit_expr(&eq_dyn, &["dx", "dy"]), "$clt._$n__$e_(dx, dy)");

    // Dynamic vs non-NaN literal is still exact under `===`.
    let eq_dyn_false = Calcit::from(vec![core_import("="), dyn_x, Calcit::Bool(false)]);
    assert_eq!(emit_expr(&eq_dyn_false, &["dx"]), "(dx === false)");
  }

  #[test]
  fn closed_option_and_result_operations_bypass_core_match_wrappers() {
    let opt = typed_local("opt", option_of(Arc::new(CalcitTypeAnnotation::Number)));
    let opt2 = typed_local("opt2", option_of(Arc::new(CalcitTypeAnnotation::Number)));
    let res = typed_local(
      "res",
      result_of(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)),
    );
    let nullable_opt = typed_local(
      "nopt",
      Arc::new(CalcitTypeAnnotation::Nullable(
        option_of(Arc::new(CalcitTypeAnnotation::Number)),
        NullableOrigin::Inferred,
      )),
    );

    assert_eq!(
      emit_expr(&Calcit::from(vec![core_import("option:some?"), opt.clone()]), &["opt"]),
      "(opt.tag === _t_.some)"
    );
    assert_eq!(
      emit_expr(&Calcit::from(vec![core_import("option:none?"), opt.clone()]), &["opt"]),
      "(opt.tag === _t_.none)"
    );
    let unwrap_code = emit_expr(&Calcit::from(vec![core_import("option:unwrap"), opt.clone()]), &["opt"]);
    assert!(
      unwrap_code.contains("opt.tag === _t_.some && opt.extra.length === 1 ? opt.extra[0]"),
      "{unwrap_code}"
    );
    assert!(!unwrap_code.contains("option_$o_unwrap"), "{unwrap_code}");

    assert_eq!(
      emit_expr(
        &Calcit::from(vec![core_import("option:unwrap-or"), opt.clone(), Calcit::Number(9.0)]),
        &["opt"],
      ),
      "(opt.tag === _t_.some && opt.extra.length === 1 ? opt.extra[0] : 9)"
    );
    assert_eq!(
      emit_expr(&Calcit::from(vec![core_import("Some"), Calcit::Number(4.0)]), &[]),
      "new $clt.CalcitEnumValue(_t_.some, [4], $clt.Option)"
    );

    let opt_eq = emit_expr(&Calcit::from(vec![core_import("="), opt, opt2]), &["opt", "opt2"]);
    assert!(opt_eq.contains("Number.isNaN(opt.extra[0])"), "{opt_eq}");
    assert!(!opt_eq.contains("_$n__$e_"), "{opt_eq}");

    // Nullable Option must NOT be treated as a non-null Option.
    let nullable_some = emit_expr(&Calcit::from(vec![core_import("option:some?"), nullable_opt]), &["nopt"]);
    assert_eq!(nullable_some, "$clt.option_$o_some_$q_(nopt)");

    assert_eq!(
      emit_expr(&Calcit::from(vec![core_import("result:ok?"), res.clone()]), &["res"]),
      "(res.tag === _t_.ok)"
    );
    assert_eq!(
      emit_expr(&Calcit::from(vec![core_import("result:err?"), res.clone()]), &["res"]),
      "(res.tag === _t_.err)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![core_import("result:unwrap-or"), res, Calcit::Number(0.0)]),
        &["res"],
      ),
      "(res.tag === _t_.ok && res.extra.length === 1 ? res.extra[0] : 0)"
    );
  }

  #[test]
  fn closed_struct_and_enum_and_tuple_operations_specialize_cleanly() {
    let mut point_def = CalcitStructDef::from_fields(EdnTag::from("Point"), vec![EdnTag::from("x"), EdnTag::from("y")]);
    point_def.definition_ref = Some(Arc::from("tests.closed/Point"));
    point_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)]);
    let point_def = Arc::new(point_def);
    let point_proto = typed_local("Point", Arc::new(CalcitTypeAnnotation::StructDef(point_def.clone())));
    let p1 = typed_local("p1", Arc::new(CalcitTypeAnnotation::Struct(point_def.clone(), Arc::new(vec![]))));
    let p2 = typed_local("p2", Arc::new(CalcitTypeAnnotation::Struct(point_def, Arc::new(vec![]))));

    // Reordered fields still emit in canonical field order with direct CalcitStructValue.
    let ctor = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStruct),
      point_proto.clone(),
      Calcit::Tag(EdnTag::from("y")),
      Calcit::Number(2.0),
      Calcit::Tag(EdnTag::from("x")),
      Calcit::Number(1.0),
    ]);
    assert_eq!(
      emit_expr(&ctor, &["Point"]),
      "new $clt.CalcitStructValue(Point.name, Point.fields, [1, 2], Point, true)"
    );

    // Unproven dynamic field value retains runtime validation via `_$n__PCT__$M_`.
    let dyn_val = typed_local("dyn_v", calcit::DYNAMIC_TYPE.clone());
    let open_ctor = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStruct),
      point_proto,
      Calcit::Tag(EdnTag::from("x")),
      dyn_val,
      Calcit::Tag(EdnTag::from("y")),
      Calcit::Number(2.0),
    ]);
    let open_code = emit_expr(&open_ctor, &["Point", "dyn_v"]);
    assert!(open_code.contains("_$n__PCT__$M_"), "{open_code}");

    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStructCount), p1.clone()]),
        &["p1"]
      ),
      "p1.values.length"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![
          Calcit::Proc(CalcitProc::NativeStructGet),
          p1.clone(),
          Calcit::Tag(EdnTag::from("y"))
        ]),
        &["p1"],
      ),
      "p1.nthAt(1, _t_.y)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![
          Calcit::Proc(CalcitProc::NativeStructContains),
          p1.clone(),
          Calcit::Tag(EdnTag::from("x"))
        ]),
        &["p1"],
      ),
      "true"
    );
    let struct_eq = emit_expr(&Calcit::from(vec![core_import("="), p1, p2]), &["p1", "p2"]);
    assert!(
      struct_eq.contains("p1.structRef.definitionRef === p2.structRef.definitionRef"),
      "{struct_eq}"
    );
    assert!(!struct_eq.contains("_$n__$e_"), "{struct_eq}");

    // Closed Tuple ops.
    let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ])));
    let tup1 = typed_local("t1", tuple_ty.clone());
    let tup2 = typed_local("t2", tuple_ty);
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeListNth), tup1.clone(), Calcit::Number(1.0)]),
        &["t1"]
      ),
      "t1.get(1)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeListCount), tup1.clone()]),
        &["t1"]
      ),
      "t1.len()"
    );
    let tup_eq = emit_expr(&Calcit::from(vec![core_import("="), tup1, tup2]), &["t1", "t2"]);
    assert!(tup_eq.contains("t1.len() === 2 && t2.len() === 2"), "{tup_eq}");
    assert!(!tup_eq.contains("_$n__$e_"), "{tup_eq}");
  }

  #[test]
  fn closed_enum_ops_and_match_and_bool_conditions_specialize() {
    let mut proto_def = CalcitStructDef::from_fields(EdnTag::from("Status"), vec![EdnTag::from("idle"), EdnTag::from("busy")]);
    proto_def.definition_ref = Some(Arc::from("tests.closed/Status"));
    let proto_val = calcit_core::calcit::CalcitStructValue::from_values(
      Arc::new(proto_def),
      vec![
        Calcit::List(Arc::new(CalcitList::default())),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Symbol {
          sym: Arc::from("Number"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("tests.closed"),
            at_def: Arc::from("Status"),
          }),
          location: None,
        }]))),
      ],
    );
    let status_def = Arc::new(CalcitEnumDef::from_struct(proto_val).expect("status enum"));
    let status_proto = typed_local("Status", Arc::new(CalcitTypeAnnotation::EnumDef(status_def.clone())));
    let status_val = typed_local("st", Arc::new(CalcitTypeAnnotation::Enum(status_def.clone(), Arc::new(vec![]))));

    assert_eq!(
      emit_expr(
        &Calcit::from(vec![
          Calcit::Proc(CalcitProc::NativeNamedEnumNew),
          status_proto.clone(),
          Calcit::Tag(EdnTag::from("idle")),
        ]),
        &["Status"],
      ),
      "new $clt.CalcitEnumValue(_t_.idle, [], Status)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEnumCount), status_val.clone()]),
        &["st"]
      ),
      "(st.extra.length + 1)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![
          Calcit::Proc(CalcitProc::NativeEnumNth),
          status_val.clone(),
          Calcit::Number(0.0)
        ]),
        &["st"],
      ),
      "st.tag"
    );

    // Nullary enum equality avoids allocating Status :idle and avoids `_$n__$e_`.
    let eq_idle = Calcit::from(vec![
      core_import("="),
      status_val.clone(),
      Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeNamedEnumNew),
        status_proto,
        Calcit::Tag(EdnTag::from("idle")),
      ]),
    ]);
    assert_eq!(emit_expr(&eq_idle, &["st"]), "(st.tag === _t_.idle && st.extra.length === 0)");

    // Indexed match on proven enum skips `instanceof CalcitEnumValue`.
    let pattern = Calcit::from(vec![Calcit::Tag(EdnTag::from("idle"))]);
    let branch = Calcit::from(vec![pattern, Calcit::Number(1.0)]);
    let table = CalcitList::Vector(vec![branch, Calcit::Nil]);
    let local_defs = HashSet::from([Arc::from("st")]);
    let file_imports = RefCell::new(ImportsDict::new());
    let tags = RefCell::new(HashSet::new());
    let ctx = ClosedEmitCtx {
      ns: "tests.closed",
      local_defs: &local_defs,
      file_imports: &file_imports,
      tags: &tags,
      return_label: None,
      inline_all: false,
    };
    let match_code = gen_indexed_match_code_with_enum(&status_val, Some(status_def.as_ref()), &table, &ctx).expect("match");
    assert!(!match_code.contains("instanceof"), "{match_code}");

    // `if` over closed option predicate or closed equality skips `assert_bool`.
    let opt = typed_local("opt", option_of(Arc::new(CalcitTypeAnnotation::Number)));
    let if_expr = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.closed")),
      Calcit::from(vec![core_import("option:some?"), opt]),
      Calcit::Number(1.0),
      Calcit::Number(2.0),
    ]);
    assert_eq!(emit_expr(&if_expr, &["opt"]), "((opt.tag === _t_.some) ? 1 : 2)");

    // Closed string helpers.
    let s1 = typed_local("s1", Arc::new(CalcitTypeAnnotation::String));
    let s2 = typed_local("s2", Arc::new(CalcitTypeAnnotation::String));
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStrConcat), s1.clone(), s2.clone()]),
        &["s1", "s2"]
      ),
      "(s1 + s2)"
    );
    assert_eq!(
      emit_expr(&Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStrEmpty), s1.clone()]), &["s1"]),
      "(s1.length === 0)"
    );
    assert_eq!(
      emit_expr(
        &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStrIncludes), s1, s2]),
        &["s1", "s2"]
      ),
      "s1.includes(s2)"
    );
  }

  #[test]
  fn defensive_guards_reject_non_canonical_mismatched_struct_and_unsafe_int_index() {
    // 1. Non-canonical (unsorted) struct fields must fall back to generic runtime get.
    let mut non_canonical_def = CalcitStructDef::from_fields(EdnTag::from("Unsorted"), vec![EdnTag::from("y"), EdnTag::from("x")]);
    non_canonical_def.definition_ref = Some(Arc::from("tests.closed/Unsorted"));
    non_canonical_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)]);
    let non_canonical_val = typed_local(
      "u1",
      Arc::new(CalcitTypeAnnotation::Struct(Arc::new(non_canonical_def), Arc::new(vec![]))),
    );
    let get_code = emit_expr(
      &Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeStructGet),
        non_canonical_val,
        Calcit::Tag(EdnTag::from("x")),
      ]),
      &["u1"],
    );
    assert!(
      !get_code.contains(".nthAt("),
      "non-canonical struct must not emit nthAt: {get_code}"
    );

    // 2. Mismatched `field_types.len() != fields.len()` must fall back to generic equality.
    let mut mismatched_def = CalcitStructDef::from_fields(EdnTag::from("Broken"), vec![EdnTag::from("x"), EdnTag::from("y")]);
    mismatched_def.definition_ref = Some(Arc::from("tests.closed/Broken"));
    mismatched_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let mismatched_arc = Arc::new(mismatched_def);
    let b1 = typed_local(
      "b1",
      Arc::new(CalcitTypeAnnotation::Struct(mismatched_arc.clone(), Arc::new(vec![]))),
    );
    let b2 = typed_local("b2", Arc::new(CalcitTypeAnnotation::Struct(mismatched_arc, Arc::new(vec![]))));
    let eq_code = emit_expr(&Calcit::from(vec![core_import("="), b1, b2]), &["b1", "b2"]);
    assert_eq!(eq_code, "$clt._$e_(b1, b2)");

    // 3. Indices above JS MAX_SAFE_INTEGER (2^53 - 1) must not specialize.
    assert_eq!(
      non_negative_literal_index(&Calcit::Number(JS_MAX_SAFE_INTEGER)),
      Some(9_007_199_254_740_991)
    );
    assert_eq!(non_negative_literal_index(&Calcit::Number(JS_MAX_SAFE_INTEGER + 1.0)), None);
    let list_val = typed_local("xs", Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))));
    let assoc_unsafe = emit_expr(
      &Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeListAssoc),
        list_val,
        Calcit::Number(JS_MAX_SAFE_INTEGER + 1.0),
        Calcit::Number(1.0),
      ]),
      &["xs"],
    );
    assert!(
      !assoc_unsafe.contains(".assoc("),
      "unsafe JS index must not emit .assoc(): {assoc_unsafe}"
    );
  }
}
