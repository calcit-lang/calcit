use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_DIRECTORY_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
  fn create() -> Self {
    let nonce = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("test clock should be valid")
      .as_nanos();
    let counter = TEST_DIRECTORY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("calcit-union-external-object-{}-{nonce}-{counter}", std::process::id()));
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
fn union_external_object_trait_runs_in_js_and_is_rejected_on_wasm() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let emit_dir = directory.path().join("js-out");

  let snapshot_source = r#"
{}
  :about "|test snapshot for #2903"
  :package |union-host-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :node $ {} (:description |) (:init-fn 'app.main/node-main!) (:mode :js) (:reload-fn 'app.main/node-main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :wasm-entry $ {} (:description |) (:init-fn 'app.main/wasm-main!) (:mode :native) (:reload-fn 'app.main/wasm-main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'js-ffi.browser $ %{} 'FileEntry
      :defs $ {}
        'BlobHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BlobHost
            :target :browser
            :size Number
            :type String
          :examples $ []
          :schema $ quote Trait
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns js-ffi.browser
        :examples $ []
        :schema $ quote Dynamic
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'UploadFile $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion UploadFile String js-ffi.browser/BlobHost
          :examples $ []
          :schema $ quote UnionDef
        'describe-upload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-upload (file)
            hint-fn $ Fn UploadFile (-> String) (:features :js-ffi)
            match file
              (String path) (str |path: path)
              (BlobHost blob) (str |blob: (blob :type) |: (blob :size))
          :examples $ []
          :schema $ quote $ Fn UploadFile (-> String) (:features :js-ffi)
        'make-blob-upload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-blob-upload ()
            hint-fn $ Fn (-> UploadFile) (:features :js-ffi)
            js-cast (calcit.js/new js/Blob (calcit.js/js-array |hello) (js-object (:type |text/plain))) BlobHost
          :examples $ []
          :schema $ quote $ Fn (-> UploadFile) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= |path:report.txt (describe-upload |report.txt)
            assert= |blob:text/plain:5 (describe-upload (make-blob-upload))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
        'describe-node-upload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-node-upload (file)
            hint-fn $ Fn UploadFile (-> String)
            match file
              (String path) (str |path: path)
              (BlobHost _blob) |blob
          :examples $ []
          :schema $ quote $ Fn UploadFile (-> String)
        'node-main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn node-main! ()
            hint-fn $ Fn (-> Unit)
            assert= |path:report.txt (describe-node-upload |report.txt)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'wasm-main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wasm-main! ()
            hint-fn $ Fn (-> Unit)
            describe-node-upload |report.txt
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            js-ffi.browser :refer $ BlobHost
        :examples $ []
        :schema $ quote Dynamic
"#;

  fs::write(&snapshot, snapshot_source).expect("snapshot should write");

  // 1. Both browser and node entries pass strict --check-only.
  let browser_check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&browser_check, "browser --check-only");
  let node_check = run_calcit(&snapshot, &["--entry", "node", "--check-only"]);
  assert_success(&node_check, "node --check-only");

  // 2. Emit JS and run in Node.js against both String and real globalThis.Blob.
  let emit_js = run_calcit(&snapshot, &["--emit-path", emit_dir.to_str().unwrap(), "js"]);
  assert_success(&emit_js, "calcit js");

  let script = r#"
import { mkdir, symlink } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
const runtimeRoot = process.env.CALCIT_RUNTIME_ROOT;
const packageScope = join(projectPath, "node_modules", "@calcit");
await mkdir(packageScope, { recursive: true });
await symlink(runtimeRoot, join(packageScope, "procs"), process.platform === "win32" ? "junction" : "dir");
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();
"#;
  let node_run = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", directory.path())
    .env("CALCIT_JS_EMIT_PATH", &emit_dir)
    .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
    .output()
    .expect("node command should run");
  assert_success(&node_run, "generated JavaScript execution with String and Blob");

  // 3. WASM and WASI targets must explicitly reject external-object union members.
  #[cfg(feature = "wasm")]
  {
    let wasm_out = directory.path().join("wasm-out");
    let wasm_build = run_calcit(
      &snapshot,
      &["--entry", "wasm-entry", "--emit-path", wasm_out.to_str().unwrap(), "wasm"],
    );
    assert!(
      !wasm_build.status.success(),
      "calcit wasm should reject external-object union member"
    );
    let wasm_stderr = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasm_build.stdout),
      String::from_utf8_lossy(&wasm_build.stderr)
    );
    assert!(
      wasm_stderr.contains("E_WASM_UNSUPPORTED_JS_FFI"),
      "expected E_WASM_UNSUPPORTED_JS_FFI from calcit wasm, got:\n{wasm_stderr}"
    );

    let wasi_out = directory.path().join("wasi-out");
    let wasi_build = run_calcit(
      &snapshot,
      &["--entry", "wasm-entry", "--emit-path", wasi_out.to_str().unwrap(), "wasi"],
    );
    assert!(
      !wasi_build.status.success(),
      "calcit wasi should reject external-object union member"
    );
    let wasi_stderr = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasi_build.stdout),
      String::from_utf8_lossy(&wasi_build.stderr)
    );
    assert!(
      wasi_stderr.contains("E_WASM_UNSUPPORTED_JS_FFI"),
      "expected E_WASM_UNSUPPORTED_JS_FFI from calcit wasi, got:\n{wasi_stderr}"
    );
  }
}

