use super::nominal_enum::nominal_enum_expression_name;
use super::{is_user_location_in_ns, same_form};
use crate::runner::preprocess::*;

const OPTION_ERASED_GUIDANCE: &str = "keep the Option and pass it on, handle both variants with `match`, or choose a concrete default. nil may still be passed directly to a JS host call or a `JsNullish` parameter, or returned from a function declared to return `JsNullish`";

fn should_skip_option_erasure_check(file_ns: &str) -> bool {
  file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) || option_to_nil_is_host_boundary()
}

/// `.unwrap-or X nil` turns an Option back into the nil it replaced: callers see
/// absence as a value again and every later `nil?`/`either` works as before.
/// Payloads with a concrete type are already rejected by the argument check;
/// this covers the open (Dynamic) payload that accepts nil as a default. Exempt
/// only an actual host sink or a tail expression returned as `JsNullish`.
pub(in crate::runner::preprocess) fn warn_on_option_erased_to_nil(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) {
  if args.len() != 2 || !matches!(args.get(1), Some(Calcit::Nil)) || should_skip_option_erasure_check(file_ns) {
    return;
  }
  let Some(receiver) = args.first() else {
    return;
  };
  let proven_option = match head {
    Calcit::Method(name, _) if name.as_ref() == "unwrap-or" => {
      nominal_enum_expression_name(receiver, scope_types).as_deref() == Some("Option")
    }
    Calcit::Import(CalcitImport { ns, def, .. }) => ns.as_ref() == calcit::CORE_NS && def.as_ref() == "option:unwrap-or",
    _ => false,
  };
  if !proven_option {
    return;
  }
  let shape = "`.unwrap-or … nil`";
  if let Some(location) = head.get_location().filter(|loc| is_user_location_in_ns(loc, file_ns)) {
    report_option_erased_to_nil(shape, file_ns, location);
    return;
  }
  // No coordinate in this namespace: the call may be written in a macro body.
  if let Some(origin) = macro_erasure_origin(call_stack, is_unwrap_or_nil_form, head.get_location()) {
    report_macro_option_erased_to_nil(shape, origin, call_stack);
    return;
  }
  if let Some(location) = source_location_in_namespace(receiver, file_ns) {
    report_option_erased_to_nil(shape, file_ns, location);
  }
}

/// The `(:none) nil` branch of a `match` on an Option is the same erasure as
/// `.unwrap-or … nil`; the `:some` branch usually returns the payload.
pub(in crate::runner::preprocess) fn warn_on_option_none_branch_erased_to_nil(
  tag: &Calcit,
  value: &Calcit,
  file_ns: &str,
  call_stack: &CallStackList,
) {
  if should_skip_option_erasure_check(file_ns) {
    return;
  }
  let shape = "`match … (:none) nil`";
  // A branch written in a macro body is reported once on the macro, not on the
  // subject each call site passes in.
  if let Some(origin) = macro_erasure_origin(call_stack, is_none_nil_branch, tag.get_location()) {
    report_macro_option_erased_to_nil(shape, origin, call_stack);
    return;
  }
  let Some(location) = tag
    .get_location()
    .or_else(|| source_location_in_namespace(value, file_ns))
    .filter(|loc| is_user_location_in_ns(loc, file_ns))
  else {
    return;
  };
  report_option_erased_to_nil(shape, file_ns, location);
}

/// Blocking since 0.36.0 (#2124): the check and the run preflight fail on it,
/// like `E_BROAD_TYPE`. Only project namespaces are checked.
fn report_option_erased_to_nil(shape: &str, file_ns: &str, location: NodeLocation) {
  let rewrite = option_erasure_rewrite(&location);
  let message = match &rewrite {
    Some(_) => format!(
      "[Error] {shape} turns an Option back into nil in {file_ns}; its consumer only tests the value, so a `match` on the Option gives the same results for Some nil, Some false and None and still evaluates the fallback only when it is needed (see hint)"
    ),
    None => format!("[Error] {shape} turns an Option back into nil in {file_ns}; {OPTION_ERASED_GUIDANCE}"),
  };
  push_advisory(LocatedWarning::new_with_detail(
    message,
    location,
    Some(crate::snapshot::OPTION_ERASED_ERROR.to_owned()),
    rewrite,
  ));
}

