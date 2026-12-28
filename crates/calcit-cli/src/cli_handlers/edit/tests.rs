use semver::Version;

fn parse_semver_value(v: &str) -> Result<Version, String> {
  if v.starts_with('|') {
    return Err(format!(
      "Invalid version '{v}': do not include the '|' Cirru string prefix; use bare semver, e.g. '0.0.17'"
    ));
  }
  Version::parse(v).map_err(|_| format!("Invalid version '{v}': expected semver format, e.g. '0.0.17'"))
}

fn bump_semver_value(current: &str, level: &str) -> Result<String, String> {
  let mut version = parse_semver_value(current)?;
  match level {
    "patch" => {
      version.patch += 1;
    }
    "minor" => {
      version.minor += 1;
      version.patch = 0;
    }
    "major" => {
      version.major += 1;
      version.minor = 0;
      version.patch = 0;
    }
    _ => {
      return Err(format!("Unknown bump level '{level}'. Valid levels: patch, minor, major"));
    }
  }
  version.pre = semver::Prerelease::EMPTY;
  version.build = semver::BuildMetadata::EMPTY;
  Ok(version.to_string())
}

/// Print usage tips based on the import rule type
use super::definition::{check_defimpl_destination, rename_definition_declaration};
use super::metadata::{
  handle_add_test, handle_meta, handle_schema, parse_examples_input, parse_schema_input, save_schema_preserving_snapshot,
};
use super::namespace::{handle_add_import, handle_imports, parse_import_rules_input};
use super::transaction::{
  TransactionOperationReport, parse_transaction_operations, run_staged_fix_transaction, run_staged_transaction_with,
  staged_fix_validation_args, staged_warning_difference,
};
use super::{collect_format_advisories, handle_format, load_snapshot, save_snapshot};
use crate::cli_args::{
  EditAddImportCommand, EditAddTestCommand, EditDefCommand, EditFormatCommand, EditImportsCommand, EditMetaCommand, EditSchemaCommand,
  SyntaxInputFormat,
};
use crate::cli_handlers::common::parse_input_to_cirru;
use crate::cli_handlers::test_support::TestProject;
use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::Edn;
use cirru_parser::Cirru;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Arc;

type TestSnapshot = TestProject;

#[test]
fn defimpl_uses_a_separate_storage_key() {
  let project = TestSnapshot::from_fixture();
  let path = project.snapshot_string();
  let mut snapshot = load_snapshot(&path).expect("load fixture");
  let validate = |snapshot: &calcit_core::snapshot::Snapshot, source: &str| {
    let code = parse_input_to_cirru(source).expect("read quoted definition");
    super::validate_definition_shape(&path, snapshot, "app.main", "PointLabelImpl", &code, false)
  };
  validate(&snapshot, "quote $ defimpl model/Point Label (.label label-point)").expect("receiver and storage key can differ");
  validate(&snapshot, "quote $ calcit.core/defimpl Point Label (.label label-point)").expect("qualified core macro");
  for source in [
    "quote $ defimpl Point",
    "quote $ defimpl :Point Label",
    "quote $ defimpl Point |Label",
  ] {
    let error = validate(&snapshot, source).expect_err("reject malformed implementation");
    assert!(error.contains("requires a receiver type symbol and a trait symbol"), "{error}");
  }
  assert!(
    validate(&snapshot, "quote $ defn Point () 1")
      .expect_err("ordinary definitions still declare their key")
      .contains("Definition name mismatch")
  );
  let core = calcit_core::load_core_snapshot().expect("load bundled core");
  let local_macro = core.files[calcit_core::calcit::CORE_NS].defs["defimpl"].clone();
  snapshot
    .files
    .get_mut("app.main")
    .expect("fixture namespace")
    .defs
    .insert("defimpl".into(), local_macro);
  assert!(
    validate(&snapshot, "quote $ defimpl Point Label (.label label-point)")
      .expect_err("a shadowing macro retains ordinary shape validation")
      .contains("Definition name mismatch")
  );
  let code = parse_input_to_cirru("quote $ defimpl Point Label (.label label-point)").expect("read shadowed macro call");
  let error = rename_definition_declaration(&path, &snapshot, "app.main", &code, "PointLabelImpl", "RenamedImpl")
    .expect_err("a shadowing macro retains declaration-name validation");
  assert!(error.contains("does not match declaration name"), "{error}");
}

// Snapshot serialization normalizes the format version, so use package as an
// observable staged mutation when testing transaction change detection.
fn fake_package_operation(stage_path: &Path, index: usize, args: &[String]) -> Result<TransactionOperationReport, String> {
  let package = args.get(2).ok_or_else(|| "fake operation needs package at index 2".to_string())?;
  let mut snapshot = load_snapshot(&stage_path.to_string_lossy())?;
  snapshot.package = package.to_string();
  save_snapshot(&snapshot, &stage_path.to_string_lossy())?;
  Ok(TransactionOperationReport {
    index,
    args: args.to_vec(),
    stdout: String::new(),
    stderr: String::new(),
  })
}

fn leaf(value: &str) -> Cirru {
  Cirru::Leaf(value.into())
}

fn list(items: Vec<Cirru>) -> Cirru {
  Cirru::List(items)
}