#[test]
fn node_buffer_utf8_boundary_rejects_js_cast_and_decodes_without_unsafe_coerce() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let emit_dir = directory.path().join("js-out");

  let snapshot_source = r#"
{}
  :about "|test snapshot for #3110"
  :package |node-buffer-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'BufferHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BufferHost
            :target :node
            .to-string $ Fn BufferHost String (-> String)
          :examples $ []
          :schema $ quote Trait
        'decode-base64-utf8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-base64-utf8 (content)
            hint-fn $ Fn String (-> (Result String String)) (:features :js-ffi)
            .and-then
              try-decode-map-as (js/Buffer.from content |base64) Buffer
              fn (buf) (.to-utf8 buf)
          :examples $ []
          :schema $ quote $ Fn String (-> (Result String String)) (:features :js-ffi)
        'decode-host-buffer-checked $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-host-buffer-checked (raw)
            hint-fn $ Fn JsObject (-> (Result String String)) (:features :js-ffi)
            .and-then
              try-decode-map-as raw Buffer
              fn (buf) (.to-utf8 buf)
          :examples $ []
          :schema $ quote $ Fn JsObject (-> (Result String String)) (:features :js-ffi)
        'decode-host-buffer-raw $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-host-buffer-raw (raw)
            hint-fn $ Fn JsObject (-> (Result Buffer String)) (:features :js-ffi)
            try-decode-map-as raw Buffer
          :examples $ []
          :schema $ quote $ Fn JsObject (-> (Result Buffer String)) (:features :js-ffi)
        'decode-guarded-buffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-guarded-buffer (raw)
            hint-fn $ Fn Dynamic (-> (Result String String)) (:features :js-ffi) (:open :decode)
            if (buffer? raw)
              .to-utf8 raw
              Result :err |expected-buffer
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> (Result String String)) (:features :js-ffi) (:open :decode)
        'try-cast-buffer-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-cast-buffer-host (raw)
            hint-fn $ Fn JsObject (-> app.main/BufferHost) (:features :js-ffi)
            js-cast raw 'BufferHost
          :examples $ []
          :schema $ quote $ Fn JsObject (-> app.main/BufferHost) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= (Result :ok |Cirru) (decode-base64-utf8 |Q2lycnU=)
            assert= (Result :ok |你好) (decode-base64-utf8 |5L2g5aW9)
            assert= (Result :ok |) (decode-base64-utf8 |)
            assert= true $ .err? (decode-base64-utf8 |//4=)
            assert= (Result :ok |你好) (decode-guarded-buffer (js/Buffer.from |5L2g5aW9 |base64))
            assert= (Result :err |expected-buffer) (decode-guarded-buffer (js-object (:a 1)))
            assert= true $ .err? (decode-guarded-buffer (js/Buffer.from |/w== |base64))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#;

  fs::write(&snapshot, snapshot_source).expect("snapshot should write");

  // 1. Strict check-only passes cleanly (including --deny-migration-warnings on the try-decode-map-as boundary).
  let check = run_calcit(&snapshot, &["--check-only"]);
  assert_success(&check, "node --check-only");
  let strict_check = run_calcit(&snapshot, &["--deny-migration-warnings", "--check-only", "--ns", "app.main"]);
  assert!(
    !strict_check.status.success(),
    "decode-guarded-buffer uses (:open :decode) + buffer?, so --deny-migration-warnings should still flag only decode-guarded-buffer"
  );
  let strict_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&strict_check.stdout),
    String::from_utf8_lossy(&strict_check.stderr)
  );
  assert!(
    strict_output.contains("- [failed] app.main/decode-guarded-buffer")
      && strict_output.contains("- [passed] app.main/decode-base64-utf8")
      && strict_output.contains("- [passed] app.main/decode-host-buffer-checked"),
    "try-decode-map-as adapters must stay clean under --deny-migration-warnings, got:\n{strict_output}"
  );

  // Remove decode-guarded-buffer + its call in main! to prove the try-decode-map-as path passes --deny-migration-warnings with zero warnings.
  let clean_snapshot = directory.path().join("clean-calcit.cirru");
  fs::write(
    &clean_snapshot,
    r#"
{}
  :about "|clean node buffer boundary without runtime type predicate"
  :package |node-buffer-clean
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'decode-base64-utf8 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-base64-utf8 (content)
            hint-fn $ Fn String (-> (Result String String)) (:features :js-ffi)
            .and-then
              try-decode-map-as (js/Buffer.from content |base64) Buffer
              fn (buf) (.to-utf8 buf)
          :examples $ []
          :schema $ quote $ Fn String (-> (Result String String)) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= (Result :ok |你好) (decode-base64-utf8 |5L2g5aW9)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("clean snapshot should write");
  assert_success(
    &run_calcit(&clean_snapshot, &["--deny-migration-warnings", "--check-only"]),
    "try-decode-map-as + .to-utf8 must pass --deny-migration-warnings",
  );

  // 2. Emit JS and execute in Node.js against real Buffer.from, invalid UTF-8, plain Uint8Array, and js-cast.
  let emit_js = run_calcit(&snapshot, &["--emit-path", emit_dir.to_str().unwrap(), "js"]);
  assert_success(&emit_js, "calcit js");

  let script = r#"
import assert from "node:assert/strict";
import { mkdir, symlink } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import vm from "node:vm";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
const runtimeRoot = process.env.CALCIT_RUNTIME_ROOT;
const packageScope = join(projectPath, "node_modules", "@calcit");
await mkdir(packageScope, { recursive: true });
await symlink(runtimeRoot, join(packageScope, "procs"), process.platform === "win32" ? "junction" : "dir");
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();

const cirruRes = generated.decode_base64_utf8("Q2lycnU=");
assert.equal(cirruRes.tag, "ok");
assert.equal(cirruRes.fields[0], "Cirru");

const okRes = generated.decode_base64_utf8("5L2g5aW9");
assert.equal(okRes.tag, "ok");
assert.equal(okRes.fields[0], "你好");

// Node Buffer must be isolated into an owned plain Uint8Array so mutating the Node slab cannot affect Calcit Buffer.
const nodeBuf = Buffer.from("Q2lycnU=", "base64");
const rawBufRes = generated.decode_host_buffer_raw(nodeBuf);
assert.equal(rawBufRes.tag, "ok");
const isolated = rawBufRes.fields[0];
assert.equal(Object.getPrototypeOf(isolated), Uint8Array.prototype);
assert.equal(Buffer.isBuffer(isolated), false);
assert.equal(isolated.byteOffset, 0);
assert.equal(isolated.byteLength, isolated.buffer.byteLength);
nodeBuf[0] = 0x58;
assert.equal(new TextDecoder("utf-8", { fatal: true }).decode(isolated), "Cirru");

// Sliced Uint8Array views must also be isolated from their backing ArrayBuffer.
const backing = new Uint8Array([0, 67, 105, 114, 114, 117, 0]);
const sliceRes = generated.decode_host_buffer_raw(backing.subarray(1, 6));
assert.equal(sliceRes.tag, "ok");
backing[1] = 0x58;
assert.equal(new TextDecoder("utf-8", { fatal: true }).decode(sliceRes.fields[0]), "Cirru");

// Cross-realm Uint8Array must be accepted and isolated into a local Uint8Array by try-decode-map-as,
// while non-copying validate_data_shape guards still reject foreign-realm Uint8Arrays to stay aligned with buffer?.
const procs = await import(pathToFileURL(join(runtimeRoot, "lib", "calcit.procs.mjs")).href);
const bufferShape = { version: 3, root: 0, nodes: [{ kind: "buffer" }] };
const foreignBytes = vm.runInNewContext("new Uint8Array([67, 105, 114, 114, 117])");
assert.equal(foreignBytes instanceof Uint8Array, false);
assert.equal(procs.validate_data_shape(foreignBytes, bufferShape), false);
assert.equal(procs.validate_data_shape(isolated, bufferShape), true);
const foreignDecoded = generated.decode_host_buffer_checked(foreignBytes);
assert.equal(foreignDecoded.tag, "ok");
assert.equal(foreignDecoded.fields[0], "Cirru");

// BOM must be preserved and malformed UTF-8 must return :err rather than U+FFFD replacement.
const bomRes = generated.decode_host_buffer_checked(Buffer.from([0xef, 0xbb, 0xbf, 0x61]));
assert.equal(bomRes.tag, "ok");
assert.equal(bomRes.fields[0], "\ufeffa");

for (const bad of [Buffer.from([0xff, 0xfe]), new Uint8Array([0xff]), Buffer.from([0xed, 0xa0, 0x80])]) {
  const errRes = generated.decode_host_buffer_checked(bad);
  assert.equal(errRes.tag, "err", "invalid UTF-8 bytes must return Result :err");
  assert.ok(!errRes.fields[0].includes("\ufffd"), "invalid UTF-8 must not silently decode to U+FFFD");
}

for (const nonBuffer of [{}, null, undefined, "hello", 42, new DataView(new ArrayBuffer(4)), new Uint16Array([1, 2])]) {
  const errRes = generated.decode_host_buffer_checked(nonBuffer);
  assert.equal(errRes.tag, "err", `non-buffer ${String(nonBuffer)} must return Result :err`);
}

// js-cast must continue to reject plain Uint8Array, Node Buffer, and cross-realm Uint8Array with actionable guidance.
for (const bytes of [new Uint8Array([1, 2]), Buffer.from("Q2lycnU=", "base64"), foreignBytes]) {
  assert.throws(
    () => generated.try_cast_buffer_host(bytes),
    /js-cast app\.main\/BufferHost: expected a JavaScript host object \(got Buffer\/Uint8Array; use try-decode-map-as \.\.\. Buffer and \.to-utf8 instead of js-cast\)/
  );
}
"#;
  let node_run = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", directory.path())
    .env("CALCIT_JS_EMIT_PATH", &emit_dir)
    .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
    .output()
    .expect("node command should run");
  assert_success(&node_run, "Node Buffer UTF-8 boundary execution");
}

