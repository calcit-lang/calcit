//! Unit tests for `calcit query` handlers.

use super::context::*;
use super::inspect::*;
use super::refs::*;
use super::schema::*;
use super::search::*;
use super::type_query::*;
use super::usages::*;
use super::*;
use crate::cli_args::*;
use crate::cli_handlers::cursor::CursorLastQuery;
use crate::cli_handlers::structured_output::format_json_value_as_edn;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, DYNAMIC_TYPE};
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::data::edn::format_edn_display;
use calcit_core::load_core_snapshot;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use std::cell::RefCell;
use std::sync::Arc;

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod type_query_tests {
  use super::*;
  use crate::cli_handlers::test_support::TestProject;

  #[test]
  fn untyped_signatures_keep_parameters_but_not_values() {
    let signature = |source: &str| {
      let code = cirru_parser::parse(source).expect("parse").remove(0);
      definition_signature(&snapshot::CodeEntry::from_code(code))
    };
    assert_eq!(signature("defn helper (x y) (+ x y)"), "(untyped) defn helper $ x y");
    assert_eq!(signature("defcomp comp-item (item) (div)"), "(untyped) defcomp comp-item $ item");
    assert_eq!(signature("defref *store ({} (:count 0))"), "(untyped) defref *store");
    assert_eq!(signature("def config ([] 1 2)"), "(untyped) def config");
  }

  #[test]
  fn runtime_call_arity_uses_core_proc_values_not_schema_or_spelling_guesses() {
    let snapshot = load_core_snapshot().expect("core snapshot");
    let core = &snapshot.files["calcit.core"];
    for (name, min, max) in [("read-dir", 1, 2), ("read-file", 1, 1), ("trim", 1, 2), ("range", 1, 3)] {
      let entry = &core.defs[name];
      let arity = core_runtime_call_arity("calcit.core", name, entry).expect("registered runtime Proc");
      assert_eq!(arity, RuntimeCallArity { min, max: Some(max) });
      assert_eq!(serde_json::to_value(arity).unwrap(), serde_json::json!({ "min": min, "max": max }));
      assert!(
        format_json_value_as_edn(&serde_json::to_value(arity).unwrap())
          .unwrap()
          .contains(":min")
      );
      assert!(core_runtime_call_arity("app.main", name, entry).is_none());
    }
    assert!(core_runtime_call_arity("calcit.core", "to-string", &core.defs["to-string"]).is_none());
    let mut renamed = core.defs["read-dir"].clone();
    renamed.schema = DYNAMIC_TYPE.clone();
    assert_eq!(
      core_runtime_call_arity("calcit.core", "unrelated-name", &renamed),
      Some(RuntimeCallArity { min: 1, max: Some(2) })
    );
    renamed.code = Cirru::Leaf("&runtime-implementation".into());
    renamed.tags.clear();
    assert!(core_runtime_call_arity("calcit.core", "read-dir", &renamed).is_none());
    renamed.code = Cirru::List(vec![Cirru::Leaf("&read-dir".into())]);
    assert!(
      core_runtime_call_arity("calcit.core", "read-dir", &renamed).is_none(),
      "a call expression is not a Proc value"
    );
    assert_eq!(render_runtime_call_arity(RuntimeCallArity { min: 1, max: Some(2) }), "1..=2");
    assert_eq!(render_runtime_call_arity(RuntimeCallArity { min: 1, max: None }), "1..");
  }

  #[test]
  fn definition_ffi_json_is_complete_and_round_trips() {
    use cirru_edn::{Edn, EdnMapView};
    let mut names = EdnMapView::default();
    for index in 0..300 {
      names.insert(Edn::tag(format!("member-{index}")), Edn::str(format!("宿主\\\"\n{index}")));
    }
    let mut ffi = EdnMapView::default();
    ffi.insert(Edn::tag("names"), names.into());
    let ffi: Edn = ffi.into();
    let mut entry = snapshot::CodeEntry::from_code(vec!["def", "example", "nil"].into());
    entry.ffi = Some(ffi.clone());
    let legacy = code_entry_to_json(&entry).unwrap();
    let full = legacy["ffi"].as_str().unwrap();
    assert!(full.len() > 5000);
    assert_eq!(cirru_edn::parse(full).unwrap(), ffi);
    assert_ne!(format_edn_display(&ffi), full);
    let structured = serde_json::to_value(&ffi).unwrap();
    assert_eq!(structured[":names"].as_object().unwrap().len(), 300);
    assert_eq!(structured[":names"][":member-299"], "宿主\\\"\n299");
    let encoded = format_def_query_json(structured.clone(), Some(snapshot::definition_revision(&entry).unwrap())).unwrap();
    let decoded: serde_json::Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded["data"], structured);
    assert_eq!(decoded["command"], "query.def");
    entry.ffi = None;
    assert!(code_entry_to_json(&entry).unwrap()["ffi"].is_null());
  }

  #[test]
  fn code_entry_to_json_serializes_test_expect_trap() {
    let mut entry = snapshot::CodeEntry::from_code(vec!["def", "example", "nil"].into());
    entry.tests = vec![
      snapshot::TestEntry {
        name: "normal".to_owned(),
        code: vec!["assert=", "1", "1"].into(),
        tags: vec![cirru_edn::EdnTag::new("unit")].into_iter().collect(),
        expect_trap: None,
      },
      snapshot::TestEntry {
        name: "any-trap".to_owned(),
        code: vec!["raise", "|boom"].into(),
        tags: Default::default(),
        expect_trap: Some(String::new()),
      },
      snapshot::TestEntry {
        name: "specific-trap".to_owned(),
        code: vec!["raise", "|boom"].into(),
        tags: vec![cirru_edn::EdnTag::new("trap")].into_iter().collect(),
        expect_trap: Some("boom".to_owned()),
      },
    ];

    let json = code_entry_to_json(&entry).unwrap();
    let tests = json["tests"].as_array().expect("tests array");
    assert_eq!(tests.len(), 3);
    assert!(tests[0].get("expect_trap").is_none());
    assert_eq!(tests[1]["expect_trap"], serde_json::json!(true));
    assert_eq!(tests[2]["expect_trap"], serde_json::json!("boom"));
  }

  pub(super) fn on_cli_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
      .name("calcit-query-test".into())
      // Core preprocessing and context rendering are recursive; mirror the
      // CLI worker instead of relying on Rust's smaller test-thread stack.
      .stack_size(16 * 1024 * 1024)
      .spawn(f)
      .expect("query test thread should start")
      .join()
      .expect("query test thread should finish")
  }

  fn prepare_program_for_type_query_on_cli_stack(snapshot: snapshot::Snapshot) {
    on_cli_stack(move || prepare_program_for_type_query(&snapshot)).expect("static type metadata should prepare");
  }

  #[test]
  fn helper_analysis_does_not_leak_strict_compilation_cache() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = load_snapshot_for_static_analysis(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test-helper-inference.cirru"),
        None,
      )
      .expect("helper fixture");
      let strict = runner::preprocess::is_strict_types_enabled();
      let effective =
        crate::type_coverage::with_proven_helper_contracts(&snapshot, Some("app.main"), None, false).expect("helper analysis");
      assert!(matches!(
        effective.files["app.main"].defs["helper-count"].schema.as_ref(),
        CalcitTypeAnnotation::Fn(_)
      ));
      assert_eq!(runner::preprocess::is_strict_types_enabled(), strict);
      assert!(program::lookup_compiled_def("app.main", "helper-count").is_none());
      assert!(program::lookup_compiled_def(calcit_core::calcit::CORE_NS, calcit_core::calcit::BUILTIN_IMPLS_ENTRY).is_none());
    });
  }

  #[test]
  fn parses_simple_type_tag_without_treating_it_as_a_call() {
    let annotation = parse_type_annotation_query(":number").expect("number type should parse");
    assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::Number));
  }

  #[test]
  fn parses_canonical_builtin_type_symbol_without_treating_it_as_a_type_variable() {
    let annotation = parse_type_annotation_query("'String").expect("String type symbol should parse");
    assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::String));
  }

  #[test]
  fn unknown_builtin_type_suggests_canonical_symbols() {
    let annotation = parse_type_annotation_query("String").expect("bare builtin name reads like the compact syntax");
    assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::String));
    let error = parse_type_annotation_query("Banana").expect_err("unknown bare name should be rejected");
    assert_eq!(
      error,
      "Unknown builtin type `Banana`. Use a builtin type name such as `Number`, a type expression such as `List Number`, or `namespace/definition`."
    );
  }

  #[test]
  fn parses_bare_compact_type_expressions() {
    let annotation = parse_type_annotation_query("Map String (List Number)").expect("compact map type should parse");
    assert_eq!(
      format_type_query_annotation(annotation.as_ref()).expect("map should format"),
      "Map String $ List Number"
    );
    let error = parse_type_annotation_query("Fn Number").expect_err("Fn without a return clause should be rejected");
    assert!(error.contains("return clause"), "unexpected error: {error}");
    let error = parse_type_annotation_query("List Number String").expect_err("surplus type arguments should be rejected");
    assert!(error.contains("takes 1 type argument"), "unexpected error: {error}");
    let annotation = parse_type_annotation_query("calcit.core/Option Number").expect("qualified compact head should parse");
    assert_eq!(
      format_type_query_annotation(annotation.as_ref()).expect("option should format"),
      "calcit.core/Option Number"
    );
    for name in ["Optional", "'Optional", "JsNullish", "Variadic"] {
      assert!(parse_type_annotation_query(name).is_err(), "{name} needs a payload");
    }
  }

  #[test]
  fn rejects_excess_type_symbol_prefixes() {
    assert!(parse_type_annotation_query("''String").is_err());
    assert!(parse_type_annotation_query("':String").is_err());
  }

  #[test]
  fn rejects_retired_any_type_query() {
    for target in [":any", "any", "'any", "List :any"] {
      let error = parse_type_annotation_query(target).expect_err(&format!("{target} must be rejected"));
      assert!(error.contains("E_LEGACY_SYNTAX"), "{target}: {error}");
      let envelope = query_failure_envelope("query.type", target, &error);
      assert_eq!(envelope["diagnostics"][0]["code"], "E_LEGACY_SYNTAX", "{target}: {error}");
    }
    for target in ["Dynamic", ":dynamic", "'Dynamic"] {
      let annotation = parse_type_annotation_query(target).expect("Dynamic should parse");
      assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic));
    }
    let boxed = parse_type_annotation_query("Any").expect("Any should parse");
    assert!(matches!(boxed.as_ref(), CalcitTypeAnnotation::Any));
  }

  #[test]
  fn context_query_failure_preserves_legacy_type_syntax_code_on_snapshot_load() {
    let project = TestProject::from_fixture();
    fs::write(
      &project.path,
      r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ []
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (def main! 1)
          :examples $ []
          :schema :any
"#,
    )
    .expect("write fixture");
    let error = handle_context(
      project.path.to_str().expect("utf-8 fixture path"),
      &QueryContextCommand {
        target: "mini/main!".to_owned(),
        budget: 2400,
        format: "json".to_owned(),
        deps: false,
        dependency_limit: 12,
        usage_limit: 8,
        example_limit: 3,
        test_limit: 3,
        include_core: false,
      },
      None,
    )
    .expect_err("snapshot with :schema :any must fail");
    let envelope = query_failure_envelope("query.context", "mini/main!", &error);
    assert_eq!(envelope["diagnostics"][0]["code"], "E_LEGACY_SYNTAX", "{error}");
  }

  #[test]
  fn parses_compound_type_with_cirru_structure() {
    let annotation = parse_type_annotation_query(":: :list :number").expect("compound list type should parse");
    assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)));

    let annotation = parse_type_annotation_query(":: 'List 'Number").expect("canonical compound list type should parse");
    assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)));
  }

  #[test]
  fn rejects_extra_outer_parenthesis_layer() {
    let error = parse_type_annotation_query("(:: :list :number)").expect_err("extra call layer should be rejected");
    assert!(error.contains("extra outer parenthesis"));
  }

  #[test]
  fn renders_type_annotations_without_edn_top_level_wrapper() {
    assert_eq!(
      format_type_query_annotation(&CalcitTypeAnnotation::Number).expect("number should format"),
      "Number"
    );
    let list_type = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
    assert_eq!(format_type_query_annotation(&list_type).expect("list should format"), "List Number");
    assert_eq!(
      format_query_schema(&CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), Default::default()), true),
      "Ref"
    );
  }

  #[test]
  fn schema_json_is_a_versioned_machine_readable_envelope() {
    let annotation = CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Bool), Default::default());
    let output = format_schema_query_json("app.main/*enabled?", "local", &annotation, "revision-1".to_owned(), None)
      .expect("schema JSON should format");
    let value: serde_json::Value = serde_json::from_str(&output).expect("schema output should be valid JSON");

    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["command"], "query.schema");
    assert_eq!(value["data"]["id"], "app.main/*enabled?");
    assert_eq!(value["data"]["canonical_schema"], "Ref Bool");
    assert_eq!(value["data"]["tree"], serde_json::json!(["Ref", "Bool"]));

    let broad_ref = CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), Default::default());
    let output = format_schema_query_json("app.main/*cache", "local", &broad_ref, "revision-2".to_owned(), None)
      .expect("broad ref JSON should format");
    let value: serde_json::Value = serde_json::from_str(&output).expect("schema output should be valid JSON");
    assert_eq!(value["data"]["canonical_schema"], "Ref");
    assert_eq!(value["data"]["tree"], "Ref");
  }

  #[test]
  fn strict_macro_schema_queries_preserve_phase_contracts() {
    let schema = cirru_parser::parse(
      ":: 'Macro\n  {} (:required $ [] 'SyntaxList)\n    :rest 'Syntax\n    :expansion $ :: 'Expr 'Dynamic\n    :capabilities $ #{}",
    )
    .expect("strict macro schema syntax")
    .into_iter()
    .next()
    .expect("schema node");
    let annotation = snapshot::parse_schema_annotation_for_write(&schema).expect("strict macro schema");

    let displayed = format_query_schema(annotation.as_ref(), true);
    assert_eq!(displayed, "Macro SyntaxList (& Syntax)\n  -> $ Expr Dynamic");
    assert_eq!(
      context_schema(annotation.as_ref()).expect("context schema"),
      Some(displayed.trim().to_owned())
    );

    let output = format_schema_query_json(
      "app.main/with-bindings",
      "project",
      annotation.as_ref(),
      "revision-1".to_owned(),
      None,
    )
    .expect("macro schema JSON");
    let value: serde_json::Value = serde_json::from_str(&output).expect("schema output should be valid JSON");
    assert_eq!(value["data"]["tree"][0], "Macro");
  }

  #[test]
  fn examples_render_leaf_nodes_without_formatter_failure() {
    assert_eq!(format_example_node(&Cirru::Leaf("|literal".into())), "|literal");
    assert_eq!(
      format_example_node(&Cirru::List(vec![Cirru::Leaf("inc".into()), Cirru::Leaf("1".into())])),
      "inc 1"
    );
  }

  #[test]
  fn search_results_share_cursor_indices_and_can_select_one() {
    let fixture = TestProject::from_fixture();
    let snapshot_path = fixture.snapshot_string();
    let tail_path = format!("@{}.1", fixture.main_tail);

    let results = vec![(
      "app.main".to_string(),
      "main!".to_string(),
      vec![
        (vec![fixture.main_tail, 0], Cirru::leaf("do")),
        (vec![fixture.main_tail, 1], Cirru::leaf("true")),
      ],
    )];
    let saved_query = CursorLastQuery {
      command: "search".to_string(),
      pattern: "true".to_string(),
      filter: Some("app.main/main!".to_string()),
      test: None,
      exact: true,
      regex: false,
      max_depth: 0,
      start_path: None,
      entry: None,
      source: "project".to_string(),
      pattern_is_json: false,
      selected_index: 1,
      snapshot_revision: snapshot_content_revision(&snapshot_path).expect("snapshot revision should compute"),
    };
    maybe_set_cursor_from_search_results(&snapshot_path, &results, 1, saved_query.clone())
      .expect("second search result should become cursor");
    assert_eq!(
      crate::cli_handlers::cursor::resolve_cursor_path_argument(&snapshot_path, "app.main/main!", "@cursor")
        .expect("query-selected cursor should resolve"),
      tail_path.as_str()
    );

    let mut filter = None;
    let mut start_path = Some("@cursor".to_string());
    resolve_search_cursor_references(&snapshot_path, &mut filter, &mut start_path)
      .expect("cursor-scoped search should infer target and path");
    assert_eq!(filter.as_deref(), Some("app.main/main!"));
    assert_eq!(start_path.as_deref(), Some(tail_path.as_str()));

    let mut type_at = QueryCommand {
      subcommand: QuerySubcommand::TypeAt(QueryTypeAtCommand {
        target: "@cursor".to_string(),
        test: None,
        path: vec!["@cursor".to_string()],
        all_bindings: false,
        format: "json".to_string(),
      }),
    };
    resolve_query_cursor_references(&mut type_at, &snapshot_path).expect("type-at should resolve cursor target and path");
    let QuerySubcommand::TypeAt(type_at) = type_at.subcommand else {
      panic!("type-at command should remain type-at")
    };
    assert_eq!(type_at.target, "app.main/main!");
    assert_eq!(type_at.path, vec![tail_path]);

    let mut mismatched_filter = Some("app.other/demo".to_string());
    let mut cursor_start = Some("@cursor".to_string());
    let error = resolve_search_cursor_references(&snapshot_path, &mut mismatched_filter, &mut cursor_start)
      .expect_err("cursor search should reject mismatched target");
    assert!(error.contains("Cursor-scoped search targets"), "error: {error}");

    let error = maybe_set_cursor_from_search_results(&snapshot_path, &results, 2, saved_query)
      .expect_err("out-of-range search cursor index should fail");
    assert!(error.contains("returned 2 match"), "error: {error}");

    let snapshot = load_main_snapshot(&snapshot_path).expect("query cursor fixture should load");
    let options = SearchCommonOpts {
      filter: Some("app.main/main!"),
      test: None,
      loose: false,
      regex: false,
      max_depth: 0,
      entry: None,
      source: SearchSource::Project,
      detail_offset: 0,
      parent_path: false,
      format: QueryRenderFormat::Json,
      set_cursor: None,
      compact_output: false,
      summary_only: false,
    };
    let sources = snapshot_search_sources(&snapshot, SearchSource::Project, None);
    let catalog = SearchCatalog {
      snapshot: Cow::Owned(snapshot),
      sources,
    };
    let output =
      format_search_results_json("query.search", "true", false, None, &options, &catalog, &results).expect("search JSON should format");
    let value: serde_json::Value = serde_json::from_str(&output).expect("search output should be valid JSON");
    assert_eq!(value["data"]["filters"]["source"], "project");
    assert_eq!(value["data"]["definitions"][0]["source"], "project");
    assert_eq!(value["data"]["definitions"][0]["origin"]["package"], "app");
    assert_eq!(value["data"]["definitions"][0]["matches"][0]["cursor_index"], 0);
    assert_eq!(value["data"]["definitions"][0]["matches"][0]["node_kind"], "call");
    assert_eq!(value["data"]["definitions"][0]["matches"][1]["cursor_index"], 1);
    assert_eq!(value["data"]["definitions"][0]["matches"][1]["node_kind"], "leaf");
  }

  #[test]
  fn number_type_query_uses_static_dispatch_metadata() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);

    let methods = runner::preprocess::static_method_descriptors(&CalcitTypeAnnotation::Number)
      .expect("number method metadata should resolve")
      .into_iter()
      .map(|method| method.name)
      .collect::<Vec<_>>();

    assert_eq!(
      methods,
      vec![
        ".ceil",
        ".compare",
        ".display-by",
        ".empty",
        ".floor",
        ".format",
        ".fract",
        ".inc",
        ".integer?",
        ".negate",
        ".pow",
        ".rem",
        ".round",
        ".sqrt",
        ".to-radix",
        ".debug",
        ".eq?",
        ".hash",
        ".add",
        ".multiply",
        ".to-string",
      ]
    );

    let integer = runner::preprocess::static_method_contracts(&CalcitTypeAnnotation::Number)
      .expect("number method contracts should resolve")
      .into_iter()
      .find(|(method, _)| method.name == ".integer?")
      .map(|(method, contract)| context_method(method, contract))
      .expect("integer predicate should be discoverable");
    assert_eq!(integer.status, "proven");
    assert_eq!(integer.parameter_types, Some(vec![]));
    assert_eq!(integer.return_type.as_deref(), Some("bool"));
    assert_eq!(integer.definition.as_deref(), Some("calcit.core/integer?"));
    let retired = runner::preprocess::static_method_contract(&CalcitTypeAnnotation::Number, ".round?");
    assert_ne!(retired.status, "proven", "the retired `.round?` alias is no longer a Number method");
  }

  #[test]
  fn originless_struct_methods_are_not_reported_as_strict_callable() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);

    let legacy_impl = Arc::new(calcit_core::calcit::CalcitImpl {
      name: cirru_edn::EdnTag::new("LegacyBag"),
      origin: None,
      fields: Arc::new(vec![cirru_edn::EdnTag::new("custom-op")]),
      values: Arc::new(vec![calcit_core::calcit::Calcit::Proc(
        calcit_core::calcit::CalcitProc::NativeStructCount,
      )]),
      associated_types: Arc::new(vec![]),
    });
    let demo_struct = Arc::new(calcit_core::calcit::CalcitStructDef {
      name: cirru_edn::EdnTag::new("DemoStruct"),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("x")]),
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
      field_defaults: Default::default(),
      declaration_fields: None,
      definition_ref: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![legacy_impl],
    });
    let any_struct_ty = CalcitTypeAnnotation::struct_type(demo_struct);
    let contracts = runner::preprocess::static_method_contracts(&any_struct_ty).expect("struct methods should resolve");
    let status_of = |name: &str| {
      contracts
        .iter()
        .find(|(method, _)| method.name == name)
        .map(|(_, contract)| contract.clone())
        .unwrap_or_else(|| panic!("struct method {name} should be discoverable"))
    };
    // Strict dispatch through an originless legacy impl bag fails with E_UNKNOWN_METHOD (#2441).
    let custom_op = status_of(".custom-op");
    assert_eq!(custom_op.status, "open", "{custom_op:?}");
    let detail = custom_op
      .detail
      .as_deref()
      .expect("originless method should explain the strict rejection");
    assert!(detail.contains("E_UNKNOWN_METHOD"), "{detail}");
    assert!(detail.contains("LegacyBag"), "{detail}");
    assert_eq!(
      runner::preprocess::static_method_contract(&any_struct_ty, ".custom-op").status,
      "open"
    );
    // A same-named core function is only suggested when it accepts the receiver.
    assert!(!runner::preprocess::core_function_accepts_receiver("trim", &any_struct_ty));
    assert!(runner::preprocess::core_function_accepts_receiver(
      "trim",
      &CalcitTypeAnnotation::String
    ));
    // Nominal trait methods on the same receiver stay proven.
    assert_eq!(status_of(".debug").status, "proven");
  }

  #[test]
  fn tuple_method_query_matches_trait_bound_checking() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);

    // #2558: Tuple does not satisfy `Add`, so `.add` must not claim `Self = Tuple`.
    let homogeneous = parse_type_annotation_query("Tuple Number Number Number").expect("tuple should parse");
    let add = runner::preprocess::static_method_contract(&homogeneous, ".add");
    assert_eq!(add.status, "proven", "{add:?}");
    let list_number = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
    assert_eq!(add.return_type.as_deref(), Some(&list_number), "{add:?}");
    assert!(
      add
        .arg_types
        .as_ref()
        .is_some_and(|args| args.iter().all(|arg| arg.as_ref() == &list_number)),
      "{add:?}"
    );
    assert!(add.detail.as_deref().is_some_and(|detail| detail.contains("`Add`")), "{add:?}");

    let heterogeneous = parse_type_annotation_query("Tuple Number String").expect("tuple should parse");
    let add = runner::preprocess::static_method_contract(&heterogeneous, ".add");
    assert_eq!(add.status, "open", "{add:?}");

    // Traits a tuple does satisfy keep their tuple-typed view.
    assert_eq!(runner::preprocess::static_method_contract(&homogeneous, ".count").status, "proven");
  }

  #[test]
  fn predicate_method_query_distinguishes_index_key_and_value_origins() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);

    let list = parse_type_annotation_query(":: 'List 'Number").expect("typed list should parse");
    let string = CalcitTypeAnnotation::String;
    for (receiver, definition) in [
      (list.as_ref(), "calcit.core/&list:contains?"),
      (&string, "calcit.core/&str:contains?"),
    ] {
      let contract = runner::preprocess::static_method_contract(receiver, ".contains-index?");
      assert_eq!(contract.status, "proven", "{contract:?}");
      assert_eq!(contract.definition.as_deref(), Some(definition));
      assert_eq!(contract.arg_types.unwrap()[0].describe(), "number");
      assert_eq!(contract.return_type.unwrap().describe(), "bool");
    }

    let map = parse_type_annotation_query(":: 'Map 'String 'String").expect("same-type map should parse");
    for (method, definition) in [
      (".contains-key?", "calcit.core/&map:contains?"),
      (".contains-value?", "calcit.core/&map:includes?"),
    ] {
      let contract = runner::preprocess::static_method_contract(map.as_ref(), method);
      assert_eq!(contract.status, "proven", "{contract:?}");
      assert_eq!(contract.definition.as_deref(), Some(definition));
      assert_eq!(contract.arg_types.unwrap()[0].describe(), "string");
      assert_eq!(contract.return_type.unwrap().describe(), "bool");
    }
  }

  #[test]
  fn indexed_sequence_methods_expose_proven_agent_contracts() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);

    // List positional lookup is `.get`; the `.nth` alias was retired from List in 0.29.0.
    for (receiver, member, index_method) in [
      (
        parse_type_annotation_query(":: 'List 'Number").expect("typed list"),
        "number",
        ".get",
      ),
      (parse_type_annotation_query("'String").expect("string"), "string", ".nth"),
    ] {
      for method in [".first", ".last", index_method] {
        let contract = runner::preprocess::static_method_contract(receiver.as_ref(), method);
        assert_eq!(contract.status, "proven", "{method}: {contract:?}");
        let ret = contract.return_type.unwrap().describe();
        assert!(
          ret == format!("type calcit.core/Option<{member}>") || ret == format!("type Option<{member}>"),
          "unexpected return type for {method}: {ret}"
        );
        let args = contract.arg_types.expect("proven method parameters");
        assert_eq!(args.len(), usize::from(method == index_method));
        if method == index_method {
          assert_eq!(args[0].describe(), "number");
        }
      }
    }
  }

  #[test]
  fn structured_method_call_types_preserve_specialized_container_and_callback_nodes() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);
    let receiver = parse_type_annotation_query(":: 'List 'Number").expect("list type");
    let get = runner::preprocess::static_method_contract(receiver.as_ref(), ".get");
    let nodes = method_call_types(&get).expect("proven positional lookup should export nodes");
    assert_eq!(nodes.parameters, vec![serde_json::json!("'Number")]);
    assert_eq!(nodes.returns, serde_json::json!(["::", "'calcit.core/Option", "'Number"]));
    assert!(nodes.rest.is_none());

    let fold = runner::preprocess::static_method_contract(receiver.as_ref(), ".fold");
    let nodes = method_call_types(&fold).expect("proven callback should export syntax nodes");
    assert_eq!(nodes.parameters[0], serde_json::json!("'U"));
    assert_eq!(nodes.parameters[1][0], "::");
    assert_eq!(nodes.parameters[1][1], "'Fn");
    assert_eq!(nodes.returns, serde_json::json!("'U"));
    let each = runner::preprocess::static_method_contract(receiver.as_ref(), ".each");
    assert_eq!(each.status, "proven");
    assert_eq!(each.arg_types.as_ref().unwrap()[0].describe(), "fn(number) -> 'R (:features :pass)");
    assert_eq!(each.return_type.as_ref().unwrap().describe(), "unit");
    assert!(each.rest_type.is_none());
    assert!(method_call_types(&each).is_some());

    let open = runner::preprocess::static_method_contract(receiver.as_ref(), ".map-pair");
    assert_eq!(open.status, "open");
    assert!(
      method_call_types(&open).is_none(),
      "unproven calls must not fabricate syntax evidence"
    );
  }

  #[test]
  fn parse_method_queries_keep_open_results_open_and_prove_cirru_rows() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);
    let methods = runner::preprocess::static_method_contracts(&CalcitTypeAnnotation::String)
      .expect("String methods")
      .into_iter()
      .map(|(descriptor, contract)| context_method(descriptor, contract))
      .collect::<Vec<_>>();
    for retired in [".parse-json", ".parse-cirru-edn"] {
      assert!(
        !methods.iter().any(|method| method.name == retired),
        "retired open parse method {retired} should be removed from String"
      );
    }
    // Since 0.35.0 the Cirru rows are `List CirruNode` (#2556), so the result is closed.
    let rows = methods
      .iter()
      .find(|method| method.name == ".parse-cirru-list")
      .expect("parse method");
    assert_eq!(rows.status, "proven");
    assert!(
      rows.return_type.as_deref().is_some_and(|result| result.contains("CirruNode")),
      "{:?}",
      rows.return_type
    );
    assert_eq!(rows.parameter_types, Some(vec![]));
    assert!(rows.call_types.is_some(), "proven rows must export call types");
    let missing = runner::preprocess::static_method_contract(&CalcitTypeAnnotation::String, ".missing-method");
    assert_eq!(missing.status, "open");
    assert!(missing.arg_types.is_none());
    assert!(missing.return_type.is_none());
    assert!(method_call_types(&missing).is_none());
  }

  #[test]
  fn method_query_reuses_bound_collection_contracts_and_keeps_open_schemas_explicit() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot.clone());

    let list = parse_type_annotation_query(":: 'List 'Number").expect("typed list should parse");
    let list_get = runner::preprocess::static_method_contracts(list.as_ref())
      .expect("list methods should resolve")
      .into_iter()
      .find(|(method, _)| method.name == ".get")
      .map(|(method, contract)| context_method(method, contract))
      .expect("list get should exist");
    assert_eq!(list_get.status, "proven");
    assert_eq!(list_get.parameter_types, Some(vec!["number".to_owned()]));
    assert_eq!(list_get.return_type.as_deref(), Some("type calcit.core/Option<number>"));
    assert_eq!(list_get.definition.as_deref(), Some("calcit.internal/&seq-list-nth"));
    assert!(render_context_method(&list_get).contains("(number) -> type calcit.core/Option<number>"));
    let list_concat = runner::preprocess::static_method_contract(list.as_ref(), ".concat");
    assert_eq!(list_concat.status, "proven", "the first variadic argument is the method receiver");
    assert!(list_concat.arg_types.unwrap().is_empty());
    assert_eq!(list_concat.rest_type.unwrap().describe(), "list<number>");
    assert_eq!(list_concat.return_type.unwrap().describe(), "list<number>");
    assert_eq!(list_concat.definition.as_deref(), Some("calcit.core/&list:concat"));
    let list_append = runner::preprocess::static_method_contract(list.as_ref(), ".append");
    assert_eq!(
      list_append.status, "proven",
      "core definition schema should survive method dispatch: {list_append:?}"
    );
    assert_eq!(list_append.arg_types.unwrap()[0].describe(), "number");
    assert_eq!(list_append.return_type.unwrap().describe(), "list<number>");
    assert_eq!(list_append.definition.as_deref(), Some("calcit.core/append"));
    let open_list = parse_type_annotation_query(":: 'List 'Dynamic").expect("open list should parse");
    let open_append = runner::preprocess::static_method_contract(open_list.as_ref(), ".append");
    assert_eq!(open_append.status, "open", "an explicitly dynamic element still needs narrowing");
    assert_eq!(open_append.arg_types.unwrap()[0].describe(), "dynamic");
    assert_eq!(open_append.return_type.unwrap().describe(), "list");
    let open_concat = runner::preprocess::static_method_contract(open_list.as_ref(), ".concat");
    assert_eq!(open_concat.status, "open");
    assert!(open_concat.arg_types.as_ref().unwrap().is_empty());
    assert_eq!(open_concat.rest_type.as_ref().unwrap().describe(), "list");
    assert_eq!(open_concat.return_type.as_ref().unwrap().describe(), "list");
    assert!(method_call_types(&open_concat).is_none());
    let rendered_concat = context_method(
      runner::preprocess::StaticMethodDescriptor {
        name: ".concat".to_owned(),
        origin: "test".to_owned(),
      },
      open_concat,
    );
    assert!(render_context_method(&rendered_concat).contains("(...list) -> list"));
    let original_fingerprint = method_contract_fingerprint(&Some(vec![list_get.clone()])).expect("method serialization");
    let mut changed = list_get;
    changed.return_type = Some("type calcit.core/Option<string>".to_owned());
    let changed_fingerprint = method_contract_fingerprint(&Some(vec![changed])).expect("method serialization");
    assert_ne!(
      original_fingerprint, changed_fingerprint,
      "a changed callable contract must change the query revision"
    );

    let map = parse_type_annotation_query(":: 'Map 'String 'Number").expect("typed map should parse");
    let map_get = runner::preprocess::static_method_contract(map.as_ref(), ".get");
    assert_eq!(map_get.status, "proven");
    assert_eq!(map_get.arg_types.unwrap()[0].describe(), "string");
    assert_eq!(map_get.return_type.unwrap().describe(), "type calcit.core/Option<number>");

    let option = parse_type_annotation_query(":: 'Option 'Number").expect("typed Option should parse");
    let unwrap_or = runner::preprocess::static_method_contract(option.as_ref(), ".unwrap-or");
    assert_eq!(unwrap_or.status, "proven");
    assert_eq!(unwrap_or.arg_types.unwrap()[0].describe(), "number");
    assert_eq!(unwrap_or.return_type.unwrap().describe(), "number");
    assert!(unwrap_or.generics.is_empty(), "receiver-bound generic must not appear unbound");

    let open_option = parse_type_annotation_query(":: 'Option 'Dynamic").expect("open Option should parse");
    let open_unwrap_or = runner::preprocess::static_method_contract(open_option.as_ref(), ".unwrap-or");
    assert_eq!(
      open_unwrap_or.status, "open",
      "receiver-bound Dynamic must not become a precise contract"
    );
    assert_eq!(open_unwrap_or.arg_types.unwrap()[0].describe(), "dynamic");
    assert_eq!(open_unwrap_or.return_type.unwrap().describe(), "dynamic");
    let open_and_then = runner::preprocess::static_method_contract(open_option.as_ref(), ".and-then");
    assert_eq!(open_and_then.status, "open", "nested Dynamic callback input must remain open");
    let some = runner::preprocess::static_method_contract(open_option.as_ref(), ".some?");
    assert_eq!(some.status, "proven", "presence check does not expose the Dynamic payload");
    assert_eq!(some.return_type.unwrap().describe(), "bool");

    let option_map = runner::preprocess::static_method_contract(option.as_ref(), ".map");
    assert_eq!(
      option_map.status, "proven",
      "the selected implementation supplies its generic callback relation"
    );
    assert_eq!(
      option_map.arg_types.as_ref().unwrap()[0].describe(),
      "fn(number) -> 'U (:features :pass)"
    );
    assert_eq!(option_map.return_type.as_ref().unwrap().describe(), "type calcit.core/Option<'U>");
    assert_eq!(option_map.generics, vec!["U"]);
    let nodes = method_call_types(&option_map).expect("generic output should retain callable syntax evidence");
    assert_eq!(nodes.returns, serde_json::json!(["::", "'calcit.core/Option", "'U"]));
    let open_map = runner::preprocess::static_method_contract(open_option.as_ref(), ".map");
    assert_eq!(open_map.status, "open", "an open receiver payload still needs call-site proof");
    assert!(method_call_types(&open_map).is_none());

    let result = parse_type_annotation_query(":: 'Result 'Number 'String").expect("typed Result should parse");
    let result_map = runner::preprocess::static_method_contract(result.as_ref(), ".map");
    assert_eq!(
      result_map.generics,
      vec!["ResultMapOutput"],
      "specialized output variables must be discoverable"
    );
    let map_err = runner::preprocess::static_method_contract(result.as_ref(), ".map-err");
    assert_eq!(map_err.status, "proven");
    let rendered = render_context_method(&context_method(
      runner::preprocess::StaticMethodDescriptor {
        name: ".map-err".to_owned(),
        origin: "calcit.core/ResultOps".to_owned(),
      },
      map_err.clone(),
    ));
    assert!(rendered.contains("for<'F>"));
    assert_eq!(map_err.arg_types.unwrap()[0].describe(), "fn(string) -> 'F");
    assert_eq!(map_err.return_type.unwrap().describe(), "type Result<number, 'F>");
    assert_eq!(map_err.generics, vec!["F"]);

    let (fs_path, source) =
      on_cli_stack(move || resolve_type_query_target(&snapshot, "calcit.core/FsPath")).expect("core FsPath type should resolve");
    assert_eq!(source, "resolved core nominal definition");
    let read_text = on_cli_stack(move || runner::preprocess::static_method_contract(fs_path.as_ref(), ".read-text"));
    assert_eq!(read_text.status, "proven");
    assert!(read_text.arg_types.unwrap().is_empty());
    assert_eq!(read_text.return_type.unwrap().describe(), "type Result<string, string>");
    assert_eq!(read_text.definition.as_deref(), Some("calcit.core/fs-path:read-text"));
  }

  #[test]
  fn method_query_reads_source_external_object_trait_without_project_initialization() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot =
      load_snapshot(concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test-js.cirru"), None).expect("JS fixture should load");
    prepare_program_for_type_query_on_cli_stack(snapshot.clone());

    let (trait_type, source) =
      on_cli_stack(move || resolve_type_query_target(&snapshot, "test-js.main/TestDate")).expect("external trait should resolve");
    assert_eq!(source, "source trait definition");
    let method = on_cli_stack(move || runner::preprocess::static_method_contract(trait_type.as_ref(), ".now"));
    assert_eq!(method.status, "proven");
    assert!(method.arg_types.unwrap().is_empty());
    assert_eq!(method.return_type.unwrap().describe(), "number");
  }

  #[test]
  fn query_format_and_unicode_truncation_are_deterministic() {
    assert_eq!(parse_query_render_format("human"), Ok(QueryRenderFormat::Human));
    assert_eq!(parse_query_render_format("json"), Ok(QueryRenderFormat::Json));
    assert_eq!(parse_query_render_format("edn"), Ok(QueryRenderFormat::Edn));
    assert_eq!(truncate_chars("你好 Calcit", 2), ("你好…".to_owned(), true));
    assert_eq!(truncate_chars("你好", 2), ("你好".to_owned(), false));
  }

  #[test]
  fn js_ffi_query_exposes_dependency_owner_and_source_without_executing_js() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let input = concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/js-ffi-consumer.cirru");
    let snapshot = load_snapshot(input, None).expect("JS FFI consumer should load");
    let file = snapshot.files.get("app.main").expect("dependency namespace");
    let inline = file
      .defs
      .get("plus-one")
      .and_then(|entry| entry.ffi.as_ref())
      .expect("inline metadata");
    let inline_info = js_ffi_query_info(input, &snapshot, "app.main", inline).expect("inline query info");
    assert_eq!(inline_info.target.as_deref(), Some("node"));
    assert_eq!(inline_info.owner_module.as_deref(), Some("app"));
    assert_eq!(inline_info.source_kind, Some("inline"));
    assert!(render_js_ffi_info(&inline_info, Some("(x)=>x+1")).contains("```javascript\n(x)=>x+1"));

    let file_ffi = file
      .defs
      .get("base-name")
      .and_then(|entry| entry.ffi.as_ref())
      .expect("file metadata");
    let file_info = js_ffi_query_info(input, &snapshot, "app.main", file_ffi).expect("file query info");
    assert_eq!(file_info.source_kind, Some("file"));
    assert_eq!(file_info.source_file.as_deref(), Some("js-ffi-assets/base-name.js"));
    assert_eq!(file_info.modules.get("path").map(String::as_str), Some("node:path"));
    assert!(file_info.module_root.as_deref().is_some_and(|root| root.ends_with("js-ffi-module")));
  }

  fn context_test_options(target: &str) -> QueryContextCommand {
    QueryContextCommand {
      target: target.to_owned(),
      budget: 2400,
      format: "json".to_owned(),
      deps: false,
      dependency_limit: 12,
      usage_limit: 8,
      example_limit: 3,
      test_limit: 3,
      include_core: false,
    }
  }

  #[test]
  fn context_examples_render_symbol_leaf_without_failing_collection() {
    let examples = vec![
      Cirru::Leaf("ConsoleHost".into()),
      Cirru::List(vec![Cirru::Leaf("identity".into()), Cirru::Leaf("1".into())]),
    ];
    let collection = build_context_examples(&examples, 2, 1200).expect("leaf and list examples should render");
    assert_eq!(collection.total, 2);
    assert_eq!(collection.items[0].cirru, "ConsoleHost");
    assert_eq!(collection.items[0].tree, Some(serde_json::json!("ConsoleHost")));
    assert_eq!(collection.items[1].cirru, "identity 1");
  }

  #[test]
  fn special_builtin_context_preserves_examples_and_intent() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    let envelope = on_cli_stack(move || {
      let meta = lookup_special_builtin_query_meta("calcit.core", "to-js-data")
        .expect("metadata lookup should work")
        .expect("to-js-data metadata should exist");
      build_special_builtin_context(
        &snapshot,
        "calcit.core",
        "to-js-data",
        meta,
        &context_test_options("calcit.core/to-js-data"),
      )
      .expect("context should build")
    });

    assert_eq!(envelope.command, "query.context");
    assert_eq!(envelope.data.coverage, "intentional-dynamic");
    assert_eq!(envelope.data.examples.total, 3);
    assert_eq!(
      envelope.data.examples.items[2]
        .tree
        .as_ref()
        .and_then(|tree| tree.as_array())
        .map(Vec::len),
      Some(3)
    );
    assert!(
      envelope
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "I_DYNAMIC_TYPE_INTENTIONAL")
    );
  }

  #[test]
  fn namespace_source_uses_bundled_core_identity() {
    for package in ["calcit.std", "calcit-test", "app"] {
      let mut snapshot = snapshot::Snapshot {
        package: package.to_owned(),
        ..Default::default()
      };
      let namespace = format!("{package}.main");
      snapshot.files.insert(namespace.clone(), snapshot::gen_meta_ns(&namespace, "test"));
      assert_eq!(namespace_source(&snapshot, package), "project");
      assert_eq!(namespace_source(&snapshot, &format!("{package}.main")), "project");
      assert_eq!(namespace_source(&snapshot, &format!("{package}-other.main")), "dependency");
      for namespace in [
        "calcit.core",
        "calcit.internal",
        "calcit.internal.helpers",
        "calcit.test",
        "calcit.gen",
      ] {
        assert_eq!(namespace_source(&snapshot, namespace), "core");
      }
      if package != "calcit.std" {
        assert_eq!(namespace_source(&snapshot, "calcit.std.time"), "dependency");
      }
      let owner = js_ffi_owner(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test.cirru"),
        &snapshot,
        &namespace,
      )
      .expect("project JS FFI owner");
      assert_eq!(owner.module, package);
    }
  }

  #[test]
  fn regular_context_carries_snapshot_revision_and_tree_location() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    let (envelope, expected_revision) = on_cli_stack(move || {
      let entry = snapshot
        .files
        .get("calcit.core")
        .and_then(|file| file.defs.get("map"))
        .expect("core map should exist");
      let expected_revision = snapshot::definition_revision(entry).expect("revision should compute");
      let envelope = build_regular_context(&snapshot, "calcit.core", "map", entry, &context_test_options("calcit.core/map"))
        .expect("context should build");
      (envelope, expected_revision)
    });

    assert_eq!(envelope.data.id, "calcit.core/map");
    assert_eq!(envelope.data.source, "core");
    assert_eq!(envelope.data.code.root, "code");
    assert!(envelope.data.code.nodes > 0);
    assert_eq!(envelope.revision, expected_revision);
  }

  #[test]
  fn project_function_schema_argument_resolves_source_backed_struct() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot =
      load_snapshot(concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test.cirru"), None).expect("test snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot.clone());
    let schema = program::lookup_def_schema("test-struct.main", "sum-point");
    let CalcitTypeAnnotation::Fn(annotation) = schema.as_ref() else {
      panic!("sum-point should have a function schema");
    };
    let argument_type = annotation.arg_types.first().expect("sum-point argument type");
    // The schema writes the short name `Point2D` (#2683); it resolves in the
    // declaring namespace, as preprocessing does.
    let struct_def =
      calcit_core::calcit::with_type_annotation_warning_context("test-struct.main/sum-point", || argument_type.resolve_to_struct())
        .expect("source-backed Point2D should resolve");

    assert_eq!(struct_def.name.ref_str(), "Point2D");
    assert_eq!(struct_def.index_of("x"), Some(0));
    assert!(matches!(
      struct_def.field_types.first().map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::Number)
    ));
    let result_type = CalcitTypeAnnotation::TypeRef(Arc::from("test-enum.main/Result0"), Arc::new(vec![]));
    assert!(result_type.resolve_to_enum().is_some(), "source-backed Result0 should resolve");
    let person_symbol =
      code_to_calcit(&Cirru::Leaf(Arc::from("Person")), "test-struct.main", "test-struct", vec![]).expect("Person symbol should parse");
    let person_type = runner::preprocess::infer_static_type_from_expr(&person_symbol).expect("Person type should infer statically");
    assert!(
      matches!(person_type.as_ref(), CalcitTypeAnnotation::StructDef(definition)
        if definition.definition_ref.as_deref() == Some("test-struct.main/Person")),
      "definition expressions should retain definition identity rather than instance evidence: {person_type}"
    );
    let (queried_person_type, source) =
      resolve_type_query_target(&snapshot, "test-struct.main/Person").expect("type query should infer defstruct type");
    assert_eq!(source, "definition inference");
    assert!(
      matches!(queried_person_type.as_ref(), CalcitTypeAnnotation::TypeRef(name, _) if name.as_ref() == "test-struct.main/Person"),
      "query type should expose the source-backed struct type: {queried_person_type}"
    );

    let warnings = RefCell::new(vec![]);
    runner::preprocess::compile_source_def_for_snapshot("test-struct.main", "sum-point", &warnings, &CallStackList::default())
      .expect("sum-point should preprocess");
    let compiled = program::lookup_compiled_def("test-struct.main", "sum-point").expect("compiled sum-point");
    let sum_point_source = &snapshot.files["test-struct.main"].defs["sum-point"].code;
    let target = find_preprocessed_node_at_path(
      &compiled.preprocessed_code,
      sum_point_source,
      "test-struct.main",
      "sum-point",
      &[3, 1],
      true,
    )
    .expect("field access expression should retain a source path");
    let Calcit::List(field_access) = target else {
      panic!("field access should remain a call");
    };
    assert!(
      matches!(field_access.first(), Some(Calcit::Proc(calcit_core::CalcitProc::NativeStructNth))),
      "typed tag access should specialize to struct nth, got {target}"
    );
    let source = parse_query_test_expression(":x p");
    let lowering = type_at_lowering(&source, Some(target));
    assert_eq!(lowering.status, "specialized");
    assert_eq!(lowering.kind, "nominal-struct-field");
    assert_eq!(lowering.source_head.as_deref(), Some(":x"));
    assert_eq!(lowering.lowered_head.as_deref(), Some("&struct:nth"));
  }

  #[test]
  fn type_at_path_parser_accepts_semantic_code_prefixes() {
    assert_eq!(parse_type_at_path("code@3.2"), Ok(vec![3, 2]));
    assert_eq!(parse_type_at_path("@3.2"), Ok(vec![3, 2]));
    assert_eq!(parse_type_at_path("3.2"), Ok(vec![3, 2]));
  }

  #[test]
  fn context_diagnostic_always_serializes_provenance_array() {
    let diagnostic = ContextDiagnostic {
      code: "W_TYPE_AT_UNRESOLVED".to_owned(),
      phase: "type-inference",
      severity: "warning",
      message: "unresolved".to_owned(),
      path: Some("code@1".to_owned()),
      intent: None,
      provenance: vec![],
    };
    let value = serde_json::to_value(&diagnostic).expect("diagnostic should serialize");
    assert_eq!(
      value["provenance"],
      serde_json::json!([]),
      "the documented contract requires an always-present provenance array"
    );
  }

  fn parse_query_test_expression(source: &str) -> Calcit {
    let mut nodes = cirru_parser::parse(source).expect("test expression should parse");
    assert_eq!(nodes.len(), 1);
    code_to_calcit(&nodes.remove(0), "tests.type-at", "demo", vec![]).expect("test expression should convert")
  }

  #[test]
  fn type_at_lowering_distinguishes_typed_specialization_from_direct_primitives() {
    let source = parse_query_test_expression("count xs");
    let processed = Calcit::from(vec![Calcit::Proc(calcit_core::CalcitProc::NativeListCount), Calcit::Number(1.0)]);
    assert_eq!(
      type_at_lowering(&source, Some(&processed)),
      TypeAtLowering {
        status: "specialized",
        kind: "typed-polymorphic-call",
        source_head: Some("count".to_owned()),
        lowered_head: Some("&list:count".to_owned()),
        detail:
          "Static receiver type selected a collection-specific primitive or core implementation, removing generic runtime dispatch."
            .to_owned(),
      }
    );

    let direct = Calcit::from(vec![Calcit::Proc(calcit_core::CalcitProc::NativeListCount), Calcit::Number(1.0)]);
    let lowering = type_at_lowering(&direct, Some(&direct));
    assert_eq!(lowering.status, "unchanged");
    assert_eq!(lowering.kind, "core-expression");
  }

  #[test]
  fn type_at_lowering_exposes_dynamic_method_dispatch() {
    let source = parse_query_test_expression(".show value");
    let lowering = type_at_lowering(&source, Some(&source));
    assert_eq!(lowering.status, "dynamic");
    assert_eq!(lowering.kind, "dynamic-method-dispatch");
    assert_eq!(lowering.source_head.as_deref(), Some(".show"));
    assert_eq!(lowering.lowered_head.as_deref(), Some(".show"));
  }

  #[test]
  fn type_at_lowering_recognizes_postfix_method_heads() {
    let source = parse_query_test_expression("value .show");
    let lowering = type_at_lowering(&source, Some(&source));
    assert_eq!(lowering.status, "dynamic");
    assert_eq!(lowering.kind, "dynamic-method-dispatch");
    assert_eq!(lowering.source_head.as_deref(), Some(".show"));
    assert_eq!(lowering.lowered_head.as_deref(), Some(".show"));
  }

  #[test]
  fn definition_return_schema_does_not_leak_into_nested_functions() {
    let mut nodes = cirru_parser::parse("fn ()\n  fn () 1").expect("test function should parse");
    let mut entry = snapshot::CodeEntry::from_code(nodes.remove(0));
    entry.schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![],
      Arc::new(CalcitTypeAnnotation::String),
    ));

    let root_expected = expected_type_at_path(&entry, None, "tests.type-at", "demo", &[2])
      .expect("root body should inherit the definition return schema");
    assert!(matches!(root_expected.0.as_ref(), CalcitTypeAnnotation::String));
    assert!(
      expected_type_at_path(&entry, None, "tests.type-at", "demo", &[2, 2]).is_none(),
      "nested fn body must use its own context rather than the enclosing definition schema"
    );
  }

  #[test]
  fn definition_return_schema_propagates_into_if_branches() {
    let mut nodes = cirru_parser::parse("fn ()\n  if true (Option :none) (Option :none)").expect("test function should parse");
    let mut entry = snapshot::CodeEntry::from_code(nodes.remove(0));
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    entry.schema = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], option_number.clone()));

    for path in [&[2, 2][..], &[2, 3][..]] {
      let (expected, source) = expected_type_at_path(&entry, None, "tests.type-at", "demo", path)
        .expect("each if result branch should inherit the definition return schema");
      assert_eq!(expected, option_number);
      assert_eq!(source, "if branch inherited from definition return schema");
    }
  }

  #[test]
  fn type_at_does_not_borrow_global_schema_for_unresolved_shadowed_symbol() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = load_core_snapshot().expect("core snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot);
    assert!(
      !matches!(
        program::lookup_def_schema(calcit_core::calcit::CORE_NS, "count").as_ref(),
        CalcitTypeAnnotation::Dynamic
      ),
      "the regression requires a real same-named global schema"
    );
    let source = Calcit::Symbol {
      sym: Arc::from("count"),
      info: Arc::new(calcit_core::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("tests.type-at"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    };

    assert!(
      infer_type_at_target(&source, None).is_none(),
      "a core function of the same name cannot prove an unresolved local symbol"
    );
    assert!(
      infer_type_at_target(&source, Some(&source)).is_none(),
      "an unlowered symbol is still not lexical binding evidence"
    );

    let local = Calcit::Local(calcit_core::calcit::CalcitLocal {
      idx: 0,
      sym: Arc::from("count"),
      info: Arc::new(calcit_core::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("tests.type-at"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::String),
    });
    let inferred = infer_type_at_target(&source, Some(&local)).expect("resolved local should retain its lexical type");
    assert!(matches!(inferred.as_ref(), CalcitTypeAnnotation::String));
  }

  #[test]
  fn type_at_reports_expected_type_mismatches_without_rejecting_optional_values() {
    let mismatch = type_at_expected_mismatch_diagnostic(
      &CalcitTypeAnnotation::Number,
      &CalcitTypeAnnotation::String,
      "callable parameter",
      "code@3.1",
    )
    .expect("number should not satisfy string");
    assert_eq!(mismatch.code, "W_TYPE_AT_UNRESOLVED");
    assert_eq!(mismatch.path.as_deref(), Some("code@3.1"));

    assert!(
      type_at_expected_mismatch_diagnostic(
        &CalcitTypeAnnotation::Number,
        &CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number)),
        "return schema",
        "code@3",
      )
      .is_none(),
      "a concrete number satisfies optional<number>"
    );
  }

  #[test]
  fn resolves_bare_core_nominal_types_and_parameterized_expressions() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let snapshot = calcit_core::core_snapshot().expect("core snapshot should load").clone();
    prepare_program_for_type_query_on_cli_stack(snapshot.clone());

    for bare_nominal in ["Option", "Result", "FsPath", "EdnValue", "JsonValue", "JsValue"] {
      let snap = snapshot.clone();
      let (ty, source) = on_cli_stack(move || resolve_type_query_target(&snap, bare_nominal))
        .unwrap_or_else(|error| panic!("bare core type `{bare_nominal}` should resolve: {error}"));
      assert_eq!(source, "resolved core nominal definition", "{bare_nominal}");
      assert!(
        ty.resolve_to_struct().is_some() || ty.resolve_to_enum().is_some(),
        "{bare_nominal} should resolve to a struct or enum: {ty:?}"
      );
    }

    let snap = snapshot.clone();
    let (cirru_node, source) =
      on_cli_stack(move || resolve_type_query_target(&snap, "CirruNode")).expect("bare core union CirruNode should resolve");
    assert_eq!(source, "definition inference");
    assert!(cirru_node.resolve_to_union().is_some());

    let snap = snapshot.clone();
    let (mappable, source) =
      on_cli_stack(move || resolve_type_query_target(&snap, "Mappable")).expect("bare core trait Mappable should resolve");
    assert_eq!(source, "source trait definition");
    assert!(mappable.single_trait().is_some());

    let snap = snapshot.clone();
    let (opt_num, source) =
      on_cli_stack(move || resolve_type_query_target(&snap, "Option Number")).expect("Option Number should resolve");
    assert_eq!(source, "type annotation");
    assert_eq!(
      format_type_query_annotation(opt_num.as_ref()).expect("format Option Number"),
      "calcit.core/Option Number"
    );

    let snap = snapshot.clone();
    let (res_ty, _) =
      on_cli_stack(move || resolve_type_query_target(&snap, "Result String Number")).expect("Result String Number should resolve");
    assert_eq!(
      format_type_query_annotation(res_ty.as_ref()).expect("format Result String Number"),
      "calcit.core/Result String Number"
    );

    let snap = snapshot.clone();
    let (list_fs, _) =
      on_cli_stack(move || resolve_type_query_target(&snap, "List FsPath")).expect("List FsPath should resolve nested core type");
    assert_eq!(
      format_type_query_annotation(list_fs.as_ref()).expect("format List FsPath"),
      "List calcit.core/FsPath"
    );

    let snap = snapshot.clone();
    let unknown_err = on_cli_stack(move || resolve_type_query_target(&snap, "Banana")).expect_err("unknown bare name should fail");
    assert!(unknown_err.contains("Unknown type `Banana`"), "{unknown_err}");

    let unknown_param_err =
      on_cli_stack(move || resolve_type_query_target(&snapshot, "Banana Number")).expect_err("unknown parameterized head should fail");
    assert!(
      unknown_param_err.contains("Unknown type `Banana` in `Banana Number`"),
      "{unknown_param_err}"
    );
  }

  #[test]
  fn resolves_unique_project_nominal_type_and_reports_ambiguous_candidates() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    let project = TestProject::from_fixture();
    fs::write(
      &project.path,
      r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini.main/main!) (:reload-fn |mini.main/main!)
      :modules $ []
  :files $ {}
    |mini.a $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini.a)) (:examples $ []) (:schema nil)
      :defs $ {}
        |UniqueItem $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct UniqueItem (:id Number)
          :examples $ []
          :schema $ quote StructDef
        |SharedItem $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct SharedItem (:a String)
          :examples $ []
          :schema $ quote StructDef
    |mini.b $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini.b)) (:examples $ []) (:schema nil)
      :defs $ {}
        |SharedItem $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct SharedItem (:b Number)
          :examples $ []
          :schema $ quote StructDef
    |mini.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini.main)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () 0)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
