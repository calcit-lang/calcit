use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

fn documentation_fixture() -> tempfile::TempDir {
  let fixture = tempfile::tempdir().expect("create isolated CLI home");
  let docs = fixture.path().join(".config/calcit/docs");
  std::fs::create_dir_all(&docs).expect("create fixture documentation directory");
  std::fs::write(docs.join("query.md"), "# Query Fn\n\nA local Fn documentation fixture.\n").expect("write fixture documentation");
  fixture
}

fn calcit(fixture_home: &Path) -> Command {
  let mut command = Command::new(env!("CARGO_BIN_EXE_calcit"));
  command.env("HOME", fixture_home).env("NO_COLOR", "1").env("RUST_BACKTRACE", "1");
  command
}

#[cfg(feature = "wasm")]
#[test]
fn wasm_emit_output_is_identical_between_normal_and_verbose_mode() {
  let project = tempfile::tempdir().expect("create isolated WASM project");
  let snapshot = project.path().join("calcit.cirru");
  std::fs::copy("calcit/add.cirru", &snapshot).expect("copy WASM fixture");
  let compile = |verbose: bool, output: &str| {
    let mut command = calcit(project.path());
    command.arg("--tips-level").arg("none");
    if verbose {
      command.arg("--verbose");
    }
    command
      .arg(&snapshot)
      .args(["wasm", "--emit-path"])
      .arg(project.path().join(output));
    let result = command.output().expect("run WASM compiler");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    result
  };
  let _normal = compile(false, "normal");
  let _verbose = compile(true, "verbose");
  assert_eq!(
    std::fs::read(project.path().join("normal/program.wasm")).expect("read normal WASM"),
    std::fs::read(project.path().join("verbose/program.wasm")).expect("read verbose WASM")
  );
}

