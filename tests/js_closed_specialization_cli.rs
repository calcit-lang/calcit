use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir {
  path: PathBuf,
}

impl TempDir {
  fn new(prefix: &str) -> Self {
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("system clock after unix epoch")
      .as_nanos();
    let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).expect("create temp test dir");
    Self { path }
  }

  fn path(&self) -> &Path {
    &self.path
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.path);
  }
}

fn slice_exported_fn<'a>(js_source: &'a str, fn_name: &str) -> &'a str {
  let marker = format!("export function {fn_name}(");
  let start = js_source
    .find(&marker)
    .unwrap_or_else(|| panic!("expected exported function `{fn_name}` in emitted JS:\n{js_source}"));
  let rest = &js_source[start..];
  match rest[marker.len()..].find("\nexport ") {
    Some(offset) => &rest[..marker.len() + offset],
    None => rest,
  }
}

#[test]
fn closed_specialization_native_and_js_parity() {
  let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
  let fixture = manifest_dir.join("tests/fixtures/js-closed-specialization.cirru");
  assert!(fixture.exists(), "missing fixture: {}", fixture.display());

  let procs_bundle = manifest_dir.join("lib/calcit.procs.mjs");
  assert!(
    procs_bundle.exists(),
    "missing compiled TS runtime {}; run `yarn compile` before running JS CLI tests",
    procs_bundle.display()
  );

  let temp = TempDir::new("calcit-js-closed-spec");
  let emit_dir = temp.path().join("js-out");
  fs::create_dir_all(&emit_dir).expect("create js-out dir");

  let procs_scope = temp.path().join("node_modules/@calcit");
  fs::create_dir_all(&procs_scope).expect("create node_modules/@calcit");
  symlink(&manifest_dir, procs_scope.join("procs")).expect("symlink @calcit/procs");

  let calcit_bin = env!("CARGO_BIN_EXE_calcit");

  let native_output = Command::new(calcit_bin)
    .args(["--tips-level", "none", fixture.to_str().expect("utf8 path")])
    .output()
    .expect("run calcit native");
  assert!(
    native_output.status.success(),
    "native run failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&native_output.stdout),
    String::from_utf8_lossy(&native_output.stderr)
  );
  let native_stdout = String::from_utf8_lossy(&native_output.stdout).into_owned();

  let emit_output = Command::new(calcit_bin)
    .args([
      "--tips-level",
      "none",
      "--emit-path",
      emit_dir.to_str().expect("utf8 path"),
      fixture.to_str().expect("utf8 path"),
      "js",
    ])
    .output()
    .expect("run calcit js emit");
  assert!(
    emit_output.status.success(),
    "js emit failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&emit_output.stdout),
    String::from_utf8_lossy(&emit_output.stderr)
  );

  let main_module_path = emit_dir.join("js-closed-spec.main.mjs");
  assert!(main_module_path.exists(), "missing emitted module {}", main_module_path.display());

  let runner_script = r#"
import { pathToFileURL } from "node:url";
const generated = await import(pathToFileURL(process.env.CALCIT_JS_MAIN_MJS).href);
await generated.main_$x_();
"#;
  let node_output = Command::new("node")
    .arg("--input-type=module")
    .arg("--eval")
    .arg(runner_script)
    .env("CALCIT_JS_MAIN_MJS", &main_module_path)
    .output()
    .expect("run emitted JS with node");
  assert!(
    node_output.status.success(),
    "node run failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&node_output.stdout),
    String::from_utf8_lossy(&node_output.stderr)
  );
  let js_stdout = String::from_utf8_lossy(&node_output.stdout).into_owned();

  assert_eq!(native_stdout, "closed-spec-ok\n");
  assert_eq!(js_stdout, native_stdout);

  let emitted_js =
    fs::read_to_string(&main_module_path).unwrap_or_else(|e| panic!("failed to read {}: {e}", main_module_path.display()));

  let struct_fn = slice_exported_fn(&emitted_js, "closed_struct_ops");
  assert!(struct_fn.contains("new $clt.CalcitStructValue("));
  assert!(struct_fn.contains(".values.length"));
  assert!(struct_fn.contains(".structRef.definitionRef ==="));
  assert!(!struct_fn.contains("_$n__PCT__$M_"));
  assert!(!struct_fn.contains("_$n_struct_$o_count"));

  let enum_fn = slice_exported_fn(&emitted_js, "closed_enum_ops");
  assert!(enum_fn.contains(".tag === _t_.idle"));
  assert!(enum_fn.contains("new $clt.CalcitEnumValue(_t_.busy"));
  assert!(!enum_fn.contains("instanceof $clt.CalcitEnumValue"));

  let option_fn = slice_exported_fn(&emitted_js, "closed_option_ops");
  assert!(option_fn.contains(".tag === _t_.some"));
  assert!(option_fn.contains(".tag === _t_.none"));
  assert!(option_fn.contains("Number.isNaN("));
  assert!(!option_fn.contains("option_$o_unwrap"));
  assert!(!option_fn.contains("option_$o_some_$q_"));

  let result_fn = slice_exported_fn(&emitted_js, "closed_result_ops");
  assert!(result_fn.contains(".tag === _t_.ok"));
  assert!(result_fn.contains(".tag === _t_.err"));
  assert!(!result_fn.contains("result_$o_ok_$q_"));
  assert!(!result_fn.contains("result_$o_unwrap_or"));

  let tuple_fn = slice_exported_fn(&emitted_js, "closed_tuple_ops");
  assert!(tuple_fn.contains(".get(0)"));
  assert!(tuple_fn.contains(".len()"));
  assert!(tuple_fn.contains(".isEmpty()"));
  assert!(!tuple_fn.contains("_$n_list_$o_nth"));
  assert!(!tuple_fn.contains("_$n_list_$o_count"));

  let scalar_fn = slice_exported_fn(&emitted_js, "closed_scalar_ops");
  assert!(scalar_fn.contains("Number.isNaN("));
  assert!(scalar_fn.contains(".length === 0"));
  assert!(scalar_fn.contains(".includes("));
  assert!(!scalar_fn.contains("_$n_str_$o_concat"));

  let dyn_fn = slice_exported_fn(&emitted_js, "dynamic_boundary_checks");
  assert!(
    dyn_fn.contains("_$n__$e_("),
    "expected dynamic equality helper `_$n__$e_(` in dynamic_boundary_checks:\n{dyn_fn}"
  );
}

#[test]
fn closed_specialization_definition_tests_pass_native() {
  let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
  let fixture = manifest_dir.join("tests/fixtures/js-closed-specialization.cirru");
  let calcit_bin = env!("CARGO_BIN_EXE_calcit");

  let output = Command::new(calcit_bin)
    .args([
      "--tips-level",
      "none",
      fixture.to_str().expect("utf8 path"),
      "test",
      "--require-match",
    ])
    .output()
    .expect("run calcit test");
  assert!(
    output.status.success(),
    "definition tests failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let combined = format!(
    "{}\n{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(
    combined.contains("9 passed; 0 failed"),
    "expected `9 passed; 0 failed` in output:\n{combined}"
  );
}
