use super::*;
use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTrait, SchemaKind};
use cirru_edn::EdnListView;

#[test]
fn generated_meta_definitions_carry_their_string_schema() {
  let meta = gen_meta_ns("app.$meta", "project/calcit.cirru");
  for name in ["calcit-filename", "calcit-dirname"] {
    let entry = meta.defs.get(name).expect("generated meta definition");
    assert_eq!(entry.schema.as_ref(), &CalcitTypeAnnotation::String, "{name}");
  }
}

fn parse_one(source: &str) -> Cirru {
  cirru_parser::parse(source)
    .unwrap_or_else(|error| panic!("failed to parse test Cirru `{source}`: {error}"))
    .into_iter()
    .next()
    .expect("test Cirru should contain one expression")
}

#[test]
fn definition_root_rejects_wrapped_declarations_without_inspecting_expression_bodies() {
  for head in DEFINITION_HEADS {
    let declaration = parse_one(&format!("{head} sample (n) n"));
    validate_definition_root(&declaration, "demo/sample").expect("an unwrapped declaration root");
    let wrapped = Cirru::List(vec![declaration]);
    for code in [&wrapped, &Cirru::List(vec![wrapped.clone()])] {
      let error = validate_definition_root(code, "demo/sample").expect_err("wrapped declaration root");
      assert!(error.starts_with("demo/sample: wrapped top-level definition"), "{error}");
      assert!(error.contains(&format!("`{head}`")), "{error}");
    }
  }
  for source in [
    "fn (n) (&+ n 1)",
    "quote (defn sample (n) n)",
    "def factory (fn (n) n)",
    "defn sample (n) ((fn (x) x) n)",
  ] {
    validate_definition_root(&parse_one(source), "demo/sample").expect("only declaration operators at the root are rejected");
  }
  let anonymous_call = Cirru::List(vec![parse_one("fn (n) (&+ n 1)"), Cirru::leaf("4")]);
  validate_definition_root(&anonymous_call, "demo/result").expect("an anonymous function call is an expression, not a declaration");
}

#[test]
fn defexternal_expands_to_deftrait_and_external_ffi_metadata() {
  let source = r#"defexternal QueryHost
  :target :browser
  :names $ {} (:query |querySelector)
  :writable $ #{} :text-content
  :length 'Number
  .query $ :: 'Fn $ {} (:args $ [] 'QueryHost 'String) (:return 'QueryHost)"#;
  let (code, ffi) = normalize_defexternal_code(parse_one(source), "demo/QueryHost").expect("defexternal should expand");

  let Cirru::List(items) = &code else {
    panic!("expanded code should be a list");
  };
  assert!(matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "deftrait"));
  assert!(matches!(items.get(1), Some(Cirru::Leaf(name)) if name.as_ref() == "QueryHost"));
  // members preserve declaration order: :length, .query
  assert!(
    matches!(items.get(2), Some(Cirru::List(field)) if matches!(field.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":length"))
  );
  assert!(
    matches!(items.get(3), Some(Cirru::List(method)) if matches!(method.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ".query"))
  );
  assert_eq!(items.len(), 4);

  let ffi = ffi.view_map().expect("ffi should be a map");
  assert_eq!(ffi.get(&Edn::tag("backend")), Some(&Edn::tag("js")));
  assert_eq!(ffi.get(&Edn::tag("kind")), Some(&Edn::tag("external-object")));
  assert_eq!(ffi.get(&Edn::tag("target")), Some(&Edn::tag("browser")));
  assert_eq!(
    ffi.get(&Edn::tag("writable")),
    Some(&Edn::Set(EdnSetView(HashSet::from([Edn::tag("text-content")]))))
  );
  let names = ffi.get(&Edn::tag("names")).expect("names should exist");
  let names = names.view_map().expect("names should be a map");
  assert_eq!(names.get(&Edn::tag("query")), Some(&Edn::str("querySelector")));
}

#[test]
fn defexternal_keeps_bare_and_quoted_requires_clause() {
  for head in ["requires", "'requires"] {
    let source = format!("defexternal KeyEvent\n  :target :browser\n  {head} EventHost\n  :key 'String");
    let (code, _) = normalize_defexternal_code(parse_one(&source), "demo/KeyEvent").expect("defexternal should expand");
    let Cirru::List(items) = &code else {
      panic!("expanded code should be a list");
    };
    assert!(
      items.iter().any(|item| matches!(
        item,
        Cirru::List(clause)
          if matches!(clause.first(), Some(Cirru::Leaf(leaf)) if leaf.as_ref() == head)
            && matches!(clause.get(1), Some(Cirru::Leaf(parent)) if parent.as_ref() == "EventHost")
      )),
      "{head} clause should be kept: {code:?}"
    );
  }
}

#[test]
fn defexternal_omits_empty_optional_metadata() {
  let source = "defexternal Bare\n  :value 'String";
  let (code, ffi) = normalize_defexternal_code(parse_one(source), "demo/Bare").expect("defexternal should expand");
  let Cirru::List(items) = &code else {
    panic!("expanded code should be a list");
  };
  assert_eq!(items.len(), 3);
  let ffi = ffi.view_map().expect("ffi should be a map");
  assert!(ffi.get(&Edn::tag("target")).is_none());
  assert!(ffi.get(&Edn::tag("names")).is_none());
  assert!(ffi.get(&Edn::tag("writable")).is_none());
}

#[test]
fn defexternal_rejects_unknown_target_and_backend() {
  let target_error = normalize_defexternal_code(parse_one("defexternal T\n  :target :deno\n  :value 'String"), "demo/T")
    .expect_err("unknown target should fail");
  assert!(target_error.contains("unknown `defexternal` `:target`"), "error: {target_error}");

  let backend_error = normalize_defexternal_code(parse_one("defexternal T\n  :backend :native\n  :value 'String"), "demo/T")
    .expect_err("explicit backend should fail");
  assert!(backend_error.contains("does not accept `:backend`"), "error: {backend_error}");
}

#[test]
fn defexternal_rejects_missing_members_and_duplicate_target() {
  let empty = normalize_defexternal_code(parse_one("defexternal T\n  :target :node"), "demo/T").expect_err("members required");
  assert!(empty.contains("at least one field or method"), "error: {empty}");

  let duplicate = normalize_defexternal_code(
    parse_one("defexternal T\n  :target :node\n  :target :browser\n  :value 'String"),
    "demo/T",
  )
  .expect_err("duplicate target should fail");
  assert!(duplicate.contains("more than once"), "error: {duplicate}");
}

#[test]
fn defexternal_rejects_surplus_option_or_member_values() {
  let target = normalize_defexternal_code(parse_one("defexternal T\n  :target :browser :node\n  :value 'String"), "demo/T")
    .expect_err("surplus target values should fail");
  assert!(target.contains("expects exactly one value"), "error: {target}");

  let member = normalize_defexternal_code(parse_one("defexternal T\n  :value 'String 'Unexpected"), "demo/T")
    .expect_err("surplus member values should fail");
  assert!(member.contains("expects exactly one value"), "error: {member}");
}

#[test]
fn defexternal_conflicts_with_explicit_ffi_metadata() {
  let ffi = Edn::Map(EdnMapView(HashMap::from_iter([(Edn::tag("backend"), Edn::tag("js"))])));
  let error = normalize_entry_external(parse_one("defexternal T\n  :value 'String"), Some(ffi), "demo/T")
    .expect_err("explicit ffi should conflict");
  assert!(error.contains("remove the explicit `:ffi`"), "error: {error}");
}

#[test]
fn defexternal_union_expands_to_defunion_and_external_union_ffi_metadata() {
  let source = r#"defexternal-union BufferSource (:target :browser)
  ArrayBufferHost Float32ArrayHost Uint8ArrayHost"#;
  let (code, ffi) = normalize_defexternal_union_code(parse_one(source), "demo/BufferSource").expect("defexternal-union should expand");

  let Cirru::List(items) = &code else {
    panic!("expanded code should be a list");
  };
  assert!(matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defunion"));
  assert!(matches!(items.get(1), Some(Cirru::Leaf(name)) if name.as_ref() == "BufferSource"));
  assert!(matches!(items.get(2), Some(Cirru::Leaf(m)) if m.as_ref() == "ArrayBufferHost"));
  assert!(matches!(items.get(3), Some(Cirru::Leaf(m)) if m.as_ref() == "Float32ArrayHost"));
  assert!(matches!(items.get(4), Some(Cirru::Leaf(m)) if m.as_ref() == "Uint8ArrayHost"));
  assert_eq!(items.len(), 5);

  let ffi = ffi.view_map().expect("ffi should be a map");
  assert_eq!(ffi.get(&Edn::tag("backend")), Some(&Edn::tag("js")));
  assert_eq!(ffi.get(&Edn::tag("kind")), Some(&Edn::tag("external-union")));
  assert_eq!(ffi.get(&Edn::tag("target")), Some(&Edn::tag("browser")));

  // Inline form and omitted :target
  let inline_source = "defexternal-union NodeSource (:target :node) StreamHost BufferHost";
  let (inline_code, inline_ffi) =
    normalize_defexternal_union_code(parse_one(inline_source), "demo/NodeSource").expect("inline defexternal-union");
  let Cirru::List(inline_items) = &inline_code else {
    panic!("inline code should be a list");
  };
  assert_eq!(inline_items.len(), 4);
  assert_eq!(inline_ffi.view_map().unwrap().get(&Edn::tag("target")), Some(&Edn::tag("node")));

  let untargeted = "defexternal-union AnyJsSource\n  HostA HostB";
  let (_, untargeted_ffi) =
    normalize_defexternal_union_code(parse_one(untargeted), "demo/AnyJsSource").expect("untargeted defexternal-union");
  let untargeted_ffi = untargeted_ffi.view_map().unwrap();
  assert_eq!(untargeted_ffi.get(&Edn::tag("kind")), Some(&Edn::tag("external-union")));
  assert!(untargeted_ffi.get(&Edn::tag("target")).is_none());
}

#[test]
fn defexternal_union_rejects_invalid_target_options_arity_and_explicit_ffi() {
  for bad_target in [":native", ":wasm", ":deno"] {
    let err = normalize_defexternal_union_code(
      parse_one(&format!("defexternal-union U (:target {bad_target})\n  HostA HostB")),
      "demo/U",
    )
    .expect_err("non-JS target should fail");
    assert!(
      err.contains("only supports `:browser` or `:node`"),
      "unexpected error for {bad_target}: {err}"
    );
  }

  let dup_target = normalize_defexternal_union_code(
    parse_one("defexternal-union U (:target :browser) (:target :node)\n  HostA HostB"),
    "demo/U",
  )
  .expect_err("duplicate target should fail");
  assert!(dup_target.contains("more than once"), "error: {dup_target}");

  let bad_backend = normalize_defexternal_union_code(parse_one("defexternal-union U (:backend :js)\n  HostA HostB"), "demo/U")
    .expect_err("explicit backend should fail");
  assert!(bad_backend.contains("does not accept `:backend`"), "error: {bad_backend}");

  let too_few = normalize_defexternal_union_code(parse_one("defexternal-union U (:target :browser)\n  HostA"), "demo/U")
    .expect_err("single member should fail");
  assert!(too_few.contains("at least two member types"), "error: {too_few}");

  let ffi = Edn::Map(EdnMapView(HashMap::from_iter([(Edn::tag("backend"), Edn::tag("js"))])));
  let conflict = normalize_entry_external(
    parse_one("defexternal-union U (:target :browser)\n  HostA HostB"),
    Some(ffi),
    "demo/U",
  )
  .expect_err("explicit ffi should conflict");
  assert!(conflict.contains("remove the explicit `:ffi`"), "error: {conflict}");
}

#[test]
fn binary_code_entry_normalizes_defexternal_schema_and_ffi() {
  let raw = RawCodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: vec![],
    code: parse_one("defexternal QueryHost\n  :target :browser\n  :value 'String"),
    schema: None,
    ffi: None,
  };
  let entry = raw.into_code_entry("demo/QueryHost").expect("binary entry should normalize");
  assert!(
    matches!(entry.code, Cirru::List(ref items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "deftrait")),
    "binary code should expand to deftrait"
  );
  assert!(
    matches!(
      entry.schema.as_ref(),
      CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::TraitDef)
    ),
    "binary schema should canonicalize to the trait marker, got {:?}",
    entry.schema
  );
  assert!(entry.ffi.is_some(), "binary ffi metadata should be generated");
}

#[test]
fn defexternal_canonicalizes_write_schema_to_trait_marker() {
  let code = parse_one("defexternal T\n  :value 'String");
  let schema = normalize_schema_for_code(&code, &DYNAMIC_TYPE);
  assert!(
    matches!(
      schema.as_ref(),
      CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::TraitDef)
    ),
    "defexternal should canonicalize to the trait marker"
  );
}

#[test]
fn validate_defexternal_shorthand_accepts_valid_and_rejects_invalid() {
  validate_defexternal_shorthand(&parse_one("defexternal T\n  :value 'String"), "demo/T").expect("valid shorthand should pass");
  validate_defexternal_shorthand(&parse_one("deftrait T (.x :fn)"), "demo/T")
    .expect("non-shorthand code should be ignored without validation");
  let error = validate_defexternal_shorthand(&parse_one("defexternal T\n  :target :deno\n  :value 'String"), "demo/T")
    .expect_err("invalid target should fail at the edit boundary");
  assert!(error.contains("unknown `defexternal` `:target`"), "error: {error}");
}

#[test]
fn code_entry_json_round_trip_preserves_nested_function_schema() {
  let fn_schema = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![Arc::new(CalcitTrait::new_reference("Show"))]),
    }]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  });
  let entry = CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: Cirru::leaf("nil"),
    schema: Arc::new(CalcitTypeAnnotation::Ref(
      Arc::new(CalcitTypeAnnotation::Fn(fn_schema)),
      Default::default(),
    )),
    ffi: None,
  };

  let encoded = serde_json::to_string(&entry).expect("code entry should serialize");
  let restored: CodeEntry = serde_json::from_str(&encoded).expect("code entry should deserialize");

  assert_eq!(
    schema_annotation_to_edn(restored.schema.as_ref()),
    schema_annotation_to_edn(entry.schema.as_ref())
  );
}

#[test]
fn verification_profiles_round_trip_with_declared_order() {
  let fixture_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/add.cirru");
  let content = fs::read_to_string(fixture_path).expect("fixture should load");
  let data = cirru_edn::parse(&content).expect("fixture should parse");
  let mut snapshot = load_snapshot_data(&data, fixture_path).expect("fixture snapshot should load");
  snapshot.verification.profiles.insert(
    "release".to_owned(),
    VerificationProfile {
      entries: vec!["default".to_owned()],
      checks: vec![VerificationCheckKind::Strict],
      on_failure: VerificationFailurePolicy::Continue,
    },
  );
  snapshot
    .verification
    .host_requirements
    .insert("node".to_owned(), ">=24.0.0".to_owned());
  snapshot.verification.external_gates.push("yarn build".to_owned());

  let rendered = render_snapshot_content(&snapshot).expect("verification profile should render");
  assert!(rendered.contains(":verification"));
  assert!(rendered.contains(":schema-version 1"));
  assert!(rendered.contains(":host-requirements"));
  assert!(rendered.contains(":node |>=24.0.0"));
  assert!(rendered.contains(":external-gates"));
  let parsed = cirru_edn::parse(&rendered).expect("rendered snapshot should parse");
  let restored =
    load_snapshot_data(&parsed, concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/add.cirru")).expect("rendered snapshot should load");
  assert_eq!(restored.verification, snapshot.verification);
}

#[test]
fn snapshot_load_error_names_source_and_compact_recovery_path() {
  let root = std::env::temp_dir().join(format!("calcit-legacy-snapshot-recovery-{}", std::process::id()));
  fs::create_dir_all(&root).expect("create legacy snapshot fixture directory");
  let snapshot_path = root.join("calcit.cirru");
  let compact_path = root.join("compact.cirru");
  fs::write(&snapshot_path, "legacy full snapshot").expect("write full snapshot marker");
  fs::write(&compact_path, "compact snapshot").expect("write compact snapshot marker");

  let error = load_snapshot_data(&Edn::Nil, snapshot_path.to_str().expect("utf-8 temp path"))
    .expect_err("invalid legacy snapshot data should fail with recovery guidance");

  assert!(error.contains(snapshot_path.to_str().unwrap()), "error: {error}");
  assert!(error.contains(compact_path.to_str().unwrap()), "error: {error}");
  assert!(error.contains("calcit calcit.cirru edit format"), "error: {error}");
  assert!(error.contains("calcit calcit.cirru --check-only"), "error: {error}");

  fs::remove_dir_all(root).expect("remove legacy snapshot fixture directory");
}

#[test]
fn compact_snapshot_filename_is_rejected_with_migration_commands() {
  let error = load_snapshot_data(&Edn::Nil, "compact.cirru").expect_err("retired snapshot filename should fail before parsing");

  assert!(error.contains("filename `compact.cirru` is retired"), "error: {error}");
  assert!(error.contains("calcit.cirru"), "error: {error}");
  assert!(error.contains("calcit calcit.cirru edit format"), "error: {error}");
  assert!(
    error.contains("published Calcit 0.13.48 release is the final release"),
    "error: {error}"
  );
}

fn revision_test_entry(tags: &[&str]) -> CodeEntry {
  CodeEntry {
    doc: "revision test".to_owned(),
    examples: vec![Cirru::List(vec![Cirru::leaf("inc"), Cirru::leaf("1")])],
    tests: vec![TestEntry {
      name: "returns-answer".to_owned(),
      code: Cirru::List(vec![Cirru::leaf("assert="), Cirru::leaf("42"), Cirru::leaf("answer")]),
      tags: [EdnTag::new("unit")].into_iter().collect(),
      expect_trap: None,
    }],
    tags: tags.iter().map(|tag| EdnTag::new(*tag)).collect(),
    code: Cirru::List(vec![Cirru::leaf("def"), Cirru::leaf("answer"), Cirru::leaf("42")]),
    schema: Arc::new(CalcitTypeAnnotation::Number),
    ffi: None,
  }
}

#[test]
fn definition_revision_is_stable_and_covers_persisted_fields() {
  let entry = revision_test_entry(&["public", "demo"]);
  let reordered_tags = revision_test_entry(&["demo", "public"]);
  let revision = definition_revision(&entry).expect("revision should render");

  assert_eq!(
    revision,
    definition_revision(&reordered_tags).expect("tag order should not affect revision")
  );
  assert!(revision.starts_with("md5:"));

  let mut changed = entry.clone();
  changed.doc.push('!');
  assert_ne!(revision, definition_revision(&changed).expect("changed revision should render"));

  let mut changed = entry.clone();
  changed.code = Cirru::List(vec![Cirru::leaf("def"), Cirru::leaf("answer"), Cirru::leaf("43")]);
  assert_ne!(
    revision,
    definition_revision(&changed).expect("changed code revision should render")
  );

  let mut changed = entry;
  changed.tests[0].code = Cirru::List(vec![Cirru::leaf("assert="), Cirru::leaf("43"), Cirru::leaf("answer")]);
  assert_ne!(
    revision,
    definition_revision(&changed).expect("changed test revision should render")
  );
}

#[test]
fn definition_revision_supports_leaf_examples_and_tests() {
  let mut entry = revision_test_entry(&["public"]);
  entry.examples = vec![Cirru::leaf("literal-example")];
  entry.tests[0].code = Cirru::leaf("run-test");

  let revision = definition_revision(&entry).expect("leaf code entries should have a revision");

  assert!(revision.starts_with("md5:"));
  entry.tests[0].code = Cirru::leaf("run-other-test");
  assert_ne!(
    revision,
    definition_revision(&entry).expect("changed leaf test should have a revision")
  );
}

#[test]
fn code_entry_tests_round_trip_through_edn() {
  let entry = revision_test_entry(&["public"]);
  let edn = Edn::from(&entry);
  let decoded = CodeEntry::try_from(edn).expect("CodeEntry tests should deserialize");
  assert_eq!(decoded.tests, entry.tests);

  let trap_any = TestEntry {
    name: "traps-any".to_owned(),
    code: Cirru::List(vec![Cirru::leaf("raise"), Cirru::leaf("|boom")]),
    tags: HashSet::new(),
    expect_trap: Some(String::new()),
  };
  let trap_any_edn = Edn::from(&trap_any);
  assert_eq!(
    TestEntry::try_from(trap_any_edn).expect("expect-trap true should round-trip"),
    trap_any
  );

  let trap_msg = TestEntry {
    name: "traps-msg".to_owned(),
    code: Cirru::List(vec![Cirru::leaf("raise"), Cirru::leaf("|boom")]),
    tags: HashSet::new(),
    expect_trap: Some("boom".to_owned()),
  };
  let trap_msg_edn = Edn::from(&trap_msg);
  assert_eq!(
    TestEntry::try_from(trap_msg_edn).expect("expect-trap string should round-trip"),
    trap_msg
  );
}

#[test]
fn code_entry_rejects_duplicate_test_names() {
  let test = TestEntry {
    name: "duplicate".to_owned(),
    code: Cirru::leaf("nil"),
    tags: HashSet::new(),
    expect_trap: None,
  };
  let edn = Edn::struct_from_pairs(
    "CodeEntry",
    &[
      (EdnTag::new("doc"), Edn::Str(Arc::from(""))),
      (EdnTag::new("examples"), Edn::List(EdnListView(vec![]))),
      (
        EdnTag::new("tests"),
        Edn::List(EdnListView(vec![Edn::from(&test), Edn::from(&test)])),
      ),
      (EdnTag::new("code"), Cirru::leaf("nil").into()),
    ],
  );
  let error = CodeEntry::try_from(edn).expect_err("duplicate test names should be rejected");
  assert!(error.contains("duplicate test name `duplicate`"), "unexpected error: {error}");
}

#[test]
fn code_entry_rejects_malformed_ffi_metadata() {
  let make_entry = |ffi| {
    Edn::struct_from_pairs(
      "CodeEntry",
      &[
        (EdnTag::new("doc"), Edn::Str(Arc::from(""))),
        (EdnTag::new("examples"), Edn::List(EdnListView(vec![]))),
        (EdnTag::new("code"), Cirru::leaf("nil").into()),
        (EdnTag::new("ffi"), ffi),
      ],
    )
  };

  let error = CodeEntry::try_from(make_entry(Edn::str("browser"))).expect_err("scalar ffi metadata should be rejected");
  assert!(error.contains("ffi metadata to be a map or struct"), "unexpected error: {error}");

  let malformed_map = Edn::map_from_iter([(Edn::str("target"), Edn::tag("browser"))]);
  let error = CodeEntry::try_from(make_entry(malformed_map)).expect_err("non-tag ffi keys should be rejected");
  assert!(error.contains("ffi map keys to be tags"), "unexpected error: {error}");
}

#[test]
fn test_names_reject_surrounding_whitespace() {
  let error = validate_test_names([" stable-name "], "CodeEntry.tests").expect_err("whitespace must be rejected");
  assert!(error.contains("leading or trailing whitespace"), "unexpected error: {error}");
}

use std::fs;

#[test]
fn normalizes_simple_quoted_tokens_to_pipe_prefix() {
  let input = "{} (:a \"|&\") (:b \"|56px\") (:c \"|hello-world\")";
  let nodes = cirru_parser::parse(input).expect("input should parse");
  let output_node = normalize_pipe_prefixed_leaf(nodes[0].to_owned());
  let output = cirru_parser::format(std::slice::from_ref(&output_node), true.into()).expect("output should format");
  assert_eq!(output.trim(), "{} (:a |&) (:b |56px) (:c |hello-world)");
}

#[test]
fn normalizes_all_quote_prefixed_leaves_from_ast() {
  let input = "{} (:a \"|hello world\") (:b \"|line\\nfeed\") (:c \"|x(y)\")";
  let nodes = cirru_parser::parse(input).expect("input should parse");
  let output_node = normalize_pipe_prefixed_leaf(nodes[0].to_owned());
  let output = cirru_parser::format(std::slice::from_ref(&output_node), true.into()).expect("output should format");

  let nodes = cirru_parser::parse(&output).expect("normalized output should still be parseable");
  let Cirru::List(root_items) = &nodes[0] else {
    panic!("expected one root list");
  };

  for pair in root_items.iter().skip(1) {
    let Cirru::List(pair_items) = pair else {
      continue;
    };
    if pair_items.len() < 2 {
      continue;
    }
    let Cirru::Leaf(value) = &pair_items[1] else {
      continue;
    };
    assert!(
      value.starts_with('|'),
      "expected string leaf to be normalized to pipe-prefix in AST, got: {value}"
    );
  }
}

#[test]
fn test_examples_field_parsing() {
  // 读取实际的 calcit-core.cirru 文件
  let core_file_content =
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to read calcit-core.cirru");

  // 直接解析为 EDN
  let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");

  // 解析为 Snapshot
  let snapshot: Snapshot = load_snapshot_data(&edn_data, "calcit-core.cirru").expect("Failed to parse snapshot");

  // 验证文件存在
  assert!(snapshot.files.contains_key("calcit.core"));

  let core_file = &snapshot.files["calcit.core"];

  // 验证我们添加了 examples 的函数
  let functions_with_examples = vec![
    ("+", 2),
    ("-", 2),
    ("*", 6),
    ("/", 2),
    ("map", 2),
    ("filter", 2),
    ("first", 3),
    ("count", 2),
    ("concat", 1),
    ("inc", 2),
    ("reduce", 1), // 原本就有的，只有1个example
  ];

  println!("Verifying examples in calcit-core.cirru:");
  for (func_name, expected_count) in functions_with_examples {
    if let Some(func_def) = core_file.defs.get(func_name) {
      println!("  {}: {} examples", func_name, func_def.examples.len());
      assert_eq!(
        func_def.examples.len(),
        expected_count,
        "Function '{func_name}' should have {expected_count} examples"
      );
    } else {
      panic!("Function '{func_name}' not found in calcit.core");
    }
  }
}

#[test]
fn test_code_entry_with_examples() {
  // 创建一个带有 examples 的 CodeEntry
  let examples = vec![
    Cirru::List(vec![Cirru::leaf("add"), Cirru::leaf("1"), Cirru::leaf("2")]),
    Cirru::List(vec![Cirru::leaf("add"), Cirru::leaf("10"), Cirru::leaf("20")]),
  ];

  let code_entry = CodeEntry {
    doc: "Test function".to_string(),
    code: Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf("add"),
      Cirru::List(vec![Cirru::leaf("a"), Cirru::leaf("b")]),
      Cirru::List(vec![Cirru::leaf("+"), Cirru::leaf("a"), Cirru::leaf("b")]),
    ]),
    examples,
    tests: vec![],
    tags: HashSet::new(),
    schema: {
      let schema_edn = schema_cirru_to_edn(Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")]),
        Cirru::List(vec![Cirru::leaf(":name"), Cirru::leaf("'add")]),
        Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":number")]),
      ]));
      CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema_edn)
        .map(|s| std::sync::Arc::new(CalcitTypeAnnotation::Fn(std::sync::Arc::new(s))))
        .unwrap_or_else(|| DYNAMIC_TYPE.clone())
    },
    ffi: None,
  };

  // 验证 examples 字段
  assert_eq!(code_entry.examples.len(), 2);

  // 验证第一个 example
  if let Cirru::List(list) = &code_entry.examples[0] {
    assert_eq!(list.len(), 3);
    if let Cirru::Leaf(s) = &list[0] {
      assert_eq!(&**s, "add");
    }
  }

  // 转换为 EDN 再转换回来，验证序列化/反序列化
  let edn: Edn = code_entry.into();
  let parsed_entry: CodeEntry = edn.try_into().expect("Failed to parse CodeEntry from EDN");

  assert_eq!(parsed_entry.examples.len(), 2);

  // 验证解析后的第一个 example
  if let Cirru::List(list) = &parsed_entry.examples[0] {
    assert_eq!(list.len(), 3);
    if let Cirru::Leaf(s) = &list[0] {
      assert_eq!(&**s, "add");
    }
  }

  println!("✅ CodeEntry with examples test passed!");
}