// Namespace ownership, entry selection and process failures are CLI/loader
// boundaries; the loaded values and assertions still use real Calcit source.
#[test]
fn eval_preserves_explicit_application_namespaces_without_running_their_entries() {
  let project = tempfile::tempdir().expect("create eval project");
  let snapshot = project.path().join("calcit.cirru");
  std::fs::copy("tests/fixtures/def-value-schema.cirru", &snapshot).expect("copy actual app fixture");
  let run_snapshot = |target: &Path, args: &[&str]| {
    calcit(project.path())
      .current_dir(project.path())
      .arg(target)
      .args(args)
      .output()
      .expect("run project command")
  };
  let run = |args: &[&str]| run_snapshot(&snapshot, args);
  let success = |output: &std::process::Output| {
    assert!(
      output.status.success(),
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
  };
  let migrate = |target: &Path, operations: serde_json::Value| {
    let code = operations.to_string();
    let preview = run_snapshot(target, &["edit", "transaction", "--code", &code, "--dry-run", "--format", "json"]);
    success(&preview);
    let report: serde_json::Value = serde_json::from_slice(&preview.stdout).expect("transaction preview");
    success(&run_snapshot(
      target,
      &[
        "edit",
        "transaction",
        "--code",
        &code,
        "--expect-revision",
        report["scoped_revision"].as_str().expect("scoped revision"),
        "--format",
        "json",
      ],
    ));
  };
  let initial_operations = serde_json::json!([
    [
      "edit",
      "def",
      "app.main/main!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn main! () $ raise |eval-must-not-run-project-entry"
    ],
    [
      "edit",
      "def",
      "app.main/reload!",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn reload! () $ raise |eval-must-not-run-project-entry"
    ],
    ["edit", "add-ns", "app.__calcit_eval_0__"],
    [
      "edit",
      "def",
      "app.__calcit_eval_0__/answer",
      "--input-format",
      "cirru",
      "--code",
      "quote $ def answer 7"
    ],
    ["edit", "schema", "app.__calcit_eval_0__/answer", "--code", "quote 'Number"],
    [
      "edit",
      "def",
      "app.main/increment",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn increment (value) $ inc value"
    ],
    ["edit", "schema", "app.main/increment", "--code", "quote $ Fn Number (-> Number)"]
  ]);
  migrate(&snapshot, initial_operations);
  let before = std::fs::read(&snapshot).expect("source before eval");
  let missing = run(&["eval", "+ app.main/answer 0"]);
  assert!(!missing.status.success());
  assert!(String::from_utf8_lossy(&missing.stderr).contains("unknown ns target"));
  for dependency in ["./", "./calcit.cirru", snapshot.to_str().unwrap()] {
    let result = run(&[
      "eval",
      "--dep",
      dependency,
      "assert= 43 $ app.main/increment app.main/answer\nassert= 7 app.__calcit_eval_0__/answer",
    ]);
    success(&result);
    assert!(!String::from_utf8_lossy(&result.stderr).contains("eval-must-not-run-project-entry"));
  }
  success(&run(&[
    "eval",
    "--dep",
    "./",
    "--dep",
    "./calcit.cirru",
    "--dep",
    snapshot.to_str().unwrap(),
    "ns app.snippet\n  :require\n    app.main :refer $ increment answer\n\nassert= 43 $ increment answer",
  ]));
  #[cfg(unix)]
  {
    let directory_alias = project.path().join("same-module");
    std::os::unix::fs::symlink(project.path(), &directory_alias).expect("link the complete module directory");
    let aliased_snapshot = directory_alias.join("calcit.cirru");
    success(&run(&[
      "eval",
      "--dep",
      "./",
      "--dep",
      aliased_snapshot.to_str().unwrap(),
      "assert= 42 app.main/answer",
    ]));

    // A file-only link does not share the module's resource directory.
    let other_root = project.path().join("file-only-alias");
    std::fs::create_dir(&other_root).expect("create distinct module directory");
    let linked_snapshot = other_root.join("calcit.cirru");
    std::os::unix::fs::symlink(&snapshot, &linked_snapshot).expect("link only the Snapshot file");
    let conflict = run(&[
      "eval",
      "--dep",
      "./",
      "--dep",
      linked_snapshot.to_str().unwrap(),
      "+ app.main/answer 0",
    ]);
    assert!(!conflict.status.success(), "a file link must not erase a distinct module directory");
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("namespace `app.$meta` conflicts with existing content"));
  }
  // Explicit application calls still execute, including their errors.
  let raised = run(&["eval", "--dep", "./", "app.main/main!"]);
  assert!(!raised.status.success());
  assert!(String::from_utf8_lossy(&raised.stderr).contains("eval-must-not-run-project-entry"));
  let wrong_type = run(&["eval", "--dep", "./", "app.main/increment |not-a-number"]);
  assert!(!wrong_type.status.success());
  assert!(
    String::from_utf8_lossy(&wrong_type.stderr).contains("[E_FN_ARG_TYPE_MISMATCH]"),
    "{}",
    String::from_utf8_lossy(&wrong_type.stderr)
  );
  assert!(!String::from_utf8_lossy(&wrong_type.stderr).contains("eval-must-not-run-project-entry"));

  let other = project.path().join("other.cirru");
  std::fs::copy(&snapshot, &other).expect("copy conflicting application");
  let conflict = run(&["eval", "--dep", "./", "--dep", other.to_str().unwrap(), "+ app.main/answer 0"]);
  assert!(
    !conflict.status.success(),
    "different Snapshot metadata must not be silently preferred"
  );
  assert!(String::from_utf8_lossy(&conflict.stderr).contains("namespace `app.$meta` conflicts with existing content"));

  // A distinct package avoids the generated app.$meta collision. Use a fixture
  // without JS FFI so only app.main's actual content conflict can reject this.
  let plain_other = project.path().join("plain-other.cirru");
  std::fs::copy("calcit/add.cirru", &plain_other).expect("copy FFI-free conflicting application");
  migrate(
    &plain_other,
    serde_json::json!([
      [
        "edit",
        "def",
        "app.main/answer",
        "--input-format",
        "cirru",
        "--code",
        "quote $ def answer 43"
      ],
      [
        "edit",
        "schema",
        "app.main/answer",
        "--input-format",
        "cirru",
        "--code",
        "quote 'Number"
      ],
      ["config", "set", "package", "other"]
    ]),
  );
  let conflict = run(&["eval", "--dep", "./", "--dep", plain_other.to_str().unwrap(), "+ app.main/answer 0"]);
  assert!(!conflict.status.success());
  assert!(String::from_utf8_lossy(&conflict.stderr).contains("namespace `app.main` conflicts with existing content"));

  assert_eq!(std::fs::read(&snapshot).unwrap(), before, "eval must not mutate application source");
}