/// A rewrite of the consumer of an Option erased to nil that keeps every
/// result, offered only for consumers that merely test nil directly: `nil?`
/// and `non-nil?`. `C (.unwrap-or x nil)` becomes
/// `match x ((:some v) C[v]) ((:none) C[nil])`, where `C[nil]` simplifies to
/// `true` or `false`.
fn option_erasure_rewrite(location: &NodeLocation) -> Option<String> {
  let code = program::lookup_def_code(&location.ns, &location.def)?;
  // Forms from the definition root down to the reported node.
  let mut chain = vec![code];
  for index in location.coord.iter() {
    let Calcit::List(items) = chain.last()? else { break };
    let child = items.get(*index as usize)?.to_owned();
    chain.push(child);
  }
  let erasure_index = chain
    .iter()
    .rposition(|form| is_unwrap_or_nil_form(form) || is_none_nil_match(form))?;
  let erased = &chain[erasure_index];
  let consumer = chain.get(erasure_index.checked_sub(1)?)?;
  let Calcit::List(consumer_items) = consumer else { return None };
  // Only unary `nil?` / `non-nil?` consumers where the erased value is the tested argument.
  if consumer_items.len() != 2 || !consumer_items.get(1).is_some_and(|item| same_form(item, erased)) {
    return None;
  }
  // A local or project function named `nil?` would compute something else.
  if source_form_head_is_core(consumer) != Some(true) {
    return None;
  }
  // Loaded source already resolves core procs and syntax, such as `nil?`.
  let head = match consumer_items.first()? {
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    Calcit::Syntax(syntax, _) => syntax.as_ref(),
    Calcit::Proc(proc) => proc.as_ref(),
    _ => return None,
  };
  let none_result = match head {
    "nil?" => "true",
    "non-nil?" => "false",
    _ => return None,
  };
  let leaf = |value: &str| Cirru::Leaf(Arc::from(value));
  let (subject, binding, payload) = erased_option_parts(erased)?;
  let binding = binding.unwrap_or_else(|| "v".to_owned());
  let some_body = Cirru::List(vec![leaf(head), payload.unwrap_or_else(|| leaf(&binding))]);
  let rewrite = Cirru::List(vec![
    leaf("match"),
    subject,
    Cirru::List(vec![Cirru::List(vec![leaf(":some"), leaf(&binding)]), some_body]),
    Cirru::List(vec![Cirru::List(vec![leaf(":none")]), leaf(none_result)]),
  ]);
  let before = cirru_parser::format_expr_one_liner(&calcit_source_cirru(consumer)?).ok()?;
  let after = cirru_parser::format_expr_one_liner(&rewrite).ok()?;
  Some(format!("rewrite `{before}` as `{after}`"))
}

/// `match x ((:some v) body) ((:none) nil)` with exactly these two branches.
fn is_none_nil_match(form: &Calcit) -> bool {
  let Calcit::List(items) = form else { return false };
  items.len() == 4
    && is_match_form_head(items.first())
    && items.iter().skip(2).filter(|branch| is_none_nil_branch(branch)).count() == 1
    && items.iter().skip(2).any(|branch| some_branch_parts(branch).is_some())
}

fn is_match_form_head(head: Option<&Calcit>) -> bool {
  match head {
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => true,
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "match",
    _ => false,
  }
}

/// The binding name and body of a `(:some v) body` branch.
fn some_branch_parts(branch: &Calcit) -> Option<(String, &Calcit)> {
  let Calcit::List(pair) = branch else { return None };
  let Calcit::List(pattern) = pair.first()? else { return None };
  if pair.len() != 2 || pattern.len() != 2 || !matches!(pattern.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "some") {
    return None;
  }
  let Some(Calcit::Symbol { sym, .. }) = pattern.get(1) else {
    return None;
  };
  Some((sym.to_string(), pair.get(1)?))
}