#[test]
fn test_code_entry_tags_field_defaults_and_round_trip() {
  let entry_edn = Edn::struct_from_pairs(
    "CodeEntry",
    &[
      ("doc".into(), Edn::str("tagged def")),
      ("examples".into(), Edn::List(EdnListView(vec![]))),
      ("code".into(), Cirru::leaf("x").into()),
      ("schema".into(), Edn::tag("dynamic")),
    ],
  );
  let parsed: CodeEntry = entry_edn.try_into().expect("missing tags should default to empty set");
  assert!(parsed.tags.is_empty());

  let mut tagged = parsed.clone();
  tagged.tags.insert(EdnTag::new("smoke"));
  tagged.tags.insert(EdnTag::new("doc"));

  let serialized = Edn::from(&tagged);
  let Edn::Struct(struct_value) = &serialized else {
    panic!("expected CodeEntry struct");
  };
  assert!(struct_value.pairs.iter().any(|(k, _)| k.ref_str() == "tags"));

  let reloaded: CodeEntry = serialized.try_into().expect("tags should round-trip");
  assert_eq!(reloaded.tags, tagged.tags);

  let mut external = tagged.clone();
  external.ffi = Some(Edn::map_from_iter([
    (Edn::tag("backend"), Edn::tag("js")),
    (Edn::tag("kind"), Edn::tag("external-object")),
  ]));
  let external_serialized = Edn::from(&external);
  let external_reloaded: CodeEntry = external_serialized.try_into().expect("ffi metadata should round-trip");
  assert_eq!(external_reloaded.ffi, external.ffi);

  let empty_serialized = Edn::from(&parsed);
  let Edn::Struct(empty_struct) = &empty_serialized else {
    panic!("expected CodeEntry struct");
  };
  assert!(!empty_struct.pairs.iter().any(|(k, _)| k.ref_str() == "tags"));
}

#[test]
fn test_parse_schema_data_valid_and_invalid() {
  let valid = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")]),
    Cirru::List(vec![Cirru::leaf(":name"), Cirru::leaf("'demo")]),
    Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
    Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":dynamic")]),
  ]);
  assert!(parse_schema_data(&valid).is_ok());

  let missing_return = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")]),
    Cirru::List(vec![Cirru::leaf(":name"), Cirru::leaf("'demo")]),
    Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
  ]);
  assert!(parse_schema_data(&missing_return).is_ok());

  let invalid_edn = Cirru::List(vec![Cirru::leaf("~"), Cirru::leaf("x")]);
  assert!(parse_schema_data(&invalid_edn).is_err());
}

#[test]
fn legacy_optional_is_found_in_type_positions_only() {
  let parse = |text: &str| cirru_parser::parse(text).expect("parse cirru")[0].to_owned();
  for (code, found) in [
    ("defstruct Box (:value $ quote $ Optional Number)", Some("Optional Number")),
    (
      "defenum Choice (:maybe $ quote $ calcit.core/Optional String)",
      Some("calcit.core/Optional String"),
    ),
    ("fn (x) (fn-type $ Fn (Optional Bool) (-> String)) x", Some("Optional Bool")),
    ("assert-type x $ quote $ Optional Number", Some("Optional Number")),
    ("decode-map-as m $ :: 'Optional 'String", Some(":: 'Optional 'String")),
    ("assert-type x $ :optional :number", Some(":optional :number")),
    // A member named `:optional` is not a type; a legacy type inside one still is.
    ("defstruct Box (:optional :bool)", None),
    ("defenum Mode (:optional :number)", None),
    ("defstruct Box (:value (:optional :number))", Some(":optional :number")),
    // A struct field default value is data, not a type.
    ("defstruct Box (:value 'Map (:optional 1))", None),
    // A tag in runtime data and an ordinary call are not types.
    ("{} (:optional 1)", None),
    ("Optional 1", None),
    ("defmacro m (x) (quote $ {} (:optional $ [] 'SyntaxList))", None),
  ] {
    let node = parse(code);
    let rendered = find_legacy_optional_in_code(&node).map(render_cirru_inline);
    assert_eq!(rendered.as_deref(), found, "{code}");
  }
  let schema = parse("Fn (Optional T) (-> $ Option T)");
  assert_eq!(
    find_legacy_optional_in_type(&schema).map(render_cirru_inline).as_deref(),
    Some("Optional T")
  );
  for contract in [
    "Macro $ {} (:required $ [] 'Syntax) (:optional $ [] 'SyntaxList)",
    "Macro (:required $ [] Syntax) (:optional $ Expr Dynamic) (:expansion $ Expr Dynamic)",
  ] {
    assert_eq!(find_legacy_optional_in_type(&parse(contract)), None, "{contract}");
  }
  let legacy_in_macro = parse("Macro (:required $ [] Syntax) (:expansion $ Expr $ Optional Number)");
  assert!(find_legacy_optional_in_type(&legacy_in_macro).is_some());

  let hits = vec!["app.main/f :schema `Optional Number`".to_owned()];
  let error = legacy_optional_type_error(&hits, "calcit.cirru").expect_err("hits fail the load");
  assert!(error.starts_with("[E_LEGACY_SYNTAX]") && error.contains("app.main/f :schema") && error.contains("Option<T>"));
  assert!(legacy_optional_type_error(&[], "calcit.cirru").is_ok());
}

#[test]
fn test_validate_schema_for_write() {
  // Schema parsing must not observe another test's temporary core registry.
  let _guard = crate::program::lock_program_test_state();
  let valid = parse_one(":: :fn $ {} (:args ([] :string)) (:return :bool)");
  assert!(validate_schema_for_write(&valid).is_ok(), "valid schema should pass");

  let valid_async = parse_one(":: :fn $ {} (:args ([])) (:return :string) (:async true)");
  assert!(validate_schema_for_write(&valid_async).is_ok(), "async schema should pass");
  let invalid_async = parse_one(":: :fn $ {} (:args ([])) (:return :string) (:async :yes)");
  assert_eq!(
    validate_schema_for_write(&invalid_async).expect_err("invalid async marker should fail"),
    "`:async` must be `true` or `false`"
  );

  let parsed_async = parse_schema_annotation_for_write(&valid_async).expect("async schema should parse");
  assert!(
    matches!(parsed_async.as_ref(), CalcitTypeAnnotation::Fn(signature) if signature.is_async_invocation()),
    "schema writer must preserve explicit async invocation"
  );

  let valid_with_where = parse_one(":: :fn $ {} (:generics ([] 'T)) (:args ([] 'T)) (:where {} ('T Show)) (:return :string)");
  assert!(
    validate_schema_for_write(&valid_with_where).is_ok(),
    "schema with :where should pass"
  );

  let wrapped_macro = Cirru::List(vec![
    Cirru::leaf("::"),
    Cirru::leaf(":macro"),
    Cirru::List(vec![
      Cirru::leaf("{}"),
      Cirru::List(vec![
        Cirru::leaf(":args"),
        Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf(":dynamic")]),
      ]),
      Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":dynamic")]),
    ]),
  ]);
  assert!(
    validate_schema_for_write(&wrapped_macro).is_ok(),
    "wrapped macro schema should pass"
  );

  let ref_bool = Cirru::List(vec![Cirru::leaf("::"), Cirru::leaf(":ref"), Cirru::leaf(":bool")]);
  assert!(
    validate_schema_for_write(&ref_bool).is_ok(),
    "standalone parameterized value schema should pass"
  );

  let qualified_struct = Cirru::Leaf(Arc::from("'app.schema/Store"));
  let qualified_result = validate_schema_for_write(&qualified_struct);
  assert!(
    qualified_result.is_ok(),
    "fully qualified nominal value schema should pass: {qualified_result:?}"
  );
  let qualified_annotation =
    parse_schema_annotation_for_write(&qualified_struct).expect("fully qualified nominal value schema should parse");
  assert!(matches!(
    qualified_annotation.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "app.schema/Store" && args.is_empty()
  ));
  // #2677: a bare nominal name resolves in the definition's namespace.
  let unqualified_struct = Cirru::Leaf(Arc::from("'Store"));
  assert!(validate_schema_for_write(&unqualified_struct).is_ok());
  let lowercase = Cirru::Leaf(Arc::from("'store"));
  let error = validate_schema_for_write(&lowercase).expect_err("a lowercase bare name is not a nominal type");
  assert!(error.contains("`:refer`"), "error: {error}");
  for (bare, expected) in [("'Option", "expects 1 type argument,"), ("'Result", "expects 2 type arguments")] {
    let error = validate_schema_for_write(&Cirru::Leaf(Arc::from(bare))).expect_err("a bare core generic needs its arguments");
    assert!(error.contains(expected), "error: {error}");
  }

  for (source, name, arg_count) in [(":: 'Option 'Dynamic", "Option", 1), (":: 'Result 'String 'Tag", "Result", 2)] {
    let schema = parse_one(source);
    let annotation = parse_schema_annotation_for_write(&schema)
      .unwrap_or_else(|error| panic!("core nominal short name should parse: {source}: {error}"));
    assert!(
      matches!(annotation.as_ref(), CalcitTypeAnnotation::TypeRef(parsed_name, args) if parsed_name.as_ref() == name && args.len() == arg_count),
      "unexpected annotation for {source}: {annotation}"
    );
    let queried = schema_annotation_to_edn(annotation.as_ref());
    let reparsed = parse_loaded_schema_annotation(&queried, "tests/core-nominal")
      .unwrap_or_else(|error| panic!("query-style schema should reload: {source}: {error}"));
    assert_eq!(schema_annotation_to_edn(reparsed.as_ref()), queried, "{source} should round-trip");
  }

  for source in [":: 'Option", ":: 'Option 'String 'Tag", ":: 'Result 'String"] {
    let error = validate_schema_for_write(&parse_one(source)).expect_err("wrong core nominal arity should fail");
    assert!(error.contains("expects"), "error for {source}: {error}");
  }

  // Legacy unwrapped callable maps are rejected even when they carry :kind.
  let legacy_unwrapped = parse_one("{} (:kind :fn) (:args ([] :string)) (:return :bool)");
  let error = validate_schema_for_write(&legacy_unwrapped).expect_err("legacy map should fail");
  assert!(error.contains("Legacy unwrapped callable schema"), "error: {error}");

  // Missing callable wrapper
  let no_kind = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
  ]);
  assert!(validate_schema_for_write(&no_kind).is_err(), "missing :kind should fail");

  // Unknown field
  let unknown_field = parse_one(":: :fn $ {} (:foobar :dynamic)");
  assert!(validate_schema_for_write(&unknown_field).is_err(), "unknown field should fail");

  // Bad outer callable kind.
  let bad_kind = parse_one(":: :something-else $ {}");
  assert!(validate_schema_for_write(&bad_kind).is_err(), "bad :kind value should fail");

  let repeated_kind = parse_one(":: :fn $ {} (:kind :fn) (:return :unit)");
  let error = validate_schema_for_write(&repeated_kind).expect_err("redundant inner kind should fail");
  assert!(error.contains("must not repeat `:kind`"), "error: {error}");

  // Primitive type tag leaves are now accepted.
  let leaf_string = Cirru::Leaf(Arc::from(":string"));
  assert!(validate_schema_for_write(&leaf_string).is_ok(), ":string leaf should pass");
  let parsed_leaf_string = parse_schema_annotation_for_write(&leaf_string).expect(":string leaf should parse");
  assert!(matches!(parsed_leaf_string.as_ref(), CalcitTypeAnnotation::String));
  let quoted_string = Cirru::Leaf(Arc::from("'String"));
  let parsed_quoted_string = parse_schema_annotation_for_write(&quoted_string).expect("'String leaf should parse");
  assert!(matches!(parsed_quoted_string.as_ref(), CalcitTypeAnnotation::String));
  let quoted_tag = Cirru::Leaf(Arc::from("'Tag"));
  let parsed_quoted_tag = parse_schema_annotation_for_write(&quoted_tag).expect("'Tag leaf should parse");
  assert!(matches!(parsed_quoted_tag.as_ref(), CalcitTypeAnnotation::Tag));
  let serialized_tag = parse_one(":: 'Tag");
  let parsed_serialized_tag = parse_schema_annotation_for_write(&serialized_tag).expect("serialized Tag schema should parse");
  assert!(matches!(parsed_serialized_tag.as_ref(), CalcitTypeAnnotation::Tag));

  for (legacy, replacement) in [("'Record", "'Struct"), (":record", "'Struct")] {
    let error =
      validate_schema_for_write(&Cirru::Leaf(Arc::from(legacy))).expect_err("legacy data type names must be rejected on write");
    assert!(error.contains(replacement), "error should point to {replacement}: {error}");
  }
  for retired in [":tuple", ":enum", "'Enum", "AnyEnum"] {
    let error = validate_schema_for_write(&Cirru::Leaf(Arc::from(retired))).expect_err("retired anonymous enum names must be rejected");
    assert!(
      error.contains(crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR),
      "error for {retired} should report E_REMOVED_SYNTAX: {error}"
    );
  }

  // `Tuple` is the positional type now; it needs its element types.
  let bare_tuple = validate_schema_for_write(&Cirru::Leaf(Arc::from("'Tuple"))).expect_err("bare Tuple must be rejected");
  assert!(bare_tuple.contains("element types"), "error: {bare_tuple}");
  let tuple = parse_one(":: 'Tuple 'Number 'String");
  validate_schema_for_write(&tuple).expect("applied Tuple should validate");
  assert!(matches!(
    parse_schema_annotation_for_write(&tuple).expect("Tuple schema should parse").as_ref(),
    CalcitTypeAnnotation::Tuple(items) if items.len() == 2
  ));
  // Loading rejects a bare `Tuple` too, instead of reading it as an unresolved name.
  for loaded in [Edn::Quote(Cirru::Leaf(Arc::from("Tuple"))), Edn::enum_value("Tuple", vec![])] {
    let error = parse_loaded_schema_annotation(&loaded, "tests/pair").expect_err("bare Tuple must not load");
    assert!(error.contains("element types"), "error: {error}");
  }

  // `:decode-boundary` loads only on a function from Dynamic input to a concrete return.
  let decoder = |text: &str| Edn::Quote(parse_one(text));
  parse_loaded_schema_annotation(&decoder("Fn Dynamic (-> Number) (:features :decode-boundary)"), "tests/read-n")
    .expect("a decode boundary loads");
  for (text, reason) in [
    ("Fn Number (-> Number) (:features :decode-boundary)", "contains Dynamic"),
    ("Fn Dynamic (-> Dynamic) (:features :decode-boundary)", "concrete return type"),
  ] {
    let error = parse_loaded_schema_annotation(&decoder(text), "tests/read-n").expect_err(text);
    assert!(error.contains("E_CODEC_DERIVE") && error.contains(reason), "{text}: {error}");
  }

  let nested_legacy = parse_one(":: 'List 'Record");
  let error = validate_schema_for_write(&nested_legacy).expect_err("nested legacy data type names must be rejected on write");
  assert!(error.contains("'Struct"), "nested error should point to 'Struct: {error}");
  let leaf_fn = Cirru::Leaf(Arc::from(":fn"));
  assert!(validate_schema_for_write(&leaf_fn).is_err(), "bare :fn should require a signature");
  let leaf_ref = Cirru::Leaf(Arc::from(":ref"));
  let error = validate_schema_for_write(&leaf_ref).expect_err("bare :ref should require an inner type");
  assert!(error.contains("leaves its nested type dynamic"), "error: {error}");
  let leaf_number = Cirru::Leaf(Arc::from(":number"));
  assert!(validate_schema_for_write(&leaf_number).is_ok(), ":number leaf should pass");
  let leaf_any = Cirru::Leaf(Arc::from(":any"));
  let error = validate_schema_for_write(&leaf_any).expect_err("retired :any leaf must be rejected");
  assert!(error.contains(LEGACY_TYPE_SYNTAX_CODE), "error: {error}");
  let leaf_dynamic = Cirru::Leaf(Arc::from("'Dynamic"));
  assert!(validate_schema_for_write(&leaf_dynamic).is_ok(), "'Dynamic leaf should pass");
  let leaf_boxed_any = Cirru::Leaf(Arc::from("'Any"));
  assert!(validate_schema_for_write(&leaf_boxed_any).is_ok(), "'Any leaf should pass");
  let leaf_trait = Cirru::Leaf(Arc::from(":trait"));
  assert!(validate_schema_for_write(&leaf_trait).is_ok(), ":trait leaf should pass");
  let leaf_struct = Cirru::Leaf(Arc::from(":struct"));
  assert!(validate_schema_for_write(&leaf_struct).is_ok(), ":struct leaf should pass");
  let leaf_impl = Cirru::Leaf(Arc::from(":impl"));
  assert!(validate_schema_for_write(&leaf_impl).is_ok(), ":impl leaf should pass");
  for kind in ["struct", "trait", "impl"] {
    let schema = Cirru::Leaf(Arc::from(format!(":{kind}")));
    let annotation = parse_schema_annotation_for_write(&schema).unwrap_or_else(|error| panic!(":{kind} should parse: {error}"));
    assert!(
      matches!(annotation.as_ref(), CalcitTypeAnnotation::OpenFamily(family) if family.tag_name() == kind),
      ":{kind} should keep its broad schema kind, got {annotation}"
    );
  }

  // Unknown leaf (not a known primitive type) must still fail.
  let leaf_unknown = Cirru::Leaf(Arc::from(":not-a-type"));
  assert!(validate_schema_for_write(&leaf_unknown).is_err(), "unknown leaf should fail");

  // Wrong head (still quote-wrapped - must be unwrapped by caller first)
  let quote_wrapped = Cirru::List(vec![
    Cirru::leaf("quote"),
    Cirru::List(vec![Cirru::leaf("{}"), Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")])]),
  ]);
  assert!(
    validate_schema_for_write(&quote_wrapped).is_err(),
    "quote-wrapped should fail (caller must unwrap)"
  );
}

#[test]
fn open_family_schemas_validate_and_keep_their_spelling() {
  let _guard = crate::program::lock_program_test_state();
  for name in ["AnyFn", "AnyStruct"] {
    assert!(
      validate_schema_for_write(&Cirru::leaf(name)).is_ok(),
      "{name} is a complete root schema"
    );
    let annotation = parse_loaded_schema_annotation(&Edn::Symbol(Arc::from(name)), "app.main/value").expect("open family loads");
    assert_eq!(annotation.open_family_name(), Some(name));
    let stored = schema_annotation_to_edn(annotation.as_ref());
    assert_eq!(stored, Edn::enum_value(name, vec![]), "{name} keeps its spelling as a root schema");
    let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
    entry.schema = annotation;
    let encoded = rmp_serde::to_vec(&entry).expect("open family schema serializes");
    let decoded: CodeEntry = rmp_serde::from_slice(&encoded).expect("open family schema deserializes");
    assert_eq!(decoded.schema.open_family_name(), Some(name), "{name} survives a binary round trip");
  }
}

#[test]
fn fn_open_reason_round_trips_and_leaves_the_type_unchanged() {
  let _guard = crate::program::lock_program_test_state();
  let marked = parse_one("Fn AnyStruct (-> String) (:open :reflect)");
  let canonical = crate::calcit::type_expr::desugar_type_expr(&marked).expect("compact schema desugars");
  validate_schema_for_write(&canonical).expect("canonical open schema validates");
  let mut bogus = canonical.clone();
  if let Cirru::List(items) = &mut bogus
    && let Some(Cirru::List(map)) = items.last_mut()
    && let Some(Cirru::List(open)) = map.last_mut()
  {
    open[1] = Cirru::leaf(":other");
  }
  assert!(validate_schema_for_write(&bogus).is_err(), "unknown open reason: {bogus}");
  let mut doubled = canonical.clone();
  if let Cirru::List(items) = &mut doubled
    && let Some(Cirru::List(map)) = items.last_mut()
  {
    map.push(Cirru::List(vec![Cirru::leaf(":open"), Cirru::leaf(":host")]));
  }
  assert!(validate_schema_for_write(&doubled).is_err(), "duplicate open reason: {doubled}");
  let mut on_macro = canonical;
  if let Cirru::List(items) = &mut on_macro {
    items[1] = Cirru::leaf("Macro");
  }
  let macro_error = validate_schema_for_write(&on_macro).expect_err("open reason on a Macro contract");
  assert!(macro_error.contains("only allowed on `Fn`"), "{macro_error}");
  let annotation = parse_schema_annotation_for_write(&marked).expect("open schema parses");
  let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref() else {
    panic!("expected a Fn schema, got {annotation}")
  };
  assert_eq!(signature.open_reason.0, Some(crate::calcit::FnOpenReason::Reflect));
  let plain = parse_schema_annotation_for_write(&parse_one("Fn AnyStruct (-> String)")).expect("plain schema parses");
  assert!(
    annotation.is_proven_for(&plain) && plain.is_proven_for(&annotation),
    "the open reason does not change the type relation"
  );
  assert_ne!(annotation, plain, "the open reason is part of the persisted schema");
  let with_alias_arg = |open_reason| {
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Coord"), Arc::new(vec![])))],
      open_reason,
      ..signature.as_ref().clone()
    })))
  };
  let slots = [with_alias_arg(Default::default()), with_alias_arg(signature.open_reason)];
  assert!(
    CalcitTypeAnnotation::homogeneous_tuple_item(&slots).is_some(),
    "tuple slots that differ only by an open reason stay homogeneous"
  );

  let stored = schema_annotation_to_edn(annotation.as_ref());
  let reloaded = parse_loaded_schema_annotation(&stored, "app.main/show").expect("stored schema loads");
  let CalcitTypeAnnotation::Fn(reloaded) = reloaded.as_ref() else {
    panic!("expected a Fn schema")
  };
  assert_eq!(reloaded.open_reason.0, Some(crate::calcit::FnOpenReason::Reflect));
  let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
  entry.schema = annotation.clone();
  let encoded = rmp_serde::to_vec(&entry).expect("schema serializes");
  let decoded: CodeEntry = rmp_serde::from_slice(&encoded).expect("schema deserializes");
  let CalcitTypeAnnotation::Fn(decoded) = decoded.schema.as_ref() else {
    panic!("expected a Fn schema")
  };
  assert_eq!(
    decoded.open_reason.0,
    Some(crate::calcit::FnOpenReason::Reflect),
    "survives a binary round trip"
  );
}

