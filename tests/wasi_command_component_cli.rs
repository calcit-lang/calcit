#![cfg(feature = "wasm")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use wasmtime::component::Component;
use wasmtime::{Config, Engine};

fn calcit(args: &[&str], output: &Path) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .args(["--emit-path"])
    .arg(output)
    .output()
    .expect("run Calcit command")
}

#[test]
fn calcit_stdio_entry_emits_runnable_wasi_03_command_component() {
  let first = tempfile::tempdir().expect("first output directory");
  let second = tempfile::tempdir().expect("second output directory");
  let check = calcit(
    &[
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    first.path(),
  );
  assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
  assert!(!first.path().join("program.wasm").exists(), "check-only must not write output");
  for output in [first.path(), second.path()] {
    let result = calcit(&["tests/fixtures/wasi-command-03.cirru", "wasi", "--boundary", "component"], output);
    assert!(
      result.status.success(),
      "Calcit command failed: {}",
      String::from_utf8_lossy(&result.stderr)
    );
  }
  let first_wasm = fs::read(first.path().join("program.wasm")).expect("first Component");
  let second_wasm = fs::read(second.path().join("program.wasm")).expect("second Component");
  assert_eq!(first_wasm, second_wasm, "command generation must be deterministic");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let component = Component::new(&engine, &first_wasm).expect("valid command Component");
  assert_eq!(
    component
      .component_type()
      .imports(&engine)
      .map(|(name, _)| name)
      .collect::<Vec<_>>(),
    vec!["wasi:cli/types@0.3.1", "wasi:cli/stdout@0.3.1", "wasi:cli/stderr@0.3.1",]
  );
  assert!(
    component
      .component_type()
      .exports(&engine)
      .any(|(name, _)| name == "wasi:cli/run@0.3.1")
  );

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let result = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(first.path().join("program.wasm"))
      .output()
      .expect("run WASI 0.3 command");
    assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout, "你好 42\ndone\n".as_bytes());
    assert_eq!(result.stderr, "错误\n".as_bytes());
  }
}

#[test]
#[cfg(unix)]
fn calcit_fs_path_read_text_runs_with_real_wasi_03_preopen() {
  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let host = tempfile::tempdir().expect("preopen directory");
  fs::write(host.path().join("valid.txt"), "你好").expect("valid UTF-8 file");
  fs::write(host.path().join("invalid.txt"), [0xff, 0xfe]).expect("invalid UTF-8 file");
  fs::write(host.path().join("oversized.txt"), vec![b'x'; 4 * 1024 * 1024 + 1]).expect("oversized file");
  fs::write(host.path().join("limit.txt"), vec![b'a'; 4 * 1024 * 1024]).expect("boundary-size input");
  fs::write(host.path().join("written.txt"), "stale content").expect("preexisting output file");
  fs::write(host.path().join("oversized-output.txt"), "sentinel").expect("preexisting oversized target");
  let binary_input = [0, 0xff, 0x80, 0x41];
  fs::write(host.path().join("binary-in"), binary_input).unwrap();
  fs::write(host.path().join("empty-in"), []).unwrap();
  fs::write(host.path().join("empty-out"), b"stale").unwrap();
  let listing = host.path().join("listing");
  fs::create_dir(&listing).expect("listing directory");
  fs::write(listing.join("子.txt"), "child").expect("utf8 child file");
  fs::write(listing.join("a.txt"), "alpha").expect("ascii child file");
  let outside = tempfile::tempdir().expect("outside directory");
  fs::write(outside.path().join("secret.txt"), "not authorized").expect("outside file");
  std::os::unix::fs::symlink(outside.path(), host.path().join("escape")).expect("escape symlink");
  let output = tempfile::tempdir().expect("Component output directory");
  let compiled = calcit(
    &[
      "--init-fn",
      "app.main/main-file!",
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--boundary",
      "component",
    ],
    output.path(),
  );
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let bytes = fs::read(output.path().join("program.wasm")).expect("file-reading Component");
  let component = Component::new(&engine, &bytes).expect("pinned filesystem imports");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:filesystem/preopens@0.3.1"));
  assert!(imports.contains(&"wasi:filesystem/types@0.3.1"));

  let result = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
    ])
    .arg(format!("{}::/workspace", host.path().display()))
    .arg(output.path().join("program.wasm"))
    .output()
    .expect("run file-reading Component");
  assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
  assert_eq!(fs::read_to_string(host.path().join("written.txt")).expect("written file"), "你好");
  assert_eq!(
    fs::read(host.path().join("limit-output.txt")).expect("boundary-size output"),
    vec![b'a'; 4 * 1024 * 1024]
  );
  assert_eq!(
    fs::read_to_string(host.path().join("oversized-output.txt")).expect("unchanged oversized target"),
    "sentinel"
  );
  assert!(!outside.path().join("denied.txt").exists(), "preopen escape must not write outside");

  assert_eq!(fs::read(host.path().join("binary-out")).unwrap(), binary_input);
  assert!(fs::read(host.path().join("empty-out")).unwrap().is_empty());
  assert!(!outside.path().join("denied.bin").exists());

  for (entry, marker) in [
    ("app.main/main-read-loop!", "Read-loop-ok"),
    ("app.main/main-growth-loop!", "Growth-ok"),
    ("app.main/main-capabilities!", "Capabilities-ok"),
  ] {
    let output = tempfile::tempdir().expect("loop Component output directory");
    let compiled = calcit(
      &[
        "--init-fn",
        entry,
        "tests/fixtures/wasi-command-03.cirru",
        "wasi",
        "--boundary",
        "component",
      ],
      output.path(),
    );
    assert!(compiled.status.success(), "{entry}: {}", String::from_utf8_lossy(&compiled.stderr));
    let result = Command::new(&cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-async-stackful=y",
        "-W",
        "component-model-more-async-builtins=y",
        "--dir",
      ])
      .arg(format!("{}::/workspace", host.path().display()))
      .arg(output.path().join("program.wasm"))
      .output()
      .expect("run loop Component");
    assert_eq!(
      result.status.code(),
      Some(0),
      "{entry}: {}",
      String::from_utf8_lossy(&result.stderr)
    );
    assert!(
      String::from_utf8_lossy(&result.stdout).contains(marker),
      "{entry}: expected {marker}"
    );
  }

  let overflow = tempfile::tempdir().expect("oversized write output");
  let compiled = calcit(
    &[
      "--init-fn",
      "app.main/main-overflow!",
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--boundary",
      "component",
    ],
    overflow.path(),
  );
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  let rejected = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
    ])
    .arg(format!("{}::/workspace", host.path().display()))
    .arg(overflow.path().join("program.wasm"))
    .output()
    .expect("run oversized-write Component");
  assert_eq!(rejected.status.code(), Some(0), "{}", String::from_utf8_lossy(&rejected.stderr));
  assert_eq!(
    fs::read_to_string(host.path().join("oversized-output.txt")).expect("unchanged oversized target"),
    "sentinel"
  );
}

#[test]
fn manifest_result_branches_retain_nominal_payload_type() {
  let result = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args([
      "examples/wasi-command/calcit.cirru",
      "query",
      "type-at",
      "app.main/transform-manifest",
      "--path",
      "@3",
      "--format",
      "json",
    ])
    .output()
    .expect("query Manifest type evidence");
  assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
  let report: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON type-at envelope");
  assert_eq!(report["data"]["inferred_type"], "calcit.core/Result app.main/Manifest String");
  assert_eq!(report["data"]["confidence"], "exact");
  assert_eq!(report["data"]["dynamic_intent"], serde_json::Value::Null);
}

#[test]
fn direct_get_env_call_retains_source_type_evidence() {
  for (snapshot, target, path) in [
    ("calcit/test-wasi-command.cirru", "app.main/main!", "@6.2.0"),
    ("examples/wasi-command/calcit.cirru", "app.main/main!", "@3.2.3.1.2.1.0"),
  ] {
    let result = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .args([snapshot, "query", "type-at", target, "--path", path, "--format", "json"])
      .output()
      .expect("query direct get-env type evidence");
    assert!(result.status.success(), "{}: {}", snapshot, String::from_utf8_lossy(&result.stderr));
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON type-at envelope");
    assert_eq!(report["data"]["inferred_type"], "calcit.core/Option String", "{snapshot}: {report}");
    assert_eq!(report["data"]["confidence"], "exact", "{snapshot}: {report}");
    assert_eq!(report["data"]["dynamic_intent"], serde_json::Value::Null);
  }
}

#[test]
fn effectful_result_method_keeps_nominal_callback_and_static_lowering() {
  let result = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args([
      "examples/wasi-command/calcit.cirru",
      "query",
      "type-at",
      "app.main/method-eval-main!",
      "--path",
      "@3.1.0.1",
      "--format",
      "json",
    ])
    .output()
    .expect("query effectful Result method evidence");
  assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
  let report: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON type-at envelope");
  assert_eq!(report["data"]["inferred_type"], "calcit.core/Result String String");
  assert_eq!(report["data"]["confidence"], "exact");
  assert_eq!(report["data"]["lowering"]["kind"], "static-method-call");
  assert_eq!(report["data"]["bindings"][0]["type"], "app.main/Manifest");
}

