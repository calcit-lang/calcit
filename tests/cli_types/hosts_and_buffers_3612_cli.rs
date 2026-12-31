//! Host and buffer Dynamic contract tightening and negative compile-fail checks (#3612).

use std::fs;

use calcit::test_support::CheckOptions;

use crate::in_process::{assert_def_passed, check_all_defs_edn, check_edn_with, format_check_diagnostics};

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
    "bad-ffi-response-number",
    "bad-ffi-task-string",
    "bad-ffi-response-unit",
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
          :schema $ quote $ Fn NativeAsyncCapability (-> Unit)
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
          :schema $ quote $ Fn NativeAsyncCapability (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let task_outcome = check_all_defs_edn(bad_task);
  let task_text = format_check_diagnostics(&task_outcome);
  assert!(!task_outcome.is_ok(), "{task_text}");
  assert!(task_text.contains("unknown method `.resolve!` for struct FfiTask"), "{task_text}");
}

#[test]
fn native_async_capability_rejects_user_construction_and_decoding() {
  for (name, body, expected) in [
    (
      "direct-ctor",
      "(NativeAsyncCapability)",
      "NativeAsyncCapability is an opaque native async host capability handle",
    ),
    ("raw-struct-literal", "(&%{} NativeAsyncCapability)", "E_STRUCT_CONTRACT"),
    (
      "decode-map",
      "(decode-map-as ({}) 'NativeAsyncCapability)",
      "NativeAsyncCapability is an opaque native async host capability handle",
    ),
  ] {
    let source = format!(
      r#"{{}}
  :package |demo
  :entries $ {{}}
    :default $ {{}} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:target :native)
      :modules $ []
  :files $ {{}}
    'demo.main $ %{{}} 'FileEntry
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {{}}
        'forged $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn forged () {body}
          :schema $ quote $ Fn (-> NativeAsyncCapability)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#
    );
    let outcome = check_all_defs_edn(&source);
    let text = format_check_diagnostics(&outcome);
    assert!(!outcome.is_ok(), "{name}: expected failure, got:\n{text}");
    assert!(text.contains(expected), "{name}: expected `{expected}`, got:\n{text}");
  }

  let dynamic_to_task = r#"{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:target :native)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'bad-ffi-task-dynamic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-task-dynamic (raw) (ffi:task raw)
          :schema $ quote $ Fn Dynamic (-> FfiTask) (:open :host)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let dyn_outcome = check_all_defs_edn(dynamic_to_task);
  let dyn_text = format_check_diagnostics(&dyn_outcome);
  assert!(!dyn_outcome.is_ok(), "{dyn_text}");
  assert!(
    dyn_text.contains("E_CALL_ARGUMENT_UNPROVEN") && dyn_text.contains("NativeAsyncCapability"),
    "{dyn_text}"
  );
}

#[test]
fn parameterized_buf_list_checks_and_rejects_heterogeneous_writes() {
  let source = r#"{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'ok-buf-list-to-list-typed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-to-list-typed ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:concat buf $ [] 2 3
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'ok-buf-list-contextual-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-contextual-return () (&buf-list:new)
          :schema $ quote $ Fn (-> (BufList Number))
        'ok-buf-list-param-push $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-param-push (buf x)
            &buf-list:push buf x
          :schema $ quote $ Fn (BufList Number) Number (-> (BufList Number))
        'ok-buf-list-direct-push-to-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-direct-push-to-list ()
            &buf-list:to-list $ &buf-list:push (&buf-list:new) |hi
          :schema $ quote $ Fn (-> (List String))
        'ok-buf-list-closure-push $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-closure-push ()
            let
                buf $ &buf-list:new
              each ([] 1 2 3) $ fn (x) (&buf-list:push buf x)
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'bad-buf-list-heterogeneous-push $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-heterogeneous-push ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:push buf |x
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'bad-buf-list-heterogeneous-concat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-heterogeneous-concat ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:concat buf $ [] |x
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'bad-buf-list-param-wrong-push $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-param-wrong-push (buf)
            &buf-list:push buf |x
          :schema $ quote $ Fn (BufList Number) (-> (BufList Number))
        'bad-buf-list-return-mismatch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-return-mismatch ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let outcome = check_all_defs_edn(source);
  let text = format_check_diagnostics(&outcome);
  assert!(!outcome.is_ok(), "{text}");

  for passed in [
    "ok-buf-list-to-list-typed",
    "ok-buf-list-contextual-return",
    "ok-buf-list-param-push",
    "ok-buf-list-direct-push-to-list",
    "ok-buf-list-closure-push",
  ] {
    assert_def_passed(&outcome, "demo.main", passed);
  }

  for rejected in [
    "bad-buf-list-heterogeneous-push",
    "bad-buf-list-heterogeneous-concat",
    "bad-buf-list-param-wrong-push",
    "bad-buf-list-return-mismatch",
  ] {
    assert!(
      text.contains(&format!("demo.main/{rejected}")),
      "expected diagnostic for demo.main/{rejected}, got:\n{text}"
    );
  }
}