#[test]
fn format_advisories_cover_dynamic_debt() {
  let snapshot = load_snapshot(concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test.cirru")).expect("fixture snapshot should load");
  let advisories = collect_format_advisories("calcit.cirru", &snapshot).join("\n");

  assert!(!advisories.contains("W_LEGACY_ANY"), "advisories: {advisories}");
  assert!(advisories.contains("W_DYNAMIC_TYPE_DEBT"), "advisories: {advisories}");
  assert!(advisories.contains("weak-type debt"), "advisories: {advisories}");
  assert!(advisories.contains("analyze weak-types"), "advisories: {advisories}");
}

#[test]
fn format_advisories_report_accurate_category_breakdown() {
  let missing_schema_edn = cirru_edn::parse(
    "{} (:package |mini) (:version |0.0.1)\n  :entries $ {}\n    :default $ {} (:description |) (:init-fn 'mini/main!) (:mode :native) (:reload-fn 'mini/reload!)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n    |mini $ %{} :FileEntry\n      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)\n      :defs $ {}\n        |main! $ %{} :CodeEntry (:doc |) (:code $ quote (defn main! () 1)) (:examples $ []) (:schema nil)",
  )
  .expect("missing-schema fixture should parse");
  let missing_snapshot = calcit_core::snapshot::load_snapshot_data(&missing_schema_edn, "calcit.cirru").expect("load");
  let missing_advisory = collect_format_advisories("calcit.cirru", &missing_snapshot).join("\n");
  assert!(missing_advisory.contains("(missing-schema: 1)"), "advisory: {missing_advisory}");
  assert!(!missing_advisory.contains("unbound type-slot"), "advisory: {missing_advisory}");
  assert!(missing_advisory.contains("--only schema-dynamic "), "advisory: {missing_advisory}");

  let mixed_edn = cirru_edn::parse(
    "{} (:package |mini) (:version |0.0.1)\n  :entries $ {}\n    :default $ {} (:description |) (:init-fn 'mini/main!) (:mode :native) (:reload-fn 'mini/reload!)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n    |mini $ %{} :FileEntry\n      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)\n      :defs $ {}\n        |dyn-fn $ %{} :CodeEntry (:doc |) (:code $ quote (defn dyn-fn (x) x)) (:examples $ []) (:schema $ quote $ Fn Dynamic (-> Dynamic))\n        |slot-fn $ %{} :CodeEntry (:doc |) (:code $ quote (defn slot-fn (x) x)) (:examples $ []) (:schema $ quote $ Fn *AppState (-> *AppState))",
  )
  .expect("mixed fixture should parse");
  let mixed_snapshot = calcit_core::snapshot::load_snapshot_data(&mixed_edn, "calcit.cirru").expect("load");
  let mixed_advisory = collect_format_advisories("calcit.cirru", &mixed_snapshot).join("\n");
  assert!(
    mixed_advisory.contains("(schema-dynamic: 2, unresolved-type-slot: 2)"),
    "advisory: {mixed_advisory}"
  );
  assert!(
    mixed_advisory.contains("--only schema-dynamic,unresolved-type-slot "),
    "advisory: {mixed_advisory}"
  );
}

#[test]
fn canonical_typed_snapshot_has_no_format_advisories() {
  let original_edn = cirru_edn::parse(
      "{} (:package |mini) (:version |0.0.1)\n  :entries $ {}\n    :default $ {} (:description |) (:init-fn 'mini/main!) (:mode :native) (:reload-fn 'mini/reload!)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}",
    )
    .expect("canonical fixture should parse");
  let snapshot = calcit_core::snapshot::load_snapshot_data(&original_edn, "calcit.cirru").expect("canonical fixture should load");

  assert!(collect_format_advisories("calcit.cirru", &snapshot).is_empty());
}

#[test]
fn format_loader_rejects_retired_any_in_schema_but_allows_any_tag_data() {
  let retired = cirru_edn::parse(
      "{} (:package |mini) (:version |0.0.1)\n  :entries $ {}\n    :default $ {} (:description |) (:init-fn 'mini/main!) (:mode :native) (:reload-fn 'mini/reload!)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n    |mini $ %{} :FileEntry\n      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)\n      :defs $ {}\n        |main! $ %{} :CodeEntry (:doc |) (:code $ quote (def main! 1)) (:examples $ []) (:schema :any)",
    )
    .expect("fixture should parse");
  let err = calcit_core::snapshot::load_snapshot_data_for_format(&retired, "calcit.cirru")
    .expect_err("format loader must reject retired :any schema");
  assert!(err.contains("E_LEGACY_SYNTAX"), "err: {err}");

  let data_tag = cirru_edn::parse(
      "{} (:package |mini) (:version |0.0.1)\n  :entries $ {}\n    :default $ {} (:description |) (:init-fn 'mini/main!) (:mode :native) (:reload-fn 'mini/reload!)\n      :modules $ []\n      :type-slots $ {}\n  :files $ {}\n    |mini $ %{} :FileEntry\n      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)\n      :defs $ {}\n        |main! $ %{} :CodeEntry (:doc |) (:code $ quote (def main! $ {} (:any :dynamic))) (:examples $ []) (:schema $ quote $ Map Tag Tag)",
    )
    .expect("data tag fixture should parse");
  calcit_core::snapshot::load_snapshot_data_for_format(&data_tag, "calcit.cirru")
    .expect("ordinary :any tag in data literal stays valid");
}

#[test]
fn imports_rejects_malformed_rule_without_writing_snapshot() {
  let fixture = TestSnapshot::from_fixture();
  let original = fs::read(&fixture.path).expect("fixture should read");
  let opts = EditImportsCommand {
    namespace: "app.main".to_string(),
    file: None,
    code: Some("quote $ []\n  audit.invalid :as".to_string()),
    input_format: SyntaxInputFormat::Auto,
  };

  let error = handle_imports(&opts, &fixture.snapshot_string()).expect_err("malformed import rule should fail");

  assert!(error.contains("import rule 1"), "error: {error}");
  assert!(error.contains("exactly 3 items"), "error: {error}");
  assert_eq!(fs::read(&fixture.path).expect("fixture should remain"), original);
}

#[test]
fn imports_parse_quoted_rule_list_and_keep_json_compatibility() {
  let cirru = "quote $ []\n  respo.core :refer $ div span\n  respo-ui.core :as ui";
  let json = r#"[["respo.core",":refer",["div","span"]],["respo-ui.core",":as","ui"]]"#;
  let expected = vec![
    list(vec![leaf("respo.core"), leaf(":refer"), list(vec![leaf("div"), leaf("span")])]),
    list(vec![leaf("respo-ui.core"), leaf(":as"), leaf("ui")]),
  ];

  assert_eq!(
    parse_import_rules_input(cirru, SyntaxInputFormat::Auto).expect("quoted Cirru imports should parse"),
    expected
  );
  assert_eq!(
    parse_import_rules_input(json, SyntaxInputFormat::Auto).expect("JSON imports should remain supported"),
    expected
  );
}

#[test]
fn imports_explicit_formats_decode_one_imports_vector_node() {
  let cirru = "quote $ []\n  respo.core :refer $ div span";
  let json_ast = r#"["[]",["respo.core",":refer",["div","span"]]]"#;
  let expected = vec![list(vec![
    leaf("respo.core"),
    leaf(":refer"),
    list(vec![leaf("div"), leaf("span")]),
  ])];

  assert_eq!(
    parse_import_rules_input(cirru, SyntaxInputFormat::Cirru).expect("explicit Cirru imports should parse"),
    expected
  );
  assert_eq!(
    parse_import_rules_input(json_ast, SyntaxInputFormat::JsonAst).expect("explicit JSON AST imports should parse"),
    expected
  );
}

#[test]
fn imports_explicit_json_ast_rejects_legacy_rule_array_shape() {
  let error = parse_import_rules_input(r#"[["respo.core",":refer",["div"]]]"#, SyntaxInputFormat::JsonAst)
    .expect_err("explicit JSON AST should require the full imports vector node");

  assert!(error.contains("expected an imports vector node headed by `[]`"), "error: {error}");
}

#[test]
fn imports_quoted_list_requires_each_rule_to_be_an_expression() {
  let error = parse_import_rules_input("quote $ [] respo.core", SyntaxInputFormat::Auto).expect_err("flat quoted imports should fail");

  assert!(error.contains("rule 1"), "error: {error}");
  assert!(error.contains("must be an expression"), "error: {error}");
}

#[test]
fn add_import_rejects_malformed_rule_without_writing_snapshot() {
  let fixture = TestSnapshot::from_fixture();
  let original = fs::read(&fixture.path).expect("fixture should read");
  let opts = EditAddImportCommand {
    namespace: "app.main".to_string(),
    file: None,
    code: Some("quote (audit.invalid :as)".to_string()),
    input_format: SyntaxInputFormat::Auto,
    overwrite: false,
  };

  let error = handle_add_import(&opts, &fixture.snapshot_string()).expect_err("malformed import rule should fail");

  assert!(error.contains("import rule 1"), "error: {error}");
  assert!(error.contains("exactly 3 items"), "error: {error}");
  assert_eq!(fs::read(&fixture.path).expect("fixture should remain"), original);
}

#[test]
fn defimpl_move_stays_in_an_owner_namespace() {
  let project = TestSnapshot::from_fixture();
  let path = project.snapshot_string();
  let mut snapshot = load_snapshot(&path).expect("load fixture");
  for namespace in ["app.model", "app.traits", "app.other"] {
    let mut file = snapshot.files["app.main"].clone();
    file.ns.code = list(vec![leaf("ns"), leaf(namespace)]);
    file.defs.clear();
    snapshot.files.insert(namespace.to_owned(), file);
  }
  let code = parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label").expect("read definition");
  for target in ["app.model", "app.traits"] {
    check_defimpl_destination(&path, &snapshot, &snapshot, "app.main", target, &code).expect("allow an owner namespace");
  }
  let error = check_defimpl_destination(&path, &snapshot, &snapshot, "app.main", "app.other", &code)
    .expect_err("implementation discovery cannot find a third namespace");
  assert!(error.contains("receiver and trait are declared"), "{error}");

  let entry = |code: &Cirru| {
    let mut entry = snapshot.files["app.main"].defs.values().next().expect("fixture definition").clone();
    entry.code = code.clone();
    entry
  };
  let mut staged = snapshot.clone();
  staged
    .files
    .get_mut("app.model")
    .unwrap()
    .defs
    .insert("defimpl".to_owned(), entry(&code));
  let error = check_defimpl_destination(&path, &snapshot, &staged, "app.main", "app.model", &code)
    .expect_err("inserting the destination key shadows the core macro");
  assert!(error.contains("no longer resolve to the core defimpl"), "{error}");

  let code = parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label (.label helper)").unwrap();
  let helper = entry(&parse_input_to_cirru("quote $ defn helper (self) |label").unwrap());
  let mut original = snapshot.clone();
  original.files.get_mut("app.main").unwrap().defs.insert("helper".to_owned(), helper);
  let error = check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &code)
    .expect_err("unqualified method function would change resolution");
  assert!(error.contains("symbol 'helper' would resolve differently"), "{error}");
  let qualified = parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label (.label app.main/helper)").unwrap();
  check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &qualified)
    .expect("qualified method function keeps its resolution");

  let reference = entry(&parse_input_to_cirru("quote $ defref *label |label").unwrap());
  for namespace in ["app.main", "app.model"] {
    original
      .files
      .get_mut(namespace)
      .unwrap()
      .defs
      .insert("*label".to_owned(), reference.clone());
  }
  let deref = parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label (.label $ fn (self) , @*label)").unwrap();
  let error = check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &deref)
    .expect_err("a dereferenced symbol would bind to the destination state");
  assert!(error.contains("symbol '*label' would resolve differently"), "{error}");
  let qualified =
    parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label (.label $ fn (self) , @app.main/*label)").unwrap();
  check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &qualified)
    .expect("qualified dereference keeps its resolution");

  let ns_with_default = |namespace, module| {
    list(vec![
      leaf("ns"),
      leaf(namespace),
      list(vec![
        leaf(":require"),
        list(vec![leaf(module), leaf(":default"), leaf("formatter")]),
      ]),
    ])
  };
  original.files.get_mut("app.main").unwrap().ns.code = ns_with_default("app.main", "|module-a");
  original.files.get_mut("app.model").unwrap().ns.code = ns_with_default("app.model", "|module-b");
  let default_import =
    parse_input_to_cirru("quote $ defimpl app.model/Point app.traits/Label (.label $ fn (self) formatter self)").unwrap();
  let error = check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &default_import)
    .expect_err("a default import from another module changes the binding");
  assert!(error.contains("symbol 'formatter' would resolve differently"), "{error}");
  original.files.get_mut("app.model").unwrap().ns.code = ns_with_default("app.model", "|module-a");
  check_defimpl_destination(&path, &original, &original, "app.main", "app.model", &default_import)
    .expect("the same module's default export keeps its resolution");
}

fn rename_fixture_declaration(code: &Cirru, old_name: &str, new_name: &str) -> Result<(Cirru, bool), String> {
  let project = TestSnapshot::from_fixture();
  let path = project.snapshot_string();
  let snapshot = load_snapshot(&path).expect("load fixture");
  rename_definition_declaration(&path, &snapshot, "app.main", code, old_name, new_name)
}

#[test]
fn rename_preserves_core_defimpl_receiver_and_trait() {
  for source in [
    "quote $ defimpl model/Point Label (.label label-point)",
    "quote $ calcit.core/defimpl model/Point Label (.label label-point)",
  ] {
    let code = parse_input_to_cirru(source).expect("read quoted definition");
    let (renamed, changed) = rename_fixture_declaration(&code, "PointLabelImpl", "RenamedImpl").expect("rename storage key");
    assert_eq!(renamed, code);
    assert!(!changed);
  }
}

#[test]
fn rename_updates_definition_declaration_name() {
  let code = list(vec![leaf("defref"), leaf("*old"), list(vec![leaf("{}")])]);
  let (renamed, changed) = rename_fixture_declaration(&code, "*old", "*next").expect("rename should work");

  assert!(changed);
  assert_eq!(renamed, list(vec![leaf("defref"), leaf("*next"), list(vec![leaf("{}")])]));
}

#[test]
fn transaction_parses_json_and_cirru_argument_lists() {
  let expected = vec![
    vec![
      "edit".to_string(),
      "meta".to_string(),
      "app.main/main!".to_string(),
      "--doc".to_string(),
      "hello".to_string(),
    ],
    vec![
      "tree".to_string(),
      "delete".to_string(),
      "app.main/main!".to_string(),
      "--path".to_string(),
      "@3".to_string(),
    ],
  ];
  let json = r#"[["edit","meta","app.main/main!","--doc","hello"],["tree","delete","app.main/main!","--path","@3"]]"#;
  let cirru = "[]\n  [] |edit |meta |app.main/main! |--doc |hello\n  [] |tree |delete |app.main/main! |--path |@3";

  assert_eq!(parse_transaction_operations(json).expect("JSON transaction should parse"), expected);
  assert_eq!(
    parse_transaction_operations(cirru).expect("Cirru transaction should parse"),
    expected
  );
}

#[test]
fn transaction_cirru_embeds_quoted_code_without_string_escaping() {
  let cirru = "[]\n  []\n    , |tree\n    , |replace\n    , |app.main/main!\n    , |--path\n    , |@3.2\n    , |--code\n    quote $ println |done";
  let operations = parse_transaction_operations(cirru).expect("Cirru transaction with quoted code should parse");
  let code = operations[0].get(6).expect("formatted --code argument should exist");

  assert_eq!(
    parse_input_to_cirru(code).expect("embedded quoted code should remain valid edit input"),
    list(vec![leaf("println"), leaf("|done")])
  );
}

#[test]
fn transaction_cirru_round_trips_quoted_empty_list() {
  let cirru = "[]\n  []\n    , |tree\n    , |insert\n    , |app.main/main!\n    , |--at\n    , |after\n    , |--path\n    , |@1\n    , |--code\n    quote ()";
  let operations = parse_transaction_operations(cirru).expect("Cirru transaction with an empty quoted list should parse");
  let code = operations[0].get(8).expect("formatted --code argument should exist");

  assert_eq!(
    parse_input_to_cirru(code).expect("quoted empty list should remain valid edit input"),
    list(vec![])
  );
}

#[test]
fn transaction_rejects_unsupported_and_nested_commands() {
  let unsupported =
    parse_transaction_operations(r#"[["query","def","app.main/main!"]]"#).expect_err("read-only command should be rejected");
  assert!(unsupported.contains("Only edit, tree, and config"), "error: {unsupported}");

  let nested = parse_transaction_operations(r#"[["edit","transaction","--file","again.cirru"]]"#)
    .expect_err("nested transaction should be rejected");
  assert!(nested.contains("nested edit transaction"), "error: {nested}");

  let unsupported_edit = parse_transaction_operations(r#"[["edit","merge","--source","other.cirru"]]"#)
    .expect_err("non-transactional edit should be rejected");
  assert!(
    unsupported_edit.contains("unsupported staged mutation"),
    "error: {unsupported_edit}"
  );

  let removed_edit = parse_transaction_operations(r#"[["edit","inc","--changed","app.main/main!"]]"#)
    .expect_err("removed edit subcommand should be rejected");
  assert!(removed_edit.contains("removed in 0.53.0"), "error: {removed_edit}");

  let read_only =
    parse_transaction_operations(r#"[["tree","show","app.main/main!"]]"#).expect_err("read-only command should be rejected");
  assert!(read_only.contains("unsupported staged mutation"), "error: {read_only}");
}

#[test]
fn transaction_rejects_stale_revision_without_running_operations() {
  let fixture = TestSnapshot::from_fixture();
  let original = fs::read_to_string(&fixture.path).expect("fixture should read");
  let operations = vec![vec!["config".to_string(), "package".to_string(), "transaction-test".to_string()]];
  let mut called = false;

  let error = run_staged_transaction_with(&fixture.path, &operations, Some("md5:stale"), false, |_, _, _| {
    called = true;
    Err("must not run".to_string())
  })
  .expect_err("stale transaction should fail");

  assert!(!called);
  assert!(error.contains("revision mismatch"), "error: {error}");
  assert_eq!(fs::read_to_string(&fixture.path).expect("fixture should remain"), original);
}

#[test]
fn empty_fix_plan_still_rejects_a_stale_planning_revision() {
  let fixture = TestSnapshot::from_fixture();

  let error = run_staged_fix_transaction(&fixture.path, &[], Some("md5:stale"), true, "browser", &[], None)
    .expect_err("an empty fix plan should still be bound to its planning revision");

  assert!(error.contains("revision mismatch"), "error: {error}");
}

#[test]
fn staged_fix_validation_preserves_selected_entry_before_snapshot_path() {
  let args = staged_fix_validation_args(
    Path::new("/tmp/project/calcit.cirru.staged"),
    "browser",
    &[
      "--ns".to_owned(),
      "app.browser".to_owned(),
      "--preset".to_owned(),
      "surface-latest-v2".to_owned(),
    ],
  );

  assert_eq!(
    args,
    vec![
      "--tips-level",
      "none",
      "--entry",
      "browser",
      "/tmp/project/calcit.cirru.staged",
      "fix",
      "--ns",
      "app.browser",
      "--preset",
      "surface-latest-v2",
    ]
    .into_iter()
    .map(OsString::from)
    .collect::<Vec<_>>()
  );
}

#[test]
fn staged_warning_difference_allows_baseline_warnings_but_rejects_new_multiplicity() {
  let baseline = vec!["warning-a".to_owned(), "warning-b".to_owned()];
  assert!(staged_warning_difference(&baseline, &["warning-a".to_owned()]).is_empty());
  assert_eq!(
    staged_warning_difference(&baseline, &["warning-a".to_owned(), "warning-a".to_owned()]),
    vec!["warning-a".to_owned()]
  );
  assert_eq!(
    staged_warning_difference(&baseline, &["warning-c".to_owned()]),
    vec!["warning-c".to_owned()]
  );
}

#[test]
fn transaction_dry_run_validates_but_keeps_original_snapshot() {
  let fixture = TestSnapshot::from_fixture();
  let original = fs::read_to_string(&fixture.path).expect("fixture should read");
  let operations = vec![vec!["config".to_string(), "package".to_string(), "transaction-test".to_string()]];

  let report = run_staged_transaction_with(&fixture.path, &operations, None, true, fake_package_operation)
    .expect("dry-run transaction should validate");

  assert!(report.dry_run);
  assert!(report.changed);
  assert_ne!(report.original_revision, report.new_revision);
  assert_eq!(fs::read_to_string(&fixture.path).expect("fixture should remain"), original);
}

#[test]
fn transaction_failure_discards_prior_staged_operations() {
  let fixture = TestSnapshot::from_fixture();
  let original = fs::read_to_string(&fixture.path).expect("fixture should read");
  let operations = vec![
    vec!["config".to_string(), "package".to_string(), "transaction-test".to_string()],
    vec!["config".to_string(), "package".to_string(), "transaction-test-2".to_string()],
  ];

  let error = run_staged_transaction_with(&fixture.path, &operations, None, false, |path, index, args| {
    if index == 0 {
      fake_package_operation(path, index, args)
    } else {
      Err("simulated second operation failure".to_string())
    }
  })
  .expect_err("failed operation should abort transaction");

  assert!(error.contains("simulated second operation failure"), "error: {error}");
  assert_eq!(fs::read_to_string(&fixture.path).expect("fixture should remain"), original);
}

#[test]
fn successful_transaction_replaces_snapshot_once() {
  let fixture = TestSnapshot::from_fixture();
  let operations = vec![vec!["config".to_string(), "package".to_string(), "transaction-test".to_string()]];

  let report =
    run_staged_transaction_with(&fixture.path, &operations, None, false, fake_package_operation).expect("transaction should commit");

  assert!(!report.dry_run);
  assert!(report.changed);
  assert_eq!(
    load_snapshot(&fixture.path.to_string_lossy())
      .expect("committed snapshot should load")
      .package,
    "transaction-test"
  );
  assert!(
    !fs::read_to_string(&fixture.path)
      .expect("committed snapshot should read")
      .contains(":version")
  );
}

#[test]
fn rename_rejects_mismatched_definition_key_and_declaration() {
  let code = list(vec![leaf("defn"), leaf("actual"), list(vec![]), leaf("nil")]);
  let error = rename_fixture_declaration(&code, "stored-key", "next").expect_err("mismatch should fail");

  assert!(error.contains("does not match declaration name"), "error: {error}");
}

#[test]
fn rename_keeps_anonymous_payloads_unchanged() {
  let code = list(vec![leaf("fn"), list(vec![]), leaf("nil")]);
  let (renamed, changed) = rename_fixture_declaration(&code, "old", "next").expect("anonymous value should be movable");

  assert!(!changed);
  assert_eq!(renamed, code);
}

#[test]
fn examples_require_one_quote_per_ast_node() {
  let error = parse_examples_input("inc 1").expect_err("bare examples should fail");
  assert!(error.contains("needs its own `quote`"), "error: {error}");
}

#[test]
fn examples_preserve_quoted_expressions_and_leaves() {
  let examples = parse_examples_input("quote $ inc 1\nquote |literal").expect("examples should parse");

  assert_eq!(examples, vec![list(vec![leaf("inc"), leaf("1")]), leaf("|literal")]);
}

#[test]
fn named_tests_can_be_added_and_removed_without_indexing() {
  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();
  let add = EditAddTestCommand {
    target: "app.main/test-fn".to_owned(),
    name: "empty-call".to_owned(),
    tags: Some("unit,fast".to_owned()),
    expect_trap: None,
    file: None,
    code: Some("quote $ assert= nil (fn)".to_owned()),
    input_format: SyntaxInputFormat::Auto,
    overwrite: false,
  };
  handle_add_test(&add, &path).expect("named test should be added");
  let snapshot = load_snapshot(&path).expect("edited snapshot should load");
  let test = &snapshot.files["app.main"].defs["test-fn"].tests[0];
  assert_eq!(test.name, "empty-call");
  assert_eq!(test.tags.len(), 2);

  let duplicate = handle_add_test(&add, &path).expect_err("duplicate test name should fail");
  assert!(duplicate.contains("already exists"), "unexpected error: {duplicate}");

  let mut replacement = add.clone();
  replacement.overwrite = true;
  replacement.code = Some("quote $ assert= true true".to_owned());
  handle_add_test(&replacement, &path).expect("explicit overwrite should replace named test");
  let snapshot = load_snapshot(&path).expect("overwritten snapshot should load");
  assert_ne!(snapshot.files["app.main"].defs["test-fn"].tests[0].code, test.code);

  handle_meta(
    &EditMetaCommand {
      target: add.target,
      doc: None,
      tags: None,
      add_tags: Vec::new(),
      rm_tags: Vec::new(),
      clear_tags: false,
      examples: false,
      add_example: false,
      at: None,
      clear_examples: false,
      file: None,
      code: None,
      input_format: SyntaxInputFormat::Auto,
      rm_tests: vec![add.name],
      expect_revision: None,
      dry_run: false,
      format: "human".to_owned(),
    },
    &path,
  )
  .expect("named test should be removed");
  let snapshot = load_snapshot(&path).expect("edited snapshot should load");
  assert!(snapshot.files["app.main"].defs["test-fn"].tests.is_empty());
}

#[test]
fn schema_input_requires_quote_for_leaf_and_expression() {
  let expected = list(vec![leaf("::"), leaf(":ref"), leaf(":bool")]);

  assert_eq!(
    parse_schema_input("quote $ :: :ref :bool", SyntaxInputFormat::Auto).expect("quoted schema should parse"),
    expected
  );
  assert_eq!(
    parse_schema_input("quote :string", SyntaxInputFormat::Auto).expect("primitive schema should parse"),
    leaf(":string")
  );
  let error = parse_schema_input(":: :ref :bool", SyntaxInputFormat::Auto).expect_err("bare schema should fail");
  assert!(error.contains("Schema examples: `quote String`"), "error: {error}");
}

#[test]
fn schema_edit_preserves_explicit_dynamic_container_arguments() {
  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();
  let opts = EditSchemaCommand {
    target: "app.main/test-fn".to_owned(),
    file: None,
    code: Some("quote $ Fn (List Dynamic) (-> $ List Dynamic)".to_owned()),
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };

  handle_schema(&opts, &path).expect("explicit List<Dynamic> schema should be written");
  let snapshot = load_snapshot(&path).expect("edited snapshot should load");
  let schema = &snapshot.files["app.main"].defs["test-fn"].schema;
  let CalcitTypeAnnotation::Fn(signature) = schema.as_ref() else {
    panic!("expected Fn schema, got {schema:?}")
  };
  let explicit_list = Edn::enum_value("List", vec![Edn::Symbol(Arc::from("Dynamic"))]);
  assert_eq!(signature.arg_types[0].to_type_edn(), explicit_list);
  assert_eq!(signature.return_type.to_type_edn(), explicit_list);
}

#[test]
fn schema_edit_stores_retired_input_in_the_compact_spelling() {
  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();
  let opts = EditSchemaCommand {
    target: "app.main/test-fn".to_owned(),
    file: None,
    code: Some("quote $ :: 'Fn $ {} (:args $ [] 'Number) (:return 'Number)".to_owned()),
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };

  handle_schema(&opts, &path).expect("retired schema input is still accepted");
  let written = fs::read_to_string(&fixture.path).expect("read snapshot");
  assert!(written.contains(":schema $ quote $ Fn Number (-> Number)"), "snapshot:\n{written}");
  assert!(!written.contains(":: 'Fn"), "snapshot:\n{written}");
}

#[test]
fn schema_add_js_ffi_feature_preserves_signature_and_rejects_unstructured_schema() {
  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();
  let target = "app.main/test-fn".to_owned();
  let declared = EditSchemaCommand {
    target: target.clone(),
    file: None,
    code: Some("quote $ Fn T (-> T) (:generics T) (:features :async)".to_owned()),
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };
  handle_schema(&declared, &path).expect("generic Fn schema should be accepted");
  let before = load_snapshot(&path).expect("original schema should load");
  let original = &before.files["app.main"].defs["test-fn"];

  let feature = EditSchemaCommand {
    target: target.clone(),
    file: None,
    code: None,
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: Some("js-ffi".to_owned()),
  };
  handle_schema(&feature, &path).expect("feature should be added locally");
  let after = load_snapshot(&path).expect("updated schema should load");
  let updated = &after.files["app.main"].defs["test-fn"];
  let (CalcitTypeAnnotation::Fn(old_signature), CalcitTypeAnnotation::Fn(new_signature)) =
    (original.schema.as_ref(), updated.schema.as_ref())
  else {
    panic!("both schemas should be Fn annotations");
  };
  assert_eq!(new_signature.generics, old_signature.generics);
  assert_eq!(new_signature.arg_types, old_signature.arg_types);
  assert_eq!(new_signature.return_type, old_signature.return_type);
  assert_eq!(new_signature.where_bounds, old_signature.where_bounds);
  assert_eq!(new_signature.rest_type, old_signature.rest_type);
  assert!(new_signature.features.iter().any(|item| item.ref_str() == "async"));
  assert!(new_signature.features.iter().any(|item| item.ref_str() == "js-ffi"));
  assert_eq!(updated.code, original.code);
  assert_eq!(updated.doc, original.doc);
  assert_eq!(updated.examples, original.examples);
  assert_eq!(updated.tests, original.tests);
  assert_eq!(updated.tags, original.tags);
  assert_eq!(updated.ffi, original.ffi);

  let erased_cache = EditSchemaCommand {
    add_feature: Some("erased-cache".to_owned()),
    ..feature.clone()
  };
  handle_schema(&erased_cache, &path).expect("erased-cache feature should be added locally");
  let after_cache = load_snapshot(&path).expect("updated schema should load");
  let CalcitTypeAnnotation::Fn(cache_signature) = after_cache.files["app.main"].defs["test-fn"].schema.as_ref() else {
    panic!("schema should stay an Fn annotation");
  };
  assert!(cache_signature.features.iter().any(|item| item.ref_str() == "erased-cache"));
  assert!(cache_signature.features.iter().any(|item| item.ref_str() == "js-ffi"));
  let unsupported = EditSchemaCommand {
    add_feature: Some("host-io".to_owned()),
    ..erased_cache
  };
  assert!(
    handle_schema(&unsupported, &path)
      .unwrap_err()
      .contains("Unsupported schema feature")
  );

  let clear = EditSchemaCommand {
    target,
    clear: true,
    add_feature: None,
    ..feature.clone()
  };
  handle_schema(&clear, &path).expect("schema should clear");
  let error = handle_schema(&feature, &path).expect_err("dynamic schema must not gain a lexical capability");
  assert!(error.contains("needs a structured Fn schema"), "error: {error}");
  assert!(error.contains("`calcit edit ffi` changes export metadata"), "error: {error}");
}

#[test]
fn schema_edit_tag_value_survives_canonical_snapshot_formatting() {
  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();
  let opts = EditSchemaCommand {
    target: "app.main/test-fn".to_owned(),
    file: None,
    code: Some("quote 'Tag".to_owned()),
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };

  handle_schema(&opts, &path).expect("Tag value schema should be written");
  let snapshot = load_snapshot(&path).expect("edited snapshot should load");
  assert!(matches!(
    snapshot.files["app.main"].defs["test-fn"].schema.as_ref(),
    CalcitTypeAnnotation::Tag
  ));

  handle_format(
    &EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: false,
    },
    &path,
  )
  .expect("edit format should preserve the Tag schema");
  let formatted = load_snapshot(&path).expect("canonically formatted snapshot should reload");
  assert!(matches!(
    formatted.files["app.main"].defs["test-fn"].schema.as_ref(),
    CalcitTypeAnnotation::Tag
  ));
}

#[test]
fn schema_edit_preserves_unrelated_legacy_schema_serialization() {
  let fixture = TestSnapshot::from_fixture();
  let source = r#"#! /usr/bin/env calcit
{} (:package |demo) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/target) (:mode :native) (:reload-fn 'app.main/target)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |legacy $ %{} :CodeEntry
          :code $ quote $ defn legacy (x) x
          :schema $ quote $ Fn (JsNullish String) (-> Dynamic)
        |target $ %{} :CodeEntry
          :code $ quote $ defn target () nil
          :schema $ quote Dynamic
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.main)
"#;
  fs::write(&fixture.path, source).expect("write snapshot");
  let before = cirru_edn::parse(source.strip_prefix("#! /usr/bin/env calcit\n").expect("shebang")).expect("parse source");
  let schema = calcit_core::snapshot::parse_schema_annotation_for_write(&leaf(":string")).expect("parse schema");

  save_schema_preserving_snapshot(&fixture.snapshot_string(), "app.main", "target", Some(schema.as_ref())).expect("save target schema");

  let output = fs::read_to_string(&fixture.path).expect("read snapshot");
  assert!(output.starts_with("#! /usr/bin/env calcit\n"));
  let after = cirru_edn::parse(output.strip_prefix("#! /usr/bin/env calcit\n").expect("shebang")).expect("parse output");
  let schema_for = |snapshot: &cirru_edn::Edn, definition_name: &str| {
    let cirru_edn::Edn::Map(root) = snapshot else { panic!("root") };
    let cirru_edn::Edn::Map(files) = root.get_or_nil("files") else {
      panic!("files")
    };
    let cirru_edn::Edn::Struct(file) = files.get_or_nil("app.main") else {
      panic!("namespace")
    };
    let cirru_edn::Edn::Map(defs) = file["defs"].clone() else {
      panic!("defs")
    };
    let cirru_edn::Edn::Struct(definition) = defs.get_or_nil(definition_name) else {
      panic!("definition")
    };
    definition
      .pairs
      .iter()
      .find(|(key, _)| key.ref_str() == "schema")
      .map(|(_, value)| value.clone())
  };

  assert_eq!(schema_for(&before, "legacy"), schema_for(&after, "legacy"));
  assert_ne!(schema_for(&before, "target"), schema_for(&after, "target"));

  save_schema_preserving_snapshot(&fixture.snapshot_string(), "app.main", "target", None).expect("clear target schema");
  let cleared_text = fs::read_to_string(&fixture.path).expect("read cleared snapshot");
  let cleared = cirru_edn::parse(cleared_text.strip_prefix("#! /usr/bin/env calcit\n").expect("shebang")).expect("parse cleared");
  assert_eq!(schema_for(&before, "legacy"), schema_for(&cleared, "legacy"));
  assert_eq!(schema_for(&cleared, "target"), None);
}

#[test]
fn bumps_patch_version() {
  assert_eq!(bump_semver_value("0.0.0", "patch"), Ok("0.0.1".to_string()));
}

#[test]
fn bumps_minor_version() {
  assert_eq!(bump_semver_value("1.2.3", "minor"), Ok("1.3.0".to_string()));
}

#[test]
fn bumps_major_version() {
  assert_eq!(bump_semver_value("1.2.3", "major"), Ok("2.0.0".to_string()));
}

#[test]
fn rejects_unknown_bump_level() {
  assert_eq!(
    bump_semver_value("1.2.3", "build"),
    Err("Unknown bump level 'build'. Valid levels: patch, minor, major".to_string())
  );
}

#[test]
fn clears_prerelease_and_build_metadata_when_bumping() {
  assert_eq!(bump_semver_value("1.2.3-alpha.1+build.2", "patch"), Ok("1.2.4".to_string()));
}

#[test]
fn query_and_edit_can_open_and_migrate_legacy_nil_schema_while_strict_load_rejects_it() {
  let legacy_snapshot = r#"{} (:about |) (:package |app) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x) &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Nil)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let temp_dir = tempfile::tempdir().expect("create temp dir");
  let snapshot_path = temp_dir.path().join("calcit.cirru");
  fs::write(&snapshot_path, legacy_snapshot).expect("write legacy snapshot");
  let path_str = snapshot_path.to_string_lossy().to_string();

  // Strict snapshot load (used by --check-only / run / js / wasm / eval) must still reject Nil schema.
  let parsed_before = super::read_snapshot_edn(&path_str).expect("parse legacy EDN");
  let strict_err = calcit_core::snapshot::load_snapshot_data(&parsed_before, &path_str)
    .expect_err("strict load must reject legacy Nil schema with E_NIL_LITERAL_FORBIDDEN");
  assert!(
    strict_err.contains(calcit_core::snapshot::NIL_TYPE_FORBIDDEN_ERROR),
    "expected E_NIL_LITERAL_FORBIDDEN, got: {strict_err}"
  );

  // Source tools (query / edit / tree / cursor) must be able to open the snapshot to inspect & migrate it.
  let queried = crate::cli_handlers::query::load_main_snapshot(&path_str).expect("query loader should open legacy Nil schema snapshot");
  assert!(queried.files["app.main"].defs.contains_key("main!"));

  let edited_view = load_snapshot(&path_str).expect("edit/tree/cursor loader should open legacy Nil schema snapshot");
  assert!(edited_view.files["app.main"].defs.contains_key("main!"));

  // `edit schema` migrates the legacy Nil return type to Unit.
  let opts = EditSchemaCommand {
    target: "app.main/main!".to_owned(),
    code: Some("quote $ Fn String (-> Unit)".to_owned()),
    file: None,
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };
  handle_schema(&opts, &path_str).expect("edit schema should migrate legacy Nil schema to Unit");

  // After migration, strict snapshot load succeeds cleanly.
  let parsed_after = super::read_snapshot_edn(&path_str).expect("parse migrated EDN");
  calcit_core::snapshot::load_snapshot_data(&parsed_after, &path_str)
    .expect("strict load should succeed after migrating legacy Nil schema");
}

#[test]
fn edit_def_can_incrementally_migrate_one_of_two_legacy_nil_defs() {
  let legacy_snapshot = r#"{} (:about |) (:package |app) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/first!) (:mode :native) (:reload-fn 'app.main/first!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'first! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first! (x)
            fn-type $ Fn String (-> Nil)
            , &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Nil)
        'second! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn second! (x)
            fn-type $ Fn String (-> Nil)
            , &unit
          :examples $ []
          :schema $ quote $ Fn String (-> Nil)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;

  let temp_dir = tempfile::tempdir().expect("create temp dir");
  let snapshot_path = temp_dir.path().join("calcit.cirru");
  fs::write(&snapshot_path, legacy_snapshot).expect("write legacy snapshot");
  let path_str = snapshot_path.to_string_lossy().to_string();

  // Strict load rejects the legacy snapshot.
  let parsed_before = super::read_snapshot_edn(&path_str).expect("parse legacy EDN");
  let strict_err =
    calcit_core::snapshot::load_snapshot_data(&parsed_before, &path_str).expect_err("strict load must reject legacy Nil definitions");
  assert!(strict_err.contains(calcit_core::snapshot::NIL_TYPE_FORBIDDEN_ERROR));

  // `edit def` on `first!` must succeed and save even while `second!` still has legacy `Nil` in schema & code.
  let def_opts = EditDefCommand {
    target: "app.main/first!".to_owned(),
    code: Some("quote $ defn first! (x)\n  fn-type $ Fn String (-> Unit)\n  , &unit".to_owned()),
    file: None,
    input_format: SyntaxInputFormat::Cirru,
    overwrite: true,
    allow_unknown_head: false,
    verify: false,
  };
  super::handle_def(&def_opts, &path_str).expect("edit def must save incrementally while sibling def still has legacy Nil");

  // `edit schema` on `first!` also succeeds while `second!` still has legacy `Nil`.
  let migrate_first_schema = EditSchemaCommand {
    target: "app.main/first!".to_owned(),
    code: Some("quote $ Fn String (-> Unit)".to_owned()),
    file: None,
    input_format: SyntaxInputFormat::Auto,
    clear: false,
    add_feature: None,
  };
  handle_schema(&migrate_first_schema, &path_str).expect("edit schema must save incrementally while sibling def still has legacy Nil");

  // Strict load still rejects the partially migrated snapshot until `second!` is also fixed.
  let parsed_mid = super::read_snapshot_edn(&path_str).expect("parse partially migrated EDN");
  let strict_mid_err = calcit_core::snapshot::load_snapshot_data(&parsed_mid, &path_str)
    .expect_err("strict load must still reject remaining legacy Nil in second!");
  assert!(strict_mid_err.contains(calcit_core::snapshot::NIL_TYPE_FORBIDDEN_ERROR));
}

#[test]
fn edit_format_rewrites_hint_fn_to_fn_type_while_preserving_quoted_literals() {
  let fixture = TestSnapshot::from_fixture();
  let source = r#"{} (:package |demo) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (n)
            hint-fn $ Fn Number (-> Number)
            let
                quoted $ quote $ hint-fn $ Fn Number (-> Number)
                f $ fn (k)
                  hint-fn Async
                  , k
              + n $ f 1
          :examples $ []
            quote $ main! 2
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  fs::write(&fixture.path, source).expect("write fixture");
  let path = fixture.path.to_string_lossy().to_string();

  handle_format(
    &EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: false,
    },
    &path,
  )
  .expect("edit format should rewrite hint-fn to fn-type");

  let formatted_text = fs::read_to_string(&fixture.path).expect("read formatted snapshot");
  assert!(formatted_text.contains("fn-type $ Fn Number $ -> Number"), "{formatted_text}");
  assert!(formatted_text.contains("fn-type Async"), "{formatted_text}");
  assert!(
    formatted_text.contains("quoted $ quote $ hint-fn"),
    "quoted symbol data should stay untouched:\n{formatted_text}"
  );

  let reloaded = load_snapshot(&path).expect("formatted snapshot reloads cleanly");
  let main_entry = &reloaded.files["app.main"].defs["main!"];
  assert_eq!(main_entry.code.to_string().matches("fn-type").count(), 2);
}

#[test]
fn edit_format_parses_update_calcit_version_flag() {
  use crate::cli_args::{CalcitCommand, EditSubcommand, ToplevelCalcit};
  use argh::FromArgs;

  let default_cmd = ToplevelCalcit::from_args(&["calcit"], &["edit", "format"]).expect("parse default edit format");
  let Some(CalcitCommand::Edit(default_edit)) = default_cmd.subcommand else {
    panic!("expected edit subcommand");
  };
  let EditSubcommand::Format(default_format) = default_edit.subcommand else {
    panic!("expected edit format subcommand");
  };
  assert!(!default_format.update_calcit_version);

  let update_cmd = ToplevelCalcit::from_args(&["calcit"], &["edit", "format", "--update-calcit-version"])
    .expect("parse edit format --update-calcit-version");
  let Some(CalcitCommand::Edit(update_edit)) = update_cmd.subcommand else {
    panic!("expected edit subcommand");
  };
  let EditSubcommand::Format(update_format) = update_edit.subcommand else {
    panic!("expected edit format subcommand");
  };
  assert!(update_format.update_calcit_version);
}

#[test]
fn edit_format_without_update_flag_refuses_calcit_version_mismatch() {
  use crate::cli_args::{EditCommand, EditSubcommand};

  let fixture = TestSnapshot::from_fixture();
  let snapshot_source = r#"{} (:package |demo) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (n)
            hint-fn $ Fn Number (-> Number)
            , n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let deps_source = "{} (:version |0.1.0) (:calcit-version |0.1.0)\n  :dependencies $ {}\n    |calcit-lang/respo.calcit |0.16.32\n";
  let deps_path = fixture.directory.join("deps.cirru");
  fs::write(&fixture.path, snapshot_source).expect("write fixture snapshot");
  fs::write(&deps_path, deps_source).expect("write deps.cirru");
  let path = fixture.snapshot_string();

  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: false,
    }),
  };
  let error = super::handle_edit_command(&cmd, &path).expect_err("format without flag must refuse mismatch");
  assert!(error.contains("Snapshot mutation blocked"), "error: {error}");
  assert!(error.contains("pins Calcit 0.1.0"), "error: {error}");
  assert_eq!(fs::read_to_string(&deps_path).expect("read deps"), deps_source);
  assert_eq!(fs::read_to_string(&fixture.path).expect("read snapshot"), snapshot_source);
}

#[test]
fn edit_format_with_update_flag_bumps_older_calcit_version_and_formats_snapshot() {
  use crate::cli_args::{CALCIT_VERSION, EditCommand, EditSubcommand};

  let fixture = TestSnapshot::from_fixture();
  let snapshot_source = r#"{} (:package |demo) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (n)
            hint-fn $ Fn Number (-> Number)
            , n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let deps_source =
    "{} (:version |0.1.0) (:calcit-version |0.66.0-rc.1)\n  :dependencies $ {}\n    |calcit-lang/respo.calcit |0.16.32\n";
  let deps_path = fixture.directory.join("deps.cirru");
  fs::write(&fixture.path, snapshot_source).expect("write fixture snapshot");
  fs::write(&deps_path, deps_source).expect("write deps.cirru");
  let path = fixture.snapshot_string();

  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: true,
    }),
  };
  super::handle_edit_command(&cmd, &path).expect("format with --update-calcit-version should succeed");

  let expected_deps = format!(
    "{{}} (:version |0.1.0) (:calcit-version |{CALCIT_VERSION})\n  :dependencies $ {{}}\n    |calcit-lang/respo.calcit |0.16.32\n"
  );
  assert_eq!(fs::read_to_string(&deps_path).expect("read updated deps"), expected_deps);

  let formatted_snapshot = fs::read_to_string(&fixture.path).expect("read formatted snapshot");
  assert!(
    formatted_snapshot.contains("fn-type $ Fn Number $ -> Number"),
    "{formatted_snapshot}"
  );
  assert!(!formatted_snapshot.contains("hint-fn"), "{formatted_snapshot}");
}

#[test]
fn edit_format_with_update_flag_refuses_newer_calcit_version_downgrade() {
  use crate::cli_args::{EditCommand, EditSubcommand};

  let fixture = TestSnapshot::from_fixture();
  let snapshot_source = r#"{} (:package |demo) (:version |0.0.1)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (n)
            hint-fn $ Fn Number (-> Number)
            , n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
  let deps_source = "{} (:version |0.1.0) (:calcit-version |99.0.0-alpha.1)\n";
  let deps_path = fixture.directory.join("deps.cirru");
  fs::write(&fixture.path, snapshot_source).expect("write fixture snapshot");
  fs::write(&deps_path, deps_source).expect("write deps.cirru");
  let path = fixture.snapshot_string();

  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: true,
    }),
  };
  let error = super::handle_edit_command(&cmd, &path).expect_err("format must refuse downgrading newer deps.cirru");
  assert!(error.contains("Snapshot mutation blocked"), "error: {error}");
  assert!(error.contains("99.0.0-alpha.1"), "error: {error}");
  assert!(error.contains("refuses to downgrade"), "error: {error}");
  assert_eq!(fs::read_to_string(&deps_path).expect("read deps"), deps_source);
  assert_eq!(fs::read_to_string(&fixture.path).expect("read snapshot"), snapshot_source);
}

#[test]
fn edit_format_with_update_flag_accepts_matching_or_absent_deps_and_keeps_deps_untouched_on_snapshot_error() {
  use crate::cli_args::{CALCIT_VERSION, EditCommand, EditSubcommand};

  let matching_deps = format!("{{}} (:calcit-version |{CALCIT_VERSION})\n");
  let semver_range_deps = format!("{{}} (:calcit-version |>={CALCIT_VERSION})\n");
  for deps in [
    Some(matching_deps.as_str()),
    Some(semver_range_deps.as_str()),
    Some("{} (:dependencies $ {})\n"),
    None,
  ] {
    let fixture = TestSnapshot::from_fixture();
    let deps_path = fixture.directory.join("deps.cirru");
    if let Some(content) = deps {
      fs::write(&deps_path, content).expect("write deps.cirru");
    }
    let path = fixture.snapshot_string();
    let cmd = EditCommand {
      subcommand: EditSubcommand::Format(EditFormatCommand {
        drop_legacy_entry_fields: vec![],
        update_calcit_version: true,
      }),
    };
    super::handle_edit_command(&cmd, &path).expect("format with matching or absent deps should succeed");
    if let Some(content) = deps {
      assert_eq!(fs::read_to_string(&deps_path).expect("read deps"), content);
    } else {
      assert!(!deps_path.exists());
    }
  }

  let broken = TestSnapshot::from_fixture();
  let deps_path = broken.directory.join("deps.cirru");
  let older_deps = "{} (:calcit-version |0.1.0)\n";
  fs::write(&deps_path, older_deps).expect("write older deps.cirru");
  fs::write(&broken.path, "{} (:package |broken").expect("write malformed snapshot");
  let path = broken.snapshot_string();
  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: true,
    }),
  };
  let error = super::handle_edit_command(&cmd, &path).expect_err("malformed snapshot should fail");
  assert!(error.contains("Failed to parse EDN"), "error: {error}");
  assert_eq!(fs::read_to_string(&deps_path).expect("deps must stay untouched"), older_deps);
}

#[test]
fn deps_calcit_version_replacement_preserves_quotes_and_multiline_layout() {
  let content = "{} (:version |0.1.0)\n  :calcit-version \"|0.65.0\"\n  :dependencies $ {} (|org/pkg |0.65.0)\n";
  let parsed = cirru_edn::parse(content).expect("parse deps");
  let deps = parsed.view_map().expect("view map");
  let updated = super::update_deps_calcit_version_content(content, &deps, "0.65.0", "0.67.0").expect("update deps content");
  assert_eq!(
    updated,
    "{} (:version |0.1.0)\n  :calcit-version \"|0.67.0\"\n  :dependencies $ {} (|org/pkg |0.65.0)\n"
  );
}

#[test]
fn edit_format_compacts_empty_metadata_and_canonicalizes_opaque_defimpl_keys() {
  use crate::cli_args::{EditCommand, EditSubcommand};

  let fixture = TestSnapshot::from_fixture();
  let source = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        '%A $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box Show (.show $ fn (self) |ok)
          :examples $ []
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 1
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  fs::write(&fixture.path, source).expect("write fixture snapshot");
  let path = fixture.snapshot_string();

  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: false,
    }),
  };
  super::handle_edit_command(&cmd, &path).expect("first edit format succeeds");
  let formatted_once = fs::read_to_string(&fixture.path).expect("read formatted snapshot");
  assert!(!formatted_once.contains(":doc |)"), "{formatted_once}");
  assert!(!formatted_once.contains(":examples $ []"), "{formatted_once}");
  assert!(!formatted_once.contains(":description |"), "{formatted_once}");
  assert!(!formatted_once.contains(":type-slots $ {}"), "{formatted_once}");
  assert!(!formatted_once.contains(":feature-policy $ {}"), "{formatted_once}");
  assert!(formatted_once.contains(":mode :native"), "{formatted_once}");
  assert!(formatted_once.contains("'Box:Show"), "{formatted_once}");
  assert!(!formatted_once.contains("'%A"), "{formatted_once}");

  // Running `edit format` a second time must be a no-op.
  super::handle_edit_command(&cmd, &path).expect("second edit format succeeds");
  let formatted_twice = fs::read_to_string(&fixture.path).expect("read formatted snapshot again");
  assert_eq!(formatted_once, formatted_twice, "edit format must be idempotent");
}

#[test]
fn edit_format_omits_derivable_mode_and_prunes_deps_covered_modules() {
  use crate::cli_args::{EditCommand, EditSubcommand};

  let fixture = TestSnapshot::from_fixture();
  let project_dir = fixture.path.parent().expect("fixture parent dir");
  let deps_path = project_dir.join("deps.cirru");
  fs::write(
    &deps_path,
    "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/memof |0.0.72) (|Respo/respo.calcit |0.1.0)\n  :dev-dependencies $ {} (|calcit-lang/lilac |0.5.0)\n",
  )
  .expect("write deps.cirru");

  let source = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser)
      :modules $ [] |./local.cirru |memof/calcit.cirru |memof/sub.cirru |respo.calcit/ |lilac/ |other-ext/
    :override $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :browser)
      :modules $ [] |memof/
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () 1
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.main
"#;
  fs::write(&fixture.path, source).expect("write fixture snapshot");
  let path = fixture.snapshot_string();

  let cmd = EditCommand {
    subcommand: EditSubcommand::Format(EditFormatCommand {
      drop_legacy_entry_fields: vec![],
      update_calcit_version: false,
    }),
  };
  super::handle_edit_command(&cmd, &path).expect("first edit format succeeds");
  let formatted_once = fs::read_to_string(&fixture.path).expect("read formatted snapshot");
  assert!(
    !formatted_once.contains(":mode :js"),
    "default entry :mode :js derivable from :target :browser should be omitted:\n{formatted_once}"
  );
  assert!(
    formatted_once.contains(":mode :native"),
    "override entry :mode :native differing from :target :browser should be preserved:\n{formatted_once}"
  );

  let reloaded = load_snapshot(&path).expect("reload formatted snapshot");
  assert_eq!(reloaded.entries["default"].mode, calcit_core::snapshot::SnapshotRunMode::Js);
  assert_eq!(
    reloaded.entries["default"].target,
    Some(calcit_core::snapshot::SnapshotTarget::Browser)
  );
  assert_eq!(
    reloaded.entries["default"].modules,
    vec![
      "./local.cirru".to_owned(),
      "memof/sub.cirru".to_owned(),
      "lilac/".to_owned(),
      "other-ext/".to_owned(),
    ]
  );
  assert_eq!(reloaded.entries["override"].mode, calcit_core::snapshot::SnapshotRunMode::Native);
  assert!(
    reloaded.entries["override"].modules.is_empty(),
    "redundant memof/ should be pruned from :override too"
  );

  // Idempotent on second run.
  super::handle_edit_command(&cmd, &path).expect("second edit format succeeds");
  let formatted_twice = fs::read_to_string(&fixture.path).expect("read formatted snapshot again");
  assert_eq!(formatted_once, formatted_twice, "edit format must be idempotent");
}

#[test]
fn edit_def_canonicalizes_opaque_defimpl_keys_and_preserves_semantic_keys() {
  use crate::cli_args::{EditCommand, EditDefCommand, EditSubcommand, SyntaxInputFormat};

  let fixture = TestSnapshot::from_fixture();
  let path = fixture.snapshot_string();

  // Creating with an opaque key `%new-impl` stores under `Point:Label`.
  let create_opaque = EditCommand {
    subcommand: EditSubcommand::Def(EditDefCommand {
      target: "app.main/%new-impl".to_owned(),
      code: Some("quote $ defimpl Point Label (.label $ fn (self) |p)".to_owned()),
      file: None,
      input_format: SyntaxInputFormat::Cirru,
      overwrite: false,
      allow_unknown_head: false,
      verify: false,
    }),
  };
  super::handle_edit_command(&create_opaque, &path).expect("create defimpl with opaque key");
  let snapshot = load_snapshot(&path).expect("reload snapshot");
  assert!(snapshot.files["app.main"].defs.contains_key("Point:Label"));
  assert!(!snapshot.files["app.main"].defs.contains_key("%new-impl"));

  // Creating with a non-opaque semantic key preserves that key.
  let create_semantic = EditCommand {
    subcommand: EditSubcommand::Def(EditDefCommand {
      target: "app.main/PointShowImpl".to_owned(),
      code: Some("quote $ defimpl Point Show (.show $ fn (self) |s)".to_owned()),
      file: None,
      input_format: SyntaxInputFormat::Cirru,
      overwrite: false,
      allow_unknown_head: false,
      verify: false,
    }),
  };
  super::handle_edit_command(&create_semantic, &path).expect("create defimpl with semantic key");
  let snapshot = load_snapshot(&path).expect("reload snapshot");
  assert!(snapshot.files["app.main"].defs.contains_key("PointShowImpl"));

  // Overwriting an existing legacy opaque key migrates it to `Box:Show` and preserves `:doc`.
  let mut legacy = snapshot;
  let mut legacy_entry = calcit_core::snapshot::CodeEntry::from_code(
    parse_input_to_cirru("quote $ defimpl Box Show (.show $ fn (self) |old)").expect("parse legacy defimpl"),
  );
  legacy_entry.doc = "preserve me".to_owned();
  legacy
    .files
    .get_mut("app.main")
    .expect("app.main")
    .defs
    .insert("%legacy-impl".to_owned(), legacy_entry);
  super::save_snapshot(&legacy, &path).expect("save legacy snapshot");

  let overwrite_opaque = EditCommand {
    subcommand: EditSubcommand::Def(EditDefCommand {
      target: "app.main/%legacy-impl".to_owned(),
      code: Some("quote $ defimpl Box Show (.show $ fn (self) |new)".to_owned()),
      file: None,
      input_format: SyntaxInputFormat::Cirru,
      overwrite: true,
      allow_unknown_head: false,
      verify: false,
    }),
  };
  super::handle_edit_command(&overwrite_opaque, &path).expect("overwrite opaque defimpl key");
  let migrated = load_snapshot(&path).expect("reload migrated snapshot");
  assert!(!migrated.files["app.main"].defs.contains_key("%legacy-impl"));
  let migrated_entry = migrated.files["app.main"].defs.get("Box:Show").expect("migrated to Box:Show");
  assert_eq!(migrated_entry.doc, "preserve me");
}

#[test]
fn edit_def_verify_rejects_type_error_without_writing_disk_and_accepts_valid_def() {
  use crate::cli_args::{EditCommand, EditDefCommand, EditSubcommand, SyntaxInputFormat};
  use crate::cli_handlers::test_support::on_program_test_lock_and_stack;

  on_program_test_lock_and_stack(|| {
    let fixture = TestSnapshot::minimal();
    let path = fixture.snapshot_string();
    let disk_before = std::fs::read_to_string(&path).expect("read snapshot before failed verify");

    let broken = EditCommand {
      subcommand: EditSubcommand::Def(EditDefCommand {
        target: "app.main/broken-sum".to_owned(),
        code: Some("quote $ defn broken-sum ()\n  fn-type $ Fn (-> Number)\n  + 1 |bad".to_owned()),
        file: None,
        input_format: SyntaxInputFormat::Cirru,
        overwrite: false,
        allow_unknown_head: false,
        verify: true,
      }),
    };
    let err = super::handle_edit_command(&broken, &path).expect_err("type-broken edit def must fail --verify");
    assert!(err.contains("E_APPLY_VERIFY_FAILED"), "error: {err}");
    assert!(err.contains("was not modified"), "error: {err}");
    assert_eq!(
      std::fs::read_to_string(&path).expect("read snapshot after failed verify"),
      disk_before,
      "disk snapshot must remain unchanged after failed --verify"
    );

    let valid = EditCommand {
      subcommand: EditSubcommand::Def(EditDefCommand {
        target: "app.main/good-sum".to_owned(),
        code: Some("quote $ defn good-sum ()\n  fn-type $ Fn (-> Number)\n  + 1 2".to_owned()),
        file: None,
        input_format: SyntaxInputFormat::Cirru,
        overwrite: false,
        allow_unknown_head: false,
        verify: true,
      }),
    };
    super::handle_edit_command(&valid, &path).expect("valid edit def --verify must succeed");
    let reloaded = load_snapshot(&path).expect("reload snapshot");
    assert!(reloaded.files["app.main"].defs.contains_key("good-sum"));
    assert!(!reloaded.files["app.main"].defs.contains_key("broken-sum"));
  });
}
