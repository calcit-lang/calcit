use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TestDir(PathBuf);

impl TestDir {
  fn create() -> Self {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).expect("system clock").as_nanos();
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-macro-purity-{}-{stamp}-{id}", std::process::id()));
    fs::create_dir_all(&path).expect("create temp test dir");
    Self(path)
  }

  fn write_snapshot(&self, body_defs: &str) -> PathBuf {
    let snapshot = self.0.join("calcit.cirru");
    let content = format!(
      r#"
{{}}
  :about "|Test snapshot"
  :package |app
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'app.main
    %{{}} 'FileEntry
      :defs $ {{}}
{body_defs}
        'reload! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    );
    fs::write(&snapshot, content).expect("write test snapshot");
    snapshot
  }

  fn run_calcit(&self, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_calcit"))
      .current_dir(&self.0)
      .args(args)
      .output()
      .expect("execute calcit binary")
  }
}

impl Drop for TestDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

#[test]
fn defmacro_rejects_impure_effects_with_e_macro_impure_effect() {
  let cases = [
    ("write-file", "defmacro bad-write () (write-file |out.txt |hi) (quote &unit)"),
    ("get-env", "defmacro bad-env () (get-env |HOME) (quote &unit)"),
    ("unix-time-ms", "defmacro bad-clock () (unix-time-ms) (quote &unit)"),
    ("reset!", "defmacro bad-reset () (let ((r (ref 0))) (reset! r 1) (quote &unit))"),
  ];

  for (label, macro_code) in cases {
    let dir = TestDir::create();
    let snapshot = dir.write_snapshot(&format!(
      r#"        'bad-macro $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ {macro_code}
          :examples $ []
          :schema $ quote $ Macro (-> (Expr Unit))
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (bad-macro)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#
    ));
    let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
    assert!(
      !output.status.success(),
      "case {label} should fail check-only; stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(
      combined.contains("E_MACRO_IMPURE_EFFECT"),
      "case {label} must report E_MACRO_IMPURE_EFFECT, got:\n{combined}"
    );
  }
}

#[test]
fn defmacro_allows_quasiquote_runtime_write_file_template() {
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'emit-write $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro emit-write (path content)
            quasiquote $ write-file ~path ~content
          :examples $ []
          :schema $ quote $ Macro (Expr String) (Expr String) (-> (Expr Unit))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            if false (emit-write |out.txt |hello) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)"#,
  );
  let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(
    output.status.success(),
    "quoted runtime write-file template must be allowed; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

#[test]
fn defmacro_rejects_impure_call_inside_quasiquote_unquote() {
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'bad-unquote $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro bad-unquote ()
            quasiquote $ str |prefix- (~ (get-env |HOME))
          :examples $ []
          :schema $ quote $ Macro (-> (Expr Dynamic))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (bad-unquote) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(
    !output.status.success(),
    "impure unquote inside quasiquote must fail; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    combined.contains("E_MACRO_IMPURE_EFFECT"),
    "expected E_MACRO_IMPURE_EFFECT, got:\n{combined}"
  );
  assert!(combined.contains("get-env"), "expected get-env in diagnostic, got:\n{combined}");
}

#[test]
fn defmacro_read_file_emits_non_blocking_w_macro_impure_read_file_advisory() {
  let dir = TestDir::create();
  fs::write(dir.0.join("sample.txt"), "hello").expect("write sample file");
  let snapshot = dir.write_snapshot(
    r#"        'load-sample $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro load-sample ()
            let ((text (read-file |sample.txt)))
              quasiquote ~text
          :examples $ []
          :schema $ quote $ Macro (-> (Expr String)) (:capabilities :fs-read)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (load-sample))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(
    output.status.success(),
    "read-file in defmacro should remain non-blocking; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    combined.contains("W_MACRO_IMPURE_READ_FILE"),
    "expected W_MACRO_IMPURE_READ_FILE advisory, got:\n{combined}"
  );
  assert!(
    combined.contains("include-text"),
    "expected include-text guidance, got:\n{combined}"
  );
}

#[test]
fn type_error_inside_macro_expansion_reports_macro_and_call_site_provenance() {
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'bad-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro bad-add (x)
            quasiquote $ &+ ~x |oops
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (bad-add 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(
    !output.status.success(),
    "type error inside macro expansion must fail check-only; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    combined.contains("expanded from macro `app.main/bad-add`"),
    "expected macro name provenance, got:\n{combined}"
  );
  assert!(
    combined.contains("app.main/main!"),
    "expected call-site provenance, got:\n{combined}"
  );
}