#[test]
fn manifest_result_payload_mismatch_fails_strict_preprocessing() {
  let fixture = tempfile::tempdir().expect("temporary Snapshot directory");
  let snapshot = fixture.path().join("calcit.cirru");
  fs::copy("examples/wasi-command/calcit.cirru", &snapshot).expect("copy business Snapshot");
  let edit = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .arg(&snapshot)
    .args([
      "tree",
      "replace",
      "app.main/transform-manifest",
      "--path",
      "@3.2.3",
      "--code",
      "quote $ Result :ok |wrong-payload",
    ])
    .output()
    .expect("edit temporary Snapshot through Calcit CLI");
  assert!(edit.status.success(), "{}", String::from_utf8_lossy(&edit.stderr));
  let check = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["--init-fn", "app.main/manifest-main!"])
    .arg(&snapshot)
    .arg("--check-only")
    .output()
    .expect("check mismatched Result payload");
  assert!(
    !check.status.success(),
    "a String payload must not satisfy Result<Manifest, String>"
  );
  let diagnostic = String::from_utf8_lossy(&check.stderr);
  assert!(
    diagnostic.contains("E_FN_RETURN_TYPE_MISMATCH") && diagnostic.contains("Manifest") && diagnostic.contains(":string"),
    "{diagnostic}"
  );
}

#[test]
fn command_without_reachable_file_effect_omits_filesystem_imports() {
  let output = tempfile::tempdir().expect("output directory");
  let compiled = calcit(
    &[
      "--init-fn",
      "app.main/reload!",
      "examples/wasi-command/calcit.cirru",
      "wasi",
      "--boundary",
      "component",
    ],
    output.path(),
  );
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let bytes = fs::read(output.path().join("program.wasm")).expect("command Component");
  let component = Component::new(&engine, &bytes).expect("valid command Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(!imports.contains(&"wasi:filesystem/preopens@0.3.1"));
  assert!(!imports.contains(&"wasi:filesystem/types@0.3.1"));

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let result = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(output.path().join("program.wasm"))
      .output()
      .expect("run WASI 0.3 command without filesystem imports");
    assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout, b"Reloaded\n");
  }
}

#[test]
fn quit_exits_with_the_requested_wasi_03_status_code() {
  let output = tempfile::tempdir().expect("output directory");
  let fixture = "tests/fixtures/wasi-command-03-exit.cirru";
  let check = calcit(&[fixture, "wasi", "--boundary", "component", "--check-only"], output.path());
  assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
  assert!(!output.path().join("program.wasm").exists());

  let compiled = calcit(&[fixture, "wasi", "--boundary", "component"], output.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let wasm = fs::read(output.path().join("program.wasm")).expect("command Component");
  let component = Component::new(&engine, &wasm).expect("valid command Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:cli/exit@0.3.1"), "imports: {imports:?}");
  assert!(!imports.contains(&"wasi:cli/environment@0.3.1"), "imports: {imports:?}");

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let result = Command::new(cli)
      .args(["run", "-S", "p3"])
      .arg(output.path().join("program.wasm"))
      .output()
      .expect("run WASI 0.3 command with explicit exit");
    assert_eq!(result.status.code(), Some(7), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(result.stdout.is_empty());
    assert!(result.stderr.is_empty());
  }
}

#[test]
fn quit_rejects_out_of_range_status_instead_of_wrapping_it() {
  let output = tempfile::tempdir().expect("output directory");
  let fixture = "tests/fixtures/wasi-command-03-exit-invalid.cirru";
  let compiled = calcit(&[fixture, "wasi", "--boundary", "component"], output.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let result = Command::new(cli)
      .args(["run", "-S", "p3"])
      .arg(output.path().join("program.wasm"))
      .output()
      .expect("run WASI 0.3 command with invalid exit code");
    assert!(!result.status.success(), "out-of-range exit status must fail");
    assert_ne!(result.status.code(), Some(0), "exit code must not wrap to success");
    assert!(
      String::from_utf8_lossy(&result.stderr).contains("wasm trap"),
      "{}",
      String::from_utf8_lossy(&result.stderr)
    );
  }
}

