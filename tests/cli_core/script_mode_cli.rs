//! CLI integration tests for `--script`, `-q`/`--quiet`, `--` argument passthrough,
//! `#!` shebang + executable bit preservation across Snapshot writes, and `calcit init --script`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn calcit_bin() -> &'static str {
  env!("CARGO_BIN_EXE_calcit")
}

fn run_calcit(args: &[&str]) -> Output {
  Command::new(calcit_bin())
    .env("NO_COLOR", "1")
    .args(args)
    .output()
    .expect("calcit command should run")
}

fn stdout(output: &Output) -> String {
  String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
  String::from_utf8_lossy(&output.stderr).into_owned()
}

fn write_args_script_snapshot(path: &Path, with_shebang: bool, emit_eprintln: bool) {
  let eprintln_line = if emit_eprintln {
    "\n              eprintln \"|script-err\""
  } else {
    ""
  };
  let shebang = if with_shebang { "#!/usr/bin/env -S calcit --script\n" } else { "" };
  let content = format!(
    r#"{shebang}
{{}} (:package |demo)
  :entries $ {{}}
    :default $ {{}} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/reload!) (:target :native)
  :files $ {{}}
    'demo.main $ %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry
          :code $ quote $ defn main! ()
            let
                args (get-args)
              println args{eprintln_line}
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{{}} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{{}} 'NsEntry
        :code $ quote $ ns demo.main
"#
  );
  fs::write(path, content).expect("write script snapshot");
}

#[test]
fn script_mode_passes_all_trailing_flags_verbatim_and_suppresses_banners() {
  let temp = tempfile::tempdir().expect("tempdir");
  let snap = temp.path().join("args.cirru");
  write_args_script_snapshot(&snap, true, false);
  let snap_str = snap.to_string_lossy().into_owned();

  let out = run_calcit(&["--script", &snap_str, "--foo", "bar", "-n", "3", "--help"]);
  assert!(
    out.status.success(),
    "expected rc=0, got {:?}, stderr:\n{}",
    out.status.code(),
    stderr(&out)
  );
  assert_eq!(stdout(&out).trim(), "([] |--foo |bar |-n |3 |--help)");
  assert_eq!(stderr(&out), "", "script mode must suppress runtime stderr banners");

  // No trailing args -> get-args returns empty list.
  let empty = run_calcit(&["--script", &snap_str]);
  assert!(empty.status.success(), "stderr:\n{}", stderr(&empty));
  assert_eq!(stdout(&empty).trim(), "([])");
  assert_eq!(stderr(&empty), "");
}

#[test]
fn quiet_flag_and_dash_dash_passthrough_suppress_banners_and_preserve_eprintln() {
  let temp = tempfile::tempdir().expect("tempdir");
  let snap = temp.path().join("args.cirru");
  write_args_script_snapshot(&snap, false, false);
  let snap_str = snap.to_string_lossy().into_owned();

  let out = run_calcit(&["-q", &snap_str, "--", "--foo", "bar"]);
  assert!(out.status.success(), "stderr:\n{}", stderr(&out));
  assert_eq!(stdout(&out).trim(), "([] |--foo |bar)");
  assert_eq!(stderr(&out), "", "-q must suppress runtime stderr banners");

  // Without `--` and without `--script`, `-q` still suppresses banners and keeps backwards-compatible `get-args`.
  let compat = run_calcit(&["--quiet", &snap_str]);
  assert!(compat.status.success(), "stderr:\n{}", stderr(&compat));
  assert!(
    stdout(&compat).contains(&snap_str),
    "plain `-q <snap>` without `--` must keep default process argv in get-args, got: {}",
    stdout(&compat)
  );
  assert_eq!(stderr(&compat), "");

  // Real script `eprintln` output must still reach stderr under `--script`.
  let err_snap = temp.path().join("with-eprintln.cirru");
  write_args_script_snapshot(&err_snap, true, true);
  let err_snap_str = err_snap.to_string_lossy().into_owned();
  let err_out = run_calcit(&["--script", &err_snap_str, "ping"]);
  assert!(err_out.status.success(), "stderr:\n{}", stderr(&err_out));
  assert_eq!(stdout(&err_out).trim(), "([] |ping)");
  assert_eq!(stderr(&err_out).trim(), "script-err");
}