#[test]
fn js_string_boundary_preserves_js_methods_without_relaxing_js_cast() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  let emit_dir = directory.path().join("js-out");

  let snapshot_source = r#"
{}
  :about "|test snapshot for #3126 js-string boundary"
  :package |js-string-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'StringHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal StringHost
            :target :node
            .replace $ Fn StringHost String String (-> String)
          :examples $ []
          :schema $ quote Trait
        'replace-first-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn replace-first-js (text pattern replacement)
            hint-fn $ Fn String String String (-> String) (:features :js-ffi)
            .replace (js-string text) pattern replacement
          :examples $ []
          :schema $ quote $ Fn String String String (-> String) (:features :js-ffi)
        'replace-regex-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn replace-regex-js (text regex callback)
            hint-fn $ Fn String JsObject (Fn String (-> String)) (-> String) (:features :js-ffi)
            .replace-regex (js-string text) regex callback
          :examples $ []
          :schema $ quote $ Fn String JsObject (Fn String (-> String)) (-> String) (:features :js-ffi)
        'camel-case-kebab $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn camel-case-kebab (text)
            hint-fn $ Fn String (-> String) (:features :js-ffi)
            .replace-regex (js-string text) (calcit.js/new js/RegExp |-[a-z] |g) $ fn (matched)
              .to-upper-case $ js-string (&str:rest matched)
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:features :js-ffi)
        'to-upper-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-upper-js (text)
            hint-fn $ Fn String (-> String) (:features :js-ffi)
            .to-upper-case (js-string text)
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:features :js-ffi)
        'to-lower-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn to-lower-js (text)
            hint-fn $ Fn String (-> String) (:features :js-ffi)
            .to-lower-case (js-string text)
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:features :js-ffi)
        'char-code-at-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn char-code-at-js (text idx)
            hint-fn $ Fn String Number (-> (Option Number)) (:features :js-ffi)
            .char-code-at (js-string text) idx
          :examples $ []
          :schema $ quote $ Fn String Number (-> (Option Number)) (:features :js-ffi)
        'keyboard-code-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn keyboard-code-js (text)
            hint-fn $ Fn String (-> (Option Number)) (:features :js-ffi)
            .char-code-at (js-string (.to-upper-case (js-string text))) 0
          :examples $ []
          :schema $ quote $ Fn String (-> (Option Number)) (:features :js-ffi)
        'format-pure-caller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn format-pure-caller (text)
            hint-fn $ Fn String (-> String)
            to-upper-js $ replace-first-js text |a |x
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'try-cast-string-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-cast-string-host (raw)
            hint-fn $ Fn JsObject (-> app.main/StringHost) (:features :js-ffi)
            js-cast raw 'StringHost
          :examples $ []
          :schema $ quote $ Fn JsObject (-> app.main/StringHost) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= |xa $ replace-first-js |aa |a |x
            assert= |xx $ &str:replace |aa |a |x
            assert= |fooBarBaz $ camel-case-kebab |foo-bar-baz
            assert= |HELLO-WORLD $ to-upper-js |hello-World
            assert= |hello-world $ to-lower-js |HELLO-World
            assert= |XA $ format-pure-caller |aa
            assert= (Option :some 97) $ char-code-at-js |a 0
            assert= (Option :some 223) $ char-code-at-js |ß 0
            assert= (Option :some 233) $ char-code-at-js |é 0
            assert= (Option :some 55357) $ char-code-at-js |🐈 0
            assert= (Option :some 56328) $ char-code-at-js |🐈 1
            assert= (Option :none) $ char-code-at-js |🐈 2
            assert= (Option :none) $ char-code-at-js | 0
            assert= (Option :none) $ char-code-at-js |ab -1
            assert= (Option :none) $ char-code-at-js |ab 1.5
            assert= (Option :none) $ char-code-at-js |ab 2
            assert= (Option :some 97) $ char-code-at-js |ab 0
            assert= (Option :some 98) $ char-code-at-js |ab 1
            assert= (Option :some 65) $ keyboard-code-js |a
            assert= (Option :some 83) $ keyboard-code-js |ß
            assert= (Option :some 201) $ keyboard-code-js |é
            assert= (Option :some 55357) $ keyboard-code-js |🐈
            assert= (Option :none) $ keyboard-code-js |
            assert= (Option :some 65) $ keyboard-code-js |ab
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#;
  fs::write(&snapshot, snapshot_source).expect("snapshot should write");

  // 1. Clean strict check-only and --deny-migration-warnings without unsafe-coerce.
  assert_success(&run_calcit(&snapshot, &["--check-only"]), "js-string --check-only");
  assert_success(
    &run_calcit(&snapshot, &["--deny-migration-warnings", "--check-only", "--ns", "app.main"]),
    "js-string --deny-migration-warnings",
  );
  assert_success(&run_calcit(&snapshot, &["js", "--check-only"]), "js-string js --check-only");

  // 2. Negative compile-time checks: missing :js-ffi feature, non-String arg, :target :native, and WASM rejection.
  let missing_feature_snapshot = directory.path().join("missing-feature.cirru");
  fs::write(
    &missing_feature_snapshot,
    r#"
{}
  :about "|missing :js-ffi negative check"
  :package |js-string-missing-feature
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> String)
            .to-upper-case (js-string |aa)
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("missing-feature snapshot should write");
  let missing_feature = run_calcit(&missing_feature_snapshot, &["js", "--check-only"]);
  assert!(!missing_feature.status.success(), "js-string without :js-ffi must fail");
  let missing_feature_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_feature.stdout),
    String::from_utf8_lossy(&missing_feature.stderr)
  );
  assert!(
    missing_feature_output.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED, got:\n{missing_feature_output}"
  );

  let bad_arg_snapshot = directory.path().join("bad-arg.cirru");
  fs::write(
    &bad_arg_snapshot,
    r#"
{}
  :about "|non-string js-string negative check"
  :package |js-string-bad-arg
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> String) (:features :js-ffi)
            .to-upper-case (js-string 123)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("bad-arg snapshot should write");
  let bad_arg = run_calcit(&bad_arg_snapshot, &["--check-only"]);
  assert!(!bad_arg.status.success(), "js-string on Number must fail static check");
  let bad_arg_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&bad_arg.stdout),
    String::from_utf8_lossy(&bad_arg.stderr)
  );
  assert!(
    bad_arg_output.contains("E_FN_ARG_TYPE_MISMATCH") || bad_arg_output.contains("E_CALL_ARGUMENT_MISMATCH"),
    "expected argument mismatch error, got:\n{bad_arg_output}"
  );

  let native_target_snapshot = directory.path().join("native-target.cirru");
  fs::write(
    &native_target_snapshot,
    r#"
{}
  :about "|native target js-string negative check"
  :package |js-string-native-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> String) (:features :js-ffi)
            .to-upper-case (js-string |aa)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("native-target snapshot should write");
  let native_target = run_calcit(&native_target_snapshot, &["--check-only"]);
  assert!(!native_target.status.success(), "js-string under :target :native must fail");
  let native_target_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_target.stdout),
    String::from_utf8_lossy(&native_target.stderr)
  );
  assert!(
    native_target_output.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH, got:\n{native_target_output}"
  );

  // Aliased local reference `(let ((f js-string)) (f |aa))` must also reject non-JS targets and missing :js-ffi.
  let aliased_native_snapshot = directory.path().join("aliased-native-target.cirru");
  fs::write(
    &aliased_native_snapshot,
    r#"
{}
  :about "|aliased js-string native target negative check"
  :package |js-string-aliased-native
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> String) (:features :js-ffi)
            let
                to-js js-string
              .to-upper-case (to-js |aa)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("aliased-native snapshot should write");
  let aliased_native = run_calcit(&aliased_native_snapshot, &["--check-only"]);
  assert!(
    !aliased_native.status.success(),
    "aliased js-string under :target :native must fail"
  );
  let aliased_native_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&aliased_native.stdout),
    String::from_utf8_lossy(&aliased_native.stderr)
  );
  assert!(
    aliased_native_output.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH for aliased js-string, got:\n{aliased_native_output}"
  );

  let aliased_missing_feature_snapshot = directory.path().join("aliased-missing-feature.cirru");
  fs::write(
    &aliased_missing_feature_snapshot,
    r#"
{}
  :about "|aliased js-string missing :js-ffi negative check"
  :package |js-string-aliased-missing-feature
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> String)
            let
                to-js js-string
              .to-upper-case (to-js |aa)
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("aliased-missing-feature snapshot should write");
  let aliased_missing_feature = run_calcit(&aliased_missing_feature_snapshot, &["js", "--check-only"]);
  assert!(
    !aliased_missing_feature.status.success(),
    "aliased js-string without :js-ffi must fail"
  );
  let aliased_missing_feature_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&aliased_missing_feature.stdout),
    String::from_utf8_lossy(&aliased_missing_feature.stderr)
  );
  assert!(
    aliased_missing_feature_output.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED for aliased js-string, got:\n{aliased_missing_feature_output}"
  );

  let wasm_target_snapshot = directory.path().join("wasm-target.cirru");
  fs::write(
    &wasm_target_snapshot,
    r#"
{}
  :about "|wasm target js-string negative check"
  :package |js-string-wasm-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= |AA $ .to-upper-case (js-string |aa)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote Dynamic
"#,
  )
  .expect("wasm-target snapshot should write");
  let wasm_target_check = run_calcit(&wasm_target_snapshot, &["--check-only"]);
  assert!(
    !wasm_target_check.status.success(),
    ":target :wasm check-only must reject js-string"
  );
  let wasm_target_check_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&wasm_target_check.stdout),
    String::from_utf8_lossy(&wasm_target_check.stderr)
  );
  assert!(
    wasm_target_check_output.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH from :target :wasm check-only, got:\n{wasm_target_check_output}"
  );

  #[cfg(feature = "wasm")]
  {
    let wasm_emit = run_calcit(
      &wasm_target_snapshot,
      &["wasm", "--emit-path", directory.path().join("out.wasm").to_str().unwrap()],
    );
    assert!(!wasm_emit.status.success(), "calcit wasm must reject js-string");
    let wasm_stderr = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasm_emit.stdout),
      String::from_utf8_lossy(&wasm_emit.stderr)
    );
    assert!(
      wasm_stderr.contains("E_WASM_UNSUPPORTED_JS_FFI") || wasm_stderr.contains("E_JS_FFI_TARGET_MISMATCH"),
      "expected WASM rejection for js-string, got:\n{wasm_stderr}"
    );
  }

  // 3. Emit JS and execute in Node.js against real @calcit/procs.
  let emit_js = run_calcit(&snapshot, &["--emit-path", emit_dir.to_str().unwrap(), "js"]);
  assert_success(&emit_js, "calcit js");

  let script = r#"
import assert from "node:assert/strict";
import { mkdir, symlink } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
const runtimeRoot = process.env.CALCIT_RUNTIME_ROOT;
const packageScope = join(projectPath, "node_modules", "@calcit");
await mkdir(packageScope, { recursive: true });
await symlink(runtimeRoot, join(packageScope, "procs"), process.platform === "win32" ? "junction" : "dir");
const { js_cast, _$n_js_str_$o_check, _$n_js_str_$o_char_code_at } = await import(pathToFileURL(join(runtimeRoot, "lib/calcit.procs.mjs")).href);
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();

// Positive Pointed Prompt cases via typed js-string adapters.
assert.equal(generated.replace_first_js("aa", "a", "x"), "xa");
assert.equal(generated.replace_first_js("a-b-c", "-", "_"), "a_b-c");
assert.equal(generated.replace_first_js("abc", "z", "x"), "abc");

// Regex callback replace: includes capture groups in regex so JS passes (match, g1, g2, offset, whole)
// while the fixed-arity Calcit callback `Fn String (-> String)` still receives only `match`.
assert.equal(
  generated.replace_regex_js("item-1 item-22", /([a-z]+)-([0-9]+)/g, (m) => `[${m.toUpperCase()}]`),
  "[ITEM-1] [ITEM-22]"
);
assert.equal(generated.camel_case_kebab("hello-world-case"), "helloWorldCase");
assert.equal(generated.to_upper_js("straße"), "STRASSE");
assert.equal(generated.to_lower_js("Hello-WORLD"), "hello-world");