#[test]
fn parameterized_buf_list_proof_audit_accepts_refinement_and_rejects_mismatch() {
  let audit_opts = CheckOptions::new().with_all_defs(true).with_proof_audit(true);

  let valid_source = r#"{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'ok-buf-list-push-to-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-push-to-list ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'ok-buf-list-concat-to-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-concat-to-list ()
            let
                buf $ &buf-list:new
              &buf-list:concat buf $ [] 1 2 3
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'ok-buf-list-push-and-concat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-push-and-concat ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:concat buf $ [] 2 3
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'ok-buf-list-closure-push $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-closure-push ()
            let
                buf $ &buf-list:new
              each ([] 1 2 3) $ fn (x) (&buf-list:push buf x)
              &buf-list:to-list buf
          :schema $ quote $ Fn (-> (List Number))
        'ok-buf-list-direct-push-to-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-direct-push-to-list ()
            &buf-list:to-list $ &buf-list:push (&buf-list:new) |hi
          :schema $ quote $ Fn (-> (List String))
        'ok-buf-list-contextual-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-contextual-return () (&buf-list:new)
          :schema $ quote $ Fn (-> (BufList Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let valid_outcome = check_edn_with(valid_source, &audit_opts);
  let valid_text = format_check_diagnostics(&valid_outcome);
  assert!(
    valid_outcome.is_ok(),
    "expected proof-audit buf-list cases to pass, got:\n{valid_text}"
  );
  for passed in [
    "ok-buf-list-push-to-list",
    "ok-buf-list-concat-to-list",
    "ok-buf-list-push-and-concat",
    "ok-buf-list-closure-push",
    "ok-buf-list-direct-push-to-list",
    "ok-buf-list-contextual-return",
  ] {
    assert_def_passed(&valid_outcome, "demo.main", passed);
  }

  for (name, body, schema) in [
    (
      "bad-buf-list-heterogeneous-push",
      r#"defn bad-buf-list-heterogeneous-push ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:push buf |oops
              &buf-list:to-list buf"#,
      "Fn (-> (List Number))",
    ),
    (
      "bad-buf-list-heterogeneous-concat",
      r#"defn bad-buf-list-heterogeneous-concat ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:concat buf $ [] |oops
              &buf-list:to-list buf"#,
      "Fn (-> (List Number))",
    ),
    (
      "bad-buf-list-param-wrong-push",
      r#"defn bad-buf-list-param-wrong-push (buf)
            &buf-list:push buf |oops"#,
      "Fn (BufList Number) (-> (BufList Number))",
    ),
  ] {
    let invalid_source = format!(
      r#"{{}}
  :package |demo
  :entries $ {{}}
    :default $ {{}} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {{}}
    'demo.main $ %{{}} 'FileEntry
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {{}}
        '{name} $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ {body}
          :schema $ quote $ {schema}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#
    );
    let outcome = check_edn_with(&invalid_source, &audit_opts);
    let text = format_check_diagnostics(&outcome);
    assert!(
      !outcome.is_ok() && text.contains("E_FN_ARG_TYPE_MISMATCH"),
      "expected E_FN_ARG_TYPE_MISMATCH for demo.main/{name} under proof audit, got:\n{text}"
    );
  }
}

#[test]
fn native_dylib_async_fn_returns_native_async_capability_for_ffi_task() {
  let source = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:target :native)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'ok-call-dylib-edn-fn-task $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-call-dylib-edn-fn-task (cb)
            ffi:task $ &call-dylib-edn-fn |/tmp/libdemo |watch cb
          :schema $ quote $ Fn (Fn String (-> Unit)) (-> FfiTask) (:features :io)
        'ok-try-call-dylib-edn-fn-task $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-try-call-dylib-edn-fn-task (cb)
            match (&try-call-dylib-edn-fn |/tmp/libdemo |watch cb)
              (:ok cap) (Result :ok (ffi:task cap))
              (:err msg) (Result :err msg)
          :schema $ quote $ Fn (Fn String (-> Unit)) (-> (Result FfiTask String)) (:features :io)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
"#;
  let outcome = check_all_defs_edn(source);
  let text = format_check_diagnostics(&outcome);
  assert!(outcome.is_ok(), "{text}");
  assert_def_passed(&outcome, "demo.main", "ok-call-dylib-edn-fn-task");
  assert_def_passed(&outcome, "demo.main", "ok-try-call-dylib-edn-fn-task");
}