#[test]
fn shebang_and_executable_permissions_are_preserved_across_edit_format_and_edit_def() {
  let temp = tempfile::tempdir().expect("tempdir");
  let snap = temp.path().join("tool.cirru");
  write_args_script_snapshot(&snap, true, false);
  let snap_str = snap.to_string_lossy().into_owned();

  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&snap, fs::Permissions::from_mode(0o755)).expect("chmod +x");
  }

  let check_preserved = |label: &str| {
    let text = fs::read_to_string(&snap).expect("read snapshot");
    assert!(
      text.starts_with("#!/usr/bin/env -S calcit --script\n"),
      "{label} stripped shebang:\n{text}"
    );
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let mode = fs::metadata(&snap).expect("metadata").permissions().mode() & 0o777;
      assert_eq!(mode, 0o755, "{label} altered executable permissions: {mode:o}");
    }
  };

  let fmt_out = run_calcit(&[&snap_str, "edit", "format"]);
  assert!(fmt_out.status.success(), "edit format failed:\n{}", stderr(&fmt_out));
  check_preserved("edit format");

  let def_out = run_calcit(&[
    &snap_str,
    "edit",
    "def",
    "demo.main/helper",
    "--input-format",
    "cirru",
    "--code",
    "quote\n  defn helper () 42",
  ]);
  assert!(def_out.status.success(), "edit def failed:\n{}", stderr(&def_out));
  check_preserved("edit def");

  let tree_out = run_calcit(&[
    &snap_str,
    "tree",
    "search-replace",
    "demo.main/helper",
    "--pattern",
    "42",
    "--input-format",
    "cirru",
    "--code",
    "quote 43",
  ]);
  assert!(tree_out.status.success(), "tree search-replace failed:\n{}", stderr(&tree_out));
  check_preserved("tree search-replace");
}

#[test]
fn init_script_creates_executable_snapshot_that_checks_and_runs_directly() {
  let temp = tempfile::tempdir().expect("tempdir");
  let script_path = temp.path().join("hello.cirru");
  let script_str = script_path.to_string_lossy().into_owned();

  let init_out = run_calcit(&["init", "--script", &script_str]);
  assert!(init_out.status.success(), "init --script failed:\n{}", stderr(&init_out));

  let content = fs::read_to_string(&script_path).expect("read generated script");
  assert!(
    content.starts_with("#!/usr/bin/env -S calcit --script\n"),
    "missing shebang:\n{content}"
  );
  assert!(content.contains(":target :native"), "expected :target :native:\n{content}");
  assert!(
    !content.contains(":mode :native"),
    "expected compact 0.77.0 format omitting redundant :mode :native:\n{content}"
  );

  // Refuses to overwrite without --force.
  let overwrite_err = run_calcit(&["init", "--script", &script_str]);
  assert!(!overwrite_err.status.success(), "init without --force must refuse overwrite");

  // Passes strict --check-only.
  let check_out = run_calcit(&[&script_str, "--check-only"]);
  assert!(
    check_out.status.success(),
    "generated script failed --check-only:\n{}",
    stderr(&check_out)
  );

  // Already canonical for edit format.
  let fmt_out = run_calcit(&[&script_str, "edit", "format"]);
  assert!(fmt_out.status.success(), "edit format failed:\n{}", stderr(&fmt_out));
  assert!(
    stdout(&fmt_out).contains("No formatting changes"),
    "generated script should already be canonically formatted, got:\n{}",
    stdout(&fmt_out)
  );

  // Runs cleanly via `calcit --script`.
  let run_out = run_calcit(&["--script", &script_str, "--hello", "world"]);
  assert!(run_out.status.success(), "run failed:\n{}", stderr(&run_out));
  assert_eq!(stdout(&run_out).trim(), "([] |--hello |world)");
  assert_eq!(stderr(&run_out), "");

  // On Unix, verify `+x` mode and direct shebang execution with `calcit` on PATH.
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(&script_path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "init --script should set 0755 permissions");

    let bin_dir = Path::new(calcit_bin()).parent().expect("calcit binary parent dir");
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir.to_path_buf()];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).expect("join PATH");

    let direct_out = Command::new(&script_path)
      .env("PATH", joined_path)
      .env("NO_COLOR", "1")
      .args(["--hello", "shebang"])
      .output()
      .expect("direct shebang execution should run");
    assert!(
      direct_out.status.success(),
      "direct shebang execution failed:\n{}",
      stderr(&direct_out)
    );
    assert_eq!(stdout(&direct_out).trim(), "([] |--hello |shebang)");
    assert_eq!(stderr(&direct_out), "");
  }
}