// Checked UTF-16 code unit reader (.char-code-at) returning Option Number without leaking NaN.
for (const sample of ["a", "ß", "é", "🐈", "ab"]) {
  const res = generated.keyboard_code_js(sample);
  assert.equal(res.tag, "some");
  assert.equal(res.fields[0], sample.toUpperCase().charCodeAt(0));
}
assert.equal(generated.keyboard_code_js("").tag, "none");
assert.equal(generated.char_code_at_js("🐈", 0).fields[0], 0xd83d);
assert.equal(generated.char_code_at_js("🐈", 1).fields[0], 0xdc08);
assert.equal(generated.char_code_at_js("🐈", 2).tag, "none");
assert.equal(generated.char_code_at_js("", 0).tag, "none");
for (const badIdx of [-1, 1.5, 2, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
  assert.equal(generated.char_code_at_js("ab", badIdx).tag, "none");
}

// Negative: js_cast must STILL reject string primitives and general non-objects.
assert.throws(
  () => js_cast("a-b", "StringHost", [], ["replace"]),
  /js-cast StringHost: expected a JavaScript host object/
);
assert.throws(
  () => generated.try_cast_string_host("a-b"),
  /js-cast app\.main\/StringHost: expected a JavaScript host object/
);
for (const nonHost of [42, true, null, undefined, new Uint8Array([1, 2]), Buffer.from("ab")]) {
  assert.throws(
    () => js_cast(nonHost, "StringHost", [], ["replace"]),
    /js-cast StringHost: expected a JavaScript host object/
  );
}

// Negative: js-string runtime check rejects non-strings, and .replace-regex rejects non-RegExp or non-string callback returns.
for (const nonString of [42, {}, null, undefined, ["a"]]) {
  assert.throws(
    () => _$n_js_str_$o_check(nonString),
    /js-string expected a JavaScript string primitive/
  );
}
assert.throws(
  () => generated.replace_regex_js("abc", "a", (m) => m),
  /&js-str:replace-regex expected a JavaScript RegExp/
);
assert.throws(
  () => generated.replace_regex_js("abc", /a/, () => 123),
  /&js-str:replace-regex callback return expected a JavaScript string primitive/
);
assert.throws(
  () => _$n_js_str_$o_char_code_at(123, 0),
  /&js-str:char-code-at expected a JavaScript string primitive/
);
assert.throws(
  () => _$n_js_str_$o_char_code_at("abc", "0"),
  /&js-str:char-code-at expected a number index/
);
"#;
  let node_run = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", directory.path())
    .env("CALCIT_JS_EMIT_PATH", &emit_dir)
    .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
    .output()
    .expect("node command should run");
  assert_success(&node_run, "Node js-string boundary execution");
}

#[test]
fn js_callable_boundary_passes_checked_plugin_to_external_host_without_unsafe_coerce() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");
  fs::write(
    &snapshot,
    r#"
{}
  :about "|test snapshot for #3181 js-callable boundary"
  :package |js-callable-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'DayjsFactoryHost $ %{} 'CodeEntry (:doc "|Day.js factory host expecting a checked JS callable plugin")
          :code $ quote $ defexternal DayjsFactoryHost (:target :node)
            :names $ {} (:extend! |extend)
            .extend! $ Fn DayjsFactoryHost JsCallable (-> Unit)
          :examples $ []
          :schema $ quote Trait
        'install-plugin! $ %{} 'CodeEntry (:doc "|Check a JS plugin callable and pass it to Day.js extend without unsafe-coerce")
          :code $ quote $ defn install-plugin! (raw-factory raw-plugin)
            let
                factory $ js-cast raw-factory DayjsFactoryHost
                plugin $ js-callable raw-plugin
              .extend! factory plugin
          :examples $ []
          :schema $ quote $ Fn JsObject JsObject (-> Unit) (:features :js-ffi)
        'check-callable $ %{} 'CodeEntry (:doc "|Validate a JS callable at the :js-ffi boundary")
          :code $ quote $ defn check-callable (raw-plugin)
            js-callable raw-plugin
          :examples $ []
          :schema $ quote $ Fn JsObject (-> JsCallable) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ install-plugin!
                _ check-callable
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write js-callable snapshot");

  assert_success(&run_calcit(&snapshot, &["--check-only"]), "js-callable --check-only");
  assert_success(
    &run_calcit(&snapshot, &["--check-only", "--deny-migration-warnings"]),
    "js-callable --deny-migration-warnings",
  );
  assert_success(&run_calcit(&snapshot, &["js", "--check-only"]), "js-callable js --check-only");

  // Negative 1: using js-callable without :features :js-ffi must fail.
  let missing_feature_snapshot = directory.path().join("missing-feature.cirru");
  fs::write(
    &missing_feature_snapshot,
    r#"
{}
  :about "|missing :js-ffi negative check for js-callable"
  :package |js-callable-missing-feature
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'check-callable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-callable (raw-plugin)
            js-callable raw-plugin
          :examples $ []
          :schema $ quote $ Fn JsObject (-> JsCallable)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ check-callable
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write missing-feature snapshot");
  let missing_feature = run_calcit(&missing_feature_snapshot, &["js", "--check-only"]);
  assert!(!missing_feature.status.success(), "js-callable without :js-ffi must fail");
  let missing_feature_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_feature.stdout),
    String::from_utf8_lossy(&missing_feature.stderr)
  );
  assert!(
    missing_feature_output.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED, got:\n{missing_feature_output}"
  );

  // Negative 2: passing a non-JsObject (Number) to js-callable must fail static type checking.
  let bad_arg_snapshot = directory.path().join("bad-arg.cirru");
  fs::write(
    &bad_arg_snapshot,
    r#"
{}
  :about "|non-JsObject js-callable negative check"
  :package |js-callable-bad-arg
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ js-callable 123
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write bad-arg snapshot");
  let bad_arg = run_calcit(&bad_arg_snapshot, &["js", "--check-only"]);
  assert!(!bad_arg.status.success(), "js-callable on Number must fail static check");

  // Negative 3: passing a raw JsObject directly to a JsCallable parameter without js-callable must fail.
  let unchecked_arg_snapshot = directory.path().join("unchecked-arg.cirru");
  fs::write(
    &unchecked_arg_snapshot,
    r#"
{}
  :about "|unchecked JsObject into JsCallable parameter negative check"
  :package |js-callable-unchecked-arg
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'DayjsFactoryHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal DayjsFactoryHost (:target :node)
            :names $ {} (:extend! |extend)
            .extend! $ Fn DayjsFactoryHost JsCallable (-> Unit)
          :examples $ []
          :schema $ quote Trait
        'install-raw! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn install-raw! (raw-factory raw-plugin)
            let
                factory $ js-cast raw-factory DayjsFactoryHost
              .extend! factory raw-plugin
          :examples $ []
          :schema $ quote $ Fn JsObject JsObject (-> Unit) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ install-raw!
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write unchecked-arg snapshot");
  let unchecked_arg = run_calcit(&unchecked_arg_snapshot, &["js", "--check-only"]);
  assert!(
    !unchecked_arg.status.success(),
    "raw JsObject passed to JsCallable parameter must fail static check"
  );

  // Negative 4: direct (JsCallable) construction must be rejected.
  let direct_construct_snapshot = directory.path().join("direct-construct.cirru");
  fs::write(
    &direct_construct_snapshot,
    r#"
{}
  :about "|direct JsCallable construction negative check"
  :package |js-callable-direct-construct
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ JsCallable
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write direct-construct snapshot");
  let direct_construct = run_calcit(&direct_construct_snapshot, &["js", "--check-only"]);
  assert!(!direct_construct.status.success(), "direct (JsCallable) construction must fail");
  let direct_construct_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&direct_construct.stdout),
    String::from_utf8_lossy(&direct_construct.stderr)
  );
  assert!(
    direct_construct_output.contains("JsCallable is an opaque JavaScript callable handle"),
    "expected opaque JsCallable construction error, got:\n{direct_construct_output}"
  );

  // Negative 5: native target and aliased native target must fail with E_JS_FFI_TARGET_MISMATCH.
  let native_target_snapshot = directory.path().join("native-target.cirru");
  fs::write(
    &native_target_snapshot,
    r#"
{}
  :about "|native target js-callable negative check"
  :package |js-callable-native-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'check-callable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-callable (raw-plugin)
            let
                f js-callable
              f raw-plugin
          :examples $ []
          :schema $ quote $ Fn JsObject (-> JsCallable) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ check-callable
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native-target snapshot");
  let native_target = run_calcit(&native_target_snapshot, &["--check-only"]);
  assert!(!native_target.status.success(), "js-callable under :target :native must fail");
  let native_target_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_target.stdout),
    String::from_utf8_lossy(&native_target.stderr)
  );
  assert!(
    native_target_output.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH, got:\n{native_target_output}"
  );

  // Negative 6: WASM target must reject js-callable.
  let wasm_target_snapshot = directory.path().join("wasm-target.cirru");
  fs::write(
    &wasm_target_snapshot,
    r#"
{}
  :about "|wasm target js-callable negative check"
  :package |js-callable-wasm-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :wasm)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'check-callable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-callable (raw-plugin)
            js-callable raw-plugin
          :examples $ []
          :schema $ quote $ Fn JsObject (-> JsCallable) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ check-callable
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write wasm-target snapshot");
  let wasm_check = run_calcit(&wasm_target_snapshot, &["--check-only"]);
  assert!(!wasm_check.status.success(), ":target :wasm check-only must reject js-callable");
  let wasm_check_output = format!(
    "{}\n{}",
    String::from_utf8_lossy(&wasm_check.stdout),
    String::from_utf8_lossy(&wasm_check.stderr)
  );
  assert!(
    wasm_check_output.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH for :target :wasm, got:\n{wasm_check_output}"
  );

  // Negative 7: decode-map-as / try-decode-map-as must reject calcit.core/JsCallable.
  for (label, decode_expr) in [
    ("decode-map-as", "decode-map-as ({}) JsCallable"),
    ("try-decode-map-as", "try-decode-map-as ({}) JsCallable"),
  ] {
    let decode_snapshot = directory.path().join(format!("{label}-js-callable.cirru"));
    fs::write(
      &decode_snapshot,
      format!(
        r#"
{{}}
  :about "|{label} JsCallable negative check"
  :package |js-callable-decode-reject
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {{}} (:js-ffi :error)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ {decode_expr}
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{{}} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#
      ),
    )
    .expect("write decode-map-as JsCallable snapshot");
    let decode_check = run_calcit(&decode_snapshot, &["js", "--check-only"]);
    assert!(!decode_check.status.success(), "{label} ({{}}) JsCallable must fail static check");
    let decode_output = format!(
      "{}\n{}",
      String::from_utf8_lossy(&decode_check.stdout),
      String::from_utf8_lossy(&decode_check.stderr)
    );
    assert!(
      decode_output.contains("JsCallable is an opaque JavaScript callable handle"),
      "expected opaque JsCallable decoder rejection for {label}, got:\n{decode_output}"
    );
  }

  // Negative 8: contextual rewrite of `{}` or `?{}` passed to a JsCallable parameter must be rejected.
  for (label, arg_expr) in [("map-literal", "{}"), ("loose-struct-literal", "?{}")] {
    let rewrite_snapshot = directory.path().join(format!("rewrite-{label}-js-callable.cirru"));
    fs::write(
      &rewrite_snapshot,
      format!(
        r#"
{{}}
  :about "|contextual {label} rewrite to JsCallable negative check"
  :package |js-callable-rewrite-reject
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {{}} (:js-ffi :error)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'accept-callable $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-callable (f)
            let
                _ f
              , &unit
          :examples $ []
          :schema $ quote $ Fn JsCallable (-> Unit) (:features :js-ffi)
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            accept-callable $ {arg_expr}
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{{}} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#
      ),
    )
    .expect("write contextual rewrite JsCallable snapshot");
    let rewrite_check = run_calcit(&rewrite_snapshot, &["js", "--check-only"]);
    assert!(
      !rewrite_check.status.success(),
      "contextual {label} rewrite into JsCallable parameter must fail static check"
    );
    let rewrite_output = format!(
      "{}\n{}",
      String::from_utf8_lossy(&rewrite_check.stdout),
      String::from_utf8_lossy(&rewrite_check.stderr)
    );
    assert!(
      rewrite_output.contains("JsCallable is an opaque JavaScript callable handle"),
      "expected opaque JsCallable construction error for contextual {label} rewrite, got:\n{rewrite_output}"
    );
  }

  // Emit JS and execute under Node.js to verify real Day.js-style plugin handoff and runtime checks.
  let emit_dir = directory.path().join("js-out");
  let emit_js = run_calcit(&snapshot, &["js", "--emit-path", emit_dir.to_str().expect("emit dir utf-8")]);
  assert_success(&emit_js, "calcit js for js-callable");

  let script = r#"
