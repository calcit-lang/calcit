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
fn defmacro_rejects_read_file_variants_with_e_macro_impure_read_file() {
  let cases = [
    (
      "read-file",
      r#"defmacro load-sample ()
            let ((text (read-file |sample.txt)))
              quasiquote ~text"#,
      "Macro (-> (Expr String)) (:capabilities :fs-read)",
    ),
    (
      "fs-path:read-text",
      r#"defmacro load-sample ()
            let ((_ (.read-text (fs:path |sample.txt))))
              quote |ok"#,
      "Macro (-> (Expr String)) (:capabilities :fs-read)",
    ),
    (
      "fs-path:read-bytes",
      r#"defmacro load-sample ()
            let ((_ (.read-bytes (fs:path |sample.bin))))
              quote |ok"#,
      "Macro (-> (Expr String)) (:capabilities :fs-read)",
    ),
    (
      "quasiquote-unquote-read-file",
      r#"defmacro load-sample ()
            quasiquote $ str |prefix- (~ (read-file |sample.txt))"#,
      "Macro (-> (Expr Dynamic)) (:capabilities :fs-read)",
    ),
  ];

  for (label, macro_code, schema) in cases {
    let dir = TestDir::create();
    fs::write(dir.0.join("sample.txt"), "hello").expect("write sample text file");
    fs::write(dir.0.join("sample.bin"), [1_u8, 2, 3, 4]).expect("write sample binary file");
    let snapshot = dir.write_snapshot(&format!(
      r#"        'load-sample $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ {macro_code}
          :examples $ []
          :schema $ quote $ {schema}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (load-sample))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#
    ));
    let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
    assert!(
      !output.status.success(),
      "case {label} must fail check-only with E_MACRO_IMPURE_READ_FILE; stdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert!(
      combined.contains("E_MACRO_IMPURE_READ_FILE"),
      "case {label} must report E_MACRO_IMPURE_READ_FILE, got:\n{combined}"
    );
    assert!(
      combined.contains("include-text") && combined.contains("include-bytes"),
      "case {label} must include include-text / include-bytes migration guidance, got:\n{combined}"
    );
  }
}

#[test]
fn defmacro_allows_include_text_and_include_bytes() {
  let dir = TestDir::create();
  fs::write(dir.0.join("sample.txt"), "hello").expect("write sample text file");
  fs::write(dir.0.join("sample.bin"), [1_u8, 2, 3, 4]).expect("write sample binary file");
  let snapshot = dir.write_snapshot(
    r#"        'embedded-summary $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro embedded-summary ()
            let
                text $ include-text |sample.txt
                bytes $ include-bytes |sample.bin
                total $ &+ (.len text) (&buffer:count bytes)
              quasiquote ~total
          :examples $ []
          :schema $ quote $ Macro (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println (embedded-summary)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)"#,
  );
  let check_output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(
    check_output.status.success(),
    "defmacro using include-text / include-bytes must pass check-only; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_output.stdout),
    String::from_utf8_lossy(&check_output.stderr)
  );
  let run_output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap()]);
  assert!(
    run_output.status.success(),
    "defmacro using include-text / include-bytes must run cleanly; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&run_output.stdout),
    String::from_utf8_lossy(&run_output.stderr)
  );
  let stdout = String::from_utf8_lossy(&run_output.stdout);
  assert!(
    stdout.lines().any(|line| line.trim() == "9"),
    "expected 9 (5 chars + 4 bytes) on stdout, got:\n{stdout}"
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

#[test]
fn pure_macro_expansion_cache_hits_across_call_sites_and_matches_runtime() {
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'add-ten $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro add-ten (x)
            quasiquote $ &+ ~x 10
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'helper-a $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn helper-a () (add-ten 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'helper-b $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn helper-b () (add-ten 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                total $ &+ (&+ (helper-a) (helper-b)) (add-ten 5)
              println total
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)"#,
  );
  let output = dir.run_calcit(&["--macro-metrics", "--tips-level", "none", snapshot.to_str().unwrap()]);
  assert!(
    output.status.success(),
    "pure macro program should succeed; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stdout.lines().any(|line| line.trim() == "45"),
    "expected 45 on stdout, got:\n{stdout}"
  );
  let metrics_line = stderr
    .lines()
    .find(|line| line.contains("\"app.main/add-ten\""))
    .unwrap_or_else(|| panic!("expected macro metrics JSON on stderr, got:\n{stderr}"));
  let json_start = metrics_line.find('{').expect("JSON start in macro metrics line");
  let report: serde_json::Value = serde_json::from_str(&metrics_line[json_start..]).expect("parse macro metrics JSON");
  let add_ten = &report["macros"]["app.main/add-ten"];
  assert_eq!(
    add_ten["cacheMisses"].as_u64(),
    Some(1),
    "pure macro across 3 call sites must only miss on the first cold call: {add_ten}"
  );
  assert_eq!(
    add_ten["generalEvaluatorFallbacks"].as_u64(),
    Some(1),
    "pure macro AST evaluator must run only once across all 3 call sites: {add_ten}"
  );
  assert!(
    add_ten["cacheHits"].as_u64().unwrap_or(0) >= 2,
    "repeated pure macro calls must hit cross-call-site cache: {add_ten}"
  );
}

