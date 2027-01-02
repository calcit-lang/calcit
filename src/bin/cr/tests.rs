use super::*;
use calcit::calcit::{CalcitTypeAnnotation, SchemaKind};
use std::collections::BTreeSet;
use std::fs;

#[test]
fn attaching_core_preserves_source_namespaces_and_fills_missing_ones() {
  let mut project = snapshot::Snapshot::default();
  let mut local_core = snapshot::gen_meta_ns("calcit.core", "source");
  local_core.ns.doc = "source core".to_owned();
  project.files.insert("calcit.core".to_owned(), local_core);

  let mut embedded = snapshot::Snapshot::default();
  let mut embedded_core = snapshot::gen_meta_ns("calcit.core", "embedded");
  embedded_core.ns.doc = "embedded core".to_owned();
  embedded.files.insert("calcit.core".to_owned(), embedded_core);
  embedded
    .files
    .insert("calcit.internal".to_owned(), snapshot::gen_meta_ns("calcit.internal", "embedded"));

  attach_missing_core_namespaces(&mut project, embedded);

  assert_eq!(project.files["calcit.core"].ns.doc, "source core");
  assert!(project.files.contains_key("calcit.internal"));
}

#[test]
fn dynamic_method_findings_are_scoped_deduplicated_and_code_filtered() {
  fn warning(namespace: &str, code: &str, coord: Vec<u16>) -> LocatedWarning {
    LocatedWarning::new_with_detail(
      format!("warning {code}"),
      calcit::calcit::NodeLocation::new(Arc::from(namespace), Arc::from("run"), Arc::from(coord)),
      Some(code.to_owned()),
      None,
    )
  }

  let project_namespaces = HashSet::from(["app.main".to_owned()]);
  let warnings = vec![
    warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![1]),
    warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![1]),
    warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![]),
    warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![]),
    warning("app.main", "W_JS_FFI_UNTYPED_ACCESS", vec![2]),
    warning("dep.lib", "P_DYNAMIC_METHOD_DISPATCH", vec![3]),
  ];

  let project_only = collect_dynamic_method_findings(warnings.clone(), false, &project_namespaces);
  assert_eq!(
    project_only.len(),
    3,
    "precise duplicates collapse but fallback occurrences remain distinct"
  );
  assert_eq!(project_only[0].location().ns.as_ref(), "app.main");

  let with_dependencies = collect_dynamic_method_findings(warnings, true, &project_namespaces);
  assert_eq!(with_dependencies.len(), 4);
  assert_eq!(with_dependencies[0].location().ns.as_ref(), "app.main");
  assert_eq!(with_dependencies[3].location().ns.as_ref(), "dep.lib");
}

#[test]
fn configured_js_entry_controls_bare_invocation() {
  assert!(should_emit_js(&None, snapshot::SnapshotRunMode::Js));
  assert!(!should_emit_js(&None, snapshot::SnapshotRunMode::Native));
  assert!(!should_emit_js(
    &Some(CalcitCommand::Eval(cli_args::EvalCommand {
      snippet: Some("1".to_owned()),
      stdin: false,
      dep: vec![],
    })),
    snapshot::SnapshotRunMode::Js,
  ));
}

#[test]
fn strict_diagnostics_default_missing_js_ffi_policy_to_error_without_overriding_explicit_choices() {
  let mut strict_default = snapshot::Snapshot::default();
  apply_strict_feature_policy_defaults(&mut strict_default).expect("strict policy");
  assert_eq!(
    strict_default.active_entry().unwrap().feature_policy.get("js-ffi"),
    Some(&snapshot::FeaturePolicy::Error)
  );

  for policy in [
    snapshot::FeaturePolicy::Allow,
    snapshot::FeaturePolicy::Warn,
    snapshot::FeaturePolicy::Error,
  ] {
    let mut configured = snapshot::Snapshot::default();
    configured
      .entries
      .get_mut(snapshot::DEFAULT_ENTRY_NAME)
      .unwrap()
      .feature_policy
      .insert("js-ffi".to_owned(), policy);
    apply_strict_feature_policy_defaults(&mut configured).expect("explicit policy");
    assert_eq!(configured.active_entry().unwrap().feature_policy.get("js-ffi"), Some(&policy));
  }
}

#[test]
fn js_examples_runner_calls_the_escaped_generated_entry() {
  let check_fn = "&calcit:check-examples";
  let source = js_examples_runner_source("demo.main", check_fn);

  assert!(source.contains("import * as examples from \"./demo.main.mjs\";"));
  assert!(source.contains(&format!("examples.{}();", codegen::emit_js::escape_symbol_for_js(check_fn))));
}

#[test]
fn examples_schema_declares_runner_output_and_js_ffi() {
  let generated_schema = check_examples_schema();
  let CalcitTypeAnnotation::Fn(schema) = generated_schema.as_ref() else {
    panic!("generated examples should use a function schema");
  };

  assert_eq!(schema.arg_types, Vec::<Arc<CalcitTypeAnnotation>>::new());
  assert!(matches!(schema.return_type.as_ref(), CalcitTypeAnnotation::Unit));
  assert!(schema.features.contains(&EdnTag::from("io")));
  assert!(schema.features.contains(&EdnTag::from("js-ffi")));
  assert!(schema.features.contains(&EdnTag::from("state")));
}

#[test]
fn check_examples_js_succeeds_for_state_feature_definition() {
  let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  builtins::effects::init_effects_states();
  injection::inject_platform_apis();
  let snapshot_source = r#"{} (:about "|check-examples --js with :features :state") (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.state/main!) (:mode :js) (:reload-fn 'demo.state/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.state $ %{} 'FileEntry
      :defs $ {}
        'bump! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump! (r)
            reset! r (+ @r 1)
            deref r
          :examples $ []
            quote $ let
                r $ ref 1
              assert= 2 $ bump! r
          :schema $ quote $ Fn (Ref Number) (-> Number) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.state
"#;
  let edn = cirru_edn::parse(snapshot_source).expect("parse snapshot edn");
  let mut snap = snapshot::load_snapshot_data(&edn, "demo-state-examples.cirru").expect("load snapshot");
  attach_missing_core_namespaces(&mut snap, cached_core_snapshot().clone());
  let project_namespaces = HashSet::from(["demo.state".to_owned()]);
  runner::preprocess::set_project_namespaces(&project_namespaces);
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *prgm = program::extract_program_data(&snap).expect("extract program data");
  }
  program::register_program_source(&snap);
  let bootstrap_warnings = std::cell::RefCell::new(Vec::new());
  runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    &bootstrap_warnings,
    &calcit::call_stack::CallStackList::default(),
  )
  .expect("bootstrap core impls");

  let emit_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("target")
    .join(format!("test-check-examples-state-{}", std::process::id()));
  fs::create_dir_all(&emit_dir).expect("create temp emit dir");
  let emit_path = emit_dir.to_string_lossy().into_owned();

  let result = examples::run_check_examples("demo.state", Some("bump!"), true, &emit_path, &snap);
  let _ = fs::remove_dir_all(&emit_dir);

  assert!(
    result.is_ok(),
    "check-examples --js should succeed for :features :state definition, got: {result:?}"
  );
}

fn leaf(text: &str) -> Cirru {
  Cirru::Leaf(Arc::from(text))
}

fn list(items: Vec<Cirru>) -> Cirru {
  Cirru::List(items)
}

fn schema_with_rest(rest: Cirru) -> Cirru {
  list(vec![
    leaf("{}"),
    list(vec![leaf(":kind"), leaf(":fn")]),
    list(vec![leaf(":args"), list(vec![leaf("[]")])]),
    list(vec![leaf(":rest"), rest]),
    list(vec![leaf(":return"), leaf(":dynamic")]),
  ])
}

