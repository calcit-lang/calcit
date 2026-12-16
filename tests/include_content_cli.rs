use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn write_include_project(root: &Path, main_body: &str, wasm_body: Option<&str>) -> PathBuf {
  let assets_dir = root.join("assets");
  fs::create_dir_all(&assets_dir).expect("create assets dir");
  fs::write(assets_dir.join("greeting.txt"), "hello-embed").expect("write text asset");
  fs::write(assets_dir.join("magic.bin"), [0x01u8, 0x02, 0xFF, 0x2A]).expect("write binary asset");

  let wasm_def = wasm_body
    .map(|body| {
      format!(
        r#"        'run $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export run ()
            {body}
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tags $ #{{}}
"#
      )
    })
    .unwrap_or_default();

  let snapshot = format!(
    r#"{{}}
  :package |include-demo
  :entries $ {{}}
    :default $ {{}}
      :init-fn 'app.main/main!
      :mode :native
      :reload-fn 'app.main/main!
      :modules $ []
  :files $ {{}}
    'app.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            {main_body}
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tags $ #{{}}
{wasm_def}      :ns $ %{{}} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
        :examples $ []
        :schema $ quote $ Fn (-> Nil)
        :tags $ #{{}}
"#
  );

  let snapshot_path = root.join("calcit.cirru");
  fs::write(&snapshot_path, snapshot).expect("write calcit.cirru");
  snapshot_path
}

fn run_calcit(home: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("HOME", home)
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none"])
    .args(args)
    .output()
    .expect("run calcit CLI")
}

#[test]
fn include_text_and_bytes_work_across_native_js_and_wasm() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let body = r#"let
                text $ include-text |assets/greeting.txt
                bytes $ include-bytes |assets/magic.bin
              if (= text |hello-embed)
                + (.len text) (&buffer:count bytes)
                , 0"#;
  let snapshot = write_include_project(root.path(), body, Some(body));
  let snapshot_str = snapshot.to_str().expect("utf-8 snapshot path");

  // 1. Native execution (`calcit <snapshot>` and `calcit eval --dep <snapshot>`)
  let native_out = run_calcit(root.path(), &[snapshot_str]);
  assert!(
    native_out.status.success(),
    "native run failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr),
  );
  let native_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  assert!(
    native_combined.contains("15"),
    "expected native result 15 (11 + 4), got:\n{native_combined}"
  );

  let eval_out = run_calcit(root.path(), &["eval", "--dep", snapshot_str, "app.main/main!"]);
  assert!(
    eval_out.status.success(),
    "native eval --dep failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&eval_out.stdout),
    String::from_utf8_lossy(&eval_out.stderr),
  );
  let eval_stdout = String::from_utf8_lossy(&eval_out.stdout);
  assert!(eval_stdout.contains(": 15"), "expected eval result 15, got:\n{eval_stdout}");

  // 2. Typed Core JS emitted and executed in Node (zero runtime FS IO)
  let js_out_dir = root.path().join("js-out");
  let js_out_str = js_out_dir.to_str().expect("utf-8 js out dir");
  let js_compile = run_calcit(root.path(), &[snapshot_str, "js", "--emit-path", js_out_str]);
  assert!(
    js_compile.status.success(),
    "typed-ir JS compile failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr),
  );
  let node_out = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './app.main.mjs';
assert.equal(main_$x_(), 15);
"#,
    ])
    .current_dir(&js_out_dir)
    .output()
    .expect("run generated JS in Node");
  assert!(
    node_out.status.success(),
    "Node execution failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr),
  );

  // 3. Perceus WASM compiled and executed in Wasmtime (zero runtime FS IO)
  #[cfg(feature = "wasm")]
  {
    let wasm_out_dir = root.path().join("wasm-out");
    let wasm_out_str = wasm_out_dir.to_str().expect("utf-8 wasm out dir");
    let wasm_compile = run_calcit(
      root.path(),
      &[snapshot_str, "wasm", "--boundary", "native", "--emit-path", wasm_out_str],
    );
    assert!(
      wasm_compile.status.success(),
      "Perceus WASM compile failed:\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&wasm_compile.stdout),
      String::from_utf8_lossy(&wasm_compile.stderr),
    );

    let wasm_path = wasm_out_dir.join("program.wasm");
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::from_file(&engine, &wasm_path).expect("load generated wasm");
    assert!(
      module
        .imports()
        .all(|imp| !imp.module().contains("fs") && !imp.name().contains("read")),
      "embedded content must not require any runtime filesystem imports"
    );
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instantiate wasm without host imports");
    let run_fn = instance
      .get_typed_func::<(), f64>(&mut store, "run")
      .expect("exported run() -> f64");
    let val = run_fn.call(&mut store, ()).expect("call run()");
    assert_eq!(val, 15.0, "expected WASM run() to return 15.0");
  }
}

