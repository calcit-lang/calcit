use super::*;

/// An anonymous struct has a runtime field set but no nominal declaration from
/// which the preprocessor can derive a required field type.
pub(super) fn is_anonymous_struct_type(type_info: &CalcitTypeAnnotation) -> bool {
  matches!(type_info, CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct))
}

pub(super) struct RequiredStructFieldWarningContext<'a> {
  pub(super) file_ns: &'a str,
  pub(super) def_name: &'a str,
  pub(super) location: Option<NodeLocation>,
  pub(super) call_stack: &'a CallStackList,
}

pub(super) fn find_calcit_location_matching(value: &Calcit, predicate: fn(&NodeLocation) -> bool) -> Option<NodeLocation> {
  match value {
    Calcit::List(items) => items.iter().find_map(|item| find_calcit_location_matching(item, predicate)),
    Calcit::Recur(items) => items.iter().find_map(|item| find_calcit_location_matching(item, predicate)),
    _ => value.get_location().filter(predicate),
  }
}

pub(in crate::runner::preprocess) fn is_placeholder_def_name(name: &str) -> bool {
  name.is_empty() || name == "??" || name == "fn" || name == GENERATED_DEF || name.ends_with('%')
}

/// Cold-path check: whether `location` points to a real caller-owned editable
/// source coordinate in `file_ns` rather than a placeholder/synthetic symbol,
/// empty coordinate, or macro template definition.
pub(in crate::runner::preprocess) fn is_caller_owned_source_location(location: &NodeLocation, file_ns: &str) -> bool {
  if location.ns.as_ref() != file_ns || is_placeholder_def_name(location.def.as_ref()) || location.coord.is_empty() {
    return false;
  }
  let active_caller_def = builtins::meta::CURRENT_COMPILING_DEF.with(|cell| {
    let borrowed = cell.borrow();
    let full = borrowed.as_deref()?;
    let (ns, def) = full.split_once('/')?;
    (ns == file_ns && !is_placeholder_def_name(def)).then(|| def.to_owned())
  });
  if let Some(caller_def) = active_caller_def {
    location.def.as_ref() == caller_def
  } else {
    !matches!(
      program::lookup_def_schema(&location.ns, &location.def).as_ref(),
      CalcitTypeAnnotation::Macro(_)
    )
  }
}

/// Cold-path search inside an argument expression for a caller-owned editable
/// source coordinate in `file_ns`. Runs only when constructing a diagnostic.
pub(in crate::runner::preprocess) fn find_caller_argument_location(arg: &Calcit, file_ns: &str) -> Option<NodeLocation> {
  match arg {
    Calcit::List(items) => {
      if let Some(derived) = derive_list_call_expr_location(items)
        && is_caller_owned_source_location(&derived, file_ns)
      {
        return Some(derived);
      }
      items.iter().find_map(|item| find_caller_argument_location(item, file_ns))
    }
    Calcit::Recur(items) => items.iter().find_map(|item| find_caller_argument_location(item, file_ns)),
    _ => arg
      .get_location()
      .filter(|location| is_caller_owned_source_location(location, file_ns)),
  }
}

/// Cold-path location selector for argument mismatch diagnostics:
/// prefers a real caller-owned coordinate on or inside `arg` in `file_ns`,
/// then a caller-owned `fallback`, and otherwise retains `fallback` / `arg`
/// so macro-boundary provenance recovery can promote it to the macro call site.
pub(in crate::runner::preprocess) fn preferred_argument_diagnostic_location(
  arg: &Calcit,
  file_ns: &str,
  fallback: Option<NodeLocation>,
) -> Option<NodeLocation> {
  if let Some(arg_loc) = find_caller_argument_location(arg, file_ns) {
    return Some(arg_loc);
  }
  if let Some(ref fb) = fallback
    && is_caller_owned_source_location(fb, file_ns)
  {
    return Some(fb.clone());
  }
  fallback.or_else(|| arg.get_location())
}

/// Find a source coordinate of the current namespace inside an unexpanded
/// receiver. Expanding a literal receiver such as `({} (:k v))` drops symbol
/// locations, so a field access nested in a macro body (e.g. `fn`) would
/// otherwise look generated and hide its diagnostic (#1748).
pub(super) fn source_location_in_namespace(value: &Calcit, file_ns: &str) -> Option<NodeLocation> {
  match value {
    Calcit::List(items) => items.iter().find_map(|item| source_location_in_namespace(item, file_ns)),
    _ => value
      .get_location()
      .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() != GENERATED_DEF),
  }
}

/// `let{} (a b) data` expands each name into `(:a v)` on a generated local
/// when `data` is not a plain symbol, so neither the tag nor the receiver
/// keeps a source coordinate. Those reads are still the user's own field
/// reads; attribute them to the `let{}` call instead of hiding them as
/// macro internals.
pub(super) fn let_struct_destructure_location(call_stack: &CallStackList) -> Option<NodeLocation> {
  call_stack
    .as_list()
    .iter()
    .find(|frame| matches!(frame.kind, StackKind::Macro) && frame.ns.as_ref() == calcit::CORE_NS && frame.def.as_ref() == "let{}")
    .and_then(|frame| find_calcit_location_matching(&frame.code, |location| location.def.as_ref() != GENERATED_DEF))
}

pub(super) fn warn_required_struct_field_type(
  field_name: &str,
  receiver: &Calcit,
  receiver_type: Option<&CalcitTypeAnnotation>,
  context: RequiredStructFieldWarningContext<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let RequiredStructFieldWarningContext {
    file_ns,
    def_name,
    location,
    call_stack,
  } = context;
  // Macros such as `defimpl` and typed `%{}` constructors may
  // create tag-access forms without a source coordinate. Those probes are
  // implementation details, not source-level required Struct reads. Preserve
  // diagnostics whenever either side still carries an attributable location.
  let attributable_location = location
    .as_ref()
    .filter(|location| location.def.as_ref() != GENERATED_DEF)
    .cloned()
    .or_else(|| find_calcit_location_matching(receiver, |location| location.def.as_ref() != GENERATED_DEF))
    .or_else(|| let_struct_destructure_location(call_stack));
  let generated_context = location.as_ref().is_some_and(|location| location.def.as_ref() == GENERATED_DEF)
    || find_calcit_location_matching(receiver, |location| location.def.as_ref() == GENERATED_DEF).is_some()
    || call_stack.as_list().iter().any(|frame| matches!(frame.kind, StackKind::Macro));
  if attributable_location.is_none() && generated_context {
    return;
  }

  let def_name = match &attributable_location {
    Some(location) if def_name == GENERATED_DEF => location.def.as_ref(),
    _ => def_name,
  };
  let receiver_type_text = receiver_type
    .map(CalcitTypeAnnotation::to_brief_string)
    .unwrap_or_else(|| ":unknown".to_owned());
  let message = format!(
    "[Error] required field access `(:{field_name} value)` needs a statically typed Struct with a declared `:{field_name}` field, but the receiver is `{receiver_type_text}` at {file_ns}/{def_name}. Define the Struct and narrow/unwrap the receiver first; use `(get value :{field_name})` only when absence is intentional and handle the returned Option"
  );
  gen_check_warning_code_at(message, "E_STRUCT_CONTRACT", file_ns, attributable_location, check_warnings);
}