"#,
    )
    .expect("write fixture");
    let snapshot = load_snapshot(project.path.to_str().expect("utf-8 path"), None).expect("snapshot should load");
    prepare_program_for_type_query_on_cli_stack(snapshot.clone());

    let snap = snapshot.clone();
    let (unique_ty, _) =
      on_cli_stack(move || resolve_type_query_target(&snap, "UniqueItem")).expect("unique project struct should resolve");
    assert_eq!(
      format_type_query_annotation(unique_ty.as_ref()).expect("format UniqueItem"),
      "mini.a/UniqueItem"
    );

    let snap = snapshot.clone();
    let ambiguous_err =
      on_cli_stack(move || resolve_type_query_target(&snap, "SharedItem")).expect_err("ambiguous project struct should fail");
    assert!(ambiguous_err.contains("Ambiguous type `SharedItem`"), "{ambiguous_err}");
    assert!(ambiguous_err.contains("`mini.a/SharedItem`"), "{ambiguous_err}");
    assert!(ambiguous_err.contains("`mini.b/SharedItem`"), "{ambiguous_err}");

    let suggestion_err =
      on_cli_stack(move || resolve_type_query_target(&snapshot, "uniqueitem")).expect_err("wrong-case bare name should fail");
    assert!(suggestion_err.contains("Did you mean:"), "{suggestion_err}");
    assert!(suggestion_err.contains("`mini.a/UniqueItem`"), "{suggestion_err}");
  }
}

