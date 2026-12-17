//! Reusable in-process test harness backed by the cached bundled `calcit.core` snapshot.
//!
//! Integration tests and unit tests that verify compiler type checking, preprocessing,
//! or evaluation semantics can use this module instead of spawning cold `calcit`
//! subprocesses. Bundled `calcit.core` program data is extracted once per process
//! via [`program::core_program_code_data`] and cloned on each test run, while
//! [`InProcessSession`] acquires [`program::lock_program_test_state`] and restores
//! every compiler/runtime global on drop (including during panic unwinding).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::builtins;
use crate::calcit::{self, Calcit, CalcitErr, CalcitErrKind, LocatedWarning};
use crate::call_stack::CallStackList;
use crate::program::{self, ProgramTestStateGuard};
use crate::runner;
use crate::snapshot::{self, FileInSnapShot, Snapshot};
use crate::util;

/// Configuration for an in-process check or evaluation run.
#[derive(Debug, Clone)]
pub struct CheckOptions {
  /// Enable strict type checking (default: `true`).
  pub strict_types: bool,
  /// Enable default proof audit (default: `false`).
  pub proof_audit: bool,
  /// Run user definition checks inside `with_assertion_proof`, matching `fix --rule *-proof-v1` (default: `false`).
  pub assertion_proof: bool,
  /// Check every definition in all project namespaces, like `--check-only --all-defs` (default: `false`).
  pub check_all_defs: bool,
  /// Optional named entry to select from the snapshot (default: `:default`).
  pub selected_entry: Option<String>,
  /// Additional project namespaces merged into the snapshot before checking.
  pub extra_files: Vec<(String, FileInSnapShot)>,
  /// Additional non-project dependency namespaces merged into the snapshot before checking.
  pub libraries: Vec<(String, FileInSnapShot)>,
}

impl Default for CheckOptions {
  fn default() -> Self {
    Self {
      strict_types: true,
      proof_audit: false,
      assertion_proof: false,
      check_all_defs: false,
      selected_entry: None,
      extra_files: Vec::new(),
      libraries: Vec::new(),
    }
  }
}

impl CheckOptions {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn with_strict_types(mut self, enabled: bool) -> Self {
    self.strict_types = enabled;
    self
  }

  pub fn with_proof_audit(mut self, enabled: bool) -> Self {
    self.proof_audit = enabled;
    self
  }

  pub fn with_assertion_proof(mut self, enabled: bool) -> Self {
    self.assertion_proof = enabled;
    self
  }

  pub fn with_all_defs(mut self, enabled: bool) -> Self {
    self.check_all_defs = enabled;
    self
  }

  pub fn with_entry(mut self, entry: impl Into<String>) -> Self {
    self.selected_entry = Some(entry.into());
    self
  }

  pub fn with_extra_file(mut self, ns: impl Into<String>, file: FileInSnapShot) -> Self {
    self.extra_files.push((ns.into(), file));
    self
  }

  pub fn with_library(mut self, ns: impl Into<String>, file: FileInSnapShot) -> Self {
    self.libraries.push((ns.into(), file));
    self
  }
}

/// Structured result of an in-process preprocess / type-check run.
#[derive(Debug, Clone)]
pub struct CheckOutcome {
  /// Type and preprocessing warnings collected during compilation.
  pub warnings: Vec<LocatedWarning>,
  /// Blocking advisories (such as `E_BROAD_TYPE` or `E_NIL_LITERAL_FORBIDDEN`).
  pub blocking_advisories: Vec<LocatedWarning>,
  /// Non-blocking advisory notes.
  pub advisories: Vec<LocatedWarning>,
  /// Fatal preprocessing error, if compilation aborted early.
  pub error: Option<CalcitErr>,
}

impl CheckOutcome {
  /// Returns `true` when preprocessing succeeded with no warnings or blocking advisories.
  pub fn is_ok(&self) -> bool {
    self.error.is_none() && self.warnings.is_empty() && self.blocking_advisories.is_empty()
  }

  /// Collect formatted messages from any fatal error, warnings, and blocking advisories.
  pub fn all_diagnostics(&self) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(err) = &self.error {
      if let Some(code) = &err.code {
        out.push(format!("[{code}] {}", err.msg));
      } else {
        out.push(err.msg.clone());
      }
    }
    for warning in self.warnings.iter().chain(self.blocking_advisories.iter()) {
      out.push(warning.to_string());
    }
    out
  }

  /// Returns `true` if any error, warning, or blocking advisory carries `code`.
  pub fn has_diagnostic_code(&self, code: &str) -> bool {
    self.error.as_ref().and_then(|err| err.code.as_deref()) == Some(code)
      || self.warnings.iter().any(|w| w.code() == Some(code))
      || self.blocking_advisories.iter().any(|w| w.code() == Some(code))
  }

  /// Returns `true` if any diagnostic message contains `needle`.
  pub fn has_message_containing(&self, needle: &str) -> bool {
    self.all_diagnostics().iter().any(|msg| msg.contains(needle))
  }
}