#[test]
fn command_arguments_preserve_order_and_utf8_content() {
  let output = tempfile::tempdir().expect("output directory");
  let fixture = "tests/fixtures/wasi-command-03-get-args.cirru";
  let check = calcit(&[fixture, "wasi", "--boundary", "component", "--check-only"], output.path());
  assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
  assert!(!output.path().join("program.wasm").exists());

  let compiled = calcit(&[fixture, "wasi", "--boundary", "component"], output.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let wasm = fs::read(output.path().join("program.wasm")).expect("command Component");
  let component = Component::new(&engine, &wasm).expect("valid command Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:cli/environment@0.3.1"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:cli/exit@0.3.1"), "imports: {imports:?}");

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    for (argument, expected_status) in [("你好", 7), ("beta", 8)] {
      let result = Command::new(&cli)
        .args(["run", "-S", "p3"])
        .arg(output.path().join("program.wasm"))
        .arg(argument)
        .output()
        .expect("run WASI 0.3 command with arguments");
      assert_eq!(
        result.status.code(),
        Some(expected_status),
        "argument {argument:?}: {}",
        String::from_utf8_lossy(&result.stderr)
      );
      assert!(result.stdout.is_empty());
      assert!(result.stderr.is_empty());
    }
  }
}

#[test]
fn component_file_capabilities_check_only_without_writing_an_artifact() {
  let output = tempfile::tempdir().expect("output directory");
  let supported = calcit(
    &[
      "examples/wasi-command/calcit.cirru",
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    output.path(),
  );
  assert!(supported.status.success(), "{}", String::from_utf8_lossy(&supported.stderr));
  assert!(!output.path().join("program.wasm").exists());

  let dynamic_valid = calcit(
    &[
      "--init-fn",
      "app.main/main-unknown-alias!",
      "tests/fixtures/wasi-command-03.cirru",
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    output.path(),
  );
  assert!(
    dynamic_valid.status.success(),
    "app.main/main-unknown-alias!: {}",
    String::from_utf8_lossy(&dynamic_valid.stderr)
  );
  assert!(!output.path().join("program.wasm").exists());

  for (entry, diagnostic) in [
    ("app.main/main-unsupported!", "E_WASI_COMMAND_DEPENDENCY"),
    ("app.main/main-unsupported-alias!", "E_WASI_COMMAND_DEPENDENCY"),
    ("app.main/main-dynamic-unsupported!", "E_WASI_COMMAND_DEPENDENCY"),
  ] {
    let checked = calcit(
      &["--init-fn", entry, "tests/fixtures/wasi-command-03.cirru", "--check-only"],
      output.path(),
    );
    assert!(checked.status.success(), "{entry}: {}", String::from_utf8_lossy(&checked.stderr));
    let unsupported = calcit(
      &[
        "--init-fn",
        entry,
        "tests/fixtures/wasi-command-03.cirru",
        "wasi",
        "--boundary",
        "component",
        "--check-only",
      ],
      output.path(),
    );
    assert!(
      !unsupported.status.success(),
      "{entry}: unsupported capability or unknown callee must fail"
    );
    assert!(
      String::from_utf8_lossy(&unsupported.stderr).contains(diagnostic),
      "{entry}: {}",
      String::from_utf8_lossy(&unsupported.stderr)
    );
    assert!(!output.path().join("program.wasm").exists());
  }
}

#[test]
fn directory_compatibility_supports_recursive_walk_and_runtime_guards_on_wasi() {
  let directory = tempfile::tempdir().expect("temporary directory");
  let snapshot = directory.path().join("directory.cirru");
  fs::copy("calcit/add.cirru", &snapshot).expect("copy minimal snapshot");
  let snapshot_name = snapshot.to_str().expect("UTF-8 snapshot path");
  let edit = |code: &str| {
    let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .args([
        "--tips-level",
        "none",
        snapshot_name,
        "edit",
        "def",
        "app.main/main!",
        "--overwrite",
        "--input-format",
        "cirru",
        "--code",
        code,
      ])
      .output()
      .expect("edit test definition");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  };
  edit(
    "quote $ defn main! () (do (assert= (Result :ok ([] |tests/fixtures/read-dir/child.txt)) (try-read-dir |tests/fixtures/read-dir (Some true))) (println |try-read-dir-walk-ok))",
  );
  let schema = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args([
      "--tips-level",
      "none",
      snapshot_name,
      "edit",
      "schema",
      "app.main/main!",
      "--input-format",
      "cirru",
      "--code",
      "quote $ Fn (-> Unit) (:features :io)",
    ])
    .output()
    .expect("edit test schema");
  assert!(schema.status.success(), "{}", String::from_utf8_lossy(&schema.stderr));
  let emitted = calcit(&[snapshot_name, "wasi", "--boundary", "component"], directory.path());
  assert!(emitted.status.success(), "{}", String::from_utf8_lossy(&emitted.stderr));
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let run = || {
      Command::new(&cli)
        .args([
          "run",
          "-S",
          "p3",
          "-W",
          "component-model-async-stackful=y",
          "-W",
          "component-model-more-async-builtins=y",
          "--dir",
          "tests/fixtures::tests/fixtures",
        ])
        .arg(directory.path().join("program.wasm"))
        .output()
        .expect("run directory compatibility command")
    };
    let emit = || {
      let output = calcit(&[snapshot_name, "wasi", "--boundary", "component"], directory.path());
      assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    let result = run();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(String::from_utf8_lossy(&result.stdout).contains("try-read-dir-walk-ok"));

    for code in [
      "quote $ defn main! () (do (&fs-read-dir (do (raise |first-prototype) Result) FsPath |tests/fixtures/read-dir |error false) (println |unexpected-success))",
      "quote $ defn main! () (do (&fs-read-dir Result (do (raise |second-prototype) FsPath) |tests/fixtures/read-dir/does-not-exist |error false) (println |unexpected-success))",
    ] {
      edit(code);
      emit();
      let result = run();
      assert!(!result.status.success(), "a failing prototype expression must trap");
      assert!(!String::from_utf8_lossy(&result.stdout).contains("unexpected-success"));
    }

    edit("quote $ defn main! () (do (&fs-read-dir Result (do (println |type-evaluated) FsPath) |tests/fixtures |error false) &unit)");
    emit();
    let result = run();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout).matches("type-evaluated").count(), 1);

    edit(
      "quote $ defn main! () (do (assert= (Result :ok ([] (fs:path |tests/fixtures/read-dir/child.txt))) (.walk-dir (fs:path |tests/fixtures/read-dir))) (println |walk-dir-ok))",
    );
    emit();
    let result = run();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(String::from_utf8_lossy(&result.stdout).contains("walk-dir-ok"));
  }

  edit("quote $ defn main! () (do (.walk-dir (fs:path |tests/fixtures/read-dir)) &unit)");
  let core_rejected = calcit(&[snapshot_name, "wasm", "--check-only"], directory.path());
  assert!(!core_rejected.status.success(), "core WASM target must still reject .walk-dir");
  assert!(String::from_utf8_lossy(&core_rejected.stderr).contains("E_WASM_CAPABILITY"));
}

#[test]
fn command_environment_preserves_option_and_utf8_content() {
  let output = tempfile::tempdir().expect("output directory");
  let fixture = "tests/fixtures/wasi-command-03-get-env.cirru";
  let check = calcit(&[fixture, "wasi", "--boundary", "component", "--check-only"], output.path());
  assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
  assert!(!output.path().join("program.wasm").exists());

  let compiled = calcit(&[fixture, "wasi", "--boundary", "component"], output.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let wasm = fs::read(output.path().join("program.wasm")).expect("command Component");
  let component = Component::new(&engine, &wasm).expect("valid command Component");
  let component_type = component.component_type();
  let imports = component_type.imports(&engine).map(|(name, _)| name).collect::<Vec<_>>();
  assert!(imports.contains(&"wasi:cli/environment@0.3.1"), "imports: {imports:?}");
  assert!(imports.contains(&"wasi:cli/exit@0.3.1"), "imports: {imports:?}");

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    for (value, expected_status) in [(Some("你好"), 7), (Some("other"), 9), (Some(""), 9), (None, 8)] {
      let mut command = Command::new(&cli);
      command.args(["run", "-S", "p3"]);
      if let Some(value) = value {
        command.arg("--env").arg(format!("CALCIT_TEST={value}"));
      }
      let result = command
        .arg(output.path().join("program.wasm"))
        .output()
        .expect("run WASI 0.3 command with environment");
      assert_eq!(
        result.status.code(),
        Some(expected_status),
        "environment {value:?}: {}",
        String::from_utf8_lossy(&result.stderr)
      );
    }
  }
}

#[test]
fn generic_component_exports_do_not_silently_disappear() {
  let output = tempfile::tempdir().expect("output directory");
  let result = calcit(
    &[
      "tests/fixtures/component-wasm-async-export.cirru",
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    output.path(),
  );
  assert!(!result.status.success());
  assert!(
    String::from_utf8_lossy(&result.stderr).contains("E_WASI_COMMAND_EXPORT"),
    "{}",
    String::from_utf8_lossy(&result.stderr)
  );
  assert!(!output.path().join("program.wasm").exists());
}

#[test]
fn wasi_and_wasm_retire_try_with_structured_diagnostic() {
  let directory = tempfile::tempdir().expect("temp directory");
  let output = directory.path().join("emit");
  fs::create_dir_all(&output).expect("emit directory");

  let edit = |snapshot: &Path, target: &str, code: &str, schema: &str| {
    let mut def_cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    def_cmd.env("NO_COLOR", "1").args([
      "--tips-level",
      "none",
      snapshot.to_str().expect("utf8 snapshot"),
      "edit",
      "def",
      target,
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      code,
    ]);
    let def_res = def_cmd.output().expect("edit def");
    assert!(def_res.status.success(), "{}", String::from_utf8_lossy(&def_res.stderr));

    let mut schema_cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    schema_cmd.env("NO_COLOR", "1").args([
      "--tips-level",
      "none",
      snapshot.to_str().expect("utf8 snapshot"),
      "edit",
      "schema",
      target,
      "--input-format",
      "cirru",
      "--code",
      schema,
    ]);
    let schema_res = schema_cmd.output().expect("edit schema");
    assert!(schema_res.status.success(), "{}", String::from_utf8_lossy(&schema_res.stderr));
  };

  let direct_wasi = directory.path().join("direct-wasi.cirru");
  fs::copy("tests/fixtures/wasi-command-03.cirru", &direct_wasi).expect("copy wasi fixture");
  edit(
    &direct_wasi,
    "app.main/main!",
    "quote $ defn main! () (try (raise |boom) (fn (_err) &unit))",
    "quote $ Fn (-> Unit) (:features :io)",
  );
  let wasi_direct_out = calcit(
    &[
      direct_wasi.to_str().expect("utf8 path"),
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    &output,
  );
  assert!(!wasi_direct_out.status.success(), "WASI must reject direct `try`");
  let wasi_direct_stderr = String::from_utf8_lossy(&wasi_direct_out.stderr);
  assert!(wasi_direct_stderr.contains("E_WASM_UNSUPPORTED_TRY"), "{wasi_direct_stderr}");
  assert!(wasi_direct_stderr.contains("Result"), "{wasi_direct_stderr}");
  assert!(!output.join("program.wasm").exists());

  let helper_wasi = directory.path().join("helper-wasi.cirru");
  fs::copy("tests/fixtures/wasi-command-03.cirru", &helper_wasi).expect("copy wasi fixture");
  for extra_args in [
    vec!["edit", "add-ns", "app.dep"],
    vec![
      "edit",
      "add-import",
      "app.main",
      "--input-format",
      "cirru",
      "--code",
      "quote $ app.dep :refer $ legacy-recover",
    ],
  ] {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    cmd
      .env("NO_COLOR", "1")
      .args(["--tips-level", "none", helper_wasi.to_str().expect("utf8 snapshot")])
      .args(&extra_args);
    let res = cmd.output().expect("setup dep namespace");
    assert!(res.status.success(), "{}", String::from_utf8_lossy(&res.stderr));
  }
  edit(
    &helper_wasi,
    "app.dep/legacy-recover",
    "quote $ defn legacy-recover () (try (raise |boom) (fn (err) (Result :err err)))",
    "quote $ Fn (-> (Result Unit String))",
  );
  edit(
    &helper_wasi,
    "app.main/main!",
    "quote $ defn main! () (let ((_ignored (legacy-recover))) &unit)",
    "quote $ Fn (-> Unit) (:features :io)",
  );
  let wasi_helper_out = calcit(
    &[
      helper_wasi.to_str().expect("utf8 path"),
      "wasi",
      "--boundary",
      "component",
      "--check-only",
    ],
    &output,
  );
  assert!(!wasi_helper_out.status.success(), "WASI must reject reachable `try` helper");
  let wasi_helper_stderr = String::from_utf8_lossy(&wasi_helper_out.stderr);
  assert!(wasi_helper_stderr.contains("E_WASI_COMMAND_DEPENDENCY"), "{wasi_helper_stderr}");
  assert!(wasi_helper_stderr.contains("E_WASM_UNSUPPORTED_TRY"), "{wasi_helper_stderr}");
  assert!(!output.join("program.wasm").exists());

  let core_wasm = directory.path().join("core-wasm.cirru");
  fs::copy("calcit/add.cirru", &core_wasm).expect("copy minimal fixture");
  edit(
    &core_wasm,
    "app.main/main!",
    "quote $ defn main! () (try (raise |boom) (fn (_err) 1))",
    "quote $ Fn (-> Number)",
  );
  let wasm_out = calcit(&[core_wasm.to_str().expect("utf8 path"), "wasm"], &output);
  assert!(!wasm_out.status.success(), "core WASM must reject `try`");
  let wasm_stderr = String::from_utf8_lossy(&wasm_out.stderr);
  assert!(wasm_stderr.contains("E_WASM_UNSUPPORTED_TRY"), "{wasm_stderr}");
  assert!(wasm_stderr.contains("Result"), "{wasm_stderr}");
  assert!(!output.join("program.wasm").exists());
}

#[test]
fn wasi_command_selective_linking_prunes_unused_number_format_and_preserves_float_println() {
  const NUMBER_TABLE_BASE: i32 = 8192;

  fn component_core_data_offsets(bytes: &[u8]) -> Vec<i32> {
    let mut offsets = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
      if let Ok(wasmparser::Payload::ModuleSection { unchecked_range, .. }) = payload {
        let core = &bytes[unchecked_range.start as usize..unchecked_range.end as usize];
        for inner in wasmparser::Parser::new(0).parse_all(core) {
          if let Ok(wasmparser::Payload::DataSection(section)) = inner {
            for segment in section {
              if let wasmparser::DataKind::Active { offset_expr, .. } = segment.expect("valid data segment").kind {
                let mut ops = offset_expr.get_operators_reader();
                if let Ok(wasmparser::Operator::I32Const { value }) = ops.read() {
                  offsets.push(value);
                }
              }
            }
          }
        }
      }
    }
    offsets
  }

  let out_no_fmt = tempfile::tempdir().expect("temp dir");
  let compile_no_fmt = calcit(
    &["examples/wasi-command/calcit.cirru", "wasi", "--boundary", "component"],
    out_no_fmt.path(),
  );
  assert!(
    compile_no_fmt.status.success(),
    "{}",
    String::from_utf8_lossy(&compile_no_fmt.stderr)
  );
  let no_fmt_bytes = fs::read(out_no_fmt.path().join("program.wasm")).expect("read wasi-command wasm");
  assert!(
    no_fmt_bytes.len() < 30_000,
    "examples/wasi-command must prune unreachable core strings/tags below 30 KB (was ~61 KB before static data pruning), got {} bytes",
    no_fmt_bytes.len()
  );
  let no_fmt_offsets = component_core_data_offsets(&no_fmt_bytes);
  assert!(
    !no_fmt_offsets.contains(&NUMBER_TABLE_BASE),
    "examples/wasi-command does not format f64 and must omit Ryū table {NUMBER_TABLE_BASE}, got {no_fmt_offsets:?}"
  );

  let out_fmt = tempfile::tempdir().expect("temp dir");
  let float_snapshot = out_fmt.path().join("wasi-float.cirru");
  fs::write(
    &float_snapshot,
    r#"
{} (:package |wasi-float-test)
  :about "|WASI 0.3 float println selective linking test"
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (println (str (+ 1.25 2.5))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write float WASI snapshot");
  let compile_default = calcit(
    &[float_snapshot.to_str().expect("utf8 path"), "wasi", "--boundary", "component"],
    out_fmt.path(),
  );
  assert!(
    compile_default.status.success(),
    "{}",
    String::from_utf8_lossy(&compile_default.stderr)
  );
  let default_fmt_bytes = fs::read(out_fmt.path().join("program.wasm")).expect("read default float wasi component");
  wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
    .validate_all(&default_fmt_bytes)
    .expect("default Perceus float WASI component must validate cleanly");

  let compile_fmt = calcit(
    &[
      float_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    out_fmt.path(),
  );
  assert!(compile_fmt.status.success(), "{}", String::from_utf8_lossy(&compile_fmt.stderr));
  let fmt_bytes = fs::read(out_fmt.path().join("program.wasm")).expect("read float wasi component");
  wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
    .validate_all(&fmt_bytes)
    .expect("float WASI component must validate cleanly");
  let fmt_offsets = component_core_data_offsets(&fmt_bytes);
  assert!(
    fmt_offsets.contains(&NUMBER_TABLE_BASE),
    "WASI float println must keep Ryū table {NUMBER_TABLE_BASE}, got {fmt_offsets:?}"
  );

  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let run = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(out_fmt.path().join("program.wasm"))
      .output()
      .expect("run float WASI 0.3 command");
    assert_eq!(run.status.code(), Some(0), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "3.75\n");
  }
}

#[test]
fn wasi_command_runs_lifted_closures_composition_and_nested_recur_without_call_indirect() {
  let out = tempfile::tempdir().expect("temp dir");
  let snapshot = out.path().join("wasi-closures.cirru");
  fs::write(
    &snapshot,
    r#"
{} (:package |wasi-closures)
  :about "|WASI 0.3 closure lifting, composition, zero-capture singletons, and nested recursive defn test"
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!) (:target :wasm)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'inc1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inc1 (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'dec1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dec1 (x) (- x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'make-adder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder (k)
            fn (x)
              hint-fn $ Fn Number (-> Number)
              + x k
          :examples $ []
          :schema $ quote $ Fn Number $ -> $ Fn Number (-> Number)
        'compose $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compose (f g)
            fn (x)
              hint-fn $ Fn Number (-> Number)
              f (g x)
          :examples $ []
          :schema $ quote $ Fn (Fn Number (-> Number)) (Fn Number (-> Number)) $ -> $ Fn Number (-> Number)
        'make-summer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-summer (bias)
            let
                sum-loop $ defn sum-loop (n acc)
                  hint-fn $ Fn Number Number (-> Number)
                  if (&<= n 0) (+ acc bias) (sum-loop (- n 1) (+ acc n))
              fn (n)
                hint-fn $ Fn Number (-> Number)
                sum-loop n 0
          :examples $ []
          :schema $ quote $ Fn Number $ -> $ Fn Number (-> Number)
        'make-countdown $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-countdown (base)
            fn (n acc)
              hint-fn $ Fn Number Number (-> Number)
              if (&<= n 0) (+ acc base) (recur (- n 1) (+ acc n))
          :examples $ []
          :schema $ quote $ Fn Number $ -> $ Fn Number Number (-> Number)
        'Accumulator $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Accumulator Dynamic
        'last-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn last-text (value texts)
            match (destruct-list texts)
              (:none) value
              (:some text rest) (recur text rest)
          :schema $ quote $ Fn app.main/Accumulator (List String) (-> Dynamic)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                chosen $ if (empty? (get-args)) inc1 dec1
                c1 $ compose (make-adder 10) chosen
                c2 $ make-summer 100
                c3 $ make-countdown 50
                same-fn? $ identical? inc1 inc1
                r1 $ c1 5
                r2 $ c2 4
                r3 $ c3 4 0
              if (string? (last-text 1 ([] |first |last))) &unit $ raise |lost-recur-result-type
              if (number? (last-text 1 ([]))) &unit $ raise |lost-entry-result-type
              println $ str (if same-fn? |T |F) |: r1 |: r2 |: r3 |: c1 |: (= (&type-of chosen) :fn)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write WASI closure snapshot");
  let compile = calcit(
    &[
      snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    out.path(),
  );
  assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));
  let bytes = fs::read(out.path().join("program.wasm")).expect("read wasi closures component");
  wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
    .validate_all(&bytes)
    .expect("WASI closures component must validate cleanly");
  for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    if let wasmparser::Payload::ModuleSection { unchecked_range, .. } = payload.expect("valid wasm payload") {
      // ModuleSection 0 is Calcit's emitted core module; subsequent sections are wit-component adapter shims.
      let core = &bytes[unchecked_range.start as usize..unchecked_range.end as usize];
      for inner in wasmparser::Parser::new(0).parse_all(core) {
        match inner.expect("valid core module payload") {
          wasmparser::Payload::TableSection(section) => {
            assert_eq!(section.count(), 0, "Calcit core module must emit zero funcref tables");
          }
          wasmparser::Payload::CodeSectionEntry(body) => {
            let mut reader = body.get_operators_reader().expect("operators reader");
            while !reader.eof() {
              let op = reader.read().expect("valid operator");
              assert!(
                !matches!(op, wasmparser::Operator::CallIndirect { .. }),
                "WASI closure module must emit zero CallIndirect instructions"
              );
            }
          }
          _ => {}
        }
      }
      break;
    }
  }
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let run = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(out.path().join("program.wasm"))
      .output()
      .expect("run WASI closure component");
    assert_eq!(run.status.code(), Some(0), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "T:14:110:60:(&fn):true\n");
  }
}

#[test]
fn wasi_command_closure_edge_cases_and_defref_dependency_tracking() {
  let dir = tempfile::tempdir().expect("create tempdir");
  let snapshot = dir.path().join("calcit.cirru");
  let out = dir.path().join("out");
  fs::create_dir_all(&out).expect("create out dir");

  fs::write(
    &snapshot,
    r#"{} (:package |closure-edges)
  :about "|Closure edge cases: escaping callback identical?, recursive local HOF callback, qualified value call, defref alias & dependency rejection."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'closure-edges.main/main!) (:mode :native) (:reload-fn 'closure-edges.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'closure-edges.helper
      %{} 'FileEntry
        :defs $ {}
          'inc1 $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn inc1 (x) (+ x 1)
            :examples $ []
            :schema $ quote $ Fn Number (-> Number)
          'cb $ %{} 'CodeEntry (:doc |)
            :code $ quote $ def cb $ fn (x) (+ x 10)
            :examples $ []
            :schema $ quote $ Fn Number (-> Number)
        :ns $ %{} 'NsEntry (:doc |)
          :code $ quote $ ns closure-edges.helper
    'closure-edges.other
      %{} 'FileEntry
        :defs $ {}
          'cb $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn cb (x) (+ x 999)
            :examples $ []
            :schema $ quote $ Fn Number (-> Number)
        :ns $ %{} 'NsEntry (:doc |)
          :code $ quote $ ns closure-edges.other
    'closure-edges.main
      %{} 'FileEntry
        :defs $ {}
          'saved-alias $ %{} 'CodeEntry (:doc |)
            :code $ quote $ def saved-alias helper/inc1
            :examples $ []
            :schema $ quote $ Fn Number (-> Number)
          '*alias-cb $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defref *alias-cb saved-alias
            :examples $ []
            :schema $ quote $ Ref $ Fn Number (-> Number)
          'touch-other $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn touch-other (x) (other/cb x)
            :examples $ []
            :schema $ quote $ Fn Number (-> Number)
          'probe-id $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn probe-id (f)
              and (= (f 5) 15) (identical? f f)
            :examples $ []
            :schema $ quote $ Fn (Fn Number (-> Number)) (-> Bool)
          'main! $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn main! ()
              let
                  bias 10
                  same? $ probe-id $ fn (x)
                    hint-fn $ Fn Number (-> Number)
                    + x bias
                  countdown $ defn countdown (n)
                    hint-fn $ Fn Number (-> Number)
                    if (&<= n 0) 0 (countdown (- n 1))
                  d1 $ countdown 3
                  h1 $ &list:nth (map ([] 2 3) countdown) 1
                  walk $ defn walk (n)
                    hint-fn $ Fn Number (-> Number)
                    if (&<= n 0) 0 $ + 1 $ &list:nth (map ([] (- n 1)) (assert-type walk (Fn Number (-> Number)))) 0
                  w1 $ walk 2
                  q1 $ helper/cb 5
                  o1 $ touch-other 5
                  m1 $ &list:nth (map ([] 5) helper/cb) 0
                  a1 $ @*alias-cb 41
                println $ str same? |: d1 |: h1 |: w1 |: q1 |: o1 |: m1 |: a1
                , &unit
            :examples $ []
            :schema $ quote $ Fn (-> Unit) (:features :io :state)
          'reload! $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn reload! () &unit
            :examples $ []
            :schema $ quote $ Fn (-> Unit)
        :ns $ %{} 'NsEntry (:doc |)
          :code $ quote $ ns closure-edges.main
            :require
              closure-edges.helper :as helper
              closure-edges.other :as other
"#,
  )
  .expect("write closure edges snapshot");

  let compile = calcit(
    &[
      snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &out,
  );
  assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let run = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(out.join("program.wasm"))
      .output()
      .expect("run WASI closure edge cases component");
    assert_eq!(run.status.code(), Some(0), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "true:0:0:2:15:1004:15:42\n");
  }

  // Unsupported target initialized into defref must be rejected in WASI Component.
  let bad_snapshot = dir.path().join("bad-defref.cirru");
  let bad_out = dir.path().join("bad-out");
  fs::create_dir_all(&bad_out).expect("create bad out");
  fs::write(
    &bad_snapshot,
    r#"{} (:package |bad-defref)
  :about "|Verify WASI Component rejects reachable defref initialized with an unsupported function."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'bad-defref.main/main!) (:mode :native) (:reload-fn 'bad-defref.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'bad-defref.helper
      %{} 'FileEntry
        :defs $ {}
          '*cell $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defref *cell 0
            :examples $ []
            :schema $ quote $ Ref Number
          'bad-fn $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn bad-fn (x)
              remove-watch! *cell :missing
              , x
            :examples $ []
            :schema $ quote $ Fn Number (-> Number) (:features :state)
        :ns $ %{} 'NsEntry (:doc |)
          :code $ quote $ ns bad-defref.helper
    'bad-defref.main
      %{} 'FileEntry
        :defs $ {}
          '*bad-cb $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defref *bad-cb bad-defref.helper/bad-fn
            :examples $ []
            :schema $ quote $ Ref $ Fn Number (-> Number)
          'main! $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn main! ()
              let ((f @*bad-cb)) (println (f 1))
              , &unit
            :examples $ []
            :schema $ quote $ Fn (-> Unit) (:features :io :state)
          'reload! $ %{} 'CodeEntry (:doc |)
            :code $ quote $ defn reload! () &unit
            :examples $ []
            :schema $ quote $ Fn (-> Unit)
        :ns $ %{} 'NsEntry (:doc |)
          :code $ quote $ ns bad-defref.main
            :require
              bad-defref.helper :refer $ bad-fn
"#,
  )
  .expect("write bad defref snapshot");
  let bad_compile = calcit(
    &[
      bad_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &bad_out,
  );
  assert!(!bad_compile.status.success(), "defref to unsupported fn must fail");
  let bad_stderr = String::from_utf8_lossy(&bad_compile.stderr);
  assert!(
    bad_stderr.contains("E_WASI_COMMAND_DEPENDENCY") && bad_stderr.contains("unsupported proc in WASM: remove-watch!"),
    "expected unsupported watcher in reachable defref target, got: {bad_stderr}"
  );

  // Anonymous closure literal in defref must fail cleanly rather than leaving 0.0.
  let anon_snapshot = dir.path().join("anon-defref.cirru");
  let anon_out = dir.path().join("anon-out");
  fs::create_dir_all(&anon_out).expect("create anon out");
  fs::write(
    &anon_snapshot,
    r#"{} (:package |anon-defref)
  :about "|Verify anonymous closure in defref rejects cleanly instead of leaving null callable."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'anon-defref.main/main!) (:mode :native) (:reload-fn 'anon-defref.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'anon-defref.main
    %{} 'FileEntry
      :defs $ {}
        '*anon-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *anon-cb (fn (x) (hint-fn $ Fn Number (-> Number)) x)
          :examples $ []
          :schema $ quote $ Ref $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((f @*anon-cb)) (println (f 1))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anon-defref.main
"#,
  )
  .expect("write anon defref snapshot");
  let anon_compile = calcit(
    &[
      anon_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &anon_out,
  );
  assert!(!anon_compile.status.success(), "anonymous closure in defref must fail");
  let anon_stderr = String::from_utf8_lossy(&anon_compile.stderr);
  assert!(
    anon_stderr.contains("E_WASM_CLOSURE_SPECIALIZATION"),
    "expected E_WASM_CLOSURE_SPECIALIZATION for anon defref, got: {anon_stderr}"
  );

  // Reading after unconditional `reset!` to a supported function succeeds; branch-only `reset!` still rejects.
  let reset_ok_snapshot = dir.path().join("anon-defref-reset-ok.cirru");
  let reset_ok_out = dir.path().join("anon-reset-ok-out");
  fs::create_dir_all(&reset_ok_out).expect("create anon reset ok out");
  fs::write(
    &reset_ok_snapshot,
    r#"{} (:package |anon-defref-reset)
  :about "|Verify reset! before read allows supported replacement of an anonymous closure defref."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'anon-defref-reset.main/main!) (:mode :native) (:reload-fn 'anon-defref-reset.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'anon-defref-reset.main
    %{} 'FileEntry
      :defs $ {}
        'inc1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inc1 (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        '*anon-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *anon-cb (fn (x) (hint-fn $ Fn Number (-> Number)) x)
          :examples $ []
          :schema $ quote $ Ref $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            reset! *anon-cb inc1
            let ((f @*anon-cb)) (println (f 41))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anon-defref-reset.main
"#,
  )
  .expect("write anon reset ok snapshot");
  let reset_ok_compile = calcit(
    &[
      reset_ok_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &reset_ok_out,
  );
  assert!(
    reset_ok_compile.status.success(),
    "{}",
    String::from_utf8_lossy(&reset_ok_compile.stderr)
  );
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let run = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(reset_ok_out.join("program.wasm"))
      .output()
      .expect("run reset ok component");
    assert_eq!(run.status.code(), Some(0), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "42\n");
  }

  let reset_branch_snapshot = dir.path().join("anon-defref-reset-branch.cirru");
  let reset_branch_out = dir.path().join("anon-reset-branch-out");
  fs::create_dir_all(&reset_branch_out).expect("create anon reset branch out");
  fs::write(
    &reset_branch_snapshot,
    r#"{} (:package |anon-defref-branch)
  :about "|Verify branch-only reset! still rejects read when initial value may be observed."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'anon-defref-branch.main/main!) (:mode :native) (:reload-fn 'anon-defref-branch.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'anon-defref-branch.main
    %{} 'FileEntry
      :defs $ {}
        'inc1 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inc1 (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        '*anon-cb $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *anon-cb (fn (x) (hint-fn $ Fn Number (-> Number)) x)
          :examples $ []
          :schema $ quote $ Ref $ Fn Number (-> Number)
        'probe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe (flag)
            if flag (reset! *anon-cb inc1) inc1
            let ((f @*anon-cb)) (f 41)
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (probe true)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns anon-defref-branch.main
"#,
  )
  .expect("write anon reset branch snapshot");
  let reset_branch_compile = calcit(
    &[
      reset_branch_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &reset_branch_out,
  );
  assert!(!reset_branch_compile.status.success(), "branch-only reset! must fail");
  assert!(
    String::from_utf8_lossy(&reset_branch_compile.stderr).contains("E_WASM_CLOSURE_SPECIALIZATION"),
    "expected E_WASM_CLOSURE_SPECIALIZATION for branch-only reset!, got: {}",
    String::from_utf8_lossy(&reset_branch_compile.stderr)
  );

  // Function-valued call initializer in defref must reject with E_WASM_CLOSURE_SPECIALIZATION.
  let call_snapshot = dir.path().join("call-defref.cirru");
  let call_out = dir.path().join("call-out");
  fs::create_dir_all(&call_out).expect("create call out");
  fs::write(
    &call_snapshot,
    r#"{} (:package |call-defref)
  :about "|Verify call-initialized closure defref rejects cleanly instead of leaving null callable."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'call-defref.main/main!) (:mode :native) (:reload-fn 'call-defref.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'call-defref.main
    %{} 'FileEntry
      :defs $ {}
        'make-adder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder (k)
            fn (x)
              hint-fn $ Fn Number (-> Number)
              + x k
          :examples $ []
          :schema $ quote $ Fn Number (-> (Fn Number (-> Number)))
        '*saved $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *saved (make-adder 10)
          :examples $ []
          :schema $ quote $ Ref $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((f @*saved)) (println (f 1))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns call-defref.main
"#,
  )
  .expect("write call defref snapshot");
  let perceus_call_compile = calcit(
    &[call_snapshot.to_str().expect("utf8 path"), "wasi", "--boundary", "component"],
    &call_out,
  );
  assert!(!perceus_call_compile.status.success(), "Perceus must reject Ref<Fn> cycle hazard");
  assert!(
    String::from_utf8_lossy(&perceus_call_compile.stderr).contains("E_REF_CYCLE_UNSAFE"),
    "expected E_REF_CYCLE_UNSAFE on default Perceus backend, got: {}",
    String::from_utf8_lossy(&perceus_call_compile.stderr)
  );

  let call_compile = calcit(
    &[
      call_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--legacy-wasm",
      "--boundary",
      "component",
    ],
    &call_out,
  );
  assert!(!call_compile.status.success(), "call closure in defref must fail");
  let call_stderr = String::from_utf8_lossy(&call_compile.stderr);
  assert!(
    call_stderr.contains("E_WASM_CLOSURE_SPECIALIZATION"),
    "expected E_WASM_CLOSURE_SPECIALIZATION for call defref, got: {call_stderr}"
  );
}

#[test]
fn wasi_software_math_runs_across_03_component_and_preview1_without_math_imports() {
  let dir = tempfile::tempdir().expect("software math directory");
  let snapshot = dir.path().join("math-smoke.cirru");
  fs::write(
    &snapshot,
    r#"{} (:package |wasi-math)
  :about "|Verify pure-WASM sin, cos, and pow on WASI 0.3 Component and Preview 1."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasi-math.main/main!) (:mode :native) (:reload-fn 'wasi-math.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'wasi-math.main
    %{} 'FileEntry
      :defs $ {}
        'near? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn near? (a b) (< (abs (- a b)) 1e-12)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Bool)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                pi 3.141592653589793
                half-pi 1.5707963267948966
                nan-val $ / 0 0
                inf-val $ / 1 0
              assert= true $ = (sin 0) 0
              assert= true $ near? (sin half-pi) 1
              assert= true $ near? (cos pi) -1
              assert= true $ = (pow 2 10) 1024
              assert= true $ = (pow 1 nan-val) 1
              assert= true $ = (pow -1 inf-val) 1
              assert= true $ = (pow 0 0) 1
              assert= true $ < (abs (- (sin 1000000) -0.34999350217129294)) 1e-12
              println |math-ok
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasi-math.main
"#,
  )
  .expect("write math snapshot");

  let comp_out = dir.path().join("component-out");
  let comp_build = calcit(&[snapshot.to_str().unwrap(), "wasi"], &comp_out);
  assert!(comp_build.status.success(), "{}", String::from_utf8_lossy(&comp_build.stderr));
  let comp_wasm = comp_out.join("program.wasm");
  let comp_bytes = fs::read(&comp_wasm).expect("read WASI 0.3 math Component");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let component = Component::new(&engine, &comp_bytes).expect("valid WASI 0.3 math Component");
  let comp_type = component.component_type();
  let imports = comp_type.imports(&engine).map(|(n, _)| n).collect::<Vec<_>>();
  assert!(
    !imports.iter().any(|name| name.starts_with("math")),
    "WASI 0.3 math Component must not import math/*: {imports:?}"
  );

  let native_out = dir.path().join("native-out");
  let native_build = calcit(&[snapshot.to_str().unwrap(), "wasi", "--boundary", "native"], &native_out);
  assert!(native_build.status.success(), "{}", String::from_utf8_lossy(&native_build.stderr));
  let native_wasm = native_out.join("program.wasm");
  let native_bytes = fs::read(&native_wasm).expect("read Preview 1 math module");
  let native_module = wasmtime::Module::new(&engine, &native_bytes).expect("valid Preview 1 WASM module");
  assert!(
    !native_module.imports().any(|imp| imp.module() == "math"),
    "Preview 1 WASI module must not import math/*"
  );

  let wasmtime_bin = std::env::var_os("WASMTIME_CLI").map(std::path::PathBuf::from).or_else(|| {
    Command::new("which")
      .arg("wasmtime")
      .output()
      .ok()
      .filter(|o| o.status.success())
      .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
  });
  let Some(cli) = wasmtime_bin else {
    return;
  };

  let comp_run = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&comp_wasm)
    .output()
    .expect("run WASI 0.3 math Component");
  assert!(
    comp_run.status.success(),
    "WASI 0.3 math Component failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&comp_run.stdout),
    String::from_utf8_lossy(&comp_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&comp_run.stdout).trim(), "math-ok");

  let native_run = Command::new(&cli)
    .args(["run"])
    .arg(&native_wasm)
    .output()
    .expect("run Preview 1 math module");
  assert!(
    native_run.status.success(),
    "Preview 1 math module failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&native_run.stdout),
    String::from_utf8_lossy(&native_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&native_run.stdout).trim(), "math-ok");
}

#[test]
fn wasi_float_cirru_edn_formats_and_roundtrips_numbers_and_containers() {
  let dir = tempfile::tempdir().expect("float edn directory");
  let snapshot = dir.path().join("float-edn-smoke.cirru");
  fs::write(
    &snapshot,
    r#"{} (:package |wasi-float-edn)
  :about "|Verify Number, Float32, and Float64 Cirru EDN formatting and roundtrip on WASI."
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'wasi-float-edn.main/main!) (:mode :native) (:reload-fn 'wasi-float-edn.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'wasi-float-edn.main
    %{} 'FileEntry
      :defs $ {}
        'Sample $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Sample (:f32 Float32) (:f64 Float64) (:nums $ List Number)
          :examples $ []
          :schema $ quote StructDef
        'fmt-num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fmt-num (x) (format-cirru-edn x)
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'fmt-f32 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fmt-f32 (x) (format-cirru-edn x)
          :examples $ []
          :schema $ quote $ Fn Float32 (-> String)
        'fmt-f64 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fmt-f64 (x) (format-cirru-edn x)
          :examples $ []
          :schema $ quote $ Fn Float64 (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                zero 0
                neg-zero $ * -1 zero
                half 1.5
                neg-frac -0.125
                pi 3.141592653589793
                big 1e20
                tiny 1e-7
                nan-val $ / 0 0
                inf-val $ / 1 0
                neg-inf-val $ / -1 0
                f32-val $ assert-type 1.5 Float32
                f64-val $ assert-type 3.141592653589793 Float64
                num-list $ [] zero half neg-frac pi big tiny
                num-map $ &{} neg-frac |neg half |pos pi |pi
                sample $ Sample :f32 f32-val :f64 f64-val :nums num-list
              assert= "|do 0" $ trim (fmt-num zero)
              assert= "|do -0" $ trim (fmt-num neg-zero)
              assert= "|do 1.5" $ trim (fmt-num half)
              assert= "|do -0.125" $ trim (fmt-num neg-frac)
              assert= "|do 3.141592653589793" $ trim (fmt-num pi)
              assert= "|do 100000000000000000000" $ trim (fmt-num big)
              assert= "|do 0.0000001" $ trim (fmt-num tiny)
              assert= "|do NaN" $ trim (fmt-num nan-val)
              assert= "|do inf" $ trim (fmt-num inf-val)
              assert= "|do -inf" $ trim (fmt-num neg-inf-val)
              assert= "|do 1.5" $ trim (fmt-f32 f32-val)
              assert= "|do 3.141592653589793" $ trim (fmt-f64 f64-val)
              assert= (Result :ok zero) $ try-parse-cirru-edn-as (fmt-num zero) Number
              assert= (Result :ok neg-zero) $ try-parse-cirru-edn-as (fmt-num neg-zero) Number
              assert= (Result :ok half) $ try-parse-cirru-edn-as (fmt-num half) Number
              assert= (Result :ok neg-frac) $ try-parse-cirru-edn-as (fmt-num neg-frac) Number
              assert= (Result :ok pi) $ try-parse-cirru-edn-as (fmt-num pi) Number
              assert= (Result :ok big) $ try-parse-cirru-edn-as (fmt-num big) Number
              assert= (Result :ok tiny) $ try-parse-cirru-edn-as (fmt-num tiny) Number
              assert= (Result :ok f32-val) $ try-parse-cirru-edn-as (fmt-f32 f32-val) Float32
              assert= (Result :ok f64-val) $ try-parse-cirru-edn-as (fmt-f64 f64-val) Float64
              assert= (Result :ok num-list) $ try-parse-cirru-edn-as (format-cirru-edn num-list) (List Number)
              assert= (Result :ok num-map) $ try-parse-cirru-edn-as (format-cirru-edn num-map) (Map Number String)
              assert= (Result :ok sample) $ try-parse-cirru-edn-as (format-cirru-edn sample) Sample
              println |float-edn-ok
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns wasi-float-edn.main
"#,
  )
  .expect("write float edn snapshot");

  let comp_out = dir.path().join("component-out");
  let comp_build = calcit(&[snapshot.to_str().unwrap(), "wasi"], &comp_out);
  assert!(comp_build.status.success(), "{}", String::from_utf8_lossy(&comp_build.stderr));
  let comp_wasm = comp_out.join("program.wasm");
  let comp_bytes = fs::read(&comp_wasm).expect("read WASI 0.3 float EDN Component");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let _ = Component::new(&engine, &comp_bytes).expect("valid WASI 0.3 float EDN Component");

  let wasmtime_bin = std::env::var_os("WASMTIME_CLI").map(std::path::PathBuf::from).or_else(|| {
    Command::new("which")
      .arg("wasmtime")
      .output()
      .ok()
      .filter(|o| o.status.success())
      .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
  });
  let Some(cli) = wasmtime_bin else {
    return;
  };

  let comp_run = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
    ])
    .arg(&comp_wasm)
    .output()
    .expect("run WASI 0.3 float EDN Component");
  assert!(
    comp_run.status.success(),
    "WASI 0.3 float EDN Component failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&comp_run.stdout),
    String::from_utf8_lossy(&comp_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&comp_run.stdout).trim(), "float-edn-ok");
}

#[test]
fn wasi_walk_dir_works_across_03_component_and_preview1_without_following_symlinks() {
  let dir = tempfile::tempdir().expect("walk-dir directory");
  let host = dir.path().join("host");
  let workspace = host.join("workspace");
  let alpha = workspace.join("alpha");
  let deep = alpha.join("deep");
  let zeta = workspace.join("zeta");
  let empty_sub = workspace.join("empty-sub");
  let outside = dir.path().join("outside");
  fs::create_dir_all(&deep).expect("create alpha/deep");
  fs::create_dir_all(&zeta).expect("create zeta");
  fs::create_dir_all(&empty_sub).expect("create empty-sub");
  fs::create_dir_all(&outside).expect("create outside");
  fs::write(workspace.join("top.txt"), "top").expect("write top.txt");
  fs::write(alpha.join("one.txt"), "one").expect("write one.txt");
  fs::write(deep.join("two.txt"), "two").expect("write two.txt");
  fs::write(zeta.join("three.txt"), "three").expect("write three.txt");
  fs::write(outside.join("secret.txt"), "secret").expect("write secret.txt");

  let mut at_limit = host.join("at-limit");
  let mut too_deep = host.join("too-deep");
  for idx in 1..=64 {
    at_limit = at_limit.join(format!("d{idx:02}"));
    too_deep = too_deep.join(format!("d{idx:02}"));
  }
  too_deep = too_deep.join("d65");
  fs::create_dir_all(&at_limit).expect("create depth-64 dir");
  fs::create_dir_all(&too_deep).expect("create depth-65 dir");
  fs::write(at_limit.join("leaf.txt"), "ok").expect("write depth-64 leaf");
  fs::write(too_deep.join("leaf.txt"), "too-deep").expect("write depth-65 leaf");

  #[cfg(unix)]
  {
    std::os::unix::fs::symlink(&outside, workspace.join("link-dir")).expect("create directory symlink");
  }

  let snapshot = dir.path().join("walk-dir-smoke.cirru");
  let expected_shallow = if cfg!(unix) {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/link-dir) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta))"
  } else {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta))"
  };
  let expected_recursive = if cfg!(unix) {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/alpha/deep) (fs:path |host/workspace/alpha/deep/two.txt) (fs:path |host/workspace/alpha/one.txt) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/link-dir) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta) (fs:path |host/workspace/zeta/three.txt))"
  } else {
    "([] (fs:path |host/workspace/alpha) (fs:path |host/workspace/alpha/deep) (fs:path |host/workspace/alpha/deep/two.txt) (fs:path |host/workspace/alpha/one.txt) (fs:path |host/workspace/empty-sub) (fs:path |host/workspace/top.txt) (fs:path |host/workspace/zeta) (fs:path |host/workspace/zeta/three.txt))"
  };

  fs::write(
    &snapshot,
    format!(
      r#"{{}} (:package |wasi-walk)
  :about "|Verify bounded recursive .walk-dir across WASI 0.3 Component and Preview 1."
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'wasi-walk.main/main!) (:mode :native) (:reload-fn 'wasi-walk.main/reload!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'wasi-walk.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                expected-shallow {expected_shallow}
                expected-recursive {expected_recursive}
                dyn-true $ not (empty? (get-args))
                dyn-false $ empty? (get-args)
                shallow $ .read-dir (fs:path |host/workspace)
                walked $ .walk-dir (fs:path |host/workspace)
                dyn-shallow $ &fs-read-dir Result FsPath |host/workspace |walk-err dyn-false
                dyn-walked $ &fs-read-dir Result FsPath |host/workspace |walk-err dyn-true
              assert= (Result :ok expected-shallow) shallow
              assert= (Result :ok expected-recursive) walked
              assert= (Result :ok expected-shallow) dyn-shallow
              assert= (Result :ok expected-recursive) dyn-walked
              assert= true $ result:err? $ .walk-dir (fs:path |host/workspace/missing)
              assert= true $ result:err? $ .walk-dir (fs:path |host/workspace/../../outside)
              assert= true $ result:ok? $ .walk-dir (fs:path |host/at-limit)
              assert= true $ result:err? $ .walk-dir (fs:path |host/too-deep)
              println |walk-dir-both-ok
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns wasi-walk.main
"#
    ),
  )
  .expect("write walk-dir snapshot");

  let comp_out = dir.path().join("component-out");
  let comp_build = calcit(&[snapshot.to_str().unwrap(), "wasi"], &comp_out);
  assert!(comp_build.status.success(), "{}", String::from_utf8_lossy(&comp_build.stderr));
  let comp_wasm = comp_out.join("program.wasm");
  let comp_bytes = fs::read(&comp_wasm).expect("read WASI 0.3 walk-dir Component");

  let mut config = Config::new();
  config.wasm_component_model_async(true);
  config.wasm_component_model_async_stackful(true);
  config.wasm_component_model_more_async_builtins(true);
  let engine = Engine::new(&config).expect("Wasmtime engine");
  let _ = Component::new(&engine, &comp_bytes).expect("valid WASI 0.3 walk-dir Component");

  let native_out = dir.path().join("native-out");
  let native_build = calcit(&[snapshot.to_str().unwrap(), "wasi", "--boundary", "native"], &native_out);
  assert!(native_build.status.success(), "{}", String::from_utf8_lossy(&native_build.stderr));
  let native_wasm = native_out.join("program.wasm");
  let native_bytes = fs::read(&native_wasm).expect("read Preview 1 walk-dir module");
  let _ = wasmtime::Module::new(&engine, &native_bytes).expect("valid Preview 1 walk-dir module");

  let wasmtime_bin = std::env::var_os("WASMTIME_CLI").map(std::path::PathBuf::from).or_else(|| {
    Command::new("which")
      .arg("wasmtime")
      .output()
      .ok()
      .filter(|o| o.status.success())
      .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
  });
  let Some(cli) = wasmtime_bin else {
    return;
  };

  let preopen_arg = format!("{}::/host", host.to_str().expect("UTF-8 host path"));
  let comp_run = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
      &preopen_arg,
    ])
    .arg(&comp_wasm)
    .output()
    .expect("run WASI 0.3 walk-dir Component");
  assert!(
    comp_run.status.success(),
    "WASI 0.3 walk-dir Component failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&comp_run.stdout),
    String::from_utf8_lossy(&comp_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&comp_run.stdout).trim(), "walk-dir-both-ok");

  let native_run = Command::new(&cli)
    .args(["run", "--dir", &preopen_arg])
    .arg(&native_wasm)
    .output()
    .expect("run Preview 1 walk-dir module");
  assert!(
    native_run.status.success(),
    "Preview 1 walk-dir module failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&native_run.stdout),
    String::from_utf8_lossy(&native_run.stderr)
  );
  assert_eq!(String::from_utf8_lossy(&native_run.stdout).trim(), "walk-dir-both-ok");
}

