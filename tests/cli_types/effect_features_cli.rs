use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
  fn create(label: &str) -> Self {
    let unique = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("system time after unix epoch")
      .as_nanos();
    let dir = std::env::temp_dir().join(format!(
      "calcit-effect-features-cli-{label}-{}-{nanos}-{unique}",
      std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    Self(dir)
  }

  fn snapshot(&self) -> PathBuf {
    self.0.join("calcit.cirru")
  }
}

impl Drop for TestDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

fn calcit_bin() -> &'static str {
  env!("CARGO_BIN_EXE_calcit")
}

fn run_calcit(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(calcit_bin())
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn parse_json_stdout(output: &Output) -> Value {
  let stdout = String::from_utf8(output.stdout.clone()).expect("stdout should be UTF-8");
  let start = stdout.find('{').unwrap_or_else(|| {
    panic!(
      "expected JSON stdout, got:\n{stdout}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stderr)
    )
  });
  serde_json::from_str(&stdout[start..]).expect("stdout should be valid JSON")
}

fn fixture_snapshot() -> &'static str {
  r#"
{}
  :about "|effect features static strictness CLI fixture"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:modules $ [])
      :feature-policy $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        '*store $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *store 0
          :schema $ quote $ Ref Number
        'run-variadic $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn run-variadic (n & fns)
            each fns $ fn (f) (f)
          :schema $ quote $ Fn Number (& (Fn (-> Unit) (:features :pass))) (-> Unit)
        'poly-hof $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-hof (x cb)
            cond
              (number? x) (cb)
              true &unit
          :schema $ quote $ Fn Dynamic (Fn (-> Unit)) (-> Unit) (:open :reflect)
            :cases
              Fn Number (Fn (-> Unit) (:features :pass)) (-> Unit)
              Fn String (Fn (-> Unit)) (-> Unit)
        'poly-effect $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-effect (x)
            cond
              (number? x) 1
              true 2
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
            :cases
              Fn Number (-> Number)
              Fn String (-> Number) (:features :io)
        'variadic-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn variadic-io ()
            run-variadic 1
              fn () &unit
              fn ()
                fn-type $ Fn (-> Unit) (:features :io)
                println |variadic
          :schema $ quote $ Fn (-> Unit)
        'cases-pass-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn cases-pass-state ()
            poly-hof 1 $ fn ()
              fn-type $ Fn (-> Unit) (:features :state)
              deref *store
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'cases-direct-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn cases-direct-io ()
            poly-effect |hi
          :schema $ quote $ Fn (-> Number)
        'let-joined-each $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn let-joined-each (flag)
            let
                cb $ if flag
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :state)
                    deref *store
                    , &unit
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    println |joined-pass
              poly-hof 1 cb
          :schema $ quote $ Fn Bool (-> Unit)
        'cases-pure-ok $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn cases-pure-ok ()
            poly-hof |ok $ fn () &unit
          :schema $ quote $ Fn (-> Unit)
        'match-mixed-each $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn match-mixed-each (opt)
            each ([] 1) $ match opt
              (:some _) $ fn (n)
                fn-type $ Fn Number (-> Unit) (:features :state)
                deref *store
                , &unit
              (:none) $ fn (n)
                fn-type $ Fn Number (-> Unit) (:features :io)
                println n
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'match-shadowed-ok $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn match-shadowed-ok (opt)
            let
                cb $ fn (n)
                  fn-type $ Fn Number (-> Unit) (:features :io)
                  println n
              each ([] 1) $ match opt
                (:some cb) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option (Fn Number (-> Unit))) (-> Unit)
        'let-joined-call $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn let-joined-call (flag)
            let
                cb $ if flag
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :state)
                    deref *store
                    , &unit
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    println |joined
              if (fn? cb) (cb) &unit
              , &unit
          :schema $ quote $ Fn Bool (-> Unit) (:open :reflect)
        'let-returned-unused $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn let-returned-unused (flag)
            let
                cb $ if flag
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    println |a
                  fn ()
                    fn-type $ Fn (-> Unit) (:features :io)
                    println |b
              , cb
          :schema $ quote $ Fn Bool (-> (Fn (-> Unit) (:features :io)))
        'set-rebind-call $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-rebind-call ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              calcit.js/set! cb $ fn ()
                fn-type $ Fn (-> Unit) (:features :io)
                println |rebound
              if (fn? cb) (cb) &unit
              , &unit
          :schema $ quote $ Fn (-> Unit) (:open :reflect) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#
}

