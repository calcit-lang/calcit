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

#[test]
fn docs_error_quick_fix_cards_and_list_work_offline_in_human_edn_json() {
  let work_dir = tempfile::tempdir().expect("temp work dir should create");
  let empty_home = tempfile::tempdir().expect("temp home dir should create");
  let empty_modules = tempfile::tempdir().expect("temp modules dir should create");

  // 1. Human quick-fix card
  let human_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "error", "E_CALL_ARGUMENT_UNPROVEN"],
  );
  let human_stdout = String::from_utf8_lossy(&human_out.stdout);
  let human_stderr = String::from_utf8_lossy(&human_out.stderr);
  assert!(
    human_out.status.success(),
    "docs error human failed:\nstdout:\n{human_stdout}\nstderr:\n{human_stderr}"
  );
  assert!(
    human_stdout.contains("## E_CALL_ARGUMENT_UNPROVEN (`type` · error)"),
    "{human_stdout}"
  );
  assert!(human_stdout.contains("**Summary**:"), "{human_stdout}");
  assert!(human_stdout.contains("**Cause**:"), "{human_stdout}");
  assert!(human_stdout.contains("**Fix**:"), "{human_stdout}");
  assert!(human_stdout.contains("**Doc**: `calcit docs read "), "{human_stdout}");

  // 2. JSON envelope (case-insensitive lookup)
  let json_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "error", "e_call_argument_unproven", "--format", "json"],
  );
  let json_stdout = String::from_utf8_lossy(&json_out.stdout);
  assert!(json_out.status.success(), "docs error json failed:\n{json_stdout}");
  let json_val: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("docs error --format json should parse");
  assert_eq!(json_val["schema_version"], 1);
  assert_eq!(json_val["command"], "docs.error");
  assert_eq!(json_val["data"]["code"], "E_CALL_ARGUMENT_UNPROVEN");
  assert_eq!(json_val["data"]["category"], "type");
  assert_eq!(json_val["data"]["severity"], "error");
  assert!(json_val["data"]["canonical_fix"].as_str().is_some_and(|s| !s.is_empty()));

  // 3. EDN envelope
  let edn_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "error", "W_RUNTIME_TYPE_PREDICATE", "--format", "edn"],
  );
  let edn_stdout = String::from_utf8_lossy(&edn_out.stdout);
  assert!(edn_out.status.success(), "docs error edn failed:\n{edn_stdout}");
  let edn_val = cirru_edn::parse(edn_stdout.trim()).expect("docs error --format edn should parse");
  let cirru_edn::Edn::Map(root) = edn_val else {
    panic!("docs error EDN envelope should be a map");
  };
  assert_eq!(root.get(&cirru_edn::Edn::tag("schema-version")), Some(&cirru_edn::Edn::Number(1.0)));
  assert_eq!(root.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("docs.error")));
  let Some(cirru_edn::Edn::Map(data)) = root.get(&cirru_edn::Edn::tag("data")) else {
    panic!("docs error EDN data should be a map");
  };
  assert_eq!(
    data.get(&cirru_edn::Edn::tag("code")),
    Some(&cirru_edn::Edn::str("W_RUNTIME_TYPE_PREDICATE"))
  );
  assert_eq!(data.get(&cirru_edn::Edn::tag("category")), Some(&cirru_edn::Edn::str("boundary")));
  assert_eq!(data.get(&cirru_edn::Edn::tag("severity")), Some(&cirru_edn::Edn::str("warning")));

  // 4. --list --category json
  let list_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "error", "--list", "--category", "syntax", "--format", "json"],
  );
  let list_stdout = String::from_utf8_lossy(&list_out.stdout);
  assert!(list_out.status.success(), "docs error --list failed:\n{list_stdout}");
  let list_val: serde_json::Value = serde_json::from_str(list_stdout.trim()).expect("docs error --list json should parse");
  assert_eq!(list_val["data"]["category"], "syntax");
  assert_eq!(list_val["data"]["count"], 8);
  assert_eq!(list_val["data"]["codes"].as_array().map(Vec::len), Some(8));

  // 5. Unknown code returns non-zero with fuzzy suggestions
  let unknown_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "error", "E_CALL_ARG_UNPROVEN"],
  );
  assert!(!unknown_out.status.success(), "unknown code must exit non-zero");
  let unknown_stderr = String::from_utf8_lossy(&unknown_out.stderr);
  assert!(unknown_stderr.contains("E_CALL_ARGUMENT_UNPROVEN"), "stderr:\n{unknown_stderr}");
  assert!(unknown_stderr.contains("calcit docs error --list"), "stderr:\n{unknown_stderr}");
}

