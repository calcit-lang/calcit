//! A generic `Tuple A B` constructor proves its `[] a b` tail slot by slot,
//! and a plain alias such as `Vec3` for `Tuple Number Number Number` checks
//! return literals, `nth` and `count` as the tuple it names.

use std::fs;

use crate::in_process::{assert_def_passed, check_all_defs_edn, check_default_edn, format_check_diagnostics};

const FIXTURE: &str = "tests/fixtures/generic-tuple-alias.cirru";

fn check(source: &str, _label: &str) -> (bool, String) {
  let outcome = check_all_defs_edn(source);
  (outcome.is_ok(), format_check_diagnostics(&outcome))
}

fn check_with(source: &str, _label: &str, args: &[&str]) -> (bool, String) {
  let outcome = if args.contains(&"--ns") {
    check_all_defs_edn(source)
  } else {
    check_default_edn(source)
  };
  (outcome.is_ok(), format_check_diagnostics(&outcome))
}

fn replaced(from: &str, to: &str) -> String {
  let source = fs::read_to_string(FIXTURE).unwrap();
  assert!(source.contains(from), "fixture should contain `{from}`");
  source.replace(from, to)
}

#[test]
fn generic_tuples_and_tuple_aliases_pass() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let outcome = check_all_defs_edn(&source);
  assert!(outcome.is_ok(), "{}", format_check_diagnostics(&outcome));
  for def in ["pair", "swap", "v-add", "v-len2", "v-count", "main!"] {
    assert_def_passed(&outcome, "demo.main", def);
  }
}

#[test]
fn swapped_generic_slots_are_rejected() {
  let (ok, text) = check(&replaced("defn pair (a b) ([] a b)", "defn pair (a b) ([] b a)"), "swap");
  assert!(!ok, "{text}");
  assert!(text.contains("tuple<'B, 'A>"), "{text}");
}

#[test]
fn tuple_alias_slots_are_still_checked() {
  let (ok, text) = check(&replaced("[] (&+ x p) (&+ y q) (&+ z r)", "[] (&+ x p) |y (&+ z r)"), "slot");
  assert!(!ok, "{text}");
  assert!(text.contains("tuple<number, string, number>"), "{text}");

  let (ok, text) = check(&replaced("(&* (nth a 1) (nth a 1))", "(&* (nth a 3) (nth a 1))"), "index");
  assert!(!ok, "{text}");
  assert!(text.contains("out of range for a tuple of 3"), "{text}");
}

#[test]
fn value_style_alias_is_rejected_with_e_value_type_alias() {
  let legacy = replaced(
    "          :code $ quote $ deftype Vec3 $ Tuple Number Number Number",
    "          :code $ quote $ def Vec3 ([] 0 0 0)\n          :schema $ quote $ Tuple Number Number Number",
  );
  for args in [vec!["--check-only"], vec!["--check-only", "--ns", "demo.main"]] {
    let (ok, text) = check_with(&legacy, "value-alias-rejected", &args);
    assert!(!ok, "{args:?}:\n{text}");
    assert!(text.contains("E_UNKNOWN_TYPE_NAME"), "{args:?}:\n{text}");
    assert!(text.contains("deftype Vec3 $ Tuple Number Number Number"), "{args:?}:\n{text}");
  }

  let mut hint_fn_legacy = legacy;
  for (from, to) in [
    (
      "          :schema $ quote $ Fn demo.main/Vec3 demo.main/Vec3 (-> demo.main/Vec3)",
      "          :schema $ quote $ Fn Dynamic Dynamic (-> Dynamic)",
    ),
    (
      "          :schema $ quote $ Fn demo.main/Vec3 (-> Number)",
      "          :schema $ quote $ Fn Dynamic (-> Number)",
    ),
    (
      "          :code $ quote $ defn v-count (a) (count a)",
      "          :code $ quote $ defn v-count (a) (hint-fn $ Fn demo.main/Vec3 (-> Number)) (count a)",
    ),
  ] {
    assert!(hint_fn_legacy.contains(from), "missing fixture target: {from}");
    hint_fn_legacy = hint_fn_legacy.replace(from, to);
  }
  let hint_fn_legacy = hint_fn_legacy.replace(":init-fn 'demo.main/main!", ":init-fn 'demo.main/v-count");
  let (ok, text) = check(&hint_fn_legacy, "hint-fn-value-alias");
  assert!(!ok, "{text}");
  assert!(text.contains("E_UNKNOWN_TYPE_NAME"), "{text}");
  assert!(
    text.contains("v-count") && (text.contains("hint-fn") || text.contains("fn-type")),
    "{text}"
  );

  let fn_type_source = hint_fn_legacy.replace("hint-fn", "fn-type");
  let (ok, text) = check(&fn_type_source, "fn-type-value-alias");
  assert!(!ok, "{text}");
  assert!(text.contains("E_UNKNOWN_TYPE_NAME"), "{text}");
  assert!(text.contains("v-count") && text.contains("fn-type"), "{text}");
}

#[test]
fn deftype_alias_checks_like_the_value_alias() {
  let source = fs::read_to_string(FIXTURE).unwrap();
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(outcome.is_ok(), "{text}");
  assert!(!text.contains("E_UNKNOWN_TYPE_NAME"), "{text}");
  for def in ["v-add", "v-len2", "v-count"] {
    assert_def_passed(&outcome, "demo.main", def);
  }
  let broken = source.replace("[] (&+ x p) (&+ y q) (&+ z r)", "[] (&+ x p) |y (&+ z r)");
  let (ok, text) = check(&broken, "deftype-slot");
  assert!(!ok, "{text}");
  assert!(text.contains("tuple<number, string, number>"), "{text}");
}