#[test]
fn read_commands_exit_successfully_when_stdout_reader_is_closed() {
  let fixture = documentation_fixture();
  for args in [
    vec!["docs", "search", "Fn"],
    vec!["docs", "agents", "--full"],
    vec!["docs", "read", "query.md", "--full"],
    vec!["calcit/test.cirru", "query", "defs", "calcit.core"],
    vec!["calcit/test.cirru", "query", "def", "app.main/main!"],
    vec!["calcit/test.cirru", "query", "def", "app.main/main!", "--format", "edn"],
    vec!["calcit/test.cirru", "query", "def", "app.main/main!", "--format", "json"],
  ] {
    let complete = calcit(fixture.path()).args(&args).output().expect("read complete output");
    assert!(complete.status.success(), "{args:?}: {}", String::from_utf8_lossy(&complete.stderr));
    assert!(
      !complete.stdout.is_empty(),
      "{args:?} must reach stdout before testing a closed pipe"
    );
    // Close the reader before spawning to avoid relying on pipe buffer size
    // or scheduler timing to reproduce EPIPE.
    let (reader, writer) = std::io::pipe().expect("create stdout pipe");
    drop(reader);
    let output = calcit(fixture.path())
      .args(&args)
      .stdout(writer)
      .output()
      .expect("run read command");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stderr}");
    assert!(!stderr.contains("panicked") && !stderr.contains("stack backtrace"), "{stderr}");
  }
}

#[test]
fn documentation_can_be_read_as_a_prefix_without_panicking() {
  let fixture = documentation_fixture();
  let mut child = calcit(fixture.path())
    .args(["docs", "agents", "--full"])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn docs command");
  let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
  let mut first_line = String::new();
  assert!(reader.read_line(&mut first_line).expect("read first line") > 0);
  drop(reader);
  let output = child.wait_with_output().expect("wait for docs command");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(output.status.success(), "{stderr}");
  assert!(!stderr.contains("panicked"), "{stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn non_broken_pipe_stdout_errors_remain_failures() {
  let fixture = documentation_fixture();
  let full = std::fs::OpenOptions::new()
    .write(true)
    .open("/dev/full")
    .expect("open failing stdout sink");
  let output = calcit(fixture.path())
    .args(["docs", "search", "Fn"])
    .stdout(full)
    .output()
    .expect("run with unwritable stdout");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert_eq!(output.status.code(), Some(1), "{stderr}");
  assert!(stderr.contains("failed writing CLI stdout"), "{stderr}");
  assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn deep_non_tail_recursion_reports_a_calcit_error_instead_of_aborting() {
  let fixture = documentation_fixture();
  let output = calcit(fixture.path())
    .arg("tests/fixtures/deep-recursion.cirru")
    .output()
    .expect("run deep recursion fixture");
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);

  // a native stack overflow aborts the process on a signal and prints this marker
  assert!(!stderr.contains("overflowed its stack"), "{stderr}");
  assert!(stderr.contains("native stack budget"), "{stderr}");
  assert!(stdout.contains("shallow 300"), "ordinary recursion must keep working: {stdout}");
  assert!(!output.status.success(), "the deep call must fail");
  assert!(
    output.status.code().is_some(),
    "the process must exit normally, not die from a signal"
  );
}

#[test]
fn recur_outside_tail_position_is_rejected_by_the_check() {
  let fixture = documentation_fixture();
  let run = |init_fn: &str| {
    calcit(fixture.path())
      .arg("tests/fixtures/non-tail-recur.cirru")
      .args(["--init-fn", init_fn, "--check-only"])
      .output()
      .expect("run non-tail recur fixture")
  };

  for target in ["app.main/ok-loop", "app.main/ok-in-match"] {
    let ok = run(target);
    assert!(
      ok.status.success(),
      "{target}: a recur in tail position must keep working: {}{}",
      String::from_utf8_lossy(&ok.stdout),
      String::from_utf8_lossy(&ok.stderr)
    );
  }

  for target in [
    "app.main/bad-in-list",
    "app.main/bad-in-str",
    "app.main/bad-before-tail",
    "app.main/bad-in-match",
    "app.main/bad-alias",
    "app.main/bad-from-macro",
  ] {
    let output = run(target);
    let report = format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{target} must fail the check: {report}");
    assert!(
      report.contains("tail position"),
      "{target} must explain the tail position rule: {report}"
    );
  }
}

const EVAL_DEP_TYPE_SLOT_FIXTURE: &str = r#"
{}
  :package |slotlib
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'slotlib.main/main!) (:mode :native) (:reload-fn 'slotlib.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'slotlib.main/Op
  :files $ {}
    'slotlib.main $ %{} 'FileEntry
      :defs $ {}
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Op (:inc) (:dec)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () $ raise |eval-must-not-run-dependency-entry
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'send! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn send! (op) &unit
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Unit)
        'slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :dispatch-op
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns slotlib.main
"#;

