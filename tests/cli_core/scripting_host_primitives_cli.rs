use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn calcit_bin() -> &'static str {
  env!("CARGO_BIN_EXE_calcit")
}

fn write_host_primitives_snapshot(dir: &std::path::Path) -> PathBuf {
  let path = dir.join("calcit.cirru");
  let snapshot = r#"{} (:about "|scripting host primitives integration test") (:package |app)
  :entries $ {}
    :default $ {} (:init-fn |app.main/main!) (:mode :native) (:reload-fn |app.main/reload!)
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                dir $ cwd
                envs $ env-map
              assert= true $ > (count dir) 0
              assert= (Some |host_test_val) (get envs |CALCIT_HOST_PRIM_TEST)
              assert= (get-env |CALCIT_HOST_PRIM_TEST) (get envs |CALCIT_HOST_PRIM_TEST)
              assert= false (stdin-tty?)
              assert= false (stdout-tty?)
              assert= (Some |alpha) (read-stdin-line)
              assert= (Some |beta) (read-stdin-line)
              assert= (Some |) (read-stdin-line)
              assert= (Some |gamma) (read-stdin-line)
              assert= None (read-stdin-line)
              println dir
              println |HOST_PRIMITIVES_OK
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        |reload! $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&path, snapshot).expect("write snapshot");
  path
}

#[test]
fn scripting_host_primitives_native_and_js_and_wasi_check() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let snapshot = write_host_primitives_snapshot(tmp.path());

  // 1. Native execution with piped multi-line stdin (CRLF, LF, empty line, trailing line without LF, EOF)
  let mut native = Command::new(calcit_bin())
    .arg(&snapshot)
    .current_dir(tmp.path())
    .env("CALCIT_HOST_PRIM_TEST", "host_test_val")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn native calcit");
  native
    .stdin
    .as_mut()
    .expect("stdin")
    .write_all(b"alpha\r\nbeta\n\ngamma")
    .expect("write stdin");
  let native_out = native.wait_with_output().expect("wait native");
  assert!(
    native_out.status.success(),
    "native failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&native_out.stdout),
    String::from_utf8_lossy(&native_out.stderr)
  );
  let native_stdout = String::from_utf8_lossy(&native_out.stdout);
  assert!(native_stdout.contains("HOST_PRIMITIVES_OK"), "stdout: {native_stdout}");
  let expected_cwd = fs::canonicalize(tmp.path())
    .expect("canonicalize tmp")
    .to_string_lossy()
    .into_owned();
  assert!(
    native_stdout.contains(&expected_cwd),
    "expected cwd `{expected_cwd}` in stdout:\n{native_stdout}"
  );

  // 2. Typed-IR JS emission & Node.js execution
  let js_out = tmp.path().join("js-out");
  let js_build = Command::new(calcit_bin())
    .arg(&snapshot)
    .arg("js")
    .arg("--emit-path")
    .arg(&js_out)
    .output()
    .expect("run calcit js");
  assert!(
    js_build.status.success(),
    "calcit js failed:\n{}",
    String::from_utf8_lossy(&js_build.stderr)
  );
  let mut node = Command::new("node")
    .arg(js_out.join("main.mjs"))
    .current_dir(tmp.path())
    .env("CALCIT_HOST_PRIM_TEST", "host_test_val")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn node");
  node
    .stdin
    .as_mut()
    .expect("node stdin")
    .write_all(b"alpha\r\nbeta\n\ngamma")
    .expect("write node stdin");
  let node_out = node.wait_with_output().expect("wait node");
  assert!(
    node_out.status.success(),
    "node failed:\nstdout:\n{}\nstderr:\n{}",
    String::from_utf8_lossy(&node_out.stdout),
    String::from_utf8_lossy(&node_out.stderr)
  );
  let node_stdout = String::from_utf8_lossy(&node_out.stdout);
  assert!(node_stdout.contains("HOST_PRIMITIVES_OK"), "node stdout: {node_stdout}");
  assert!(
    node_stdout.contains(&expected_cwd),
    "expected cwd `{expected_cwd}` in node stdout:\n{node_stdout}"
  );

  // 3. WASI 0.3.1 Component dry-run check & Preview 1 rejection
  #[cfg(feature = "wasm")]
  {
    let wasi_check = Command::new(calcit_bin())
      .arg(&snapshot)
      .arg("wasi")
      .arg("--check-only")
      .output()
      .expect("run calcit wasi --check-only");
    assert!(
      wasi_check.status.success(),
      "wasi --check-only failed:\n{}",
      String::from_utf8_lossy(&wasi_check.stderr)
    );

    let preview1 = Command::new(calcit_bin())
      .arg(&snapshot)
      .arg("wasi")
      .arg("--boundary")
      .arg("native")
      .arg("--check-only")
      .output()
      .expect("run calcit wasi preview1");
    assert!(!preview1.status.success(), "preview1 must reject component-only host primitives");
    let preview1_err = String::from_utf8_lossy(&preview1.stderr);
    assert!(
      preview1_err.contains("E_WASI_COMMAND") || preview1_err.contains("--boundary component"),
      "unexpected preview1 error: {preview1_err}"
    );
  }
}