/// The Option subject, the payload name a `match` binds, and the value its
/// `:some` branch produces. `.unwrap-or` produces the payload itself.
fn erased_option_parts(erased: &Calcit) -> Option<(Cirru, Option<String>, Option<Cirru>)> {
  let Calcit::List(items) = erased else { return None };
  if is_match_form_head(items.first()) {
    let (name, body) = items.iter().skip(2).find_map(some_branch_parts)?;
    return Some((calcit_source_cirru(items.get(1)?)?, Some(name), Some(calcit_source_cirru(body)?)));
  }
  // `.unwrap-or x nil`, `option:unwrap-or x nil` or the postfix `x .unwrap-or nil`.
  let postfix = matches!(items.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == ".unwrap-or")
    || matches!(items.get(1), Some(Calcit::Method(name, _)) if name.as_ref() == "unwrap-or");
  let subject = if postfix { items.first()? } else { items.get(1)? };
  Some((calcit_source_cirru(subject)?, None, None))
}

fn calcit_source_cirru(form: &Calcit) -> Option<Cirru> {
  crate::data::cirru::calcit_to_cirru(form).ok()
}

/// Where in a project macro an erasure was written.
struct MacroErasureOrigin {
  macro_name: String,
  location: NodeLocation,
  /// A source coordinate among the macro call's arguments.
  call_site: Option<NodeLocation>,
  /// How many erasing forms of this shape the macro body has; the location names the first.
  forms_in_body: usize,
}

/// Finds the innermost macro whose body, not its call arguments, produced the
/// erasing form, and reports it only when that macro belongs to the project. Forms the caller passed in stay attributed to the
/// call site, so a `match` written inside `defcomp` is not blamed on Respo.
fn macro_erasure_origin(
  call_stack: &CallStackList,
  is_erasure: fn(&Calcit) -> bool,
  known_location: Option<NodeLocation>,
) -> Option<MacroErasureOrigin> {
  for frame in call_stack.as_list().iter() {
    match frame.kind {
      // Another definition compiled on demand starts here; macros further out
      // belong to the definition that referenced it.
      StackKind::Fn => return None,
      StackKind::Macro => {}
      _ => continue,
    }
    if frame.ns.starts_with(calcit::CORE_NS) {
      continue;
    }
    // Passed in as an argument: an outer macro may have written it, otherwise
    // the scan ends without an origin and the caller keeps the report.
    if frame.args.iter().any(|arg| contains_form(arg, is_erasure)) {
      continue;
    }
    // A dependency's macro is reported when that library itself is checked.
    if !should_emit_project_source_lint(&frame.ns) {
      return None;
    }
    let code = program::lookup_def_code(&frame.ns, &frame.def);
    let forms_in_body = code.as_ref().map(|code| count_forms(code, is_erasure)).unwrap_or(0);
    let location = known_location
      .filter(|location| location.ns == frame.ns && location.def == frame.def)
      .or_else(|| {
        let mut path = vec![];
        find_form_path(code.as_ref()?, is_erasure, &mut path)
          .then(|| NodeLocation::new(frame.ns.clone(), frame.def.clone(), Arc::new(path)))
      })
      .unwrap_or_else(|| NodeLocation::new(frame.ns.clone(), frame.def.clone(), Arc::new(vec![])));
    // The call form's own coordinate first, so calls without arguments stay distinct.
    let is_source = |location: &NodeLocation| location.def.as_ref() != GENERATED_DEF;
    let call_site = find_calcit_location_matching(&frame.code, is_source)
      .or_else(|| frame.args.iter().find_map(|arg| find_calcit_location_matching(arg, is_source)));
    return Some(MacroErasureOrigin {
      macro_name: format!("{}/{}", frame.ns, frame.def),
      location,
      call_site,
      forms_in_body,
    });
  }
  None
}