#[test]
fn ref_open_host_round_trips_and_open_cache_is_rejected() {
  let _guard = crate::program::lock_program_test_state();
  let marked = parse_one("Ref Dynamic (:open :host)");
  let canonical = crate::calcit::type_expr::desugar_type_expr(&marked).expect("compact ref schema desugars");
  validate_schema_for_write(&canonical).expect("canonical open ref schema validates");
  assert_eq!(
    crate::calcit::type_expr::print_type_compact(&schema_cirru_to_edn(canonical)).expect("compact prints"),
    marked
  );

  // Retired `(:open :cache)` is rejected with a clear migration error on both `Ref` and `Fn`.
  let ref_cache_err = crate::calcit::type_expr::desugar_type_expr(&parse_one("Ref Dynamic (:open :cache)"))
    .expect_err("retired Ref (:open :cache) must fail");
  assert!(
    ref_cache_err.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR),
    "expected E_REMOVED_SYNTAX, got: {ref_cache_err}"
  );
  let fn_cache_err = crate::calcit::type_expr::desugar_type_expr(&parse_one("Fn Dynamic (-> Number) (:open :cache)"))
    .expect_err("retired Fn (:open :cache) must fail");
  assert!(
    fn_cache_err.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR),
    "expected E_REMOVED_SYNTAX, got: {fn_cache_err}"
  );
  let canonical_ref_cache_err =
    validate_schema_for_write(&parse_one(":: 'Ref 'Dynamic ({} (:open :cache))")).expect_err("canonical Ref (:open :cache) must fail");
  assert!(
    canonical_ref_cache_err.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR),
    "expected E_REMOVED_SYNTAX, got: {canonical_ref_cache_err}"
  );
  let nested_ref_cache_err = parse_schema_annotation_for_write(&parse_one(":: 'List (:: 'Ref 'Dynamic ({} (:open :cache)))"))
    .expect_err("nested canonical Ref (:open :cache) must fail");
  assert!(
    nested_ref_cache_err.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR) && nested_ref_cache_err.contains("RefSafe"),
    "expected E_REMOVED_SYNTAX with Ref advice, got: {nested_ref_cache_err}"
  );
  let lowercase_ref_cache = Edn::enum_value(
    "ref",
    vec![
      Edn::tag("dynamic"),
      Edn::Map(cirru_edn::EdnMapView([(Edn::tag("open"), Edn::tag("cache"))].into_iter().collect())),
    ],
  );
  let lowercase_ref_cache_err =
    parse_loaded_schema_annotation(&lowercase_ref_cache, "app.main/*legacy").expect_err("lowercase ref (:open :cache) must fail");
  assert!(
    lowercase_ref_cache_err.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR) && lowercase_ref_cache_err.contains("RefSafe"),
    "expected Ref migration advice for lowercase ref, got: {lowercase_ref_cache_err}"
  );

  // Unknown reasons, missing inner type, and surplus clauses are rejected cleanly.
  assert!(crate::calcit::type_expr::desugar_type_expr(&parse_one("Ref (:open :host)")).is_err());
  assert!(crate::calcit::type_expr::desugar_type_expr(&parse_one("Ref Dynamic (:open :bogus)")).is_err());
  let bogus_canonical = parse_one(":: 'Ref 'Dynamic ({} (:open :bogus))");
  assert!(validate_schema_for_write(&bogus_canonical).is_err());

  let annotation = parse_schema_annotation_for_write(&marked).expect("open ref schema parses");
  assert!(matches!(
    annotation.as_ref(),
    CalcitTypeAnnotation::Ref(inner, open_reason)
      if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
        && open_reason.0 == Some(crate::calcit::FnOpenReason::Host)
  ));
  let plain = parse_schema_annotation_for_write(&parse_one("Ref Dynamic")).expect("plain dynamic ref parses");
  assert_ne!(annotation, plain, "the open reason is preserved on the persisted Ref schema");
  assert_eq!(crate::calcit::type_refs::without_open_reasons(annotation.clone()), plain);

  let stored = schema_annotation_to_storage_edn(annotation.as_ref());
  assert_eq!(stored, Edn::Quote(marked));
  let reloaded = parse_loaded_schema_annotation(&stored, "app.main/*cache").expect("stored open ref loads");
  assert_eq!(reloaded, annotation);
  let canonical_edn = schema_annotation_to_edn(annotation.as_ref());
  assert_eq!(
    parse_loaded_schema_annotation(&canonical_edn, "app.main/*cache").expect("canonical open ref loads"),
    annotation,
    "canonical_edn={canonical_edn:?}"
  );

  let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
  entry.schema = annotation.clone();
  let encoded = rmp_serde::to_vec(&entry).expect("open ref entry serializes");
  let decoded: CodeEntry = rmp_serde::from_slice(&encoded).expect("open ref entry deserializes");
  assert_eq!(decoded.schema, annotation);

  let mut snapshot = Snapshot::default();
  let mut defs = HashMap::new();
  defs.insert("*cache".to_owned(), entry);
  let mut intrinsic_entry = CodeEntry::from_code(Cirru::leaf("nil"));
  intrinsic_entry.schema = parse_schema_annotation_for_write(&parse_one("Ref Dynamic (:open :intrinsic)")).expect("parses");
  defs.insert("*reserved".to_owned(), intrinsic_entry);
  let mut any_entry = CodeEntry::from_code(Cirru::leaf("nil"));
  any_entry.schema = parse_schema_annotation_for_write(&parse_one("Ref (Map Tag AnyFn) (:open :host)")).expect("parses");
  defs.insert("*fn-registry".to_owned(), any_entry);
  snapshot.files.insert(
    "app.main".to_owned(),
    FileInSnapShot {
      ns: NsEntry {
        doc: String::new(),
        code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("app.main")]),
      },
      defs,
    },
  );
  let count = collect_open_family_count(&snapshot, &HashSet::from(["app.main".to_owned()]));
  assert_eq!((count.any_fn, count.any_struct, count.dynamic), (0, 0, 1));
  assert_eq!(count.first, Some(("app.main".to_owned(), "*reserved".to_owned())));

  let hits = collect_open_without_reason_hits(&snapshot, &HashSet::from(["app.main".to_owned()]));
  assert_eq!(hits.len(), 1);
  assert_eq!(hits[0].def, "*reserved");
  assert!(hits[0].reserved_intrinsic);
}

#[test]
fn fn_rest_spelling_hits_find_bare_rest_markers_in_schemas_only() {
  let data = cirru_edn::parse(
    r#"{} (:package |app)
  :files $ {} $ 'app.main $ %{} 'FileEntry
    :defs $ {}
      'legacy $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote $ defn legacy (& xs) xs
        :schema $ quote $ Fn Number & Number (-> Number)
      'nested $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote $ defn nested (f) f
        :schema $ quote $ Fn (Fn & String (-> Unit)) (-> Unit)
      'grouped $ %{} 'CodeEntry (:doc |) (:examples $ [])
        :code $ quote $ defn grouped (& xs)
          fn-type $ Fn & Number (-> Number)
          , xs
        :schema $ quote $ Fn (& Number) (-> Number)
    :ns $ %{} 'NsEntry (:doc |)
      :code $ quote $ ns app.main
"#,
  )
  .expect("snapshot parses");
  assert_eq!(
    collect_fn_rest_spelling_hits(&data),
    vec![
      ("app.main".to_owned(), "legacy".to_owned()),
      ("app.main".to_owned(), "nested".to_owned())
    ]
  );
}

#[test]
fn open_family_count_skips_reviewed_signatures() {
  let _guard = crate::program::lock_program_test_state();
  let mut snapshot = Snapshot::default();
  let mut defs = HashMap::new();
  for (name, schema) in [
    ("show", "Fn AnyStruct (-> String) (:open :reflect)"),
    ("dispatch", "Fn AnyStruct (Fn AnyFn $ -> Dynamic) (-> Unit)"),
    ("plain", "Fn Number (-> String)"),
    // Reserved for calcit.core: counted like an unreasoned signature.
    ("reserved", "Fn Dynamic (-> Unit) (:open :intrinsic)"),
  ] {
    let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
    entry.schema = parse_schema_annotation_for_write(&parse_one(schema)).expect("schema parses");
    defs.insert(name.to_owned(), entry);
  }
  snapshot.files.insert(
    "app.main".to_owned(),
    FileInSnapShot {
      ns: NsEntry {
        doc: String::new(),
        code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("app.main")]),
      },
      defs,
    },
  );
  let count = collect_open_family_count(&snapshot, &HashSet::from(["app.main".to_owned()]));
  assert_eq!((count.any_fn, count.any_struct, count.dynamic), (1, 1, 2));
  assert_eq!(count.first, Some(("app.main".to_owned(), "dispatch".to_owned())));
}

#[test]
fn open_families_in_unreasoned_fn_schemas_are_errors() {
  let _guard = crate::program::lock_program_test_state();
  let mut snapshot = Snapshot::default();
  let mut defs = HashMap::new();
  for (name, schema) in [
    ("show", "Fn AnyStruct (-> String) (:open :reflect)"),
    ("plain", "Fn AnyStruct (-> String)"),
    ("nested", "Fn (Fn AnyFn (-> Unit)) AnyStruct (-> Unit)"),
    ("inner-reason", "Fn (Fn AnyStruct (-> Unit) (:open :reflect)) (-> Unit)"),
    ("outer-reason", "Fn (Fn AnyFn (-> Unit)) (-> Unit) (:open :reflect)"),
    ("handlers", "Ref (Map Tag AnyFn)"),
    ("number", "Fn Number (-> String)"),
    ("intrinsic", "Fn Dynamic (-> Unit) (:open :intrinsic)"),
    ("intrinsic-any", "Fn AnyStruct (-> String) (:open :intrinsic)"),
    ("macro-input", "Macro (Expr (Fn AnyFn (-> Unit))) (-> (Expr Number))"),
    (
      "macro-reasoned",
      "Macro (Expr (Fn AnyFn (-> Unit) (:open :reflect))) (-> (Expr Number))",
    ),
  ] {
    let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
    entry.schema = parse_schema_annotation_for_write(&parse_one(schema)).expect("schema parses");
    defs.insert(name.to_owned(), entry);
  }
  snapshot.files.insert(
    "app.main".to_owned(),
    FileInSnapShot {
      ns: NsEntry {
        doc: String::new(),
        code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("app.main")]),
      },
      defs,
    },
  );
  let hits = collect_open_without_reason_hits(&snapshot, &HashSet::from(["app.main".to_owned()]));
  let found: Vec<(&str, Vec<&str>)> = hits.iter().map(|hit| (hit.def.as_str(), hit.families.clone())).collect();
  assert_eq!(
    found,
    vec![
      ("intrinsic", vec![]),
      ("intrinsic-any", vec!["AnyStruct"]),
      ("macro-input", vec!["AnyFn"]),
      ("nested", vec!["AnyFn", "AnyStruct"]),
      ("plain", vec!["AnyStruct"])
    ]
  );
  // `:intrinsic` is reserved for calcit.core, so project code gets no reason from it.
  assert!(hits[0].reserved_intrinsic && hits[1].reserved_intrinsic);
  assert!(hits[0].message().contains("reserved for calcit.core"), "{}", hits[0].message());
  assert!(hits[3].message().contains("`AnyFn`, `AnyStruct`"), "{}", hits[3].message());
}

#[test]
fn standalone_value_schema_round_trips_without_becoming_dynamic() {
  let schema_edn = Edn::enum_value("ref", vec![Edn::tag("bool")]);
  let annotation = parse_loaded_schema_annotation(&schema_edn, "tests/*flag").expect("ref<bool> should load");

  assert!(matches!(
    annotation.as_ref(),
    CalcitTypeAnnotation::Ref(inner, _) if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
  ));
  assert_eq!(
    schema_annotation_to_edn(annotation.as_ref()),
    Edn::enum_value("Ref", vec![Edn::Symbol(Arc::from("Bool"))])
  );

  let mut entry = CodeEntry::from_code(Cirru::leaf("nil"));
  entry.schema = annotation;
  let encoded = rmp_serde::to_vec(&entry).expect("value schema should serialize into binary snapshot data");
  let decoded: CodeEntry = rmp_serde::from_slice(&encoded).expect("value schema should deserialize from binary snapshot data");
  assert!(matches!(
    decoded.schema.as_ref(),
    CalcitTypeAnnotation::Ref(inner, _) if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
  ));

  let nominal_edn = Edn::Symbol(Arc::from("app.schema/Store"));
  let nominal = parse_loaded_schema_annotation(&nominal_edn, "app.schema/store").expect("qualified nominal schema should load");
  assert!(matches!(
    nominal.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "app.schema/Store" && args.is_empty()
  ));
  let stored_nominal = schema_annotation_to_edn(nominal.as_ref());
  assert_eq!(stored_nominal, Edn::enum_value("app.schema/Store", vec![]));
  let reloaded = parse_loaded_schema_annotation(&stored_nominal, "app.schema/store").expect("stored nominal schema should reload");
  assert!(matches!(
    reloaded.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "app.schema/Store" && args.is_empty()
  ));
}

#[test]
fn format_unquotes_assertion_type_names_with_the_same_meaning() {
  let local = |name: &str| matches!(name, "Task" | "T");
  let cases = [
    ("assert-type x 'Number", "assert-type x Number", 1),
    ("assert-type x 'AnyFn", "assert-type x AnyFn", 1),
    ("unsafe-coerce x 'String", "unsafe-coerce x String", 1),
    // A local Struct or a generic is the same type bare, in `assert-type` only.
    ("assert-type x 'Task", "assert-type x Task", 1),
    ("assert-type x 'T", "assert-type x T", 1),
    ("unsafe-coerce x 'Task", "unsafe-coerce x 'Task", 0),
    // Unknown, qualified and slot names, legacy lowercase, quoted data and templates stay.
    ("assert-type x 'Other", "assert-type x 'Other", 0),
    ("assert-type x 'app.lib/Task", "assert-type x 'app.lib/Task", 0),
    ("assert-type x '*slot", "assert-type x '*slot", 0),
    ("assert-type x 'number", "assert-type x 'number", 0),
    ("quote $ assert-type x 'Number", "quote $ assert-type x 'Number", 0),
    ("quasiquote $ assert-type ~x 'Number", "quasiquote $ assert-type ~x 'Number", 0),
    // A local binding of the same name may hold a Struct definition.
    (
      "let ((Task other/Task)) (assert-type x 'Task)",
      "let ((Task other/Task)) (assert-type x 'Task)",
      0,
    ),
    ("fn (Number) (assert-type x 'Number)", "fn (Number) (assert-type x 'Number)", 0),
    (
      "let[] (Number b) xs (assert-type 1 'Number)",
      "let[] (Number b) xs (assert-type 1 'Number)",
      0,
    ),
    (
      "when-let (Task t) (assert-type x 'Task)",
      "when-let (Task t) (assert-type x 'Task)",
      0,
    ),
  ];
  for (source, expected, count) in cases {
    let (rewritten, changed) = unquote_assertion_type_names(&parse_one(source), &local);
    assert_eq!((rewritten, changed), (parse_one(expected), count), "{source}");
  }
  // A local `Result` shadows the core one only when quoted, so it stays quoted.
  assert!(core_def_names().contains("Result") && core_def_names().contains("Option"));
}

#[test]
fn format_shortens_option_constructors() {
  let cases = [
    ("f (Option :some 1) (Option :none)", "f (Some 1) None", 2),
    ("Option :some $ Option :none", "Some None", 2),
    ("Option :some $ Option :some x", "Some $ Some x", 2),
    // Type positions and other variants are not constructors.
    ("assert-type x $ Option Number", "assert-type x $ Option Number", 0),
    ("Option :some 1 2", "Option :some 1 2", 0),
    ("quote $ Option :none", "quote $ Option :none", 0),
    ("quasiquote $ f (Option :some ~x)", "quasiquote $ f (Option :some ~x)", 0),
    // A local `None` / `Some` / `Option` changes what the names refer to.
    ("let ((None 1)) (f (Option :none))", "let ((None 1)) (f (Option :none))", 0),
    ("defn g (Some) (Option :some 1)", "defn g (Some) (Option :some 1)", 0),
    (
      "match v ((:pair Some) (Option :some 1))",
      "match v ((:pair Some) (Option :some 1))",
      0,
    ),
  ];
  for (source, expected, count) in cases {
    let (rewritten, changed) = shorten_option_constructors(&parse_one(source));
    assert_eq!((rewritten, changed), (parse_one(expected), count), "{source}");
  }
}

