use super::{is_data_view_guard_local, is_user_location_in_ns, push_coded_advisory};
use crate::runner::preprocess::*;

const NOMINAL_ENUM_TYPE_PREDICATE_OPS: &[&str] = &[
  "list?",
  "map?",
  "set?",
  "tag?",
  "number?",
  "string?",
  "keyword?",
  "symbol?",
  "fn?",
  "bool?",
  "buffer?",
  "cirru-quote?",
  "ref?",
  "macro?",
  "syntax?",
  "enum?",
  "struct?",
];

const NOMINAL_ENUM_ABSENCE_EXTRA_OPS: &[&str] = &[
  "nil?",
  "non-nil?",
  "get",
  "nth",
  "first",
  "last",
  "count",
  "empty?",
  "contains?",
  "includes?",
  "assoc",
  "assoc-in",
  "dissoc",
  "dissoc-in",
  "merge",
  "update",
  "update-in",
  "=",
  "&=",
  "&compare",
];

const OPTION_HELPER_METHODS: &[(&str, &str)] = &[
  ("option:some?", ".some?"),
  ("option:none?", ".none?"),
  ("option:unwrap", ".unwrap"),
  ("option:unwrap-or", ".unwrap-or"),
  ("option:map", ".map"),
  ("option:and-then", ".and-then"),
  ("option:or-else", ".or-else"),
  ("option:fold", ".fold"),
];

pub(in crate::runner::preprocess) fn canonical_absence_operation_name(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => Some(def.as_ref()),
    // Polymorphic membership calls are specialized before the final warning
    // pass. Keep their source-level meaning so the same typed-membership
    // exemption applies to both `(includes? set value)` and its native form.
    Calcit::Proc(CalcitProc::NativeListContains | CalcitProc::NativeMapContains) => Some("contains?"),
    Calcit::Proc(CalcitProc::NativeListIncludes | CalcitProc::NativeMapIncludes | CalcitProc::NativeSetIncludes) => Some("includes?"),
    Calcit::Proc(proc) => Some(proc.as_ref()),
    Calcit::Method(name, _) => Some(name.as_ref()),
    _ => None,
  }
}

pub(super) fn nominal_enum_type_name(annotation: &CalcitTypeAnnotation) -> Option<String> {
  // Local hints may retain an unqualified TypeRef, while field access carries
  // the qualified reference. Resolve their nominal identity, not their name.
  let CalcitTypeAnnotation::TypeRef(name, _) = annotation else {
    return None;
  };
  match name.as_ref() {
    "calcit.core/Option" => Some("Option".to_owned()),
    "calcit.core/Result" => Some("Result".to_owned()),
    "Option" | "Result" => {
      let (_, Some((ns, name))) = annotation.resolve_to_enum_with_ref()? else {
        return None;
      };
      if ns.as_ref() != calcit::CORE_NS {
        return None;
      }
      match name.as_ref() {
        "Option" | "Result" => Some(name.to_string()),
        _ => None,
      }
    }
    _ => None,
  }
}

/// Name of the core enum built by a lowered `Option :some x` / `Result :ok x` constructor call.
fn lowered_core_enum_constructor_name(value: &Calcit) -> Option<&str> {
  let Calcit::List(items) = value else {
    return None;
  };
  match (items.first(), items.get(1)) {
    (Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)), Some(Calcit::Import(CalcitImport { ns, def, .. })))
      if ns.as_ref() == calcit::CORE_NS && matches!(def.as_ref(), "Option" | "Result") =>
    {
      Some(def.as_ref())
    }
    _ => None,
  }
}

/// `unsafe-coerce x 'Dynamic` deliberately erases a value. Assertion proof
/// ignores the coercion contract, but the erasure is still not a nullable use.
fn is_explicit_dynamic_erasure(value: &Calcit) -> bool {
  let Calcit::List(items) = value else {
    return false;
  };
  if !matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _))) {
    return false;
  }
  matches!(
    items.get(2),
    Some(Calcit::List(target))
      if matches!(target.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && matches!(target.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "Dynamic")
  )
}