#[test]
fn docs_search_all_searches_bundled_guidebook_and_installed_modules() {
  let work_dir = tempfile::tempdir().expect("temp work dir should create");
  let empty_home = tempfile::tempdir().expect("temp home dir should create");
  let empty_modules = tempfile::tempdir().expect("temp modules dir should create");

  let project_module_docs = work_dir.path().join(".calcit/modules/demo.mod/docs");
  fs::create_dir_all(&project_module_docs).unwrap();
  fs::write(
    project_module_docs.join("api.md"),
    "---\ntitle: Demo Module API\nsummary: Typed Core integration guide\nscope: module\n---\n# Demo Module API\n\n## Typed Core\n\nDEMO_MOD_UNIQUE_TOKEN works with Typed Core.\n",
  )
  .unwrap();

  // 1. Default search (without --all) stays scoped to bundled guidebook only
  let default_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "DEMO_MOD_UNIQUE_TOKEN"],
  );
  let default_stdout = String::from_utf8_lossy(&default_out.stdout);
  assert!(default_out.status.success());
  assert!(
    default_stdout.contains("No matching content found."),
    "default search must stay backward-compatible and not include module docs:\n{default_stdout}"
  );

  // 2. --all human summary groups by scope and emits --module read command for module matches
  let all_human = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "--all", "Typed Core", "--summary"],
  );
  let all_human_stdout = String::from_utf8_lossy(&all_human.stdout);
  assert!(all_human.status.success(), "docs search --all failed:\n{all_human_stdout}");
  assert!(all_human_stdout.contains("=== Scope: calcit"), "{all_human_stdout}");
  assert!(all_human_stdout.contains("=== Scope: demo.mod"), "{all_human_stdout}");
  assert!(
    all_human_stdout.contains("calcit docs read --module demo.mod docs/api.md 'Typed Core'"),
    "{all_human_stdout}"
  );

  // 3. --all --format json returns grouped single JSON envelope
  let all_json = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "--all", "Typed Core", "--summary", "--format", "json"],
  );
  let all_json_stdout = String::from_utf8_lossy(&all_json.stdout);
  assert!(
    all_json.status.success(),
    "docs search --all --format json failed:\n{all_json_stdout}"
  );
  let json_val: serde_json::Value = serde_json::from_str(all_json_stdout.trim()).expect("docs search json should parse");
  assert_eq!(json_val["schema_version"], 1);
  assert_eq!(json_val["command"], "docs.search");
  assert_eq!(json_val["data"]["all_scopes"], true);
  let scopes: Vec<&str> = json_val["data"]["scopes_searched"]
    .as_array()
    .expect("scopes_searched array")
    .iter()
    .filter_map(|v| v.as_str())
    .collect();
  assert!(scopes.contains(&"calcit") && scopes.contains(&"demo.mod"), "{scopes:?}");
  let group_scopes: Vec<&str> = json_val["data"]["groups"]
    .as_array()
    .expect("groups array")
    .iter()
    .filter_map(|g| g["scope"].as_str())
    .collect();
  assert!(
    group_scopes.contains(&"calcit") && group_scopes.contains(&"demo.mod"),
    "{group_scopes:?}"
  );

  // 4. --all --format edn returns valid single Cirru EDN envelope
  let all_edn = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "--all", "DEMO_MOD_UNIQUE_TOKEN", "--summary", "--format", "edn"],
  );
  let all_edn_stdout = String::from_utf8_lossy(&all_edn.stdout);
  assert!(all_edn.status.success(), "docs search --all --format edn failed:\n{all_edn_stdout}");
  let edn_val = cirru_edn::parse(all_edn_stdout.trim()).expect("docs search edn should parse");
  let cirru_edn::Edn::Map(root) = edn_val else {
    panic!("docs search EDN envelope should be a map");
  };
  assert_eq!(root.get(&cirru_edn::Edn::tag("command")), Some(&cirru_edn::Edn::str("docs.search")));
  let Some(cirru_edn::Edn::Map(data)) = root.get(&cirru_edn::Edn::tag("data")) else {
    panic!("docs search EDN data should be a map");
  };
  assert_eq!(data.get(&cirru_edn::Edn::tag("all-scopes")), Some(&cirru_edn::Edn::Bool(true)));
  assert_eq!(data.get(&cirru_edn::Edn::tag("total-matches")), Some(&cirru_edn::Edn::Number(1.0)));

  // 5. Conflicting --all and --module returns non-zero
  let conflict_out = run_calcit_offline(
    work_dir.path(),
    empty_home.path(),
    empty_modules.path(),
    &["docs", "search", "--all", "--module", "demo.mod", "Typed Core"],
  );
  assert!(!conflict_out.status.success(), "--all with --module must fail");
}