// #2631: `eval --dep` has no project entry, so slot-parameterized definitions
// of a dependency must see the bindings that dependency's entry declares.
#[test]
fn eval_dep_inherits_dependency_entry_type_slots() {
  let project = tempfile::tempdir().expect("create eval project");
  let lib = project.path().join("slotlib");
  std::fs::create_dir(&lib).expect("create dependency directory");
  std::fs::write(lib.join("calcit.cirru"), EVAL_DEP_TYPE_SLOT_FIXTURE).expect("write dependency");
  let run = |args: &[&str]| {
    calcit(project.path())
      .current_dir(project.path())
      .args(args)
      .output()
      .expect("run eval")
  };
  let output_text = |output: &std::process::Output| {
    format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    )
  };

  let accepted = run(&["eval", "--dep", "./slotlib/", "slotlib.main/send! $ slotlib.main/Op :inc"]);
  assert!(accepted.status.success(), "{}", output_text(&accepted));
  assert!(!output_text(&accepted).contains("E_UNBOUND_TYPE_SLOT"));
  assert!(!output_text(&accepted).contains("eval-must-not-run-dependency-entry"));

  // The inherited binding is the dependency's nominal Op, so other values are still rejected.
  let rejected = run(&["eval", "--dep", "./slotlib/", "slotlib.main/send! 42"]);
  assert!(!rejected.status.success(), "{}", output_text(&rejected));
  assert!(
    !output_text(&rejected).contains("E_UNBOUND_TYPE_SLOT"),
    "{}",
    output_text(&rejected)
  );

  // A second dependency binding the same slot elsewhere is ambiguous.
  let other = project.path().join("otherlib");
  std::fs::create_dir(&other).expect("create second dependency directory");
  std::fs::write(
    other.join("calcit.cirru"),
    EVAL_DEP_TYPE_SLOT_FIXTURE
      .replace("slotlib", "otherlib")
      // Keep a single `deftype-slot :dispatch-op` declaration across both modules.
      .replace("deftype-slot :dispatch-op", "deftype-slot :other-op"),
  )
  .expect("write second dependency");
  let conflict = run(&["eval", "--dep", "./slotlib/", "--dep", "./otherlib/", "&unit"]);
  assert!(!conflict.status.success(), "{}", output_text(&conflict));
  assert!(
    output_text(&conflict).contains("type slot `:dispatch-op` is bound to `slotlib.main/Op`"),
    "{}",
    output_text(&conflict)
  );
}

