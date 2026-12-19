//! Host and buffer Dynamic contract tightening and negative compile-fail checks (#3612).

use std::fs;

use crate::in_process::{assert_def_passed, check_all_defs_edn, format_check_diagnostics};

#[test]
fn host_and_buffer_contracts_accept_valid_and_reject_invalid_calls() {
  let source = fs::read_to_string("tests/fixtures/hosts-and-buffers-3612.cirru").unwrap();
  let outcome = check_all_defs_edn(&source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");

  for passed in [
    "ok-buffer-empty",
    "ok-buffer-mixed",
    "ok-buffer-byte-union",
    "ok-buf-list-freeze",
    "ok-fs-read-dir-4",
    "ok-fs-read-dir-5",
    "ok-ffi-response-ops",
    "ok-ffi-task-ops",
  ] {
    assert_def_passed(&outcome, "demo.main", passed);
  }

  for rejected in [
    "bad-buffer-bool",
    "bad-buffer-tag",
    "bad-buffer-unit",
    "bad-buffer-list",
    "bad-buf-list-non-buf-list",
    "bad-buf-list-number",
    "bad-fs-read-dir-path",
    "bad-fs-read-dir-recursive",
  ] {
    assert!(
      text.contains(&format!("demo.main/{rejected}")),
      "expected diagnostic for demo.main/{rejected}, got:\n{text}"
    );
  }
}

#[test]
fn ffi_response_and_task_reject_cross_trait_methods() {
  let bad_response = r#"{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'bad-ffi-response-cancel $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-response-cancel (raw)
            let
                resp $ ffi:response raw
              .cancel! resp
          :schema $ quote $ Fn Dynamic (-> Unit) (:open :host)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let resp_outcome = check_all_defs_edn(bad_response);
  let resp_text = format_check_diagnostics(&resp_outcome);
  assert!(!resp_outcome.is_ok(), "{resp_text}");
  assert!(
    resp_text.contains("unknown method `.cancel!` for struct FfiResponse"),
    "{resp_text}"
  );

  let bad_task = r#"{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'bad-ffi-task-resolve $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-task-resolve (raw)
            let
                task $ ffi:task raw
              .resolve! task :ok
          :schema $ quote $ Fn Dynamic (-> Unit) (:open :host)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let task_outcome = check_all_defs_edn(bad_task);
  let task_text = format_check_diagnostics(&task_outcome);
  assert!(!task_outcome.is_ok(), "{task_text}");
  assert!(task_text.contains("unknown method `.resolve!` for struct FfiTask"), "{task_text}");
}