#[test]
fn format_shortens_fully_qualified_schema_type_names() {
  let content = r#"{} (:package |app)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/main!)
      :modules $ []
  :files $ {}
    |app.lib $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns app.lib)) (:examples $ []) (:schema nil)
      :defs $ {}
        |Pt $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Pt (:x Number))
          :examples $ []
          :schema nil
        |Box $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Box (:x Number))
          :examples $ []
          :schema nil
    |lib $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns lib)) (:examples $ []) (:schema nil)
      :defs $ {}
        |Box $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Box (:y Number))
          :examples $ []
          :schema nil
    |app.main $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns app.main $ :require (app.lib :refer $ Pt) (app.lib :as lib) (app.lib :as l2))) (:examples $ []) (:schema nil)
      :defs $ {}
        |Local $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Local (:z Number))
          :examples $ []
          :schema nil
        |Box $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Box (:w Number))
          :examples $ []
          :schema nil
        |Number $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Number (:n Number))
          :examples $ []
          :schema nil
        |Result $ %{} :CodeEntry (:doc |)
          :code $ quote (defstruct Result (:r Number))
          :examples $ []
          :schema nil
        |f $ %{} :CodeEntry (:doc |)
          :code $ quote (defn f (a b c) a)
          :examples $ []
          :schema $ quote $ Fn app.main/Local app.lib/Pt app.lib/Box app.main/Number (-> Number)
        |h $ %{} :CodeEntry (:doc |)
          :code $ quote (defn h (a) (assert-type a 'app.main/Local) (assert-type a 'app.lib/Pt) (assert-type a 'app.lib/Box) (assert-type a 'app.main/Result) (fn (x) (fn-type $ Fn app.lib/Pt (-> Number)) 1) a)
          :examples $ []
          :schema nil
        |k $ %{} :CodeEntry (:doc |)
          :code $ quote (defn k (a) (let ((Local a)) (assert-type a 'app.main/Local)))
          :examples $ []
          :schema nil
        |g $ %{} :CodeEntry (:doc |)
          :code $ quote (defn g (x) x)
          :examples $ []
          :schema $ quote $ Fn (calcit.core/Result Number String) (-> Number)
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () nil)
          :examples $ []
          :schema nil
"#;
  let edn = cirru_edn::parse(content).expect("snapshot text should parse as EDN");
  let mut snapshot = load_snapshot_data(&edn, "app.cirru").expect("snapshot loads");
  // `app.main/Local` and the referred `app.lib/Pt` become bare. A local
  // `Box` shadows the library one, so `app.lib/Box` takes an `:as` alias,
  // but not `lib`, which is also a loaded namespace. A local `Number`
  // stays qualified, as bare it is the built-in type, and a local `Result`
  // keeps `calcit.core/Result` qualified. Core names
  // are covered by the CLI test: how `Option` renders depends on whether
  // a core program is registered.
  // A dependency namespace named `l2` would also capture `l2/Box`, and
  // without the module list no alias form is written at all.
  let deps_with_l2: HashSet<String> = ["l2".to_owned()].into();
  let mut with_l2_dep = snapshot.clone();
  assert_eq!(shorten_snapshot_type_names(&mut with_l2_dep, Some(&deps_with_l2)), 5);
  let mut unknown_deps = snapshot.clone();
  assert_eq!(shorten_snapshot_type_names(&mut unknown_deps, None), 5);
  assert_eq!(shorten_snapshot_type_names(&mut snapshot, Some(&HashSet::new())), 7);
  // Code type positions (#2682): the quote goes with the namespace; a local
  // `Result` stays qualified because a bare one is calcit.core's, and a
  // local binding named `Local` keeps the full name.
  let code = |def: &str| cirru_parser::format(&[snapshot.files["app.main"].defs[def].code.clone()], true.into()).expect("format code");
  let h = code("h");
  for expected in [
    "assert-type a Local",
    "assert-type a Pt",
    "assert-type a l2/Box",
    "assert-type a 'app.main/Result",
    "fn-type $ Fn Pt",
  ] {
    assert!(h.contains(expected), "{expected}: {h}");
  }
  assert!(code("k").contains("'app.main/Local"), "{}", code("k"));
  let render = |def: &str| {
    let schema = &snapshot.files["app.main"].defs[def].schema;
    match schema_annotation_to_storage_edn(schema) {
      Edn::Quote(compact) => cirru_parser::format(&[compact], true.into()).expect("format schema"),
      other => format!("{other:?}"),
    }
  };
  let f = render("f");
  assert!(f.contains("Fn Local Pt l2/Box app.main/Number"), "{f}");
  let g = render("g");
  assert!(g.contains("calcit.core/Result"), "{g}");
  assert_eq!(
    shorten_snapshot_type_names(&mut snapshot, Some(&HashSet::new())),
    0,
    "a second pass is a no-op"
  );
}

#[test]
fn format_keeps_long_option_forms_where_shorthand_would_change_meaning() {
  let code = "(defn main! () (Option :none))";
  let load = || load_snapshot_data(&mini_snapshot_with_def("nil", code), "mini.cirru").expect("mini snapshot loads");

  let mut plain = load();
  assert_eq!(shorten_snapshot_option_constructors(&mut plain), 1);

  // Inside a user definition named `Option`, the call recurses into itself.
  let mut self_named = load();
  let file = self_named.files.get_mut("mini").expect("mini file");
  let entry = file.defs.remove("main!").expect("main! def");
  file.defs.insert("Option".to_owned(), entry);
  assert_eq!(shorten_snapshot_option_constructors(&mut self_named), 0);

  // A snapshot-supplied core without `Some` / `None` cannot resolve the short form.
  let mut own_core = load();
  let core_file = own_core.files.get("mini").expect("mini file").clone();
  own_core.files.insert(crate::calcit::CORE_NS.to_owned(), core_file);
  assert_eq!(shorten_snapshot_option_constructors(&mut own_core), 0);
}

#[test]
fn format_canonicalizes_legacy_type_tags_only_in_type_positions() {
  let typed = parse_one(
    "defn example (value) :string\n  fn-type $ {} (:args $ [] :number) (:return $ :: :list :string)\n  assert-type value :string\n  unsafe-coerce value $ :: :ref :bool",
  );
  let enum_decl = parse_one("defenum Result (:ok :string) (:err :tag)");
  let ordinary_data = parse_one("def config $ {} (:kind :string)");

  let (typed, typed_count) = canonicalize_code_type_syntax(&typed);
  let (enum_decl, enum_count) = canonicalize_code_type_syntax(&enum_decl);
  let (ordinary_data, data_count) = canonicalize_code_type_syntax(&ordinary_data);

  let typed_text = cirru_parser::format(&[typed], true.into()).expect("typed code should render");
  let enum_text = cirru_parser::format(&[enum_decl], true.into()).expect("enum should render");
  let data_text = cirru_parser::format(&[ordinary_data], true.into()).expect("data should render");
  assert_eq!(typed_count, 7, "typed text: {typed_text}");
  assert_eq!(enum_count, 2, "enum text: {enum_text}");
  assert_eq!(data_count, 0, "data text: {data_text}");
  assert!(typed_text.contains("'String") && typed_text.contains(":: 'List 'String") && typed_text.contains(":: 'Ref 'Bool"));
  assert!(enum_text.contains("(:ok 'String)") && enum_text.contains("(:err 'Tag)"));
  assert!(
    data_text.contains(":kind :string"),
    "ordinary tag data must not be rewritten: {data_text}"
  );

  // A struct field's third item is a literal default, so a tag there is data.
  let struct_decl = parse_one("defstruct Mode (:kind :tag :string)");
  let (struct_decl, struct_count) = canonicalize_code_type_syntax(&struct_decl);
  let struct_text = cirru_parser::format(&[struct_decl], true.into()).expect("struct should render");
  assert_eq!(struct_count, 1, "struct text: {struct_text}");
  assert!(struct_text.contains(":kind 'Tag :string"), "struct text: {struct_text}");
  let wrapped_struct = parse_one("defstruct Mode $ {} (:kind :tag :string) (:size :number)");
  let (wrapped_struct, wrapped_count) = canonicalize_code_type_syntax(&wrapped_struct);
  let wrapped_text = cirru_parser::format(&[wrapped_struct], true.into()).expect("struct should render");
  assert_eq!(wrapped_count, 2, "wrapped struct text: {wrapped_text}");
  assert!(
    wrapped_text.contains(":kind 'Tag :string") && wrapped_text.contains(":size 'Number"),
    "wrapped struct text: {wrapped_text}"
  );

  // With nothing after it, the form is the body's value: a tag, not a return type.
  let tag_body = parse_one("defn kind-name () :string");
  assert_eq!(canonicalize_code_type_syntax(&tag_body), (tag_body.clone(), 0));

  let compact = parse_one("assert-type f $ quote $ Fn T (-> T) (:generics T)");
  let (formatted, compact_count) = canonicalize_code_type_syntax(&compact);
  assert_eq!(compact_count, 0);
  assert_eq!(formatted, compact, "compact quote type expressions are already canonical source");
}

#[test]
fn format_unquotes_declared_type_names_but_keeps_compound_quotes() {
  let cases = [
    (
      "defstruct Box ([] 'T) ({} $ 'T Debug) (:value 'T) (:count 'Number 0) (:items $ quote $ List Number)",
      "defstruct Box ([] T) ({} $ T Debug) (:value T) (:count Number 0) (:items $ quote $ List Number)",
    ),
    (
      "defenum Shape (:circle 'Number) (:poly $ quote $ List Number) (:none)",
      "defenum Shape (:circle Number) (:poly $ quote $ List Number) (:none)",
    ),
    (
      "defunion Cells 'String (quote Number) (quote $ List Number)",
      "defunion Cells String Number (quote $ List Number)",
    ),
  ];
  for (source, expected) in cases {
    let (formatted, count) = unquote_declaration_types(&parse_one(source));
    assert_eq!(formatted, parse_one(expected), "{source}");
    assert!(count > 0, "{source}");
  }
  let compound_only = parse_one("defstruct Box $ :items $ quote $ List Number");
  let (formatted, count) = unquote_declaration_types(&compound_only);
  assert_eq!(count, 0);
  assert_eq!(formatted, compound_only, "compound types keep their quote");
}

#[test]
fn format_rewrites_positional_data_generics_into_clauses() {
  let cases = [
    ("defstruct Box ([] T) (:value T)", "defstruct Box (:generics T) (:value T)"),
    (
      "defstruct Shown ([] 'T 'U) ({} ('T Debug) (U Show)) (:value T) (:other U)",
      "defstruct Shown (:generics T U) (:where (T Debug) (U Show)) (:value T) (:other U)",
    ),
    (
      "defenum Result ([] T E) (:ok T) (:err E)",
      "defenum Result (:generics T E) (:ok T) (:err E)",
    ),
    (
      "let ((Box $ defstruct Box ([] T) (:value T))) Box",
      "let ((Box $ defstruct Box (:generics T) (:value T))) Box",
    ),
  ];
  for (source, expected) in cases {
    let (formatted, count) = format_code_type_syntax(&parse_one(source));
    assert_eq!(formatted, parse_one(expected), "{source}");
    assert!(count > 0, "{source}");
    let (again, count) = format_code_type_syntax(&formatted);
    assert_eq!(count, 0, "{expected} is already formatted");
    assert_eq!(again, formatted);
  }
  for unchanged in [
    "defstruct Point (:x Number) (:y Number)",
    "defenum Shape (:circle Number) (:dot)",
    "quote $ defstruct Box ([] T) (:value T)",
  ] {
    let (formatted, count) = migrate_data_definition_clauses(&parse_one(unchanged));
    assert_eq!(count, 0, "{unchanged}");
    assert_eq!(formatted, parse_one(unchanged));
  }
}

#[test]
fn format_migrates_canonical_type_positions_to_bare_types() {
  let cases = [
    ("assert-type xs $ :: 'List 'Number", "assert-type xs $ List Number"),
    (
      "fn-type $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T)",
      "fn-type $ Fn T (-> T) (:generics T)",
    ),
    ("fn-type $ {} (:async true)", "fn-type Async"),
    ("fn-type $ quote $ Fn T (-> T) (:generics T)", "fn-type $ Fn T (-> T) (:generics T)"),
    ("fn-type f $ quote $ Fn Number (-> Number)", "fn-type f $ Fn Number (-> Number)"),
    (
      "fn-type f $ {} (:args $ [] 'Number) (:return 'Number)",
      "fn-type f $ Fn Number (-> Number)",
    ),
    ("defstruct Box (:items $ :: 'List 'Number)", "defstruct Box $ :items $ List Number"),
    (
      "defenum Shape (:some 'T $ :: 'List 'T) (:none)",
      "defenum Shape (:some T $ List T) (:none)",
    ),
    // A lowercase qualified head reads as a call, so the member gains a quote.
    (
      "defunion Boxed String (app.lib/box Number)",
      "defunion Boxed String $ quote $ app.lib/box Number",
    ),
    ("defunion Cells 'String (List Number)", "defunion Cells String (List Number)"),
    ("defunion Cells String $ :: 'List 'Number", "defunion Cells String $ List Number"),
    (
      "deftrait Show $ .show $ :: 'Fn $ {} (:args $ [] 'T) (:return 'String) (:generics $ [] 'T)",
      "deftrait Show $ .show $ Fn T (-> String) (:generics T)",
    ),
  ];
  for (source, expected) in cases {
    let (migrated, count) = migrate_code_type_syntax(&parse_one(source));
    assert_eq!(migrated, parse_one(expected), "{source}");
    assert!(count > 0, "{source}");
  }
  // Value references, partial hints and quoted data keep their written shape.
  for source in [
    "defunion CssValue String Number",
    // Bare compound types are source syntax in every type position (#2581, #2582).
    "defunion Cells String (List Item)",
    "defunion TextStyle String (Map Tag Number)",
    "defstruct Box (:items $ List Number) (:tags (List String) ([]))",
    "defenum Shape (:some T $ List T) (:none)",
    "deftrait Show $ .show $ Fn T (-> String) (:generics T)",
    "assert-type xs $ List Number",
    "decode-map-as raw $ Map Tag Number",
    "quote $ defunion U String (List Number)",
    "assert-type xs $ :: 'List Person",
    "fn-type $ {} $ :args ([] 'A)",
    "fn-type $ {} (:async false)",
    "quote $ assert-type xs $ :: 'List 'Number",
  ] {
    let node = parse_one(source);
    assert_eq!(migrate_code_type_syntax(&node), (node.clone(), 0), "{source}");
  }
}

#[test]
fn format_unquotes_compound_types_in_type_positions() {
  let cases = [
    ("assert-type xs $ quote $ List Number", "assert-type xs $ List Number"),
    (
      "unsafe-coerce v $ quote $ Fn Number (-> Number)",
      "unsafe-coerce v $ Fn Number (-> Number)",
    ),
    ("decode-map-as raw $ quote $ Map Tag Number", "decode-map-as raw $ Map Tag Number"),
    ("encode-map-as value $ quote $ Option Number", "encode-map-as value $ Option Number"),
    (
      "defstruct Box (:items $ quote $ List Number) (:tags (quote $ List String) ([]))",
      "defstruct Box (:items $ List Number) (:tags (List String) ([]))",
    ),
    (
      "defenum Shape (:some T $ quote $ List T) (:none)",
      "defenum Shape (:some T $ List T) (:none)",
    ),
    ("defunion Cells String $ quote (List Number)", "defunion Cells String (List Number)"),
    (
      "defstruct Box $ {} (:items $ quote $ List Number) (:size Number)",
      "defstruct Box $ {} (:items $ List Number) (:size Number)",
    ),
    (
      "deftrait Show $ .show $ quote $ Fn T (-> String) (:generics T)",
      "deftrait Show $ .show $ Fn T (-> String) (:generics T)",
    ),
  ];
  for (source, expected) in cases {
    let (formatted, count) = format_code_type_syntax(&parse_one(source));
    assert_eq!(formatted, parse_one(expected), "{source}");
    assert!(count > 0, "{source}");
    // Loading rejects the quoted spelling since 0.37.0 (#2583).
    let err = check_code_type_syntax(&parse_one(source), "mini.main/f", "calcit.cirru").expect_err(source);
    assert!(err.contains(LEGACY_TYPE_SYNTAX_CODE) && err.contains("#2583"), "{source}: {err}");
    assert!(
      check_code_type_syntax(&parse_one(expected), "mini.main/f", "calcit.cirru").is_ok(),
      "{expected}"
    );
  }
  // Quoted data, values, struct defaults and lowercase qualified heads keep their quotes.
  for source in [
    "quote $ assert-type xs $ quote $ List Number",
    // A quasiquote template is data the macro returns, checked where it expands.
    "quasiquote $ assert-type ~x $ quote $ List Number",
    "defunion Boxed String $ quote $ app.lib/box Number",
    "macroexpand $ quote $ List Number",
    "defstruct Box (:items $ quote $ List Number) (:raw Dynamic (quote $ List Number))",
  ] {
    let node = parse_one(source);
    let (formatted, _) = format_code_type_syntax(&node);
    assert!(
      render_cirru_inline(&formatted).contains("quote"),
      "{source}: {}",
      render_cirru_inline(&formatted)
    );
  }
}

#[test]
fn loading_leaves_malformed_bare_types_to_the_type_parser() {
  // `List number` is a bare compact type with a grammar error; preprocessing
  // reports it as `E_SYNTAX`, so loading must not read it as legacy syntax.
  for source in [
    "assert-type xs $ List number",
    "unsafe-coerce v $ Fn Number -> Number",
    "decode-map-as raw $ Map Tag number",
  ] {
    let node = parse_one(source);
    assert_eq!(migrate_code_type_syntax(&node), (node.clone(), 0), "{source}");
    assert!(check_code_type_syntax(&node, "mini.main/f", "calcit.cirru").is_ok(), "{source}");
  }
}

#[test]
fn format_migrates_decoder_targets_but_loading_accepts_them() {
  let cases = [
    ("decode-map-as raw $ :: 'List 'Dynamic", "decode-map-as raw $ List Dynamic"),
    (
      "try-decode-map-as raw $ :: 'Map 'Tag 'Number",
      "try-decode-map-as raw $ Map Tag Number",
    ),
    ("parse-cirru-edn-as text :number", "parse-cirru-edn-as text 'Number"),
    (
      "try-parse-cirru-edn-as text $ :: 'Set 'String",
      "try-parse-cirru-edn-as text $ Set String",
    ),
  ];
  for (source, expected) in cases {
    let node = parse_one(source);
    let (migrated, count) = migrate_code_type_syntax(&node);
    assert_eq!(migrated, parse_one(expected), "{source}");
    assert!(count > 0, "{source}");
    // Loading reports these as an advisory during preprocessing instead.
    check_code_type_syntax(&node, "mini.main/f", "calcit.cirru").unwrap_or_else(|err| panic!("{source}: {err}"));
  }
  for source in [
    "decode-map-as raw $ :: 'List Person",
    "decode-map-as raw $ List Number",
    "decode-map-as raw Person",
    "parse-cirru-edn-as text 'Number",
    "quote $ decode-map-as raw $ :: 'List 'Number",
  ] {
    let node = parse_one(source);
    assert_eq!(migrate_code_type_syntax(&node), (node.clone(), 0), "{source}");
  }
}

#[test]
fn broad_types_are_reported_with_their_place() {
  let hits_for = |schema: &str, code: &str| {
    let snapshot =
      load_snapshot_data(&mini_snapshot_with_def(schema, code), "mini.cirru").unwrap_or_else(|err| panic!("{schema} {code}: {err}"));
    collect_broad_type_hits(&snapshot, &HashSet::from(["mini".to_owned()]))
      .into_iter()
      .map(|hit| (hit.place, hit.coord, hit.family, hit.definition_kind))
      .collect::<Vec<_>>()
  };
  type Expected<'a> = Vec<(&'a str, Vec<u16>, &'a str, Option<&'a str>)>;
  let cases: [(&str, &str, Expected); 7] = [
    (
      "$ quote $ Fn Struct (-> String)",
      "(defn main! (x) (str x))",
      vec![(":schema", vec![], "Struct", None)],
    ),
    (
      "nil",
      "(defn main! (x) (assert-type x 'Struct) x)",
      vec![("", vec![3, 2], "Struct", None)],
    ),
    // The head of `Fn Fn (-> Unit)` takes arguments; its first argument is bare.
    (
      "nil",
      "(defn main! (f) (fn-type $ Fn Fn (-> Unit)) (f))",
      vec![("", vec![3, 1, 1], "Fn", None)],
    ),
    (
      "nil",
      "(defn main! (xs) (assert-type xs $ List $ Map Tag Trait) xs)",
      // A bare `Trait` is a definition kind, like `StructDef`, not a broad family.
      vec![],
    ),
    (
      "nil",
      "(defenum main! $ {} (:ok Struct))",
      vec![("", vec![2, 1, 1], "Struct", None)],
    ),
    // A `deftrait` keeps `Trait` as its definition kind.
    ("$ quote Trait", "(deftrait main! (.run $ :: Fn main! (-> Unit)))", vec![]),
    (
      "$ quote Struct",
      "(defstruct main! (:name String))",
      vec![(":schema", vec![], "Struct", Some("StructDef"))],
    ),
  ];
  for (schema, code, expected) in cases {
    let expected = expected
      .into_iter()
      .map(|(place, coord, family, kind)| (place.to_owned(), coord, family, kind))
      .collect::<Vec<_>>();
    assert_eq!(hits_for(schema, code), expected, "{schema} {code}");
  }
  // Concrete and signed types, quoted data and struct default values are not bare.
  for code in [
    "(defn main! (x) (assert-type x $ List Number) (fn-type $ Fn Number (-> String)) x)",
    "(defn main! () (quote $ assert-type x 'Enum))",
    "(defstruct main! (:kind Tag :enum) (:on-change $ :: Fn String (-> Unit)))",
    "(defn main! (raw) (decode-map-as raw $ List mini/Item))",
    // `AnyFn` and `AnyStruct` are open on purpose (#2594).
    "(defstruct main! (:callback AnyFn) (:item AnyStruct))",
    "(defn main! (f x) (fn-type $ Fn AnyFn AnyStruct (-> AnyStruct)) (f x))",
  ] {
    assert_eq!(hits_for("nil", code), vec![], "{code}");
  }
  assert_eq!(
    hits_for(
      "$ quote $ Fn AnyFn (Fn AnyStruct (-> Unit)) AnyStruct (-> Unit)",
      "(defn main! (f d s) (f d s))"
    ),
    vec![]
  );
  // Core procs such as `&enum:assoc` keep their broad signatures even when core is checked as a project.
  let core_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("cirru/calcit-core.cirru");
  let core_text = std::fs::read_to_string(&core_path).expect("read calcit-core.cirru");
  let core = load_snapshot_data(&cirru_edn::parse(&core_text).expect("parse core"), "calcit-core.cirru").expect("load core");
  assert_eq!(
    collect_broad_type_hits(&core, &HashSet::from([crate::calcit::CORE_NS.to_owned()])),
    vec![]
  );
  let message = BroadTypeHit {
    ns: "mini".to_owned(),
    def: "main!".to_owned(),
    place: String::new(),
    coord: vec![],
    family: "Enum",
    definition_kind: None,
    schema_slot: None,
  }
  .message();
  assert!(message.contains("bare `Enum`") && message.contains("Option Number"), "{message}");
}

fn mini_snapshot_with_def(schema: &str, code: &str) -> Edn {
  let content = format!(
    r#"{{}} (:package |mini)
  :version |0.0.0
  :entries $ {{}}
    :default $ {{}} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ []
  :files $ {{}}
    |mini $ %{{}} :FileEntry
      :ns $ %{{}} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {{}}
        |main! $ %{{}} :CodeEntry (:doc |)
          :code $ quote {code}
          :examples $ []
          :schema {schema}
"#
  );
  cirru_edn::parse(&content).expect("snapshot text should parse as EDN")
}

#[test]
fn strict_load_rejects_retired_type_syntax_and_points_to_format() {
  let cases = [
    (
      "$ :: 'Fn $ {} (:args $ [] 'Number) (:return 'String)",
      "(defn main! (x) (str x))",
      "quote $ Fn Number (-> String)",
    ),
    ("$ :: 'Number", "(def main! 1)", "quote Number"),
    ("$ :: 'mini/Person", "(def main! 1)", "quote mini/Person"),
    (":number", "(def main! 1)", "quote Number"),
    (
      "$ quote $ Fn Dynamic (-> Dynamic)",
      "(defn main! (xs) (assert-type xs $ :: 'List 'Number))",
      "write `List Number`",
    ),
    // Quoted compound types in type-only positions are retired since 0.37.0 (#2583).
    (
      "$ quote $ Fn Dynamic (-> Dynamic)",
      "(defn main! (xs) (assert-type xs $ quote $ List Number))",
      "Write `List Number`",
    ),
    (":any", "(def main! 1)", ":any"),
    (
      "$ quote $ Fn Dynamic (-> Dynamic)",
      "(defn main! (xs) (assert-type xs :any) xs)",
      ":any",
    ),
    ("nil", "(deftype Foo :any)", ":any"),
    ("nil", "(deftype Foo (:generics T) (List :any))", ":any"),
    ("nil", "(defn main! (x) 'any x)", "'any"),
    ("nil", "(defn main! (x) (:: 'List :any) x)", ":any"),
  ];
  for (schema, code, suggestion) in cases {
    let data = mini_snapshot_with_def(schema, code);
    let err = load_snapshot_data(&data, "mini.cirru").expect_err("retired type syntax should fail strict load");
    assert!(err.contains(LEGACY_TYPE_SYNTAX_CODE), "{schema}: {err}");
    assert!(err.contains(suggestion), "{schema}: expected `{suggestion}` in {err}");
    if matches!(suggestion, ":any" | "'any") {
      let format_err = load_snapshot_data_for_format(&data, "mini.cirru").expect_err("edit format rejects retired :any");
      assert!(format_err.contains(LEGACY_TYPE_SYNTAX_CODE), "{format_err}");
    } else {
      assert!(err.contains("edit format"), "{schema}: {err}");
      load_snapshot_data_for_format(&data, "mini.cirru").expect("edit format still reads retired syntax");
    }
  }
  for (schema, code) in [
    ("$ quote $ Fn Number (-> String)", "(defn main! (x) (str x))"),
    ("$ quote Number", "(def main! 1)"),
    (
      "$ quote $ Fn Dynamic (-> Dynamic)",
      "(defn main! (xs) (assert-type xs $ :: 'List Person))",
    ),
    ("nil", "(defn main! (x) (fn-type $ {} (:async false)) x)"),
  ] {
    load_snapshot_data(&mini_snapshot_with_def(schema, code), "mini.cirru").unwrap_or_else(|err| panic!("{schema} {code}: {err}"));
  }

  let direct_quote_content = r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/f) (:reload-fn |mini/f)
      :modules $ []
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |f $ quote $ defn f (x) (assert-type x :any) x
"#;
  let direct_quote_data = cirru_edn::parse(direct_quote_content).expect("direct quote snapshot parses as EDN");
  let direct_format_err =
    load_snapshot_data_for_format(&direct_quote_data, "mini.cirru").expect_err("edit format rejects retired :any in direct-quote def");
  assert!(direct_format_err.contains(LEGACY_TYPE_SYNTAX_CODE), "{direct_format_err}");
}

#[test]
fn historical_load_normalizes_retired_type_storage_like_format() {
  let canonical = mini_snapshot_with_def("$ quote $ Fn Number (-> String)", "(defn main! (x) (str x))");
  let (snapshot, normalized) = load_historical_snapshot_data(&canonical, "mini.cirru").expect("canonical history loads");
  assert!(!normalized);
  let expected = render_snapshot_content(&snapshot).expect("canonical snapshot renders");

  let legacy = mini_snapshot_with_def("$ :: 'Fn $ {} (:args $ [] 'Number) (:return 'String)", "(defn main! (x) (str x))");
  load_snapshot_data(&legacy, "mini.cirru").expect_err("strict loader still rejects retired storage");
  let (snapshot, normalized) = load_historical_snapshot_data(&legacy, "mini.cirru").expect("retired history is normalized");
  assert!(normalized);
  assert_eq!(render_snapshot_content(&snapshot).expect("normalized snapshot renders"), expected);

  let optional = mini_snapshot_with_def("$ :: 'Optional 'Number", "(def main! 1)");
  let err = load_historical_snapshot_data(&optional, "mini.cirru").expect_err("removed Optional has no format migration");
  assert!(err.contains(LEGACY_OPTIONAL_TYPE_CODE), "{err}");
  assert!(err.starts_with("read-only `edit format` normalization does not support"), "{err}");
  assert!(
    !err.contains("normalization failed with"),
    "repeated diagnostic is not duplicated: {err}"
  );

  // Invalid for reasons other than retired storage: the strict error is kept as-is.
  let Edn::Map(mut broken) = canonical else {
    panic!("snapshot is a map")
  };
  broken.0.remove(&Edn::tag("entries"));
  let broken = Edn::Map(broken);
  let strict = load_snapshot_data(&broken, "mini.cirru").expect_err("missing entries is invalid");
  let err = load_historical_snapshot_data(&broken, "mini.cirru").expect_err("missing entries stays invalid");
  assert_eq!(err, strict);

  // Legacy `[]` require markers alone still pass `load_snapshot_data`, so
  // `load_historical_snapshot_data` must still normalize them and report `true`.
  let legacy_require = cirru_edn::parse(
    r#"{} (:package |mini)
  :version |0.0.1
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ []
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :NsEntry (:doc |)
        :code $ quote $ ns mini $ :require $ [] demo.lib :refer $ [] foo
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () (foo))
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic)
"#,
  )
  .expect("legacy require snapshot parses");
  let (mut formatted_require, _) = load_historical_snapshot_data(&legacy_require, "mini.cirru").expect("historical require loads");
  assert_eq!(
    canonicalize_snapshot_require_lists(&mut formatted_require),
    0,
    "historical loader must already strip legacy `[]` markers"
  );
  let (_, normalized_require) = load_historical_snapshot_data(&legacy_require, "mini.cirru").expect("historical require loads");
  assert!(normalized_require, "stripping legacy `[]` must mark snapshot normalized");
  let canonical_require_edn = cirru_edn::parse(
    render_snapshot_content(&formatted_require)
      .expect("canonical require snapshot renders")
      .trim_start_matches("#! /usr/bin/env calcit\n"),
  )
  .expect("canonical require snapshot parses");
  let (_, normalized_canonical) = load_historical_snapshot_data(&canonical_require_edn, "mini.cirru").expect("canonical require loads");
  assert!(!normalized_canonical, "canonical snapshots must stay untouched");
}