#[test]
fn schema_rest_shorthand_normalizes_to_list_annotation() {
  let schema = schema_with_rest(leaf(":number"));
  let (_, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

  assert_eq!(param_annotations.get("rest"), Some(&vec![":: :list :number".to_owned()]));
}

#[test]
fn schema_rest_explicit_list_keeps_default_name() {
  let schema = schema_with_rest(list(vec![leaf("::"), leaf(":list"), leaf(":number")]));
  let (params, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

  assert_eq!(params, vec!["rest".to_owned()]);
  assert_eq!(param_annotations.get("rest"), Some(&vec!["(:: :list :number)".to_owned()]));
  assert!(!param_annotations.contains_key(":list"));
}

#[test]
fn schema_rest_named_enum_is_treated_as_type_only() {
  let schema = schema_with_rest(list(vec![leaf("::"), leaf("'ys"), leaf(":number")]));
  let (params, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

  assert_eq!(params, vec!["rest".to_owned()]);
  assert_eq!(param_annotations.get("rest"), Some(&vec![":: :list :number".to_owned()]));
}

// --- validate_def_vs_schema tests ---

fn fn_schema_annotation(kind: SchemaKind, arg_count: usize, has_rest: bool) -> CalcitTypeAnnotation {
  let arg_types = vec![calcit::calcit::DYNAMIC_TYPE.clone(); arg_count];
  let rest_type = if has_rest {
    Some(calcit::calcit::DYNAMIC_TYPE.clone())
  } else {
    None
  };
  CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
    fn_kind: kind,
    rest_type,
    features: Arc::new(HashSet::new()),
  }))
}

fn defn_code(param_names: &[&str], has_rest: bool) -> Cirru {
  let mut params: Vec<Cirru> = param_names.iter().map(|n| leaf(n)).collect();
  if has_rest {
    params.push(leaf("&"));
    params.push(leaf("rest"));
  }
  list(vec![leaf("defn"), leaf("test-fn"), list(params), leaf("nil")])
}

fn defmacro_code(param_names: &[&str]) -> Cirru {
  let params: Vec<Cirru> = param_names.iter().map(|n| leaf(n)).collect();
  list(vec![leaf("defmacro"), leaf("test-macro"), list(params), leaf("nil")])
}

fn macro_schema_with_optional(required: usize, optional: usize, has_rest: bool) -> CalcitTypeAnnotation {
  let mut arg_types = vec![calcit::calcit::DYNAMIC_TYPE.clone(); required];
  arg_types.extend((0..optional).map(|_| {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Option"),
      Arc::new(vec![calcit::calcit::DYNAMIC_TYPE.clone()]),
    ))
  }));
  CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Macro,
    rest_type: has_rest.then(|| calcit::calcit::DYNAMIC_TYPE.clone()),
    features: Arc::new(HashSet::new()),
  }))
}

fn code_entry(code: Cirru, schema: CalcitTypeAnnotation) -> snapshot::CodeEntry {
  snapshot::CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code,
    schema: Arc::new(schema),
    ffi: None,
  }
}

#[test]
fn type_coverage_uses_schema_for_fn_value_payloads() {
  let schema = CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));
  let entry = code_entry(list(vec![leaf("fn"), list(vec![leaf("value")]), leaf("|ok")]), schema);

  let row = type_coverage::analyze_code_entry("app.main", "render", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Fn);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.params, vec!["arg0"]);
  assert_eq!(row.return_type_hints, vec!["'String"]);
}

#[test]
fn type_coverage_does_not_mark_unknown_payload_as_full() {
  let entry = code_entry(leaf("unknown-value"), CalcitTypeAnnotation::Dynamic);

  let row = type_coverage::analyze_code_entry("app.main", "unknown", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Other);
  assert_eq!(row.level, type_coverage::CoverageLevel::None);
}

#[test]
fn type_coverage_does_not_mark_whole_dynamic_macros_as_full() {
  let entry = code_entry(defmacro_code(&["form"]), CalcitTypeAnnotation::Dynamic);
  let row = type_coverage::analyze_code_entry("app.main", "expand-form", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Macro);
  assert_eq!(row.level, type_coverage::CoverageLevel::None);
  assert!(row.schema_issues.iter().any(|issue| issue.starts_with("[W_DYNAMIC_TYPE_DEBT]")));

  let mut missing = code_entry(defmacro_code(&["form"]), CalcitTypeAnnotation::Dynamic);
  missing.schema = calcit::calcit::DYNAMIC_TYPE.clone();
  let row = type_coverage::analyze_code_entry("app.main", "missing-schema", &missing);
  assert!(row.schema_issues.iter().any(|issue| issue.starts_with("[W_TYPE_COVERAGE_GAPS]")));

  let partially_typed = code_entry(defmacro_code(&["form"]), fn_schema_annotation(SchemaKind::Macro, 1, false));
  let row = type_coverage::analyze_code_entry("app.main", "expand-form", &partially_typed);
  assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
  assert!(row.schema_issues.iter().any(|issue| issue.contains("W_DYNAMIC_TYPE_DEBT")));
}

