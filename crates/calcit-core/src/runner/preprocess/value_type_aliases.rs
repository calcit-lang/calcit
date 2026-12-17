//! `E_UNKNOWN_TYPE_NAME`: a type position that names a plain value definition.
//!
//! Before `deftype`, a type alias was written as a value `def` whose schema
//! carried the type (`def Vec3 ([] 0 0 0)` with `:schema (Tuple Number ...)`,
//! or a `defn` whose `Fn` schema named a callback shape).
//! Value-style aliases are now retired; this error points at the `deftype`
//! form that replaces them.

use std::sync::Arc;

use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitTypeAnnotation, NodeLocation};
use crate::call_stack::CallStackList;
use crate::program;

use super::{GENERATED_DEF, should_emit_project_source_lint};

pub(crate) const VALUE_TYPE_ALIAS_ERROR: &str = "E_UNKNOWN_TYPE_NAME";

/// The `(ns, def, schema)` of a value definition used as a type alias.
fn value_alias_target(
  file_ns: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
) -> Option<(Arc<str>, Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let CalcitTypeAnnotation::TypeRef(name, _) = annotation.as_ref() else {
    return None;
  };
  let (ns, def) = program::resolve_type_name_in_ns(file_ns, name)?;
  let code = program::lookup_def_code(&ns, &def)?;
  let Calcit::List(items) = &code else { return None };
  if !matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "def" | "defn")) {
    return None;
  }
  let schema = program::lookup_def_schema(&ns, &def);
  // Nominal re-exports (`def PointAlias Point`) and open schemas are not aliases,
  // while bare family names (`AnyStruct`, `AnyEnum`, `AnyFn`) are checked as aliases.
  match schema.as_ref() {
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::TraitDef(_)
    | CalcitTypeAnnotation::ImplDef(_)
    | CalcitTypeAnnotation::Union(_)
    | CalcitTypeAnnotation::TraitSet(_) => None,
    CalcitTypeAnnotation::OpenFamily(_) if schema.open_family_name().is_none() => None,
    _ => Some((ns, def, schema)),
  }
}

/// Reject the first value-style alias in `annotation`, with the `deftype` that replaces it.
pub(super) fn reject_value_type_aliases(
  owner: &str,
  position: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }
  let Some((ns, def, schema)) =
    super::find_schema_annotation(annotation, "root", &mut |candidate, _| value_alias_target(file_ns, candidate))
  else {
    return Ok(());
  };
  let location = location.unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(GENERATED_DEF), Arc::new(vec![])));
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "{owner} uses value definition `{ns}/{def}` as a type in {position}; declare it as `deftype {def} $ {}` instead (value-style type aliases are retired)",
      compact_type_text(&schema)
    ),
    VALUE_TYPE_ALIAS_ERROR,
    call_stack,
    Some(location),
  ))
}

/// The schema in compact type syntax, falling back to the brief form.
fn compact_type_text(schema: &CalcitTypeAnnotation) -> String {
  if let Some(name) = schema.open_family_name() {
    return name.to_owned();
  }
  crate::calcit::type_expr::print_type_compact(&schema.to_type_edn())
    .ok()
    .and_then(|form| cirru_parser::format_expr_one_liner(&form).ok())
    .unwrap_or_else(|| schema.to_brief_string())
}