#[test]
fn gensym_macro_never_collides_across_repeated_expansions() {
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'double-once $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro double-once (expr)
            with-gensyms (v)
              quasiquote $ let
                  ~v ~expr
                &+ ~v ~v
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                a $ double-once 7
                b $ double-once 7
                e1 $ format-to-cirru $ macroexpand $ quote $ double-once 7
                e2 $ format-to-cirru $ macroexpand $ quote $ double-once 7
              if (= e1 e2)
                raise "|gensym collision between two expansions"
                do
                  println $ &+ a b
                  , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)"#,
  );
  let output = dir.run_calcit(&["--macro-metrics", "--tips-level", "none", snapshot.to_str().unwrap()]);
  assert!(
    output.status.success(),
    "gensym macro program must succeed without collision; stdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stdout.lines().any(|line| line.trim() == "28"),
    "expected 28 on stdout, got:\n{stdout}"
  );
  let metrics_line = stderr
    .lines()
    .find(|line| line.contains("\"app.main/double-once\""))
    .unwrap_or_else(|| panic!("expected macro metrics JSON on stderr, got:\n{stderr}"));
  let json_start = metrics_line.find('{').expect("JSON start in macro metrics line");
  let report: serde_json::Value = serde_json::from_str(&metrics_line[json_start..]).expect("parse macro metrics JSON");
  let double_once = &report["macros"]["app.main/double-once"];
  assert_eq!(
    double_once["cacheMisses"].as_u64(),
    Some(2),
    "each of the 2 gensym call sites must miss cold instead of sharing across call sites: {double_once}"
  );
  assert_eq!(
    double_once["generalEvaluatorFallbacks"].as_u64(),
    Some(2),
    "both distinct gensym call sites must run the evaluator to preserve unique symbols: {double_once}"
  );
}