#[test]
fn type_coverage_does_not_mark_unknown_data_as_full() {
  let entry = code_entry(
    list(vec![leaf("def"), leaf("remote-value"), leaf("load-remote-value")]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "remote-value", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::None);
  assert_eq!(row.data_type, None);
}

#[test]
fn type_coverage_recognizes_literal_data() {
  let entry = code_entry(list(vec![leaf("def"), leaf("answer"), leaf("42")]), CalcitTypeAnnotation::Dynamic);

  let row = type_coverage::analyze_code_entry("app.main", "answer", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.data_type.as_deref(), Some("number"));
}

#[test]
fn type_coverage_uses_explicit_data_schema() {
  let entry = code_entry(
    list(vec![leaf("def"), leaf("answer"), leaf("load-answer")]),
    CalcitTypeAnnotation::Number,
  );

  let row = type_coverage::analyze_code_entry("app.main", "answer", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.data_type.as_deref(), Some("number"));
}

#[test]
fn type_coverage_recognizes_embedded_struct_field_types() {
  let entry = code_entry(
    list(vec![
      leaf("defstruct"),
      leaf("Point"),
      list(vec![leaf(":x"), leaf(":number")]),
      list(vec![leaf(":label"), leaf(":string")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "Point", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.data_type.as_deref(), Some("struct"));
  assert!(
    type_coverage::analyze_weak_types_entry("app.main", "Point", &entry, &type_coverage::WeakTypeKind::all()).is_none(),
    "defstruct should not receive a false schema-dynamic hit"
  );
}

#[test]
fn type_coverage_recognizes_union_members_without_a_separate_schema() {
  let closed = code_entry(
    list(vec![
      leaf("defunion"),
      leaf("GridKey"),
      leaf("String"),
      list(vec![leaf("List"), leaf("GridKey")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );
  let row = type_coverage::analyze_code_entry("app.main", "GridKey", &closed);
  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.data_type.as_deref(), Some("union"));
  assert!(type_coverage::analyze_weak_types_entry("app.main", "GridKey", &closed, &type_coverage::WeakTypeKind::all()).is_none());

  let open = code_entry(
    list(vec![
      leaf("defunion"),
      leaf("Open"),
      leaf("String"),
      list(vec![leaf("List"), leaf("Dynamic")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );
  let row = type_coverage::analyze_code_entry("app.main", "Open", &open);
  assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
  let kinds = std::collections::BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic, type_coverage::WeakTypeKind::DataDynamic]);
  let weak = type_coverage::analyze_weak_types_entry("app.main", "Open", &open, &kinds).expect("open union member");
  assert_eq!(weak.occurrences.len(), 2);
  assert_eq!(weak.occurrences[0].detail, "schema-dynamic:root");
  assert_eq!(weak.occurrences[1].detail, "data-dynamic:union-member:1");
  assert_eq!(weak.occurrences[1].path, "code@3.1");
}

#[test]
fn weak_types_data_dynamic_reports_declaration_members_only_when_selected() {
  let data_only = std::collections::BTreeSet::from([type_coverage::WeakTypeKind::DataDynamic]);
  let details = |entry: &snapshot::CodeEntry| -> Vec<(String, String)> {
    type_coverage::analyze_weak_types_entry("app.main", "Decl", entry, &data_only)
      .map(|row| row.occurrences.into_iter().map(|o| (o.detail, o.path)).collect())
      .unwrap_or_default()
  };

  let record = code_entry(
    list(vec![
      leaf("defstruct"),
      leaf("Box"),
      list(vec![leaf("[]"), leaf("T")]),
      list(vec![leaf(":value"), leaf("T")]),
      list(vec![leaf(":meta"), list(vec![leaf("Map"), leaf("Tag"), leaf("Dynamic")])]),
      list(vec![leaf(":name"), leaf("String")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );
  assert_eq!(
    details(&record),
    vec![("data-dynamic:struct-field:meta".to_owned(), "code@4.1.2".to_owned())]
  );
  assert!(
    type_coverage::analyze_weak_types_entry("app.main", "Box", &record, &type_coverage::WeakTypeKind::all()).is_none(),
    "data-dynamic must stay out of the default report"
  );

  let sum = code_entry(
    list(vec![
      leaf("defenum"),
      leaf("Msg"),
      list(vec![leaf(":none")]),
      list(vec![leaf(":raw"), leaf("Number"), leaf("Dynamic")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );
  assert_eq!(
    details(&sum),
    vec![("data-dynamic:enum-payload:raw".to_owned(), "code@3.2".to_owned())]
  );

  let union = code_entry(
    list(vec![
      leaf("defunion"),
      leaf("Cell"),
      leaf("Number"),
      list(vec![leaf("List"), leaf("Dynamic")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );
  assert_eq!(
    details(&union),
    vec![("data-dynamic:union-member:1".to_owned(), "code@3.1".to_owned())]
  );

  let function = code_entry(
    list(vec![leaf("defn"), leaf("f"), list(vec![leaf("x")]), leaf("Dynamic")]),
    CalcitTypeAnnotation::Dynamic,
  );
  assert!(details(&function).is_empty(), "only data declarations are scanned");
  assert!(type_coverage::parse_weak_type_kinds("data-dynamic").is_ok());

  // The collector behind the CLI must record the opt-in kind, and leave it
  // out when `--only` does not name it.
  let mut snapshot = snapshot::Snapshot {
    package: "app".to_owned(),
    ..snapshot::Snapshot::default()
  };
  snapshot.files.insert(
    "app.main".to_owned(),
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: list(vec![leaf("ns"), leaf("app.main")]),
      },
      defs: std::collections::HashMap::from([("Box".to_owned(), record)]),
    },
  );
  let options = |only: Option<&str>| WeakTypesCommand {
    ns: Some("app.main".to_owned()),
    ns_prefix: None,
    only: only.map(str::to_owned),
    coverage_level: None,
    intent: None,
    format: "human".to_owned(),
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
  };
  let rows = type_coverage::collect_weak_type_rows(&options(Some("data-dynamic")), &snapshot).expect("rows");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0].occurrences[0].detail, "data-dynamic:struct-field:meta");
  let default_rows = type_coverage::collect_weak_type_rows(&options(None), &snapshot).expect("rows");
  assert!(default_rows.is_empty(), "default rows: {default_rows:?}");

  // Legacy `:dynamic` keeps its default `code-dynamic` count and is also listed by data-dynamic.
  let legacy = code_entry(
    list(vec![leaf("defstruct"), leaf("Old"), list(vec![leaf(":a"), leaf(":dynamic")])]),
    CalcitTypeAnnotation::Dynamic,
  );
  let default_kinds = type_coverage::analyze_weak_types_entry("app.main", "Old", &legacy, &type_coverage::WeakTypeKind::all())
    .map(|row| row.occurrences.into_iter().map(|o| o.kind).collect::<Vec<_>>())
    .unwrap_or_default();
  assert_eq!(default_kinds, vec![type_coverage::WeakTypeKind::CodeDynamic]);
  assert_eq!(
    details(&legacy),
    vec![("data-dynamic:struct-field:a".to_owned(), "code@2.1".to_owned())]
  );
}

#[test]
fn type_coverage_skips_generic_and_where_declarations_as_struct_fields() {
  let entry = code_entry(
    list(vec![
      leaf("defstruct"),
      leaf("ShownBox"),
      list(vec![leaf("'T")]),
      list(vec![list(vec![leaf("{}"), list(vec![leaf("'T"), leaf("Show")])])]),
      list(vec![list(vec![leaf(":value"), leaf("'T")])]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "ShownBox", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert_eq!(row.generics, vec!["'T"]);
  assert_eq!(row.where_bounds, vec!["('T Show)"]);
}

#[test]
fn type_coverage_does_not_treat_defimpl_root_schema_as_dynamic_debt() {
  let entry = code_entry(
    list(vec![
      leaf("defimpl"),
      leaf("ShowImpl"),
      leaf("Show"),
      list(vec![leaf(".show"), leaf("nil")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "ShowImpl", &entry);
  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  let selected = std::collections::BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic]);
  assert!(type_coverage::analyze_weak_types_entry("app.main", "ShowImpl", &entry, &selected).is_none());
}

#[test]
fn analyze_weak_types_distinguishes_tag_names_from_legacy_type_aliases() {
  let cases = [
    ("trait field name", "deftrait MobileInfo (:any 'Bool)", vec![]),
    ("struct field name", "defstruct Settings (:dynamic 'Bool)", vec![]),
    ("enum variant name", "defenum Mode (:any 'Number)", vec![]),
    ("ordinary tag data", "def settings $ {} (:any :dynamic)", vec![]),
    ("ordinary enum data", "def value $ :: :any :dynamic", vec![]),
    ("legacy field type", "defstruct Envelope (:payload :dynamic)", vec!["code@2.1"]),
    (
      "wrapped generic field type",
      "defstruct Envelope ((:any (:: :list :dynamic)))",
      vec!["code@2.0.1.2"],
    ),
    (
      "function schema types, not feature names",
      "defn demo (value)\n  fn-type $ {} (:args $ [] :dynamic) (:return $ :: :list :dynamic) (:features $ #{} :any)\n  , value",
      vec!["code@3.1.1.1.1", "code@3.1.2.1.2"],
    ),
  ];
  for (label, source, expected_paths) in cases {
    let mut forms = cirru_parser::parse(source).expect("source fixture should parse");
    assert_eq!(forms.len(), 1, "{label}: one source definition");
    let entry = code_entry(forms.remove(0), CalcitTypeAnnotation::Dynamic);
    let row = type_coverage::analyze_weak_types_entry(
      "app.main",
      "fixture",
      &entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeDynamic]),
    );
    let paths = row
      .as_ref()
      .map(|row| row.occurrences.iter().map(|item| item.path.as_str()).collect::<Vec<_>>())
      .unwrap_or_default();
    assert_eq!(paths, expected_paths, "{label}: {row:?}");
  }
}

#[test]
fn type_coverage_treats_dynamic_tag_not_any_tag_as_dynamic_debt() {
  let entry = code_entry(
    list(vec![leaf("defstruct"), leaf("Envelope"), list(vec![leaf(":any"), leaf("String")])]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "Envelope", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Full);
  assert!(
    type_coverage::analyze_weak_types_entry("app.main", "Envelope", &entry, &type_coverage::WeakTypeKind::all()).is_none(),
    "struct field named :any with String type is not dynamic debt"
  );
}

#[test]
fn type_coverage_marks_dynamic_struct_fields_as_partial() {
  let entry = code_entry(
    list(vec![
      leaf("defstruct"),
      leaf("Boxed"),
      list(vec![list(vec![leaf(":value"), leaf(":dynamic")])]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_code_entry("app.main", "Boxed", &entry);

  assert_eq!(row.kind, type_coverage::DefKind::Data);
  assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
}

#[test]
fn type_coverage_recognizes_ref_value_schemas() {
  let dynamic_ref = code_entry(
    list(vec![leaf("defref"), leaf("*cache"), list(vec![leaf("{}")])]),
    CalcitTypeAnnotation::Ref(calcit::calcit::DYNAMIC_TYPE.clone(), Default::default()),
  );
  let typed_ref = code_entry(
    list(vec![leaf("defref"), leaf("*enabled?"), leaf("false")]),
    CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Bool), Default::default()),
  );

  let dynamic_row = type_coverage::analyze_code_entry("app.main", "*cache", &dynamic_ref);
  let typed_row = type_coverage::analyze_code_entry("app.main", "*enabled?", &typed_ref);

  assert_eq!(dynamic_row.kind, type_coverage::DefKind::Data);
  assert_eq!(dynamic_row.level, type_coverage::CoverageLevel::Partial);
  assert!(
    dynamic_row
      .schema_issues
      .iter()
      .any(|issue| issue.contains("[W_DYNAMIC_TYPE_DEBT]") && issue.contains("schema.item") && issue.contains("quote $ Ref T")),
    "dynamic ref should carry an actionable issue: {:?}",
    dynamic_row.schema_issues
  );
  assert_eq!(typed_row.kind, type_coverage::DefKind::Data);
  assert_eq!(typed_row.level, type_coverage::CoverageLevel::Full);
  assert!(typed_row.schema_issues.is_empty(), "typed ref should not carry issues");
}

#[test]
fn validate_runtime_impl_is_skipped() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 2, false);
  let code = Cirru::Leaf(Arc::from("&runtime-implementation"));
  let issues = type_coverage::validate_def_vs_schema("calcit.core", "some-proc", &code, &schema);
  assert!(issues.is_empty(), "runtime-implementation should be skipped: {issues:?}");
}

#[test]
fn validate_correct_defn_no_issues() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 2, false);
  let code = defn_code(&["a", "b"], false);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
  assert!(issues.is_empty(), "correct defn should have no issues: {issues:?}");
}

#[test]
fn validate_correct_defn_with_rest_no_issues() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 1, true);
  let code = defn_code(&["a"], true);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
  assert!(issues.is_empty(), "correct defn with rest should have no issues: {issues:?}");
}

#[test]
fn validate_kind_mismatch_fn_vs_defmacro() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 1, false);
  let code = defmacro_code(&["a"]);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
  assert!(!issues.is_empty(), "kind mismatch fn/defmacro should be detected");
  assert!(issues[0].contains(":fn") && issues[0].contains("defmacro"), "issue: {}", issues[0]);
}

#[test]
fn validate_kind_mismatch_macro_vs_defn() {
  let schema = fn_schema_annotation(SchemaKind::Macro, 1, false);
  let code = defn_code(&["a"], false);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
  assert!(!issues.is_empty(), "kind mismatch macro/defn should be detected");
  assert!(issues[0].contains(":macro") && issues[0].contains("defn"), "issue: {}", issues[0]);
}

#[test]
fn validate_macro_required_arity_mismatch_is_reported() {
  let schema = fn_schema_annotation(SchemaKind::Macro, 1, false);
  let code = defmacro_code(&["a", "b"]);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
  assert!(
    issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
    "{issues:?}"
  );
}

#[test]
fn strict_macro_requires_declared_parameter_shape() {
  let schema = macro_schema_with_optional(0, 0, false);
  let code = defmacro_code(&["a", "b"]);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
  assert!(
    issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
    "strict macro schema must constrain parameters: {issues:?}"
  );
}

#[test]
fn validate_macro_optional_and_rest_shapes() {
  let legacy_code = list(vec![
    leaf("defmacro"),
    leaf("test-macro"),
    list(vec![leaf("a"), leaf("?"), leaf("b"), leaf("&"), leaf("xs")]),
    leaf("nil"),
  ]);
  let schema = macro_schema_with_optional(1, 0, true);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &legacy_code, &schema);
  assert!(issues.iter().any(|issue| issue.starts_with("[E_DEF_PARAM_SHAPE]")), "{issues:?}");

  let code = list(vec![
    leaf("defmacro"),
    leaf("test-macro"),
    list(vec![leaf("a"), leaf("&"), leaf("xs")]),
    leaf("nil"),
  ]);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
  assert!(issues.is_empty(), "well-formed rest macro should pass: {issues:?}");

  let mismatch = macro_schema_with_optional(2, 1, false);
  let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &mismatch);
  assert!(
    issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
    "{issues:?}"
  );
  assert!(
    issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_OPTIONAL_ARGS]")),
    "{issues:?}"
  );
  assert!(issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REST_ARGS]")), "{issues:?}");
}

#[test]
fn validate_arity_mismatch_detected() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 3, false); // schema expects 3 args
  let code = defn_code(&["a", "b"], false); // code has 2
  let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
  assert!(!issues.is_empty(), "arity mismatch should be detected");
  assert!(issues.iter().any(|i| i.contains("3") && i.contains("2")), "issues: {issues:?}");
}

#[test]
fn validate_rest_mismatch_schema_has_rest_code_does_not() {
  let schema = fn_schema_annotation(SchemaKind::Fn, 1, true); // schema has rest
  let code = defn_code(&["a"], false); // code has no rest
  let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
  assert!(!issues.is_empty(), "rest mismatch should be detected");
  assert!(issues.iter().any(|i| i.contains(":rest")), "issues: {issues:?}");
}

#[test]
fn analyze_param_arity_basic() {
  // ([] a b c)
  let args = list(vec![leaf("[]"), leaf("a"), leaf("b"), leaf("c")]);
  let (req, rest) = type_coverage::analyze_param_arity(Some(&args));
  assert_eq!(req, 3);
  assert!(!rest);
}

#[test]
fn analyze_param_arity_with_rest() {
  // ([] a & xs)
  let args = list(vec![leaf("[]"), leaf("a"), leaf("&"), leaf("xs")]);
  let (req, rest) = type_coverage::analyze_param_arity(Some(&args));
  assert_eq!(req, 1);
  assert!(rest);
}

#[test]
fn validate_core_include_schema_matches_code() {
  let core_file_content = fs::read_to_string("crates/calcit-core/cirru/calcit-core.cirru").expect("Failed to read calcit-core.cirru");
  let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");
  let snapshot =
    snapshot::load_snapshot_data(&edn_data, "crates/calcit-core/cirru/calcit-core.cirru").expect("Failed to parse snapshot");
  let core_file = snapshot.files.get("calcit.core").expect("calcit.core file should exist");
  let entry = core_file.defs.get("include").expect("include should exist");

  let issues = type_coverage::validate_def_vs_schema("calcit.core", "include", &entry.code, &entry.schema);
  assert!(
    issues.is_empty(),
    "include schema should match code: {issues:?}; code={:?}",
    entry.code
  );
}

#[test]
fn parse_weak_type_kinds_rejects_unknown_values() {
  let err = type_coverage::parse_weak_type_kinds("schema-dynamic,unknown").expect_err("unknown filters should fail");
  assert!(err.contains("unknown"), "err: {err}");
  assert!(type_coverage::parse_weak_type_kinds("unresolved-type-slot").is_ok());
  assert!(type_coverage::parse_weak_type_kinds("unsafe-coerce").is_ok());
}

#[test]
fn analyze_weak_types_surfaces_only_unbound_type_slots() {
  calcit::calcit::clear_type_slots();
  let slot: Arc<str> = Arc::from("dispatch-op");
  let entry = code_entry(
    list(vec![leaf("defn"), leaf("dispatch!"), list(vec![leaf("op")]), leaf("op")]),
    CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeSlot(slot.clone()))],
      return_type: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeSlot(slot)))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })),
  );

  let selected = BTreeSet::from([type_coverage::WeakTypeKind::UnresolvedTypeSlot]);
  let row =
    type_coverage::analyze_weak_types_entry("app.main", "dispatch!", &entry, &selected).expect("unbound slots should be reported");
  assert_eq!(row.occurrences.len(), 2);
  assert!(
    row
      .occurrences
      .iter()
      .all(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::UnresolvedTypeSlot)
  );
  assert!(row.occurrences.iter().any(|occurrence| occurrence.path == "schema.args.0"));
  assert!(row.occurrences.iter().any(|occurrence| occurrence.path == "schema.return.item"));

  let coverage = type_coverage::analyze_code_entry("app.main", "dispatch!", &entry);
  assert_eq!(coverage.level, type_coverage::CoverageLevel::Partial);
  assert!(coverage.schema_issues.iter().any(|issue| issue.contains("W_TYPE_COVERAGE_GAPS")));

  calcit::calcit::configure_entry_type_slots(&std::collections::HashMap::from([(
    "dispatch-op".to_owned(),
    "app.schema/Op".to_owned(),
  )]))
  .expect("configure slot binding");
  assert!(type_coverage::analyze_weak_types_entry("app.main", "dispatch!", &entry, &selected).is_none());

  calcit::calcit::configure_entry_type_slots(&std::collections::HashMap::from([(
    "dispatch-op".to_owned(),
    ":dynamic".to_owned(),
  )]))
  .expect("configure explicit dynamic slot binding");
  let dynamic_slot = type_coverage::analyze_weak_types_entry(
    "app.main",
    "dispatch!",
    &entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic]),
  )
  .expect("explicit Dynamic slot binding should remain visible");
  assert!(
    dynamic_slot
      .occurrences
      .iter()
      .all(|occurrence| { occurrence.intent == type_coverage::WeakTypeIntent::IntentionalTypeSlotDynamic })
  );
  calcit::calcit::clear_type_slots();
}

#[test]
fn parse_weak_type_intents_rejects_unknown_values() {
  let err = type_coverage::parse_weak_type_intents("unresolved,guessed").expect_err("unknown intents should fail");
  assert!(err.contains("guessed"), "err: {err}");
  assert!(type_coverage::parse_weak_type_intents("declared-unit").is_ok());
  let retired = type_coverage::parse_weak_type_intents("declared-optional").expect_err("retired intent should fail");
  assert!(retired.contains("0.33.0"), "err: {retired}");
  assert!(type_coverage::parse_weak_type_intents("explicit-unsafe").is_ok());
}

#[test]
fn analyze_weak_types_inventories_unsafe_coerce_with_target_and_path() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("load-id"),
      list(vec![]),
      list(vec![leaf("unsafe-coerce"), leaf("js/nanoid"), leaf("'String")]),
    ]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::new("js-ffi")])),
    }))
    .into(),
    ffi: None,
  };

  let row = type_coverage::analyze_weak_types_entry(
    "js-ffi.raw.ids",
    "load-id",
    &entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::UnsafeCoerce]),
  )
  .expect("unsafe coercion should be inventoried");
  assert_eq!(row.occurrences.len(), 1);
  let occurrence = &row.occurrences[0];
  assert_eq!(occurrence.kind, type_coverage::WeakTypeKind::UnsafeCoerce);
  assert_eq!(occurrence.intent, type_coverage::WeakTypeIntent::ExplicitUnsafe);
  assert_eq!(occurrence.path, "code@3");
  assert_eq!(occurrence.detail, "unsafe-coerce:target='String");
  assert_eq!(
    occurrence.unsafe_evidence,
    Some(type_coverage::UnsafeCoerceEvidence {
      source_form: "raw-js-value".to_owned(),
      target_schema: "'String".to_owned(),
      js_ffi_feature: true,
      raw_adapter_namespace: true,
    })
  );

  let mut snapshot = snapshot::Snapshot {
    package: "js-ffi".to_owned(),
    ..snapshot::Snapshot::default()
  };
  snapshot.files.insert(
    "js-ffi.raw.ids".to_owned(),
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: list(vec![leaf("ns"), leaf("js-ffi.raw.ids")]),
      },
      defs: std::collections::HashMap::from([("load-id".to_owned(), entry)]),
    },
  );
  let options = WeakTypesCommand {
    ns: Some("js-ffi.raw.ids".to_owned()),
    ns_prefix: None,
    only: Some("unsafe-coerce".to_owned()),
    coverage_level: None,
    intent: None,
    format: "json".to_owned(),
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
  };
  let json = type_coverage::format_weak_types_json(&options, &snapshot).expect("unsafe evidence JSON should format");
  let value: serde_json::Value = serde_json::from_str(&json).expect("unsafe evidence JSON should parse");
  assert_eq!(value["schema_version"], 9);
  assert_eq!(
    value["data"]["definitions"][0]["occurrences"][0]["evidence"]["source_form"],
    "raw-js-value"
  );
  assert_eq!(
    value["data"]["definitions"][0]["occurrences"][0]["evidence"]["js_ffi_feature"],
    true
  );
  assert_eq!(
    value["data"]["definitions"][0]["occurrences"][0]["evidence"]["raw_adapter_namespace"],
    true
  );
}