#[test]
fn module_loading_and_platform_api_chatter_are_gated_behind_verbose() {
  let project = tempfile::tempdir().expect("create isolated project");
  let dep_dir = project.path().join("helper");
  std::fs::create_dir(&dep_dir).expect("create helper module directory");
  std::fs::write(
    dep_dir.join("calcit.cirru"),
    r#"
{} (:package |helper)
  :entries $ {}
    :default $ {} (:init-fn 'helper.core/main!) (:mode :native) (:reload-fn 'helper.core/reload!)
  :files $ {}
    'helper.core $ %{} 'FileEntry
      :defs $ {}
        'answer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn answer () 42
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns helper.core
"#,
  )
  .expect("write helper module snapshot");

  let app_snapshot = project.path().join("calcit.cirru");
  std::fs::write(
    &app_snapshot,
    r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/reload!)
      :modules $ [] |./helper/
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (answer)
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            helper.core :refer $ answer
"#,
  )
  .expect("write app snapshot");

  let run = |args: &[&str], env_verbose: Option<&str>| {
    let mut cmd = calcit(project.path());
    cmd.current_dir(project.path()).env_remove("CALCIT_VERBOSE");
    if let Some(value) = env_verbose {
      cmd.env("CALCIT_VERBOSE", value);
    }
    cmd.args(args).output().expect("run calcit")
  };

  // Default mode: program runs cleanly without `loading:` or `registered platform APIs` chatter.
  let default_out = run(&["calcit.cirru"], None);
  let default_stdout = String::from_utf8_lossy(&default_out.stdout);
  let default_stderr = String::from_utf8_lossy(&default_out.stderr);
  assert!(default_out.status.success(), "{default_stderr}");
  assert_eq!(default_stdout.trim(), "42");
  assert!(
    !default_stdout.contains("loading:"),
    "default stdout had loading chatter:\n{default_stdout}"
  );
  assert!(
    !default_stderr.contains("registered platform APIs"),
    "default stderr had platform API chatter:\n{default_stderr}"
  );

  // `--verbose` enables both `loading:` on stdout and `registered platform APIs` on stderr.
  let verbose_out = run(&["--verbose", "calcit.cirru"], None);
  let verbose_stdout = String::from_utf8_lossy(&verbose_out.stdout);
  let verbose_stderr = String::from_utf8_lossy(&verbose_out.stderr);
  assert!(verbose_out.status.success(), "{verbose_stderr}");
  assert!(
    verbose_stdout.contains("loading:"),
    "verbose stdout missing loading line:\n{verbose_stdout}"
  );
  assert!(verbose_stdout.lines().any(|line| line.trim() == "42"), "{verbose_stdout}");
  assert!(
    verbose_stderr.contains("registered platform APIs"),
    "verbose stderr missing platform API line:\n{verbose_stderr}"
  );

  // `CALCIT_VERBOSE=1` enables the same module-loading and platform API diagnostics.
  let env_verbose_out = run(&["calcit.cirru"], Some("1"));
  let env_verbose_stdout = String::from_utf8_lossy(&env_verbose_out.stdout);
  let env_verbose_stderr = String::from_utf8_lossy(&env_verbose_out.stderr);
  assert!(env_verbose_out.status.success(), "{env_verbose_stderr}");
  assert!(
    env_verbose_stdout.contains("loading:"),
    "CALCIT_VERBOSE=1 stdout missing loading line:\n{env_verbose_stdout}"
  );
  assert!(
    env_verbose_stderr.contains("registered platform APIs"),
    "CALCIT_VERBOSE=1 stderr missing platform API line:\n{env_verbose_stderr}"
  );

  // `--quiet` takes precedence over `--verbose` and `CALCIT_VERBOSE=1`.
  let quiet_out = run(&["--quiet", "--verbose", "calcit.cirru"], Some("1"));
  let quiet_stdout = String::from_utf8_lossy(&quiet_out.stdout);
  let quiet_stderr = String::from_utf8_lossy(&quiet_out.stderr);
  assert!(quiet_out.status.success(), "{quiet_stderr}");
  assert_eq!(quiet_stdout.trim(), "42");
  assert_eq!(quiet_stderr, "", "--quiet must suppress all startup/verbose banners");

  // `-v` remains the version flag and does not conflict with `--verbose`.
  let version_out = run(&["-v"], None);
  assert!(version_out.status.success(), "{}", String::from_utf8_lossy(&version_out.stderr));
  let version_stdout = String::from_utf8_lossy(&version_out.stdout);
  assert!(!version_stdout.trim().is_empty(), "-v should print version");
  assert!(!version_stdout.contains("loading:"));
}