#[test]
fn include_rejects_dynamic_path_missing_file_and_traversal_in_cli() {
  let outer = tempfile::tempdir().expect("create outer temp dir");
  fs::write(outer.path().join("outside.txt"), "secret").expect("write outside file");

  // 1. Dynamic expression rejected
  let dyn_dir = outer.path().join("case-dynamic");
  let dyn_snap = write_include_project(
    &dyn_dir,
    r#"let
                p |assets/greeting.txt
              .count $ include-text p"#,
    None,
  );
  let dyn_out = run_calcit(outer.path(), &[dyn_snap.to_str().unwrap(), "--check-only"]);
  assert!(!dyn_out.status.success(), "dynamic include-text must fail");
  let dyn_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&dyn_out.stdout),
    String::from_utf8_lossy(&dyn_out.stderr)
  );
  assert!(
    dyn_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE, got:\n{dyn_err}"
  );

  // 2. Missing file rejected
  let missing_dir = outer.path().join("case-missing");
  let missing_snap = write_include_project(&missing_dir, ".count $ include-text |assets/nope.txt", None);
  let missing_out = run_calcit(outer.path(), &[missing_snap.to_str().unwrap(), "--check-only"]);
  assert!(!missing_out.status.success(), "missing include-text must fail");
  let missing_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&missing_out.stdout),
    String::from_utf8_lossy(&missing_out.stderr)
  );
  assert!(
    missing_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE, got:\n{missing_err}"
  );

  // 3. Traversal outside project root rejected
  let trav_dir = outer.path().join("case-traversal");
  let trav_snap = write_include_project(&trav_dir, ".count $ include-bytes |../outside.txt", None);
  let trav_out = run_calcit(outer.path(), &[trav_snap.to_str().unwrap(), "--check-only"]);
  assert!(!trav_out.status.success(), "traversal include-bytes must fail");
  let trav_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&trav_out.stdout),
    String::from_utf8_lossy(&trav_out.stderr)
  );
  assert!(
    trav_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE, got:\n{trav_err}"
  );
}

#[test]
fn incremental_check_only_invalidates_when_included_file_is_removed() {
  let root = tempfile::tempdir().expect("create temp workspace");
  let project_dir = root.path().join("subproject");
  let snapshot = write_include_project(&project_dir, ".len $ include-text |assets/greeting.txt", None);
  let snapshot_str = snapshot.to_str().expect("utf-8 snapshot path");

  // Run from parent directory to verify include base dir is always resolved from snapshot path.
  let first = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(root.path())
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", snapshot_str, "--check-only", "--incremental"])
    .output()
    .expect("run first incremental check");
  assert!(
    first.status.success(),
    "first incremental check should succeed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&first.stdout),
    String::from_utf8_lossy(&first.stderr),
  );

  // Delete the included asset; the second incremental check MUST fail with E_INCLUDE_RESOURCE, not hit a warm cache.
  fs::remove_file(project_dir.join("assets/greeting.txt")).expect("remove included asset");
  let second = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(root.path())
    .env("HOME", root.path())
    .env("NO_COLOR", "1")
    .env("CALCIT_PROOF_AUDIT", "0")
    .args(["--tips-level", "none", snapshot_str, "--check-only", "--incremental"])
    .output()
    .expect("run second incremental check");
  assert!(
    !second.status.success(),
    "second incremental check must fail after deleting included asset"
  );
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&second.stdout),
    String::from_utf8_lossy(&second.stderr)
  );
  assert!(
    combined.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE after deleting included asset, got:\n{combined}"
  );
}

