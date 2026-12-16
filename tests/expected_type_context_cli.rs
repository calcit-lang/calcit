//! One expected-type context serves every form that cannot be typed
//! bottom-up (#2733): an unhinted lambda and a bare tag naming a zero-payload
//! enum variant are accepted wherever the position's type is known, including
//! `if` branches and `&let` bodies in argument position and the members of
//! `[]` / `#{}` / `{}` literals in argument or return position, `match`
//! branches, variant payloads, the later operands of `=`, method and local
//! function arguments, Tuple literals and literals in receiver-fixed slots,
//! the results of callbacks and generic parameters that the call's own
//! expected type fixes, and the operands of `recur`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const FIXTURE: &str = "tests/fixtures/expected-type-context.cirru";
const COLLECTION_ALIASES: &str = "tests/fixtures/expected-collection-aliases.cirru";
const GENERIC_CTOR_CONTEXT: &str = "tests/fixtures/generic-ctor-context.cirru";

fn check(source: &str, label: &str) -> (bool, String) {
  let dir = std::env::temp_dir().join(format!("calcit-expected-type-context-{label}-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  let snapshot: PathBuf = dir.join("calcit.cirru");
  fs::write(&snapshot, source).unwrap();
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot)
    .args(["--check-only", "--ns", "demo.main"])
    .output()
    .expect("calcit command should run");
  let _ = fs::remove_dir_all(&dir);
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  (output.status.success(), text)
}

fn replaced(from: &str, to: &str) -> String {
  let source = fs::read_to_string(FIXTURE).unwrap();
  assert!(source.contains(from), "fixture should contain `{from}`");
  source.replace(from, to)
}

#[test]
fn lambdas_and_tags_take_the_expected_type_of_their_position() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let (ok, text) = check(&source, "pass");
  assert!(ok, "{text}");
  for def in [
    "lambda-if-arg",
    "lambda-let-arg",
    "lambda-list",
    "lambda-map",
    "tag-if-arg",
    "tag-list-arg",
    "tag-list-return",
    "tag-set-return",
    "tag-map-return",
    "plain-tags",
    "tag-eq",
    "tag-eq-lhs",
    "same?",
    "tag-same-lhs",
    "tag-eq-variadic",
    "tag-local-generic-lhs",
    "tag-eq-if-lhs",
    "tag-eq-list-lhs",
    "tag-some-return",
    "tag-qualified-option",
    "tag-payload",
    "tag-match-arg",
    "tag-match-return",
    "tag-literal-match",
    "tag-union-match",
    "match-scrutinee-keeps-tag",
    "tag-method-arg",
    "tag-struct-field",
    "tag-local-fn-arg",
    "tag-tuple-return",
    "tag-tuple-list",
    "tag-assoc-field",
    "tag-map-callback",
    "tag-map-callback-if",
    "tag-method-callback",
    "tag-user-hof",
    "tag-generic-slot",
    "tag-generic-literal",
    "plain-callback-tags",
    "tag-recur-arg",
    "tag-recur-if",
    "tag-recur-list",
    "lambda-recur-arg",
  ] {
    assert!(text.contains(&format!("[passed] demo.main/{def} (fn)")), "{def}:\n{text}");
  }
}

#[test]
fn contextual_forms_run_with_their_typed_values() {
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(FIXTURE)
    .output()
    .expect("calcit command should run");
  let text = String::from_utf8_lossy(&output.stdout);
  assert!(output.status.success(), "{text}{}", String::from_utf8_lossy(&output.stderr));
  assert!(text.contains("2 3 6"), "{text}");
  assert!(text.contains("red green red,green"), "{text}");
  assert!(text.contains("green,red 1 2"), "{text}");
  assert!(text.contains("true false green red"), "{text}");
  assert!(text.contains("green 1"), "{text}");
  assert!(text.contains("red green green 1"), "{text}");
  assert!(text.contains("red green green 2"), "{text}");
  assert!(text.contains("red,red"), "{text}");
  assert!(text.contains("green,green green,red red red green 3"), "{text}");
  assert!(text.contains("green,green,red\n"), "{text}");
  assert!(text.contains("green red red,green,green 41 green red,green"), "{text}");
}

