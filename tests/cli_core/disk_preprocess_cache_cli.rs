use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;

use tempfile::TempDir;

const MOD_B_SNAPSHOT: &str = r#"
{} (:about "|Leaf dependency module B") (:package |dep-b) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:init-fn |dep-b.math/noop!) (:reload-fn |dep-b.math/noop!) (:mode :native) (:modules $ [])
  :files $ {}
    |dep-b.math $ %{} :FileEntry
      :defs $ {}
        |Point $ %{} :CodeEntry (:doc |)
          :code $ quote
            defstruct Point (:x Number) (:y Number)
        |add-pair $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn add-pair (a b) (+ a b)
        |point-sum $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn dep-b.math/Point (-> Number)
          :code $ quote
            defn point-sum (p)
              + (:x p) (:y p)
        |noop! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn noop! () &unit
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote (ns dep-b.math)
"#;

const MOD_A_SNAPSHOT: &str = r#"
{} (:about "|Intermediate dependency module A") (:package |dep-a) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:init-fn |dep-a.core/noop!) (:reload-fn |dep-a.core/noop!) (:mode :native)
      :modules $ [] |dep-b/
  :files $ {}
    |dep-a.core $ %{} :FileEntry
      :defs $ {}
        |double-sum $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn double-sum (x y)
              let
                  s $ add-pair x y
                * s 2
        |make-and-sum $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn make-and-sum (x y)
              let
                  p $ Point :x x :y y
                point-sum p
        |noop! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn noop! () &unit
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote
          ns dep-a.core
            :require
              dep-b.math :refer $ Point add-pair point-sum
"#;

const APP_SNAPSHOT: &str = r#"
{} (:about "|Multi-dependency test app") (:package |demo-app) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:init-fn |demo-app.main/main!) (:reload-fn |demo-app.main/reload!) (:mode :native)
      :modules $ [] |dep-a/
  :files $ {}
    |demo-app.main $ %{} :FileEntry
      :defs $ {}
        |compute $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn compute (a b)
              + (double-sum a b) (make-and-sum a b)
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              let
                  _ $ compute 3 4
                , &unit
        |reload! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn reload! () &unit
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote
          ns demo-app.main
            :require
              dep-a.core :refer $ double-sum make-and-sum
"#;

fn create_multi_dep_project() -> (TempDir, PathBuf, PathBuf) {
  let dir = TempDir::new().expect("create tempdir");
  let modules_dir = dir.path().join(".calcit").join("modules");
  let mod_a_dir = modules_dir.join("dep-a");
  let mod_b_dir = modules_dir.join("dep-b");
  fs::create_dir_all(&mod_a_dir).expect("create dep-a dir");
  fs::create_dir_all(&mod_b_dir).expect("create dep-b dir");
  let mod_b_path = mod_b_dir.join("calcit.cirru");
  fs::write(&mod_b_path, MOD_B_SNAPSHOT).expect("write dep-b");
  fs::write(mod_a_dir.join("calcit.cirru"), MOD_A_SNAPSHOT).expect("write dep-a");
  let app_path = dir.path().join("calcit.cirru");
  fs::write(&app_path, APP_SNAPSHOT).expect("write app");
  (dir, app_path, mod_b_path)
}

fn run_calcit(args: &[&str], extra_envs: &[(&str, &str)]) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
  cmd
    .env("NO_COLOR", "1")
    .env_remove("CALCIT_NO_DISK_CACHE")
    .env_remove("CALCIT_CACHE_DIR")
    .arg("--tips-level")
    .arg("none")
    .args(args);
  for (k, v) in extra_envs {
    cmd.env(k, v);
  }
  cmd.output().expect("spawn calcit")
}

fn strip_check_timing(stdout: &str) -> String {
  stdout
    .lines()
    .map(|line| {
      if let Some(prefix) = line.strip_suffix("ms)")
        && let Some((before, _)) = prefix.rsplit_once(" (")
        && before.contains("Check passed")
      {
        format!("{before} (<TIME>)")
      } else {
        line.to_owned()
      }
    })
    .collect::<Vec<_>>()
    .join("\n")
}

