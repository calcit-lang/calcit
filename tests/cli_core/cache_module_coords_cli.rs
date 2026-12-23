use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit_with_cache(home: &Path, cache_dir: Option<&Path>, args: &[&str]) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
  cmd
    .env("HOME", home)
    .env_remove("XDG_CONFIG_HOME")
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .args(args);
  match cache_dir {
    Some(dir) => {
      cmd.env("CALCIT_MODULE_CACHE", dir);
    }
    None => {
      cmd.env_remove("CALCIT_MODULE_CACHE");
    }
  }
  cmd.output().expect("Calcit CLI should run")
}

#[allow(clippy::too_many_arguments)]
fn write_cached_module(
  cache_root: &Path,
  owner: &str,
  repo: &str,
  package: &str,
  commit: &str,
  reference: &str,
  subfile: &str,
  ns: &str,
  fn_name: &str,
  body: &str,
  require_line: Option<&str>,
  modules_cirru: &str,
  deps_cirru: Option<&str>,
) {
  let rev_dir = cache_root.join("git").join(owner).join(repo).join(commit);
  let source_dir = rev_dir.join("source");
  let target_file = source_dir.join(subfile);
  if let Some(parent) = target_file.parent() {
    fs::create_dir_all(parent).expect("create cached module parent dir");
  }
  fs::write(
    rev_dir.join("metadata.txt"),
    format!("repository = {owner}/{repo}\nreference = {reference}\ncommit = {commit}\n"),
  )
  .expect("write metadata.txt");

  let ns_code = match require_line {
    Some(req) => format!("ns {ns}\n          :require\n            {req}"),
    None => format!("ns {ns}"),
  };
  let snapshot = format!(
    r#"{{}} (:package |{package})
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{fn_name}) (:mode :native) (:reload-fn '{ns}/{fn_name})
      :feature-policy $ {{}}
      :modules $ {modules_cirru}
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
        '{fn_name} $ %{{}} 'CodeEntry (:doc "|cached helper from {owner}/{repo}@{reference}")
          :code $ quote $ defn {fn_name} (x) {body}
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ {ns_code}
"#
  );
  fs::write(target_file, snapshot).expect("write cached snapshot");
  if let Some(deps) = deps_cirru {
    fs::write(source_dir.join("deps.cirru"), deps).expect("write cached deps.cirru");
  }
}

#[test]
fn standalone_snapshot_resolves_tag_sha_subfile_and_transitive_deps_from_module_cache() {
  let dir = tempfile::tempdir().expect("tempdir");
  let script_dir = dir.path().join("bin");
  let cache_dir = dir.path().join("module-caches");
  fs::create_dir_all(&script_dir).expect("create script dir");

  let leaf_sha = "1111111111111111111111111111111111111111";
  let lib_sha = "2222222222222222222222222222222222222222";
  let sha_only_commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

  // Transitive leaf dependency cached under org/leaf@0.2.0
  write_cached_module(
    &cache_dir,
    "org",
    "leaf",
    "leaf",
    leaf_sha,
    "0.2.0",
    "calcit.cirru",
    "leaf.core",
    "add-two",
    "(&+ x 2)",
    None,
    "[]",
    None,
  );

  // Cached module org/lib@0.1.0 with transitive dependency via its own deps.cirru
  // (plus a dev-dependency that must NOT be auto-mounted)
  write_cached_module(
    &cache_dir,
    "org",
    "lib",
    "lib",
    lib_sha,
    "0.1.0",
    "calcit.cirru",
    "lib.core",
    "add-ten",
    "(&+ (add-two x) 8)",
    Some("leaf.core :refer $ add-two"),
    "[]",
    Some("{} (:version |0.1.0)\n  :dependencies $ {} (|org/leaf |0.2.0)\n  :dev-dependencies $ {} (|org/not-installed-dev |9.9.9)\n"),
  );

  // Custom subfile inside org/lib@0.1.0
  write_cached_module(
    &cache_dir,
    "org",
    "lib",
    "lib-sub",
    lib_sha,
    "0.1.0",
    "extra/sub.cirru",
    "lib.sub",
    "double-it",
    "(&* x 2)",
    None,
    "[]",
    None,
  );

  // Commit-SHA addressed module (no tag needed when addressed by 40-char SHA)
  write_cached_module(
    &cache_dir,
    "org",
    "pinned",
    "pinned",
    sha_only_commit,
    "main",
    "calcit.cirru",
    "pinned.core",
    "add-hundred",
    "(&+ x 100)",
    None,
    "[]",
    None,
  );

  // Standalone snapshot with NO sibling deps.cirru and NO .calcit/modules/
  let script_snapshot = format!(
    r#"{{}} (:package |my-tool)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'my-tool.main/main!) (:mode :native) (:reload-fn 'my-tool.main/main!)
      :feature-policy $ {{}}
      :modules $ [] |org/lib@0.1.0 |org/lib@0.1.0/extra/sub.cirru |org/pinned@{sha_only_commit}
      :type-slots $ {{}}
  :files $ {{}}
    'my-tool.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((v (add-hundred (double-it (add-ten 5)))))
              assert= 130 v
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns my-tool.main
          :require
            lib.core :refer $ add-ten
            lib.sub :refer $ double-it
            pinned.core :refer $ add-hundred
"#
  );
  let script_path = script_dir.join("my-tool.cirru");
  fs::write(&script_path, script_snapshot).expect("write standalone script snapshot");
  assert!(!script_dir.join("deps.cirru").exists());
  assert!(!script_dir.join(".calcit/modules").exists());

  let snap = script_path.to_str().unwrap();

  // 1. --check-only
  let check_out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[snap, "--check-only"]);
  assert!(
    check_out.status.success(),
    "check-only failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr)
  );

  // 2. --check-only --incremental (verifies analysis_cache + disk_cache)
  let inc_out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[snap, "--check-only", "--incremental"]);
  assert!(
    inc_out.status.success(),
    "check-only --incremental failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&inc_out.stdout),
    String::from_utf8_lossy(&inc_out.stderr)
  );

  // 3. Native run
  let run_out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[snap]);
  assert!(
    run_out.status.success(),
    "native run failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&run_out.stdout),
    String::from_utf8_lossy(&run_out.stderr)
  );

  // 4. `query def` against cached module definition
  let query_out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[snap, "query", "def", "lib.core/add-ten"]);
  assert!(
    query_out.status.success(),
    "query def failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&query_out.stdout),
    String::from_utf8_lossy(&query_out.stderr)
  );
  let query_stdout = String::from_utf8_lossy(&query_out.stdout);
  assert!(
    query_stdout.contains("cached helper from org/lib@0.1.0"),
    "expected doc from cached module in query def output:\n{query_stdout}"
  );

  // 5. `config modules` lists resolved packages
  let cfg_out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[snap, "config", "modules"]);
  assert!(
    cfg_out.status.success(),
    "config modules failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&cfg_out.stdout),
    String::from_utf8_lossy(&cfg_out.stderr)
  );
  let cfg_stdout = String::from_utf8_lossy(&cfg_out.stdout);
  assert!(cfg_stdout.contains("org/lib@0.1.0"), "stdout:\n{cfg_stdout}");
  assert!(!cfg_stdout.contains("(failed)"), "stdout:\n{cfg_stdout}");
}