#[test]
fn analyze_weak_types_skips_nested_quoted_unsafe_coerce_but_keeps_unquote() {
  let unsafe_coerce = || list(vec![leaf("unsafe-coerce"), leaf("value"), leaf("String")]);
  let entry = code_entry(
    list(vec![
      leaf("defn"),
      leaf("template"),
      list(vec![]),
      list(vec![leaf("quote"), list(vec![leaf("do"), unsafe_coerce()])]),
      list(vec![leaf("quasiquote"), list(vec![leaf("do"), unsafe_coerce()])]),
      list(vec![
        leaf("quasiquote"),
        list(vec![leaf("do"), list(vec![leaf("~"), unsafe_coerce()])]),
      ]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_weak_types_entry(
    "app.macro",
    "template",
    &entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::UnsafeCoerce]),
  )
  .expect("the quasiquote unquote should remain executable");

  assert_eq!(row.occurrences.len(), 1, "occurrences: {:?}", row.occurrences);
  assert_eq!(row.occurrences[0].path, "code@5.1.1.1");
  assert_eq!(
    row.occurrences[0]
      .unsafe_evidence
      .as_ref()
      .map(|evidence| evidence.source_form.as_str()),
    Some("value")
  );
}

#[test]
fn analyze_weak_types_skips_quoted_dynamic_but_keeps_unquoted_schema() {
  let entry = code_entry(
    list(vec![
      leaf("defn"),
      leaf("template"),
      list(vec![]),
      list(vec![
        leaf("quote"),
        list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
      ]),
      list(vec![
        leaf("quasiquote"),
        list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
      ]),
      list(vec![
        leaf("quasiquote"),
        list(vec![leaf("assert-type"), leaf("value"), list(vec![leaf("~"), leaf(":dynamic")])]),
      ]),
      list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
    ]),
    CalcitTypeAnnotation::Dynamic,
  );

  let row = type_coverage::analyze_weak_types_entry(
    "app.macro",
    "template",
    &entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::CodeDynamic]),
  )
  .expect("unquoted Dynamic positions should remain visible");

  let paths = row.occurrences.iter().map(|item| item.path.as_str()).collect::<Vec<_>>();
  assert_eq!(paths, vec!["code@5.1.2.1", "code@6.2"]);
}