#[test]
fn snapshot_write_stores_code_types_in_the_compact_spelling() {
  let data = mini_snapshot_with_def("$ quote $ Fn Dynamic (-> Dynamic)", "(defn main! (xs) xs)");
  let mut snapshot = load_snapshot_data(&data, "mini.cirru").expect("compact snapshot loads");
  let entry = snapshot.files.get_mut("mini").unwrap().defs.get_mut("main!").unwrap();
  entry.code = parse_one("defn main! (xs) (assert-type xs $ :: 'List 'Number) xs");
  let rendered = render_snapshot_content(&snapshot).expect("retired code input is rewritten on write");
  assert!(rendered.contains("assert-type xs $ List Number"), "{rendered}");
  let reloaded = cirru_edn::parse(rendered.trim_start_matches("#! /usr/bin/env calcit\n")).expect("rendered snapshot parses");
  load_snapshot_data(&reloaded, "mini.cirru").expect("rewritten snapshot loads strictly");
}

#[test]
fn schema_input_rejects_retired_spellings_with_their_compact_form() {
  for (input, suggestion) in [
    (
      "quote $ :: 'Fn $ {} (:args $ [] 'T) (:return 'T) (:generics $ [] 'T)",
      "quote $ Fn T (-> T) (:generics T)",
    ),
    ("quote $ :: 'Trait", "quote Trait"),
  ] {
    let Cirru::List(items) = parse_one(input) else { panic!("{input}") };
    let err = reject_legacy_schema_input(&items[1]).expect_err("retired schema input should be rejected");
    assert!(err.contains(LEGACY_TYPE_SYNTAX_CODE) && err.contains(suggestion), "{input}: {err}");
  }
  for input in ["quote $ Fn T (-> T) (:generics T)", "quote Trait"] {
    let Cirru::List(items) = parse_one(input) else { panic!("{input}") };
    reject_legacy_schema_input(&items[1]).unwrap_or_else(|err| panic!("{input}: {err}"));
  }
}

#[test]
fn storage_spells_type_slots_and_nominal_names_as_quotes() {
  for (input, stored) in [
    ("Fn *payload (-> *payload)", "quote $ Fn *payload (-> *payload)"),
    ("app.values/LoginState", "quote app.values/LoginState"),
  ] {
    let node = if input.contains(' ') {
      parse_one(input)
    } else {
      Cirru::leaf(input)
    };
    let annotation = parse_schema_annotation_for_write(&node).expect(input);
    let storage = schema_annotation_to_storage_edn(annotation.as_ref());
    assert_eq!(storage, cirru_edn::parse(stored).expect(stored), "{input}");
    let reloaded = parse_loaded_schema_annotation(&storage, "schema").expect(input);
    assert_eq!(
      schema_annotation_to_edn(reloaded.as_ref()),
      schema_annotation_to_edn(annotation.as_ref()),
      "{input}"
    );
  }
}

#[test]
fn test_typevar_consistency_validation() {
  // Valid: 'T declared and used in both args and return
  let valid_generic = parse_one(":: :fn $ {} (:generics ([] 'T)) (:args ([] (:: :list 'T))) (:return 'T)");
  assert!(validate_schema_for_write(&valid_generic).is_ok(), "valid generics should pass");

  // Invalid: 'K used in :return but not declared in :generics
  let undeclared = parse_one(":: :fn $ {} (:generics ([] 'T)) (:args ([] (:: :list 'T))) (:return 'K)");
  assert!(
    validate_schema_for_write(&undeclared).is_err(),
    "undeclared type var 'K should fail"
  );

  // Invalid: 'U declared but never used
  let unused_declared = parse_one(":: :fn $ {} (:generics ([] 'T 'U)) (:args ([] (:: :list 'T))) (:return 'T)");
  assert!(
    validate_schema_for_write(&unused_declared).is_err(),
    "unused declared 'U should fail"
  );

  // Invalid: type var used without any :generics
  let typevar_no_generics = parse_one(":: :fn $ {} (:args ([] 'T)) (:return 'T)");
  assert!(
    validate_schema_for_write(&typevar_no_generics).is_err(),
    "type var without :generics should fail"
  );
}

#[test]
fn test_schema_cirru_to_edn_no_quote_wrapper() {
  let schema = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")]),
    Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":string")]),
  ]);
  let edn = schema_cirru_to_edn(schema);
  assert!(!matches!(edn, Edn::Nil), "should not produce Nil for valid schema");
  assert!(
    !matches!(edn, Edn::Quote(_)),
    "output must NOT be Quote-wrapped (new direct-map format)"
  );
}

#[test]
fn test_schema_generics_round_trip_uses_single_quote_source_syntax() {
  let schema_text = "{} (:kind :fn) (:args ([] 'T)) (:generics ([] 'T)) (:return 'T)";
  let schema_cirru = cirru_parser::parse(schema_text)
    .expect("should parse")
    .into_iter()
    .next()
    .expect("should have one node");

  let schema_edn = schema_cirru_to_edn(schema_cirru);
  let fn_schema = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema_edn).expect("must parse generic schema");
  assert_eq!(fn_schema.generics.as_ref(), &[Arc::from("T")]);

  let saved_edn = fn_schema.to_schema_edn();
  let Edn::Map(saved_map) = &saved_edn else {
    panic!("saved schema must be a map, got {saved_edn:?}");
  };
  let Some(Edn::List(generics)) = saved_map.tag_get("generics") else {
    panic!("saved schema must contain :generics, got {saved_edn:?}");
  };
  assert_eq!(generics.0, vec![Edn::Symbol(Arc::from("T"))]);

  let saved_cirru = schema_edn_to_cirru(&fn_schema.to_wrapped_schema_edn()).expect("schema edn to cirru");
  validate_schema_for_write(&saved_cirru).expect("saved schema should still be writable");
  let saved_text = cirru_parser::format(&[saved_cirru], true.into()).expect("format schema");
  assert!(
    saved_text.contains(":generics $ [] 'T"),
    "saved schema should use single-quoted source syntax: {saved_text}"
  );
  assert!(
    !saved_text.contains("''T"),
    "saved schema must not contain double-leading-quote generics: {saved_text}"
  );
}

#[test]
fn test_schema_where_round_trip_is_preserved() {
  let schema_text = ":: :fn $ {} (:generics ([] 'T)) (:args ([] 'T)) (:where {} ('T Show)) (:return :string)";
  let schema_cirru = cirru_parser::parse(schema_text)
    .expect("should parse")
    .into_iter()
    .next()
    .expect("should have one node");

  validate_schema_for_write(&schema_cirru).expect("schema with where should be writable");

  let schema_edn = schema_cirru_to_edn(schema_cirru);
  let fn_schema =
    CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema_edn).unwrap_or_else(|| panic!("must parse where schema: {schema_edn:?}"));
  assert_eq!(fn_schema.where_bounds.len(), 1, "schema_edn={schema_edn:?}");
  assert_eq!(fn_schema.where_bounds[0].name.as_ref(), "T");
  assert_eq!(fn_schema.where_bounds[0].traits[0].name.ref_str(), "Show");

  let saved_cirru = schema_edn_to_cirru(&fn_schema.to_wrapped_schema_edn()).expect("schema edn to cirru");
  validate_schema_for_write(&saved_cirru).expect("saved where schema should still be writable");
  let saved_text = cirru_parser::format(&[saved_cirru], true.into()).expect("format schema");
  assert!(saved_text.contains(":where"), "saved schema should keep :where: {saved_text}");
  assert!(
    saved_text.contains("Show"),
    "saved schema should keep trait bound payload: {saved_text}"
  );
}

#[test]
fn test_schema_named_type_refs_round_trip_without_becoming_type_vars() {
  let _guard = crate::program::lock_program_test_state();
  let schema_text = "{} (:kind :fn) (:generics ([] 'T 'E)) (:args ([] 'T)) (:return (:: 'Result 'T 'E))";
  let schema_cirru = cirru_parser::parse(schema_text)
    .expect("should parse")
    .into_iter()
    .next()
    .expect("should have one node");

  let schema_edn = schema_cirru_to_edn(schema_cirru);
  let fn_schema = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema_edn).expect("must parse named ref schema");

  assert!(matches!(fn_schema.arg_types.first().map(|t| t.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"));
  assert!(matches!(
    fn_schema.return_type.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(name.as_ref(), "Result" | "calcit.core/Result") && args.len() == 2
  ));

  let saved_text = cirru_parser::format(
    &[schema_edn_to_cirru(&fn_schema.to_schema_edn()).expect("schema edn to cirru")],
    true.into(),
  )
  .expect("format schema");
  assert!(
    saved_text.contains(":return $ :: 'Result 'T 'E") || saved_text.contains(":return $ :: 'calcit.core/Result 'T 'E"),
    "saved schema should keep named type reference syntax: {saved_text}"
  );
}

#[test]
fn test_normalize_schema_rejects_legacy_quoted_generic_symbol() {
  let schema = Edn::Map(EdnMapView::from(HashMap::from([
    (Edn::tag("kind"), Edn::tag("fn")),
    (Edn::tag("args"), Edn::List(cirru_edn::EdnListView(vec![Edn::tag("number")]))),
    (
      Edn::tag("generics"),
      Edn::List(cirru_edn::EdnListView(vec![Edn::Symbol(Arc::from("'T"))])),
    ),
    (Edn::tag("return"), Edn::tag("number")),
  ])));

  let err = normalize_schema_edn(&schema).expect_err("legacy quoted generic symbol should fail on load");
  assert!(err.contains("invalid schema generic symbol"), "unexpected error: {err}");
}

#[test]
fn test_schema_write_rejects_double_quoted_generics() {
  let schema_text = ":: :fn $ {} (:args ([] :number)) (:generics ([] ''T)) (:return :number)";
  let schema_cirru = cirru_parser::parse(schema_text)
    .expect("should parse")
    .into_iter()
    .next()
    .expect("should have one node");

  let err = validate_schema_for_write(&schema_cirru).expect_err("double-quoted generic should be rejected");
  assert!(err.contains("excess leading quotes"), "unexpected error: {err}");
}

#[test]
fn test_normalize_schema_rejects_quoted_singleton_list() {
  let quoted = Edn::Quote(Cirru::List(vec![
    Cirru::leaf("[]"),
    Cirru::List(vec![
      Cirru::leaf("{}"),
      Cirru::List(vec![Cirru::leaf(":kind"), Cirru::leaf(":fn")]),
      Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
      Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":dynamic")]),
    ]),
  ]));

  let err = normalize_schema_edn(&quoted).expect_err("legacy quoted schema should be rejected");
  assert!(err.contains("invalid schema"), "unexpected error: {err}");
}

#[test]
fn test_normalize_schema_unwraps_wrapped_fn_enum() {
  let wrapped = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("kind"), Edn::tag("fn")),
      (Edn::tag("args"), Edn::List(EdnListView(vec![]))),
      (Edn::tag("return"), Edn::tag("dynamic")),
    ])))],
  );

  let normalized = normalize_schema_edn(&wrapped).expect("wrapped schema should normalize");
  let Edn::Map(map) = normalized else {
    panic!("normalized schema should be a map");
  };
  assert!(matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "fn"));
}

#[test]
fn test_normalize_schema_unwraps_wrapped_macro_enum() {
  let wrapped = Edn::enum_value(
    "macro",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![]))),
      (Edn::tag("return"), Edn::tag("dynamic")),
    ])))],
  );

  let normalized = normalize_schema_edn(&wrapped).expect("wrapped macro schema should normalize");
  let Edn::Map(map) = normalized else {
    panic!("normalized schema should be a map");
  };
  assert!(matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "macro"));
}

#[test]
fn test_normalize_schema_canonicalizes_string_keys_kind_and_async_values() {
  let wrapped = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::Str(Arc::from(":args")), Edn::List(EdnListView(vec![Edn::tag("set")]))),
      (Edn::Str(Arc::from(":return")), Edn::tag("bool")),
      (Edn::Str(Arc::from(":kind")), Edn::Str(Arc::from(":fn"))),
      (Edn::Str(Arc::from(":async")), Edn::Bool(true)),
    ])))],
  );

  let normalized = normalize_schema_edn(&wrapped).expect("string-key schema should normalize");
  let Edn::Map(map) = normalized else {
    panic!("normalized schema should be a map");
  };

  assert!(matches!(map.tag_get("args"), Some(Edn::List(_))));
  assert!(matches!(map.tag_get("return"), Some(Edn::Tag(tag)) if tag.ref_str() == "bool"));
  assert!(matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "fn"));
  assert!(matches!(map.tag_get("async"), Some(Edn::Bool(true))));
  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&Edn::Map(map)).expect("normalized async fn schema");
  assert!(parsed.is_async_invocation());
}

#[test]
fn normalize_schema_keeps_guard_with_string_or_symbol_key() {
  for key in [Edn::Str(Arc::from(":guard")), Edn::Symbol(Arc::from("guard"))] {
    let schema = Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("kind"), Edn::tag("fn")),
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::tag("dynamic")]))),
      (Edn::tag("return"), Edn::tag("bool")),
      (key, Edn::tag("number")),
    ])));
    let normalized = normalize_schema_edn(&schema).expect("canonical guard schema");
    let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&normalized).expect("normalized predicate");
    assert_eq!(parsed.guard.as_deref(), Some(&CalcitTypeAnnotation::Number));
    let serialized = parsed.to_schema_edn();
    let round_trip = CalcitTypeAnnotation::parse_fn_schema_from_edn(&serialized).expect("serialized predicate");
    assert_eq!(round_trip.guard, parsed.guard);
  }
}

#[test]
fn data_definition_schema_uses_definition_kind_marker() {
  for (head, marker) in [
    ("defstruct", "struct-def"),
    ("defenum", "enum-def"),
    ("deftrait", "trait"),
    ("defimpl", "impl"),
  ] {
    let code = Cirru::List(vec![Cirru::leaf(head)]);
    let normalized = normalize_schema_for_code(&code, &DYNAMIC_TYPE);
    assert!(
      matches!(normalized.as_ref(), CalcitTypeAnnotation::OpenFamily(family) if family.tag_name() == marker),
      "{head} should normalize Dynamic to {marker}, got {normalized}"
    );
    assert!(
      !matches!(normalized.as_ref(), CalcitTypeAnnotation::Dynamic),
      "{head} definition marker must not remain Dynamic"
    );
  }
}

#[test]
fn explicit_data_definition_schema_is_not_overwritten() {
  let code = Cirru::List(vec![Cirru::leaf("defstruct")]);
  let explicit = Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct));
  assert_eq!(normalize_schema_for_code(&code, &explicit), explicit);
}

#[test]
fn edn_schema_round_trip_preserves_absence_and_explicit_dynamic() {
  let missing = CodeEntry::from_code(Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("helper"),
    Cirru::List(vec![]),
    Cirru::leaf("1"),
  ]));
  let mut explicit = missing.clone();
  explicit.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  assert_ne!(definition_revision(&missing).unwrap(), definition_revision(&explicit).unwrap());

  for (entry, expected_missing) in [(missing, true), (explicit, false)] {
    let mut decoded = entry;
    for _ in 0..2 {
      let rendered = cirru_edn::format(&Edn::from(&decoded), true).unwrap();
      assert_eq!(rendered.contains(":schema"), !expected_missing, "{rendered}");
      decoded = CodeEntry::try_from(cirru_edn::parse(&rendered).unwrap()).unwrap();
      assert_eq!(schema_annotation_is_missing(&decoded.schema), expected_missing);
    }
  }
}

#[test]
fn binary_schema_round_trip_distinguishes_missing_and_explicit_dynamic() {
  let mut explicit = CodeEntry::from_code(Cirru::leaf("nil"));
  explicit.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  let bytes = rmp_serde::to_vec(&explicit).expect("explicit Dynamic entry should encode");
  let decoded: CodeEntry = rmp_serde::from_slice(&bytes).expect("explicit Dynamic entry should decode");
  assert!(!schema_annotation_is_missing(&decoded.schema));

  let missing = CodeEntry::from_code(Cirru::leaf("nil"));
  let bytes = rmp_serde::to_vec(&missing).expect("missing schema entry should encode");
  let decoded: CodeEntry = rmp_serde::from_slice(&bytes).expect("missing schema entry should decode");
  assert!(schema_annotation_is_missing(&decoded.schema));
}

#[test]
fn strict_loader_rejects_legacy_macro_schemas_with_snapshot_path() {
  let macro_code = Cirru::List(vec![Cirru::leaf("defmacro"), Cirru::leaf("legacy"), Cirru::List(vec![])]);
  for schema in [
    DYNAMIC_TYPE.clone(),
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Macro,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
  ] {
    let files = HashMap::from([(
      "app.main".to_owned(),
      FileInSnapShot {
        ns: NsEntry {
          doc: String::new(),
          code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("app.main")]),
        },
        defs: HashMap::from([(
          "legacy".to_owned(),
          CodeEntry {
            doc: String::new(),
            examples: vec![],
            tests: vec![],
            tags: HashSet::new(),
            code: macro_code.clone(),
            schema,
            ffi: None,
          },
        )]),
      },
    )]);
    let error = validate_strict_macro_schemas(&files, "fixtures/legacy.cirru").expect_err("legacy macro must be rejected");
    assert!(error.contains("snapshot.files[\"app.main\"].defs[\"legacy\"].schema"), "{error}");
    assert!(error.contains("Calcit 0.13.51"), "{error}");
    assert!(error.contains("fixtures/legacy.cirru"), "{error}");
  }
}

#[test]
fn test_code_entry_serializes_schema_as_wrapped_fn() {
  let entry = CodeEntry {
    doc: "wrapped schema".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: vec!["defn", "wrapped", "()", "nil"].into(),
    schema: std::sync::Arc::new(CalcitTypeAnnotation::Fn(std::sync::Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: std::sync::Arc::new(vec![]),
      where_bounds: std::sync::Arc::new(vec![]),
      arg_types: vec![],
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: std::sync::Arc::new(std::collections::HashSet::new()),
    }))),
    ffi: None,
  };

  let entry_edn: Edn = Edn::from(&entry);
  let schema = match entry_edn {
    Edn::Struct(struct_value) => struct_value
      .pairs
      .iter()
      .find(|(k, _)| k.arc_str().as_ref() == "schema")
      .map(|(_, v)| v.to_owned())
      .expect("schema field should exist"),
    _ => panic!("expected struct edn"),
  };

  let Edn::Quote(compact) = schema else {
    panic!("top-level schema should serialize as a compact quote");
  };
  assert_eq!(
    cirru_parser::format(&[compact], true.into()).expect("format compact").trim(),
    "Fn $ -> Dynamic"
  );
}

#[test]
fn code_entry_keeps_legacy_fn_schema_for_snapshot_level_rejection() {
  let code = cirru_parser::parse("defmacro demo (x) x")
    .expect("should parse code")
    .into_iter()
    .next()
    .expect("should have one node");
  let schema = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::tag("dynamic")]))),
      (Edn::tag("return"), Edn::tag("dynamic")),
    ])))],
  );

  let entry = Edn::struct_from_pairs(
    "CodeEntry",
    &[
      ("doc".into(), Edn::Str(Arc::from(""))),
      ("examples".into(), Edn::List(EdnListView(vec![]))),
      ("code".into(), code.into()),
      ("schema".into(), schema),
    ],
  );

  let entry: CodeEntry = entry.try_into().expect("code entry should parse");
  assert!(matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Fn(_)));
}

#[test]
fn defmacro_dynamic_schema_is_not_normalized_to_a_macro_contract() {
  let code = Cirru::List(vec![Cirru::leaf("defmacro"), Cirru::leaf("demo"), Cirru::List(vec![])]);
  let normalized = normalize_schema_for_code(&code, &DYNAMIC_TYPE);
  assert!(matches!(normalized.as_ref(), CalcitTypeAnnotation::Dynamic));
}

#[test]
fn strict_macro_schema_round_trips_without_legacy_origin_metadata() {
  let entry = CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: Cirru::List(vec![Cirru::leaf("defmacro"), Cirru::leaf("demo"), Cirru::List(vec![])]),
    schema: parse_schema_annotation_for_write(
      &cirru_parser::parse(":: 'Macro\n  {} (:required $ [])\n    :expansion $ :: 'Expr 'Dynamic\n    :capabilities $ #{}")
        .expect("strict schema syntax")
        .into_iter()
        .next()
        .expect("strict schema node"),
    )
    .expect("strict schema"),
    ffi: None,
  };
  let encoded = Edn::from(&entry);
  let text = cirru_edn::format(&encoded, true).expect("strict macro CodeEntry should format");
  assert!(
    !text.contains(":legacy-origin"),
    "strict schema must not serialize legacy metadata: {text}"
  );
  let parsed = cirru_edn::parse(&text).expect("legacy macro CodeEntry should parse");
  let reloaded: CodeEntry = parsed.try_into().expect("strict macro CodeEntry should reload");
  let CalcitTypeAnnotation::Macro(_signature) = reloaded.schema.as_ref() else {
    panic!("reloaded schema should remain a macro");
  };
}

#[test]
fn legacy_macro_fn_schema_is_not_parsed_as_a_macro_signature() {
  // Simulate writing a :kind :macro schema and reading it back
  let schema_text = "{} (:kind :macro) (:return :bool) (:args ([] :number :number))";
  let schema_cirru = cirru_parser::parse(schema_text)
    .expect("should parse")
    .into_iter()
    .next()
    .expect("should have one node");

  // Convert to EDN (as done by handle_schema)
  let schema_edn = schema_cirru_to_edn(schema_cirru);
  assert!(!matches!(schema_edn, Edn::Nil), "schema_edn must not be Nil: {schema_edn:?}");

  assert!(CalcitTypeAnnotation::parse_macro_signature_from_edn(&schema_edn).is_none());
}

#[test]
fn schema_writer_rejects_legacy_macro_function_schema() {
  let schema = cirru_parser::parse(":: 'Macro\n  {} (:return 'Bool)\n    :args $ [] 'Number")
    .expect("legacy schema syntax should parse")
    .into_iter()
    .next()
    .expect("legacy schema node");
  let error = parse_schema_annotation_for_write(&schema).expect_err("legacy macro function schema must be rejected");
  assert!(error.contains("no longer writable"), "unexpected error: {error}");
}

#[test]
fn phase_aware_macro_schema_writes_and_loads_as_macro_signature() {
  let schema = cirru_parser::parse(
      ":: 'Macro\n  {} (:generics $ [] 'T)\n    :required $ [] 'SyntaxSymbol (:: 'Expr 'T)\n    :optional $ [] 'SyntaxList\n    :rest 'Syntax\n    :expansion $ :: 'Expr 'T\n    :capabilities $ #{} :platform-read :log",
    )
    .expect("strict macro schema should parse")
    .into_iter()
    .next()
    .expect("schema node");
  let annotation = parse_schema_annotation_for_write(&schema).expect("strict macro schema should validate");
  let CalcitTypeAnnotation::Macro(signature) = annotation.as_ref() else {
    panic!("strict macro schema must not become Fn: {annotation:?}")
  };
  assert!(signature.is_strict());
  assert_eq!(signature.required_inputs.len(), 2);
  assert_eq!(signature.optional_inputs.len(), 1);
  assert!(signature.rest_input.is_some());
  assert!(signature.capabilities.contains(&crate::calcit::MacroCapability::PlatformRead));
  assert!(signature.capabilities.contains(&crate::calcit::MacroCapability::Log));

  let saved = schema_annotation_to_edn(annotation.as_ref());
  let loaded = parse_loaded_schema_annotation(&saved, "test macro schema").expect("saved strict signature should reload");
  assert_eq!(loaded, annotation);
}

