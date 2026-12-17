//! `update` on a known Struct gives the updater the declared field type and
//! checks its result against that type, as `update` on a Map does (#2647).

use std::fs;

use crate::in_process::{assert_def_passed, check_all_defs_edn, format_check_diagnostics};

#[test]
fn struct_update_callbacks_take_the_field_type() {
  let source = fs::read_to_string("tests/fixtures/struct-update-callback.cirru").unwrap();
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");
  assert_def_passed(&outcome, "demo.main", "c-ok");
  // A field typed by the Struct's own parameter keeps the existing check.
  assert_def_passed(&outcome, "demo.main", "box-inc");
  // The callback input is the `:title` String, not an open value.
  assert!(
    text.contains("`calcit.core/+` arg 2 expects type `:number`, but got `:string` in call at demo.main/c12"),
    "{text}"
  );
  assert!(!text.contains("E_CALL_ARGUMENT_UNPROVEN"), "{text}");
  // The callback result is checked against the field type.
  assert!(
    text.contains(
      "`calcit.core/update` arg 3 expects type `fn(:string) -> :string (:features :pass)`, but got `fn(:string) -> :number` in call at demo.main/c-ret"
    ),
    "{text}"
  );
}