/// Structured result of an in-process check + evaluate run.
#[derive(Debug, Clone)]
pub struct EvalOutcome {
  /// Evaluated return value of the entry function, or an error if check/eval failed.
  pub value: Result<Calcit, CalcitErr>,
  /// Type and preprocessing warnings collected during compilation.
  pub warnings: Vec<LocatedWarning>,
  /// Blocking advisories collected during compilation.
  pub blocking_advisories: Vec<LocatedWarning>,
  /// Non-blocking advisory notes.
  pub advisories: Vec<LocatedWarning>,
}

impl EvalOutcome {
  pub fn is_ok(&self) -> bool {
    self.value.is_ok() && self.warnings.is_empty() && self.blocking_advisories.is_empty()
  }
}

/// RAII session that serializes access to global compiler/runtime state and restores
/// every mutated registry on drop, guaranteeing zero cross-test state leakage.
pub struct InProcessSession {
  _program_guard: ProgramTestStateGuard,
  prev_strict_types: bool,
  prev_proof_audit: bool,
  prev_project_namespaces: HashSet<String>,
}

impl Default for InProcessSession {
  fn default() -> Self {
    Self::new()
  }
}

impl InProcessSession {
  /// Acquire the global program test lock and snapshot compiler flags for restoration on drop.
  pub fn new() -> Self {
    let program_guard = program::lock_program_test_state();
    let prev_strict_types = runner::preprocess::is_strict_types_enabled();
    let prev_proof_audit = runner::preprocess::default_proof_enabled();
    let prev_project_namespaces = runner::preprocess::project_namespaces();
    let _ = runner::preprocess::take_advisories();
    Self {
      _program_guard: program_guard,
      prev_strict_types,
      prev_proof_audit,
      prev_project_namespaces,
    }
  }

  /// Load `snapshot` merged with the cached `calcit.core` template and run preprocessing checks.
  pub fn check_snapshot(&mut self, snapshot: &Snapshot, options: &CheckOptions) -> Result<CheckOutcome, String> {
    let (outcome, _init_ns, _init_def) = self.prepare_and_check_snapshot(snapshot, options)?;
    Ok(outcome)
  }

  /// Parse a Cirru EDN snapshot string and run preprocessing checks against it.
  pub fn check_snapshot_edn(&mut self, edn_source: &str, options: &CheckOptions) -> Result<CheckOutcome, String> {
    let data = cirru_edn::parse(edn_source).map_err(|e| format!("Failed to parse snapshot EDN: {e}"))?;
    let snapshot = snapshot::load_snapshot_data(&data, "<in-process-test>")?;
    self.check_snapshot(&snapshot, options)
  }

  /// Wrap a Cirru snippet into `app.main` and run preprocessing checks.
  pub fn check_snippet(&mut self, snippet: &str, options: &CheckOptions) -> Result<CheckOutcome, String> {
    let snapshot = snapshot_from_snippet(snippet)?;
    self.check_snapshot(&snapshot, options)
  }

  /// Load `snapshot`, run preprocessing checks, and evaluate its init entry function.
  pub fn eval_snapshot(&mut self, snapshot: &Snapshot, options: &CheckOptions) -> Result<EvalOutcome, String> {
    let (check, init_ns, init_def) = self.prepare_and_check_snapshot(snapshot, options)?;
    if !check.is_ok() {
      let err = check.error.clone().unwrap_or_else(|| {
        let mut all_warnings = check.warnings.clone();
        all_warnings.extend(check.blocking_advisories.clone());
        let first_code = all_warnings.iter().find_map(|w| w.code().map(ToOwned::to_owned));
        let msg = check.all_diagnostics().join("\n");
        CalcitErr {
          kind: CalcitErrKind::Unexpected,
          msg,
          code: first_code,
          warnings: Box::new(all_warnings),
          stack: CallStackList::default(),
          location: None,
          hint: None,
          provenance: Box::default(),
        }
      });
      return Ok(EvalOutcome {
        value: Err(err),
        warnings: check.warnings,
        blocking_advisories: check.blocking_advisories,
        advisories: check.advisories,
      });
    }

    builtins::effects::init_effects_states();
    let value = crate::run_compiled_program(init_ns, init_def, &[]);
    Ok(EvalOutcome {
      value,
      warnings: check.warnings,
      blocking_advisories: check.blocking_advisories,
      advisories: check.advisories,
    })
  }