pub(in crate::runner::preprocess) fn nominal_enum_expression_name(value: &Calcit, scope_types: &ScopeTypes) -> Option<String> {
  if let Some(value_type) = resolve_type_value(value, scope_types)
    && let Some(enum_name) = nominal_enum_type_name(value_type.as_ref())
  {
    return Some(enum_name);
  }

  let Calcit::List(items) = value else {
    return None;
  };
  let declared_enum_name = match items.first() {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) => match program::lookup_def_schema(ns, def).as_ref() {
      CalcitTypeAnnotation::Fn(info) => nominal_enum_type_name(info.return_type.as_ref()),
      _ => None,
    },
    Some(Calcit::Fn { info, .. }) => nominal_enum_type_name(info.return_type.as_ref()),
    _ => None,
  };
  if let Some(enum_name) = declared_enum_name {
    return Some(enum_name);
  }
  if let Some(enum_name) = lowered_core_enum_constructor_name(value) {
    return Some(enum_name.to_owned());
  }
  match items.first().and_then(canonical_absence_operation_name) {
    Some("find" | "find-index" | "index-of" | "first" | "last" | "nth" | "get" | "get-env" | "impl-origin" | "enum-definition") => {
      Some("Option".to_owned())
    }
    Some("parse-float" | "get-in") => Some("Result".to_owned()),
    _ => None,
  }
}

fn core_stringification_operation(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "str" => Some(def.as_ref()),
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "str" => Some(info.name.as_ref()),
    Calcit::Proc(CalcitProc::TurnString) => Some("&turn-string"),
    _ => None,
  }
}

pub(in crate::runner::preprocess) fn reject_strict_nominal_enum_stringification(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }
  let Some(operation) = core_stringification_operation(head) else {
    return Ok(());
  };
  let Some((value, enum_name)) = args.iter().find_map(|value| {
    let enum_name = nominal_enum_expression_name(value, scope_types)?;
    Some((value, enum_name))
  }) else {
    return Ok(());
  };

  let handling = if enum_name == "Option" {
    "pattern-match the Option or use an explicit Option helper such as `.unwrap-or` before converting its payload"
  } else {
    "pattern-match the Result and convert the success or error payload deliberately"
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "implicit `{operation}` stringification of `{enum_name}` is not allowed in strict code at {file_ns}/{def_name}; {handling}; use `to-lispy-string` only when the enum representation itself is intended"
    ),
    "E_ENUM_CONTRACT",
    call_stack,
    value.get_location().or_else(|| head.get_location()),
  ))
}

/// Return the nominal element type used by a membership operation, when the
/// collection has enough static information to prove it. `includes?` checks
/// map values while `contains?` checks map keys.
fn nominal_enum_membership_element_name(operation: &str, collection: &Calcit, scope_types: &ScopeTypes) -> Option<String> {
  if let Some(collection_type) = resolve_type_value(collection, scope_types) {
    let element_type = match (operation, collection_type.as_ref()) {
      ("includes?", CalcitTypeAnnotation::List(item) | CalcitTypeAnnotation::Set(item)) => item,
      ("includes?", CalcitTypeAnnotation::Map(_, value)) => value,
      ("contains?", CalcitTypeAnnotation::Set(item)) => item,
      ("contains?", CalcitTypeAnnotation::Map(key, _)) => key,
      _ => return None,
    };
    if let Some(enum_name) = nominal_enum_type_name(element_type.as_ref()) {
      return Some(enum_name);
    }
  }

  // The first warning pass runs while a literal's generic constructor can
  // still lack a synthesized return type. Its members have already been
  // preprocessed, though, so a homogeneous literal still proves membership
  // safe without relying on Dynamic inference.
  let Calcit::List(items) = collection else {
    return None;
  };
  let supports_element_membership = matches!(
    (operation, items.first()),
    ("includes?", Some(Calcit::Proc(CalcitProc::List | CalcitProc::Set))) | ("contains?", Some(Calcit::Proc(CalcitProc::Set)))
  );
  if !supports_element_membership {
    return None;
  }
  let mut elements = items.iter().skip(1);
  let element_name = nominal_enum_expression_name(elements.next()?, scope_types)?;
  elements
    .all(|item| nominal_enum_expression_name(item, scope_types).as_deref() == Some(element_name.as_str()))
    .then_some(element_name)
}

