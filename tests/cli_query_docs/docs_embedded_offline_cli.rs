use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_calcit_offline(cwd: &Path, home: &Path, modules_dir: &Path, args: &[&str]) -> Output {
  Command::new(env!("CARGO_BIN_EXE_calcit"))
    .current_dir(cwd)
    .env("HOME", home)
    .env("CALCIT_MODULES_DIR", modules_dir)
    .env("NO_COLOR", "1")
    .args(args)
    .output()
    .expect("calcit command should execute")
}

#[test]
fn embedded_docs_commands_succeed_offline_with_empty_home_and_no_repo() {
  let work_dir = tempfile::tempdir().expect("temp work dir should create");
  let empty_home = tempfile::tempdir().expect("temp home dir should create");
  let empty_modules = tempfile::tempdir().expect("temp modules dir should create");

  // 1. `calcit docs list`
  let list_out = run_calcit_offline(work_dir.path(), empty_home.path(), empty_modules.path(), &["docs", "list"]);
  let list_stdout = String::from_utf8_lossy(&list_out.stdout);
  let list_stderr = String::from_utf8_lossy(&list_out.stderr);
  assert!(
    list_out.status.success(),
    "calcit docs list failed:\nstdout:\n{list_stdout}\nstderr:\n{list_stderr}"
  );
  assert!(list_stdout.contains("core-language.md"), "list stdout:\n{list_stdout}");
  assert!(list_stdout.contains("diagnostic-codes.md"), "list stdout:\n{list_stdout}");

  // 2. `calcit docs search 'Typed Core' --summary`
  let search_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "Typed Core", "--summary"],
  );
  let search_stdout = String::from_utf8_lossy(&search_out.stdout);
  let search_stderr = String::from_utf8_lossy(&search_out.stderr);
  assert!(
    search_out.status.success(),
    "calcit docs search failed:\nstdout:\n{search_stdout}\nstderr:\n{search_stderr}"
  );
  assert!(
    search_stdout.contains("Read: calcit docs read "),
    "summary search should include an actionable docs read command:\n{search_stdout}"
  );

  // 3. `calcit docs read core-language.md`
  let core_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "read", "core-language.md"],
  );
  let core_stdout = String::from_utf8_lossy(&core_out.stdout);
  let core_stderr = String::from_utf8_lossy(&core_out.stderr);
  assert!(
    core_out.status.success(),
    "calcit docs read core-language.md failed:\nstdout:\n{core_stdout}\nstderr:\n{core_stderr}"
  );
  assert!(core_stdout.contains("Core Language"), "core-language stdout:\n{core_stdout}");

  // 4. `calcit docs read diagnostic-codes.md`
  let diag_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "read", "diagnostic-codes.md"],
  );
  let diag_stdout = String::from_utf8_lossy(&diag_out.stdout);
  let diag_stderr = String::from_utf8_lossy(&diag_out.stderr);
  assert!(
    diag_out.status.success(),
    "calcit docs read diagnostic-codes.md failed:\nstdout:\n{diag_stdout}\nstderr:\n{diag_stderr}"
  );
  assert!(
    diag_stdout.contains("diagnostic-codes.md"),
    "diagnostic-codes stdout:\n{diag_stdout}"
  );

  // 5. `calcit docs sections core-language.md`
  let sections_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "sections", "core-language.md"],
  );
  let sections_stdout = String::from_utf8_lossy(&sections_out.stdout);
  let sections_stderr = String::from_utf8_lossy(&sections_out.stderr);
  assert!(
    sections_out.status.success(),
    "calcit docs sections core-language.md failed:\nstdout:\n{sections_stdout}\nstderr:\n{sections_stderr}"
  );
  assert!(sections_stdout.contains("Headings:"), "sections stdout:\n{sections_stdout}");

  // 6. `calcit docs scopes`
  let scopes_out = run_calcit_offline(work_dir.path(), empty_home.path(), empty_modules.path(), &["docs", "scopes"]);
  let scopes_stdout = String::from_utf8_lossy(&scopes_out.stdout);
  let scopes_stderr = String::from_utf8_lossy(&scopes_out.stderr);
  assert!(
    scopes_out.status.success(),
    "calcit docs scopes failed:\nstdout:\n{scopes_stdout}\nstderr:\n{scopes_stderr}"
  );
  assert!(scopes_stdout.contains("calcit"), "scopes stdout:\n{scopes_stdout}");
}

#[test]
fn embedded_docs_precedence_preserves_custom_guides_and_module_scopes() {
  let work_dir = tempfile::tempdir().expect("temp work dir should create");
  let home_dir = tempfile::tempdir().expect("temp home dir should create");
  let empty_modules = tempfile::tempdir().expect("temp modules dir should create");

  let external_docs = home_dir.path().join(".config/calcit/docs");
  fs::create_dir_all(&external_docs).unwrap();
  fs::write(
    external_docs.join("core-language.md"),
    "---\ntitle: Stale External Core\n---\n# Stale External Core\nSTALE_SENTINEL\n",
  )
  .unwrap();
  fs::write(
    external_docs.join("custom-team-notes.md"),
    "---\ntitle: Custom Team Notes\n---\n# Custom Team Notes\nCUSTOM_SENTINEL\n",
  )
  .unwrap();

  let project_module_docs = work_dir.path().join(".calcit/modules/demo.mod/docs");
  fs::create_dir_all(&project_module_docs).unwrap();
  fs::write(
    project_module_docs.join("core-language.md"),
    "---\ntitle: Demo Module Core\nscope: module\n---\n# Demo Module Core\nMODULE_SENTINEL\n",
  )
  .unwrap();

  // Embedded version-matched doc must beat stale external clone on the same path.
  let core_out = run_calcit_offline(
    work_dir.path(),
    home_dir.path(),
    empty_modules.path(),
    &["docs", "read", "core-language.md"],
  );
  let core_stdout = String::from_utf8_lossy(&core_out.stdout);
  assert!(core_out.status.success());
  assert!(core_stdout.contains("Core Language"), "core stdout:\n{core_stdout}");
  assert!(
    !core_stdout.contains("STALE_SENTINEL"),
    "stale external doc must not shadow embedded doc"
  );

  // Custom external page is preserved.
  let custom_out = run_calcit_offline(
    work_dir.path(),
    home_dir.path(),
    empty_modules.path(),
    &["docs", "read", "custom-team-notes.md"],
  );
  let custom_stdout = String::from_utf8_lossy(&custom_out.stdout);
  assert!(custom_out.status.success());
  assert!(custom_stdout.contains("CUSTOM_SENTINEL"), "custom stdout:\n{custom_stdout}");

  // Project module scope is listed and isolated via `--module`.
  let scopes_out = run_calcit_offline(work_dir.path(), home_dir.path(), empty_modules.path(), &["docs", "scopes"]);
  let scopes_stdout = String::from_utf8_lossy(&scopes_out.stdout);
  assert!(scopes_out.status.success());
  assert!(scopes_stdout.contains("calcit") && scopes_stdout.contains("demo.mod"));

  let mod_out = run_calcit_offline(
    work_dir.path(),
    home_dir.path(),
    empty_modules.path(),
    &["docs", "read", "--module", "demo.mod", "core-language.md"],
  );
  let mod_stdout = String::from_utf8_lossy(&mod_out.stdout);
  assert!(mod_out.status.success());
  assert!(mod_stdout.contains("MODULE_SENTINEL"), "module stdout:\n{mod_stdout}");
}
