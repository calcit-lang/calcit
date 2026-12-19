//! Static field projections, generic struct updates, enum slot checking,
//! multi-pair error locations, and nested `&get-in` paths (#3605).

use std::fs;

use crate::in_process::{assert_def_passed, check_all_defs_edn, format_check_diagnostics};

#[test]
fn generic_struct_enum_and_nested_path_projections() {
  let source = fs::read_to_string("tests/fixtures/field-projections-3605.cirru").unwrap();
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");

  for passed in [
    "ok-read-first",
    "ok-assoc-first",
    "ok-update-first",
    "ok-update-concrete",
    "ok-enum-nth",
    "ok-enum-params",
    "ok-get-in-nested",
  ] {
    assert_def_passed(&outcome, "demo.main", passed);
  }

  assert!(
    text
      .contains("`calcit.core/update` arg 3 expects type `fn(:number) -> :number (:features :pass)`, but got `fn(:number) -> :string`"),
    "{text}"
  );
  assert!(
    text.contains("struct update field `:first` expects type `:number`, but got `:string` at demo.main/bad-with-multi"),
    "{text}"
  );
  assert!(
    text.contains("struct update field `:second` expects type `:string`, but got `:number` at demo.main/bad-with-multi"),
    "{text}"
  );
  // Multi-pair `&struct:with` diagnostics must point at the offending value args (coords 3 and 5).
  assert!(text.contains("bad-with-multi") && text.contains("3"), "{text}");
  assert!(text.contains("bad-with-multi") && text.contains("5"), "{text}");

  assert!(
    text.contains("Proc `&map:assoc` arg 5 expects type `:number`, but got `:string` in call at demo.main/bad-map-assoc-multi"),
    "{text}"
  );
  assert!(
    text.contains("Function `demo.main/bad-enum-nth-forged` declares return type `:string`, but body returns `:number`"),
    "{text}"
  );
  assert!(
    text.contains("Proc `&enum:assoc` arg 3 at index 1 expects type `:number` for enum `Payload`, but got `:string`"),
    "{text}"
  );
  assert!(
    text.contains("Function `demo.main/bad-enum-params-forged` declares return type `list<string>`, but body returns `list<number>`"),
    "{text}"
  );
  assert!(
    text.contains(
      "Function `demo.main/bad-get-in-forged` declares return type `'calcit.core/Option<:string>`, but body returns `'calcit.core/Option<:number>`"
    ),
    "{text}"
  );
}
