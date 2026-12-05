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
            js-cast (new js/Blob (js-array |hello) (js-object (:type |text/plain))) BlobHost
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
assert.equal(cirruRes.tag.value, "ok");
assert.equal(cirruRes.extra[0], "Cirru");

const okRes = generated.decode_base64_utf8("5L2g5aW9");
assert.equal(okRes.tag.value, "ok");
assert.equal(okRes.extra[0], "你好");

// Node Buffer must be isolated into an owned plain Uint8Array so mutating the Node slab cannot affect Calcit Buffer.
const nodeBuf = Buffer.from("Q2lycnU=", "base64");
const rawBufRes = generated.decode_host_buffer_raw(nodeBuf);
assert.equal(rawBufRes.tag.value, "ok");
const isolated = rawBufRes.extra[0];
assert.equal(Object.getPrototypeOf(isolated), Uint8Array.prototype);
assert.equal(Buffer.isBuffer(isolated), false);
assert.equal(isolated.byteOffset, 0);
assert.equal(isolated.byteLength, isolated.buffer.byteLength);
nodeBuf[0] = 0x58;
assert.equal(new TextDecoder("utf-8", { fatal: true }).decode(isolated), "Cirru");

// Sliced Uint8Array views must also be isolated from their backing ArrayBuffer.
const backing = new Uint8Array([0, 67, 105, 114, 114, 117, 0]);
const sliceRes = generated.decode_host_buffer_raw(backing.subarray(1, 6));
assert.equal(sliceRes.tag.value, "ok");
backing[1] = 0x58;
assert.equal(new TextDecoder("utf-8", { fatal: true }).decode(sliceRes.extra[0]), "Cirru");

// Cross-realm Uint8Array must be accepted and isolated into a local Uint8Array by try-decode-map-as,
// while non-copying validate_data_shape guards still reject foreign-realm Uint8Arrays to stay aligned with buffer?.
const procs = await import(pathToFileURL(join(runtimeRoot, "lib", "calcit.procs.mjs")).href);
const bufferShape = { version: 3, root: 0, nodes: [{ kind: "buffer" }] };
const foreignBytes = vm.runInNewContext("new Uint8Array([67, 105, 114, 114, 117])");
assert.equal(foreignBytes instanceof Uint8Array, false);
assert.equal(procs.validate_data_shape(foreignBytes, bufferShape), false);
assert.equal(procs.validate_data_shape(isolated, bufferShape), true);
const foreignDecoded = generated.decode_host_buffer_checked(foreignBytes);
assert.equal(foreignDecoded.tag.value, "ok");
assert.equal(foreignDecoded.extra[0], "Cirru");

// BOM must be preserved and malformed UTF-8 must return :err rather than U+FFFD replacement.
const bomRes = generated.decode_host_buffer_checked(Buffer.from([0xef, 0xbb, 0xbf, 0x61]));
assert.equal(bomRes.tag.value, "ok");
assert.equal(bomRes.extra[0], "\ufeffa");

for (const bad of [Buffer.from([0xff, 0xfe]), new Uint8Array([0xff]), Buffer.from([0xed, 0xa0, 0x80])]) {
  const errRes = generated.decode_host_buffer_checked(bad);
  assert.equal(errRes.tag.value, "err", "invalid UTF-8 bytes must return Result :err");
  assert.ok(!errRes.extra[0].includes("\ufffd"), "invalid UTF-8 must not silently decode to U+FFFD");
}

for (const nonBuffer of [{}, null, undefined, "hello", 42, new DataView(new ArrayBuffer(4)), new Uint16Array([1, 2])]) {
  const errRes = generated.decode_host_buffer_checked(nonBuffer);
  assert.equal(errRes.tag.value, "err", `non-buffer ${String(nonBuffer)} must return Result :err`);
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
            .replace-regex (js-string text) (new js/RegExp |-[a-z] |g) $ fn (matched)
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
            hint-fn $ Fn Dynamic (-> app.main/StringHost) (:features :js-ffi)
            js-cast raw 'StringHost
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> app.main/StringHost) (:features :js-ffi)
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
  assert.equal(res.tag.value, "some");
  assert.equal(res.extra[0], sample.toUpperCase().charCodeAt(0));
}
assert.equal(generated.keyboard_code_js("").tag.value, "none");
assert.equal(generated.char_code_at_js("🐈", 0).extra[0], 0xd83d);
assert.equal(generated.char_code_at_js("🐈", 1).extra[0], 0xdc08);
assert.equal(generated.char_code_at_js("🐈", 2).tag.value, "none");
assert.equal(generated.char_code_at_js("", 0).tag.value, "none");
for (const badIdx of [-1, 1.5, 2, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
  assert.equal(generated.char_code_at_js("ab", badIdx).tag.value, "none");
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