#[test]
fn analyze_weak_types_marks_decode_boundary_inputs() {
  let fn_schema = |return_type: Arc<CalcitTypeAnnotation>| {
    CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
      return_type,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::new(calcit::calcit::DECODE_BOUNDARY_FEATURE)])),
    }))
  };
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("read-n"),
      list(vec![leaf("x")]),
      list(vec![leaf("if"), list(vec![leaf("number?"), leaf("x")]), leaf("x"), leaf("0")]),
    ]),
    schema: fn_schema(Arc::new(CalcitTypeAnnotation::Number)).into(),
    ffi: None,
  };
  let row = type_coverage::analyze_weak_types_entry("app.main", "read-n", &entry, &type_coverage::WeakTypeKind::all())
    .expect("the Dynamic input stays visible");
  let input = row
    .occurrences
    .iter()
    .find(|occurrence| occurrence.path == "schema.args.0")
    .expect("schema.args.0 is reported");
  assert_eq!(input.intent, type_coverage::WeakTypeIntent::IntentionalDecode);
  assert!(
    row
      .occurrences
      .iter()
      .all(|occurrence| occurrence.intent != type_coverage::WeakTypeIntent::Unresolved),
    "{:?}",
    row.occurrences
  );

  // The marker never applies to a function that still returns Dynamic.
  let shape = fn_schema(calcit::calcit::DYNAMIC_TYPE.clone());
  let reason = calcit::calcit::decode_boundary_shape_error(&shape).expect("Dynamic return is rejected");
  assert!(reason.contains("concrete return type"), "{reason}");
}