  /// Wrap a Cirru snippet into `app.main`, check it, and evaluate `app.main/main!`.
  pub fn eval_snippet(&mut self, snippet: &str, options: &CheckOptions) -> Result<EvalOutcome, String> {
    let snapshot = snapshot_from_snippet(snippet)?;
    self.eval_snapshot(&snapshot, options)
  }

  fn prepare_and_check_snapshot(
    &mut self,
    snapshot: &Snapshot,
    options: &CheckOptions,
  ) -> Result<(CheckOutcome, Arc<str>, Arc<str>), String> {
    let mut snap = snapshot.clone();
    if let Some(entry_name) = options.selected_entry.as_deref() {
      snap.select_entry(Some(entry_name))?;
    }

    for (ns, file) in &options.extra_files {
      snap.files.insert(ns.clone(), file.clone());
    }
    let project_namespaces: HashSet<String> = snap.files.keys().cloned().collect();

    for (ns, file) in &options.libraries {
      snap.files.insert(ns.clone(), file.clone());
    }

    runner::preprocess::set_strict_types(options.strict_types);
    runner::preprocess::set_default_proof_audit(options.proof_audit);
    runner::preprocess::set_project_namespaces(&project_namespaces);
    let _ = runner::preprocess::take_advisories();

    let program_data = program::extract_program_data_with_core(&snap, true)?;
    {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("write program code data");
      *prgm = program_data;
    }

    let selected_entry = snap.active_entry()?;
    let (init_ns_str, init_def_str) = util::string::extract_ns_def(&selected_entry.init_fn)?;
    let (reload_ns_str, reload_def_str) = util::string::extract_ns_def(&selected_entry.reload_fn)?;
    let init_ns: Arc<str> = init_ns_str.into();
    let init_def: Arc<str> = init_def_str.into();
    let reload_ns: Arc<str> = reload_ns_str.into();
    let reload_def: Arc<str> = reload_def_str.into();

    program::clear_runtime_caches_for_reload(init_ns.clone(), reload_ns.clone(), true)?;

    let builtin_warnings = RefCell::new(LocatedWarning::default_list());
    runner::preprocess::ensure_ns_def_compiled(
      calcit::CORE_NS,
      calcit::BUILTIN_IMPLS_ENTRY,
      &builtin_warnings,
      &CallStackList::default(),
    )
    .map_err(|err| format!("Failed to compile builtin impls: {err}"))?;

    let warnings = RefCell::new(LocatedWarning::default_list());
    let mut fatal_error: Option<CalcitErr> = None;

    let mut run_user_checks = || {
      if let Err(err) = runner::preprocess::ensure_ns_def_compiled(&init_ns, &init_def, &warnings, &CallStackList::default()) {
        fatal_error = Some(err);
      }

      if fatal_error.is_none()
        && (reload_ns != init_ns || reload_def != init_def)
        && program::has_def_code(&reload_ns, &reload_def)
        && let Err(err) = runner::preprocess::ensure_ns_def_compiled(&reload_ns, &reload_def, &warnings, &CallStackList::default())
      {
        fatal_error = Some(err);
      }

      if fatal_error.is_none() && options.check_all_defs {
        let mut sorted_namespaces: Vec<&String> = project_namespaces.iter().collect();
        sorted_namespaces.sort();
        'all_defs: for ns in sorted_namespaces {
          for def_name in program::list_source_def_names(ns) {
            if let Err(err) = runner::preprocess::ensure_ns_def_compiled(ns, &def_name, &warnings, &CallStackList::default()) {
              fatal_error = Some(err);
              break 'all_defs;
            }
          }
        }
      }
    };
    if options.assertion_proof {
      runner::preprocess::with_assertion_proof(run_user_checks);
    } else {
      run_user_checks();
    }

    let (blocking_advisories, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    let outcome = CheckOutcome {
      warnings: warnings.into_inner(),
      blocking_advisories,
      advisories,
      error: fatal_error,
    };
    Ok((outcome, init_ns, init_def))
  }
}

impl Drop for InProcessSession {
  fn drop(&mut self) {
    let _ = runner::preprocess::take_advisories();
    runner::preprocess::set_strict_types(self.prev_strict_types);
    runner::preprocess::set_default_proof_audit(self.prev_proof_audit);
    runner::preprocess::set_project_namespaces(&self.prev_project_namespaces);
    calcit::clear_type_slots();
  }
}