fn count_forms(value: &Calcit, matches: fn(&Calcit) -> bool) -> usize {
  let nested = match value {
    Calcit::List(items) => items.iter().map(|item| count_forms(item, matches)).sum(),
    _ => 0,
  };
  usize::from(matches(value)) + nested
}

fn contains_form(value: &Calcit, matches: fn(&Calcit) -> bool) -> bool {
  matches(value) || matches!(value, Calcit::List(items) if items.iter().any(|item| contains_form(item, matches)))
}

/// Depth-first path to the first matching form, in snapshot coordinates.
fn find_form_path(value: &Calcit, matches: fn(&Calcit) -> bool, path: &mut Vec<u16>) -> bool {
  if matches(value) {
    return true;
  }
  if let Calcit::List(items) = value {
    for (idx, item) in items.iter().enumerate() {
      path.push(idx as u16);
      if find_form_path(item, matches, path) {
        return true;
      }
      path.pop();
    }
  }
  false
}

fn is_nil_form(value: &Calcit) -> bool {
  matches!(value, Calcit::Nil) || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "nil")
}

/// `(:none) nil` as written in source, before preprocessing.
fn is_none_nil_branch(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  items.len() == 2
    && items.get(1).is_some_and(is_nil_form)
    && matches!(items.first(), Some(Calcit::List(pattern)) if pattern.len() == 1 && matches!(pattern.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "none"))
}

/// `.unwrap-or x nil`, `option:unwrap-or x nil` or the postfix `x .unwrap-or nil`.
fn is_unwrap_or_nil_form(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  items.len() == 3
    && items.get(2).is_some_and(is_nil_form)
    && items.iter().take(2).any(|item| match item {
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), ".unwrap-or" | "option:unwrap-or" | "calcit.core/option:unwrap-or"),
      Calcit::Method(name, _) => name.as_ref() == "unwrap-or",
      _ => false,
    })
}

/// One note per macro body: the first call site and the number of distinct
/// call sites point at where to start checking the callers.
fn report_macro_option_erased_to_nil(shape: &str, origin: MacroErasureOrigin, call_stack: &CallStackList) {
  let key = format!("{shape}@{}", origin.location);
  let call_site = origin
    .call_site
    .as_ref()
    .map(NodeLocation::to_string)
    .or_else(|| {
      call_stack
        .as_list()
        .iter()
        .find(|frame| !matches!(frame.kind, StackKind::Macro))
        .map(|frame| format!("{}/{}", frame.ns, frame.def))
    })
    .unwrap_or_else(|| "an unknown call site".to_owned());
  let mut sites = MACRO_ERASURE_SITES.lock().expect("lock macro erasure sites");
  let expanded = sites.entry(key).or_default();
  if !expanded.contains(&call_site) {
    expanded.push(call_site);
  }
  let count = expanded.len();
  let first = expanded[0].clone();
  drop(sites);
  let expansions = if count == 1 {
    format!("expanded at {first}")
  } else {
    format!("expanded at {count} call sites, first at {first}")
  };
  let forms = if origin.forms_in_body > 1 {
    format!(
      "; the macro body has {} such forms, this location is the first",
      origin.forms_in_body
    )
  } else {
    String::new()
  };
  let message = format!(
    "[Error] {shape} in the body of macro `{}` turns an Option back into nil wherever it is expanded ({expansions}{forms}); fix it once in the macro: {OPTION_ERASED_GUIDANCE}",
    origin.macro_name
  );
  let advisory = LocatedWarning::new_with_detail(
    message,
    origin.location,
    Some(crate::snapshot::OPTION_ERASED_ERROR.to_owned()),
    None,
  );
  let mut list = ADVISORIES.lock().expect("lock advisories");
  if let Some(existing) = list
    .iter_mut()
    .find(|item| item.code() == advisory.code() && item.location() == advisory.location())
  {
    *existing = advisory;
  } else {
    list.push(advisory);
  }
}