#[test]
fn analyze_weak_types_marks_dynamic_ffi_boundaries_as_intentional() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("ffi-wrapper"),
      list(vec![leaf("value"), leaf("state")]),
      list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
      list(vec![
        leaf("&let"),
        list(vec![leaf("target"), leaf("value")]),
        list(vec![leaf(".!focus"), leaf("target")]),
      ]),
      list(vec![leaf("println"), leaf("state")]),
      leaf("nil"),
    ]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone(), calcit::calcit::DYNAMIC_TYPE.clone()],
      return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::new("js-ffi")])),
    }))
    .into(),
    ffi: None,
  };

  let row = type_coverage::analyze_weak_types_entry("app.main", "ffi-wrapper", &entry, &type_coverage::WeakTypeKind::all())
    .expect("should find weak types");

  // `value` reaches `.!focus` through `target`; `state` and the `nil` return
  // stay on the Calcit side of the adapter.
  let intent_at = |kind: type_coverage::WeakTypeKind, path: &str| {
    row
      .occurrences
      .iter()
      .find(|occurrence| occurrence.kind == kind && occurrence.path == path)
      .map(|occurrence| occurrence.intent)
  };
  let schema = type_coverage::WeakTypeKind::SchemaDynamic;
  assert_eq!(
    intent_at(schema, "schema.args.0"),
    Some(type_coverage::WeakTypeIntent::IntentionalJsFfi)
  );
  assert_eq!(
    intent_at(schema, "schema.args.1"),
    Some(type_coverage::WeakTypeIntent::JsFfiNonHost)
  );
  assert_eq!(
    intent_at(schema, "schema.return"),
    Some(type_coverage::WeakTypeIntent::JsFfiNonHost)
  );
  for occurrence in row
    .occurrences
    .iter()
    .filter(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::CodeDynamic)
  {
    assert_eq!(
      occurrence.intent,
      type_coverage::WeakTypeIntent::IntentionalJsFfi,
      "occurrence: {occurrence:?}"
    );
  }
  assert!(
    row
      .occurrences
      .iter()
      .any(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::CodeNil
        && occurrence.intent == type_coverage::WeakTypeIntent::Unresolved),
    "nil should remain unresolved: {:?}",
    row.occurrences
  );
}

#[test]
fn analysis_json_envelopes_preserve_filters_and_definition_paths() {
  let entry = snapshot::CodeEntry {
    doc: "demo".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![leaf("defn"), leaf("demo"), list(vec![leaf("value")]), leaf("nil")]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
      return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))
    .into(),
    ffi: None,
  };
  let mut snapshot = snapshot::Snapshot {
    package: "app".to_owned(),
    ..snapshot::Snapshot::default()
  };
  snapshot.files.insert(
    "app.main".to_owned(),
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: list(vec![leaf("ns"), leaf("app.main")]),
      },
      defs: std::collections::HashMap::from([("demo".to_owned(), entry)]),
    },
  );

  let check_options = CheckTypesCommand {
    ns: Some("app.main".to_owned()),
    ns_prefix: None,
    only: None,
    format: "json".to_owned(),
    deps: false,
    summary_only: false,
    incremental: false,
  };
  let check_json = type_coverage::format_check_types_json(&check_options, &snapshot).expect("coverage JSON should format");
  let check_value: serde_json::Value = serde_json::from_str(&check_json).expect("coverage JSON should parse");
  assert_eq!(check_value["command"], "analyze.check-types");
  assert_eq!(check_value["data"]["definitions"][0]["id"], "app.main/demo");

  let weak_options = WeakTypesCommand {
    ns: Some("app.main".to_owned()),
    ns_prefix: None,
    only: None,
    coverage_level: None,
    intent: Some("unresolved".to_owned()),
    format: "json".to_owned(),
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
  };
  let weak_json = type_coverage::format_weak_types_json(&weak_options, &snapshot).expect("weak type JSON should format");
  let weak_value: serde_json::Value = serde_json::from_str(&weak_json).expect("weak type JSON should parse");
  assert_eq!(weak_value["schema_version"], 9);
  assert_eq!(weak_value["command"], "analyze.weak-types");
  assert_eq!(weak_value["data"]["filters"]["intent"], "unresolved");
  assert_eq!(weak_value["data"]["definitions"][0]["occurrences"][0]["path"], "schema.args.0");
  assert!(weak_value["data"]["definitions"][0]["occurrences"][0]["suggestion"].is_string());
  assert_eq!(weak_value["diagnostics"][0]["code"], "W_DYNAMIC_TYPE_DEBT");
  assert!(
    weak_value["diagnostics"]
      .as_array()
      .expect("diagnostics should be an array")
      .iter()
      .any(|diagnostic| diagnostic["code"] == "W_NIL_TYPE_DEBT")
  );
  assert_eq!(weak_value["data"]["summary"]["intents"]["declared-unit"], 0);
  assert!(weak_value["data"]["summary"].get("dynamic_usage").is_none());
  assert_eq!(weak_value["data"]["summary"]["hits"], 3);
  assert_eq!(check_value["diagnostics"][0]["code"], "W_TYPE_COVERAGE_GAPS");

  let mut check_summary_options = check_options;
  check_summary_options.summary_only = true;
  let check_summary_json =
    type_coverage::format_check_types_json(&check_summary_options, &snapshot).expect("coverage summary JSON should format");
  let check_summary: serde_json::Value = serde_json::from_str(&check_summary_json).expect("coverage summary JSON should parse");
  assert_eq!(check_summary["data"]["summary"]["definitions"], 1);
  assert_eq!(check_summary["data"]["definitions"], serde_json::json!([]));

  let mut weak_summary_options = weak_options;
  weak_summary_options.summary_only = true;
  let weak_summary_json =
    type_coverage::format_weak_types_json(&weak_summary_options, &snapshot).expect("weak summary JSON should format");
  let weak_summary: serde_json::Value = serde_json::from_str(&weak_summary_json).expect("weak summary JSON should parse");
  assert_eq!(weak_summary["data"]["summary"]["definitions"], 1);
  assert_eq!(weak_summary["data"]["definitions"], serde_json::json!([]));
}

#[test]
fn analyze_weak_types_entry_finds_schema_and_code_hits() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: std::collections::HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("demo"),
      list(vec![]),
      list(vec![leaf("assert-type"), leaf("x"), leaf(":dynamic")]),
      leaf("nil"),
    ]),
    schema: fn_schema_annotation(SchemaKind::Fn, 1, false).into(),
    ffi: None,
  };

  let row =
    type_coverage::analyze_weak_types_entry("app.main", "demo", &entry, &type_coverage::WeakTypeKind::all()).expect("should find hits");
  let kinds = row.occurrences.iter().map(|item| item.kind).collect::<Vec<_>>();
  let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

  assert!(kinds.contains(&type_coverage::WeakTypeKind::SchemaDynamic), "kinds: {kinds:?}");
  assert!(kinds.contains(&type_coverage::WeakTypeKind::CodeDynamic), "kinds: {kinds:?}");
  assert!(kinds.contains(&type_coverage::WeakTypeKind::CodeNil), "kinds: {kinds:?}");
  assert!(details.contains(&"schema-dynamic:arg"), "details: {details:?}");
  assert!(details.contains(&"schema-dynamic:return"), "details: {details:?}");
  assert!(details.contains(&"code-dynamic:assert-type"), "details: {details:?}");
  assert!(details.contains(&"code-nil:literal"), "details: {details:?}");
}

#[test]
fn analyze_weak_types_entry_classifies_nil_branches_and_schema_rest() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: std::collections::HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("branchy"),
      list(vec![]),
      list(vec![leaf("if"), leaf("flag"), leaf("nil"), leaf("nil")]),
    ]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
      return_type: Arc::new(CalcitTypeAnnotation::Bool),
      fn_kind: SchemaKind::Fn,
      rest_type: Some(calcit::calcit::DYNAMIC_TYPE.clone()),
      features: Arc::new(HashSet::new()),
    }))
    .into(),
    ffi: None,
  };

  let row = type_coverage::analyze_weak_types_entry("app.main", "branchy", &entry, &type_coverage::WeakTypeKind::all())
    .expect("should find hits");
  let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

  assert!(details.contains(&"schema-dynamic:rest"), "details: {details:?}");
  assert!(details.contains(&"code-nil:if-then"), "details: {details:?}");
  assert!(details.contains(&"code-nil:if-else"), "details: {details:?}");
}

