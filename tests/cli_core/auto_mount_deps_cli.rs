use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit(home: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("Calcit CLI should run")
}

fn write_dep_module(project_dir: &Path, repo_name: &str, ns: &str, fn_name: &str, ret_val: i64) {
  let mod_dir = project_dir.join(".calcit/modules").join(repo_name);
  fs::create_dir_all(&mod_dir).expect("create module dir");
  let snapshot = format!(
    r#"{{}} (:package |{repo_name})
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{fn_name}) (:mode :native) (:reload-fn '{ns}/{fn_name})
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
        '{fn_name} $ %{{}} 'CodeEntry (:doc "|helper from {repo_name}")
          :code $ quote $ defn {fn_name} (x) (&+ x {ret_val})
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns}
"#
  );
  fs::write(mod_dir.join("calcit.cirru"), snapshot).expect("write dep snapshot");
}

#[test]
fn auto_mounts_deps_cirru_across_check_run_js_test_query_edit_and_config() {
  let dir = tempfile::tempdir().expect("tempdir");
  let project = dir.path();

  write_dep_module(project, "math-lib", "math-lib.core", "add-ten", 10);
  write_dep_module(project, "test-kit", "test-kit.core", "add-hundred", 100);

  fs::write(
    project.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/math-lib |0.1.0)\n  :dev-dependencies $ {} (|calcit-lang/test-kit |0.1.0)\n",
  )
  .expect("write deps.cirru");

  // Note: `:modules` is intentionally empty on `:default` and omitted on `:js-entry`.
  let app_snapshot = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :js-entry $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:target :node) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'compute $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compute (n) (add-ten n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |uses-prod-and-dev-deps)
              :code $ quote $ assert= 115 (test-kit.core/add-hundred (compute 5))
              :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((v (compute 5)))
              assert= 15 v
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            math-lib.core :refer $ add-ten
"#;
  let snapshot_path = project.join("calcit.cirru");
  fs::write(&snapshot_path, app_snapshot).expect("write calcit.cirru");
  let snap = snapshot_path.to_str().unwrap();

  // 1. `calcit --check-only` resolves `:dependencies` with empty `:modules`
  let check_out = run_calcit(project, &[snap, "--check-only"]);
  assert!(
    check_out.status.success(),
    "check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );

  // 2. `calcit --check-only --incremental` (exercises analysis_cache)
  let inc_out = run_calcit(project, &[snap, "--check-only", "--incremental"]);
  assert!(
    inc_out.status.success(),
    "check-only --incremental failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&inc_out.stdout),
    String::from_utf8_lossy(&inc_out.stderr)
  );

  // 3. Native run
  let run_out = run_calcit(project, &[snap]);
  assert!(
    run_out.status.success(),
    "native run failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&run_out.stdout),
    String::from_utf8_lossy(&run_out.stderr)
  );

  // 4. `calcit js` (entry with omitted `:modules`)
  let js_out_dir = project.join("js-out");
  let js_out = run_calcit(
    project,
    &["--entry", "js-entry", snap, "js", "--emit-path", js_out_dir.to_str().unwrap()],
  );
  assert!(
    js_out.status.success(),
    "calcit js failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&js_out.stdout),
    String::from_utf8_lossy(&js_out.stderr)
  );

  // 5. `calcit test` mounts BOTH `:dependencies` and `:dev-dependencies`
  let test_out = run_calcit(project, &[snap, "test"]);
  assert!(
    test_out.status.success(),
    "calcit test failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&test_out.stdout),
    String::from_utf8_lossy(&test_out.stderr)
  );

  // 6. `calcit --check-only --include-tests` mounts BOTH `:dependencies` and `:dev-dependencies`
  let check_tests_out = run_calcit(project, &[snap, "--check-only", "--include-tests"]);
  assert!(
    check_tests_out.status.success(),
    "check-only --include-tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_tests_out.stdout),
    String::from_utf8_lossy(&check_tests_out.stderr)
  );

  // 7. `calcit query def` and `calcit query search --source deps` see auto-mounted dependency
  let query_def_out = run_calcit(project, &[snap, "query", "def", "math-lib.core/add-ten"]);
  assert!(
    query_def_out.status.success(),
    "query def failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&query_def_out.stdout),
    String::from_utf8_lossy(&query_def_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&query_def_out.stdout).contains("add-ten"),
    "query def stdout: {}",
    String::from_utf8_lossy(&query_def_out.stdout)
  );

  let query_search_out = run_calcit(project, &[snap, "query", "search", "add-ten", "--source", "deps"]);
  assert!(
    query_search_out.status.success(),
    "query search failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&query_search_out.stdout),
    String::from_utf8_lossy(&query_search_out.stderr)
  );
  assert!(
    String::from_utf8_lossy(&query_search_out.stdout).contains("math-lib.core/add-ten"),
    "query search stdout: {}",
    String::from_utf8_lossy(&query_search_out.stdout)
  );

  // 8. `calcit config modules` shows auto-mounted module as loaded
  let cfg_out = run_calcit(project, &[snap, "config", "modules", "--format", "json"]);
  assert!(
    cfg_out.status.success(),
    "config modules failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&cfg_out.stdout),
    String::from_utf8_lossy(&cfg_out.stderr)
  );
  let cfg_stdout = String::from_utf8_lossy(&cfg_out.stdout);
  assert!(cfg_stdout.contains("math-lib/"), "config modules stdout: {cfg_stdout}");

  // 9. `calcit edit def` with verification resolves auto-mounted dependency cleanly
  let edit_out = run_calcit(
    project,
    &[
      snap,
      "edit",
      "def",
      "demo.main/compute",
      "--overwrite",
      "--input-format",
      "cirru",
      "--code",
      "quote $ defn compute (n) (add-ten (&+ n 1))",
    ],
  );
  assert!(
    edit_out.status.success(),
    "edit def failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&edit_out.stdout),
    String::from_utf8_lossy(&edit_out.stderr)
  );
}