fn list_cache_files(project_dir: &Path) -> Vec<String> {
  let cache_dir = project_dir.join(".calcit").join("cache");
  let Ok(entries) = fs::read_dir(&cache_dir) else {
    return vec![];
  };
  let mut names: Vec<String> = entries
    .filter_map(|e| e.ok())
    .map(|e| e.file_name().to_string_lossy().into_owned())
    .collect();
  names.sort();
  names
}

#[test]
fn disk_cache_cold_vs_warm_equivalence_and_invalidation() {
  let (dir, app_path, mod_b_path) = create_multi_dep_project();
  let app_str = app_path.to_str().expect("utf-8 app path");

  // 1. Cold --check-only populates both mod-snap-* and dep-prep-* cache files.
  let cold = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(
    cold.status.success(),
    "cold check-only failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&cold.stdout),
    String::from_utf8_lossy(&cold.stderr)
  );
  let files_after_cold = list_cache_files(dir.path());
  assert!(
    files_after_cold.iter().any(|f| f.starts_with("mod-snap-") && f.ends_with(".rmp")),
    "expected mod-snap cache file, found: {files_after_cold:?}"
  );
  assert!(
    files_after_cold.iter().any(|f| f.starts_with("dep-prep-") && f.ends_with(".rmp")),
    "expected dep-prep cache file, found: {files_after_cold:?}"
  );
  assert!(
    !files_after_cold.iter().any(|f| f.ends_with(".tmp")),
    "unexpected temp file left in cache: {files_after_cold:?}"
  );

  // 2. Warm --check-only produces identical stdout (modulo timing) and exit code.
  let warm = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(warm.status.success(), "warm check-only failed");
  assert_eq!(
    strip_check_timing(&String::from_utf8_lossy(&cold.stdout)),
    strip_check_timing(&String::from_utf8_lossy(&warm.stdout)),
    "cold vs warm --check-only stdout differed"
  );

  // 3. Query commands produce byte-for-byte identical EDN output cold vs warm.
  let q_cold = run_calcit(
    &[app_str, "query", "def", "dep-b.math/point-sum", "--format", "edn"],
    &[("CALCIT_NO_DISK_CACHE", "1")],
  );
  let q_warm = run_calcit(&[app_str, "query", "def", "dep-b.math/point-sum", "--format", "edn"], &[]);
  assert!(q_cold.status.success() && q_warm.status.success());
  assert_eq!(q_cold.stdout, q_warm.stdout, "cold vs warm query def --format edn differed");

  // 4. Policy flag change (`--static-core`) creates a distinct preprocess bucket cleanly.
  let static_core_out = run_calcit(&[app_str, "--check-only", "--static-core"], &[]);
  assert!(
    static_core_out.status.success(),
    "static-core check-only failed:\n{}",
    String::from_utf8_lossy(&static_core_out.stderr)
  );
  let files_after_policy = list_cache_files(dir.path());
  let prep_count = files_after_policy.iter().filter(|f| f.starts_with("dep-prep-")).count();
  assert!(
    prep_count >= 2,
    "expected distinct dep-prep bucket for --static-core, found: {files_after_policy:?}"
  );

  // 5. Modifying transitive dependency dep-b invalidates cache immediately and catches a new type error.
  let broken_mod_b = MOD_B_SNAPSHOT.replace("(+ a b)", "(+ a |bad-str)");
  fs::write(&mod_b_path, broken_mod_b).expect("write broken dep-b");
  let invalidated = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(
    !invalidated.status.success(),
    "modified broken dep-b should have invalidated cache and failed --check-only"
  );

  // Restore dep-b and verify recovery.
  fs::write(&mod_b_path, MOD_B_SNAPSHOT).expect("restore dep-b");
  let recovered = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(recovered.status.success(), "restored dep-b should pass --check-only");
}