#[test]
fn analyze_weak_types_classifies_only_returned_nil_as_declared_unit_debt() {
  let unit_entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("unit-step"),
      list(vec![]),
      list(vec![leaf("do"), leaf("nil"), leaf("nil")]),
    ]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))
    .into(),
    ffi: None,
  };
  let unit_row = type_coverage::analyze_weak_types_entry(
    "app.main",
    "unit-step",
    &unit_entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
  )
  .expect("unit nil occurrences");
  assert_eq!(
    unit_row.occurrences[0].intent,
    type_coverage::WeakTypeIntent::Unresolved,
    "an intermediate Nil does not inherit the function return contract"
  );
  assert_eq!(
    unit_row.occurrences[1].intent,
    type_coverage::WeakTypeIntent::DeclaredUnit,
    "the returned Nil is identified as violating the Unit contract"
  );

  let single_do_entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("single-unit-step"),
      list(vec![]),
      list(vec![leaf("do"), leaf("nil")]),
    ]),
    schema: unit_entry.schema.clone(),
    ffi: None,
  };
  let single_do_row = type_coverage::analyze_weak_types_entry(
    "app.main",
    "single-unit-step",
    &single_do_entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
  )
  .expect("single-expression do nil occurrence");
  assert_eq!(
    single_do_row.occurrences[0].intent,
    type_coverage::WeakTypeIntent::DeclaredUnit,
    "the sole expression in do is its return position"
  );

  let unit_macro_entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![leaf("defn"), leaf("explicit-unit"), list(vec![]), list(vec![leaf(";nil")])]),
    schema: unit_entry.schema.clone(),
    ffi: None,
  };
  let unit_macro_row = type_coverage::analyze_weak_types_entry(
    "app.main",
    "explicit-unit",
    &unit_macro_entry,
    &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
  )
  .expect("explicit ;nil occurrence");
  assert_eq!(unit_macro_row.occurrences[0].detail, "code-nil:nil-macro:literal");
  assert_eq!(unit_macro_row.occurrences[0].intent, type_coverage::WeakTypeIntent::DeclaredUnit);

  let quoted_nil_entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![
      leaf("defn"),
      leaf("nil-code"),
      list(vec![]),
      list(vec![leaf("quote"), leaf("nil")]),
    ]),
    schema: unit_entry.schema.clone(),
    ffi: None,
  };
  assert!(
    type_coverage::analyze_weak_types_entry(
      "app.main",
      "nil-code",
      &quoted_nil_entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
    )
    .is_none(),
    "quoted Nil is code data rather than a runtime nil value"
  );

  let empty_unit_entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: list(vec![leaf("defn"), leaf("implicit-unit"), list(vec![])]),
    schema: unit_entry.schema,
    ffi: None,
  };
  assert!(
    type_coverage::analyze_weak_types_entry(
      "app.main",
      "implicit-unit",
      &empty_unit_entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
    )
    .is_none(),
    "an empty Unit function should not need an explicit nil form"
  );
}

#[test]
fn analyze_weak_types_entry_classifies_nested_schema_dynamic_shapes() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: std::collections::HashSet::new(),
    code: list(vec![leaf("defn"), leaf("nested"), list(vec![]), leaf("x")]),
    schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::List(calcit::calcit::DYNAMIC_TYPE.clone()))],
      return_type: Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        calcit::calcit::DYNAMIC_TYPE.clone(),
      )),
      fn_kind: SchemaKind::Fn,
      rest_type: Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(
        calcit::calcit::CalcitFnTypeAnnotation {
          open_reason: Default::default(),
          cases: Default::default(),
          guard: None,
          runtime_arity: None,
          generics: Arc::new(vec![]),
          where_bounds: Arc::new(vec![]),
          arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
          return_type: Arc::new(CalcitTypeAnnotation::Bool),
          fn_kind: SchemaKind::Fn,
          rest_type: None,
          features: Arc::new(HashSet::new()),
        },
      )))),
      features: Arc::new(HashSet::new()),
    }))
    .into(),
    ffi: None,
  };

  let row = type_coverage::analyze_weak_types_entry("app.main", "nested", &entry, &type_coverage::WeakTypeKind::all())
    .expect("should find hits");
  let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

  assert!(details.contains(&"schema-dynamic:arg:list-item"), "details: {details:?}");
  assert!(details.contains(&"schema-dynamic:return:map-value"), "details: {details:?}");
  assert!(details.contains(&"schema-dynamic:rest:fn-arg"), "details: {details:?}");
}

#[test]
fn analyze_weak_types_entry_classifies_non_fn_composite_root_shapes() {
  let entry = snapshot::CodeEntry {
    doc: "".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: std::collections::HashSet::new(),
    code: leaf("demo"),
    schema: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(calcit::calcit::DYNAMIC_TYPE.clone())),
    )),
    ffi: None,
  };

  let row = type_coverage::analyze_weak_types_entry("app.main", "map-root", &entry, &type_coverage::WeakTypeKind::all())
    .expect("should find hits");
  let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

  assert!(details.contains(&"schema-dynamic:root:map-value:list-item"), "details: {details:?}");
}

#[test]
fn affected_test_selection_uses_transitive_compiled_dependencies() {
  let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  builtins::effects::init_effects_states();
  injection::inject_platform_apis();

  let namespace = format!("app.test-metadata-{}", std::process::id());
  let snippet = format!("ns {namespace}\n\ndefn add (a b)\n  + a b\n\ndefn consumer ()\n  add 1 2\n\ndefn unrelated () nil");
  let mut project = snapshot::Snapshot::default();
  project.files.insert(
    namespace.clone(),
    snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
  );
  let file = project.files.get_mut(&namespace).expect("test namespace should exist");
  file.defs.get_mut("add").expect("add should exist").tests.push(snapshot::TestEntry {
    name: "direct".to_owned(),
    code: list(vec![leaf("assert="), leaf("3"), list(vec![leaf("add"), leaf("1"), leaf("2")])]),
    tags: HashSet::new(),
    expect_trap: None,
  });
  file
    .defs
    .get_mut("consumer")
    .expect("consumer should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "transitive".to_owned(),
      code: list(vec![leaf("assert="), leaf("3"), list(vec![leaf("consumer")])]),
      tags: HashSet::new(),
      expect_trap: None,
    });
  file
    .defs
    .get_mut("unrelated")
    .expect("unrelated should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "must-not-run".to_owned(),
      code: list(vec![leaf("raise"), leaf("|unrelated-test-ran")]),
      tags: HashSet::new(),
      expect_trap: None,
    });
  for (core_ns, core_file) in &cached_core_snapshot().files {
    project.files.insert(core_ns.clone(), core_file.clone());
  }

  let options = TestCommand {
    target: None,
    entry: None,
    ns: None,
    definition: None,
    name: None,
    tag: vec![],
    exclude_tag: vec![],
    affected: vec![format!("{namespace}/add")],
    backend: "native".to_owned(),
    list: false,
    fail_fast: false,
    require_match: false,
    summary_only: false,
    format: "human".to_owned(),
  };
  let project_namespaces = HashSet::from([namespace]);
  run_tests(&options, &project, &project_namespaces).expect("only direct and transitive tests should run");
}

#[test]
fn default_test_scope_excludes_core_and_dependency_namespaces() {
  let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  builtins::effects::init_effects_states();
  injection::inject_platform_apis();

  let namespace = format!("app.default-test-scope-{}", std::process::id());
  let snippet = format!("ns {namespace}\n\ndefn local () nil");
  let mut project = snapshot::Snapshot::default();
  project.files.insert(
    namespace.clone(),
    snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
  );
  project
    .files
    .get_mut(&namespace)
    .expect("project namespace should exist")
    .defs
    .get_mut("local")
    .expect("local should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "project-test".to_owned(),
      code: leaf("true"),
      tags: HashSet::new(),
      expect_trap: None,
    });

  let mut core = cached_core_snapshot().clone();
  core
    .files
    .get_mut("calcit.core")
    .expect("calcit.core should exist")
    .defs
    .get_mut("assert")
    .expect("calcit.core/assert should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "must-not-run-by-default".to_owned(),
      code: list(vec![leaf("raise"), leaf("|core-test-ran")]),
      tags: HashSet::new(),
      expect_trap: None,
    });
  for (core_ns, core_file) in core.files {
    project.files.insert(core_ns, core_file);
  }

  let default_options = TestCommand {
    target: None,
    entry: None,
    ns: None,
    definition: None,
    name: None,
    tag: vec![],
    exclude_tag: vec![],
    affected: vec![],
    backend: "native".to_owned(),
    list: false,
    fail_fast: false,
    require_match: false,
    summary_only: false,
    format: "human".to_owned(),
  };
  let project_namespaces = HashSet::from([namespace]);
  run_tests(&default_options, &project, &project_namespaces).expect("default scope should run only the project test");

  let explicit_core_options = TestCommand {
    target: Some("calcit.core/assert".to_owned()),
    name: Some("must-not-run-by-default".to_owned()),
    ..default_options
  };
  let error =
    run_tests(&explicit_core_options, &project, &project_namespaces).expect_err("an explicitly scoped core test should still run");
  assert!(error.contains("1 test(s) failed"), "unexpected error: {error}");
}