import assert from "node:assert/strict";
import { mkdir, symlink } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
const runtimeRoot = process.env.CALCIT_RUNTIME_ROOT;
const packageScope = join(projectPath, "node_modules", "@calcit");
await mkdir(packageScope, { recursive: true });
await symlink(runtimeRoot, join(packageScope, "procs"), process.platform === "win32" ? "junction" : "dir");
const { js_cast, _$n_js_callable_$o_check } = await import(pathToFileURL(join(runtimeRoot, "lib/calcit.procs.mjs")).href);
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();

// Positive: simulate Day.js factory receiving a checked JS callable plugin (like dayjs/plugin/isToday).
const installed = [];
const dayjsFactory = {
  hasIsToday: false,
  extend(plugin) {
    if (typeof plugin !== "function") {
      throw new TypeError("dayjs.extend expected a plugin function");
    }
    installed.push(plugin);
    plugin(null, null, this);
  },
};
function isTodayPlugin(_option, _DayjsClass, factory) {
  factory.hasIsToday = true;
}

generated.install_plugin_$x_(dayjsFactory, isTodayPlugin);
assert.equal(installed.length, 1);
assert.equal(installed[0], isTodayPlugin, "JsCallable must preserve the exact JS function reference");
assert.equal(dayjsFactory.hasIsToday, true);
assert.equal(generated.check_callable(isTodayPlugin), isTodayPlugin);

// Arrow functions and class constructors are also typeof === "function".
const arrowPlugin = () => "ok";
assert.equal(generated.check_callable(arrowPlugin), arrowPlugin);

// Negative: non-callable JS values are rejected with a clear TypeError at runtime.
for (const nonCallable of [{}, null, undefined, 42, "fn", true, []]) {
  assert.throws(
    () => generated.install_plugin_$x_(dayjsFactory, nonCallable),
    /js-callable expected a JavaScript function/
  );
  assert.throws(
    () => _$n_js_callable_$o_check(nonCallable),
    /js-callable expected a JavaScript function/
  );
}

// Cyclic host objects must throw the intended TypeError without failing during error formatting.
const cyclic = {};
cyclic.self = cyclic;
assert.throws(
  () => generated.check_callable(cyclic),
  { name: "TypeError", message: /js-callable expected a JavaScript function/ }
);
assert.throws(
  () => _$n_js_callable_$o_check(cyclic),
  { name: "TypeError", message: /js-callable expected a JavaScript function/ }
);

// Negative: js_cast remains strict and is not relaxed by js-callable.
for (const nonHost of [42, "str", true, null, undefined, new Uint8Array([1, 2])]) {
  assert.throws(
    () => js_cast(nonHost, "DayjsFactoryHost", [], ["extend"]),
    /js-cast DayjsFactoryHost: expected a JavaScript host object/
  );
}
"#;
  let node_run = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", directory.path())
    .env("CALCIT_JS_EMIT_PATH", &emit_dir)
    .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
    .output()
    .expect("node command should run");
  assert_success(&node_run, "Node js-callable boundary execution");
}