#[test]
fn disk_cache_corrupt_files_fall_back_silently() {
  let (dir, app_path, _) = create_multi_dep_project();
  let app_str = app_path.to_str().expect("utf-8 app path");

  let cold = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(cold.status.success());

  // Corrupt every file in .calcit/cache/ with invalid garbage bytes.
  let cache_dir = dir.path().join(".calcit").join("cache");
  let mut corrupted_count = 0;
  for entry in fs::read_dir(&cache_dir).expect("read cache dir") {
    let path = entry.expect("entry").path();
    if path.is_file() {
      fs::write(&path, b"\xff\x00corrupt-cache-garbage-bytes").expect("corrupt file");
      corrupted_count += 1;
    }
  }
  assert!(corrupted_count >= 2, "expected at least 2 cache files to corrupt");

  // Run --check-only and structured query --format edn; both must succeed cleanly with zero stdout pollution.
  let after_corrupt = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(
    after_corrupt.status.success(),
    "corrupt cache should fall back cleanly:\n{}",
    String::from_utf8_lossy(&after_corrupt.stderr)
  );
  assert_eq!(
    strip_check_timing(&String::from_utf8_lossy(&cold.stdout)),
    strip_check_timing(&String::from_utf8_lossy(&after_corrupt.stdout))
  );

  let q_after_corrupt = run_calcit(&[app_str, "query", "ns", "--format", "edn"], &[]);
  assert!(q_after_corrupt.status.success());
  let stdout_str = String::from_utf8_lossy(&q_after_corrupt.stdout);
  assert!(
    cirru_edn::parse(&stdout_str).is_ok(),
    "structured query stdout must remain valid Cirru EDN after corrupt cache fallback:\n{stdout_str}"
  );
}

#[test]
fn disk_cache_opt_out_env_bypasses_cache() {
  let (dir, app_path, _) = create_multi_dep_project();
  let app_str = app_path.to_str().expect("utf-8 app path");

  let out = run_calcit(&[app_str, "--check-only"], &[("CALCIT_NO_DISK_CACHE", "1")]);
  assert!(out.status.success(), "opt-out check-only failed");
  assert!(
    list_cache_files(dir.path()).is_empty(),
    "CALCIT_NO_DISK_CACHE=1 must not create any cache files"
  );
}

#[test]
fn disk_cache_concurrent_cli_invocations_are_safe() {
  let (dir, app_path, _) = create_multi_dep_project();
  let app_str = app_path.to_string_lossy().into_owned();

  let handles: Vec<_> = (0..4)
    .map(|_| {
      let app = app_str.clone();
      thread::spawn(move || run_calcit(&[&app, "--check-only"], &[]))
    })
    .collect();

  for handle in handles {
    let out = handle.join().expect("thread join");
    assert!(
      out.status.success(),
      "concurrent check-only failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&out.stdout),
      String::from_utf8_lossy(&out.stderr)
    );
  }

  let files = list_cache_files(dir.path());
  assert!(
    !files.iter().any(|f| f.ends_with(".tmp")),
    "no staging .tmp files should remain after concurrent runs: {files:?}"
  );
}

const MULTI_NS_PROJECT_SNAPSHOT: &str = r#"
{} (:about "|Multi-namespace project without external deps") (:package |proj) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:init-fn |proj.main/main!) (:reload-fn |proj.main/reload!) (:mode :native) (:modules $ [])
  :files $ {}
    |proj.leaf $ %{} :FileEntry
      :defs $ {}
        |Vec2 $ %{} :CodeEntry (:doc |)
          :code $ quote
            defstruct Vec2 (:x Number) (:y Number)
        |add-leaf $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn add-leaf (a b) (+ a b)
        |vec-sum $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn proj.leaf/Vec2 (-> Number)
          :code $ quote
            defn vec-sum (v) (+ (:x v) (:y v))
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote (ns proj.leaf)
    |proj.mid $ %{} :FileEntry
      :defs $ {}
        |use-leaf $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number Number (-> Number)
          :code $ quote
            defn use-leaf (x y)
              let
                  v $ Vec2 :x x :y y
                + (add-leaf x y) (vec-sum v)
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote
          ns proj.mid
            :require
              proj.leaf :refer $ Vec2 add-leaf vec-sum
    |proj.sibling $ %{} :FileEntry
      :defs $ {}
        |sib-calc $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number (-> Number)
          :code $ quote
            defn sib-calc (n) (* n 10)
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote (ns proj.sibling)
    |proj.main $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              let
                  _ $ + (use-leaf 2 3) (sib-calc 4)
                , &unit
        |reload! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn reload! () &unit
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote
          ns proj.main
            :require
              proj.mid :refer $ use-leaf
              proj.sibling :refer $ sib-calc