fn snapshot_from_snippet(snippet: &str) -> Result<Snapshot, String> {
  let mut snapshot = Snapshot::default();
  let file = snapshot::create_file_from_snippet(snippet)?;
  snapshot.files.insert("app.main".to_owned(), file);
  Ok(snapshot)
}

/// Check a Cirru snippet in-process using default [`CheckOptions`].
pub fn check_snippet(snippet: &str) -> Result<CheckOutcome, String> {
  check_snippet_with(snippet, &CheckOptions::default())
}

/// Check a Cirru snippet in-process with custom [`CheckOptions`].
pub fn check_snippet_with(snippet: &str, options: &CheckOptions) -> Result<CheckOutcome, String> {
  let mut session = InProcessSession::new();
  session.check_snippet(snippet, options)
}

/// Check a [`Snapshot`] in-process with custom [`CheckOptions`].
pub fn check_snapshot(snapshot: &Snapshot, options: &CheckOptions) -> Result<CheckOutcome, String> {
  let mut session = InProcessSession::new();
  session.check_snapshot(snapshot, options)
}

/// Parse a Cirru EDN snapshot string and check it in-process with custom [`CheckOptions`].
pub fn check_snapshot_edn(edn_source: &str, options: &CheckOptions) -> Result<CheckOutcome, String> {
  let mut session = InProcessSession::new();
  session.check_snapshot_edn(edn_source, options)
}

/// Check and evaluate a Cirru snippet in-process using default [`CheckOptions`].
pub fn eval_snippet(snippet: &str) -> Result<EvalOutcome, String> {
  eval_snippet_with(snippet, &CheckOptions::default())
}

/// Check and evaluate a Cirru snippet in-process with custom [`CheckOptions`].
pub fn eval_snippet_with(snippet: &str, options: &CheckOptions) -> Result<EvalOutcome, String> {
  let mut session = InProcessSession::new();
  session.eval_snippet(snippet, options)
}