#[test]
fn default_home_module_cache_resolves_without_env_override() {
  let dir = tempfile::tempdir().expect("tempdir");
  let home = dir.path().join("home");
  let script_dir = dir.path().join("scripts");
  let default_cache = home.join(".config/calcit/module-caches");
  fs::create_dir_all(&script_dir).expect("create script dir");

  write_cached_module(
    &default_cache,
    "calcit-lang",
    "demo-util",
    "demo-util",
    "3333333333333333333333333333333333333333",
    "0.3.0",
    "calcit.cirru",
    "demo-util.core",
    "inc-five",
    "(&+ x 5)",
    None,
    "[]",
    None,
  );

  let script_snapshot = r#"{} (:package |home-cache-script)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'home-cache-script.main/main!) (:mode :native) (:reload-fn 'home-cache-script.main/main!)
      :feature-policy $ {}
      :modules $ [] |calcit-lang/demo-util@0.3.0
      :type-slots $ {}
  :files $ {}
    'home-cache-script.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= 12 (inc-five 7)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns home-cache-script.main
          :require
            demo-util.core :refer $ inc-five
"#;
  let script_path = script_dir.join("tool.cirru");
  fs::write(&script_path, script_snapshot).expect("write script");

  let out = run_calcit_with_cache(&home, None, &[script_path.to_str().unwrap()]);
  assert!(
    out.status.success(),
    "default home cache resolution failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
}

#[test]
fn missing_cached_module_reports_actionable_caps_download_error() {
  let dir = tempfile::tempdir().expect("tempdir");
  let cache_dir = dir.path().join("empty-cache");
  fs::create_dir_all(&cache_dir).expect("create empty cache");

  let script_snapshot = r#"{} (:package |missing-mod-script)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'missing-mod-script.main/main!) (:mode :native) (:reload-fn 'missing-mod-script.main/main!)
      :feature-policy $ {}
      :modules $ [] |calcit-lang/calcit-command@0.1.0
      :type-slots $ {}
  :files $ {}
    'missing-mod-script.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () nil
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns missing-mod-script.main
"#;
  let script_path = dir.path().join("tool.cirru");
  fs::write(&script_path, script_snapshot).expect("write script");

  let out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[script_path.to_str().unwrap(), "--check-only"]);
  assert!(!out.status.success(), "missing cached module should fail");
  let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
  assert!(
    combined.contains("caps download calcit-lang/calcit-command@0.1.0"),
    "expected actionable caps download hint, got:\n{combined}"
  );
}

#[test]
fn path_traversal_module_coordinates_are_rejected() {
  let dir = tempfile::tempdir().expect("tempdir");
  let cache_dir = dir.path().join("cache");
  fs::create_dir_all(&cache_dir).expect("create cache");

  for bad_coord in ["../foo@0.1.0", "org/repo@../x", "org/repo@0.1.0/../escape.cirru"] {
    let script_snapshot = format!(
      r#"{{}} (:package |bad-coord)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'bad-coord.main/main!) (:mode :native) (:reload-fn 'bad-coord.main/main!)
      :feature-policy $ {{}}
      :modules $ [] |{bad_coord}
      :type-slots $ {{}}
  :files $ {{}}
    'bad-coord.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () nil
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns bad-coord.main
"#
    );
    let script_path = dir.path().join("bad.cirru");
    fs::write(&script_path, script_snapshot).expect("write bad script");

    let out = run_calcit_with_cache(dir.path(), Some(&cache_dir), &[script_path.to_str().unwrap(), "--check-only"]);
    assert!(!out.status.success(), "expected traversal coordinate `{bad_coord}` to fail");
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
      combined.contains("Invalid versioned module coordinate"),
      "expected invalid coordinate error for `{bad_coord}`, got:\n{combined}"
    );
  }
}