"#;

#[test]
fn project_ns_disk_cache_cold_vs_warm_and_targeted_invalidation() {
  let dir = TempDir::new().expect("create tempdir");
  let app_path = dir.path().join("calcit.cirru");
  fs::write(&app_path, MULTI_NS_PROJECT_SNAPSHOT).expect("write multi-ns project");
  let app_str = app_path.to_str().expect("utf-8 app path");

  // 1. Cold --check-only populates one proj-prep-*.rmp per project namespace (4 total).
  let cold = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(
    cold.status.success(),
    "cold check-only failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&cold.stdout),
    String::from_utf8_lossy(&cold.stderr)
  );
  let files_after_cold: Vec<String> = list_cache_files(dir.path())
    .into_iter()
    .filter(|f| f.starts_with("proj-prep-") && f.ends_with(".rmp"))
    .collect();
  assert_eq!(
    files_after_cold.len(),
    4,
    "expected 4 proj-prep cache files (leaf, mid, sibling, main), found: {files_after_cold:?}"
  );

  // 2. Warm --check-only produces identical output and creates no new cache files.
  let warm = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(warm.status.success(), "warm check-only failed");
  assert_eq!(
    strip_check_timing(&String::from_utf8_lossy(&cold.stdout)),
    strip_check_timing(&String::from_utf8_lossy(&warm.stdout)),
    "cold vs warm --check-only stdout differed"
  );
  let files_after_warm: Vec<String> = list_cache_files(dir.path())
    .into_iter()
    .filter(|f| f.starts_with("proj-prep-") && f.ends_with(".rmp"))
    .collect();
  assert_eq!(files_after_cold, files_after_warm, "warm run should reuse exact cache files");

  // 3. Query commands produce byte-for-byte identical EDN output cold vs warm.
  let q_cold = run_calcit(
    &[app_str, "query", "def", "proj.mid/use-leaf", "--format", "edn"],
    &[("CALCIT_NO_DISK_CACHE", "1")],
  );
  let q_warm = run_calcit(&[app_str, "query", "def", "proj.mid/use-leaf", "--format", "edn"], &[]);
  assert!(q_cold.status.success() && q_warm.status.success());
  assert_eq!(q_cold.stdout, q_warm.stdout, "cold vs warm query def --format edn differed");

  // 4. Editing 1 leaf project namespace invalidates ONLY leaf + reverse dependents (mid, main = 3 new files),
  //    while independent sibling remains a cache hit (total = 4 + 3 = 7, not 8).
  let edited_leaf = MULTI_NS_PROJECT_SNAPSHOT.replace("(+ a b)", "(+ a b 1)");
  fs::write(&app_path, &edited_leaf).expect("write edited leaf");
  let after_edit = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(
    after_edit.status.success(),
    "check-only after leaf edit failed:\n{}",
    String::from_utf8_lossy(&after_edit.stderr)
  );
  let files_after_edit: Vec<String> = list_cache_files(dir.path())
    .into_iter()
    .filter(|f| f.starts_with("proj-prep-") && f.ends_with(".rmp"))
    .collect();
  assert_eq!(
    files_after_edit.len(),
    7,
    "editing proj.leaf should invalidate only leaf/mid/main (3 new files) while proj.sibling hits cache; found: {files_after_edit:?}"
  );

  // 5. Introducing a type error in proj.leaf invalidates cache immediately and fails --check-only.
  let broken_leaf = MULTI_NS_PROJECT_SNAPSHOT.replace("(+ a b)", "(+ a |not-a-number)");
  fs::write(&app_path, &broken_leaf).expect("write broken leaf");
  let broken = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(!broken.status.success(), "broken proj.leaf must fail --check-only");

  // Restore original and verify clean recovery.
  fs::write(&app_path, MULTI_NS_PROJECT_SNAPSHOT).expect("restore project");
  let restored = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(restored.status.success(), "restored project should pass --check-only");
}