/// Check and evaluate a [`Snapshot`] in-process with custom [`CheckOptions`].
pub fn eval_snapshot(snapshot: &Snapshot, options: &CheckOptions) -> Result<EvalOutcome, String> {
  let mut session = InProcessSession::new();
  session.eval_snapshot(snapshot, options)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::Instant;

  #[test]
  fn check_snippet_accepts_valid_typed_code() {
    let outcome = check_snippet(
      r#"
defn add-one (x)
  hint-fn $ Fn Number (-> Number)
  + x 1

add-one 41
"#,
    )
    .expect("snippet should parse and check");
    assert!(outcome.is_ok(), "unexpected diagnostics: {:?}", outcome.all_diagnostics());
  }

  #[test]
  fn check_snippet_reports_type_mismatch_in_process() {
    let outcome = check_snippet(
      r#"
defn need-number (x)
  hint-fn $ Fn Number (-> Number)
  + x 1

need-number |not-a-number
"#,
    )
    .expect("snippet should parse and check");
    assert!(!outcome.is_ok(), "type mismatch should be rejected");
    assert!(
      outcome.has_diagnostic_code("E_FN_ARG_TYPE_MISMATCH"),
      "expected E_FN_ARG_TYPE_MISMATCH, got: {:?}",
      outcome.all_diagnostics()
    );
  }

  #[test]
  fn eval_snippet_returns_computed_value() {
    let outcome = eval_snippet(
      r#"
defn square (x)
  hint-fn $ Fn Number (-> Number)
  * x x

square 9
"#,
    )
    .expect("snippet should evaluate");
    assert!(outcome.is_ok(), "unexpected eval outcome: {outcome:?}");
    assert_eq!(outcome.value.unwrap(), Calcit::Number(81.0));
  }

  #[test]
  fn check_snapshot_edn_supports_all_defs_and_entry_selection() {
    let edn = r#"
{}
  :package |in-process-demo
  :entries $ {}
    :default $ {} (:init-fn 'app.main/main!) (:reload-fn 'app.main/main!) (:mode :native) (:modules $ [])
    :alt $ {} (:init-fn 'app.main/alt!) (:reload-fn 'app.main/alt!) (:mode :native) (:modules $ [])
  :files $ {}
    'app.main $ %{} 'FileEntry
      :ns $ %{} 'CodeEntry (:doc |) (:code $ quote $ ns app.main) (:examples $ []) (:schema $ quote Dynamic)
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'alt! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alt! () 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'broken-unused $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn broken-unused () (missing-symbol-xyz 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
"#;

    let default_only = check_snapshot_edn(edn, &CheckOptions::new()).expect("default check");
    assert!(
      default_only.is_ok(),
      "unreachable broken-unused should not fail default entry check: {:?}",
      default_only.all_diagnostics()
    );

    let all_defs = check_snapshot_edn(edn, &CheckOptions::new().with_all_defs(true)).expect("all-defs check");
    assert!(!all_defs.is_ok(), "all-defs should catch broken-unused");
    assert!(
      all_defs.has_diagnostic_code("E_UNKNOWN_SYMBOL"),
      "expected E_UNKNOWN_SYMBOL, got: {:?}",
      all_defs.all_diagnostics()
    );

    let alt_eval = {
      let data = cirru_edn::parse(edn).unwrap();
      let snap = snapshot::load_snapshot_data(&data, "<alt>").unwrap();
      eval_snapshot(&snap, &CheckOptions::new().with_entry("alt")).expect("alt eval")
    };
    assert!(alt_eval.is_ok());
    assert_eq!(alt_eval.value.unwrap(), Calcit::Number(2.0));
  }

  #[test]
  fn in_process_runs_are_isolated_across_state_and_panics() {
    // Capture baseline flags before running isolated sessions.
    let baseline_strict = runner::preprocess::is_strict_types_enabled();
    let baseline_proof = runner::preprocess::default_proof_enabled();
    let baseline_ns = runner::preprocess::project_namespaces();

    // Run 1 defines a custom helper and toggles strict_types / proof_audit.
    let first = eval_snippet_with(
      r#"
defn leak-canary ()
  hint-fn $ Fn (-> Number)
  , 99

leak-canary
"#,
      &CheckOptions::new().with_strict_types(false).with_proof_audit(true),
    )
    .expect("first eval");
    assert_eq!(first.value.unwrap(), Calcit::Number(99.0));

    // Flags must be restored immediately after the session drops.
    assert_eq!(runner::preprocess::is_strict_types_enabled(), baseline_strict);
    assert_eq!(runner::preprocess::default_proof_enabled(), baseline_proof);
    assert_eq!(runner::preprocess::project_namespaces(), baseline_ns);
    assert!(!program::has_def_code("app.main", "leak-canary"));

    // Run 2 must not see `leak-canary` from Run 1.
    let second = check_snippet("leak-canary").expect("second check");
    assert!(!second.is_ok(), "definition from prior run must not leak");
    assert!(
      second.has_diagnostic_code("E_UNKNOWN_SYMBOL"),
      "expected E_UNKNOWN_SYMBOL, got: {:?}",
      second.all_diagnostics()
    );

    // Even if a test panics mid-session, RAII drop must restore all global state.
    let panic_result = std::panic::catch_unwind(|| {
      let mut session = InProcessSession::new();
      let _ = session.check_snippet(
        "defn panic-canary () 1\npanic-canary",
        &CheckOptions::new()
          .with_strict_types(!baseline_strict)
          .with_proof_audit(!baseline_proof),
      );
      panic!("simulated test panic");
    });
    assert!(panic_result.is_err());
    assert_eq!(runner::preprocess::is_strict_types_enabled(), baseline_strict);
    assert_eq!(runner::preprocess::default_proof_enabled(), baseline_proof);
    assert_eq!(runner::preprocess::project_namespaces(), baseline_ns);
    assert!(!program::has_def_code("app.main", "panic-canary"));
  }

  #[test]
  fn cached_core_template_checks_repeated_snippets_quickly() {
    // Warm up the LazyLock core snapshot & extracted ProgramCodeData once.
    let warmup = check_snippet("+ 1 2").expect("warmup");
    assert!(warmup.is_ok());

    const ITERATIONS: usize = 12;
    let started = Instant::now();
    for i in 0..ITERATIONS {
      let snippet = format!("+ {i} 1");
      let outcome = check_snippet(&snippet).expect("snippet check");
      assert!(outcome.is_ok(), "iteration {i} failed: {:?}", outcome.all_diagnostics());
    }
    let elapsed = started.elapsed();
    // Each iteration reuses cached core ProgramCodeData instead of spawning a subprocess;
    // even under unoptimized debug builds, 12 checks should finish well within 10s
    // (and in milliseconds under --profile ci).
    assert!(
      elapsed.as_secs() < 10,
      "{ITERATIONS} in-process checks took unexpectedly long: {elapsed:?}"
    );
  }
}