#[cfg(test)]
mod usage_symbol_tests {
  use super::*;

  fn symbols_for(ns_source: &str, defines_target_name: bool, target: (&str, &str)) -> Vec<String> {
    let ns_code = cirru_parser::parse(ns_source).expect("ns form should parse").remove(0);
    target_reference_symbols("app.caller", &ns_code, defines_target_name, target.0, target.1)
      .expect("canonical require rules should resolve")
  }

  #[test]
  fn legacy_require_list_is_rejected_for_usages() {
    let ns_code = cirru_parser::parse("ns app.caller $ :require $ [] app.schema :as s")
      .expect("ns form should parse")
      .remove(0);
    let err = target_reference_symbols("app.caller", &ns_code, false, "app.schema", "decode")
      .expect_err("legacy `[]` require list must be rejected");
    assert!(err.contains(calcit_core::program::LEGACY_REQUIRE_LIST_ERROR), "{err}");
  }

  #[test]
  fn reference_symbols_follow_require_rules() {
    let target = ("app.schema", "decode");
    assert_eq!(symbols_for("ns app.caller", false, target), ["app.schema/decode"]);
    // Two aliases for one namespace, plus a refer.
    assert_eq!(
      symbols_for(
        "ns app.caller $ :require (app.schema :as s) (app.schema :as schema) (app.schema :refer $ decode)",
        false,
        target
      ),
      ["app.schema/decode", "decode", "s/decode", "schema/decode"]
    );
    // A namespace whose name only shares a prefix is a different namespace.
    assert_eq!(
      symbols_for(
        "ns app.caller $ :require (app.schema-v2 :as schema) (app.schema-v2 :refer $ decode)",
        false,
        target
      ),
      ["app.schema/decode"]
    );
    // A later rule rebinding the referred name wins: `:refer`, `:as` and `:default`.
    for rebinding in ["app.other :refer $ decode", "app.other :as decode", "|pkg :default decode"] {
      let source = format!("ns app.caller $ :require (app.schema :refer $ decode) ({rebinding})");
      assert_eq!(symbols_for(&source, false, target), ["app.schema/decode"], "{rebinding}");
    }
    // A later rule rebinding the alias drops the alias spelling.
    assert_eq!(
      symbols_for("ns app.caller $ :require (app.schema :as s) (app.other :as s)", false, target),
      ["app.schema/decode"]
    );
    // Binding the target namespace name itself to another namespace hides the qualified spelling.
    assert_eq!(
      symbols_for(
        "ns app.caller $ :require (app.other :as app.schema) (app.schema :as s)",
        false,
        target
      ),
      ["s/decode"]
    );
  }