#[cfg(unix)]
#[test]
fn include_text_and_bytes_allow_symlinked_module_root_but_reject_escapes() {
  let workspace = tempfile::tempdir().expect("create temp workspace");

  // Simulate an external caps module cache directory outside the project root,
  // with a sibling secret file outside the module's canonical root.
  let cache_parent = workspace.path().join("module-caches/git/org/demo-lib/deadbeef");
  let module_source = cache_parent.join("source");
  let shaders_dir = module_source.join("shaders");
  fs::create_dir_all(&shaders_dir).expect("create external module shaders dir");
  fs::write(shaders_dir.join("hello.wgsl"), "fn main() -> vec4<f32> {}").expect("write wgsl asset");
  let cache_outside = cache_parent.join("outside.txt");
  fs::write(&cache_outside, "cache-secret").expect("write sibling outside file in cache");
  std::os::unix::fs::symlink(&cache_outside, shaders_dir.join("escape.wgsl")).expect("create escaping symlink inside module");

  let project_outside = workspace.path().join("outside.txt");
  fs::write(&project_outside, "project-secret").expect("write outside file next to project");

  // 1. Valid include-text & include-bytes through symlinked `.calcit/modules/demo-lib`
  let ok_project = workspace.path().join("project-ok");
  let ok_body = r#"let
                text $ include-text |.calcit/modules/demo-lib/shaders/hello.wgsl
                bytes $ include-bytes |.calcit/modules/demo-lib/shaders/hello.wgsl
              if (= text "|fn main() -> vec4<f32> {}")
                + (.len text) (&buffer:count bytes)
                , 0"#;
  let ok_snap = write_include_project(&ok_project, ok_body, None);
  let ok_modules_dir = ok_project.join(".calcit/modules");
  fs::create_dir_all(&ok_modules_dir).expect("create .calcit/modules dir");
  std::os::unix::fs::symlink(&module_source, ok_modules_dir.join("demo-lib")).expect("symlink demo-lib into .calcit/modules");
  let ok_snap_str = ok_snap.to_str().expect("utf-8 snapshot path");

  // Native check-only
  let check_out = run_calcit(workspace.path(), &[ok_snap_str, "--check-only"]);
  assert!(
    check_out.status.success(),
    "native --check-only should accept symlinked module asset:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&check_out.stdout),
    String::from_utf8_lossy(&check_out.stderr),
  );

  // Native run (25 + 25 = 50)
  let native_out = run_calcit(workspace.path(), &[ok_snap_str]);
  assert!(
    native_out.status.success(),
    "native run should accept symlinked module asset:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr),
  );
  let native_combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  assert!(
    native_combined.contains("50"),
    "expected native result 50 (25 + 25), got:\n{native_combined}"
  );

  // JS codegen + Node execution
  let js_out_dir = ok_project.join("js-out");
  let js_out_str = js_out_dir.to_str().expect("utf-8 js out dir");
  let js_compile = run_calcit(workspace.path(), &[ok_snap_str, "js", "--emit-path", js_out_str]);
  assert!(
    js_compile.status.success(),
    "JS codegen should accept symlinked module asset:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&js_compile.stdout),
    String::from_utf8_lossy(&js_compile.stderr),
  );
  let node_out = Command::new("node")
    .args([
      "--input-type=module",
      "-e",
      r#"
import assert from 'node:assert/strict';
import { main_$x_ } from './app.main.mjs';
assert.equal(main_$x_(), 50);
"#,
    ])
    .current_dir(&js_out_dir)
    .output()
    .expect("run generated JS in Node");
  assert!(
    node_out.status.success(),
    "Node execution failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr),
  );

  // 2. Escaping the symlinked module root via `..` MUST fail with E_INCLUDE_RESOURCE
  let mod_escape_project = workspace.path().join("project-module-escape");
  let mod_escape_snap = write_include_project(
    &mod_escape_project,
    ".len $ include-text |.calcit/modules/demo-lib/../outside.txt",
    None,
  );
  let mod_escape_modules_dir = mod_escape_project.join(".calcit/modules");
  fs::create_dir_all(&mod_escape_modules_dir).expect("create .calcit/modules dir");
  std::os::unix::fs::symlink(&module_source, mod_escape_modules_dir.join("demo-lib")).expect("symlink demo-lib");

  let mod_escape_out = run_calcit(workspace.path(), &[mod_escape_snap.to_str().unwrap(), "--check-only"]);
  assert!(
    !mod_escape_out.status.success(),
    "path escaping symlinked module root via `..` must fail"
  );
  let mod_escape_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&mod_escape_out.stdout),
    String::from_utf8_lossy(&mod_escape_out.stderr)
  );
  assert!(
    mod_escape_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE for module `..` escape, got:\n{mod_escape_err}"
  );

  // 3. Symlink inside the module pointing outside the module's canonical root MUST fail with E_INCLUDE_RESOURCE
  let inner_escape_project = workspace.path().join("project-inner-symlink-escape");
  let inner_escape_snap = write_include_project(
    &inner_escape_project,
    ".len $ include-text |.calcit/modules/demo-lib/shaders/escape.wgsl",
    None,
  );
  let inner_escape_modules_dir = inner_escape_project.join(".calcit/modules");
  fs::create_dir_all(&inner_escape_modules_dir).expect("create .calcit/modules dir");
  std::os::unix::fs::symlink(&module_source, inner_escape_modules_dir.join("demo-lib")).expect("symlink demo-lib");

  let inner_escape_out = run_calcit(workspace.path(), &[inner_escape_snap.to_str().unwrap(), "--check-only"]);
  assert!(
    !inner_escape_out.status.success(),
    "symlink inside module pointing outside module root must fail"
  );
  let inner_escape_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&inner_escape_out.stdout),
    String::from_utf8_lossy(&inner_escape_out.stderr)
  );
  assert!(
    inner_escape_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE for inner module symlink escape, got:\n{inner_escape_err}"
  );

  // 4. Direct outside path `../outside.txt` MUST still fail with E_INCLUDE_RESOURCE
  let direct_escape_project = workspace.path().join("project-direct-escape");
  let direct_escape_snap = write_include_project(&direct_escape_project, ".len $ include-text |../outside.txt", None);
  let direct_escape_out = run_calcit(workspace.path(), &[direct_escape_snap.to_str().unwrap(), "--check-only"]);
  assert!(!direct_escape_out.status.success(), "direct outside path must fail");
  let direct_escape_err = format!(
    "{}\n{}",
    String::from_utf8_lossy(&direct_escape_out.stdout),
    String::from_utf8_lossy(&direct_escape_out.stderr)
  );
  assert!(
    direct_escape_err.contains("E_INCLUDE_RESOURCE"),
    "expected E_INCLUDE_RESOURCE for direct outside path, got:\n{direct_escape_err}"
  );
}