#[test]
fn test_filters_can_exclude_tags_and_require_a_match() {
  let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  builtins::effects::init_effects_states();
  injection::inject_platform_apis();

  let namespace = format!("app.test-filter-{}", std::process::id());
  let snippet = format!("ns {namespace}\n\ndefn fast () true\n\ndefn slow () true");
  let mut project = snapshot::Snapshot::default();
  project.files.insert(
    namespace.clone(),
    snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
  );
  let file = project.files.get_mut(&namespace).expect("test namespace should exist");
  file
    .defs
    .get_mut("fast")
    .expect("fast should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "fast-guard".to_owned(),
      code: leaf("true"),
      tags: HashSet::from([EdnTag::new("fast")]),
      expect_trap: None,
    });
  file
    .defs
    .get_mut("slow")
    .expect("slow should exist")
    .tests
    .push(snapshot::TestEntry {
      name: "slow-guard".to_owned(),
      code: list(vec![leaf("raise"), leaf("|slow-test-ran")]),
      tags: HashSet::from([EdnTag::new("slow")]),
      expect_trap: None,
    });
  for (core_ns, core_file) in &cached_core_snapshot().files {
    project.files.insert(core_ns.clone(), core_file.clone());
  }

  let options = TestCommand {
    target: None,
    entry: None,
    ns: None,
    definition: None,
    name: None,
    tag: vec![],
    exclude_tag: vec!["slow".to_owned()],
    affected: vec![],
    backend: "native".to_owned(),
    list: false,
    fail_fast: false,
    require_match: false,
    summary_only: false,
    format: "human".to_owned(),
  };
  let project_namespaces = HashSet::from([namespace]);
  run_tests(&options, &project, &project_namespaces).expect("excluded slow test should not run");

  let missing_options = TestCommand {
    tag: vec!["missing".to_owned()],
    require_match: true,
    ..options
  };
  let error = run_tests(&missing_options, &project, &project_namespaces).expect_err("missing selection should fail when required");
  assert_eq!(error, "No tests matched the requested selection");
}

#[test]
fn summary_test_report_omits_rows_and_tracks_executed_count() {
  let tests = vec![RunnableTest {
    namespace: "app.main".to_owned(),
    definition: "demo".to_owned(),
    name: "guard".to_owned(),
    synthetic_definition: "&calcit:test:0".to_owned(),
    code: leaf("true"),
    tags: HashSet::new(),
    expect_trap: None,
  }];
  let report = make_test_report("run", &tests, 1, 0, 1.5, true, vec![]);
  assert_eq!(report.detail, "summary");
  assert_eq!(report.selected, 1);
  assert_eq!(report.executed, 1);
  assert!(report.tests.is_empty());
}

#[test]
fn expect_trap_tests_pass_on_matching_trap_and_fail_on_normal_return_or_mismatch() {
  let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  builtins::effects::init_effects_states();
  injection::inject_platform_apis();

  let run_case = |suffix: &str, test_entry: snapshot::TestEntry| -> Result<(), String> {
    let namespace = format!("app.expect-trap-{suffix}-{}", std::process::id());
    let mut project = snapshot::Snapshot::default();
    let mut entry = snapshot::CodeEntry::from_code(Cirru::List(vec![leaf("defn"), leaf("demo"), Cirru::List(vec![]), leaf("1")]));
    let test_name = test_entry.name.clone();
    entry.tests = vec![test_entry];
    let mut file = snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: Cirru::List(vec![leaf("ns"), leaf(&namespace)]),
      },
      defs: HashMap::new(),
    };
    file.defs.insert("demo".to_owned(), entry);
    project.files.insert(namespace.clone(), file);
    for (core_ns, core_file) in &cached_core_snapshot().files {
      project.files.insert(core_ns.clone(), core_file.clone());
    }
    let project_namespaces = HashSet::from([namespace.clone()]);
    run_tests(
      &TestCommand {
        target: Some(format!("{namespace}/demo")),
        entry: None,
        ns: None,
        definition: None,
        name: Some(test_name),
        tag: vec![],
        exclude_tag: vec![],
        affected: vec![],
        backend: "native".to_owned(),
        list: false,
        fail_fast: false,
        require_match: true,
        summary_only: true,
        format: "human".to_owned(),
      },
      &project,
      &project_namespaces,
    )
  };

  run_case(
    "any",
    snapshot::TestEntry {
      name: "traps-any".to_owned(),
      code: Cirru::List(vec![leaf("raise"), leaf("|boom-any")]),
      tags: HashSet::new(),
      expect_trap: Some(String::new()),
    },
  )
  .expect("expect-trap true should pass when test traps");

  run_case(
    "sub",
    snapshot::TestEntry {
      name: "traps-substring".to_owned(),
      code: Cirru::List(vec![leaf("raise"), leaf("|boom-substring")]),
      tags: HashSet::new(),
      expect_trap: Some("substring".to_owned()),
    },
  )
  .expect("expect-trap substring should pass when trap message contains substring");

  run_case(
    "ok",
    snapshot::TestEntry {
      name: "unexpected-success".to_owned(),
      code: leaf("42"),
      tags: HashSet::new(),
      expect_trap: Some("boom".to_owned()),
    },
  )
  .expect_err("expect-trap should fail when test returns normally");

  run_case(
    "wrong",
    snapshot::TestEntry {
      name: "wrong-message".to_owned(),
      code: Cirru::List(vec![leaf("raise"), leaf("|other-failure")]),
      tags: HashSet::new(),
      expect_trap: Some("expected-text".to_owned()),
    },
  )
  .expect_err("expect-trap should fail when trap message does not contain expected substring");

  run_case(
    "compile",
    snapshot::TestEntry {
      name: "compile-error".to_owned(),
      code: Cirru::List(vec![leaf("nonexistent-symbol-xyz")]),
      tags: HashSet::new(),
      expect_trap: Some(String::new()),
    },
  )
  .expect_err("expect-trap should still fail on compile/preprocess errors");
}

#[test]
fn split_cli_and_script_args_handles_script_mode_dash_dash_and_subcommands() {
  use std::ffi::OsString;

  let to_os = |items: &[&str]| -> Vec<OsString> { items.iter().map(OsString::from).collect() };

  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["--script", "foo.cirru", "--foo", "bar", "-n", "3", "--help"])),
    (
      to_os(&["--script", "foo.cirru"]),
      Some(to_os(&["--foo", "bar", "-n", "3", "--help"])),
    )
  );

  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["--script", "--entry", "cli", "foo.cirru", "--help"])),
    (to_os(&["--script", "--entry", "cli", "foo.cirru"]), Some(to_os(&["--help"])),)
  );

  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["--script", "foo.cirru"])),
    (to_os(&["--script", "foo.cirru"]), Some(to_os(&[])))
  );

  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["-q", "foo.cirru", "--", "--foo", "bar", "--help"])),
    (to_os(&["-q", "foo.cirru"]), Some(to_os(&["--foo", "bar", "--help"])))
  );

  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["--", "a", "b"])),
    (to_os(&[]), Some(to_os(&["a", "b"])))
  );

  // Subcommand `--` must stay untouched for argh subcommand parsing.
  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["--tips-level", "none", "eval", "--", "-1"])),
    (to_os(&["--tips-level", "none", "eval", "--", "-1"]), None)
  );
  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["cirru", "parse-edn", "--", "-"])),
    (to_os(&["cirru", "parse-edn", "--", "-"]), None)
  );

  // Plain direct run keeps default `get-args` behavior (`None` override).
  assert_eq!(
    dispatch::split_cli_and_script_args(&to_os(&["foo.cirru"])),
    (to_os(&["foo.cirru"]), None)
  );
}