#[test]
fn macro_schema_rejects_disallowed_compile_time_capabilities() {
  for forbidden in [
    ":env-read",
    ":fs-read",
    ":clock-read",
    ":mutable-state",
    ":fs-write",
    ":process",
    ":host-ffi",
  ] {
    let schema = cirru_parser::parse(&format!(
      ":: 'Macro\n  {{}} (:required $ [])\n    :expansion $ :: 'Expr 'String\n    :capabilities $ #{{}} {forbidden}"
    ))
    .expect("schema syntax")
    .into_iter()
    .next()
    .expect("schema node");
    let error = parse_schema_annotation_for_write(&schema).expect_err("disallowed capability must be rejected on write");
    assert!(
      error.contains("not allowed on `Macro` schemas"),
      "unexpected error for {forbidden}: {error}"
    );
  }
}

#[test]
fn macro_schema_rejects_unknown_compile_time_capabilities() {
  let schema = cirru_parser::parse(
    ":: 'Macro\n  {} (:required $ [])\n    :expansion $ :: 'Expr 'String\n    :capabilities $ #{} :network-everything",
  )
  .expect("schema syntax")
  .into_iter()
  .next()
  .expect("schema node");
  let error = parse_schema_annotation_for_write(&schema).expect_err("unknown capabilities must not silently become pure");
  assert!(error.contains("Unknown macro capability"), "unexpected error: {error}");
}

#[test]
fn macro_schema_rejects_non_tag_compile_time_capabilities() {
  let schema =
    cirru_parser::parse(":: 'Macro\n  {} (:required $ [])\n    :expansion $ :: 'Expr 'String\n    :capabilities $ #{} env-read")
      .expect("schema syntax")
      .into_iter()
      .next()
      .expect("schema node");
  let error = parse_schema_annotation_for_write(&schema).expect_err("capability symbols must not pass as tags");
  assert!(error.contains("colon-prefixed tag"), "unexpected error: {error}");
}

#[test]
fn bundled_core_defmacros_require_phase_aware_contracts() {
  let core_file_content =
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to read calcit-core.cirru");
  let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");
  let snapshot =
    load_snapshot_data(&edn_data, concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to parse snapshot");
  let mut macro_count = 0;
  let mut legacy_macros = vec![];

  for (ns_name, file) in &snapshot.files {
    for (def_name, entry) in &file.defs {
      if !code_declares_macro(&entry.code) {
        continue;
      }
      macro_count += 1;
      let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() else {
        panic!("{ns_name}/{def_name} should load as MacroSignature");
      };
      if !signature.is_strict() {
        legacy_macros.push(format!("{ns_name}/{def_name}"));
      }
    }
  }

  legacy_macros.sort();
  assert!(
    legacy_macros.is_empty(),
    "bundled macros must declare phase-aware contracts instead of legacy whole-Dynamic schemas: {legacy_macros:?}"
  );
  assert_eq!(
    macro_count, 62,
    "update the audited bundled macro inventory when core macros change"
  );

  let core_defs = &snapshot.files["calcit.core"].defs;
  for (macro_name, expected_generics, expected_enum) in [
    ("let?", &["T", "E"][..], "Result"),
    ("let-ok?", &["T", "E"][..], "Result"),
    ("let-some?", &["T"][..], "Option"),
  ] {
    let entry = core_defs
      .get(macro_name)
      .unwrap_or_else(|| panic!("missing core macro {macro_name}"));
    let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() else {
      panic!("calcit.core/{macro_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{macro_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{macro_name} should be compile-time pure");
    assert_eq!(
      signature.generics.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
      expected_generics,
      "{macro_name} generics"
    );
    assert_eq!(
      signature.required_inputs.as_slice(),
      &[crate::calcit::MacroSyntaxType::SyntaxList],
      "{macro_name} required inputs"
    );
    assert_eq!(
      signature.rest_input,
      Some(crate::calcit::MacroSyntaxType::Syntax),
      "{macro_name} rest input"
    );
    assert!(
      matches!(
        &signature.expansion,
        crate::calcit::MacroExpansionType::Expr(inner)
          if matches!(
            inner.as_ref(),
            CalcitTypeAnnotation::TypeRef(name, _)
              if name.as_ref() == expected_enum || name.as_ref() == format!("calcit.core/{expected_enum}")
          )
      ),
      "{macro_name} expansion should target {expected_enum}, got {:?}",
      signature.expansion
    );
  }
}

#[test]
fn test_load_snapshot_preserves_selected_real_world_schemas() {
  let _guard = crate::program::lock_program_test_state();
  let core_file_content =
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to read calcit-core.cirru");
  let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");
  let snapshot =
    load_snapshot_data(&edn_data, concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to parse snapshot");

  let core_file = snapshot.files.get("calcit.core").expect("calcit.core file should exist");

  for def_name in ["&+", "%{}", "deftrait", "not", "not=", "noted", "nth", "number?", "option:map"] {
    let entry = core_file.defs.get(def_name).unwrap_or_else(|| panic!("missing def: {def_name}"));
    if matches!(def_name, "%{}" | "deftrait" | "noted") {
      assert!(
        matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Macro(_)),
        "{def_name} should load as MacroSignature"
      );
    } else {
      assert!(
        matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Fn(_)),
        "schema for {def_name} should stay fn-like"
      );
    }
  }

  let CalcitTypeAnnotation::Macro(js_object) = core_file.defs["js-object"].schema.as_ref() else {
    panic!("js-object should load as MacroSignature");
  };
  assert!(js_object.is_strict());
  assert!(matches!(js_object.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
  assert!(matches!(
    js_object.expansion,
    crate::calcit::MacroExpansionType::Expr(ref inner)
      if matches!(inner.as_ref(), CalcitTypeAnnotation::JsObject)
  ));
  assert!(
    js_object.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    "js-object should retain its js-ffi backend feature"
  );

  for def_name in ["let", "fn", "cond", "do"] {
    let entry = core_file.defs.get(def_name).unwrap_or_else(|| panic!("missing def: {def_name}"));
    let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert_eq!(
      signature.generics.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
      vec!["T"],
      "{def_name} generics"
    );
    assert!(
      matches!(signature.expansion, crate::calcit::MacroExpansionType::Expr(ref inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")),
      "{def_name} should express a transparent generic Expr<T> result"
    );
  }

  {
    let entry = core_file.defs.get("and").expect("missing def: and");
    let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() else {
      panic!("and should load as MacroSignature");
    };
    assert!(signature.is_strict(), "and should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "and should be compile-time pure");
    assert!(matches!(
      signature.required_inputs.as_slice(),
      [crate::calcit::MacroSyntaxType::Expr(inner)] if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
    ));
    assert!(matches!(
      signature.rest_input,
      Some(crate::calcit::MacroSyntaxType::Expr(ref inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
    ));
    assert!(matches!(
      signature.expansion,
      crate::calcit::MacroExpansionType::Expr(ref inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
    ));
  }

  let CalcitTypeAnnotation::Macro(def_signature) = core_file.defs["def"].schema.as_ref() else {
    panic!("def should load as MacroSignature");
  };
  assert!(def_signature.is_strict());
  assert!(def_signature.capabilities.is_empty());
  assert_eq!(def_signature.generics.iter().map(AsRef::as_ref).collect::<Vec<_>>(), vec!["T"]);
  assert!(matches!(
    def_signature.required_inputs.as_slice(),
    [
      crate::calcit::MacroSyntaxType::SyntaxSymbol,
      crate::calcit::MacroSyntaxType::Expr(value)
    ] if matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
  ));
  assert!(def_signature.optional_inputs.is_empty());
  assert!(def_signature.rest_input.is_none());
  assert!(matches!(
    def_signature.expansion,
    crate::calcit::MacroExpansionType::Expr(ref value)
      if matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
  ));

  for (def_name, expected_output, rest_is_list) in [
    ("deftrait", "trait", true),
    ("defstruct", "struct-def", true),
    ("defimpl", "impl", false),
    ("defenum", "enum-def", true),
  ] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert!(signature.optional_inputs.is_empty(), "{def_name} should not have optional inputs");
    match def_name {
      "defimpl" => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::Syntax, crate::calcit::MacroSyntaxType::Syntax]
      )),
      _ => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::Syntax]
      )),
    }
    if rest_is_list {
      assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
    } else {
      assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
    }
    assert!(matches!(
      signature.expansion,
      crate::calcit::MacroExpansionType::Expr(ref output)
        if matches!(output.as_ref(), CalcitTypeAnnotation::OpenFamily(family) if family.tag_name() == expected_output)
    ));
  }

  for def_name in ["->", "->%", "\\"] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert!(signature.optional_inputs.is_empty(), "{def_name} should not have optional inputs");
    match def_name {
      "->" | "->%" => {
        assert_eq!(signature.generics.iter().map(AsRef::as_ref).collect::<Vec<_>>(), vec!["A", "T"]);
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::Expr(value)]
            if matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "A")
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      "\\" => {
        assert!(signature.required_inputs.is_empty());
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      _ => unreachable!(),
    }
    if def_name == "\\" {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref output)
          if matches!(output.as_ref(), CalcitTypeAnnotation::DynFn)
      ));
    } else {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref output)
          if matches!(output.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
      ));
    }
  }

  for def_name in ["let[]", "loop", "struct-with", "swap!", "&doseq"] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert!(signature.optional_inputs.is_empty(), "{def_name} should not have optional inputs");
    match def_name {
      "loop" | "&doseq" => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::SyntaxList]
      )),
      "let[]" => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::SyntaxList, crate::calcit::MacroSyntaxType::Expr(value)]
          if matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "A")
      )),
      "struct-with" => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::Expr(value)]
          if matches!(value.as_ref(), CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct))
      )),
      "swap!" => assert!(matches!(
        signature.required_inputs.as_slice(),
        [crate::calcit::MacroSyntaxType::Expr(reference), crate::calcit::MacroSyntaxType::Expr(function)]
          if matches!(reference.as_ref(), CalcitTypeAnnotation::Ref(value, _) if matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"))
            && matches!(function.as_ref(), CalcitTypeAnnotation::DynFn)
      )),
      _ => unreachable!(),
    }
    if def_name == "struct-with" {
      assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref output)
          if matches!(output.as_ref(), CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct))
      ));
    } else if def_name == "swap!" {
      assert_eq!(signature.generics.as_slice(), &[Arc::from("T")]);
      assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref output)
          if matches!(output.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
      ));
    } else {
      assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      let expected_unit = def_name == "&doseq";
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref output)
          if (expected_unit && matches!(output.as_ref(), CalcitTypeAnnotation::Unit))
            || (!expected_unit && matches!(output.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"))
      ));
    }
  }

  for def_name in ["let", "fn"] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      unreachable!()
    };
    assert!(matches!(
      signature.required_inputs.as_slice(),
      [crate::calcit::MacroSyntaxType::SyntaxList]
    ));
    assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
  }

  let CalcitTypeAnnotation::Macro(cond_signature) = core_file.defs["cond"].schema.as_ref() else {
    unreachable!()
  };
  assert!(cond_signature.required_inputs.is_empty());
  assert!(matches!(
    cond_signature.rest_input,
    Some(crate::calcit::MacroSyntaxType::SyntaxList)
  ));

  for def_name in ["assert", "assert-detect", "assert="] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert_eq!(signature.generics.len(), 2);
    assert_eq!(signature.required_inputs.len(), 2);
    assert!(signature.required_inputs.iter().all(
      |input| matches!(input, crate::calcit::MacroSyntaxType::Expr(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(_)))
    ));
    assert!(matches!(
      signature.expansion,
      crate::calcit::MacroExpansionType::Expr(ref inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Unit)
    ));
  }

  for (def_name, required, optional, has_rest) in [
    ("or", 1, 0, true),
    ("when", 1, 0, true),
    ("when-not", 1, 0, true),
    ("if-not", 2, 0, true),
    ("if-let", 2, 0, true),
    ("when-let", 1, 0, true),
  ] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert_eq!(signature.required_inputs.len(), required, "{def_name} required inputs");
    assert_eq!(signature.optional_inputs.len(), optional, "{def_name} optional inputs");
    assert_eq!(signature.rest_input.is_some(), has_rest, "{def_name} rest input");
    match def_name {
      "or" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::Expr(inner)]
            if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
        ));
        assert!(matches!(
          signature.rest_input,
          Some(crate::calcit::MacroSyntaxType::Expr(ref inner))
            if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
        ));
      }
      "when" | "when-not" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::Expr(inner)]
            if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      "if-not" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [
            crate::calcit::MacroSyntaxType::Expr(cond),
            crate::calcit::MacroSyntaxType::Syntax
          ] if matches!(cond.as_ref(), CalcitTypeAnnotation::Bool)
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      "if-let" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::SyntaxList, crate::calcit::MacroSyntaxType::Syntax]
        ));
        assert!(signature.optional_inputs.is_empty());
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      "when-let" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::SyntaxList]
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      _ => unreachable!(),
    }
    if def_name == "when-let" {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if matches!(
            inner.as_ref(),
            CalcitTypeAnnotation::TypeRef(name, args)
              if matches!(name.as_ref(), "Option" | "calcit.core/Option")
                && matches!(args.as_slice(), [item] if matches!(item.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v.as_ref() == "T"))
          )
      ));
    } else if def_name == "or" {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if matches!(inner.as_ref(), CalcitTypeAnnotation::Bool)
      ));
    } else if matches!(def_name, "when" | "when-not") {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if matches!(inner.as_ref(), CalcitTypeAnnotation::Unit)
      ));
    } else {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v.as_ref() == "T")
      ));
    }
  }

  for def_name in ["&list-match-internal", "struct-match", "&struct-match-internal", "case", "&case"] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert!(signature.optional_inputs.is_empty(), "{def_name} should not have optional inputs");
    assert!(matches!(
      signature.expansion,
      crate::calcit::MacroExpansionType::Expr(ref inner)
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
    ));
    match def_name {
      "struct-match" | "&struct-match-internal" | "case" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::Expr(inner)]
            if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "A")
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
      }
      "&list-match-internal" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [
            crate::calcit::MacroSyntaxType::Expr(inner),
            crate::calcit::MacroSyntaxType::Expr(empty_branch),
            crate::calcit::MacroSyntaxType::SyntaxList
          ] if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(a) if a.as_ref() == "A")
            && matches!(empty_branch.as_ref(), CalcitTypeAnnotation::TypeVar(b) if b.as_ref() == "B")
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      "&case" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [
            crate::calcit::MacroSyntaxType::Expr(item),
            crate::calcit::MacroSyntaxType::Expr(default),
            crate::calcit::MacroSyntaxType::SyntaxList
          ] if matches!(item.as_ref(), CalcitTypeAnnotation::TypeVar(a) if a.as_ref() == "A")
            && matches!(default.as_ref(), CalcitTypeAnnotation::TypeVar(b) if b.as_ref() == "B")
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
      }
      _ => unreachable!(),
    }
  }

  for def_name in ["{}", "%{}", "{,}"] {
    let CalcitTypeAnnotation::Macro(signature) = core_file.defs[def_name].schema.as_ref() else {
      panic!("{def_name} should load as MacroSignature");
    };
    assert!(signature.is_strict(), "{def_name} should use a phase-aware contract");
    assert!(signature.capabilities.is_empty(), "{def_name} should be compile-time pure");
    assert!(signature.optional_inputs.is_empty(), "{def_name} should not have optional inputs");
    match def_name {
      "{}" => {
        assert!(signature.required_inputs.is_empty());
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
      }
      "%{}" => {
        assert!(matches!(
          signature.required_inputs.as_slice(),
          [crate::calcit::MacroSyntaxType::Syntax]
        ));
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::SyntaxList)));
      }
      "{,}" => {
        assert!(signature.required_inputs.is_empty());
        assert!(matches!(signature.rest_input, Some(crate::calcit::MacroSyntaxType::Syntax)));
      }
      _ => unreachable!(),
    }
    if def_name == "%{}" {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if inner.as_ref()
            == &CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct)
      ));
    } else {
      assert!(matches!(
        signature.expansion,
        crate::calcit::MacroExpansionType::Expr(ref inner)
          if matches!(
            inner.as_ref(),
            CalcitTypeAnnotation::Map(key, value)
              if matches!(key.as_ref(), CalcitTypeAnnotation::TypeVar(k) if k.as_ref() == "K")
                && matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v.as_ref() == "V")
          )
      ));
    }
  }

  let test_file = snapshot.files.get("calcit.test").expect("calcit.test file should exist");
  for def_name in ["is", "is-not=", "is-throws", "is=", "throws?"] {
    let CalcitTypeAnnotation::Macro(signature) = test_file.defs[def_name].schema.as_ref() else {
      panic!("calcit.test/{def_name} should load as MacroSignature");
    };
    let expected_input_count = match def_name {
      "is" | "is-throws" | "throws?" => 1,
      "is-not=" | "is=" => 2,
      _ => unreachable!(),
    };
    assert!(signature.is_strict(), "calcit.test/{def_name} should use a phase-aware contract");
    assert!(
      signature.capabilities.is_empty(),
      "calcit.test/{def_name} should be compile-time pure"
    );
    assert_eq!(signature.required_inputs.len(), expected_input_count);
    assert!(signature.required_inputs.iter().all(|input| match input {
      crate::calcit::MacroSyntaxType::Expr(inner) if def_name == "is" => inner.as_ref() == &CalcitTypeAnnotation::Bool,
      crate::calcit::MacroSyntaxType::Expr(inner) => matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(_)),
      _ => false,
    }));
    let expected = if def_name == "throws?" {
      &CalcitTypeAnnotation::Bool
    } else {
      &CalcitTypeAnnotation::Unit
    };
    assert!(matches!(
      signature.expansion,
      crate::calcit::MacroExpansionType::Expr(ref inner) if inner.as_ref() == expected
    ));
  }
}

#[test]
fn test_save_snapshot_round_trip_keeps_real_world_schema_markers() {
  let core_file_content =
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to read calcit-core.cirru");
  let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");
  let snapshot =
    load_snapshot_data(&edn_data, concat!(env!("CARGO_MANIFEST_DIR"), "/cirru/calcit-core.cirru")).expect("Failed to parse snapshot");

  let temp_path = std::env::temp_dir().join(format!("calcit-schema-roundtrip-{}.cirru", std::process::id()));

  save_snapshot_to_file(&temp_path, &snapshot).expect("round-trip save should succeed");
  let saved = fs::read_to_string(&temp_path).expect("should read saved snapshot");
  let saved_edn = cirru_edn::parse(&saved).expect("saved snapshot should remain valid EDN");
  let saved_snapshot =
    load_snapshot_data(&saved_edn, temp_path.to_str().expect("temp path should be utf-8")).expect("saved snapshot should load again");

  let source_core_file = snapshot.files.get("calcit.core").expect("source calcit.core file should exist");
  let saved_core_file = saved_snapshot
    .files
    .get("calcit.core")
    .expect("saved calcit.core file should exist");

  for def_name in ["&+", "%{}", "not", "not=", "noted", "nth", "number?", "option:map"] {
    let source_entry = source_core_file
      .defs
      .get(def_name)
      .unwrap_or_else(|| panic!("missing source def: {def_name}"));
    let saved_entry = saved_core_file
      .defs
      .get(def_name)
      .unwrap_or_else(|| panic!("missing saved def: {def_name}"));
    // Parallel tests may populate the core registry between the two loads,
    // causing the latter parser to qualify `Option` as `calcit.core/Option`.
    // Those references are nominally equivalent; the round-trip contract is
    // semantic type equality, while the assertions below separately protect
    // the serialized Fn/Macro markers.
    assert!(
      saved_entry.schema.is_compatible_with(source_entry.schema.as_ref())
        && source_entry.schema.is_compatible_with(saved_entry.schema.as_ref()),
      "schema should round-trip for {def_name}: source={:?}, saved={:?}",
      source_entry.schema,
      saved_entry.schema
    );
  }

  let _ = fs::remove_file(&temp_path);

  assert!(
    saved.contains("&+ $ %{} 'CodeEntry") && saved.contains(":schema $ quote $ Fn"),
    "saved snapshot should retain wrapped fn schemas"
  );
  assert!(
    saved.contains("%{} $ %{} 'CodeEntry") && saved.contains(":schema $ quote $ Macro"),
    "saved snapshot should retain wrapped macro schemas"
  );
}

#[test]
fn test_custom_kind_schema_tags_round_trip_instead_of_degrading_to_dynamic() {
  // Regression test: `:struct`/`:enum`/`:trait`/`:impl`/`:record` shorthand tags load
  // into `CalcitTypeAnnotation::OpenFamily` (see `from_tag_name`). Any file
  // save previously coerced these back through `builtin_tag_name`, which doesn't know
  // about `Custom` and silently fell back to `:dynamic`, destroying the original kind
  // on every unrelated `calcit edit`/`calcit tree` write to the containing file.
  for kind in ["struct", "trait", "impl", "record"] {
    let schema = CalcitTypeAnnotation::from_tag_name(kind);
    let edn = schema_annotation_to_edn(&schema);
    assert_eq!(
      edn,
      Edn::enum_value(CalcitTypeAnnotation::canonical_type_symbol_name(kind).expect("known kind"), vec![]),
      "schema kind `:{kind}` must round-trip as a canonical symbol, not degrade to dynamic"
    );
  }
}

#[test]
fn test_zero_payload_canonical_schema_wrappers_survive_repeated_round_trips() {
  for symbol in [
    "Dynamic",
    "Unit",
    "Bool",
    "Number",
    "String",
    "Symbol",
    "Tag",
    "List",
    "Map",
    "Set",
    "Fn",
    "Ref",
    "Buffer",
    "CirruQuote",
    "JsObject",
    "Struct",
    "StructDef",
    "EnumDef",
    "Trait",
    "Impl",
  ] {
    let serialized = Edn::enum_value(symbol, vec![]);
    let first = parse_loaded_schema_annotation(&serialized, "test/schema").unwrap_or_else(|error| panic!("{symbol}: {error}"));
    let first_saved = schema_annotation_to_edn(first.as_ref());
    assert_eq!(first_saved, serialized, "{symbol} should survive the first save");

    let second = parse_loaded_schema_annotation(&first_saved, "test/schema").unwrap_or_else(|error| panic!("{symbol}: {error}"));
    assert_eq!(
      schema_annotation_to_edn(second.as_ref()),
      serialized,
      "{symbol} should not degrade on the second save"
    );
  }
  let err = parse_loaded_schema_annotation(&Edn::enum_value("Enum", vec![]), "test/schema")
    .expect_err("zero-payload Enum wrapper should be rejected as retired AnonymousEnum");
  assert!(err.contains("E_REMOVED_SYNTAX"), "expected E_REMOVED_SYNTAX, got: {err}");
}

#[test]
fn test_zero_payload_macro_schema_wrapper_canonicalizes_to_dyn_fn() {
  let parsed = parse_loaded_schema_annotation(&Edn::enum_value("Macro", vec![]), "test/schema").unwrap();
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::DynFn));

  let canonical = Edn::enum_value("Fn", vec![]);
  let first_saved = schema_annotation_to_edn(parsed.as_ref());
  assert_eq!(first_saved, canonical);

  let second = parse_loaded_schema_annotation(&first_saved, "test/schema").unwrap();
  assert!(matches!(second.as_ref(), CalcitTypeAnnotation::DynFn));
  assert_eq!(schema_annotation_to_edn(second.as_ref()), canonical);
}

#[test]
fn test_validate_serialized_snapshot_content_rejects_double_quoted_generics() {
  let content = r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ []
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! (x) x)
          :examples $ []
          :schema $ :: :fn
            {} (:args $ [] :dynamic) (:generics $ [] ''T) (:return :dynamic)