#[cfg(test)]
pub(in crate::runner::preprocess) fn warn_on_nominal_enum_legacy_absence_use(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  warn_on_nominal_enum_legacy_absence_use_at(head, args, scope_types, file_ns, def_name, None, check_warnings);
}

/// `call_location` is the source call, used when neither the processed head
/// nor the value carries a coordinate (a lowered `(get m k)` or `None`).
pub(in crate::runner::preprocess) fn warn_on_nominal_enum_legacy_absence_use_at(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }

  let Some(operation) = canonical_absence_operation_name(head) else {
    return;
  };
  let is_type_predicate = NOMINAL_ENUM_TYPE_PREDICATE_OPS.contains(&operation);
  if !is_type_predicate && !NOMINAL_ENUM_ABSENCE_EXTRA_OPS.contains(&operation) {
    return;
  }

  // Membership is safe when both the collection element and candidate carry
  // the same nominal enum. In particular, Set<Option<T>> membership compares
  // Option values; it does not recover a nullable payload.
  if matches!(operation, "contains?" | "includes?")
    && args.len() == 2
    && let (Some(collection), Some(candidate)) = (args.first(), args.get(1))
    && let Some(candidate_enum) = nominal_enum_expression_name(candidate, scope_types)
    && nominal_enum_membership_element_name(operation, collection, scope_types).as_deref() == Some(candidate_enum.as_str())
  {
    return;
  }

  // Collection writes consume the receiver structurally, but store keys,
  // values and callback arguments intact. Their ordinary contracts check
  // those arguments; storing an Option/Result is not nullable receiver use.
  let structural_arg_count = if matches!(operation, "assoc" | "assoc-in" | "update" | "update-in") {
    1
  } else {
    args.len()
  };
  let nominal_args = args
    .iter()
    .take(structural_arg_count)
    .filter_map(|value| {
      // A literal `Option :some x` is a deliberate construction, not a migrated nullable API result.
      // A nil test on a literal Option is still always wrong (#2653).
      let nil_test_on_option = matches!(operation, "nil?" | "non-nil?");
      if lowered_core_enum_constructor_name(value).is_some_and(|name| !(nil_test_on_option && name == "Option"))
        || is_explicit_dynamic_erasure(value)
      {
        return None;
      }
      let enum_name = nominal_enum_expression_name(value, scope_types)?;
      Some((value, enum_name))
    })
    .collect::<Vec<_>>();
  let Some((value, enum_name)) = nominal_args.first() else {
    return;
  };

  // Equality between values of the same nominal enum is intentional and safe.
  // A nominal value compared with a payload or a Dynamic value, however, is a
  // common migration bug after a nullable API starts returning Option/Result.
  if matches!(operation, "=" | "&=")
    && args.iter().all(|arg| {
      nominal_enum_expression_name(arg, scope_types)
        .or_else(|| lowered_core_enum_constructor_name(arg).map(str::to_owned))
        .is_some_and(|current| &current == enum_name)
    })
  {
    return;
  }

  let guidance = if is_type_predicate {
    "pattern-match the nominal enum before applying a payload type predicate"
  } else {
    match operation {
      "nil?" | "non-nil?" if enum_name == "Option" => "use `.none?` / `.some?` instead of nullable-value predicates",
      "nil?" | "non-nil?" => "use native `match` to inspect the nominal enum variant",
      "=" | "&=" if enum_name == "Option" => {
        "compare Option values only with other Options, or unwrap/pattern-match before comparing a payload"
      }
      "=" | "&=" => "compare values of the same nominal enum, or pattern-match before comparing a payload",
      "&compare" if enum_name == "Option" => "unwrap or pattern-match the Option before comparing its payload",
      _ if enum_name == "Option" => "use `if-let`/`match` for branches or an Option method such as `.unwrap-or` to access the payload",
      _ => "use native `match` instead of positional access on the nominal enum",
    }
  };
  // Prefer a source coordinate over a gensym local's `gen%` one, so a nil
  // check expanded from `either` points at the written call.
  let candidates = [head.get_location(), option_check_location(value), call_location];
  let location = candidates
    .iter()
    .flatten()
    .find(|location| location.def.as_ref() != GENERATED_DEF)
    .or_else(|| candidates.iter().flatten().next())
    .cloned();
  // The `:nil` arm of a lowered `match (data-view opt)` tests the local the
  // lowering bound itself; it is not a nil check the user (or a macro) wrote.
  if matches!(operation, "nil?" | "non-nil?") && is_data_view_guard_local(value) {
    return;
  }
  // `nil?` / `non-nil?` (and `either`, which expands to `nil?`) never see
  // `None` as nil, so on an Option they are always wrong (#2653).
  if enum_name == "Option"
    && matches!(operation, "nil?" | "non-nil?")
    && should_emit_project_source_lint(file_ns)
    && let Some(location) = location.clone()
  {
    let def_name = if def_name == "??" || def_name == GENERATED_DEF {
      location.def.as_ref()
    } else {
      def_name
    };
    report_option_nil_check(
      format!(
        "`{operation}` on Option value `{value}` in {file_ns}/{def_name} is always {}",
        operation == "non-nil?"
      ),
      location,
    );
    return;
  }
  let message = format!(
    "[Error] `{operation}` consumes nominal enum `{enum_name}` value `{value}` in {file_ns}/{def_name}; this often indicates a nullable-returning API migrated to a nominal type; {guidance}"
  );
  gen_check_warning_code_at(message, "E_ENUM_CONTRACT", file_ns, location, check_warnings);
}

