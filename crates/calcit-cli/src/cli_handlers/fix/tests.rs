//! Unit tests for `calcit fix` handlers.

use super::core_migrations::*;
use super::named_constructor::*;
use super::refactor::*;
use super::report::*;
use super::strict_workflow::*;
use super::surface_rules::*;
use super::*;
use crate::cli_handlers::common::markdown_cirru_section;
use calcit_core::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTrait, CalcitTypeAnnotation, SchemaKind};
use cirru_parser::Cirru;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

fn leaf(value: &str) -> Cirru {
  Cirru::leaf(value)
}

#[test]
fn strict_verification_requires_both_process_and_report_success() {
  // This is a transport invariant; no Calcit test can inject a child report.
  let passed = serde_json::json!({"data":{"status":"passed"},"diagnostics":[]});
  for (succeeded, report, expected) in [
    (true, passed.clone(), "passed"),
    (false, passed, "failed"),
    (true, serde_json::json!({"data":{"status":"failed"},"diagnostics":[]}), "failed"),
    (
      true,
      serde_json::json!({"data":{"status":"passed"},"diagnostics":[{"severity":"error"}]}),
      "failed",
    ),
  ] {
    let bytes = serde_json::to_vec(&report).unwrap();
    let result = strict_workflow_verification_result("entry:default", succeeded, &bytes, b"");
    assert_eq!(result.status, expected);
    assert_eq!(result.report, report, "valid child reports retain their details");
  }
  for stdout in [
    b"".as_slice(),
    b"macro-log\n{}",
    b"{}{}",
    b"null",
    b"{}",
    b"{\"data\":null,\"diagnostics\":[]}",
  ] {
    let result = strict_workflow_verification_result("entry:default", true, stdout, b"child-stderr");
    assert_eq!(result.status, "failed", "zero exit cannot authorize invalid output");
    assert_eq!(result.report["diagnostics"][0]["code"], "E_WORKFLOW_OUTPUT");
    assert_eq!(result.report["diagnostics"][0]["severity"], "error");
    assert_eq!(result.report["diagnostics"][0]["stderr"], "child-stderr");
    assert!(
      result.report["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("entry:default")
    );
  }
}

#[test]
fn splice_fix_source_decodes_the_replacement_sequence() {
  let replacement = serde_json::json!({
    "$type": "splice",
    "value": [["println", "working"], ["finish", "value"]],
  });
  let node = fix_source_json_to_cirru(&replacement).expect("splice replacement should decode");
  assert_eq!(
    node,
    Cirru::List(vec![
      Cirru::List(vec![leaf("println"), leaf("working")]),
      Cirru::List(vec![leaf("finish"), leaf("value")]),
    ])
  );
  let section = markdown_cirru_section(3, "After", &node, 0).expect("splice replacement should render");
  assert!(section.contains("### After\n"));
  assert!(section.contains("```cirru\n"));
  assert!(section.contains("println working"));
  assert!(section.contains("finish value"));
}

#[test]
fn preserves_source_qualifier_for_exact_removed_api_migration() {
  assert_eq!(
    migration_for_source_leaf("core/&tuple:enum"),
    Some((Some("core/&enum:definition".to_owned()), "core/&enum:definition".to_owned()))
  );
}

#[test]
fn removed_data_fix_is_derived_from_the_current_diagnostic() {
  let metadata = fix_rule_metadata(REMOVED_DATA_API_RULE);
  assert_eq!(metadata.diagnostic_code, "E_REMOVED_DATA_API");
  assert_eq!(metadata.evidence_source, "current-diagnostic");
  assert_eq!(metadata.lifecycle, "current-semantics");
  assert!(!metadata.source_version_required);
}

#[test]
fn retired_enum_predicates_are_not_data_api_migrations() {
  assert_eq!(migration_for_source_leaf("tuple?"), None);
  assert_eq!(migration_for_source_leaf("tuple-enum"), None);
}

#[test]
fn warning_coordinate_can_identify_a_call_or_a_leaf() {
  let code = Cirru::List(vec![leaf("do"), Cirru::List(vec![leaf("tuple-enum"), leaf("value")])]);
  assert_eq!(resolve_fix_target(&code, &[1]), Some((vec![1, 0], "tuple-enum".to_owned())));
  assert_eq!(resolve_fix_target(&code, &[1, 0]), Some((vec![1, 0], "tuple-enum".to_owned())));
}

#[test]
fn generated_operation_carries_path_and_expected_leaf() {
  let suggestion = FixSuggestion {
    rule_id: "removed-data-api-v1",
    diagnostic_code: "E_REMOVED_DATA_API",
    semantic_layer: "surface",
    source_file: "calcit.cirru".to_owned(),
    definition: "app.main/main!".to_owned(),
    path: "code@3.0".to_owned(),
    fingerprint: "md5:test".to_owned(),
    origin_chain: vec![],
    original: Value::Null,
    replacement: Value::Null.into(),
    applicability: "machine-applicable",
    message: String::new(),
    target_path: vec![3, 0],
    operation: Some(FixOperation::ReplaceLeaf {
      original: "tuple-enum".to_owned(),
      replacement: "enum-definition".to_owned(),
    }),
  };
  let operations = suggestion_operations(&suggestion);
  assert_eq!(
    operations,
    vec![vec![
      "tree",
      "replace",
      "app.main/main!",
      "--path",
      "@3.0",
      "--expect",
      "quote tuple-enum",
      "--code",
      "quote enum-definition",
    ]]
  );
}

#[test]
fn redundant_do_is_found_only_in_variadic_sequence_positions() {
  let code = Cirru::List(vec![
    leaf("defn"),
    leaf("demo"),
    Cirru::List(vec![]),
    Cirru::List(vec![leaf("do"), leaf("a"), leaf("b")]),
    Cirru::List(vec![
      leaf("if"),
      leaf("ready?"),
      Cirru::List(vec![leaf("do"), leaf("c"), leaf("d")]),
      leaf("e"),
    ]),
    Cirru::List(vec![
      leaf("let"),
      Cirru::List(vec![]),
      Cirru::List(vec![leaf("do"), leaf("f"), leaf("g")]),
    ]),
    Cirru::List(vec![
      leaf("quote"),
      Cirru::List(vec![leaf("fn"), Cirru::List(vec![]), Cirru::List(vec![leaf("do"), leaf("h")])]),
    ]),
    Cirru::List(vec![
      leaf("defmacro"),
      leaf("pack"),
      Cirru::List(vec![]),
      Cirru::List(vec![leaf("do"), leaf("i"), leaf("j")]),
    ]),
    Cirru::List(vec![
      leaf("let[]"),
      Cirru::List(vec![]),
      Cirru::List(vec![]),
      Cirru::List(vec![leaf("do"), leaf("k"), leaf("l")]),
    ]),
  ]);
  let mut paths = Vec::new();
  collect_redundant_do_paths(&code, &mut Vec::new(), &mut paths);
  assert_eq!(paths, vec![vec![3], vec![5, 2], vec![8, 3]]);
}

#[test]
fn redundant_do_operation_deletes_the_head_then_splices_the_body() {
  let suggestion = FixSuggestion {
    rule_id: "redundant-do-v1",
    diagnostic_code: "FIX_REDUNDANT_DO",
    semantic_layer: "surface",
    source_file: "calcit.cirru".to_owned(),
    definition: "app.main/demo".to_owned(),
    path: "code@3".to_owned(),
    fingerprint: "md5:test".to_owned(),
    origin_chain: vec![],
    original: Value::Null,
    replacement: Some(Value::Null),
    applicability: "machine-applicable",
    message: String::new(),
    target_path: vec![3],
    operation: Some(FixOperation::SpliceDo),
  };
  assert_eq!(
    suggestion_operations(&suggestion),
    vec![
      vec!["tree", "delete", "app.main/demo", "--path", "@3.0", "--expect", "quote do"],
      vec!["tree", "unwrap", "app.main/demo", "--path", "@3"],
    ]
  );
}

#[test]
fn constructor_replacement_keeps_argument_order() {
  let suggestion = FixSuggestion {
    rule_id: "named-enum-constructor-v1",
    diagnostic_code: "FIX_NAMED_ENUM_CONSTRUCTOR",
    semantic_layer: "surface",
    source_file: "calcit.cirru".to_owned(),
    definition: "app.main/demo".to_owned(),
    path: "code@3".to_owned(),
    fingerprint: "md5:test".to_owned(),
    origin_chain: vec![],
    original: Value::Null,
    replacement: Some(Value::Null),
    applicability: "machine-applicable",
    message: String::new(),
    target_path: vec![3],
    operation: Some(FixOperation::ReplaceNode {
      original: "%:: Result :ok value".to_owned(),
      replacement: "Result :ok value".to_owned(),
    }),
  };
  assert_eq!(
    suggestion_operations(&suggestion),
    vec![vec![
      "tree",
      "replace",
      "app.main/demo",
      "--path",
      "@3",
      "--expect",
      "quote $ %:: Result :ok value",
      "--code",
      "quote $ Result :ok value",
    ]]
  );
}

#[test]
fn local_nominal_name_is_treated_as_shadowed() {
  let code = Cirru::List(vec![
    leaf("defn"),
    leaf("demo"),
    Cirru::List(vec![leaf("Result")]),
    Cirru::List(vec![leaf("%::"), leaf("Result"), leaf(":ok")]),
  ]);
  let mut shadowed = std::collections::HashSet::new();
  collect_potential_local_bindings(&code, &mut shadowed);
  assert!(prototype_is_shadowed("Result", &shadowed));
  assert!(!prototype_is_shadowed("app.schema/Result", &shadowed));
}

#[test]
fn legacy_struct_pairs_are_flattened_for_direct_construction() {
  let items = vec![
    leaf("%{}"),
    leaf("Person"),
    Cirru::List(vec![leaf(":name"), leaf("name")]),
    Cirru::List(vec![leaf(":age"), leaf("age")]),
  ];
  assert_eq!(
    legacy_constructor_replacement(&items, NominalKind::Struct),
    Some(Cirru::List(vec![
      leaf("Person"),
      leaf(":name"),
      leaf("name"),
      leaf(":age"),
      leaf("age")
    ]))
  );
  assert_eq!(
    legacy_constructor_replacement(&[leaf("%{}"), leaf("Person"), leaf("dynamic-fields")], NominalKind::Struct),
    None
  );
}

#[test]
fn equivalent_readable_constructors_converge_to_the_same_current_tree() {
  let snapshot = super::load_snapshot(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/fix-command.cirru"))
    .expect("fix fixture should load");
  let legacy = Cirru::List(vec![leaf("%::"), leaf("FixPersonChoice"), leaf(":none")]);
  let current = Cirru::List(vec![leaf("FixPersonChoice"), leaf(":none")]);
  let shadowed = std::collections::HashSet::new();
  let kinds = [NominalKind::Enum];

  let scope = ConstructorScope {
    snapshot: &snapshot,
    namespace: "fix-command.main",
    shadowed: &shadowed,
    kinds: &kinds,
    macro_body: false,
  };

  let normalized_legacy = rewrite_named_constructor_tree(&legacy, 0, &scope, false, false);
  let normalized_current = rewrite_named_constructor_tree(&current, 0, &scope, false, false);

  assert_eq!(normalized_legacy, current);
  assert_eq!(normalized_current, current);
}

#[test]
fn legacy_struct_requires_complete_unique_declared_fields() {
  let snapshot = super::load_snapshot(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/fix-command.cirru"))
    .expect("fix fixture should load");
  let complete = vec![
    leaf("%{}"),
    leaf("FixPerson"),
    Cirru::List(vec![leaf(":name"), leaf("name")]),
    Cirru::List(vec![leaf(":age"), leaf("age")]),
  ];
  assert!(struct_fields_are_complete(&snapshot, "fix-command.main", "FixPerson", &complete));
  assert!(!struct_fields_are_complete(
    &snapshot,
    "fix-command.main",
    "FixPerson",
    &complete[..3]
  ));

  let duplicate = vec![
    leaf("%{}"),
    leaf("FixPerson"),
    Cirru::List(vec![leaf(":name"), leaf("first")]),
    Cirru::List(vec![leaf(":name"), leaf("second")]),
    Cirru::List(vec![leaf(":age"), leaf("age")]),
  ];
  assert!(!struct_fields_are_complete(&snapshot, "fix-command.main", "FixPerson", &duplicate));
}

#[test]
fn quoted_binding_shapes_do_not_suppress_real_migrations() {
  let code = Cirru::List(vec![
    leaf("defn"),
    leaf("demo"),
    Cirru::List(vec![]),
    Cirru::List(vec![
      leaf("quote"),
      Cirru::List(vec![leaf("fn"), Cirru::List(vec![leaf("Result")]), leaf("Result")]),
    ]),
  ]);
  let mut shadowed = std::collections::HashSet::new();
  collect_potential_local_bindings(&code, &mut shadowed);
  assert!(!shadowed.contains("Result"));
}

#[test]
fn conflicting_suggestions_for_one_source_node_are_rejected() {
  let mut suggestions = BTreeMap::new();
  let key = ("app.main".to_owned(), "main!".to_owned(), vec![3, 0]);
  let first = FixSuggestion {
    rule_id: "removed-data-api-v1",
    diagnostic_code: "E_REMOVED_DATA_API",
    semantic_layer: "surface",
    source_file: "calcit.cirru".to_owned(),
    definition: "app.main/main!".to_owned(),
    path: "code@3.0".to_owned(),
    fingerprint: "md5:test".to_owned(),
    origin_chain: vec![],
    original: Value::Null,
    replacement: Some(Value::String("enum-definition".to_owned())),
    applicability: "machine-applicable",
    message: String::new(),
    target_path: vec![3, 0],
    operation: Some(FixOperation::ReplaceLeaf {
      original: "tuple-enum".to_owned(),
      replacement: "enum-definition".to_owned(),
    }),
  };
  insert_fix_suggestion(&mut suggestions, key.clone(), first.clone()).expect("first suggestion should insert");
  insert_fix_suggestion(&mut suggestions, key.clone(), first.clone()).expect("identical duplicate should be idempotent");

  let mut conflicting = first;
  conflicting.operation = Some(FixOperation::ReplaceLeaf {
    original: "tuple-enum".to_owned(),
    replacement: "enum?".to_owned(),
  });
  let error = insert_fix_suggestion(&mut suggestions, key, conflicting).expect_err("conflicting overlap should fail");

  assert!(error.contains("overlap at app.main/main! @3.0"), "error: {error}");
  assert_eq!(suggestions.len(), 1);
}

#[test]
fn schema_reference_rewrite_only_changes_loaded_type_refs() {
  let schema = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("app.schema/Order"), Arc::new(vec![])));
  let (rewritten, count) =
    rewrite_loaded_schema_type_references(schema, "app.main", "app.schema", "Order", "Purchase").expect("rewrite TypeRef");
  assert_eq!(count, 1);
  assert!(matches!(
    rewritten.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "app.schema/Purchase" && args.is_empty()
  ));

  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Order")));
  let (unchanged, count) =
    rewrite_loaded_schema_type_references(generic.clone(), "app.schema", "app.schema", "Order", "Purchase").expect("preserve TypeVar");
  assert_eq!(count, 0);
  assert_eq!(unchanged, generic);
}

#[test]
fn schema_reference_rewrite_changes_resolved_trait_bounds() {
  let direct_trait = Arc::new(CalcitTrait::new_reference("app.schema/Show"));
  let schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![Arc::new(CalcitTrait::new_reference("app.schema/Show"))]),
    }]),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      Arc::new(CalcitTypeAnnotation::trait_bound(direct_trait)),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(std::collections::HashSet::new()),
  })));

  let (rewritten, count) =
    rewrite_loaded_schema_type_references(schema, "app.main", "app.schema", "Show", "Display").expect("rewrite trait bound");
  let CalcitTypeAnnotation::Fn(signature) = rewritten.as_ref() else {
    panic!("rewritten schema should remain a function");
  };
  let trait_def = &signature.where_bounds[0].traits[0];
  assert_eq!(count, 2);
  assert_eq!(trait_def.name.ref_str(), "Display");
  assert_eq!(trait_def.definition_ref.as_deref(), Some("app.schema/Display"));
  assert!(matches!(signature.arg_types[0].as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"));
  assert!(signature.arg_types[1].single_trait().is_some_and(
    |trait_def| trait_def.name.ref_str() == "Display" && trait_def.definition_ref.as_deref() == Some("app.schema/Display")
  ));
}

#[test]
fn macro_diagnostic_capture_distinguishes_project_compile_time_logs_and_deduplicates_by_source() {
  use calcit_core::calcit::{Calcit, GENERATED_DEF, NodeLocation};
  use calcit_core::call_stack::CallStackList;
  use calcit_core::runner::macro_capability::with_compile_time_macro_context;
  use calcit_core::runner::preprocess::set_project_namespaces;
  use std::collections::HashSet;

  let _lock = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  let _program_guard = calcit_core::program::lock_program_test_state();
  set_project_namespaces(&HashSet::from(["app.main".to_owned()]));
  let loc_a = NodeLocation::new(Arc::from("app.main"), Arc::from("caller-a"), Arc::from(vec![1_u16]));
  let loc_b = NodeLocation::new(Arc::from("app.main"), Arc::from("caller-b"), Arc::from(vec![2_u16]));
  let loc_generated = NodeLocation::new(Arc::from("app.main"), Arc::from(GENERATED_DEF), Arc::from(vec![0_u16]));
  let declared = Arc::new(HashSet::new());

  let _output_guard = crate::ProgramOutputGuard::new(true, true);
  let _capture_guard = crate::injection::MacroDiagnosticCaptureGuard::new();

  // 1. General program output outside any macro is silenced, not captured.
  crate::injection::stdout_println(vec![Calcit::Str("general-output".into())], &CallStackList::default()).unwrap();

  // 2. Non-project macro (dependency or core) is not captured.
  with_compile_time_macro_context(Arc::from("dep.macros/m"), declared.clone(), Some(loc_a.clone()), || {
    crate::injection::stderr_println(vec![Calcit::Str("dep-macro".into())], &CallStackList::default())
  })
  .unwrap();

  // 3. Unlocatable macro (None or GENERATED_DEF) is not captured.
  with_compile_time_macro_context(Arc::from("app.main/m"), declared.clone(), None, || {
    crate::injection::stdout_println(vec![Calcit::Str("no-loc".into())], &CallStackList::default())
  })
  .unwrap();
  with_compile_time_macro_context(Arc::from("app.main/m"), declared.clone(), Some(loc_generated), || {
    crate::injection::stdout_println(vec![Calcit::Str("gen-loc".into())], &CallStackList::default())
  })
  .unwrap();

  // 5. Locatable compile-time project macro diagnostics are captured and deduplicated by (macro, location, message).
  for _ in 0..3 {
    with_compile_time_macro_context(Arc::from("app.main/m1"), declared.clone(), Some(loc_a.clone()), || {
      crate::injection::stdout_println(vec![Calcit::Str("same-msg".into())], &CallStackList::default())
    })
    .unwrap();
  }
  with_compile_time_macro_context(Arc::from("app.main/m1"), declared.clone(), Some(loc_b), || {
    crate::injection::stderr_println(vec![Calcit::Str("same-msg".into())], &CallStackList::default())
  })
  .unwrap();
  with_compile_time_macro_context(Arc::from("app.main/m2"), declared, Some(loc_a), || {
    crate::injection::stdout_println(vec![Calcit::Str("same-msg".into())], &CallStackList::default())
  })
  .unwrap();

  let summary = super::summarize_macro_diagnostics(crate::injection::take_captured_macro_diagnostics());
  assert_eq!(summary.len(), 3);
  assert_eq!(summary[0].r#macro, "app.main/m1");
  assert_eq!(summary[0].definition, "app.main/caller-a");
  assert_eq!(summary[0].path, "code@1");
  assert_eq!(summary[0].message, "same-msg");
  assert_eq!(summary[0].count, 3);
  assert_eq!(summary[1].definition, "app.main/caller-b");
  assert_eq!(summary[1].count, 1);
  assert_eq!(summary[2].r#macro, "app.main/m2");
  assert_eq!(summary[2].definition, "app.main/caller-a");
  assert_eq!(summary[2].count, 1);
}

#[test]
fn redundant_hint_fn_v1_unwraps_the_fn_wrapper_in_callback_position() {
  use calcit_core::call_stack::CallStackList;
  use calcit_core::program;
  use calcit_core::runner::preprocess::{clear_redundant_hint_sites, ensure_ns_def_compiled, set_project_namespaces};
  use std::cell::RefCell;
  use std::collections::HashSet;

  let _lock = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  let _program_guard = program::lock_program_test_state();
  clear_redundant_hint_sites();

  let file_ns = "tests.fix_redundant_the_fn";
  let app_code = r#"
ns tests.fix_redundant_the_fn

defn apply-num (f x)
  fn-type $ Fn (Fn Number (-> Number)) Number (-> Number)
  f x

defn redundant-caller ()
  fn-type $ Fn (-> Number)
  apply-num
    the (Fn Number (-> Number)) $ fn (x) (&+ x 1)
    , 5
"#;

  let mut snap = calcit_core::load_core_snapshot().expect("embedded core");
  let app_file = calcit_core::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(file_ns, "redundant-caller", &warnings, &CallStackList::default()).expect("compile redundant-caller");

  let selected = vec![(file_ns.to_owned(), "redundant-caller".to_owned())];
  let suggestions = plan_redundant_hint_fn_fixes(&snap, "calcit.cirru", &selected).expect("plan redundant-hint-fn-v1");
  clear_redundant_hint_sites();

  assert_eq!(suggestions.len(), 1, "expected 1 unwrap suggestion, got: {suggestions:?}");
  let suggestion = &suggestions[0];
  assert_eq!(suggestion.rule_id, REDUNDANT_HINT_FN_RULE);
  assert_eq!(suggestion.definition, format!("{file_ns}/redundant-caller"));
  assert_eq!(suggestion.target_path, vec![4, 1]);
  match suggestion.operation.as_ref() {
    Some(FixOperation::ReplaceNode { original, replacement }) => {
      assert!(original.contains("the"), "original should be `the` wrapper: {original}");
      assert!(
        replacement.contains("fn") && !replacement.contains("the"),
        "replacement should be unwrapped `fn`: {replacement}"
      );
    }
    other => panic!("expected ReplaceNode operation for `the` unwrap, got: {other:?}"),
  }
}
