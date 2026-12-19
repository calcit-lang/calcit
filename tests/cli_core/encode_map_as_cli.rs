//! `encode-map-as` is the inverse of `decode-map-as` and only accepts values of
//! the declared type (#2562).

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn eval(snippet: &str) -> (bool, String) {
  let mut child = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "eval", "--stdin"])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("calcit command should run");
  child
    .stdin
    .take()
    .expect("stdin")
    .write_all(snippet.as_bytes())
    .expect("write stdin");
  let output: Output = child.wait_with_output().expect("calcit output");
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  (output.status.success(), text)
}

#[test]
fn encoded_struct_drops_absent_options_and_decodes_back() {
  let snippet = "let\n    r $ RuntimeMapResponse :code 200 :message (Option :none) :body (Option :none) :meta (Option :some $ RuntimeMapMeta :kind :x)\n    m $ encode-map-as r (RuntimeMapResponse (Option String))\n  assert= r $ decode-map-as m (RuntimeMapResponse (Option String))\n  , m\n";
  let (ok, text) = eval(snippet);
  assert!(ok, "{text}");
  assert!(text.contains("(:meta ({} (:kind :x)))"), "{text}");
  assert!(!text.contains(":message"), "{text}");
  assert!(!text.contains(":body"), "{text}");
}

#[test]
fn encoded_parameterized_response_round_trips_edn_value() {
  let snippet = "let\n    body $ EdnValue :map $ &{} (EdnValue :number 1) (EdnValue :tag |ok) (EdnValue :tag |items) (EdnValue :set $ #{} (EdnValue :nil) (EdnValue :string |x))\n    r $ RuntimeMapResponse :code 201 :message (Option :some |created) :body body :meta (Option :none)\n    m $ encode-map-as r (RuntimeMapResponse EdnValue)\n  assert= r $ decode-map-as m (RuntimeMapResponse EdnValue)\n  , m\n";
  let (ok, text) = eval(snippet);
  assert!(ok, "{text}");
  assert!(text.contains("(:code 201)"), "{text}");
  assert!(!text.contains(":meta"), "{text}");
}

#[test]
fn values_of_another_type_are_rejected_before_running() {
  for value in ["1", "({} (:code 1))", "(Option :some 1)"] {
    let (ok, text) = eval(&format!("encode-map-as {value} (RuntimeMapResponse (Option String))\n"));
    assert!(!ok, "{value} should be rejected:\n{text}");
    assert!(text.contains("E_CODEC_DERIVE"), "{value}:\n{text}");
  }
}

#[test]
fn codec_boundaries_reject_invalid_inputs_and_open_targets_at_compile_time() {
  // 1. `encode-map-as` on a homogeneous struct infers `Map Tag Tag`, rejecting mismatched `assert-type`.
  let (ok, text) = eval("let ((m (RuntimeMapMeta :kind :ok))) (assert-type (encode-map-as m RuntimeMapMeta) (Map String Number))\n");
  assert!(!ok, "mismatched assert-type on encoded struct must fail:\n{text}");
  assert!(text.contains("E_ASSERT_TYPE_MISMATCH"), "{text}");

  // 2. `try-parse-cirru-edn-as` rejects non-String input at compile time.
  let (ok, text) = eval("try-parse-cirru-edn-as 123 RuntimeMapMeta\n");
  assert!(!ok, "non-String input to try-parse-cirru-edn-as must fail:\n{text}");
  assert!(text.contains("E_CODEC_DERIVE"), "{text}");

  // 3. `try-parse-cirru-edn-as` rejects open Dynamic target type at compile time.
  let (ok, text) = eval("try-parse-cirru-edn-as \"|do 1\" Dynamic\n");
  assert!(!ok, "open Dynamic target in try-parse-cirru-edn-as must fail:\n{text}");
  assert!(text.contains("E_CODEC_DERIVE"), "{text}");

  // 4. `decode-map-as` and `try-decode-map-as` reject already-nominal Struct inputs at compile time.
  for head in ["decode-map-as", "try-decode-map-as"] {
    let (ok, text) = eval(&format!("{head} (RuntimeMapMeta :kind :ok) RuntimeMapMeta\n"));
    assert!(!ok, "already-nominal Struct passed to {head} must fail:\n{text}");
    assert!(text.contains("E_CODEC_DERIVE"), "{head}:\n{text}");
  }
}