#[test]
fn dev_dependencies_do_not_leak_into_production_check() {
  let dir = tempfile::tempdir().expect("tempdir");
  let project = dir.path();

  write_dep_module(project, "dev-only-kit", "dev-only-kit.core", "dev-fn", 42);
  fs::write(
    project.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {}\n  :dev-dependencies $ {} (|calcit-lang/dev-only-kit |0.1.0)\n",
  )
  .expect("write deps.cirru");

  let app_snapshot = r#"{} (:package |dev-leak-demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (dev-fn 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            dev-only-kit.core :refer $ dev-fn
"#;
  let snapshot_path = project.join("calcit.cirru");
  fs::write(&snapshot_path, app_snapshot).expect("write calcit.cirru");
  let snap = snapshot_path.to_str().unwrap();

  let prod_out = run_calcit(project, &[snap, "--check-only"]);
  assert!(
    !prod_out.status.success(),
    "production --check-only must not auto-mount :dev-dependencies"
  );
}

#[test]
fn explicit_modules_and_deps_cirru_deduplicate_without_conflicts() {
  let dir = tempfile::tempdir().expect("tempdir");
  let project = dir.path();

  write_dep_module(project, "math-lib", "math-lib.core", "add-ten", 10);
  fs::write(
    project.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/math-lib |0.1.0)\n",
  )
  .expect("write deps.cirru");

  // Legacy project declaring `|math-lib/` in `:modules` AND in `deps.cirru`.
  let app_snapshot = r#"{} (:package |legacy-dedup-demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ [] |math-lib/ |math-lib/calcit.cirru
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= 15 (add-ten 5)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            math-lib.core :refer $ add-ten
"#;
  let snapshot_path = project.join("calcit.cirru");
  fs::write(&snapshot_path, app_snapshot).expect("write calcit.cirru");
  let snap = snapshot_path.to_str().unwrap();

  let check_out = run_calcit(project, &[snap, "--check-only"]);
  assert!(
    check_out.status.success(),
    "legacy deduplicated check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );
}

#[test]
fn missing_deps_cirru_module_reports_actionable_caps_hint() {
  let dir = tempfile::tempdir().expect("tempdir");
  let project = dir.path();

  fs::write(
    project.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/not-installed |0.1.0)\n",
  )
  .expect("write deps.cirru");

  let app_snapshot = r#"{} (:package |missing-dep-demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let snapshot_path = project.join("calcit.cirru");
  fs::write(&snapshot_path, app_snapshot).expect("write calcit.cirru");
  let snap = snapshot_path.to_str().unwrap();

  let out = run_calcit(project, &[snap, "--check-only"]);
  assert!(!out.status.success(), "missing materialized dep must fail");
  let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
  assert!(combined.contains("not-installed/"), "output: {combined}");
  assert!(combined.contains("caps"), "expected caps hint, output: {combined}");
  assert!(
    combined.contains(".calcit/modules/"),
    "expected .calcit/modules/ hint, output: {combined}"
  );
}

#[cfg(feature = "wasm")]
#[test]
fn wasi_codegen_auto_mounts_deps_cirru_with_empty_modules() {
  let dir = tempfile::tempdir().expect("tempdir");
  let project = dir.path();

  write_dep_module(project, "math-lib", "math-lib.core", "add-ten", 10);
  fs::write(
    project.join("deps.cirru"),
    "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/math-lib |0.1.0)\n",
  )
  .expect("write deps.cirru");

  let app_snapshot = r#"{} (:package |wasi-auto-mount-demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= 15 (add-ten 5)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            math-lib.core :refer $ add-ten
"#;
  let snapshot_path = project.join("calcit.cirru");
  fs::write(&snapshot_path, app_snapshot).expect("write calcit.cirru");
  let snap = snapshot_path.to_str().unwrap();
  let wasm_out_dir = project.join("wasm-out");

  let wasi_out = run_calcit(project, &[snap, "wasi", "--emit-path", wasm_out_dir.to_str().unwrap()]);
  assert!(
    wasi_out.status.success(),
    "calcit wasi failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&wasi_out.stdout),
    String::from_utf8_lossy(&wasi_out.stderr)
  );
  assert!(wasm_out_dir.is_dir(), "expected WASI emit directory");
}