#[test]
fn a_wrong_tag_is_reported_at_its_position() {
  for (from, to, label, code, position) in [
    (
      "([] :red :green)",
      "([] :red :grene)",
      "list-typo",
      "E_ENUM_TAG_UNKNOWN",
      "collection member",
    ),
    (
      "(if c :red :green)",
      "(if c :red :grene)",
      "if-typo",
      "E_ENUM_TAG_UNKNOWN",
      "value in a typed position",
    ),
    (
      "([] :green :red)",
      "([] :green :rgb)",
      "list-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "collection member",
    ),
    ("(|a :red)", "(|a :rde)", "map-typo", "E_ENUM_TAG_UNKNOWN", "collection member"),
    ("(= c :red)", "(= c :rde)", "eq-typo", "E_ENUM_TAG_UNKNOWN", "arg 2 of `=`"),
    ("(= :red c)", "(= :rde c)", "eq-lhs-typo", "E_ENUM_TAG_UNKNOWN", "arg 1 of `=`"),
    (
      "(same? :red (Color :red))",
      "(same? :rde (Color :red))",
      "same-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "arg 1 of `same?`",
    ),
    (
      "(same? :red (Color :red))",
      "(same? (Wrap :zero) (Color :red))",
      "same-mismatched-enums",
      "arg 2 expects type `enum Wrap`, but got `enum Color`",
      "demo.main/same?",
    ),
    (
      "(= :red c)",
      "(= (Wrap :zero) c)",
      "eq-mismatched-enums",
      "arg 2 expects type `enum Wrap`, but got `'demo.main/Color`",
      "calcit.core/=",
    ),
    (
      "(= :red c)",
      "(= :red 42)",
      "eq-tag-vs-number",
      "arg 2 expects type `:tag`, but got `:number`",
      "calcit.core/=",
    ),
    ("(Some :red)", "(Some :rde)", "some-typo", "E_ENUM_TAG_UNKNOWN", "variant payload"),
    (
      "(Swatch :color :green)",
      "(Swatch :color :grene)",
      "struct-field-typo",
      "E_ENUM_TAG_UNKNOWN",
      "field `:color` of struct `Swatch`",
    ),
    (
      "(Wrap :one :green)",
      "(Wrap :one :rgb)",
      "payload-needs-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "variant payload",
    ),
    (
      "(:zero) :red",
      "(:zero) :rde",
      "match-arg-typo",
      "E_ENUM_TAG_UNKNOWN",
      "value in a typed position",
    ),
    (
      "(:zero) :green",
      "(:zero) :grene",
      "match-return-typo",
      "E_ENUM_TAG_UNKNOWN",
      "return value",
    ),
    ("0 :red", "0 :rde", "literal-match-typo", "E_ENUM_TAG_UNKNOWN", "return value"),
    (
      "(String s) :green",
      "(String s) :grene",
      "union-match-typo",
      "E_ENUM_TAG_UNKNOWN",
      "return value",
    ),
    (
      "(.unwrap-or o :red)",
      "(.unwrap-or o :rde)",
      "method-arg-typo",
      "E_ENUM_TAG_UNKNOWN",
      "method argument",
    ),
    (
      "f :green",
      "f :grene",
      "local-fn-arg-typo",
      "E_ENUM_TAG_UNKNOWN",
      "argument of a local function",
    ),
    (
      "([] :green 1)",
      "([] :grene 1)",
      "tuple-typo",
      "E_ENUM_TAG_UNKNOWN",
      "collection member",
    ),
    (
      "([] :red :red)",
      "([] :red :rgb)",
      "assoc-field-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "collection member",
    ),
    (
      "(fn (n) :green)",
      "(fn (n) :grene)",
      "callback-typo",
      "E_ENUM_TAG_UNKNOWN",
      "callback result",
    ),
    (
      "(fn (m) :red)",
      "(fn (m) :rgb)",
      "method-callback-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "callback result",
    ),
    (
      "(fn (k) :red)",
      "(fn (k) |red)",
      "user-hof-wrong-type",
      "declares return type",
      "list<string>",
    ),
    (
      "(recur (&- n 1) :green)",
      "(recur (&- n 1) :grene)",
      "recur-typo",
      "E_ENUM_TAG_UNKNOWN",
      "recur argument",
    ),
    (
      "(recur (&- n 1) ([] :red :green :green))",
      "(recur (&- n 1) ([] :red :rgb :green))",
      "recur-list-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "collection member",
    ),
    (
      "(recur (&- n 1) (fn (x) (&+ x 40)))",
      "(recur (&- n 1) 40)",
      "recur-wrong-type",
      "`recur` argument 2",
      "fn(:number) -> :number",
    ),
    (
      "(pick :green)",
      "(pick :grene)",
      "generic-slot-typo",
      "E_ENUM_TAG_UNKNOWN",
      "arg 1 of `pick`",
    ),
    (
      "(pick ([] :green :green :red))",
      "(pick ([] :green :grene :red))",
      "generic-literal-typo",
      "E_ENUM_TAG_UNKNOWN",
      "collection member",
    ),
  ] {
    let (ok, text) = check(&replaced(from, to), label);
    assert!(!ok, "{label}:\n{text}");
    assert!(text.contains(code) && text.contains(position), "{label}:\n{text}");
  }
}