  #[test]
  fn core_names_are_bare_unless_rebound() {
    let target = ("calcit.core", "map");
    assert_eq!(symbols_for("ns app.caller", false, target), ["calcit.core/map", "map"]);
    assert_eq!(symbols_for("ns app.caller", true, target), ["calcit.core/map"]);
    assert_eq!(
      symbols_for("ns app.caller $ :require (app.util :refer $ map)", false, target),
      ["calcit.core/map"]
    );
  }
}

#[cfg(test)]
mod examples_cirru_tests {
  use super::*;

  #[test]
  fn render_examples_cirru_round_trips_expressions_and_leaves() {
    let examples = vec![
      cirru_parser::parse("+ 1 2").expect("expr should parse").remove(0),
      Cirru::Leaf(Arc::from("CounterOps")),
      cirru_parser::parse("let ((x 1)) $ + x 2").expect("let expr should parse").remove(0),
    ];
    let rendered = render_examples_cirru("app.main/sample", &examples).expect("should format examples as Cirru");
    assert!(!rendered.contains("JSON AST"), "{rendered}");
    assert!(!rendered.contains("```"), "{rendered}");
    let reparsed = crate::cli_handlers::common::parse_quoted_cirru_nodes(&rendered).expect("rendered Cirru should reparse");
    assert_eq!(reparsed, examples);
  }