#[test]
fn try_js_cast_narrows_host_objects_and_subtypes_without_throwing() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");

  let snapshot_source = r#"
{}
  :about "|test snapshot for try-js-cast checked boundary (#3221)"
  :package |try-js-cast-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'DomElementHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal DomElementHost (:target :node)
            :names $ {} (:tag-name |tagName) (:get-attr |getAttribute)
            :tag-name String
            .get-attr $ Fn DomElementHost String (-> String)
          :examples $ []
          :schema $ quote Trait
        'DomCanvasElementHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal DomCanvasElementHost (:target :node) (requires DomElementHost)
            :names $ {} (:get-context-kind |getContextKind)
            :width Number
            .get-context-kind $ Fn DomCanvasElementHost String (-> String)
          :examples $ []
          :schema $ quote Trait
        'try-as-element $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-as-element (raw)
            hint-fn $ Fn JsObject (-> (Option DomElementHost)) (:features :js-ffi)
            try-js-cast raw DomElementHost
          :examples $ []
          :schema $ quote $ Fn JsObject (-> (Option DomElementHost)) (:features :js-ffi)
        'canvas-summary $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn canvas-summary (el)
            hint-fn $ Fn DomElementHost (-> (Option String)) (:features :js-ffi)
            match (try-js-cast el DomCanvasElementHost)
              (:some canvas)
                Some $ str (canvas :tag-name) |: (canvas :width) |: (canvas .get-context-kind |2d) |: (canvas .get-attr |id)
              (:none) None
          :examples $ []
          :schema $ quote $ Fn DomElementHost (-> (Option String)) (:features :js-ffi)
        'describe-raw-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-raw-host (raw)
            hint-fn $ Fn JsObject (-> String) (:features :js-ffi)
            match (try-as-element raw)
              (:some el)
                match (canvas-summary el)
                  (:some info) (str |canvas= info)
                  (:none) (str |element= (el :tag-name) |: (el .get-attr |id))
              (:none) |not-element
          :examples $ []
          :schema $ quote $ Fn JsObject (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            assert= |not-element (describe-raw-host (js-object (:plain 1)))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&snapshot, snapshot_source).expect("write try-js-cast snapshot");

  // 1. Check-only succeeds cleanly with zero warnings (no W_RUNTIME_TYPE_PREDICATE) and zero unsafe-coerce.
  for check_args in [&["js", "--check-only"][..], &["--check-only", "--all-defs"][..]] {
    let check = run_calcit(&snapshot, check_args);
    assert_success(&check, "calcit check-only for try-js-cast");
    let check_stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
      !check_stderr.contains("W_RUNTIME_TYPE_PREDICATE"),
      "try-js-cast boundary must not emit W_RUNTIME_TYPE_PREDICATE:\n{check_stderr}"
    );
  }

  let unsafe_audit = run_calcit(&snapshot, &["analyze", "weak-types", "--only", "unsafe-coerce", "--format", "json"]);
  assert_success(&unsafe_audit, "analyze weak-types --only unsafe-coerce");
  let audit_json: serde_json::Value = serde_json::from_slice(&unsafe_audit.stdout).expect("valid weak-types JSON");
  assert_eq!(
    audit_json["summary"]["by_kind"]["unsafe-coerce"].as_u64().unwrap_or(0),
    0,
    "try-js-cast adapter must require zero unsafe-coerce: {audit_json}"
  );

  // 2. Negative static checks: missing :js-ffi, non-external trait, primitive target, arity, browser/node target mismatch, --static-core, native, and WASM.
  let missing_feature_snapshot = directory.path().join("missing-feature.cirru");
  fs::write(
    &missing_feature_snapshot,
    r#"
{}
  :about "|try-js-cast missing :js-ffi"
  :package |try-js-cast-missing-feature
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :allow)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'NodeHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal NodeHost (:target :node)
            :id String
          :schema $ quote Trait
        'bad-narrow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-narrow (raw)
            try-js-cast raw NodeHost
          :schema $ quote $ Fn JsObject (-> (Option NodeHost))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ $ bad-narrow (js-object))) &unit
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write missing-feature snapshot");
  let missing_feature = run_calcit(&missing_feature_snapshot, &["js", "--check-only"]);
  assert!(!missing_feature.status.success(), "try-js-cast without :js-ffi must fail");
  let missing_feature_out = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_feature.stdout),
    String::from_utf8_lossy(&missing_feature.stderr)
  );
  assert!(
    missing_feature_out.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED, got:\n{missing_feature_out}"
  );

  for (label, target_defs, cast_expr, expected_code) in [
    (
      "plain-calcit-trait",
      r#"
        'PlainTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait PlainTrait
            .label $ Fn Self (-> String)
          :schema $ quote Trait
"#,
      "try-js-cast raw PlainTrait",
      "E_JS_CAST_INVALID",
    ),
    ("primitive-target", "", "try-js-cast raw Number", "E_JS_CAST_INVALID"),
    ("unknown-target", "", "try-js-cast raw UnknownHost", "E_JS_CAST_INVALID"),
    ("wrong-arity", "", "try-js-cast raw", "E_JS_CAST_INVALID"),
    (
      "browser-target-on-node-entry",
      r#"
        'BrowserOnlyHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal BrowserOnlyHost (:target :browser)
            :href String
          :schema $ quote Trait
"#,
      "try-js-cast raw BrowserOnlyHost",
      "E_JS_FFI_TARGET_MISMATCH",
    ),
  ] {
    let neg_snapshot = directory.path().join(format!("neg-{label}.cirru"));
    fs::write(
      &neg_snapshot,
      format!(
        r#"
{{}}
  :about "|try-js-cast negative {label}"
  :package |try-js-cast-neg
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {{}} (:js-ffi :error)
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
{target_defs}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                raw $ js-object
                _ $ {cast_expr}
              , &unit
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{{}} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#
      ),
    )
    .expect("write negative try-js-cast snapshot");
    let neg_res = run_calcit(&neg_snapshot, &["js", "--check-only"]);
    assert!(!neg_res.status.success(), "{label} must fail static check");
    let neg_out = format!(
      "{}\n{}",
      String::from_utf8_lossy(&neg_res.stdout),
      String::from_utf8_lossy(&neg_res.stderr)
    );
    assert!(
      neg_out.contains(expected_code),
      "expected {expected_code} for {label}, got:\n{neg_out}"
    );
  }

  let static_core_check = run_calcit(&snapshot, &["--check-only", "--static-core"]);
  assert!(
    !static_core_check.status.success(),
    "try-js-cast must be rejected under --static-core"
  );

  let native_snapshot = directory.path().join("native-reject.cirru");
  fs::write(
    &native_snapshot,
    r#"
{}
  :about "|try-js-cast native rejection"
  :package |try-js-cast-native
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'NodeHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal NodeHost (:target :node)
            :id String
          :schema $ quote Trait
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ $ try-js-cast (unsafe-coerce 1 JsObject) NodeHost
              , &unit
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native-reject snapshot");
  let native_run = run_calcit(&native_snapshot, &[]);
  assert!(!native_run.status.success(), "try-js-cast must fail in native runtime");
  let native_out = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_run.stdout),
    String::from_utf8_lossy(&native_run.stderr)
  );
  assert!(
    native_out.contains("try-js-cast is unavailable in the native runtime"),
    "unexpected native rejection output:\n{native_out}"
  );

  #[cfg(feature = "wasm")]
  {
    let wasm_check = run_calcit(&snapshot, &["wasm"]);
    assert!(!wasm_check.status.success(), "try-js-cast must be rejected on WASM");
    let wasm_out = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasm_check.stdout),
      String::from_utf8_lossy(&wasm_check.stderr)
    );
    assert!(
      wasm_out.contains("E_WASM_UNSUPPORTED_JS_FFI") && wasm_out.contains("try-js-cast"),
      "expected E_WASM_UNSUPPORTED_JS_FFI mentioning try-js-cast, got:\n{wasm_out}"
    );
  }

  // 3. Emit JS and execute under Node.js against matching hosts, subtype narrowing, primitives, Uint8Array/Buffer, missing members, cyclic objects, and throwing Proxies.
  let emit_dir = directory.path().join("js-out");
  let emit_js = run_calcit(&snapshot, &["js", "--emit-path", emit_dir.to_str().expect("emit dir utf-8")]);
  assert_success(&emit_js, "calcit js for try-js-cast");

  let script = r#"
import assert from "node:assert/strict";
import { mkdir, symlink } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { runInNewContext } from "node:vm";

const projectPath = process.env.CALCIT_JS_PROJECT_PATH;
const emitPath = process.env.CALCIT_JS_EMIT_PATH;
const runtimeRoot = process.env.CALCIT_RUNTIME_ROOT;
const packageScope = join(projectPath, "node_modules", "@calcit");
await mkdir(packageScope, { recursive: true });
await symlink(runtimeRoot, join(packageScope, "procs"), process.platform === "win32" ? "junction" : "dir");
const { js_cast, _$L_ } = await import(pathToFileURL(join(runtimeRoot, "lib/calcit.procs.mjs")).href);
const generated = await import(pathToFileURL(join(emitPath, "app.main.mjs")).href);
await generated.main_$x_();

const divElement = {
  tagName: "DIV",
  getAttribute(name) {
    return name === "id" ? "hero" : "";
  },
};

const canvasElement = {
  tagName: "CANVAS",
  width: 320,
  getAttribute(name) {
    return name === "id" ? "stage" : "";
  },
  getContextKind(kind) {
    return `${kind}-ctx`;
  },
};
// Real DOM nodes contain parent/child cycles; cyclic valid and invalid objects must never throw.
canvasElement.self = canvasElement;

const matchedEl = generated.try_as_element(divElement);
assert.equal(matchedEl.tag, "some");
assert.equal(matchedEl.fields[0], divElement);
assert.equal(generated.canvas_summary(divElement).tag, "none");
assert.equal(generated.describe_raw_host(divElement), "element=DIV:hero");

const matchedCanvasAsEl = generated.try_as_element(canvasElement);
assert.equal(matchedCanvasAsEl.tag, "some");
assert.equal(matchedCanvasAsEl.fields[0], canvasElement);
const canvasSummary = generated.canvas_summary(canvasElement);
assert.equal(canvasSummary.tag, "some");
assert.equal(canvasSummary.fields[0], "CANVAS:320:2d-ctx:stage");
assert.equal(generated.describe_raw_host(canvasElement), "canvas=CANVAS:320:2d-ctx:stage");

const cyclicInvalid = { tagName: "SPAN" };
cyclicInvalid.self = cyclicInvalid;

const crossRealmBytes = runInNewContext("new Uint8Array([9, 8])");
crossRealmBytes.tagName = "CANVAS";
crossRealmBytes.getAttribute = () => "forged";

const throwingGetter = {
  tagName: "DIV",
  get getAttribute() {
    throw new Error("boom getter");
  },
};
const throwingProxy = new Proxy(divElement, {
  has() {
    throw new Error("boom has");
  },
});

const invalidCandidates = [
  null,
  undefined,
  0,
  42,
  Number.NaN,
  "",
  "div",
  true,
  false,
  Symbol("sym"),
  10n,
  [],
  [1, 2],
  new Uint8Array([1, 2]),
  Buffer.from("hello"),
  crossRealmBytes,
  _$L_(1, 2),
  {},
  { tagName: "DIV" },
  { getAttribute: () => "x" },
  { tagName: "DIV", getAttribute: "not-a-fn" },
  cyclicInvalid,
  throwingGetter,
  throwingProxy,
  function plainFn() {},
];

for (const candidate of invalidCandidates) {
  const opt = generated.try_as_element(candidate);
  assert.equal(opt.tag, "none");
  assert.equal(opt.fields.length, 0);
  assert.equal(generated.describe_raw_host(candidate), "not-element");
  assert.throws(() => js_cast(candidate, "DomElementHost", ["tagName"], ["getAttribute"]));
}
"#;

  let node_run = Command::new("node")
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .arg("--input-type=module")
    .arg("--eval")
    .arg(script)
    .env("CALCIT_JS_PROJECT_PATH", directory.path())
    .env("CALCIT_JS_EMIT_PATH", &emit_dir)
    .env("CALCIT_RUNTIME_ROOT", env!("CARGO_MANIFEST_DIR"))
    .output()
    .expect("node command should run");
  assert_success(&node_run, "Node try-js-cast boundary execution");
}