/// Method spelling of each core `option:*` helper. The helpers stay as the
/// implementations behind those methods; application code calls the method.
fn option_helper_method(def: &str) -> Option<&'static str> {
  OPTION_HELPER_METHODS
    .iter()
    .find_map(|&(helper, method)| (helper == def).then_some(method))
}

pub(in crate::runner::preprocess) fn warn_on_direct_option_helper_call(
  info: &CalcitFn,
  head: &Calcit,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Core's own tests call the helpers on purpose, also when
  // `scripts/run-core-tests.mjs` replays them as `calcit.core-test-replay`.
  if info.def_ns.as_ref() != calcit::CORE_NS || file_ns.starts_with(calcit::CORE_NS) || !should_emit_project_source_lint(file_ns) {
    return;
  }
  let Some(method) = option_helper_method(info.name.as_ref()) else {
    return;
  };
  let Some(location) = head.get_location().filter(|loc| is_user_location_in_ns(loc, file_ns)) else {
    return;
  };
  gen_check_warning_with_location_code(
    format!(
      "[Error] `{}` is the internal helper behind the Option method `{method}`; call `opt {method} …` instead. `calcit fix --rule core-option-method-v1` rewrites calls whose receiver is a proven Option",
      info.name
    ),
    "E_OPTION_HELPER_CALL",
    location,
    check_warnings,
  );
}

/// Where an Option nil check points: the value itself, or for a call such as
/// `(lookup k)`, which carries no location of its own, the call expression.
pub(in crate::runner::preprocess) fn option_check_location(value: &Calcit) -> Option<NodeLocation> {
  value.get_location().or_else(|| match value {
    Calcit::List(items) => derive_list_call_expr_location(items),
    _ => None,
  })
}