#[test]
fn check_only_reports_variadic_cases_match_and_let_effect_boundaries() {
  let dir = TestDir::create("check-only");
  let snapshot = dir.snapshot();
  fs::write(&snapshot, fixture_snapshot()).expect("write fixture snapshot");

  let output = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !output.status.success(),
    "check-only must fail when effect declarations are missing"
  );
  let report = parse_json_stdout(&output);
  let defs = report["data"]["definitions"]
    .as_array()
    .expect("definitions array in check-only report");

  let mut by_def: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
  for row in defs {
    let def_name = row["definition"].as_str().expect("definition string").to_owned();
    let codes = row["diagnostics"]
      .as_array()
      .expect("diagnostics array")
      .iter()
      .filter_map(|item| item["code"].as_str().map(str::to_owned))
      .collect::<BTreeSet<_>>();
    by_def.insert(def_name, codes);
  }

  assert_eq!(
    by_def.get("demo.main/variadic-io").cloned().unwrap_or_default(),
    BTreeSet::from(["E_IO_FEATURE_REQUIRED".to_owned()])
  );
  assert_eq!(
    by_def.get("demo.main/cases-pass-state").cloned().unwrap_or_default(),
    BTreeSet::from(["E_STATE_FEATURE_REQUIRED".to_owned()])
  );
  assert_eq!(
    by_def.get("demo.main/cases-direct-io").cloned().unwrap_or_default(),
    BTreeSet::from(["E_IO_FEATURE_REQUIRED".to_owned()])
  );
  let match_mixed_codes = by_def.get("demo.main/match-mixed-each").cloned().unwrap_or_default();
  assert!(
    match_mixed_codes.contains("E_STATE_FEATURE_REQUIRED") && match_mixed_codes.contains("E_IO_FEATURE_REQUIRED"),
    "expected :state and :io for match-mixed-each, got {match_mixed_codes:?}"
  );
  let let_joined_codes = by_def.get("demo.main/let-joined-call").cloned().unwrap_or_default();
  assert!(
    let_joined_codes.contains("E_STATE_FEATURE_REQUIRED") && let_joined_codes.contains("E_IO_FEATURE_REQUIRED"),
    "expected :state and :io for let-joined callback, got {let_joined_codes:?}; report: {report}"
  );
  let let_joined_each_codes = by_def.get("demo.main/let-joined-each").cloned().unwrap_or_default();
  assert!(
    let_joined_each_codes.contains("E_STATE_FEATURE_REQUIRED") && let_joined_each_codes.contains("E_IO_FEATURE_REQUIRED"),
    "expected :state and :io for let-joined callback passed to :pass, got {let_joined_each_codes:?}"
  );
  assert_eq!(
    by_def.get("demo.main/set-rebind-call").cloned().unwrap_or_default(),
    BTreeSet::from(["E_IO_FEATURE_REQUIRED".to_owned()])
  );

  for pure_def in [
    "demo.main/cases-pure-ok",
    "demo.main/match-shadowed-ok",
    "demo.main/let-returned-unused",
  ] {
    assert!(
      !by_def.contains_key(pure_def) || by_def[pure_def].is_empty(),
      "{pure_def} should not emit effect diagnostics: {:?}",
      by_def.get(pure_def)
    );
  }
}