#[test]
fn project_ns_disk_cache_never_serves_error_or_warning_namespaces_as_clean() {
  let dir = TempDir::new().expect("create tempdir");
  let app_path = dir.path().join("calcit.cirru");
  let broken_project = MULTI_NS_PROJECT_SNAPSHOT.replace("(+ a b)", "(+ a |oops)");
  fs::write(&app_path, &broken_project).expect("write broken project");
  let app_str = app_path.to_str().expect("utf-8 app path");

  // Run twice: error-producing namespaces must never be cached as clean.
  let run1 = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(!run1.status.success(), "first run with type error must fail");
  let run2 = run_calcit(&[app_str, "--check-only"], &[]);
  assert!(!run2.status.success(), "second run with type error must still fail");
  assert_eq!(run1.status.code(), run2.status.code());
  assert_eq!(
    String::from_utf8_lossy(&run1.stderr),
    String::from_utf8_lossy(&run2.stderr),
    "cold vs warm error diagnostics must be identical"
  );
  // Only proj.sibling (if reached) could be cached; proj.leaf / proj.mid / proj.main must not all be cached.
  let cached_files: Vec<String> = list_cache_files(dir.path())
    .into_iter()
    .filter(|f| f.starts_with("proj-prep-") && f.ends_with(".rmp"))
    .collect();
  assert!(
    cached_files.len() <= 1,
    "error-producing namespaces must not be persisted to disk; found: {cached_files:?}"
  );
}

const TAGGED_TESTS_PROJECT_SNAPSHOT: &str = r#"
{} (:about "|tagged tests project") (:package |proj) (:version |0.1.0)
  :entries $ {}
    :default $ {} (:init-fn |proj.main/main!) (:reload-fn |proj.main/main!) (:mode :native) (:modules $ [])
  :files $ {}
    |proj.main $ %{} :FileEntry
      :defs $ {}
        |alpha $ %{} :CodeEntry (:doc |)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :code $ quote
            defn alpha () 1
          :tests $ []
            {} (:name |alpha-tag)
              :tags $ #{} :tag-alpha
              :code $ quote
                do (println |ran-alpha-test) (assert= (alpha) 1)
        |beta $ %{} :CodeEntry (:doc |)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :code $ quote
            defn beta () 2
          :tests $ []
            {} (:name |beta-tag)
              :tags $ #{} :tag-beta
              :code $ quote
                do (println |ran-beta-test) (assert= (beta) 2)
        |main! $ %{} :CodeEntry (:doc |)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :code $ quote
            defn main! ()
              let ((_ (+ (alpha) (beta)))) &unit
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote (ns proj.main)
"#;

#[test]
fn project_ns_disk_cache_does_not_collide_synthetic_tagged_tests() {
  let dir = TempDir::new().expect("create tempdir");
  let app_path = dir.path().join("calcit.cirru");
  fs::write(&app_path, TAGGED_TESTS_PROJECT_SNAPSHOT).expect("write tagged tests project");
  let app_str = app_path.to_str().expect("utf-8 app path");

  // Run filtered `calcit test --tag tag-alpha` first, which synthesizes `&calcit:test:0`
  // into `proj.main` and populates the project namespace disk cache.
  let run_alpha = run_calcit(&[app_str, "test", "--tag", "tag-alpha", "--require-match"], &[]);
  assert!(
    run_alpha.status.success(),
    "alpha test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&run_alpha.stdout),
    String::from_utf8_lossy(&run_alpha.stderr)
  );
  let alpha_stdout = String::from_utf8_lossy(&run_alpha.stdout);
  assert!(
    alpha_stdout.contains("ran-alpha-test") && !alpha_stdout.contains("ran-beta-test"),
    "expected only alpha test output, got:\n{alpha_stdout}"
  );

  // Immediately run `calcit test --tag tag-beta` against the warm disk cache; its synthetic
  // `&calcit:test:0` must execute beta's body, never alpha's cached synthetic body.
  let run_beta = run_calcit(&[app_str, "test", "--tag", "tag-beta", "--require-match"], &[]);
  assert!(
    run_beta.status.success(),
    "beta test failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&run_beta.stdout),
    String::from_utf8_lossy(&run_beta.stderr)
  );
  let beta_stdout = String::from_utf8_lossy(&run_beta.stdout);
  assert!(
    beta_stdout.contains("ran-beta-test") && !beta_stdout.contains("ran-alpha-test"),
    "expected only beta test output (no synthetic test cache collision), got:\n{beta_stdout}"
  );
}
