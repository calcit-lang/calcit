use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use calcit::test_support::CheckOptions;

use crate::in_process::{check_default_edn, check_edn_with, format_check_diagnostics};

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-defexternal-union-{}-{nonce}-{counter}", std::process::id()));
    fs::create_dir(&path).expect("temporary project should create");
    Self(path)
  }

  fn path(&self) -> &Path {
    &self.0
  }
}

impl Drop for TestDirectory {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

fn run_calcit(snapshot: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("--tips-level")
    .arg("none")
    .arg(snapshot)
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn assert_success(output: &Output, context: &str) {
  assert!(
    output.status.success(),
    "{context} failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
}

#[test]
fn defexternal_union_positive_query_ir_and_format_cli() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let emit_dir = directory.path().join("js-out");

  let snapshot_source = r#"{} (:package |defexternal-union-demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'ArrayBufferHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ArrayBufferHost (:target :browser)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'Float32ArrayHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal Float32ArrayHost (:target :browser)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'Uint8ArrayHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal Uint8ArrayHost (:target :browser)
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
        'BufferSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union BufferSource (:target :browser)
            ArrayBufferHost Float32ArrayHost Uint8ArrayHost
          :examples $ []
          :schema $ quote UnionDef
        'ExtendedBufferSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union ExtendedBufferSource (:target :browser)
            BufferSource Uint8ArrayHost
          :examples $ []
          :schema $ quote UnionDef
        'GpuQueueHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuQueueHost (:target :browser)
            :names $ {} (:write-buffer! |writeBuffer)
            .write-buffer! $ Fn GpuQueueHost Number ExtendedBufferSource (-> Unit)
          :examples $ []
          :schema $ quote Trait
        'upload-raw $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn upload-raw (buf) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|(buf) => buf.byteLength")
          :schema $ quote $ Fn BufferSource (-> Number) (:features :js-ffi)
        'forward-source $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward-source (queue src)
            fn-type $ Fn GpuQueueHost BufferSource (-> Number) (:features :js-ffi)
            .write-buffer! queue 0 src
            upload-raw src
          :examples $ []
          :schema $ quote $ Fn GpuQueueHost BufferSource (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (queue ab f32 u8)
            fn-type $ Fn GpuQueueHost ArrayBufferHost Float32ArrayHost Uint8ArrayHost (-> Number) (:features :js-ffi)
            + (forward-source queue ab) (forward-source queue f32) (upload-raw u8)
          :examples $ []
          :schema $ quote $ Fn GpuQueueHost ArrayBufferHost Float32ArrayHost Uint8ArrayHost (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  fs::write(&snapshot, snapshot_source).expect("snapshot should write");

  // 1. Strict check-only passes.
  let check = check_default_edn(snapshot_source);
  assert!(check.is_ok(), "browser --check-only failed:\n{}", format_check_diagnostics(&check));

  // 2. calcit query def & calcit query type handle defexternal-union cleanly.
  let query_def = run_calcit(&snapshot, &["query", "def", "app.main/BufferSource"]);
  assert_success(&query_def, "calcit query def app.main/BufferSource");
  let query_def_stdout = String::from_utf8_lossy(&query_def.stdout);
  assert!(
    query_def_stdout.contains("BufferSource") && query_def_stdout.contains("ArrayBufferHost"),
    "query def output should describe BufferSource:\n{query_def_stdout}"
  );

  let query_type = run_calcit(&snapshot, &["query", "type", "app.main/BufferSource"]);
  assert_success(&query_type, "calcit query type app.main/BufferSource");
  let query_type_stdout = String::from_utf8_lossy(&query_type.stdout);
  assert!(
    query_type_stdout.contains("union") && query_type_stdout.contains("ArrayBufferHost"),
    "query type output should report union shape:\n{query_type_stdout}"
  );

  // 3. calcit ir --sources-only handles defexternal-union cleanly.
  let ir_sources = run_calcit(&snapshot, &["--emit-path", emit_dir.to_str().unwrap(), "ir", "--sources-only"]);
  assert_success(&ir_sources, "calcit ir --sources-only");

  // 4. calcit edit format handles defexternal-union cleanly and stays valid after formatting.
  let fmt_out = run_calcit(&snapshot, &["edit", "format"]);
  assert_success(&fmt_out, "calcit edit format");
  let recheck = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&recheck, "calcit --check-only after edit format");
}

#[test]
fn defexternal_union_accepts_target_neutral_js_defexternal_across_namespaces() {
  let snapshot_source = r#"{} (:package |defexternal-union-target-neutral)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'js-ffi.typed-arrays $ %{} 'FileEntry
      :defs $ {}
        'Float32ArrayHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal Float32ArrayHost
            :names $ {} (:byte-length |byteLength)
            :byte-length Number
          :examples $ []
          :schema $ quote Trait
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-ffi.typed-arrays
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'GpuBufferHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuBufferHost (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'BrowserBufferSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union BrowserBufferSource (:target :browser)
            Float32ArrayHost GpuBufferHost
          :examples $ []
          :schema $ quote UnionDef
        'GpuQueueHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal GpuQueueHost (:target :browser)
            :names $ {} (:write-buffer! |writeBuffer)
            .write-buffer! $ Fn GpuQueueHost Number BrowserBufferSource (-> Unit)
          :examples $ []
          :schema $ quote Trait
        'inspect-source $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inspect-source (src) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|(src) => src.byteLength ?? src.size")
          :schema $ quote $ Fn BrowserBufferSource (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (queue f32 buf)
            fn-type $ Fn GpuQueueHost Float32ArrayHost GpuBufferHost (-> Number) (:features :js-ffi)
            .write-buffer! queue 0 f32
            + (inspect-source f32) (inspect-source buf)
          :examples $ []
          :schema $ quote $ Fn GpuQueueHost Float32ArrayHost GpuBufferHost (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            js-ffi.typed-arrays :refer $ Float32ArrayHost
"#;

  let check = check_default_edn(snapshot_source);
  assert!(
    check.is_ok(),
    "target-neutral defexternal inside :browser defexternal-union should pass:\n{}",
    format_check_diagnostics(&check)
  );
}

#[test]
fn weak_types_does_not_flag_typed_defexternal_member_access() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");

  let snapshot_source = r#"{} (:package |app)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.hosts $ %{} 'FileEntry
      :defs $ {}
        'JsArrayLikeHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal JsArrayLikeHost
            :length Number
          :examples $ []
          :schema $ quote Trait
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.hosts
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'typed-cast-prefix $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-cast-prefix (x)
            .-length (js-cast x JsArrayLikeHost)
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'typed-cast-infix $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-cast-infix (x)
            (js-cast x hosts/JsArrayLikeHost) .-length
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'typed-param-access $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-param-access (arr)
            + (.-length arr) arr.-length
          :examples $ []
          :schema $ quote $ Fn JsArrayLikeHost (-> Number) (:features :js-ffi)
        'typed-let-access $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-let-access (x)
            let
                arr $ js-cast x JsArrayLikeHost
              .-length arr
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'bare-js-object-access $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bare-js-object-access (raw)
            + (.-length raw) (.-length (js-cast raw JsObject))
          :examples $ []
          :schema $ quote $ Fn JsObject (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () nil
          :examples $ []
          :schema $ quote $ Fn (-> Nil)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            app.hosts :refer $ JsArrayLikeHost
            app.hosts :as hosts
"#;

  fs::write(&snapshot, snapshot_source).expect("snapshot should write");
  let output = run_calcit(&snapshot, &["analyze", "weak-types", "--format", "json"]);
  assert_success(&output, "calcit analyze weak-types --format json");
  let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).expect("weak-types --format json should return valid JSON");
  assert_eq!(
    parsed["data"]["summary"]["hygiene"]["untyped_js_access"],
    serde_json::json!(2),
    "only bare JsObject accesses should be flagged, got:\n{}",
    serde_json::to_string_pretty(&parsed).unwrap_or_default()
  );
  let findings = parsed["data"]["hygiene_findings"].as_array().expect("hygiene_findings array");
  assert!(
    findings.iter().all(|f| f["name"] == "bare-js-object-access"),
    "no typed defexternal access should appear in hygiene_findings:\n{}",
    serde_json::to_string_pretty(&parsed).unwrap_or_default()
  );
}

#[test]
fn defexternal_union_rejects_non_member_non_external_cross_target_and_match() {
  // 1. Non-member host rejected when passed to BufferSource.
  let non_member_source = r#"{} (:package |defexternal-union-non-member)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'HostB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostB (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'OtherHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal OtherHost (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'PairSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union PairSource (:target :browser)
            HostA HostB
          :examples $ []
          :schema $ quote UnionDef
        'consume $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume (x)
            fn-type $ Fn PairSource (-> Number) (:features :js-ffi)
            , 1
          :examples $ []
          :schema $ quote $ Fn PairSource (-> Number) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (other)
            fn-type $ Fn OtherHost (-> Number) (:features :js-ffi)
            consume other
          :examples $ []
          :schema $ quote $ Fn OtherHost (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let non_member = check_default_edn(non_member_source);
  assert!(!non_member.is_ok(), "non-member host must be rejected");
  let non_member_msg = format_check_diagnostics(&non_member);
  assert!(
    non_member_msg.contains("E_FN_ARG_TYPE_MISMATCH"),
    "expected E_FN_ARG_TYPE_MISMATCH for non-member host, got:\n{non_member_msg}"
  );

  // 2. Non-external member (Number / defstruct) in defexternal-union rejected.
  let non_external_source = r#"{} (:package |defexternal-union-non-external)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'BadUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union BadUnion (:target :browser)
            HostA Number
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x)
            fn-type $ Fn BadUnion (-> Unit) (:features :js-ffi)
            , &unit
          :examples $ []
          :schema $ quote $ Fn BadUnion (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let non_external = check_default_edn(non_external_source);
  assert!(!non_external.is_ok(), "non-external member must be rejected");
  let non_external_msg = format_check_diagnostics(&non_external);
  assert!(
    non_external_msg.contains("E_JS_FFI_CONTRACT") && non_external_msg.contains("defexternal"),
    "expected E_JS_FFI_CONTRACT for non-external member, got:\n{non_external_msg}"
  );

  // 3. Cross-target member (:node inside :browser) rejected.
  let cross_target_source = r#"{} (:package |defexternal-union-cross-target)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'BrowserHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BrowserHost (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'NodeHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal NodeHost (:target :node)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'MixedUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union MixedUnion (:target :browser)
            BrowserHost NodeHost
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x)
            fn-type $ Fn MixedUnion (-> Unit) (:features :js-ffi)
            , &unit
          :examples $ []
          :schema $ quote $ Fn MixedUnion (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let cross_target = check_default_edn(cross_target_source);
  assert!(!cross_target.is_ok(), "cross-target member must be rejected");
  let cross_target_msg = format_check_diagnostics(&cross_target);
  assert!(
    cross_target_msg.contains("E_JS_FFI_CONTRACT") && cross_target_msg.contains("browser") && cross_target_msg.contains("node"),
    "expected cross-target E_JS_FFI_CONTRACT, got:\n{cross_target_msg}"
  );

  // 4. match dispatch on defexternal-union rejected.
  let match_source = r#"{} (:package |defexternal-union-match)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'HostB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostB (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'PairSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union PairSource (:target :browser)
            HostA HostB
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x)
            fn-type $ Fn PairSource (-> Number) (:features :js-ffi)
            match x
              (HostA a) (a :size)
              (HostB b) (b :size)
          :examples $ []
          :schema $ quote $ Fn PairSource (-> Number) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let match_check = check_default_edn(match_source);
  assert!(!match_check.is_ok(), "match on defexternal-union must be rejected");
  let match_msg = format_check_diagnostics(&match_check);
  assert!(
    match_msg.contains("E_JS_FFI_CONTRACT") && match_msg.contains("match cannot dispatch"),
    "expected match rejection on defexternal-union, got:\n{match_msg}"
  );

  // 5. defexternal-union rejected on :target :native and :target :wasm and in static-core.
  let target_gate_source = r#"{} (:package |defexternal-union-target-gate)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :wasm $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'HostB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostB (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'PairSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union PairSource (:target :browser)
            HostA HostB
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit)
            let
                _ PairSource
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let native_check = check_default_edn(target_gate_source);
  assert!(!native_check.is_ok(), "defexternal-union must be rejected on :target :native");
  assert!(
    format_check_diagnostics(&native_check).contains("E_TARGET_MISMATCH"),
    "expected E_TARGET_MISMATCH on native, got:\n{}",
    format_check_diagnostics(&native_check)
  );
  let wasm_check = check_edn_with(target_gate_source, &CheckOptions::new().with_entry("wasm"));
  assert!(!wasm_check.is_ok(), "defexternal-union must be rejected on :target :wasm");
  assert!(
    format_check_diagnostics(&wasm_check).contains("E_TARGET_MISMATCH"),
    "expected E_TARGET_MISMATCH on wasm, got:\n{}",
    format_check_diagnostics(&wasm_check)
  );

  // 6. Regular defunion cannot nest defexternal-union (preserves defunion O(1) dispatch invariant).
  let nested_in_defunion_source = r#"{} (:package |defexternal-union-in-defunion)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'HostB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostB (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'PairSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union PairSource (:target :browser)
            HostA HostB
          :examples $ []
          :schema $ quote UnionDef
        'BadRegularUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadRegularUnion String PairSource
          :examples $ []
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit)
            let
                _ BadRegularUnion
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let nested_in_defunion = check_default_edn(nested_in_defunion_source);
  assert!(!nested_in_defunion.is_ok(), "defunion nesting defexternal-union must be rejected");
  assert!(
    format_check_diagnostics(&nested_in_defunion).contains("E_UNION_CONTRACT"),
    "expected E_UNION_CONTRACT, got:\n{}",
    format_check_diagnostics(&nested_in_defunion)
  );

  // 7. :ffi :js return position cannot return defexternal-union.
  let ffi_return_source = r#"{} (:package |defexternal-union-ffi-return)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'HostA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostA (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'HostB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal HostB (:target :browser)
            :size Number
          :examples $ []
          :schema $ quote Trait
        'PairSource $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal-union PairSource (:target :browser)
            HostA HostB
          :examples $ []
          :schema $ quote UnionDef
        'bad-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-return () (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :browser)
            :js $ {} (:inline "|() => new ArrayBuffer(4)")
          :schema $ quote $ Fn (-> PairSource) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Unit) (:features :js-ffi)
            bad-return
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let ffi_return_dir = TestDirectory::create();
  let ffi_return_path = ffi_return_dir.path().join("calcit.cirru");
  fs::write(&ffi_return_path, ffi_return_source).expect("ffi return snapshot should write");
  let ffi_return = run_calcit(&ffi_return_path, &["--check-only"]);
  assert!(
    !ffi_return.status.success(),
    ":ffi :js returning defexternal-union must be rejected"
  );
  let ffi_return_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&ffi_return.stdout),
    String::from_utf8_lossy(&ffi_return.stderr)
  );
  assert!(
    ffi_return_output.contains("unsupported ABI type"),
    "expected unsupported ABI type for :ffi :js return, got:\n{ffi_return_output}"
  );
}