#[test]
fn macro_signature_arity_syntax_and_expansion_violations_report_call_site_diagnostics() {
  // 1. Arity violation fails fast at call site with E_MACRO_INPUT_ARITY.
  let dir = TestDir::create();
  let snapshot = dir.write_snapshot(
    r#"        'pair-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro pair-add (a b)
            quasiquote $ &+ ~a ~b
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (pair-add 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output = dir.run_calcit(&["--tips-level", "none", snapshot.to_str().unwrap(), "--check-only"]);
  assert!(!output.status.success(), "bad arity must fail check-only");
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    combined.contains("E_MACRO_INPUT_ARITY"),
    "expected E_MACRO_INPUT_ARITY, got:\n{combined}"
  );
  assert!(
    combined.contains("app.main/pair-add"),
    "expected qualified macro name, got:\n{combined}"
  );
  assert!(combined.contains("app.main/main!"), "expected call-site location, got:\n{combined}");

  // 2. SyntaxSymbol shape violation fails fast with E_MACRO_INPUT_SYNTAX.
  let dir2 = TestDir::create();
  let snapshot2 = dir2.write_snapshot(
    r#"        'bind-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro bind-one (name expr)
            quasiquote $ let ((~name ~expr)) ~name
          :examples $ []
          :schema $ quote $ Macro SyntaxSymbol (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (bind-one 123 456))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output2 = dir2.run_calcit(&["--tips-level", "none", snapshot2.to_str().unwrap(), "--check-only"]);
  assert!(!output2.status.success(), "bad SyntaxSymbol must fail check-only");
  let combined2 = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output2.stdout),
    String::from_utf8_lossy(&output2.stderr)
  );
  assert!(
    combined2.contains("E_MACRO_INPUT_SYNTAX"),
    "expected E_MACRO_INPUT_SYNTAX, got:\n{combined2}"
  );
  assert!(
    combined2.contains("app.main/bind-one"),
    "expected qualified macro name, got:\n{combined2}"
  );
  assert!(
    combined2.contains("app.main/main!"),
    "expected call-site location, got:\n{combined2}"
  );

  // 3. Expansion result type mismatch carries macro provenance and call-site location.
  let dir3 = TestDir::create();
  let snapshot3 = dir3.write_snapshot(
    r#"        'wrong-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro wrong-return (x)
            quasiquote $ str ~x
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (wrong-return 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output3 = dir3.run_calcit(&["--tips-level", "none", snapshot3.to_str().unwrap(), "--check-only"]);
  assert!(!output3.status.success(), "wrong expansion result type must fail check-only");
  let combined3 = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output3.stdout),
    String::from_utf8_lossy(&output3.stderr)
  );
  assert!(
    combined3.contains("E_MACRO_EXPANSION_EXPR_TYPE"),
    "expected E_MACRO_EXPANSION_EXPR_TYPE, got:\n{combined3}"
  );
  assert!(
    combined3.contains("expanded from macro `app.main/wrong-return`"),
    "expected macro provenance, got:\n{combined3}"
  );
  assert!(
    combined3.contains("app.main/main!"),
    "expected call-site location, got:\n{combined3}"
  );
}

#[test]
fn nil_to_option_emits_e_legacy_nil_usage_once_for_call_and_first_class_ref() {
  // 1. Direct call `(nil->option x)` must emit E_LEGACY_NIL_USAGE once (not twice for head symbol + call).
  let dir1 = TestDir::create();
  let snapshot1 = dir1.write_snapshot(
    r#"        'wrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap (x)
            nil->option x
          :examples $ []
          :schema $ quote $ Fn Number (-> (Option Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (wrap 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output1 = dir1.run_calcit(&["--tips-level", "none", snapshot1.to_str().unwrap(), "--check-only"]);
  assert!(!output1.status.success(), "direct nil->option call must fail check-only");
  let combined1 = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output1.stdout),
    String::from_utf8_lossy(&output1.stderr)
  );
  assert_eq!(
    combined1.matches("[E_LEGACY_NIL_USAGE] [Error]").count(),
    1,
    "expected exactly one E_LEGACY_NIL_USAGE diagnostic for direct call `(nil->option x)`, got:\n{combined1}"
  );
  assert!(
    combined1.contains("Found 1 legacy nil usage(s)"),
    "expected summary count 1 for direct call `(nil->option x)`, got:\n{combined1}"
  );

  // 2. Standalone first-class reference `let ((f nil->option)) ...` must also emit E_LEGACY_NIL_USAGE once.
  let dir2 = TestDir::create();
  let snapshot2 = dir2.write_snapshot(
    r#"        'wrap-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-ref (x)
            let ((f nil->option))
              f x
          :examples $ []
          :schema $ quote $ Fn Number (-> (Option Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ (wrap-ref 1))) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
  );
  let output2 = dir2.run_calcit(&["--tips-level", "none", snapshot2.to_str().unwrap(), "--check-only"]);
  assert!(!output2.status.success(), "first-class nil->option reference must fail check-only");
  let combined2 = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output2.stdout),
    String::from_utf8_lossy(&output2.stderr)
  );
  assert_eq!(
    combined2.matches("[E_LEGACY_NIL_USAGE] [Error]").count(),
    1,
    "expected exactly one E_LEGACY_NIL_USAGE diagnostic for first-class reference `let ((f nil->option))`, got:\n{combined2}"
  );
  assert!(
    combined2.contains("Found 1 legacy nil usage(s)"),
    "expected summary count 1 for first-class reference `let ((f nil->option))`, got:\n{combined2}"
  );
}