#[test]
fn collection_aliases_offer_member_types_without_weakening_checks() {
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args([COLLECTION_ALIASES, "test", "--tag", "unit", "--require-match"])
    .output()
    .expect("calcit command should run");
  assert!(
    output.status.success() && String::from_utf8_lossy(&output.stdout).contains("4 passed; 0 failed"),
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let source = fs::read_to_string(COLLECTION_ALIASES).unwrap();
  assert!(source.contains("([] :red :green)"));
  let source = source.replacen("([] :red :green)", "([] :red :grene)", 1);
  let (ok, text) = check(&source, "collection-alias-typo");
  assert!(!ok, "{text}");
  assert!(text.contains("E_ENUM_TAG_UNKNOWN") && text.contains("collection member"), "{text}");
}

#[test]
fn union_slot_literal_constructs_the_same_nominal_event_in_native_and_js() {
  let fixture = "tests/fixtures/union-slot-context.cirru";
  let native = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["--tips-level", "none", fixture])
    .output()
    .expect("native fixture should run");
  assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
  assert!(String::from_utf8_lossy(&native.stdout).contains("union-nominal-ok"));

  let output = tempfile::tempdir_in("target").expect("temporary JS output directory");
  let js = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["--tips-level", "none", "--emit-path"])
    .arg(output.path())
    .args([fixture, "js"])
    .output()
    .expect("JS fixture should compile");
  assert!(js.status.success(), "{}", String::from_utf8_lossy(&js.stderr));
  let module = fs::canonicalize(output.path().join("app.main.mjs")).expect("generated module exists");
  let run = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      "import { pathToFileURL } from 'node:url'; import(pathToFileURL(process.env.UNION_TEST_MODULE).href).then(m => m.main_$x_())",
    ])
    .env("UNION_TEST_MODULE", &module)
    .output()
    .expect("node should run");
  assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
  assert!(String::from_utf8_lossy(&run.stdout).contains("union-nominal-ok"));
}

#[test]
fn generic_constructor_context_propagates_order_independently() {
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args([
      "--tips-level",
      "none",
      GENERIC_CTOR_CONTEXT,
      "test",
      "--tag",
      "unit",
      "--require-match",
    ])
    .output()
    .expect("calcit command should run");
  assert!(
    output.status.success() && String::from_utf8_lossy(&output.stdout).contains("10 passed; 0 failed"),
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );

  let base = fs::read_to_string(GENERIC_CTOR_CONTEXT).unwrap();
  let (ok, text) = check(&base, "generic-ctor-pass");
  assert!(ok, "{text}");

  for (from, to, label, code, detail) in [
    (
      "= (Some :red)\n              Some $ Color :red",
      "= (Some :rde)\n              Some $ Color :red",
      "some-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "variant payload",
    ),
    (
      "= (Some :red)\n              Some $ Color :red",
      "= (Some :rgb)\n              Some $ Color :red",
      "some-lhs-needs-payload",
      "E_ENUM_TAG_NEEDS_PAYLOAD",
      "variant payload",
    ),
    (
      "= (Result :ok :red)\n              Result :ok $ Color :red",
      "= (Result :ok :rde)\n              Result :ok $ Color :red",
      "result-ok-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "variant payload",
    ),
    (
      "= (Result :err :red)\n              Result :err $ Color :red",
      "= (Result :err :rde)\n              Result :err $ Color :red",
      "result-err-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "variant payload",
    ),
    (
      "= (BoxEnum :val :red)\n              BoxEnum :val $ Color :red",
      "= (BoxEnum :val :rde)\n              BoxEnum :val $ Color :red",
      "generic-enum-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "variant payload",
    ),
    (
      "= (Box :val :red)\n              Box :val $ Color :red",
      "= (Box :val :rde)\n              Box :val $ Color :red",
      "generic-struct-lhs-typo",
      "E_ENUM_TAG_UNKNOWN",
      "field `:val` of struct `Box`",
    ),
    (
      "= (Some :red)\n              Some $ Color :red",
      "= (Some :red)\n              Some 42",
      "some-tag-vs-number",
      "arg 2 expects type `enum Option<:tag>`, but got `enum Option<:number>`",
      "calcit.core/=",
    ),
    (
      "= (Result :ok :red)\n              Result :ok $ Color :red",
      "= (Result :ok :red)\n              Some $ Color :red",
      "result-vs-option",
      "arg 2 expects type `enum Result<:tag, :never>`, but got `enum Option<enum Color>`",
      "calcit.core/=",
    ),
    (
      "defn same? (a b) (= a b)",
      "defn same? (a b) (= (Some :red) (Some a))",
      "rigid-generic-param",
      "demo.main/same?",
      "Option :some :red",
    ),
  ] {
    assert!(base.contains(from), "fixture should contain `{from}` for `{label}`");
    let mutated = base.replacen(from, to, 1);
    let (ok, text) = check(&mutated, label);
    assert!(!ok, "{label} should fail:\n{text}");
    assert!(
      text.contains(code) && text.contains(detail),
      "{label} expected `{code}` and `{detail}`, got:\n{text}"
    );
  }
}