  #[test]
  fn render_examples_cirru_returns_empty_for_no_examples() {
    let rendered = render_examples_cirru("app.main/empty", &[]).expect("empty examples should succeed");
    assert!(rendered.is_empty(), "{rendered:?}");
  }

  #[test]
  fn special_js_intrinsics_share_compiler_signature() {
    for name in ["js-array", "&js-object"] {
      let meta = lookup_special_builtin_query_meta(calcit_core::calcit::CORE_NS, name)
        .expect("query meta lookup should succeed")
        .expect("intrinsic metadata should exist");
      let expected = runner::preprocess::special_js_intrinsic_signature(name).expect("compiler signature should exist");
      assert_eq!(meta.schema, expected, "{name} query schema drifted from compiler");
      let sig = meta.schema.as_function().expect("schema should be Fn");
      assert!(matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::JsObject));
    }
  }

  #[test]
  fn query_search_ns_alias_folds_into_filter_and_rejects_conflict() {
    let project = crate::cli_handlers::test_support::TestProject::from_fixture();
    let snapshot_path = project.snapshot_string();
    let mut cmd = QueryCommand {
      subcommand: QuerySubcommand::Search(crate::cli_args::QuerySearchCommand {
        pattern: "main".to_string(),
        filter: None,
        ns: Some("app.main".to_string()),
        test: None,
        exact: false,
        regex: false,
        max_depth: 0,
        start_path: None,
        entry: None,
        source: "project".to_string(),
        detail_offset: 0,
        parent_path: false,
        summary_only: true,
        format: "json".to_string(),
        set_cursor: None,
      }),
    };
    resolve_query_cursor_references(&mut cmd, &snapshot_path).expect("--ns should fold into filter");
    let QuerySubcommand::Search(ref resolved) = cmd.subcommand else {
      panic!("expected search subcommand");
    };
    assert_eq!(resolved.filter.as_deref(), Some("app.main"));
    assert_eq!(resolved.ns, None);

    let mut conflict = QueryCommand {
      subcommand: QuerySubcommand::Search(crate::cli_args::QuerySearchCommand {
        pattern: "main".to_string(),
        filter: Some("app.main".to_string()),
        ns: Some("app.other".to_string()),
        test: None,
        exact: false,
        regex: false,
        max_depth: 0,
        start_path: None,
        entry: None,
        source: "project".to_string(),
        detail_offset: 0,
        parent_path: false,
        summary_only: true,
        format: "json".to_string(),
        set_cursor: None,
      }),
    };
    let err = resolve_query_cursor_references(&mut conflict, &snapshot_path).expect_err("both --filter and --ns must fail");
    assert!(err.contains("--filter") && err.contains("--ns"), "{err}");
  }

  fn build_refs_test_snapshot() -> snapshot::Snapshot {
    let source = r#"
{} (:about "|refs test fixture") (:package |app)
  :entries $ {}
    :default $ {} (:init-fn |app.main/main!) (:reload-fn |app.main/main!) (:version |0.0.1) (:mode :native) (:modules $ [])
  :files $ {}
    |app.schema $ %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc "|User struct")
          :code $ quote $ defstruct User (:email String) (:name String) (:impls Render)
          :examples $ []
          :schema $ quote StructDef
        'Action $ %{} 'CodeEntry (:doc "|Action enum")
          :code $ quote $ defenum Action (:submit String) (:cancel)
          :examples $ []
          :schema $ quote EnumDef
        'Render $ %{} 'CodeEntry (:doc "|Render trait")
          :code $ quote $ deftrait Render
            .render $ Fn Self (-> String)
          :examples $ []
          :schema $ quote Trait
        'UserRenderImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl User Render
            .render $ fn (self)
              :email self
          :examples $ []
          :schema $ quote Impl
        'parse-item $ %{} 'CodeEntry (:doc "|Parse helper")
          :code $ quote $ defn parse-item (s)
            User :email s :name |anon
          :examples $ []
          :schema $ quote $ Fn String (-> User)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.schema
        :examples $ []
        :schema $ quote Dynamic
    |app.other $ %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc "|Homonym struct in another namespace")
          :code $ quote $ defstruct User (:email String) (:impls Render)
          :examples $ []
          :schema $ quote StructDef
        'Action $ %{} 'CodeEntry (:doc "|Homonym enum in another namespace")
          :code $ quote $ defenum Action (:submit Number)
          :examples $ []
          :schema $ quote EnumDef
        'Render $ %{} 'CodeEntry (:doc "|Homonym trait in another namespace")
          :code $ quote $ deftrait Render
            .render $ Fn Self (-> String)
          :examples $ []
          :schema $ quote Trait
        'OtherUserRenderImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl User Render
            .render $ fn (self)
              :email self
          :examples $ []
          :schema $ quote Impl
        'use-other $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-other (u a)
            let
                e $ :email u
                r $ u .render
                built $ Action :submit 42
                matched $ match a
                  (:submit n) (to-string n)
                unrelated-tag :email
                unrelated-action-tag :submit
              str e r matched unrelated-tag unrelated-action-tag
          :examples $ []
          :schema $ quote $ Fn User Action (-> String)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.other
        :examples $ []
        :schema $ quote Dynamic
    |app.main $ %{} 'FileEntry
      :defs $ {}
        'Envelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Envelope (:owner schema/User)
          :examples $ []
          :schema $ quote StructDef
        'handle-user $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle-user (u)
            let
                a $ :email u
                b $ u .:email
                updated $ assoc u :email |new@example.com
                rendered $ u .render
                parsed $ parse-item |x@example.com
              str a b (:email updated) rendered (:email parsed)
          :examples $ []
          :schema $ quote $ Fn schema/User (-> String)
        'handle-action $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle-action (act)
            let
                built $ Action :submit |ok
                tag-val :submit
                lit-res $ match tag-val
                  :submit |lit
                  _ |other
                enum-res $ match act
                  (:submit payload) payload
                  (:cancel) |cancelled
              str lit-res enum-res
          :examples $ []
          :schema $ quote $ Fn Action (-> String)
        'shadow-local $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shadow-local (parse-item)
            parse-item
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                u $ schema/User :email |a@b.c :name |Ada
                a $ Action :submit |go
              println $ handle-user u
              println $ handle-action a
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'CodeEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            app.schema :as schema
            app.schema :refer $ Action Render parse-item
        :examples $ []
        :schema $ quote Dynamic