#[test]
fn wasi_entry_specializes_enum_projection_and_rejects_mixed_payloads() {
  let dir = tempfile::tempdir().unwrap();
  let snapshot = dir.path().join("input.cirru");
  fs::copy("tests/fixtures/wasm-enum-definition.cirru", &snapshot).unwrap();
  let path = snapshot.to_str().unwrap();
  let compiled = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));

  let edit = |field: &str, target: &str, code: &str| {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    cmd.args([path, "edit", field, target]);
    if field == "def" {
      cmd.arg("--overwrite");
    }
    let result = cmd.args(["--code", code]).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
  };
  edit(
    "def",
    "app.main/main!",
    "quote $ defn main! () (println (parameters (:: :mixed 0 false)))",
  );
  let rejected = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(!rejected.status.success());
  assert!(String::from_utf8_lossy(&rejected.stderr).contains("&enum:params requires a known homogeneous enum payload"));

  edit(
    "def",
    "app.main/main!",
    "quote $ defn main! () (assert= false (zero-after-step? (:: :start 0) true))",
  );
  edit(
    "def",
    "app.main/zero-after-step?",
    "quote $ defn zero-after-step? (e advance?) (if advance? (recur (:: :next false) false) (&= ([] 0) (&enum:params e)))",
  );
  let changed = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(
    !changed.status.success(),
    "the back edge changes the enum payload from Number to Bool"
  );
  assert!(String::from_utf8_lossy(&changed.stderr).contains("statically non-colliding list element types"));
  edit(
    "def",
    "app.main/zero-after-step?",
    "quote $ defn zero-after-step? (e advance?) (if advance? (recur (:: :next false) false) e)",
  );
  edit(
    "schema",
    "app.main/zero-after-step?",
    "quote $ Fn AnyEnum Bool (-> AnyEnum) (:open :reflect)",
  );
  edit(
    "def",
    "app.main/main!",
    "quote $ defn main! () (assert= false (&= ([] 0) (&enum:params (zero-after-step? (:: :start 0) true))))",
  );
  let returned = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(!returned.status.success());
  assert!(String::from_utf8_lossy(&returned.stderr).contains("statically non-colliding list element types"));
  edit(
    "def",
    "app.main/main!",
    "quote $ defn main! ()
  foldl ([] true false) (:: :initial 0) $ fn (acc first?)
    if first? &unit $ assert= false $ &= ([] 0) $ &enum:params acc
    :: :next false
  , &unit",
  );
  let folded = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(!folded.status.success());
  assert!(String::from_utf8_lossy(&folded.stderr).contains("statically non-colliding list element types"));
  edit(
    "def",
    "app.main/main!",
    "quote $ defn main! ()
  assert= false
    (fn (e step?) (if step? (recur (:: :next false) false) (&= ([] 0) (&enum:params e)))) (:: :start 0) true
  , &unit",
  );
  let immediate = calcit(&[path, "wasi", "--legacy-wasm"], dir.path());
  assert!(!immediate.status.success());
  assert!(String::from_utf8_lossy(&immediate.stderr).contains("statically non-colliding list element types"));
}