/// Blocking since 0.41.0 (#2653): nil-based tests on an Option value. `None`
/// is a value, not nil, so `nil?`, `non-nil?`, `either` and truthiness
/// (`if`, `when`, `or`, `and`) never see it as absent. Only project
/// namespaces are checked, like `E_NIL_LITERAL_FORBIDDEN`.
fn report_option_nil_check(what: String, location: NodeLocation) {
  if IN_GENERATED_SPECIALIZATION.with(Cell::get) {
    return;
  }
  push_coded_advisory(
    format!("[Error] {what}; `None` is a value, not nil. Use `.some?` / `.none?`, `if-let` / `match`, or `.unwrap-or` for a default"),
    location,
    crate::snapshot::OPTION_NIL_CHECK_ERROR,
  );
}

fn report_nominal_enum_condition(
  enum_name: &str,
  value: &Calcit,
  option_fallback_loc: Option<NodeLocation>,
  warning_loc: Option<NodeLocation>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if enum_name == "Option"
    && should_emit_project_source_lint(file_ns)
    && let Some(location) = option_check_location(value).or(option_fallback_loc)
  {
    report_option_nil_check(
      format!("an Option value is used as a condition (`if` / `when` / `or` / `and`) in {file_ns} and is always truthy"),
      location,
    );
    return;
  }
  let guidance = if enum_name == "Option" {
    "use `.some?`, `.none?`, or native `match`; `None` is a truthy nominal value"
  } else {
    "use native `match` to select a nominal enum variant explicitly"
  };
  let message = format!(
    "[Error] nominal enum `{enum_name}` is used directly as an `if` condition in {file_ns}; this can silently select the truthy branch; {guidance}"
  );
  gen_check_warning_code_at(message, "E_ENUM_CONTRACT", file_ns, warning_loc, check_warnings);
}

/// `source_location` is the condition as written, used when the processed
/// value has no coordinate of its own (for example a lowered `(get m k)`).
#[cfg(test)]
pub(in crate::runner::preprocess) fn warn_on_nominal_enum_truthiness(
  value: &Calcit,
  source_location: Option<NodeLocation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if file_ns == calcit::CORE_NS {
    return;
  }
  let Some(value_type) = resolve_type_value(value, scope_types) else {
    return;
  };
  let Some(enum_name) = nominal_enum_type_name(value_type.as_ref()) else {
    return;
  };
  report_nominal_enum_condition(&enum_name, value, source_location, value.get_location(), file_ns, check_warnings);
}

/// Short label for a condition type that can never be nil or false, so an
/// `if` over it always selects the then branch under legacy truthiness.
fn constant_truthy_type_label(value_type: &CalcitTypeAnnotation) -> Option<&'static str> {
  match value_type {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some("Number"),
    CalcitTypeAnnotation::String => Some("String"),
    CalcitTypeAnnotation::List(_) => Some("List"),
    CalcitTypeAnnotation::Tuple(_) => Some("Tuple"),
    CalcitTypeAnnotation::Map(..) => Some("Map"),
    CalcitTypeAnnotation::Set(_) => Some("Set"),
    CalcitTypeAnnotation::Struct(..) => Some("Struct"),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some("Fn"),
    _ => None,
  }
}