"#;
    let data = cirru_edn::parse(source).expect("refs test snapshot EDN should parse");
    let mut snap = snapshot::load_snapshot_data_for_source_tools(&data, "refs-test.cirru").expect("refs test snapshot should load");
    let core = load_core_snapshot().expect("core snapshot should load");
    for (ns_name, file_data) in &core.files {
      snap.files.entry(ns_name.clone()).or_insert_with(|| file_data.clone());
    }
    snap
  }

  fn refs_opts(target: &str) -> QueryRefsCommand {
    QueryRefsCommand {
      target: target.to_owned(),
      field: None,
      variant: None,
      method: None,
      ns: None,
      limit: 0,
      summary_only: false,
      deps: false,
      transitive: false,
      max_depth: None,
      format: "json".to_owned(),
    }
  }

  #[test]
  fn query_refs_finds_definition_and_nominal_type_references_without_homonyms() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = build_refs_test_snapshot();

      // 1. Function definition `app.schema/parse-item`: called in `app.main/handle-user`, NOT shadowed local in `app.main/shadow-local`.
      let fn_env = build_refs_query_envelope(&snapshot, &refs_opts("app.schema/parse-item")).expect("parse-item refs");
      let fn_items = fn_env.data.items.as_ref().expect("items");
      assert_eq!(fn_env.data.target.canonical, "app.schema/parse-item");
      assert_eq!(fn_env.data.target.target_kind, "definition");
      assert!(
        fn_items.iter().any(|i| i.id == "app.main/handle-user" && i.kind == RefKind::Call),
        "{fn_items:#?}"
      );
      assert!(
        !fn_items.iter().any(|i| i.id == "app.main/shadow-local"),
        "local shadowing must be excluded: {fn_items:#?}"
      );

      // 2. Nominal struct `app.schema/User`: includes `:call`, `:type-ref`, `:trait-impl`, excludes `app.other/User` usages.
      let user_env = build_refs_query_envelope(&snapshot, &refs_opts("app.schema/User")).expect("User refs");
      let user_items = user_env.data.items.as_ref().expect("items");
      assert_eq!(user_env.data.target.target_kind, "struct");
      assert!(
        user_items
          .iter()
          .any(|i| i.id == "app.schema/parse-item" && i.kind == RefKind::Call),
        "{user_items:#?}"
      );
      assert!(
        user_items
          .iter()
          .any(|i| i.id == "app.schema/parse-item" && i.source == "schema" && i.kind == RefKind::TypeRef),
        "{user_items:#?}"
      );
      assert!(
        user_items.iter().any(|i| i.id == "app.main/Envelope" && i.kind == RefKind::TypeRef),
        "{user_items:#?}"
      );
      assert!(
        user_items
          .iter()
          .any(|i| i.id == "app.main/handle-user" && i.source == "schema" && i.kind == RefKind::TypeRef),
        "{user_items:#?}"
      );
      assert!(
        user_items
          .iter()
          .any(|i| i.id == "app.schema/UserRenderImpl" && i.kind == RefKind::TraitImpl),
        "{user_items:#?}"
      );
      assert!(
        user_items.iter().any(|i| i.id == "app.main/main!" && i.kind == RefKind::Call),
        "{user_items:#?}"
      );
      assert!(
        !user_items.iter().any(|i| i.namespace == "app.other"),
        "homonym namespace must be excluded: {user_items:#?}"
      );

      // 3. Bare unique name resolution works for `parse-item` and rejects ambiguous `User`.
      let bare_env = build_refs_query_envelope(&snapshot, &refs_opts("parse-item")).expect("bare unique def should resolve");
      assert_eq!(bare_env.data.target.canonical, "app.schema/parse-item");
      let ambiguous = build_refs_query_envelope(&snapshot, &refs_opts("User")).expect_err("ambiguous bare name must fail");
      assert!(ambiguous.contains("Ambiguous"), "{ambiguous}");
    });
  }

  #[test]
  fn query_refs_finds_struct_field_references_and_disambiguates_homonyms() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = build_refs_test_snapshot();

      let env = build_refs_query_envelope(&snapshot, &refs_opts("app.schema/User:email")).expect("User:email refs");
      assert_eq!(env.data.target.canonical, "app.schema/User:email");
      assert_eq!(env.data.target.target_kind, "struct-field");
      assert_eq!(env.data.target.member.as_deref(), Some(":email"));
      let items = env.data.items.as_ref().expect("items");
      assert!(items.iter().all(|i| i.kind == RefKind::FieldAccess), "{items:#?}");
      // Constructor in parse-item and main!, field access in UserRenderImpl and handle-user (`:email`, `.:email`, `assoc`).
      assert!(items.iter().any(|i| i.id == "app.schema/UserRenderImpl"), "{items:#?}");
      assert!(items.iter().any(|i| i.id == "app.schema/parse-item"), "{items:#?}");
      assert!(items.iter().any(|i| i.id == "app.main/main!"), "{items:#?}");
      assert!(items.iter().filter(|i| i.id == "app.main/handle-user").count() >= 4, "{items:#?}");
      // Must NOT include `app.other/User`'s `:email` or unrelated `:email` tag literals.
      assert!(
        !items.iter().any(|i| i.namespace == "app.other"),
        "homonym struct field must be excluded: {items:#?}"
      );

      // Flag syntax `--field email` produces identical result.
      let mut flag_opts = refs_opts("app.schema/User");
      flag_opts.field = Some("email".to_owned());
      let flag_env = build_refs_query_envelope(&snapshot, &flag_opts).expect("--field email refs");
      assert_eq!(flag_env.data.total, env.data.total);
      assert_eq!(flag_env.data.target.canonical, env.data.target.canonical);
    });
  }

  #[test]
  fn query_refs_finds_enum_variant_construct_and_match_without_false_positives() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = build_refs_test_snapshot();

      let env = build_refs_query_envelope(&snapshot, &refs_opts("app.schema/Action:submit")).expect("Action:submit refs");
      assert_eq!(env.data.target.canonical, "app.schema/Action:submit");
      assert_eq!(env.data.target.target_kind, "enum-variant");
      assert_eq!(env.data.target.member.as_deref(), Some(":submit"));
      let items = env.data.items.as_ref().expect("items");
      assert!(
        items
          .iter()
          .any(|i| i.id == "app.main/main!" && i.kind == RefKind::VariantConstruct),
        "{items:#?}"
      );
      assert!(
        items
          .iter()
          .any(|i| i.id == "app.main/handle-action" && i.kind == RefKind::VariantConstruct),
        "{items:#?}"
      );
      assert!(
        items
          .iter()
          .any(|i| i.id == "app.main/handle-action" && i.kind == RefKind::VariantMatch),
        "{items:#?}"
      );
      // Literal tag match `(match tag-val (:submit |lit) ...)` must NOT be matched as VariantMatch!
      assert_eq!(
        items
          .iter()
          .filter(|i| i.id == "app.main/handle-action" && i.kind == RefKind::VariantMatch)
          .count(),
        1,
        "literal tag match must not be confused with enum variant match: {items:#?}"
      );
      // Homonym `app.other/Action:submit` and unrelated `:submit` tags must be excluded.
      assert!(
        !items.iter().any(|i| i.namespace == "app.other"),
        "homonym enum variant must be excluded: {items:#?}"
      );

      // Flag syntax `--variant :submit` works identically.
      let mut flag_opts = refs_opts("app.schema/Action");
      flag_opts.variant = Some(":submit".to_owned());
      let flag_env = build_refs_query_envelope(&snapshot, &flag_opts).expect("--variant :submit refs");
      assert_eq!(flag_env.data.total, env.data.total);
    });
  }

  #[test]
  fn query_refs_finds_trait_impl_and_method_call_without_homonyms() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = build_refs_test_snapshot();

      let env = build_refs_query_envelope(&snapshot, &refs_opts("app.schema/Render:.render")).expect("Render:.render refs");
      assert_eq!(env.data.target.canonical, "app.schema/Render:.render");
      assert_eq!(env.data.target.target_kind, "trait-method");
      assert_eq!(env.data.target.member.as_deref(), Some(".render"));
      let items = env.data.items.as_ref().expect("items");
      assert!(
        items
          .iter()
          .any(|i| i.id == "app.schema/UserRenderImpl" && i.kind == RefKind::TraitImpl),
        "{items:#?}"
      );
      assert!(
        items
          .iter()
          .any(|i| i.id == "app.main/handle-user" && i.kind == RefKind::MethodCall),
        "{items:#?}"
      );
      // Homonym `app.other/Render:.render` impl and call must be excluded!
      assert!(
        !items.iter().any(|i| i.namespace == "app.other"),
        "homonym trait method must be excluded: {items:#?}"
      );

      // Flag syntax `--method .render` works identically.
      let mut flag_opts = refs_opts("app.schema/Render");
      flag_opts.method = Some(".render".to_owned());
      let flag_env = build_refs_query_envelope(&snapshot, &flag_opts).expect("--method .render refs");
      assert_eq!(flag_env.data.total, env.data.total);
    });
  }

  #[test]
  fn query_refs_supports_ns_limit_summary_only_and_edn_json_parity() {
    let _guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _program_guard = calcit_core::program::lock_program_test_state();
    super::type_query_tests::on_cli_stack(|| {
      let snapshot = build_refs_test_snapshot();

      // --ns filter
      let mut ns_opts = refs_opts("app.schema/User:email");
      ns_opts.ns = Some("app.schema".to_owned());
      let ns_env = build_refs_query_envelope(&snapshot, &ns_opts).expect("ns-filtered refs");
      let ns_items = ns_env.data.items.as_ref().expect("items");
      assert!(!ns_items.is_empty());
      assert!(ns_items.iter().all(|i| i.namespace == "app.schema"), "{ns_items:#?}");

      // --limit truncation
      let mut lim_opts = refs_opts("app.schema/User:email");
      lim_opts.limit = 2;
      let lim_env = build_refs_query_envelope(&snapshot, &lim_opts).expect("limited refs");
      assert!(lim_env.data.total > 2);
      assert_eq!(lim_env.data.returned, 2);
      assert!(lim_env.data.truncated);
      assert_eq!(lim_env.data.items.as_ref().unwrap().len(), 2);

      // --summary-only omits items while preserving total, by_kind, definitions
      let mut sum_opts = refs_opts("app.schema/User:email");
      sum_opts.summary_only = true;
      let sum_env = build_refs_query_envelope(&snapshot, &sum_opts).expect("summary-only refs");
      assert_eq!(sum_env.data.total, lim_env.data.total);
      assert_eq!(sum_env.data.returned, 0);
      assert!(!sum_env.data.truncated);
      assert!(sum_env.data.items.is_none());
      assert!(!sum_env.data.definitions.is_empty());

      // EDN / JSON parity and human rendering
      let json_value = serde_json::to_value(&sum_env).expect("serialize json");
      assert_eq!(json_value["command"], "query.refs");
      assert_eq!(json_value["schema_version"], 1);
      let edn_text = format_json_value_as_edn(&json_value).expect("format edn");
      let parsed_edn = cirru_edn::parse(&edn_text).expect("edn output must parse as single Cirru EDN document");
      assert!(edn_text.contains(":query.refs") || edn_text.contains("|query.refs"), "{edn_text}");
      assert!(edn_text.contains(":summary-only true"), "{edn_text}");
      assert!(matches!(parsed_edn, cirru_edn::Edn::Map(_)));

      let human = render_refs_human(&sum_env);
      assert!(human.contains("# References to `app.schema/User:email`"), "{human}");
      assert!(human.contains("## Definitions"), "{human}");

      // Validation errors
      let mut conflict = refs_opts("app.schema/User:email");
      conflict.field = Some("email".to_owned());
      assert!(build_refs_query_envelope(&snapshot, &conflict).is_err());

      assert!(build_refs_query_envelope(&snapshot, &refs_opts("app.schema/User:nonexistent")).is_err());
      assert!(build_refs_query_envelope(&snapshot, &refs_opts("app.schema/Action:nonexistent")).is_err());
      assert!(build_refs_query_envelope(&snapshot, &refs_opts("app.schema/Render:.nonexistent")).is_err());
    });
  }

  #[test]
  fn query_search_and_type_at_support_attached_test_addressing() {
    let project = crate::cli_handlers::test_support::TestProject::minimal();
    let snapshot_path = project.snapshot_string();
    let mut snapshot = crate::cli_handlers::edit::load_snapshot(&snapshot_path).expect("load fixture");
    snapshot
      .files
      .get_mut("app.main")
      .expect("app.main")
      .defs
      .get_mut("main!")
      .expect("main!")
      .tests
      .push(snapshot::TestEntry {
        name: "basic".to_string(),
        code: Cirru::List(vec![
          Cirru::leaf("assert="),
          Cirru::List(vec![Cirru::leaf("+"), Cirru::leaf("40"), Cirru::leaf("2")]),
          Cirru::leaf("42"),
        ]),
        tags: Default::default(),
        expect_trap: None,
      });
    crate::cli_handlers::edit::save_snapshot(&snapshot, &snapshot_path).expect("save fixture with test");

    let snapshot_loaded = load_main_snapshot(&snapshot_path).expect("reload main snapshot");
    let options = SearchCommonOpts {
      filter: Some("app.main/main!"),
      test: Some("basic"),
      loose: false,
      regex: false,
      max_depth: 0,
      entry: None,
      source: SearchSource::Project,
      detail_offset: 0,
      parent_path: true,
      format: QueryRenderFormat::Json,
      set_cursor: None,
      compact_output: false,
      summary_only: false,
    };
    let results = vec![("app.main".to_string(), "main!".to_string(), vec![(vec![1, 1], Cirru::leaf("40"))])];
    let sources = snapshot_search_sources(&snapshot_loaded, SearchSource::Project, None);
    let catalog = SearchCatalog {
      snapshot: Cow::Owned(snapshot_loaded),
      sources,
    };
    let json = format_search_results_json("query.search", "40", false, None, &options, &catalog, &results)
      .expect("test-scoped search JSON should format");
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(parsed["data"]["filters"]["test"], "basic");
    assert_eq!(parsed["data"]["definitions"][0]["test"], "basic");
    assert_eq!(parsed["data"]["definitions"][0]["matches"][0]["path"], "test:basic@1.1");
    assert_eq!(parsed["data"]["definitions"][0]["matches"][0]["parent_path"], "test:basic@1");

    crate::cli_handlers::test_support::on_program_test_lock_and_stack(move || {
      let _keep_project = project;
      super::handle_query_command(
        &QueryCommand {
          subcommand: QuerySubcommand::TypeAt(QueryTypeAtCommand {
            target: "app.main/main!".to_string(),
            test: None,
            path: vec!["test:basic@1".to_string()],
            all_bindings: false,
            format: "json".to_string(),
          }),
        },
        &snapshot_path,
        None,
      )
      .expect("query type-at --path test:basic@1 should succeed");
    });
  }
}