#[test]
fn js_value_boundary_enforces_feature_target_static_core_and_zero_predicate_warnings() {
  let directory = TestDirectory::create();
  let snapshot = directory.path().join("calcit.cirru");

  // Positive: `:features :js-ffi` adapter narrowing `JsValue` with `js-value:*` + `try-js-cast`
  // passes `--check-only --deny-migration-warnings` and `js --check-only` with `:dynamic :error` and `:js-ffi :error`
  // and zero `W_RUNTIME_TYPE_PREDICATE` advisories!
  fs::write(
    &snapshot,
    r#"
{}
  :about "|checked JsValue host narrower contract"
  :package |js-value-demo
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'ScoreHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal ScoreHost (:target :node)
            :score Number
          :examples $ []
          :schema $ quote Trait
        'read-raw-field $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-raw-field (obj key)
            js-value:from $ calcit.js/aget obj key
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(obj, key) => Reflect.get(obj, key)")
          :schema $ quote $ Fn JsObject String (-> JsValue) (:features :js-ffi)
        'expect-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn expect-string (label raw)
            match (js-value:as-string raw)
              (:some s) s
              (:none)
                raise $ str "|expected String at " label
          :examples $ []
          :schema $ quote $ Fn String JsValue (-> String) (:features :js-ffi)
        'decode-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-score (raw)
            if (js-value:nullish? raw) None
              match (js-value:as-number raw)
                (:some n) (Some n)
                (:none)
                  match (js-value:as-bool raw)
                    (:some b)
                      Some $ if b 1 0
                    (:none)
                      match (js-value:as-object raw)
                        (:some obj)
                          match (try-js-cast obj ScoreHost)
                            (:some host) (Some (.-score host))
                            (:none) None
                        (:none) None
          :examples $ []
          :schema $ quote $ Fn JsValue (-> (Option Number)) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ read-raw-field
                _ expect-string
                _ decode-score
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write js-value snapshot");

  let check_json_out = run_calcit(
    &snapshot,
    &["--check-only", "--all-defs", "--deny-migration-warnings", "--format", "json"],
  );
  assert_success(&check_json_out, "js-value --check-only --deny-migration-warnings");
  let check_json: serde_json::Value = serde_json::from_slice(&check_json_out.stdout).expect("parse check json");
  assert_eq!(
    check_json["data"]["advisories"],
    serde_json::json!([]),
    "JsValue narrowers must emit zero advisories (no W_RUNTIME_TYPE_PREDICATE): {check_json}"
  );
  assert_success(&run_calcit(&snapshot, &["js", "--check-only"]), "js-value js --check-only");

  // Negative 1: `--static-core` rejects `JsValue` and `js-value:*`.
  let static_core_out = run_calcit(&snapshot, &["--check-only", "--all-defs", "--static-core"]);
  assert!(!static_core_out.status.success(), "--static-core must reject JsValue adapters");
  let static_core_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&static_core_out.stdout),
    String::from_utf8_lossy(&static_core_out.stderr)
  );
  assert!(
    static_core_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY, got:\n{static_core_combined}"
  );

  // Negative 2: missing `:features :js-ffi` fails with `E_JS_FFI_FEATURE_REQUIRED`.
  let missing_feature_snap = directory.path().join("js-value-missing-feature.cirru");
  fs::write(
    &missing_feature_snap,
    r#"
{}
  :about "|missing :js-ffi for js-value:as-string"
  :package |js-value-missing-feature
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-narrow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-narrow (v) (js-value:as-string v)
          :examples $ []
          :schema $ quote $ Fn JsValue (-> (Option String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ bad-narrow)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write missing feature snapshot");
  let missing_feature_out = run_calcit(&missing_feature_snap, &["js", "--check-only"]);
  assert!(
    !missing_feature_out.status.success(),
    "js-value:as-string without :js-ffi must fail"
  );
  let missing_feature_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_feature_out.stdout),
    String::from_utf8_lossy(&missing_feature_out.stderr)
  );
  assert!(
    missing_feature_combined.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED, got:\n{missing_feature_combined}"
  );

  // Negative 3: `:target :native` rejects `js-value:from` with `E_JS_FFI_TARGET_MISMATCH`.
  let native_target_snap = directory.path().join("js-value-native-target.cirru");
  fs::write(
    &native_target_snap,
    r#"
{}
  :about "|native target js-value negative check"
  :package |js-value-native-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'wrap-val $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-val (x) (js-value:from x)
          :examples $ []
          :schema $ quote $ Fn String (-> JsValue) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ wrap-val)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native target snapshot");
  let native_target_out = run_calcit(&native_target_snap, &["--check-only"]);
  assert!(!native_target_out.status.success(), "js-value:from under :target :native must fail");
  let native_target_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_target_out.stdout),
    String::from_utf8_lossy(&native_target_out.stderr)
  );
  assert!(
    native_target_combined.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH, got:\n{native_target_combined}"
  );

  // Negative 4: targetless native runtime execution gives a deterministic `:js-ffi` host boundary error.
  let native_exec_snap = directory.path().join("js-value-native-exec.cirru");
  fs::write(
    &native_exec_snap,
    r#"
{}
  :about "|targetless native execution of js-value:from"
  :package |js-value-native-exec
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ $ js-value:from |hello)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native exec snapshot");
  let native_exec_out = run_calcit(&native_exec_snap, &[]);
  assert!(!native_exec_out.status.success(), "native execution of js-value:from must fail");
  let native_exec_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_exec_out.stdout),
    String::from_utf8_lossy(&native_exec_out.stderr)
  );
  assert!(
    native_exec_combined.contains("unavailable in the native runtime"),
    "expected deterministic native boundary error, got:\n{native_exec_combined}"
  );

  // Negative 5: direct `(JsValue)` construction and `(any:box v)` on `JsValue` are rejected.
  let direct_construct_snap = directory.path().join("js-value-direct.cirru");
  fs::write(
    &direct_construct_snap,
    r#"
{}
  :about "|direct JsValue construction negative check"
  :package |js-value-direct
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ $ JsValue)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write direct construct snapshot");
  let direct_out = run_calcit(&direct_construct_snap, &["js", "--check-only"]);
  assert!(!direct_out.status.success(), "direct (JsValue) construction must fail");
  let direct_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&direct_out.stdout),
    String::from_utf8_lossy(&direct_out.stderr)
  );
  assert!(
    direct_combined.contains("JsValue is an opaque JavaScript host value"),
    "expected opaque JsValue error, got:\n{direct_combined}"
  );

  let any_box_snap = directory.path().join("js-value-any-box.cirru");
  fs::write(
    &any_box_snap,
    r#"
{}
  :about "|any:box JsValue negative check"
  :package |js-value-any-box
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'box-raw $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-raw (v) (any:box v)
          :examples $ []
          :schema $ quote $ Fn JsValue (-> Any) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ box-raw)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write any:box snapshot");
  let any_box_out = run_calcit(&any_box_snap, &["js", "--check-only"]);
  assert!(!any_box_out.status.success(), "any:box on JsValue must fail");
}

#[test]
fn try_js_and_js_value_narrowers_enforce_gates_and_zero_deprecated() {
  let directory = TestDirectory::create();

  // Positive: `try-js` + `js-value:as-array` / `as-buffer` / `as-callable` pass strict `--check-only`,
  // `js --check-only`, and report 0 `deprecated-call` hits and 0 `W_RUNTIME_TYPE_PREDICATE`.
  let pos_snap = directory.path().join("try-js-pos.cirru");
  fs::write(
    &pos_snap,
    r#"
{}
  :about "|try-js and js-value narrowers positive gate check"
  :package |try-js-pos
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'read-safe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-safe ()
            try-js 42
          :examples $ []
          :schema $ quote $ Fn (-> (Result Number String)) (:features :js-ffi)
        'classify-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn classify-kind (v)
            match (js-value:as-array v)
              (:some _) :array
              (:none)
                match (js-value:as-buffer v)
                  (:some _) :buffer
                  (:none)
                    match (js-value:as-callable v)
                      (:some _) :callable
                      (:none) :other
          :examples $ []
          :schema $ quote $ Fn JsValue (-> Tag) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ read-safe
                _ classify-kind
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write try-js positive snapshot");

  let check_json_out = run_calcit(
    &pos_snap,
    &["--check-only", "--all-defs", "--deny-migration-warnings", "--format", "json"],
  );
  assert_success(&check_json_out, "try-js positive --check-only");
  let check_json: serde_json::Value = serde_json::from_slice(&check_json_out.stdout).expect("parse check json");
  assert_eq!(check_json["data"]["advisories"], serde_json::json!([]));
  assert_success(&run_calcit(&pos_snap, &["js", "--check-only"]), "try-js js --check-only");

  let dep_out = run_calcit(
    &pos_snap,
    &["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"],
  );
  assert_success(&dep_out, "try-js deprecated-call analyze");
  let dep_json: serde_json::Value = serde_json::from_slice(&dep_out.stdout).expect("parse dep json");
  assert_eq!(dep_json["data"]["summary"]["calls"], 0, "expected 0 deprecated calls: {dep_json}");

  // Negative 1: `--static-core` rejects `try-js` and `js-value:as-*`.
  let static_out = run_calcit(&pos_snap, &["--check-only", "--all-defs", "--static-core"]);
  assert!(!static_out.status.success(), "--static-core must reject try-js");
  let static_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&static_out.stdout),
    String::from_utf8_lossy(&static_out.stderr)
  );
  assert!(
    static_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY, got:\n{static_combined}"
  );

  // Negative 2: WASM check rejects `try-js` with `E_WASM_UNSUPPORTED_JS_FFI`.
  #[cfg(feature = "wasm")]
  {
    let wasm_out = run_calcit(&pos_snap, &["wasm", "--check-only"]);
    assert!(!wasm_out.status.success(), "WASM must reject try-js");
    let wasm_combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasm_out.stdout),
      String::from_utf8_lossy(&wasm_out.stderr)
    );
    assert!(
      wasm_combined.contains("E_WASM_UNSUPPORTED_JS_FFI"),
      "expected E_WASM_UNSUPPORTED_JS_FFI, got:\n{wasm_combined}"
    );
  }

  // Negative 3: missing `:features :js-ffi` on `try-js` fails with `E_JS_FFI_FEATURE_REQUIRED`.
  let missing_feat_snap = directory.path().join("try-js-missing-feat.cirru");
  fs::write(
    &missing_feat_snap,
    r#"
{}
  :about "|try-js missing :js-ffi"
  :package |try-js-missing-feat
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :js) (:reload-fn 'app.main/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'bad-try $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-try () (try-js 1)
          :examples $ []
          :schema $ quote $ Fn (-> (Result Number String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((_ bad-try)) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write missing feature snapshot");
  let missing_out = run_calcit(&missing_feat_snap, &["js", "--check-only"]);
  assert!(!missing_out.status.success(), "try-js without :js-ffi must fail");
  let missing_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_out.stdout),
    String::from_utf8_lossy(&missing_out.stderr)
  );
  assert!(
    missing_combined.contains("E_JS_FFI_FEATURE_REQUIRED"),
    "expected E_JS_FFI_FEATURE_REQUIRED, got:\n{missing_combined}"
  );

  // Negative 4: `:target :native` rejects `try-js` with `E_JS_FFI_TARGET_MISMATCH`.
  let native_target_snap = directory.path().join("try-js-native-target.cirru");
  fs::write(
    &native_target_snap,
    r#"
{}
  :about "|try-js native target negative check"
  :package |try-js-native-target
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            match (try-js 1)
              (:ok _) &unit
              (:err _) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native target snapshot");
  let native_target_out = run_calcit(&native_target_snap, &["--check-only"]);
  assert!(!native_target_out.status.success(), "try-js on :target :native must fail");
  let native_target_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_target_out.stdout),
    String::from_utf8_lossy(&native_target_out.stderr)
  );
  assert!(
    native_target_combined.contains("E_JS_FFI_TARGET_MISMATCH"),
    "expected E_JS_FFI_TARGET_MISMATCH, got:\n{native_target_combined}"
  );

  // Negative 5: targetless native runtime execution gives deterministic unsupported error.
  let native_exec_snap = directory.path().join("try-js-native-exec.cirru");
  fs::write(
    &native_exec_snap,
    r#"
{}
  :about "|try-js targetless native exec"
  :package |try-js-native-exec
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            match (try-js 1)
              (:ok _) &unit
              (:err _) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write native exec snapshot");
  let native_exec_out = run_calcit(&native_exec_snap, &[]);
  assert!(!native_exec_out.status.success(), "native execution of try-js must fail");
  let native_exec_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_exec_out.stdout),
    String::from_utf8_lossy(&native_exec_out.stderr)
  );
  assert!(
    native_exec_combined.contains("try-js is unavailable in the native runtime"),
    "expected deterministic native error, got:\n{native_exec_combined}"
  );
}

