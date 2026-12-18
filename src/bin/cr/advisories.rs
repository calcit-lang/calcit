use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use calcit::calcit::{LocatedWarning, NodeLocation};
use calcit::{runner, snapshot};
use colored::Colorize;

/// Queue bare `Enum`/`Struct`/`Trait`/`Fn` types in project definitions; the
/// check reports them as errors (#2504). They are not rewritten: only the
/// author knows the concrete type.
pub(crate) fn push_broad_type_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  for hit in snapshot::collect_broad_type_hits(snapshot, project_namespaces) {
    // Coordinates of examples and tests do not point into the definition code.
    let coord = if hit.place.is_empty() { hit.coord.clone() } else { vec![] };
    // Checked call sites may name the concrete type of a `:schema` slot.
    let slot = hit.schema_slot.as_deref().map(|path| (hit.ns.as_str(), hit.def.as_str(), path));
    runner::preprocess::push_broad_type_advisory(
      LocatedWarning::new_with_detail(
        hit.message(),
        NodeLocation::new(Arc::from(hit.ns.as_str()), Arc::from(hit.def.as_str()), Arc::new(coord)),
        Some(hit.code().to_owned()),
        None,
      ),
      slot,
    );
  }
}

/// Open families in an unreasoned `Fn` schema (#2635) are queued with the
/// other load-time schema errors.
pub(crate) fn push_open_without_reason_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  for hit in snapshot::collect_open_without_reason_hits(snapshot, project_namespaces) {
    runner::preprocess::push_broad_type_advisory(
      LocatedWarning::new_with_detail(
        hit.message(),
        NodeLocation::new(Arc::from(hit.ns.as_str()), Arc::from(hit.def.as_str()), Arc::new(vec![])),
        Some(snapshot::OPEN_WITHOUT_REASON_ERROR.to_owned()),
        None,
      ),
      None,
    );
  }
}

/// Snapshot-level diagnostics that are not tied to compiling one definition.
/// Every check path that loads a project snapshot queues them the same way.
pub(crate) fn push_snapshot_level_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  push_broad_type_advisories(snapshot, project_namespaces);
  push_open_without_reason_advisories(snapshot, project_namespaces);
  record_open_family_summary(snapshot, project_namespaces);
}

/// The `W_OPEN_FAMILY` summary for the loaded project, printed once after a
/// plain `--check-only` passes. It is not an advisory, so it never changes
/// note counts or structured reports.
static OPEN_FAMILY_SUMMARY: Mutex<Option<String>> = Mutex::new(None);

fn record_open_family_summary(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  let count = snapshot::collect_open_family_count(snapshot, project_namespaces);
  let summary = count.first.as_ref().map(|(ns, def)| {
    format!(
      "[{}] {} (first at {ns}/{def})\n  hint: write a concrete type, or mark a reviewed signature with `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      snapshot::OPEN_FAMILY_WARNING,
      count.message()
    )
  });
  *OPEN_FAMILY_SUMMARY.lock().expect("lock open family summary") = summary;
}

pub(crate) fn print_open_family_summary() {
  if let Some(summary) = OPEN_FAMILY_SUMMARY.lock().expect("lock open family summary").as_ref() {
    eprintln!("\n{} {summary}", "Open types:".dimmed());
  }
  print_redundant_hint_summary();
}

/// `W_REDUNDANT_HINT_FN` (#2636): one line after a passing plain check, like
/// `W_OPEN_FAMILY`; it is not an advisory and never changes the result.
fn print_redundant_hint_summary() {
  let sites = runner::preprocess::redundant_hint_sites();
  let Some(first) = sites.first() else {
    return;
  };
  eprintln!(
    "\n{} [W_REDUNDANT_HINT_FN] {} `fn-type` repeat the signature their callback context already gives (first at {}/{})\n  hint: preview `calcit fix --rule redundant-hint-fn-v1`, then apply it to remove them",
    "Redundant hints:".dimmed(),
    sites.len(),
    first.ns,
    first.def
  );
}

/// Quoted type names in `defstruct` / `defenum` / `defunion` were removed in
/// 0.35.0 (#2516). Loading a Snapshot file already rejects them; this covers
/// code that skips that check, such as `eval` snippets.
/// Quoted compound types in type-only positions follow in 0.37.0 (#2583).
pub(crate) fn reject_legacy_quoted_declarations(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<(), String> {
  if let Some(hit) = snapshot::collect_legacy_quoted_declaration_hits(snapshot, project_namespaces).first() {
    return Err(hit.message());
  }
  let mut names: Vec<&String> = project_namespaces
    .iter()
    .filter(|ns| ns.as_str() != calcit::calcit::CORE_NS && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let entry = &file.defs[def];
      let owner = format!("{ns}/{def}");
      snapshot::check_quoted_compound_types(&entry.code, &owner, "<snapshot>")?;
      for example in &entry.examples {
        snapshot::check_quoted_compound_types(example, &format!("{owner} example"), "<snapshot>")?;
      }
      for test in &entry.tests {
        snapshot::check_quoted_compound_types(&test.code, &format!("{owner} test `{}`", test.name), "<snapshot>")?;
      }
    }
  }
  Ok(())
}