#[test]
fn recursive_instances_preserve_values_and_reject_growing_calls() {
  let dir = tempfile::tempdir().unwrap();
  let snapshot = dir.path().join("input.cirru");
  fs::copy("tests/fixtures/wasm-recursive-instances.cirru", &snapshot).unwrap();
  let path = snapshot.to_str().unwrap();
  let compiled = calcit(&[path, "wasi"], dir.path());
  assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
  if let Some(cli) = std::env::var_os("WASMTIME_CLI") {
    let result = Command::new(cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-more-async-builtins=y",
        "-W",
        "component-model-async-stackful=y",
      ])
      .arg(dir.path().join("program.wasm"))
      .output()
      .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout, b"20 20 10 20 20\n");
  }
  for code in [
    "quote $ defn hop (x n) (walk ([] x) n)",
    "quote $ defn hop (x n)\n  let\n      cb $ fn (k)\n        hint-fn $ Fn Number (-> Number)\n        walk ([] x) k\n      callbacks $ [] cb\n    (&list:nth callbacks 0) n",
  ] {
    let edit = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .args([path, "edit", "def", "app.main/hop", "--overwrite", "--code", code])
      .output()
      .unwrap();
    assert!(edit.status.success(), "{}", String::from_utf8_lossy(&edit.stderr));
    let rejected = calcit(&[path, "wasi"], dir.path());
    assert!(!rejected.status.success());
    let error = String::from_utf8_lossy(&rejected.stderr);
    assert!(
      error.contains("recursive") && (error.contains("type arguments") || error.contains("growing specialization")),
      "{error}"
    );
  }
}