"#;

  for content in [
    content.to_owned(),
    content.replace("%{} :FileEntry", "{}").replace("%{} :CodeEntry", "{}"),
  ] {
    let err = validate_serialized_snapshot_content(&content).expect_err("serialized snapshot should reject double-quoted generics");
    assert!(
      err.contains("serialized snapshot has invalid `:schema`") && err.contains("excess leading quotes"),
      "unexpected error: {err}"
    );
  }
}

#[test]
fn test_load_snapshot_reports_empty_top_level_version_with_field_context() {
  let content = r#"{} (:package |mini)
  :version ||
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ []
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () nil)
          :examples $ []
          :schema nil
"#;

  let edn_data = cirru_edn::parse(content).expect("snapshot text should parse as EDN");
  let err = load_snapshot_data(&edn_data, "mini.cirru").expect_err("empty top-level version should fail on load");

  assert!(err.contains("snapshot.version cannot be empty"), "unexpected error: {err}");
  assert!(err.contains("||"), "unexpected error: {err}");
}

#[test]
fn test_entry_type_slots_and_feature_policy_round_trip_for_default_and_named_entries() {
  let content = r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :js) (:init-fn |mini/main!) (:reload-fn 'mini/reload!)
      :description "|Browser client entry"
      :target :browser
      :modules $ []
      :type-slots $ {} (:dispatch-op 'mini.schema/ClientOp)
      :feature-policy $ {} (:js-ffi :error)
    :server $ {} (:mode :native) (:init-fn 'mini/server-main!) (:reload-fn 'mini/reload!)
      :description "|HTTP server entry"
      :target :node
      :modules $ []
      :type-slots $ {} (:dispatch-op 'mini.schema/ServerOp) (:optional-op 'Dynamic)
      :feature-policy $ {} (:js-ffi :warn)
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |) (:code $ quote (defn main! () nil)) (:examples $ []) (:schema nil)
        |reload! $ %{} :CodeEntry (:doc |) (:code $ quote (defn reload! () nil)) (:examples $ []) (:schema nil)
"#;

  let edn_data = cirru_edn::parse(content).expect("snapshot text should parse as EDN");
  let snapshot = load_snapshot_data(&edn_data, "mini.cirru").expect("snapshot should load");
  assert_eq!(
    snapshot.entries[DEFAULT_ENTRY_NAME]
      .type_slots
      .get("dispatch-op")
      .map(String::as_str),
    Some("mini.schema/ClientOp")
  );
  assert_eq!(snapshot.entries[DEFAULT_ENTRY_NAME].mode, SnapshotRunMode::Js);
  assert_eq!(snapshot.entries[DEFAULT_ENTRY_NAME].description, "Browser client entry");
  assert_eq!(snapshot.entries[DEFAULT_ENTRY_NAME].target, Some(SnapshotTarget::Browser));
  assert_eq!(
    snapshot.entries[DEFAULT_ENTRY_NAME].feature_policy.get("js-ffi"),
    Some(&FeaturePolicy::Error)
  );
  let server = snapshot.entries.get("server").expect("server entry");
  assert_eq!(server.description, "HTTP server entry");
  assert_eq!(server.target, Some(SnapshotTarget::Node));
  assert_eq!(
    server.type_slots.get("dispatch-op").map(String::as_str),
    Some("mini.schema/ServerOp")
  );
  assert_eq!(server.type_slots.get("optional-op").map(String::as_str), Some(":dynamic"));
  assert_eq!(server.feature_policy.get("js-ffi"), Some(&FeaturePolicy::Warn));

  let rendered = render_snapshot_content(&snapshot).expect("snapshot should render");
  assert!(
    !rendered.contains(":version"),
    "snapshot version must stay in deps.cirru, not calcit.cirru: {rendered}"
  );
  assert!(
    rendered.contains(":init-fn 'mini/main!"),
    "entry function should be stored as a symbol: {rendered}"
  );
  assert!(
    rendered.contains(":reload-fn 'mini/reload!"),
    "entry function should be stored as a symbol: {rendered}"
  );
  assert!(
    rendered.contains(":dispatch-op 'mini.schema/ClientOp") && rendered.contains(":optional-op 'Dynamic"),
    "type-slot bindings should be stored as symbols: {rendered}"
  );
  // 0.37.0 rejects string and `:dynamic` bindings at load; only `edit format` reads them.
  let legacy = content
    .replace("(:dispatch-op 'mini.schema/ServerOp)", "(:dispatch-op |mini.schema/ServerOp)")
    .replace("(:optional-op 'Dynamic)", "(:optional-op :dynamic)");
  let legacy_edn = cirru_edn::parse(&legacy).expect("legacy snapshot text should parse as EDN");
  assert_eq!(
    collect_type_slot_spelling_hits(&legacy_edn, "server"),
    vec![
      "type slot `:dispatch-op` is bound with the string `|mini.schema/ServerOp`; write the symbol `mini.schema/ServerOp` instead"
        .to_owned(),
      "type slot `:optional-op` is bound with the tag `:dynamic`; write the symbol `Dynamic` instead".to_owned(),
    ]
  );
  let err = load_snapshot_data(&legacy_edn, "mini.cirru").expect_err("legacy type-slot bindings should fail to load");
  assert!(
    err.contains(LEGACY_TYPE_SYNTAX_CODE) && err.contains("entry `server`") && err.contains("edit format"),
    "{err}"
  );
  let (formatted, _) = load_snapshot_data_for_format(&legacy_edn, "mini.cirru").expect("edit format should read legacy bindings");
  assert_eq!(formatted.entries["server"].type_slots, server.type_slots);
  let rendered_edn = cirru_edn::parse(&rendered).expect("rendered snapshot should parse");
  assert!(collect_type_slot_spelling_hits(&rendered_edn, DEFAULT_ENTRY_NAME).is_empty());
  assert!(collect_type_slot_spelling_hits(&rendered_edn, "server").is_empty());
  let restored = load_snapshot_data(&rendered_edn, "mini.cirru").expect("rendered snapshot should load");
  assert_eq!(
    restored.entries[DEFAULT_ENTRY_NAME].type_slots,
    snapshot.entries[DEFAULT_ENTRY_NAME].type_slots
  );
  assert_eq!(restored.entries["server"].type_slots, server.type_slots);
  assert_eq!(
    restored.entries[DEFAULT_ENTRY_NAME].target,
    snapshot.entries[DEFAULT_ENTRY_NAME].target
  );
  assert_eq!(restored.entries["server"].target, server.target);
  assert_eq!(
    restored.entries[DEFAULT_ENTRY_NAME].feature_policy,
    snapshot.entries[DEFAULT_ENTRY_NAME].feature_policy
  );
  assert_eq!(restored.entries["server"].feature_policy, server.feature_policy);
}

#[test]
fn legacy_configs_are_rejected_with_current_format_migration_guidance() {
  let content = r#"{} (:package |mini)
  :configs $ {} (:init-fn |mini/main!) (:reload-fn |mini/reload!) (:version |1.2.3)
    :modules $ [] |legacy/
  :entries $ {}
  :files $ {}
"#;
  let edn_data = cirru_edn::parse(content).expect("legacy snapshot text should parse");
  let error = load_snapshot_data(&edn_data, "fixtures/mini.cirru").expect_err("legacy configs must be rejected");
  assert!(error.contains("Top-level `:configs` is retired"), "error: {error}");
  assert!(error.contains("current Calcit"), "error: {error}");
  assert!(error.contains("Runtime loading remains strict"), "error: {error}");
  assert!(error.contains("calcit 'fixtures/mini.cirru' edit format"), "error: {error}");
  assert!(error.contains("calcit 'fixtures/mini.cirru' --check-only"), "error: {error}");
}

fn legacy_direct_quote_snapshot(config_overrides: impl IntoIterator<Item = (&'static str, Edn)>) -> Edn {
  let mut configs = EdnMapView::default();
  configs.insert_key("init-fn", Edn::str("mini/main!"));
  configs.insert_key("reload-fn", Edn::str("mini/reload!"));
  configs.insert_key("version", Edn::str("1.2.3"));
  configs.insert_key("modules", Edn::List(EdnListView(vec![Edn::str("legacy/")])));
  for (key, value) in config_overrides {
    configs.insert_key(key, value);
  }

  let modern = CodeEntry::from_code(parse_one("defn modern () nil"));
  let mut defs = EdnMapView::default();
  defs.insert(Edn::str("main!"), Edn::Quote(parse_one("defn main! () nil")));
  defs.insert(Edn::str("modern"), Edn::from(&modern));
  let file = Edn::map_from_iter([
    (Edn::tag("ns"), Edn::Quote(vec!["ns", "mini.core"].into())),
    (Edn::tag("defs"), Edn::Map(defs)),
  ]);
  Edn::map_from_iter([
    (Edn::tag("package"), Edn::str("mini")),
    (Edn::tag("configs"), Edn::Map(configs)),
    (Edn::tag("entries"), Edn::Map(EdnMapView::default())),
    (Edn::tag("files"), Edn::map_from_iter([(Edn::str("mini.core"), file)])),
  ])
}

#[test]
fn format_loader_migrates_direct_quotes_and_configs_without_weakening_strict_loader() {
  let legacy = legacy_direct_quote_snapshot([]);
  let strict_error = load_snapshot_data(&legacy, "calcit.cirru").expect_err("strict loader must reject legacy configs");
  assert!(strict_error.contains("Top-level `:configs` is retired"), "error: {strict_error}");

  let mut direct_quotes_only = legacy.clone();
  let Edn::Map(root) = &mut direct_quotes_only else {
    panic!("legacy fixture root map")
  };
  root.0.remove(&Edn::tag("configs"));
  let default_entry = Edn::map_from_iter([
    (Edn::tag("mode"), Edn::tag("native")),
    (Edn::tag("init-fn"), Edn::Symbol("mini/main!".into())),
    (Edn::tag("reload-fn"), Edn::Symbol("mini/reload!".into())),
  ]);
  root.insert_key("entries", Edn::map_from_iter([(Edn::str(DEFAULT_ENTRY_NAME), default_entry)]));
  let strict_error =
    load_snapshot_data(&direct_quotes_only, "calcit.cirru").expect_err("strict loader must also reject direct-quote code");
  assert!(strict_error.contains("mini.core/:ns"), "error: {strict_error}");
  assert!(strict_error.contains("expected struct/map"), "error: {strict_error}");

  let (snapshot, migration) =
    load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("format loader should migrate the constrained legacy shape");
  assert_eq!(
    migration,
    SnapshotFormatMigration {
      direct_quote_namespaces: 1,
      direct_quote_definitions: 1,
      legacy_configs: true,
    }
  );
  assert_eq!(snapshot.version, "1.2.3");
  assert_eq!(snapshot.entries[DEFAULT_ENTRY_NAME].mode, SnapshotRunMode::Native);
  assert_eq!(snapshot.entries[DEFAULT_ENTRY_NAME].modules, vec!["legacy/"]);
  assert_eq!(snapshot.files["mini.core"].defs["main!"].schema, DYNAMIC_TYPE.clone());
  assert!(snapshot.files["mini.core"].defs.contains_key("modern"));

  let rendered = render_snapshot_content(&snapshot).expect("migrated snapshot should render canonically");
  assert!(!rendered.contains(":configs"), "rendered: {rendered}");
  assert!(rendered.contains(":entries"), "rendered: {rendered}");
  let canonical = cirru_edn::parse(&rendered).expect("canonical output should parse");
  load_snapshot_data(&canonical, "calcit.cirru").expect("canonical output should pass the strict loader");
}

#[test]
fn format_loader_migrates_legacy_named_entries_without_weakening_modern_entries() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else {
    panic!("legacy fixture root map")
  };
  let server = Edn::map_from_iter([
    (Edn::tag("init-fn"), Edn::str("mini.server/main!")),
    (Edn::tag("reload-fn"), Edn::str("mini.server/reload!")),
    (Edn::tag("modules"), Edn::List(EdnListView(vec![Edn::str("server-lib/")]))),
  ]);
  let mut node = server.clone();
  let Edn::Map(node_map) = &mut node else { panic!("entry map") };
  node_map.insert_key("mode", Edn::tag("js"));
  node_map.insert_key("target", Edn::tag("node"));
  root.insert_key(
    "entries",
    Edn::map_from_iter([(Edn::str("server"), server.clone()), (Edn::str("node"), node)]),
  );

  assert!(load_snapshot_data(&legacy, "calcit.cirru").is_err());
  let (snapshot, migration) = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("legacy named entries should migrate");
  assert!(migration.legacy_configs);
  assert_eq!(snapshot.entries["server"].mode, SnapshotRunMode::Native);
  assert_eq!(snapshot.entries["server"].init_fn, "mini.server/main!");
  assert_eq!(snapshot.entries["server"].reload_fn, "mini.server/reload!");
  assert_eq!(snapshot.entries["server"].modules, vec!["server-lib/"]);
  assert_eq!(snapshot.entries["node"].mode, SnapshotRunMode::Js);
  assert_eq!(snapshot.entries["node"].target, Some(SnapshotTarget::Node));

  let mut misspelled = legacy.clone();
  let Edn::Map(root) = &mut misspelled else {
    panic!("legacy root map")
  };
  let mut misspelled_server = server.clone();
  let Edn::Map(fields) = &mut misspelled_server else {
    panic!("entry map")
  };
  fields.insert_key("targte", Edn::tag("native"));
  root.insert_key("entries", Edn::map_from_iter([(Edn::str("server"), misspelled_server)]));
  let error =
    load_snapshot_data_for_format(&misspelled, "calcit.cirru").expect_err("unknown legacy entry fields must not be discarded");
  assert!(error.contains("entries.server: unknown field `:targte`"), "error: {error}");

  let rendered = render_snapshot_content(&snapshot).expect("migrated snapshot should render");
  let mut canonical = cirru_edn::parse(&rendered).expect("canonical output should parse");
  load_snapshot_data(&canonical, "calcit.cirru").expect("canonical entries must load strictly");
  let Edn::Map(root) = &mut canonical else {
    panic!("canonical root map")
  };
  let Edn::Map(entries) = root.0.get_mut(&Edn::tag("entries")).expect("entries") else {
    panic!("entries map")
  };
  entries.insert(Edn::str("server"), server);
  let error = load_snapshot_data_for_format(&canonical, "calcit.cirru").expect_err("modern named entries still require mode");
  assert!(error.contains("entries.server: missing `:mode`"), "error: {error}");

  let Edn::Map(root) = &mut legacy else { panic!("legacy root map") };
  let Edn::Map(entries) = root.0.get_mut(&Edn::tag("entries")).expect("entries") else {
    panic!("entries map")
  };
  let Edn::Map(server) = entries.0.get_mut(&Edn::str("server")).expect("server") else {
    panic!("entry map")
  };
  server.insert_key("mode", Edn::tag("invalid"));
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("explicit invalid modes must not be guessed");
  assert!(error.contains("entries.server.mode"), "error: {error}");

  let Edn::Map(root) = &mut legacy else { panic!("legacy root map") };
  root.insert_key(
    "entries",
    Edn::map_from_iter([(
      Edn::str(DEFAULT_ENTRY_NAME),
      Edn::map_from_iter([
        (Edn::tag("mode"), Edn::tag("native")),
        (Edn::tag("init-fn"), Edn::str("mini/main!")),
        (Edn::tag("reload-fn"), Edn::str("mini/reload!")),
      ]),
    )]),
  );
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("ambiguous defaults must still fail");
  assert!(error.contains("conflicts with existing `:entries.default`"), "error: {error}");
}

#[test]
fn format_loader_rejects_unknown_legacy_configs_fields() {
  let legacy = legacy_direct_quote_snapshot([("custom", Edn::Bool(true))]);
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("unknown legacy config must not be discarded");
  assert!(error.contains("legacy configs: unknown field `:custom`"), "error: {error}");
}

#[test]
fn format_loader_drops_only_named_legacy_entry_fields() {
  // #2052: historical editor metadata such as `:storage-key` blocks recovery until it is reviewed.
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else { panic!("legacy root map") };
  root.insert_key(
    "entries",
    Edn::map_from_iter([(
      Edn::tag("server"),
      Edn::map_from_iter([
        (Edn::tag("init-fn"), Edn::str("mini/main!")),
        (Edn::tag("reload-fn"), Edn::str("mini/reload!")),
        (Edn::tag("storage-key"), Edn::str("calcit.cirru")),
        (Edn::tag("port"), Edn::Number(6001.0)),
      ]),
    )]),
  );
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("unknown legacy fields must not be discarded");
  assert!(error.contains("--drop-legacy-entry-field server."), "error: {error}");

  for (targets, expected) in [
    (vec!["server.mode"], "is a current entry field"),
    (vec!["client.port"], "entry `client` does not exist"),
    (vec!["server.missing"], "has no `:missing` field"),
    (vec!["server"], "must be `<entry>.<field>`"),
    (vec![".port"], "neither part may be empty"),
    (vec!["server."], "neither part may be empty"),
    (vec!["server.:"], "neither part may be empty"),
    (vec!["server.:mode"], "is a current entry field"),
  ] {
    let targets = targets.into_iter().map(str::to_owned).collect::<Vec<_>>();
    let error = drop_legacy_entry_fields(&mut legacy.clone(), &targets).expect_err("invalid drop must fail");
    assert!(error.contains(expected), "{targets:?}: {error}");
  }

  let mut partial = legacy.clone();
  drop_legacy_entry_fields(&mut partial, &["server.storage-key".to_owned()]).expect("drop storage-key");
  let error = load_snapshot_data_for_format(&partial, "calcit.cirru").expect_err("unnamed fields stay rejected");
  assert!(error.contains("unknown field `:port`"), "error: {error}");

  let dropped =
    drop_legacy_entry_fields(&mut legacy, &["server.storage-key".to_owned(), "server.:port".to_owned()]).expect("drop reviewed fields");
  assert_eq!(
    dropped,
    vec![
      ("server.storage-key".to_owned(), "do |calcit.cirru".to_owned()),
      ("server.port".to_owned(), "do 6001".to_owned())
    ]
  );
  let (snapshot, migration) = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("reviewed legacy entry should migrate");
  assert!(migration.legacy_configs);
  assert_eq!(snapshot.entries["server"].init_fn, "mini/main!");
}

#[test]
fn format_loader_reports_all_entries_and_removes_normalized_field_aliases() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else { panic!("legacy root map") };
  let entry = |fields: Vec<(Edn, Edn)>| {
    Edn::map_from_iter(
      [
        (Edn::tag("init-fn"), Edn::str("mini/main!")),
        (Edn::tag("reload-fn"), Edn::str("mini/reload!")),
      ]
      .into_iter()
      .chain(fields),
    )
  };
  root.insert_key(
    "entries",
    Edn::map_from_iter([
      (
        Edn::str("server.prod"),
        entry(vec![
          (Edn::Symbol("port".into()), Edn::Number(6001.0)),
          (Edn::str(":port"), Edn::Number(6002.0)),
        ]),
      ),
      (Edn::str("worker"), entry(vec![(Edn::tag("storage-key"), Edn::str("worker.cirru"))])),
    ]),
  );
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("report every entry before migration");
  assert!(error.contains("entries.server.prod: unknown field `:port`"), "{error}");
  assert!(error.contains("entries.worker: unknown field `:storage-key`"), "{error}");
  assert!(
    error.contains("edit format --drop-legacy-entry-field server.prod.port --drop-legacy-entry-field worker.storage-key"),
    "{error}"
  );
  assert_eq!(error.matches("--drop-legacy-entry-field server.prod.port").count(), 1);

  let mut partial = legacy.clone();
  let removed = drop_legacy_entry_fields(&mut partial, &["server.prod.port".to_owned()]).expect("remove both normalized aliases");
  assert_eq!(removed.len(), 2);
  assert!(removed.iter().all(|(target, _)| target == "server.prod.port"));
  for value in ["do 6001", "do 6002"] {
    assert!(removed.iter().any(|(_, preview)| preview == value), "report original value {value}");
  }
  let error = load_snapshot_data_for_format(&partial, "calcit.cirru").expect_err("other entries remain protected");
  assert!(error.contains("entries.worker: unknown field `:storage-key`"), "{error}");
  assert!(!error.contains("server.prod.port"), "{error}");

  let removed = drop_legacy_entry_fields(&mut legacy, &["server.prod.port".to_owned(), "worker.storage-key".to_owned()])
    .expect("one reviewed command can remove every named field");
  assert_eq!(removed.len(), 3);
  let (snapshot, _) = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("all legacy entries migrate");
  for name in ["server.prod", "worker"] {
    assert_eq!(snapshot.entries[name].init_fn, "mini/main!");
    assert_eq!(snapshot.entries[name].mode, SnapshotRunMode::Native);
  }
  let rendered = render_snapshot_content(&snapshot).expect("canonical output");
  let canonical = cirru_edn::parse(&rendered).expect("parse canonical output");
  load_snapshot_data(&canonical, "calcit.cirru").expect("migrated entries load with the strict runtime loader");
}

#[test]
fn format_loader_treats_legacy_nil_version_as_absent() {
  let legacy = legacy_direct_quote_snapshot([("version", Edn::Nil)]);
  let (snapshot, migration) = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("legacy nil version should migrate");
  assert!(migration.legacy_configs);
  assert_eq!(snapshot.version, default_version());

  let rendered = render_snapshot_content(&snapshot).expect("migrated snapshot should render");
  let canonical = cirru_edn::parse(&rendered).expect("canonical output should parse");
  load_snapshot_data(&canonical, "calcit.cirru").expect("canonical output should pass the strict loader");
}

#[test]
fn format_loader_rejects_non_nil_legacy_version_with_wrong_type() {
  let legacy = legacy_direct_quote_snapshot([("version", Edn::Bool(true))]);
  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("non-string version must fail");
  assert!(error.contains("legacy configs.version"), "error: {error}");
}

#[test]
fn format_loader_accepts_fileentry_struct_written_by_schema_migration_release() {
  let legacy = legacy_direct_quote_snapshot([]);
  let (snapshot, _) = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("legacy fixture should migrate");
  let rendered = render_snapshot_content(&snapshot).expect("migrated snapshot should render");
  let canonical = cirru_edn::parse(&rendered).expect("rendered snapshot should parse");
  let Edn::Map(root) = &canonical else { panic!("snapshot root map") };
  let files = root.get(&Edn::tag("files")).expect("files");
  let Edn::Map(files) = files else { panic!("files map") };
  let file = files.get(&Edn::Symbol("mini.core".into())).expect("canonical Symbol file key");
  let Edn::Struct(file) = file else { panic!("FileEntry struct") };
  let defs = file
    .pairs
    .iter()
    .find(|(key, _)| key.ref_str() == "defs")
    .map(|(_, value)| value)
    .expect("defs");
  let Edn::Map(defs) = defs else { panic!("defs map") };
  assert!(defs.get(&Edn::Symbol("main!".into())).is_some(), "canonical Symbol def key");

  load_snapshot_data(&canonical, "calcit.cirru").expect("strict loader already accepts FileEntry structs");
  let (_, migration) =
    load_snapshot_data_for_format(&canonical, "calcit.cirru").expect("format loader should accept FileEntry structs too");
  assert_eq!(migration, SnapshotFormatMigration::default());
}

#[test]
fn format_loader_synthesizes_a_conservative_contract_for_direct_quote_macros() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else {
    panic!("legacy fixture root map")
  };
  let files = root.0.get_mut(&Edn::tag("files")).expect("files");
  let Edn::Map(files) = files else { panic!("files map") };
  let file = files.0.get_mut(&Edn::str("mini.core")).expect("mini.core");
  let Edn::Map(file) = file else { panic!("file map") };
  let defs = file.0.get_mut(&Edn::tag("defs")).expect("defs");
  let Edn::Map(defs) = defs else { panic!("defs map") };
  defs.insert(
    Edn::str("legacy-macro"),
    Edn::Quote(parse_one("defmacro legacy-macro (required & rest) required")),
  );

  let (snapshot, migration) =
    load_snapshot_data_for_format(&legacy, "calcit.cirru").expect("direct-quote macro should migrate in one pass");
  assert_eq!(migration.direct_quote_definitions, 2);
  let entry = &snapshot.files["mini.core"].defs["legacy-macro"];
  let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() else {
    panic!("migrated direct-quote macro should have a strict Macro contract")
  };
  assert!(matches!(signature.required_inputs.as_slice(), [MacroSyntaxType::Syntax]));
  assert!(signature.optional_inputs.is_empty());
  assert!(matches!(signature.rest_input, Some(MacroSyntaxType::Syntax)));
  assert!(
    matches!(signature.expansion, MacroExpansionType::Expr(ref semantic) if matches!(semantic.as_ref(), CalcitTypeAnnotation::Dynamic))
  );
  assert!(signature.capabilities.is_empty());

  let rendered = render_snapshot_content(&snapshot).expect("migrated snapshot should render canonically");
  let canonical = cirru_edn::parse(&rendered).expect("canonical output should parse");
  load_snapshot_data(&canonical, "calcit.cirru").expect("one-pass output should pass the current strict loader");
}