/// Bare broad types (#2504) and Options erased to nil (#2124) are errors
/// since 0.36.0; open type slots since 0.37.0; undeclared effects when the
/// entry policy says `:error` (#2710).
pub(crate) fn report_broad_type_errors(blocking: Vec<LocatedWarning>) -> Result<(), String> {
  if blocking.is_empty() {
    return Ok(());
  }
  let (slots, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::UNBOUND_TYPE_SLOT_ERROR));
  let (unreasoned, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::OPEN_WITHOUT_REASON_ERROR));
  let (nil_checks, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR));
  let (legacy_nil, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::LEGACY_NIL_USAGE_ERROR));
  let (legacy_dynamic, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::LEGACY_DYNAMIC_STYLE_ERROR));
  let (removed_variadics, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::REMOVED_USER_VARIADIC_ERROR));
  let (removed_try, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(runner::preprocess::REMOVED_TRY_ERROR));
  let (runtime_predicate_errors, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::RUNTIME_TYPE_PREDICATE_ERROR));
  let (runtime_predicates, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::RUNTIME_TYPE_PREDICATE_WARNING));
  let (effects, blocking): (Vec<_>, Vec<_>) = blocking.into_iter().partition(|error| {
    matches!(
      error.code(),
      Some(
        runner::preprocess::STATE_FEATURE_ERROR
          | runner::preprocess::IO_FEATURE_ERROR
          | runner::preprocess::DBG_IN_ENTRY_ERROR
          | runner::preprocess::GLOBAL_STATE_ERROR
      )
    )
  });
  let (static_core_boundaries, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(runner::preprocess::STATIC_CORE_BOUNDARY_ERROR));
  let (dynamic_boundaries, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(runner::preprocess::DYNAMIC_BOUNDARY_ERROR));
  let (broad, erased): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::BROAD_TYPE_ERROR));
  let mut summaries = vec![];
  if !nil_checks.is_empty() {
    eprintln!("\n{} ({} nil checks on Options)", "Errors:".red(), nil_checks.len());
    LocatedWarning::print_list(&nil_checks);
    summaries.push(format!(
      "[{}] Found {} nil-based test(s) on Option values; use `.some?` / `.none?`, `if-let` / `match`, or `.unwrap-or`",
      snapshot::OPTION_NIL_CHECK_ERROR,
      nil_checks.len()
    ));
  }
  if !legacy_nil.is_empty() {
    eprintln!("\n{} ({} legacy nil usages)", "Errors:".red(), legacy_nil.len());
    LocatedWarning::print_list(&legacy_nil);
    summaries.push(format!(
      "[{}] Found {} legacy nil usage(s) or dead non-nullable nil checks; replace with `&unit`, `Option<T>` (`match`/`if-let`/`.unwrap-or`), or remove the dead nil check",
      snapshot::LEGACY_NIL_USAGE_ERROR,
      legacy_nil.len()
    ));
  }
  if !legacy_dynamic.is_empty() {
    eprintln!("\n{} ({} legacy dynamic style errors)", "Errors:".red(), legacy_dynamic.len());
    LocatedWarning::print_list(&legacy_dynamic);
    summaries.push(format!(
      "[{}] Found {} legacy dynamic style usage(s) (bare `::`, `%{{}}`, or `?{{}}`); declare top-level `defstruct`/`defenum` and use direct constructors (`Struct :field value`, `Enum :tag value`)",
      snapshot::LEGACY_DYNAMIC_STYLE_ERROR,
      legacy_dynamic.len()
    ));
  }
  if !removed_variadics.is_empty() {
    eprintln!(
      "\n{} ({} removed user variadic `& args` errors)",
      "Errors:".red(),
      removed_variadics.len()
    );
    LocatedWarning::print_list(&removed_variadics);
    summaries.push(format!(
      "[{}] Found {} removed user variadic `& args` parameter(s); pass an explicit `List<T>` parameter or use trailing `Option<T>` omission (`defmacro` `& args` remains supported)",
      snapshot::REMOVED_USER_VARIADIC_ERROR,
      removed_variadics.len()
    ));
  }
  if !removed_try.is_empty() {
    eprintln!("\n{} ({} removed `try` errors)", "Errors:".red(), removed_try.len());
    LocatedWarning::print_list(&removed_try);
    summaries.push(format!(
      "[{}] Found {} removed `try` expression(s); return `Result<T, E>` with `let?` / `match`, use `try-js` for JS host exceptions, or `:expect-trap` for trap tests",
      runner::preprocess::REMOVED_TRY_ERROR,
      removed_try.len()
    ));
  }
  if !runtime_predicate_errors.is_empty() {
    eprintln!(
      "\n{} ({} runtime type predicate errors)",
      "Errors:".red(),
      runtime_predicate_errors.len()
    );
    LocatedWarning::print_list(&runtime_predicate_errors);
    summaries.push(format!(
      "[{}] Found {} runtime type predicate error(s); prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match` or `Any`/`(Dyn Trait)`, or declare `(:open :reflect)`/`(:open :decode)` on intentional open boundaries",
      snapshot::RUNTIME_TYPE_PREDICATE_ERROR,
      runtime_predicate_errors.len()
    ));
  }
  if !runtime_predicates.is_empty() {
    eprintln!(
      "\n{} ({} runtime type predicate warnings denied)",
      "Errors:".red(),
      runtime_predicates.len()
    );
    LocatedWarning::print_list(&runtime_predicates);
    summaries.push(format!(
      "[{}] Found {} runtime type predicate warning(s) on open boundaries denied by `--deny-migration-warnings`; prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match` or `Any`/`(Dyn Trait)`",
      snapshot::RUNTIME_TYPE_PREDICATE_WARNING,
      runtime_predicates.len()
    ));
  }
  if !broad.is_empty() {
    eprintln!("\n{} ({} bare broad types)", "Errors:".red(), broad.len());
    LocatedWarning::print_list(&broad);
    summaries.push(format!(
      "Found {} bare broad type(s); write the concrete type, or AnyFn / AnyStruct where any member is intended",
      broad.len()
    ));
  }
  if !erased.is_empty() {
    eprintln!("\n{} ({} Options erased to nil)", "Errors:".red(), erased.len());
    LocatedWarning::print_list(&erased);
    summaries.push(format!(
      "[{}] Found {} Option(s) turned back into nil; keep the Option, `match` both variants, or choose a concrete default",
      snapshot::OPTION_ERASED_ERROR,
      erased.len()
    ));
  }
  if !effects.is_empty() {
    eprintln!("\n{} ({} undeclared effects)", "Errors:".red(), effects.len());
    LocatedWarning::print_list(&effects);
    summaries.push(format!(
      "Found {} function(s) whose effects are not declared or not allowed by the entry `:feature-policy`; declare `:state` / `:io` in the `Fn` schema, or remove the debug output",
      effects.len()
    ));
  }
  if !static_core_boundaries.is_empty() {
    eprintln!(
      "\n{} ({} static-core boundary errors)",
      "Errors:".red(),
      static_core_boundaries.len()
    );
    LocatedWarning::print_list(&static_core_boundaries);
    summaries.push(format!(
      "[{}] Found {} definition(s) violating the static-core / `:feature-policy` boundary (such as `:trap :error` or `:ambient-io :error`); prefer total functions returning `Result<T, E>` / `Option<T>` and explicit capability imports",
      runner::preprocess::STATIC_CORE_BOUNDARY_ERROR,
      static_core_boundaries.len()
    ));
  }
  if !dynamic_boundaries.is_empty() {
    eprintln!(
      "\n{} ({} unisolated weak-type definitions)",
      "Errors:".red(),
      dynamic_boundaries.len()
    );
    LocatedWarning::print_list(&dynamic_boundaries);
    summaries.push(format!(
      "[{}] Found {} definition(s) using weak/open types outside an FFI or `(:open …)` boundary under `:feature-policy (:dynamic :error)`",
      runner::preprocess::DYNAMIC_BOUNDARY_ERROR,
      dynamic_boundaries.len()
    ));
  }
  if !unreasoned.is_empty() {
    eprintln!("\n{} ({} open signatures without a reason)", "Errors:".red(), unreasoned.len());
    LocatedWarning::print_list(&unreasoned);
    summaries.push(format!(
      "[{}] Found {} definition(s) using AnyFn / AnyStruct in a `Fn` schema without `(:open …)`; write the concrete type or add `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      snapshot::OPEN_WITHOUT_REASON_ERROR,
      unreasoned.len()
    ));
  }
  if !slots.is_empty() {
    eprintln!("\n{} ({} open type slots)", "Errors:".red(), slots.len());
    LocatedWarning::print_list(&slots);
    summaries.push(format!(
      "[{}] Found {} use(s) of type slots that the selected entry leaves unbound or binds to Dynamic; bind each with `calcit config set-type-slot :slot namespace/definition`",
      snapshot::UNBOUND_TYPE_SLOT_ERROR,
      slots.len()
    ));
  }
  Err(summaries.join("; "))
}