#[test]
fn fix_rule_effect_features_v1_fixes_variadic_cases_match_and_let_callbacks() {
  let dir = TestDir::create("fix-rule");
  let snapshot = dir.snapshot();
  fs::write(&snapshot, fixture_snapshot()).expect("write fixture snapshot");

  let preview = run_calcit(&snapshot, &["fix", "--rule", "effect-features-v1", "--format", "json"]);
  assert!(
    preview.status.success(),
    "fix preview failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&preview.stdout),
    String::from_utf8_lossy(&preview.stderr)
  );
  let report = parse_json_stdout(&preview);
  let suggestions = report["data"]["suggestions"].as_array().expect("suggestions array");
  let suggested_defs: BTreeSet<String> = suggestions
    .iter()
    .map(|item| item["definition"].as_str().expect("definition").to_owned())
    .collect();
  assert_eq!(
    suggested_defs,
    BTreeSet::from([
      "demo.main/cases-direct-io".to_owned(),
      "demo.main/cases-pass-state".to_owned(),
      "demo.main/let-joined-call".to_owned(),
      "demo.main/let-joined-each".to_owned(),
      "demo.main/match-mixed-each".to_owned(),
      "demo.main/set-rebind-call".to_owned(),
      "demo.main/variadic-io".to_owned(),
    ])
  );
  let by_suggested: BTreeMap<String, String> = suggestions
    .iter()
    .map(|item| {
      (
        item["definition"].as_str().expect("definition").to_owned(),
        item["replacement"]["value"].to_string(),
      )
    })
    .collect();
  assert!(by_suggested["demo.main/cases-direct-io"].contains(":io"));
  assert!(by_suggested["demo.main/cases-pass-state"].contains(":state"));
  assert!(by_suggested["demo.main/variadic-io"].contains(":io"));
  assert!(by_suggested["demo.main/set-rebind-call"].contains(":io"));
  assert!(by_suggested["demo.main/let-joined-each"].contains(":state") && by_suggested["demo.main/let-joined-each"].contains(":io"));
  assert!(by_suggested["demo.main/match-mixed-each"].contains(":state") && by_suggested["demo.main/match-mixed-each"].contains(":io"));
  assert!(by_suggested["demo.main/let-joined-call"].contains(":state") && by_suggested["demo.main/let-joined-call"].contains(":io"));
  assert_eq!(report["data"]["validation"]["status"], "passed");

  let revision = report["revision"].as_str().expect("revision string");
  let apply = run_calcit(
    &snapshot,
    &[
      "fix",
      "--rule",
      "effect-features-v1",
      "--format",
      "json",
      "--apply",
      "--allow-no-vcs",
      "--expect-revision",
      revision,
    ],
  );
  assert!(
    apply.status.success(),
    "fix apply failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&apply.stdout),
    String::from_utf8_lossy(&apply.stderr)
  );
  assert!(
    !suggested_defs.contains("demo.main/poly-effect"),
    "poly-effect outer schema must remain untouched"
  );

  let recheck = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  let recheck_report = parse_json_stdout(&recheck);
  let recheck_defs = recheck_report["data"]["definitions"]
    .as_array()
    .expect("definitions array in recheck");
  for row in recheck_defs {
    let def_name = row["definition"].as_str().unwrap_or_default();
    let effect_codes: Vec<&str> = row["diagnostics"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|item| item["code"].as_str())
      .filter(|code| code.contains("FEATURE_REQUIRED"))
      .collect();
    assert!(
      effect_codes.is_empty(),
      "unexpected effect diagnostics on {def_name} after fix: {effect_codes:?}"
    );
  }
}

#[test]
fn hof_callback_effect_mismatch_reports_missing_effects_and_fix_hints() {
  let dir = TestDir::create("hof-callback-effect-mismatch");
  let snapshot = dir.snapshot();
  let source = r#"
{}
  :about "|HOF callback effect mismatch diagnostic fixture"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:modules $ [])
      :feature-policy $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        '*store $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *store 0
          :schema $ quote $ Ref Number
        'apply-op $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn apply-op (n cb)
            cb n
          :schema $ quote $ Fn Number (Fn Number (-> Unit)) (-> Unit)
        'dispatch! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn dispatch! (n)
            reset! *store n
            println n
          :schema $ quote $ Fn Number (-> Unit) (:features :state :io)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! ()
            apply-op 1 dispatch!
          :schema $ quote $ Fn (-> Unit) (:features :state :io)
      :ns $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote $ ns demo.main
        :schema $ quote $ {}
"#;
  fs::write(&snapshot, source).expect("write snapshot");

  let json_output = run_calcit(&snapshot, &["--check-only", "--all-defs", "--format", "json"]);
  assert!(
    !json_output.status.success(),
    "expected --check-only to fail on HOF callback effect mismatch"
  );
  let report = parse_json_stdout(&json_output);
  let definitions = report["data"]["definitions"].as_array().expect("definitions array");
  let mismatch = definitions
    .iter()
    .flat_map(|row| row["diagnostics"].as_array().into_iter().flatten())
    .find(|diag| diag["code"] == "E_FN_ARG_TYPE_MISMATCH")
    .unwrap_or_else(|| panic!("expected E_FN_ARG_TYPE_MISMATCH diagnostic, got: {report}"));
  let message = mismatch["message"].as_str().expect("diagnostic message");
  assert!(
    message.contains(":state") && message.contains(":io"),
    "message should explicitly name missing effects :state and :io: {message}"
  );
  let hint = mismatch["hint"].as_str().expect("diagnostic hint");
  assert!(
    hint.contains("(:features :state :io)"),
    "hint should suggest concrete (:features :state :io): {hint}"
  );
  assert!(hint.contains("(:features :pass)"), "hint should suggest (:features :pass): {hint}");
  assert!(
    hint.contains("apply-op") && hint.contains("arg 2"),
    "hint should name callee parameter position: {hint}"
  );

  let human_output = run_calcit(&snapshot, &["--check-only"]);
  assert!(!human_output.status.success());
  let human_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&human_output.stdout),
    String::from_utf8_lossy(&human_output.stderr)
  );
  assert!(human_combined.contains("E_FN_ARG_TYPE_MISMATCH"), "{human_combined}");
  assert!(human_combined.contains("(:features :state :io)"), "{human_combined}");
  assert!(human_combined.contains("(:features :pass)"), "{human_combined}");
}