/// Enforce strict `Bool` conditions in `if` (and macros that expand into it) (#2881).
pub(in crate::runner::preprocess) fn check_if_condition_is_bool(
  head_ns: &str,
  raw_cond: &Calcit,
  cond_form: &Calcit,
  source_location: Option<NodeLocation>,
  ctx: &PreprocessContext,
) {
  let scope_types = &*ctx.scope_types;
  let file_ns = ctx.file_ns;
  let call_stack = ctx.call_stack;
  let check_warnings = ctx.check_warnings;
  let raw_type = resolve_type_value(cond_form, scope_types);
  let expanded_type = raw_type.as_ref().map(CalcitTypeAnnotation::expand_schema_alias);
  if matches!(
    expanded_type.as_deref(),
    Some(CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Never)
  ) {
    return;
  }

  let best_location = option_check_location(raw_cond)
    .or_else(|| source_location_in_namespace(cond_form, file_ns))
    .filter(|location| is_user_location_in_ns(location, file_ns))
    .or_else(|| source_location.clone());

  if let Some(enum_name) = raw_type
    .as_deref()
    .and_then(nominal_enum_type_name)
    .or_else(|| expanded_type.as_deref().and_then(nominal_enum_type_name))
  {
    report_nominal_enum_condition(&enum_name, cond_form, best_location.clone(), best_location, file_ns, check_warnings);
    return;
  }

  if let Some(expanded) = expanded_type.as_deref()
    && let Some(label) = constant_truthy_type_label(expanded)
  {
    let guidance = match label {
      "Number" => "compare explicitly, e.g. `(> n 0)` or `(= n 0)`; `0` is truthy",
      "String" => "use `blank?` or `(= s |)`; an empty string is truthy",
      "List" | "Map" | "Set" => "use `empty?`; an empty collection is truthy",
      _ => "test the property you mean explicitly; this value is never nil or false",
    };
    let message = if head_ns == calcit::CORE_NS
      && let Some(op) = call_stack
        .0
        .iter()
        .find(|frame| matches!(frame.kind, StackKind::Macro))
        .filter(|frame| frame.ns.as_ref() == calcit::CORE_NS && matches!(frame.def.as_ref(), "and" | "or"))
        .map(|frame| frame.def.as_ref())
    {
      format!("[Error] `{op}` operand has type {label}, expected `Bool` in {file_ns}; {guidance}")
    } else {
      format!(
        "[Error] condition has type {label}, which is never nil or false, so this branch is always taken in {file_ns}; {guidance}"
      )
    };
    gen_check_warning_code_at(message, "E_NON_BOOL_CONDITION", file_ns, best_location, check_warnings);
    return;
  }

  let (type_label, guidance) = match expanded_type.as_deref() {
    Some(CalcitTypeAnnotation::Dynamic) => (
      "Dynamic".to_owned(),
      "narrow or decode to `Bool` before branching, e.g. with `(bool? x)` or `(= x true)`",
    ),
    Some(CalcitTypeAnnotation::Nil) => (
      "Nil".to_owned(),
      "conditions require `Bool`; use `false`, `nil?`, or `non-nil?` instead of bare `nil`",
    ),
    Some(CalcitTypeAnnotation::Unit) => (
      "Unit".to_owned(),
      "conditions require `Bool`; replace `Unit` with an explicit `Bool` predicate",
    ),
    Some(ty @ CalcitTypeAnnotation::Nullable(..)) => (
      ty.to_brief_string(),
      "test explicitly with `non-nil?` / `nil?`, or migrate to `Option` with `match`",
    ),
    Some(other) if union_types::union_of_type(other).is_some() => (
      other.to_brief_string(),
      "conditions require `Bool`; use `match` on the union variants to compute a `Bool`",
    ),
    Some(ty @ CalcitTypeAnnotation::TypeVar(_)) => (
      ty.to_brief_string(),
      "conditions require `Bool`; pass a `Bool` predicate or constrain the type",
    ),
    Some(other) => (
      other.to_brief_string(),
      "conditions in `if` / `when` / `when-not` / `if-not` / `and` / `or` must have type `Bool`",
    ),
    None => (
      "unknown type".to_owned(),
      "conditions in `if` / `when` / `when-not` / `if-not` / `and` / `or` must have proven type `Bool` (for `Dynamic`, narrow with `(bool? x)` or `(= x true)`)",
    ),
  };
  let message = format!("[Error] condition has type `{type_label}`, expected `Bool` in {file_ns}; {guidance}");
  gen_check_warning_code_at(message, "E_NON_BOOL_CONDITION", file_ns, best_location, check_warnings);
}