#[test]
fn try_struct_to_map_decodes_wire_structs_without_predicate_warning_and_gates_static_core_and_wasm() {
  let directory = TestDirectory::create();
  let snap = directory.path().join("try-struct-to-map.cirru");

  fs::write(
    &snap,
    r#"
{}
  :about "|try-struct->map wire struct decode contract"
  :package |try-struct-to-map-test
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {} (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'FswatchEvent $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct FswatchEvent (:kind Tag) (:path String)
          :examples $ []
          :schema nil
        'WireFswatchEvent $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WireFswatchEvent (:kind Tag) (:path String)
          :examples $ []
          :schema nil
        'decode-wire-event $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-wire-event (raw)
            match (try-struct->map raw)
              (:some m) (try-decode-map-as m FswatchEvent)
              (:none) (Result :err |not-struct)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> (Result FswatchEvent String)) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            do
              assert= (Result :ok (FswatchEvent :kind :modify :path |/tmp/owned))
                decode-wire-event $ FswatchEvent :kind :modify :path |/tmp/owned
              assert= (Result :ok (FswatchEvent :kind :create :path |/tmp/wire))
                decode-wire-event $ WireFswatchEvent :kind :create :path |/tmp/wire
              assert= (Result :err |not-struct)
                decode-wire-event $ {} (:kind :modify) (:path |/tmp/map)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write try-struct->map test snapshot");

  let check_json_out = run_calcit(
    &snap,
    &["--check-only", "--all-defs", "--deny-migration-warnings", "--format", "json"],
  );
  assert_success(&check_json_out, "try-struct->map --check-only --deny-migration-warnings");
  let check_json: serde_json::Value = serde_json::from_slice(&check_json_out.stdout).expect("parse check json");
  assert_eq!(check_json["data"]["advisories"], serde_json::json!([]));

  let dep_out = run_calcit(&snap, &["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"]);
  assert_success(&dep_out, "try-struct->map analyze deprecated-call");
  let dep_json: serde_json::Value = serde_json::from_slice(&dep_out.stdout).expect("parse dep json");
  assert_eq!(dep_json["data"]["summary"]["calls"], 0, "expected 0 deprecated calls: {dep_json}");

  let static_out = run_calcit(&snap, &["--check-only", "--all-defs", "--static-core"]);
  assert!(!static_out.status.success(), "--static-core must reject try-struct->map");
  let static_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&static_out.stdout),
    String::from_utf8_lossy(&static_out.stderr)
  );
  assert!(
    static_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY, got:\n{static_combined}"
  );

  #[cfg(feature = "wasm")]
  {
    let wasm_out = run_calcit(&snap, &["wasm", "--check-only"]);
    assert!(!wasm_out.status.success(), "WASM must reject try-struct->map");
    let wasm_combined = format!(
      "{}\n{}",
      String::from_utf8_lossy(&wasm_out.stdout),
      String::from_utf8_lossy(&wasm_out.stderr)
    );
    assert!(
      wasm_combined.contains("E_WASM_TARGET"),
      "expected E_WASM_TARGET, got:\n{wasm_combined}"
    );
  }

  let native_exec = run_calcit(&snap, &[]);
  assert_success(&native_exec, "try-struct->map native execution");
}

#[test]
fn try_call_dylib_edn_returns_result_without_deprecated_try_and_gates_static_core() {
  let directory = TestDirectory::create();
  let snap = directory.path().join("try-call-dylib.cirru");

  fs::write(
    &snap,
    r#"
{}
  :about "|try-call-dylib-edn native Result contract"
  :package |try-call-dylib-test
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {} (:io :error) (:dynamic :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'read-missing-clipboard! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-missing-clipboard! ()
            let
                *cleaned $ ref false
                outcome $ &try-call-dylib-edn |/nonexistent/libcalcit_missing.dylib |paste
              reset! *cleaned true
              match outcome
                (:ok v) (try-decode-map-as v String)
                (:err msg) (Result :err (str "|cleaned=" (deref *cleaned) "|;" msg))
          :examples $ []
          :schema $ quote $ Fn (-> (Result String String)) (:open :decode) (:features :io)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            match (read-missing-clipboard!)
              (:ok _) (raise |expected-missing-dylib-err)
              (:err msg)
                do
                  assert= true $ .includes? msg |cleaned=true;
                  assert= true $ .includes? msg "|failed to load dylib"
                  , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#,
  )
  .expect("write try-call-dylib snapshot");

  let annotated = fs::read_to_string(&snap).expect("read snapshot");
  for call in [
    "&try-call-dylib-edn |/nonexistent/libcalcit_missing.dylib |paste",
    "&try-call-dylib-edn-fn |/nonexistent/libcalcit_missing.dylib |paste (fn (event) event)",
  ] {
    let source = annotated.replace("&try-call-dylib-edn |/nonexistent/libcalcit_missing.dylib |paste", call);
    fs::write(&snap, &source).unwrap();
    assert_success(&run_calcit(&snap, &["--check-only", "--all-defs"]), "declared dylib I/O");
    fs::write(&snap, source.replace("(:open :decode) (:features :io)", "(:open :decode)")).unwrap();
    let unannotated = run_calcit(&snap, &["--check-only", "--all-defs"]);
    let diagnostic = format!(
      "{}{}",
      String::from_utf8_lossy(&unannotated.stdout),
      String::from_utf8_lossy(&unannotated.stderr)
    );
    assert!(
      !unannotated.status.success() && diagnostic.contains("E_IO_FEATURE_REQUIRED"),
      "undeclared dylib I/O: {diagnostic}"
    );
  }
  fs::write(&snap, annotated).unwrap();

  let check_json_out = run_calcit(
    &snap,
    &["--check-only", "--all-defs", "--deny-migration-warnings", "--format", "json"],
  );
  assert_success(&check_json_out, "try-call-dylib --check-only --deny-migration-warnings");
  let check_json: serde_json::Value = serde_json::from_slice(&check_json_out.stdout).expect("parse check json");
  assert_eq!(check_json["data"]["advisories"], serde_json::json!([]));

  let dep_out = run_calcit(&snap, &["analyze", "weak-types", "--only", "deprecated-call", "--format", "json"]);
  assert_success(&dep_out, "try-call-dylib analyze deprecated-call");
  let dep_json: serde_json::Value = serde_json::from_slice(&dep_out.stdout).expect("parse dep json");
  assert_eq!(dep_json["data"]["summary"]["calls"], 0, "expected 0 deprecated calls: {dep_json}");

  let static_out = run_calcit(&snap, &["--check-only", "--all-defs", "--static-core"]);
  assert!(!static_out.status.success(), "--static-core must reject &try-call-dylib-edn");
  let static_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&static_out.stdout),
    String::from_utf8_lossy(&static_out.stderr)
  );
  assert!(
    static_combined.contains("E_STATIC_CORE_BOUNDARY"),
    "expected E_STATIC_CORE_BOUNDARY, got:\n{static_combined}"
  );

  let native_exec = run_calcit(&snap, &[]);
  assert_success(&native_exec, "try-call-dylib native execution");
}