#[test]
fn format_loader_does_not_hide_modern_dynamic_macros_beside_direct_quotes() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else {
    panic!("legacy fixture root map")
  };
  let files = root.0.get_mut(&Edn::tag("files")).expect("files");
  let Edn::Map(files) = files else { panic!("files map") };
  let file = files.0.get_mut(&Edn::str("mini.core")).expect("mini.core");
  let Edn::Map(file) = file else { panic!("file map") };
  let defs = file.0.get_mut(&Edn::tag("defs")).expect("defs");
  let Edn::Map(defs) = defs else { panic!("defs map") };
  defs.insert(
    Edn::str("modern-dynamic-macro"),
    Edn::from(&CodeEntry::from_code(parse_one("defmacro modern-dynamic-macro (x) x"))),
  );

  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru")
    .expect_err("an existing modern Dynamic macro must remain rejected even beside direct quotes");
  assert!(error.contains("mini.core"), "error: {error}");
  assert!(error.contains("modern-dynamic-macro"), "error: {error}");
  assert!(error.contains("a Dynamic schema"), "error: {error}");
}

#[test]
fn snapshot_loader_rejects_string_symbol_identifier_collision() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else {
    panic!("legacy fixture root map")
  };
  let files = root.0.get_mut(&Edn::tag("files")).expect("files");
  let Edn::Map(files) = files else { panic!("files map") };
  let duplicate = files.get(&Edn::str("mini.core")).expect("legacy String key").clone();
  files.insert(Edn::Symbol("mini.core".into()), duplicate);

  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("normalized collision must fail");
  assert!(error.contains("duplicate snapshot identifier `mini.core`"), "error: {error}");
}

#[test]
fn format_loader_reports_malformed_legacy_definition_with_owner() {
  let mut legacy = legacy_direct_quote_snapshot([]);
  let Edn::Map(root) = &mut legacy else {
    panic!("legacy fixture root map")
  };
  let files = root.0.get_mut(&Edn::tag("files")).expect("files");
  let Edn::Map(files) = files else { panic!("files map") };
  let file = files.0.get_mut(&Edn::str("mini.core")).expect("mini.core");
  let Edn::Map(file) = file else { panic!("file map") };
  let defs = file.0.get_mut(&Edn::tag("defs")).expect("defs");
  let Edn::Map(defs) = defs else { panic!("defs map") };
  defs.insert(Edn::str("broken"), Edn::Number(1.0));

  let error = load_snapshot_data_for_format(&legacy, "calcit.cirru").expect_err("malformed legacy definition must fail");
  assert!(error.contains("mini.core/broken"), "error: {error}");
  assert!(error.contains("expected struct/map"), "error: {error}");
}

#[test]
fn test_entry_type_slots_reject_duplicate_normalized_names() {
  let slots = Edn::Map(EdnMapView(HashMap::from([
    (Edn::tag("dispatch-op"), Edn::str("mini.schema/ClientOp")),
    (Edn::str(":dispatch-op"), Edn::str("mini.schema/ServerOp")),
  ])));
  let err = parse_snapshot_type_slots(&slots, "configs").expect_err("duplicate normalized slot names should fail");
  assert!(err.contains("duplicate slot name `:dispatch-op`"), "unexpected error: {err}");
}

#[test]
fn test_feature_policy_rejects_empty_feature_name() {
  let policies = Edn::map_from_iter([(Edn::str(""), Edn::tag("error"))]);
  let err = parse_snapshot_feature_policy(&policies, "entry").expect_err("empty feature names should be rejected");
  assert!(err.contains("feature name cannot be empty"), "unexpected error: {err}");
}

#[test]
fn create_file_from_snippet_promotes_top_level_defs() {
  let raw = r#"ns app.demo
  :require
    respo.core :refer $ div

def style-space $ {}
  :width "|1px"

defn compute (w h)
  + w h

defcomp comp-space (w h)
  div $ {}
"#;
  let file = create_file_from_snippet(raw).expect("snippet should parse");
  assert!(file.defs.contains_key("style-space"));
  assert!(file.defs.contains_key("compute"));
  assert!(file.defs.contains_key("comp-space"));
  // main! and reload! are always injected as no-op entry points
  assert!(file.defs.contains_key("main!"));
  assert!(file.defs.contains_key("reload!"));
  assert!(matches!(file.defs["main!"].schema.as_ref(), CalcitTypeAnnotation::Fn(_)));
  assert!(matches!(file.defs["reload!"].schema.as_ref(), CalcitTypeAnnotation::Fn(_)));
}

#[test]
fn create_file_from_snippet_keeps_implementations_separate_from_their_type() {
  let file = create_file_from_snippet(
      "defstruct Meter (:value Number)\n\ndeftrait Gauge\n  .read $ Fn Self $ -> Number\n\ndeftrait Reset\n  .reset $ Fn Self $ -> Self\n\ndefimpl Meter Gauge\n  .read $ fn (self) (:value self)\n\ndefimpl Meter Reset\n  .reset $ fn (self) self",
    )
    .expect("snippet should parse");
  assert!(matches!(&file.defs["Meter"].code, Cirru::List(items) if items.first() == Some(&Cirru::leaf("defstruct"))));
  let impl_count = file
    .defs
    .values()
    .filter(|entry| matches!(&entry.code, Cirru::List(items) if items.first() == Some(&Cirru::leaf("defimpl"))))
    .count();
  assert_eq!(impl_count, 2);
}

#[test]
fn create_file_from_snippet_rejects_removed_defrecord_with_migration_hint() {
  let err =
    create_file_from_snippet("defrecord Point (:x Number) (:y Number)").expect_err("retired top-level defrecord snippet must fail");
  assert!(
    err.contains("defrecord") && err.contains("defstruct") && err.contains("0.63.0"),
    "expected 0.63.0 defstruct migration hint, got: {err}"
  );
}

#[test]
fn create_file_from_expression_uses_a_structured_open_entry_schema() {
  let file = create_file_from_snippet("+ 1 2").expect("expression snippet should parse");
  let CalcitTypeAnnotation::Fn(schema) = file.defs["main!"].schema.as_ref() else {
    panic!("synthetic expression entry should use a structured Fn schema");
  };
  assert!(schema.arg_types.is_empty());
  assert!(matches!(schema.return_type.as_ref(), CalcitTypeAnnotation::Dynamic));
}

#[test]
fn module_targets_round_trip_and_strictly_validate() {
  let snapshot = Snapshot {
    targets: vec![
      ModuleTarget::Browser,
      ModuleTarget::Wasm,
      ModuleTarget::WasiRealtime,
      ModuleTarget::WasiComponent,
    ],
    ..Snapshot::default()
  };
  let rendered = render_snapshot_content(&snapshot).expect("targets snapshot renders");
  assert!(rendered.contains(":targets"), "rendered:\n{rendered}");
  let parsed = cirru_edn::parse(&rendered).expect("rendered snapshot parses");
  let restored = load_snapshot_data(&parsed, "calcit.cirru").expect("targets snapshot reloads");
  assert_eq!(restored.targets, snapshot.targets);

  assert!(ModuleTarget::supports(&[], ModuleTarget::WasiHttp));
  assert!(ModuleTarget::supports(&[ModuleTarget::Wasm], ModuleTarget::WasiRealtime));
  assert!(ModuleTarget::supports(&[ModuleTarget::Wasm], ModuleTarget::WasiComponent));
  assert!(ModuleTarget::supports(&[ModuleTarget::Wasm], ModuleTarget::WasiHttp));
  assert!(ModuleTarget::supports(&[ModuleTarget::Wasm], ModuleTarget::WasiCommand));
  assert!(ModuleTarget::supports(&[ModuleTarget::WasiRealtime], ModuleTarget::WasiRealtime));
  assert!(ModuleTarget::supports(&[ModuleTarget::WasiComponent], ModuleTarget::WasiComponent));
  assert!(!ModuleTarget::supports(&[ModuleTarget::Browser], ModuleTarget::Wasm));
  assert!(!ModuleTarget::supports(&[ModuleTarget::WasiHttp], ModuleTarget::WasiRealtime));
  assert!(!ModuleTarget::supports(&[ModuleTarget::WasiHttp], ModuleTarget::WasiComponent));

  let base = render_snapshot_content(&Snapshot::default()).expect("default snapshot renders");
  for (bad_targets, expected) in [
    ("[]", "cannot be empty"),
    ("[] :unknown", "unsupported target"),
    ("[] |browser", "expected target tag"),
    ("[] :wasm :wasm", "duplicate target"),
  ] {
    let edn = base.replace(":entries", &format!(":targets $ {bad_targets}\n  :entries"));
    let parsed = cirru_edn::parse(&edn).expect("invalid targets snapshot parses as EDN");
    let err = load_snapshot_data(&parsed, "calcit.cirru").expect_err("invalid :targets must fail");
    assert!(err.contains(expected), "{bad_targets}: {err}");
  }
}

#[test]
fn canonicalize_snapshot_hint_fn_rewrites_code_examples_and_tests_while_preserving_quote() {
  let raw = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x)
            hint-fn $ Fn Number $ -> Number
            let
                quoted $ quote $ hint-fn $ Fn Number $ -> Number
              , x
          :examples $ []
            quote $ let
                inc-x $ fn (n)
                  hint-fn $ Fn Number (-> Number)
                  + n 1
              inc-x 2
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |uses-legacy-hint-fn)
              :code $ quote $ let
                  f $ fn (n)
                    hint-fn $ Fn Number (-> Number)
                    + n 1
                assert= 2 $ f 1
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let parsed = cirru_edn::parse(raw).expect("parse snapshot fixture");
  let mut snapshot = load_snapshot_data(&parsed, "calcit.cirru").expect("load snapshot");

  let rewrites = canonicalize_snapshot_hint_fn(&mut snapshot);
  assert_eq!(rewrites, 3, "only executable hint-fn forms in code, examples, and tests rewrite");
  assert_eq!(canonicalize_snapshot_hint_fn(&mut snapshot), 0, "canonicalization is idempotent");

  let rendered = render_snapshot_content(&snapshot).expect("render formatted snapshot");
  assert!(rendered.contains("fn-type $ Fn Number $ -> Number"), "{rendered}");
  assert!(
    rendered.contains("quoted $ quote $ hint-fn"),
    "quoted literal must remain untouched:\n{rendered}"
  );
  assert_eq!(
    rendered.matches("fn-type").count(),
    3,
    "expected exactly 3 rewritten fn-type forms (code, examples, tests):\n{rendered}"
  );

  let type_rewrites = canonicalize_snapshot_type_syntax(&mut snapshot);
  assert_eq!(type_rewrites, 0, "already canonical type forms stay stable when composed");
}

#[test]
fn render_snapshot_omits_default_empty_metadata_and_round_trips_losslessly() {
  let raw = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :rich $ {} (:description "|documented entry") (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :browser)
      :feature-policy $ {} (:io :warn)
      :modules $ []
      :type-slots $ {} (:store 'demo.main/State)
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'empty-meta $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-meta () 1
          :examples $ []
        'with-meta $ %{} 'CodeEntry (:doc "|has docs")
          :code $ quote $ defn with-meta () 2
          :examples $ [] $ quote $ with-meta
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
    'demo.documented $ %{} 'FileEntry
      :defs $ {}
        'x $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def x 1
          :examples $ []
      :ns $ %{} 'NsEntry (:doc "|ns doc")
        :code $ quote $ ns demo.documented
"#;
  let parsed = cirru_edn::parse(raw).expect("parse legacy snapshot");
  let loaded = load_snapshot_data(&parsed, "calcit.cirru").expect("load legacy snapshot");
  let original_rev = definition_revision(&loaded.files["demo.main"].defs["empty-meta"]).expect("compute original revision");

  let rendered = render_snapshot_content(&loaded).expect("render compact snapshot");
  assert!(!rendered.contains(":doc |"), "empty :doc should be omitted:\n{rendered}");
  assert_eq!(
    rendered.matches(":examples").count(),
    1,
    "only non-empty :examples should be emitted:\n{rendered}"
  );
  assert!(
    !rendered.contains(":description |"),
    "empty :description should be omitted:\n{rendered}"
  );
  assert_eq!(
    rendered.matches(":type-slots").count(),
    1,
    "only non-empty :type-slots should be emitted:\n{rendered}"
  );
  assert_eq!(
    rendered.matches(":feature-policy").count(),
    1,
    "only non-empty :feature-policy should be emitted:\n{rendered}"
  );
  // `:default` has no `:target`, so `:mode :native` is emitted; `:rich` has `:target :browser`
  // whose default run mode is `:js`, so redundant `:mode :js` is omitted.
  assert!(
    rendered.contains(":mode :native"),
    "native :mode without :target should still be emitted:\n{rendered}"
  );
  assert!(
    !rendered.contains(":mode :js"),
    "redundant :mode :js derivable from :target :browser should be omitted:\n{rendered}"
  );
  // Non-empty metadata must still be written.
  assert!(
    rendered.contains("|documented entry"),
    "non-empty :description preserved:\n{rendered}"
  );
  assert!(rendered.contains("|has docs"), "non-empty CodeEntry :doc preserved:\n{rendered}");
  assert!(rendered.contains(":examples"), "non-empty :examples preserved:\n{rendered}");
  assert!(rendered.contains("|ns doc"), "non-empty NsEntry :doc preserved:\n{rendered}");
  assert!(rendered.contains(":type-slots"), "non-empty :type-slots preserved:\n{rendered}");
  assert!(
    rendered.contains(":feature-policy"),
    "non-empty :feature-policy preserved:\n{rendered}"
  );

  // Strict reload must round-trip losslessly and keep definition_revision invariant.
  let reparsed = cirru_edn::parse(&rendered).expect("reparse compact snapshot");
  let reloaded = load_snapshot_data(&reparsed, "calcit.cirru").expect("reload compact snapshot");
  assert_eq!(reloaded.entries, loaded.entries);
  assert_eq!(reloaded.files, loaded.files);
  assert_eq!(
    definition_revision(&reloaded.files["demo.main"].defs["empty-meta"]).expect("recompute revision"),
    original_rev,
    "omitting default empty :doc/:examples must not alter definition_revision"
  );
}

#[test]
fn binary_rmp_deserialization_defaults_omitted_doc_on_code_and_ns_entries() {
  #[derive(Serialize)]
  struct MinimalNsEntry {
    code: Cirru,
  }
  #[derive(Serialize)]
  struct MinimalRawCodeEntry {
    code: Cirru,
  }

  let ns_bytes = rmp_serde::to_vec_named(&MinimalNsEntry {
    code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("demo.main")]),
  })
  .expect("serialize MinimalNsEntry");
  let ns: NsEntry = rmp_serde::from_slice(&ns_bytes).expect("deserialize NsEntry without doc");
  assert!(ns.doc.is_empty());

  let code_bytes = rmp_serde::to_vec_named(&MinimalRawCodeEntry {
    code: Cirru::List(vec![Cirru::leaf("def"), Cirru::leaf("x"), Cirru::leaf("1")]),
  })
  .expect("serialize MinimalRawCodeEntry");
  let raw_entry: RawCodeEntry = rmp_serde::from_slice(&code_bytes).expect("deserialize RawCodeEntry without doc");
  assert!(raw_entry.doc.is_empty());
  let code_entry: CodeEntry = rmp_serde::from_slice(&code_bytes).expect("deserialize CodeEntry without doc");
  assert!(code_entry.doc.is_empty());
}

#[test]
fn render_omits_redundant_mode_derivable_from_target_and_round_trips_losslessly() {
  let raw = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:target :browser)
    :cli $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:target :node)
    :bin $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:target :native)
    :wasm $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:target :wasm)
    :legacy $ {} (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!)
    :override $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :browser)
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () 1
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.main
"#;
  let parsed = cirru_edn::parse(raw).expect("parse snapshot with targets and overrides");
  let loaded = load_snapshot_data(&parsed, "calcit.cirru").expect("wide-read :mode from :target");
  assert_eq!(loaded.entries["default"].mode, SnapshotRunMode::Js);
  assert_eq!(loaded.entries["cli"].mode, SnapshotRunMode::Js);
  assert_eq!(loaded.entries["bin"].mode, SnapshotRunMode::Native);
  assert_eq!(loaded.entries["wasm"].mode, SnapshotRunMode::Native);
  assert_eq!(loaded.entries["legacy"].mode, SnapshotRunMode::Js);
  assert_eq!(loaded.entries["legacy"].target, None);
  assert_eq!(loaded.entries["override"].mode, SnapshotRunMode::Native);
  assert_eq!(loaded.entries["override"].target, Some(SnapshotTarget::Browser));

  // Writing back omits `:mode` whenever it matches `:target.default_run_mode()`,
  // and keeps `:mode` when `:target` is absent or `:mode` overrides the target default.
  let rendered = render_snapshot_content(&loaded).expect("render converged snapshot");
  assert_eq!(
    rendered.matches(":mode ").count(),
    2,
    "only :legacy (no :target) and :override (non-default :mode) should emit :mode:\n{rendered}"
  );
  assert!(rendered.contains(":mode :js"), "expected :legacy :mode :js:\n{rendered}");
  assert!(rendered.contains(":mode :native"), "expected :override :mode :native:\n{rendered}");

  // Round-trip reload must restore the exact same entries (`mode` + `target`).
  let reparsed = cirru_edn::parse(&rendered).expect("reparse rendered snapshot");
  let reloaded = load_snapshot_data(&reparsed, "calcit.cirru").expect("reload rendered snapshot");
  assert_eq!(reloaded.entries, loaded.entries);

  // Omitting both `:mode` and `:target` must still be rejected in strict load.
  let missing_both = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!)
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () 1
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.main
"#;
  let parsed_missing = cirru_edn::parse(missing_both).expect("parse snapshot missing mode and target");
  let error = load_snapshot_data(&parsed_missing, "calcit.cirru").expect_err("missing both mode and target must fail");
  assert!(error.contains("entries.default: missing `:mode`"), "error: {error}");
}

#[test]
fn canonicalize_defimpl_keys_is_deterministic_idempotent_and_collision_free() {
  let raw = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        '%A $ %{} 'CodeEntry
          :code $ quote $ defimpl AtomBox AtomDerefTrait (.deref $ fn (self) 1)
        '%r $ %{} 'CodeEntry
          :code $ quote $ defimpl Demo DemoGetTrait (.get $ fn (self) 2)
        '__defimpl_Wrap_0 $ %{} 'CodeEntry
          :code $ quote $ defimpl Wrap calcit.core/Show (.show $ fn (self) |ok)
        'Deref $ %{} 'CodeEntry
          :code $ quote $ defimpl ValueBox DerefTrait (.deref $ fn (self) 3)
        '%c1 $ %{} 'CodeEntry
          :code $ quote $ defimpl a.model/Point a.traits/Label (.label $ fn (self) |a)
        '%c2 $ %{} 'CodeEntry
          :code $ quote $ defimpl b.model/Point b.traits/Label (.label $ fn (self) |b)
        'Taken:Trait $ %{} 'CodeEntry
          :code $ quote $ defimpl Taken Trait (.run $ fn (self) 1)
        '%dup1 $ %{} 'CodeEntry
          :code $ quote $ defimpl Taken Trait (.run $ fn (self) 2)
        '%dup2 $ %{} 'CodeEntry
          :code $ quote $ defimpl Taken Trait (.run $ fn (self) 3)
        '%refd $ %{} 'CodeEntry
          :code $ quote $ defimpl RefBox RefTrait (.run $ fn (self) 4)
        'uses-refd $ %{} 'CodeEntry
          :code $ quote $ defn uses-refd () %refd
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.main
    'demo.shadow $ %{} 'FileEntry
      :defs $ {}
        'defimpl $ %{} 'CodeEntry
          :code $ quote $ defmacro defimpl (a b) a
          :schema $ quote $ Macro Syntax Syntax (-> (Expr Dynamic))
        '%keep $ %{} 'CodeEntry
          :code $ quote $ defimpl LocalType LocalTrait
      :ns $ %{} 'NsEntry
        :code $ quote $ ns demo.shadow
"#;
  let parsed = cirru_edn::parse(raw).expect("parse defimpl snapshot");
  let mut snapshot = load_snapshot_data(&parsed, "calcit.cirru").expect("legacy opaque keys must still load");
  assert!(snapshot.files["demo.main"].defs.contains_key("%A"));
  assert!(snapshot.files["demo.main"].defs.contains_key("%r"));

  let renamed = canonicalize_snapshot_defimpl_keys(&mut snapshot);
  assert_eq!(
    renamed.len(),
    7,
    "all 7 unreferenced opaque defimpl keys in demo.main should be renamed"
  );
  assert!(
    canonicalize_snapshot_defimpl_keys(&mut snapshot).is_empty(),
    "canonicalization must be idempotent"
  );

  let defs = &snapshot.files["demo.main"].defs;
  assert!(defs.contains_key("AtomBox:AtomDerefTrait"));
  assert!(defs.contains_key("Demo:DemoGetTrait"));
  assert!(defs.contains_key("Wrap:Show"));
  assert!(defs.contains_key("Deref"), "non-opaque semantic key must stay unchanged");
  assert!(defs.contains_key("a.model.Point:a.traits.Label"));
  assert!(defs.contains_key("b.model.Point:b.traits.Label"));
  assert!(defs.contains_key("Taken:Trait"));
  assert!(defs.contains_key("Taken:Trait-2"));
  assert!(defs.contains_key("Taken:Trait-3"));
  assert!(
    defs.contains_key("%refd"),
    "explicitly referenced opaque defimpl key must be preserved"
  );
  assert!(!defs.contains_key("%A"));
  assert!(!defs.contains_key("%r"));
  assert!(!defs.contains_key("__defimpl_Wrap_0"));
  assert_eq!(defs.len(), 11, "no entries may be lost or overwritten");

  // Namespace shadowing `defimpl` with a local macro must be left untouched.
  assert!(snapshot.files["demo.shadow"].defs.contains_key("%keep"));
}

#[test]
fn snapshot_loading_definition_revision_is_independent_of_program_code_registry() {
  let fixture_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../calcit/test-types.cirru");
  let source = fs::read_to_string(fixture_path).expect("read test-types.cirru");
  let data = cirru_edn::parse(&source).expect("parse test-types.cirru");

  let clean = {
    let _guard = crate::program::lock_program_test_state();
    crate::program::PROGRAM_CODE_DATA.write().unwrap().clear();
    load_snapshot_data(&data, fixture_path).expect("load clean")
  };

  let mut session = crate::test_support::InProcessSession::default();
  let _ = session.check_snippet("defn main! () (+ 1 2)", &crate::test_support::CheckOptions::new());
  let with_core = load_snapshot_data(&data, fixture_path).expect("load with core in registry");

  for (ns, file) in &clean.files {
    for (name, entry) in &file.defs {
      let other = &with_core.files[ns].defs[name];
      let rev_clean = definition_revision(entry).unwrap();
      let rev_core = definition_revision(other).unwrap();
      assert_eq!(
        rev_clean,
        rev_core,
        "definition revision depended on PROGRAM_CODE_DATA for {ns}/{name}:\nclean schema: {}\nwith_core schema: {}",
        schema_annotation_to_edn(entry.schema.as_ref()),
        schema_annotation_to_edn(other.schema.as_ref()),
      );
    }
  }
}