#[test]
fn wasi_microservice_profile_rejects_out_of_profile_constructs() {
  let dir = tempfile::tempdir().expect("temp directory");
  let output = dir.path().join("emit");
  fs::create_dir_all(&output).expect("emit directory");

  let edit = |snapshot: &Path, target: &str, code: &str, schema: &str| {
    let mut def_cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    def_cmd.env("NO_COLOR", "1").args([
      "--tips-level",
      "none",
      snapshot.to_str().expect("utf8 snapshot"),
      "edit",
      "def",
      target,
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      code,
    ]);
    let def_res = def_cmd.output().expect("edit def");
    assert!(def_res.status.success(), "{}", String::from_utf8_lossy(&def_res.stderr));

    let mut schema_cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    schema_cmd.env("NO_COLOR", "1").args([
      "--tips-level",
      "none",
      snapshot.to_str().expect("utf8 snapshot"),
      "edit",
      "schema",
      target,
      "--input-format",
      "cirru",
      "--code",
      schema,
    ]);
    let schema_res = schema_cmd.output().expect("edit schema");
    assert!(schema_res.status.success(), "{}", String::from_utf8_lossy(&schema_res.stderr));
  };

  let cases: [(&str, &str, &str, &[&str]); 11] = [
    (
      "local-ref",
      "quote $ defn main! () (let ((cell (ref 1))) (reset! cell 2) &unit)",
      "quote $ Fn (-> Unit) (:features :state)",
      &["E_WASM_TARGET", "local mutable `ref`", "defref"],
    ),
    (
      "local-defstruct",
      "quote $ defn main! () (let ((LocalBox (defstruct LocalBox (:n Number)))) (let ((_b (LocalBox :n 1))) &unit))",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "dynamic type or trait creation", "top-level"],
    ),
    (
      "local-defenum",
      "quote $ defn main! () (let ((LocalChoice (defenum LocalChoice (:ok Number) (:none)))) (let ((_c (LocalChoice :none))) &unit))",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "dynamic type or trait creation", "top-level"],
    ),
    (
      "local-defunion",
      "quote $ defn main! () (let ((_u (defunion LocalUnion String Number))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "dynamic type or trait creation", "top-level"],
    ),
    (
      "local-deftrait",
      "quote $ defn main! () (let ((_t (deftrait LocalTrait (.m (Fn Self (-> Number)))))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "dynamic type or trait creation", "top-level"],
    ),
    (
      "local-defimpl",
      "quote $ defn main! () (let ((_i (defimpl app.main/ValidBox app.main/Show (.show (fn (self) |ok))))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "dynamic type or trait creation", "top-level"],
    ),
    (
      "runtime-quote",
      "quote $ defn main! () (let ((q (quote (a b)))) (println q) &unit)",
      "quote $ Fn (-> Unit) (:features :io)",
      &["E_WASM_TARGET", "unsupported runtime quote value in WASM", "defmacro"],
    ),
    (
      "cirru-ast-parse",
      "quote $ defn main! () (let ((_parsed (|a .parse-cirru))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "Cirru AST reflection", "try-parse-cirru-edn-as"],
    ),
    (
      "cirru-ast-parse-deftype-alias",
      "quote $ defn main! () (let ((s (assert-type |a app.main/TextAlias)) (_parsed (.parse-cirru s))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "Cirru AST reflection", "try-parse-cirru-edn-as"],
    ),
    (
      "cirru-quote-to-list-deftype-alias",
      "quote $ defn main! () (let ((f (fn (q) (hint-fn $ Fn app.main/QuoteAlias (-> Unit)) (let ((_l (.to-list q))) &unit)))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_WASM_TARGET", "Cirru AST reflection", "try-parse-cirru-edn-as"],
    ),
    (
      "local-impl-traits",
      "quote $ defn main! () (let ((_x (impl-traits app.main/ValidBox app.main/ValidBox-Show))) &unit)",
      "quote $ Fn (-> Unit)",
      &["E_REMOVED_CORE_FUNCTION", "(:impls"],
    ),
  ];

  // Valid top-level nominal definitions + (:impls ...) + defref + macro must pass WASI check-only.
  let base_snapshot = dir.path().join("base.cirru");
  fs::copy("tests/fixtures/wasi-command-03.cirru", &base_snapshot).expect("copy wasi fixture");
  for add_def_args in [
    vec![
      "edit",
      "def",
      "app.main/TextAlias",
      "--input-format",
      "cirru",
      "--code",
      "quote $ deftype TextAlias String",
    ],
    vec![
      "edit",
      "def",
      "app.main/QuoteAlias",
      "--input-format",
      "cirru",
      "--code",
      "quote $ deftype QuoteAlias CirruQuote",
    ],
    vec![
      "edit",
      "def",
      "app.main/Show",
      "--input-format",
      "cirru",
      "--code",
      "quote $ deftrait Show (.show (Fn Self (-> String)))",
    ],
    vec![
      "edit",
      "def",
      "app.main/ValidBox",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defstruct ValidBox (:n Number) (:impls Show)",
    ],
    vec![
      "edit",
      "def",
      "app.main/ValidBox-Show",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defimpl ValidBox Show (.show (fn (self) (hint-fn $ Fn ValidBox (-> String)) (str (:n self))))",
    ],
    vec![
      "edit",
      "def",
      "app.main/*counter",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defref *counter 0",
    ],
  ] {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
    cmd
      .env("NO_COLOR", "1")
      .args(["--tips-level", "none", base_snapshot.to_str().expect("utf8 snapshot")])
      .args(&add_def_args);
    let res = cmd.output().expect("add nominal setup def");
    assert!(res.status.success(), "{}", String::from_utf8_lossy(&res.stderr));
  }
  let mut counter_schema = Command::new(env!("CARGO_BIN_EXE_calcit"));
  counter_schema.env("NO_COLOR", "1").args([
    "--tips-level",
    "none",
    base_snapshot.to_str().expect("utf8 snapshot"),
    "edit",
    "schema",
    "app.main/*counter",
    "--input-format",
    "cirru",
    "--code",
    "quote $ Ref Number",
  ]);
  let counter_schema_res = counter_schema.output().expect("set *counter schema");
  assert!(
    counter_schema_res.status.success(),
    "{}",
    String::from_utf8_lossy(&counter_schema_res.stderr)
  );
  edit(
    &base_snapshot,
    "app.main/main!",
    "quote $ defn main! () (let ((box (ValidBox :n @*counter))) (println (box .show)) &unit)",
    "quote $ Fn (-> Unit) (:features :io :state)",
  );
  for boundary in ["component", "native"] {
    let valid_out = calcit(
      &[
        base_snapshot.to_str().expect("utf8 path"),
        "wasi",
        "--boundary",
        boundary,
        "--check-only",
      ],
      &output,
    );
    assert!(
      valid_out.status.success(),
      "top-level nominal defs + (:impls) + defref must pass WASI --boundary {boundary}: {}",
      String::from_utf8_lossy(&valid_out.stderr)
    );
  }

  for (name, code, schema, expected_substrings) in cases {
    let case_snapshot = dir.path().join(format!("{name}.cirru"));
    fs::copy(&base_snapshot, &case_snapshot).expect("copy base snapshot");
    edit(&case_snapshot, "app.main/main!", code, schema);

    for boundary in ["component", "native"] {
      let run_a = calcit(
        &[
          case_snapshot.to_str().expect("utf8 path"),
          "wasi",
          "--boundary",
          boundary,
          "--check-only",
        ],
        &output,
      );
      let run_b = calcit(
        &[
          case_snapshot.to_str().expect("utf8 path"),
          "wasi",
          "--boundary",
          boundary,
          "--check-only",
        ],
        &output,
      );
      assert!(!run_a.status.success(), "{name} on --boundary {boundary} must fail");
      let stderr_a = String::from_utf8_lossy(&run_a.stderr);
      let stderr_b = String::from_utf8_lossy(&run_b.stderr);
      assert_eq!(
        stderr_a, stderr_b,
        "{name} diagnostic must be deterministic on --boundary {boundary}"
      );
      for expected in expected_substrings {
        assert!(
          stderr_a.contains(expected),
          "{name} (--boundary {boundary}) expected `{expected}` in stderr:\n{stderr_a}"
        );
      }
      assert!(!output.join("program.wasm").exists());
    }
  }

  // Verify `--world http --boundary component --check-only` also enforces the WASI profile.
  let http_snapshot = dir.path().join("http-profile.cirru");
  fs::copy("tests/fixtures/wasi-http-proxy.cirru", &http_snapshot).expect("copy http fixture");
  edit(
    &http_snapshot,
    "app.main/bump-hits!",
    "quote $ defn bump-hits! () (let ((cell (ref 1))) (reset! cell 2) @cell)",
    "quote $ Fn (-> Number) (:features :state)",
  );
  let http_err = calcit(
    &[
      http_snapshot.to_str().expect("utf8 path"),
      "wasi",
      "--world",
      "http",
      "--boundary",
      "component",
      "--check-only",
    ],
    &output,
  );
  assert!(!http_err.status.success(), "WASI HTTP must reject reachable local mutable ref");
  let http_stderr = String::from_utf8_lossy(&http_err.stderr);
  assert!(
    http_stderr.contains("E_WASI_COMMAND_DEPENDENCY") && http_stderr.contains("local mutable `ref`"),
    "{http_stderr}"
  );
}
