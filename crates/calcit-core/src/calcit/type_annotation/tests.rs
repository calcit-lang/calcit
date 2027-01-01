use super::*;

fn number_to_unit_fn(features: &[&str]) -> CalcitTypeAnnotation {
  let CalcitTypeAnnotation::Fn(signature) =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit))
  else {
    unreachable!("from_function_parts builds a Fn")
  };
  let mut signature = signature.as_ref().clone();
  signature.features = Arc::new(features.iter().map(|feature| EdnTag::from(*feature)).collect());
  CalcitTypeAnnotation::Fn(Arc::new(signature))
}

#[test]
fn fn_compat_compares_effect_features() {
  let pure = number_to_unit_fn(&[]);
  let io = number_to_unit_fn(&["io"]);
  let state_io = number_to_unit_fn(&["state", "io"]);
  let pass = number_to_unit_fn(&["pass"]);
  let js_ffi = number_to_unit_fn(&["js-ffi"]);
  // An effectful callable does not fit a slot that does not declare the effect.
  assert!(!io.compatible_with_bindings(&pure, &mut TypeBindings::new()));
  assert!(!state_io.compatible_with_bindings(&io, &mut TypeBindings::new()));
  // A slot that declares more effects accepts fewer.
  assert!(pure.compatible_with_bindings(&io, &mut TypeBindings::new()));
  assert!(io.compatible_with_bindings(&state_io, &mut TypeBindings::new()));
  // `:pass` slots accept any effect; a `:pass` callback cannot escape into a
  // non-`:pass` slot, and other features stay out of compatibility.
  assert!(state_io.compatible_with_bindings(&pass, &mut TypeBindings::new()));
  assert!(pass.compatible_with_bindings(&pass, &mut TypeBindings::new()));
  assert!(!pass.compatible_with_bindings(&pure, &mut TypeBindings::new()));
  assert!(!pass.compatible_with_bindings(&io, &mut TypeBindings::new()));
  assert!(!pass.compatible_with_bindings(&state_io, &mut TypeBindings::new()));
  assert!(!pass.compatible_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()));
  assert!(pure.compatible_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()));
  assert!(io.compatible_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()));
  assert!(js_ffi.compatible_with_bindings(&pure, &mut TypeBindings::new()));
  assert!(!io.prove_with_bindings(&pure, &mut TypeBindings::new()).is_proven());
  assert!(io.prove_with_bindings(&pass, &mut TypeBindings::new()).is_proven());
  assert!(pass.prove_with_bindings(&pass, &mut TypeBindings::new()).is_proven());
  assert!(!pass.prove_with_bindings(&pure, &mut TypeBindings::new()).is_proven());
  assert!(!pass.prove_with_bindings(&io, &mut TypeBindings::new()).is_proven());
  assert!(!pass.prove_with_bindings(&state_io, &mut TypeBindings::new()).is_proven());
  assert_eq!(
    pass.prove_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()),
    TypeProof::Mismatch
  );
  assert_eq!(
    pure.prove_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()),
    TypeProof::Proven
  );
  assert_eq!(
    io.prove_with_bindings(&CalcitTypeAnnotation::DynFn, &mut TypeBindings::new()),
    TypeProof::Proven
  );
  assert_eq!(io.to_brief_string(), "fn(:number) -> :unit (:features :io)");
}
use crate::calcit::CalcitSymbolInfo;
use std::collections::BTreeSet;

#[test]
fn lexical_binder_renaming_respects_nested_quantifiers_and_preserves_checked_metadata() {
  let variable = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let identity = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![variable.clone()],
    return_type: variable,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
  };
  let mut outer = identity.clone();
  let nested = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(identity)));
  outer.arg_types.push(nested.clone());
  let renamed = Arc::new(outer.with_lexical_binders());
  assert_ne!(renamed.generics, outer.generics);
  assert_eq!(renamed.arg_types[0], renamed.return_type);
  assert_eq!(renamed.arg_types[1], nested, "the nested T owns its quantifier");
  assert_eq!(renamed.to_schema_edn(), outer.to_schema_edn(), "source schemas hide binder keys");
  let typed_hint = |schema, signature| {
    Calcit::from(CalcitList::executable(
      vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), schema],
      super::super::CalcitCallKind::TypedFnHint(signature, false),
    ))
  };
  let hint = typed_hint(renamed.to_schema_calcit(), renamed.clone());
  let parsed = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&hint).unwrap();
  assert_eq!(parsed.as_ref(), &CalcitTypeAnnotation::Fn(renamed.clone()));
  assert_eq!(
    CalcitTypeAnnotation::extract_return_type_from_hint_form(&hint),
    Some(renamed.return_type.clone())
  );
  assert_eq!(
    CalcitTypeAnnotation::extract_generics_from_hint_form(&hint),
    Some(renamed.generics.as_ref().clone())
  );
  assert!(!parsed.describe().contains("#lexical:"));

  let params = [Arc::from("x"), Arc::from("callback"), Arc::from("extra")];
  let padded = CalcitTypeAnnotation::extract_arg_types_from_hint_form(&hint, &params).unwrap();
  assert_eq!(&padded[..2], renamed.arg_types.as_slice());
  assert_eq!(padded[2], DYNAMIC_TYPE.clone());
  let truncated = CalcitTypeAnnotation::extract_arg_types_from_hint_form(&hint, &params[..1]).unwrap();
  assert_eq!(truncated, renamed.arg_types[..1]);

  let Calcit::Map(mut schema) = renamed.to_schema_calcit() else {
    panic!("function schema is a map")
  };
  schema.remove_mut(&Calcit::tag("args"));
  let absent_args = typed_hint(Calcit::Map(schema.clone()), renamed.clone());
  assert!(CalcitTypeAnnotation::extract_arg_types_from_hint_form(&absent_args, &params).is_none());
  schema.remove_mut(&Calcit::tag("return"));
  let absent_return = typed_hint(Calcit::Map(schema.clone()), renamed.clone());
  assert!(CalcitTypeAnnotation::extract_return_type_from_hint_form(&absent_return).is_none());
  assert_eq!(
    [absent_return, hint.clone()]
      .iter()
      .find_map(CalcitTypeAnnotation::extract_return_type_from_hint_form),
    Some(renamed.return_type.clone()),
    "an absent field must not hide a later hint"
  );
  schema.remove_mut(&Calcit::tag("generics"));
  let absent_generics = typed_hint(Calcit::Map(schema), renamed.clone());
  assert!(CalcitTypeAnnotation::extract_generics_from_hint_form(&absent_generics).is_none());

  let mut bounded = renamed.as_ref().clone();
  bounded.where_bounds = Arc::new(vec![CalcitGenericBound {
    name: renamed.generics[0].clone(),
    traits: Arc::new(vec![Arc::new(CalcitTrait::new(EdnTag::new("Show"), vec![], vec![]))]),
  }]);
  let bounded = Arc::new(bounded);
  let Calcit::Map(mut schema) = bounded.to_schema_calcit() else {
    panic!("bounded function schema is a map")
  };
  let present_where = typed_hint(Calcit::Map(schema.clone()), bounded.clone());
  let bounds = CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&present_where).unwrap();
  assert_eq!(
    bounds[0].name, renamed.generics[0],
    "retain the private binder, not its source spelling"
  );
  schema.remove_mut(&Calcit::tag("where"));
  let absent_where = typed_hint(Calcit::Map(schema), bounded);
  assert!(CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&absent_where).is_none());
  assert!(CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&hint).is_none());
  let Calcit::Map(mut empty_where) = renamed.to_schema_calcit() else {
    panic!("function schema is a map")
  };
  empty_where.insert_mut(Calcit::tag("where"), Calcit::Map(rpds::HashTrieMap::new_sync()));
  let empty_where = typed_hint(Calcit::Map(empty_where), renamed);
  assert!(CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&empty_where).is_none());
}

fn nested_relation_fixture(depth: usize, leaf: CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
  let mut current = Arc::new(leaf);
  for level in 0..depth {
    current = Arc::new(match level % 4 {
      0 => CalcitTypeAnnotation::List(current),
      1 => CalcitTypeAnnotation::Nullable(current),
      2 => CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::String), current),
      _ => CalcitTypeAnnotation::TypeRef(Arc::from("tests.types/Layer"), Arc::new(vec![current])),
    });
  }
  current
}

#[test]
fn bounded_plain_relations_keep_deep_types_precise_without_recursion() {
  for depth in [32, 256, 2_048] {
    let actual = nested_relation_fixture(depth, CalcitTypeAnnotation::Number);
    let expected = nested_relation_fixture(depth, CalcitTypeAnnotation::Number);
    let mismatch = nested_relation_fixture(depth, CalcitTypeAnnotation::String);

    let cold_started = std::time::Instant::now();
    let (proof, stats) = bounded_plain_type_relation(actual.as_ref(), expected.as_ref(), PlainRelationMode::Proof)
      .expect("fixture is inside the relation budget")
      .expect("fixture uses the iterative relation subset");
    let cold_elapsed = cold_started.elapsed();
    let warm_started = std::time::Instant::now();
    let (_, warm_stats) = bounded_plain_type_relation(actual.as_ref(), expected.as_ref(), PlainRelationMode::Proof)
      .expect("repeated relation is inside the relation budget")
      .expect("repeated fixture uses the iterative relation subset");
    let warm_elapsed = warm_started.elapsed();
    assert_eq!(proof, TypeProof::Proven);
    assert!(stats.node_visits > depth, "depth {depth}: {stats:?}");
    assert!(stats.max_depth >= depth, "depth {depth}: {stats:?}");
    assert_eq!(stats.node_visits, warm_stats.node_visits, "relation memo must remain context-local");
    let tracked_payload_bytes = stats.node_visits * std::mem::size_of::<(usize, usize)>()
      + stats.max_worklist * std::mem::size_of::<(&CalcitTypeAnnotation, &CalcitTypeAnnotation, usize)>();
    eprintln!(
      "type-relation depth={depth} visits={} memo-hits={} max-worklist={} tracked-payload-bytes={} allocator-peak=unavailable cold-us={} warm-us={}",
      stats.node_visits,
      stats.memo_hits,
      stats.max_worklist,
      tracked_payload_bytes,
      cold_elapsed.as_micros(),
      warm_elapsed.as_micros()
    );
    assert!(actual.is_proven_for(expected.as_ref()));
    assert!(!actual.is_proven_for(mismatch.as_ref()));
  }
}

#[test]
fn bounded_plain_relations_memoize_shared_type_dags() {
  let actual_shared = nested_relation_fixture(64, CalcitTypeAnnotation::Number);
  let expected_shared = nested_relation_fixture(64, CalcitTypeAnnotation::Number);
  let actual = CalcitTypeAnnotation::Map(actual_shared.clone(), actual_shared);
  let expected = CalcitTypeAnnotation::Map(expected_shared.clone(), expected_shared);

  let (proof, stats) = bounded_plain_type_relation(&actual, &expected, PlainRelationMode::Proof)
    .expect("DAG is inside the relation budget")
    .expect("DAG uses the iterative relation subset");
  assert_eq!(proof, TypeProof::Proven);
  assert!(stats.memo_hits >= 1, "shared pair should be visited once: {stats:?}");
  assert!(
    stats.node_visits < 100,
    "shared subtree should not be copied or revisited: {stats:?}"
  );
}

#[test]
fn type_variable_substitution_reuses_shared_dag_results_per_call() {
  let shared = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.shared/Box"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
  ));
  let annotation = CalcitTypeAnnotation::Map(shared.clone(), shared);
  let substituted = annotation.substitute_type_vars(&HashMap::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::Number))]));
  let CalcitTypeAnnotation::Map(key, value) = substituted.as_ref() else {
    panic!("map substitution must preserve the container")
  };
  assert!(Arc::ptr_eq(key, value), "one substitution context must preserve DAG sharing");

  let next = annotation.substitute_type_vars(&HashMap::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::String))]));
  assert!(!Arc::ptr_eq(&substituted, &next), "a later context must not reuse stale results");
  let CalcitTypeAnnotation::Map(key, _) = next.as_ref() else {
    panic!("map substitution must preserve the container")
  };
  let CalcitTypeAnnotation::TypeRef(_, args) = key.as_ref() else {
    panic!("map key must preserve its nominal reference")
  };
  assert_eq!(args.as_slice(), &[Arc::new(CalcitTypeAnnotation::String)]);
}

#[test]
fn applied_type_alias_substitutes_its_predicate_guard() {
  let source = cirru_parser::parse("Fn Dynamic (-> Bool) (:guard T)")
    .expect("predicate alias schema")
    .remove(0);
  let body = crate::data::cirru::code_to_calcit(&source, "tests.guard", "Predicate", vec![]).expect("parse alias body");
  let alias = TypeAliasDecl {
    generics: vec![Arc::from("T")],
    body,
  };
  let annotation = alias.expand("tests.guard", &[Arc::new(CalcitTypeAnnotation::Number)]);
  let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref() else {
    panic!("the alias must expand to a function: {annotation:?}");
  };
  assert_eq!(signature.guard.as_deref(), Some(&CalcitTypeAnnotation::Number));
}

#[test]
fn guard_target_participates_in_type_variable_queries_and_binder_renaming() {
  let name: Arc<str> = Arc::from("T");
  let CalcitTypeAnnotation::Fn(signature) =
    CalcitTypeAnnotation::from_function_parts(vec![DYNAMIC_TYPE.clone()], Arc::new(CalcitTypeAnnotation::Bool))
  else {
    unreachable!()
  };
  let mut signature = signature.as_ref().clone();
  signature.guard = Some(Arc::new(CalcitTypeAnnotation::TypeVar(name.clone())));
  let unbound = CalcitTypeAnnotation::Fn(Arc::new(signature.clone()));
  assert!(unbound.contains_type_var());
  assert!(unbound.contains_type_var_named(&name));
  assert!(free_type_variable_names(&[Arc::new(unbound)]).contains(&name));

  signature.generics = Arc::new(vec![name.clone()]);
  let renamed = signature.with_lexical_binders();
  let binder = &renamed.generics[0];
  assert_ne!(binder, &name);
  assert_eq!(renamed.guard.as_deref(), Some(&CalcitTypeAnnotation::TypeVar(binder.clone())));
  let bindings = HashMap::from([(binder.clone(), Arc::new(CalcitTypeAnnotation::Number))]);
  let specialized = CalcitTypeAnnotation::Fn(Arc::new(renamed)).substitute_type_vars(&bindings);
  let CalcitTypeAnnotation::Fn(specialized) = specialized.as_ref() else {
    panic!("specialization must preserve the function schema");
  };
  assert_eq!(specialized.guard.as_deref(), Some(&CalcitTypeAnnotation::Number));
}

#[test]
fn data_schema_identity_uses_the_same_bounded_deep_traversal() {
  let actual = nested_relation_fixture(2_048, CalcitTypeAnnotation::Number);
  let expected = nested_relation_fixture(2_048, CalcitTypeAnnotation::Number);
  let mismatch = nested_relation_fixture(2_048, CalcitTypeAnnotation::String);
  assert!(same_data_schema_annotation(actual.as_ref(), expected.as_ref()));
  assert!(!same_data_schema_annotation(actual.as_ref(), mismatch.as_ref()));
}

#[test]
fn mutually_recursive_nominal_refs_remain_finite_and_preserve_payloads() {
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let tree_ref = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.recursive/Tree"),
    Arc::new(vec![type_var.clone()]),
  ));
  let node_ref = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.recursive/Node"),
    Arc::new(vec![type_var.clone()]),
  ));
  let tree = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("tests.recursive/Tree")),
    name: EdnTag::new("Tree"),
    fields: Arc::new(vec![EdnTag::new("children")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(node_ref))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let node = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("tests.recursive/Node")),
    name: EdnTag::new("Node"),
    fields: Arc::new(vec![EdnTag::new("value"), EdnTag::new("tree")]),
    declaration_fields: None,
    field_types: Arc::new(vec![type_var.clone(), tree_ref.clone()]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  assert!(same_data_schema_annotation(
    &CalcitTypeAnnotation::Struct(Arc::new(tree.clone()), Arc::new(vec![type_var.clone()])),
    &CalcitTypeAnnotation::Struct(Arc::new(tree), Arc::new(vec![type_var.clone()]))
  ));
  assert!(same_data_schema_annotation(
    &CalcitTypeAnnotation::Struct(Arc::new(node.clone()), Arc::new(vec![type_var.clone()])),
    &CalcitTypeAnnotation::Struct(Arc::new(node), Arc::new(vec![type_var]))
  ));

  let substituted = tree_ref.substitute_type_vars(&HashMap::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::Number))]));
  let expected = CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.recursive/Tree"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  );
  assert!(substituted.is_proven_for(&expected), "recursive payload T must remain Number");
}

#[test]
fn bounded_plain_relations_report_complexity_instead_of_dynamic_fallback() {
  let actual = nested_relation_fixture(TYPE_RELATION_NODE_LIMIT + 32, CalcitTypeAnnotation::Number);
  let expected = nested_relation_fixture(TYPE_RELATION_NODE_LIMIT + 32, CalcitTypeAnnotation::Number);
  assert_eq!(
    actual.prove_with_bindings(expected.as_ref(), &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::TypeComplexityLimit)
  );
  assert!(!actual.is_compatible_with(expected.as_ref()));

  // Avoid recursively dropping a deliberately over-budget test fixture.
  std::mem::forget(actual);
  std::mem::forget(expected);
}

#[test]
fn brief_diagnostics_preserve_nested_collection_arguments() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let list = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  assert_eq!(list.to_brief_string(), "list<:number>");
  assert_eq!(
    CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), list.clone()).to_brief_string(),
    "map<:tag,list<:number>>"
  );
  assert_eq!(
    CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)).to_brief_string(),
    "set<:string>"
  );
  assert_eq!(
    CalcitTypeAnnotation::Ref(number, FnOpenReasonNote(None)).to_brief_string(),
    "ref<:number>"
  );
  assert_eq!(
    CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![list.clone()])).to_brief_string(),
    "'calcit.core/Option<list<:number>>"
  );
  let callback = CalcitTypeAnnotation::from_function_parts(vec![list.clone()], list);
  assert_eq!(callback.to_brief_string(), "fn(list<:number>) -> list<:number>");
  assert_eq!(CalcitTypeAnnotation::Number.to_brief_string(), ":number");
  assert_eq!(CalcitTypeAnnotation::Dynamic.to_brief_string(), "dynamic");
}

#[test]
fn deep_type_diagnostics_are_truncated_before_recursive_rendering_grows() {
  let mut annotation = Arc::new(CalcitTypeAnnotation::Number);
  for _ in 0..2_048 {
    annotation = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("tests.types/Layer"),
      Arc::new(vec![annotation]),
    ));
  }
  let brief = annotation.to_brief_string();
  let described = annotation.describe();
  assert!(brief.contains('…'), "brief diagnostic should expose truncation: {brief}");
  assert!(
    described.contains('…'),
    "described diagnostic should expose truncation: {described}"
  );
  assert!(brief.len() < 1_024, "brief diagnostic is unexpectedly large: {} bytes", brief.len());
  assert!(
    described.len() < 1_024,
    "described diagnostic is unexpectedly large: {} bytes",
    described.len()
  );

  let signature = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![annotation.clone(); 1_024],
    return_type: annotation,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));
  let fn_brief = signature.to_brief_string();
  let fn_description = signature.describe();
  assert!(
    fn_brief.contains('…') && fn_brief.len() < 8_192,
    "function brief must share the render budget"
  );
  assert!(
    fn_description.contains('…') && fn_description.len() < 8_192,
    "function description must share the render budget"
  );
}

#[test]
fn compatibility_budget_spans_nested_function_signature_relations() {
  let width = TYPE_RELATION_NODE_LIMIT + 1;
  let signature = |arg_types| {
    CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))
  };
  let actual = signature((0..width).map(|_| Arc::new(CalcitTypeAnnotation::Number)).collect());
  let expected = signature((0..width).map(|_| Arc::new(CalcitTypeAnnotation::Number)).collect());
  assert!(!actual.is_compatible_with(&expected));
}

#[test]
fn pure_schema_alias_cycles_are_not_compatible_or_proven() {
  use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

  let _guard = lock_program_test_state();
  let alias_ref = |name: &'static str| {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from(format!("tests.alias-cycle/{name}")),
      Arc::new(vec![]),
    ))
  };
  PROGRAM_CODE_DATA.write().expect("seed alias cycle").insert(
    Arc::from("tests.alias-cycle"),
    ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([
        (
          Arc::from("A"),
          ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: alias_ref("B"),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
        (
          Arc::from("B"),
          ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: alias_ref("A"),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
      ]),
    },
  );

  let alias = alias_ref("A");
  assert!(!alias.is_compatible_with(&CalcitTypeAnnotation::Number));
  assert_eq!(
    alias.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::RecursiveTypeAlias)
  );
}

#[test]
fn runtime_value_validation_expands_schema_aliases_and_rejects_cycles() {
  use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

  let _guard = lock_program_test_state();
  let namespace = "tests.runtime-alias";
  let alias_ref = |name: &'static str| {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from(format!("{namespace}/{name}")),
      Arc::new(vec![]),
    ))
  };
  let display_trait = Arc::new(CalcitTrait::new(EdnTag::new("Display"), vec![], vec![]).with_definition_ref(namespace, "Display"));
  let entry = |schema| ProgramDefEntry {
    tags: Default::default(),
    code: Calcit::Nil,
    schema,
    doc: Arc::from(""),
    examples: vec![],
    ffi: None,
  };
  PROGRAM_CODE_DATA.write().expect("seed runtime aliases").insert(
    Arc::from(namespace),
    ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([
        (
          Arc::from("Items"),
          entry(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))),
        ),
        (
          Arc::from("Callback"),
          entry(Arc::new(CalcitTypeAnnotation::from_function_parts(
            vec![Arc::new(CalcitTypeAnnotation::Number)],
            Arc::new(CalcitTypeAnnotation::Number),
          ))),
        ),
        (
          Arc::from("Displayable"),
          entry(Arc::new(CalcitTypeAnnotation::trait_bound(display_trait.clone()))),
        ),
        (Arc::from("A"), entry(alias_ref("B"))),
        (Arc::from("B"), entry(alias_ref("A"))),
      ]),
    },
  );

  assert!(value_matches_type_annotation(
    &Calcit::List(Arc::new(CalcitList::default())),
    alias_ref("Items").as_ref()
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::List(Arc::new(CalcitList::default())),
    &CalcitTypeAnnotation::TypeRef(
      Arc::from(format!("{namespace}/Items")),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    )
  ));
  assert!(value_matches_type_annotation(
    &Calcit::Proc(CalcitProc::List),
    alias_ref("Callback").as_ref()
  ));

  let widget = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from(format!("{namespace}/Widget"))),
    name: EdnTag::new("Widget"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![Arc::new(CalcitImpl {
      name: EdnTag::new("WidgetDisplay"),
      origin: Some(display_trait),
      fields: Arc::new(vec![]),
      values: Arc::new(vec![]),
      associated_types: Arc::new(vec![]),
    })],
  };
  let widget_value = Calcit::Struct(CalcitStructValue::from_values(Arc::new(widget), vec![]));
  assert!(value_matches_type_annotation(&widget_value, alias_ref("Displayable").as_ref()));
  assert!(!value_matches_type_annotation(&Calcit::Number(1.0), alias_ref("A").as_ref()));
}

#[test]
fn phase_aware_macro_signature_round_trips_without_fn_conflation() {
  let mut map = EdnMapView::default();
  map.insert_key("generics", Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("T"))])));
  map.insert_key(
    "required",
    Edn::List(EdnListView(vec![
      Edn::Symbol(Arc::from("SyntaxSymbol")),
      Edn::enum_value("Expr", vec![Edn::Symbol(Arc::from("T"))]),
    ])),
  );
  map.insert_key("optional", Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("SyntaxList"))])));
  map.insert_key("rest", Edn::Symbol(Arc::from("Syntax")));
  map.insert_key("expansion", Edn::enum_value("Expr", vec![Edn::Symbol(Arc::from("T"))]));
  map.insert_key(
    "capabilities",
    Edn::Set(EdnSetView(HashSet::from([
      Edn::tag("env-read"),
      Edn::tag("fs-read"),
      Edn::tag("log"),
    ]))),
  );
  let schema = Edn::enum_value("Macro", vec![Edn::Map(map)]);

  let signature = CalcitTypeAnnotation::parse_macro_signature_from_edn(&schema).expect("strict macro signature");
  assert!(
    CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).is_none(),
    "strict macro contracts must not be accepted as runtime function annotations"
  );
  assert!(signature.is_strict());
  assert!(matches!(
    signature.required_inputs.as_slice(),
    [MacroSyntaxType::SyntaxSymbol, MacroSyntaxType::Expr(_)]
  ));
  assert!(matches!(signature.optional_inputs.as_slice(), [MacroSyntaxType::SyntaxList]));
  assert!(matches!(signature.rest_input, Some(MacroSyntaxType::Syntax)));
  assert!(matches!(signature.expansion, MacroExpansionType::Expr(_)));
  assert!(signature.capabilities.contains(&MacroCapability::EnvRead));
  assert!(signature.capabilities.contains(&MacroCapability::FsRead));
  assert!(signature.capabilities.contains(&MacroCapability::Log));
  assert!(!signature.is_cache_eligible());

  let reloaded = CalcitTypeAnnotation::parse_macro_signature_from_edn(&signature.to_wrapped_schema_edn()).expect("round trip");
  assert_eq!(reloaded, signature);
}

#[test]
fn legacy_macro_schema_is_not_parsed_as_a_macro_contract() {
  let mut map = EdnMapView::default();
  map.insert_key("args", Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("Struct"))])));
  map.insert_key("return", Edn::Symbol(Arc::from("Struct")));
  let schema = Edn::enum_value("Macro", vec![Edn::Map(map)]);
  assert!(
    CalcitTypeAnnotation::parse_macro_signature_from_edn(&schema).is_none(),
    "runtime :args/:return schemas must not be accepted as Macro contracts"
  );
}

fn core_impl_trait_names(definition: &str) -> BTreeSet<String> {
  fn visit(node: &cirru_parser::Cirru, names: &mut BTreeSet<String>) {
    let cirru_parser::Cirru::List(items) = node else {
      return;
    };
    if let (Some(cirru_parser::Cirru::Leaf(head)), Some(cirru_parser::Cirru::Leaf(trait_name))) = (items.first(), items.get(1))
      && head.as_ref() == "&impl::new"
    {
      names.insert(trait_name.to_string());
    }
    for item in items {
      visit(item, names);
    }
  }

  let core = crate::load_core_snapshot().expect("load embedded core snapshot");
  let entry = core
    .files
    .get(CORE_NS)
    .and_then(|file| file.defs.get(definition))
    .unwrap_or_else(|| panic!("missing {definition} in embedded core snapshot"));
  let mut names = BTreeSet::new();
  visit(&entry.code, &mut names);
  names
}

#[test]
fn bootstrap_core_trait_names_match_core_impl_definitions() {
  let dynamic = crate::calcit::DYNAMIC_TYPE.clone();
  let cases = vec![
    (CalcitTypeAnnotation::List(dynamic.clone()), "&core-list-impls"),
    (CalcitTypeAnnotation::Map(dynamic.clone(), dynamic.clone()), "&core-map-impls"),
    (CalcitTypeAnnotation::Set(dynamic.clone()), "&core-set-impls"),
    (CalcitTypeAnnotation::Ref(dynamic, FnOpenReasonNote(None)), "&core-ref-impls"),
    (CalcitTypeAnnotation::String, "&core-string-impls"),
    (CalcitTypeAnnotation::Number, "&core-number-impls"),
    (CalcitTypeAnnotation::DynFn, "&core-fn-impls"),
    (CalcitTypeAnnotation::Nil, "&core-scalar-impls"),
    (CalcitTypeAnnotation::Bool, "&core-text-scalar-impls"),
    (CalcitTypeAnnotation::Tag, "&core-text-scalar-impls"),
    (CalcitTypeAnnotation::Symbol, "&core-text-scalar-impls"),
    (CalcitTypeAnnotation::Unit, "&core-scalar-impls"),
    (CalcitTypeAnnotation::CirruQuote, "&core-cirru-quote-impls"),
    (CalcitTypeAnnotation::Any, "&core-any-box-impls"),
    (CalcitTypeAnnotation::Buffer, "&core-buffer-impls"),
    (CalcitTypeAnnotation::BufList(DYNAMIC_TYPE.clone()), "&core-buf-list-impls"),
    (CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::UnionDef), "&core-def-impls"),
    (
      infer_runtime_value_type(&Calcit::UnionDef(Arc::new(CalcitUnionDef::new(
        EdnTag::new("SampleUnion"),
        vec![Calcit::tag("string"), Calcit::tag("number")],
      ))))
      .as_ref()
      .clone(),
      "&core-def-impls",
    ),
    (CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::TraitDef), "&core-def-impls"),
    (CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::ImplDef), "&core-def-impls"),
    (CalcitTypeAnnotation::Method, "&core-def-impls"),
  ];

  for (annotation, definition) in cases {
    assert_eq!(
      annotation.core_impl_list_symbol(),
      Some(definition),
      "implementation mapping drifted for {definition}"
    );
    let expected: BTreeSet<String> = annotation
      .builtin_core_trait_names()
      .iter()
      .map(|name| (*name).to_owned())
      .collect();
    assert_eq!(
      core_impl_trait_names(definition),
      expected,
      "bootstrap metadata drifted for {definition}"
    );
  }
}

#[test]
fn bootstrap_core_trait_fallback_rejects_non_core_same_name() {
  let number = CalcitTypeAnnotation::Number;
  let core_debug = Arc::new(CalcitTrait::new_reference("calcit.core/Debug"));
  let core_show = Arc::new(CalcitTrait::new_reference("calcit.core/Show"));
  let user_debug = Arc::new(CalcitTrait::new_reference("app.main/Debug"));
  let runtime_user_debug = Arc::new(CalcitTrait::new_runtime(EdnTag::new("Debug"), vec![], vec![]));

  assert!(number.is_compatible_with(&CalcitTypeAnnotation::trait_bound(core_debug)));
  assert!(!number.is_compatible_with(&CalcitTypeAnnotation::trait_bound(core_show)));
  assert!(!number.is_compatible_with(&CalcitTypeAnnotation::trait_bound(user_debug)));
  assert!(!number.is_compatible_with(&CalcitTypeAnnotation::trait_bound(runtime_user_debug)));
}

#[test]
fn nominal_reference_capability_proofs_preserve_origin_and_direction() {
  use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

  let _guard = lock_program_test_state();
  let mut definition = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![EdnTag::new("value")]);
  definition.definition_ref = Some(Arc::from("tests.nominal-capability/Box"));
  definition.generics = Arc::new(vec![Arc::from("T")]);
  let definition = Arc::new(definition);
  PROGRAM_CODE_DATA.write().expect("seed nominal declaration").insert(
    Arc::from("tests.nominal-capability"),
    ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("Box"),
        ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::from(vec![
            symbol("defstruct"),
            Calcit::Str(Arc::from("Box")),
            Calcit::from(vec![symbol("[]"), symbol("T")]),
            Calcit::from(vec![Calcit::Tag(EdnTag::new("value")), symbol("T")]),
          ]),
          schema: Arc::new(CalcitTypeAnnotation::StructDef(definition.clone())),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  let arguments = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
  let instance = CalcitTypeAnnotation::TypeRef(Arc::from("tests.nominal-capability/Box"), arguments.clone());
  let CalcitTypeAnnotation::Struct(resolved, resolved_arguments) = instance.resolve_nominal_instance_type().expect("instance") else {
    panic!("expected nominal struct instance");
  };
  assert_eq!(resolved.definition_ref, definition.definition_ref);
  assert_eq!(resolved_arguments, arguments);
  let capability = CalcitTypeAnnotation::trait_bound(Arc::new(CalcitTrait::new_reference("calcit.core/Countable")));
  assert!(instance.is_compatible_with(&capability));
  assert!(instance.is_proven_for(&capability));
  assert!(!capability.is_compatible_with(&instance));
  assert!(!capability.is_proven_for(&instance));
  assert!(!CalcitTypeAnnotation::StructDef(definition).is_proven_for(&capability));
  let same_name = CalcitTypeAnnotation::trait_bound(Arc::new(CalcitTrait::new_reference("tests.nominal-capability/Countable")));
  assert!(!instance.is_compatible_with(&same_name));
  assert!(!instance.is_proven_for(&same_name));
  let missing = CalcitTypeAnnotation::TypeRef(Arc::from("tests.nominal-capability/Missing"), Arc::new(vec![]));
  assert!(!missing.is_compatible_with(&capability));
  assert!(!missing.is_proven_for(&capability));

  // Builtin core trait metadata includes ContainsField for structs and ContainsIndex for enums.
  let contains_field = CalcitTrait::new_reference("calcit.core/ContainsField");
  let contains_index = CalcitTrait::new_reference("calcit.core/ContainsIndex");
  assert!(instance.satisfies_trait_bound(&contains_field));
  assert!(!instance.satisfies_trait_bound(&contains_index));
  let enum_instance = CalcitTypeAnnotation::enum_type(generic_result_enum());
  assert!(enum_instance.satisfies_trait_bound(&contains_index));
  assert!(!enum_instance.satisfies_trait_bound(&contains_field));

  // Bound TypeSlot delegates `core_impl_list_symbol` to its bound type.
  let slot_ann = CalcitTypeAnnotation::TypeSlot(Arc::from(":slot-list"));
  assert_eq!(slot_ann.core_impl_list_symbol(), None);
  let prev_slots = entry_type_slots();
  install_entry_type_slots(HashMap::from([(
    Arc::from(":slot-list"),
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
  )]));
  assert_eq!(slot_ann.core_impl_list_symbol(), Some("&core-list-impls"));
  install_entry_type_slots(prev_slots);
}

#[test]
fn numeric_refinement_widens_but_number_does_not_narrow() {
  let number = CalcitTypeAnnotation::Number;
  let int8 = CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int8);

  assert!(int8.is_compatible_with(&number));
  assert!(!number.is_compatible_with(&int8));
  assert_eq!(
    number.prove_with_bindings(&int8, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::NumericRefinement),
  );
  assert!(
    !number.is_proven_for(&int8),
    "a range check is required, not an implicit conversion"
  );
  assert!(
    bounded_plain_type_relation(&int8, &number, PlainRelationMode::Compatibility)
      .expect("numeric widening stays inside the relation budget")
      .is_some(),
    "numeric widening must use the bounded fast path"
  );
}

#[test]
fn nominal_trait_annotations_match_their_type_refs_and_own_bounds() {
  let dom_element = Arc::new(CalcitTrait::new_reference("respo.dom/DomElement"));
  let other_dom_element = Arc::new(CalcitTrait::new_reference("other.dom/DomElement"));
  let mut evaluated_dom_element = CalcitTrait::new_reference("respo.dom/DomElement");
  evaluated_dom_element.runtime_id = Some(7);
  let annotation = CalcitTypeAnnotation::trait_bound(Arc::new(evaluated_dom_element));

  assert!(annotation.is_compatible_with(&CalcitTypeAnnotation::TypeRef(Arc::from("respo.dom/DomElement"), Arc::new(vec![]),)));
  assert!(!annotation.is_compatible_with(&CalcitTypeAnnotation::TypeRef(Arc::from("other.dom/DomElement"), Arc::new(vec![]),)));
  assert!(annotation.satisfies_trait_bound(dom_element.as_ref()));
  assert!(!annotation.satisfies_trait_bound(other_dom_element.as_ref()));
  let Some(evaluated_dom_element) = annotation.single_trait() else {
    unreachable!();
  };
  assert!(CalcitTypeAnnotation::trait_bound(dom_element).satisfies_trait_bound(evaluated_dom_element));
}

#[test]
fn trait_references_prove_against_resolved_traits_inside_fn_types() {
  let mut evaluated_host = CalcitTrait::new_reference("app.ffi/Host");
  evaluated_host.runtime_id = Some(11);
  let resolved = Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(evaluated_host)));
  let reference = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("app.ffi/Host"), Arc::new(vec![])));
  let other = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("app.ffi/Other"), Arc::new(vec![])));
  let callback = |arg: Arc<CalcitTypeAnnotation>| {
    CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![arg.clone()],
      return_type: arg,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))
  };

  let mut bindings = TypeBindings::new();
  assert!(
    callback(resolved.clone())
      .prove_with_bindings(&callback(reference.clone()), &mut bindings)
      .is_proven()
  );
  assert!(
    callback(reference.clone())
      .prove_with_bindings(&callback(resolved.clone()), &mut bindings)
      .is_proven()
  );
  assert!(resolved.prove_with_bindings(reference.as_ref(), &mut bindings).is_proven());
  assert!(!callback(resolved).prove_with_bindings(&callback(other), &mut bindings).is_proven());
}

#[test]
fn erased_callable_parameters_stay_erased_through_bound_variables_and_slots() {
  let function = |arg: Arc<CalcitTypeAnnotation>| {
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![arg],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })))
  };
  let required = function(function(Arc::new(CalcitTypeAnnotation::Number)));
  let var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let slot = Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("erased-callback")));

  // A variable bound to `AnyFn` is as erased as `AnyFn` itself.
  let mut bound = TypeBindings::new();
  bound.insert(Arc::from("T"), Arc::new(CalcitTypeAnnotation::DynFn));
  assert!(!function(var.clone()).prove_with_bindings(required.as_ref(), &mut bound).is_proven());
  assert!(
    !function(Arc::new(CalcitTypeAnnotation::DynFn))
      .prove_with_bindings(required.as_ref(), &mut TypeBindings::new())
      .is_proven()
  );
  // A variable bound to a concrete callable keeps proving.
  let mut concrete = TypeBindings::new();
  concrete.insert(Arc::from("T"), function(Arc::new(CalcitTypeAnnotation::Number)));
  assert!(function(var).prove_with_bindings(required.as_ref(), &mut concrete).is_proven());

  // A long chain of bindings ends in the same place, and a cycle is never proof.
  let mut chain = TypeBindings::new();
  for index in 0..12 {
    let next: Arc<CalcitTypeAnnotation> = if index == 11 {
      Arc::new(CalcitTypeAnnotation::DynFn)
    } else {
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("T{}", index + 1))))
    };
    chain.insert(Arc::from(format!("T{index}")), next);
  }
  let head = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T0")));
  assert!(!function(head).prove_with_bindings(required.as_ref(), &mut chain).is_proven());
  let mut cycle = TypeBindings::new();
  cycle.insert(Arc::from("A"), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))));
  cycle.insert(Arc::from("B"), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))));
  let looped = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")));
  assert!(!function(looped).prove_with_bindings(required.as_ref(), &mut cycle).is_proven());

  // An expected parameter bound to a signature still requires one.
  let mut expected_bound = TypeBindings::new();
  expected_bound.insert(Arc::from("U"), function(Arc::new(CalcitTypeAnnotation::Number)));
  let generic_required = function(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))));
  assert!(
    !function(Arc::new(CalcitTypeAnnotation::DynFn))
      .prove_with_bindings(generic_required.as_ref(), &mut expected_bound)
      .is_proven()
  );
  let mut expected_concrete = TypeBindings::new();
  expected_concrete.insert(Arc::from("U"), function(Arc::new(CalcitTypeAnnotation::Number)));
  assert!(
    function(function(Arc::new(CalcitTypeAnnotation::Number)))
      .prove_with_bindings(generic_required.as_ref(), &mut expected_concrete)
      .is_proven()
  );

  // A nullable wrapper does not hide an erased callable (`JsNullish AnyFn`
  // against a typed callback parameter, js-ffi#210), on either side.
  {
    let nullable_erased = Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::DynFn)));
    assert!(
      !function(nullable_erased.clone())
        .prove_with_bindings(required.as_ref(), &mut TypeBindings::new())
        .is_proven()
    );
    let nullable_required = function(Arc::new(CalcitTypeAnnotation::Nullable(function(Arc::new(
      CalcitTypeAnnotation::Number,
    )))));
    assert!(
      !function(nullable_erased)
        .prove_with_bindings(nullable_required.as_ref(), &mut TypeBindings::new())
        .is_proven()
    );
    // Two nested layers hide nothing either.
    let doubly_erased = Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(
      CalcitTypeAnnotation::DynFn,
    )))));
    let doubly_required = function(Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Nullable(
      function(Arc::new(CalcitTypeAnnotation::Number)),
    )))));
    assert!(
      !function(doubly_erased)
        .prove_with_bindings(doubly_required.as_ref(), &mut TypeBindings::new())
        .is_proven()
    );
    let nullable_typed = Arc::new(CalcitTypeAnnotation::Nullable(function(Arc::new(CalcitTypeAnnotation::Number))));
    assert!(
      function(nullable_typed)
        .prove_with_bindings(nullable_required.as_ref(), &mut TypeBindings::new())
        .is_proven()
    );
  }

  // A long acyclic chain of slots that ends in a signature still proves.
  let slot_names: Vec<String> = (0..12).map(|index| format!("chain-slot-{index}")).collect();
  let mut chain_bindings = HashMap::new();
  for (index, name) in slot_names.iter().enumerate() {
    let target = slot_names
      .get(index + 1)
      .map(|next| Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(next.as_str()))))
      .unwrap_or_else(|| function(Arc::new(CalcitTypeAnnotation::Number)));
    chain_bindings.insert(Arc::from(name.as_str()), target);
  }
  install_entry_type_slots(chain_bindings);
  let chained = Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(slot_names[0].as_str())));
  let chained_proof = function(chained).prove_with_bindings(required.as_ref(), &mut TypeBindings::new());
  clear_type_slots();
  assert!(chained_proof.is_proven());

  // So is a slot that resolves to it.
  install_entry_type_slots(HashMap::from([(
    Arc::from("erased-callback"),
    Arc::new(CalcitTypeAnnotation::DynFn),
  )]));
  let proof = function(slot).prove_with_bindings(required.as_ref(), &mut TypeBindings::new());
  clear_type_slots();
  assert!(!proof.is_proven());
}

#[test]
fn caller_capabilities_prove_trait_arguments_without_erasing_identity() {
  let caller_name: Arc<str> = Arc::from("T");
  let caller = CalcitTypeAnnotation::TypeVar(caller_name.clone());
  let parent = Arc::new(CalcitTrait::new_reference("tests.call-capability/Label"));
  let mut greeting = CalcitTrait::new_reference("tests.call-capability/Greeting");
  greeting.requires = Arc::new(vec![parent.clone()]);
  let greeting = Arc::new(greeting);
  let unrelated = Arc::new(CalcitTrait::new_reference("tests.other-capability/Greeting"));

  for capability in [
    CalcitTypeAnnotation::trait_bound(greeting.clone()),
    CalcitTypeAnnotation::TraitSet(Arc::new(vec![greeting.clone(), unrelated])),
  ] {
    let capabilities = Arc::new(HashMap::from([(caller_name.clone(), Arc::new(capability))]));
    let mut proof = CallTypeProof::default().with_caller_capabilities(Some(capabilities.clone()));
    for required in [
      CalcitTypeAnnotation::trait_bound(greeting.clone()),
      CalcitTypeAnnotation::trait_bound(parent.clone()),
      CalcitTypeAnnotation::TraitSet(Arc::new(vec![greeting.clone(), parent.clone()])),
      CalcitTypeAnnotation::TypeRef(Arc::from("tests.call-capability/Greeting"), Arc::new(vec![])),
      CalcitTypeAnnotation::TypeRef(Arc::from("tests.call-capability/Label"), Arc::new(vec![])),
    ] {
      assert!(
        proof.prove(&caller, &required).is_proven(),
        "a declared capability must satisfy {required:?}"
      );
      assert!(proof.bindings.is_empty(), "capability evidence must not bind the caller");
    }
    for required in [
      CalcitTypeAnnotation::TypeVar(Arc::from("Other")),
      CalcitTypeAnnotation::Number,
      CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)),
      CalcitTypeAnnotation::TypeRef(Arc::from("tests.missing-capability/Greeting"), Arc::new(vec![])),
      CalcitTypeAnnotation::TypeRef(
        Arc::from("tests.call-capability/Greeting"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
      ),
      CalcitTypeAnnotation::TraitSet(Arc::new(vec![
        parent.clone(),
        Arc::new(CalcitTrait::new_reference("tests.missing-capability/Greeting")),
      ])),
    ] {
      assert!(
        !proof.prove(&caller, &required).is_proven(),
        "a capability must not manufacture {required:?}"
      );
    }
    assert!(
      !proof
        .prove(&CalcitTypeAnnotation::Dynamic, &CalcitTypeAnnotation::trait_bound(parent.clone()))
        .is_proven(),
      "an open value cannot borrow another variable's capability"
    );
    let callee_name: Arc<str> = Arc::from("U");
    let callee = Arc::new(CalcitTypeAnnotation::TypeVar(callee_name.clone()));
    let mut transport = CallTypeProof::new(&[callee_name], std::slice::from_ref(&callee), &[Arc::new(caller.clone())])
      .with_caller_capabilities(Some(capabilities));
    assert!(transport.prove(&caller, &callee).is_proven());
    assert_eq!(transport.result(&callee).as_deref(), Some(&caller));
  }

  assert!(
    !CallTypeProof::default()
      .prove(&caller, &CalcitTypeAnnotation::trait_bound(greeting))
      .is_proven()
  );
}

#[test]
fn transitive_trait_requirements_prove_bounds_but_invalid_schemas_do_not() {
  let required = Arc::new(
    CalcitTrait::new(
      EdnTag::new("Display"),
      vec![EdnTag::new("display")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    )
    .with_definition_ref("app.display", "Display"),
  );
  let mut composite = CalcitTrait::new(
    EdnTag::new("Widget"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  )
  .with_definition_ref("app.widget", "Widget");
  composite.requires = Arc::new(vec![required.clone()]);
  let annotation = CalcitTypeAnnotation::trait_bound(Arc::new(composite));
  assert!(annotation.satisfies_trait_bound(required.as_ref()));
  let parent_ref = CalcitTypeAnnotation::TypeRef(Arc::from("app.display/Display"), Arc::new(vec![]));
  assert!(
    annotation.is_proven_for(&parent_ref),
    "an implemented child capability proves its named parent"
  );
  assert!(
    !CalcitTypeAnnotation::trait_bound(required.clone())
      .is_proven_for(&CalcitTypeAnnotation::TypeRef(Arc::from("app.widget/Widget"), Arc::new(vec![]))),
    "a parent capability does not prove its child"
  );
  assert!(!annotation.is_proven_for(&CalcitTypeAnnotation::TypeRef(Arc::from("other.display/Display"), Arc::new(vec![]))));

  let invalid = CalcitTrait {
    runtime_id: None,
    definition_ref: Some(Arc::from("app.invalid/Broken")),
    name: EdnTag::new("Broken"),
    methods: Arc::new(vec![EdnTag::new("missing")]),
    defaults: Arc::new(vec![None]),
    method_types: Arc::new(vec![]),
    member_kinds: Arc::new(vec![crate::calcit::CalcitTraitMemberKind::Method]),
    associated_types: Arc::new(vec![]),
    requires: Arc::new(vec![required]),
  };
  let invalid_annotation = CalcitTypeAnnotation::trait_bound(Arc::new(invalid.clone()));
  assert!(!invalid_annotation.satisfies_trait_bound(&invalid));
  assert!(
    !invalid_annotation.is_proven_for(&parent_ref),
    "an invalid child cannot lend its parent's evidence"
  );
  let caller_name: Arc<str> = Arc::from("T");
  let capabilities = Arc::new(HashMap::from([(caller_name.clone(), Arc::new(invalid_annotation))]));
  let mut proof = CallTypeProof::default().with_caller_capabilities(Some(capabilities));
  assert!(
    !proof
      .prove(
        &CalcitTypeAnnotation::TypeVar(caller_name),
        &CalcitTypeAnnotation::TypeRef(Arc::from("app.invalid/Broken"), Arc::new(vec![]))
      )
      .is_proven(),
    "a qualified name must not hide malformed capability metadata"
  );
}

#[test]
fn nominal_trait_matching_does_not_reverse_unqualified_placeholders() {
  let _guard = crate::program::lock_program_test_state();
  let bare_placeholder = CalcitTrait::new_reference("DomElement");
  let runtime_trait = CalcitTrait::new_runtime(EdnTag::new("DomElement"), vec![], vec![]);

  assert!(
    CalcitTypeAnnotation::trait_references_match(&runtime_trait, &bare_placeholder),
    "an explicitly bare expected trait remains a legacy name-only contract"
  );
  assert!(
    !CalcitTypeAnnotation::trait_references_match(&bare_placeholder, &runtime_trait),
    "a bare actual placeholder must not satisfy a runtime-identified trait by reverse matching"
  );

  let qualified_placeholder = CalcitTrait::new_reference("respo.dom/DomElement");
  let qualified_runtime =
    CalcitTrait::new_runtime(EdnTag::new("DomElement"), vec![], vec![]).with_definition_ref("respo.dom", "DomElement");
  assert!(!qualified_placeholder.matches_reference(&qualified_runtime));
  assert!(
    CalcitTypeAnnotation::trait_references_match(&qualified_placeholder, &qualified_runtime),
    "qualified definition identity keeps the intentional reverse-match path"
  );

  let metadata = CalcitTypeAnnotation::TraitDef(Arc::new(qualified_runtime.clone()));
  let source_metadata = CalcitTypeAnnotation::TraitDef(Arc::new(qualified_placeholder));
  let other_runtime =
    CalcitTrait::new_runtime(EdnTag::new("DomElement"), vec![], vec![]).with_definition_ref("respo.dom", "DomElement");
  let other_metadata = CalcitTypeAnnotation::TraitDef(Arc::new(other_runtime));
  assert!(metadata.is_proven_for(&source_metadata));
  assert!(source_metadata.is_proven_for(&metadata));
  assert!(
    !metadata.is_proven_for(&other_metadata),
    "evaluated metadata IDs must remain distinct"
  );
  let capability = CalcitTypeAnnotation::trait_bound(Arc::new(qualified_runtime));
  let metadata_kind = CalcitTypeAnnotation::from_tag_name("trait");
  assert!(metadata.is_proven_for(&metadata_kind));
  assert!(!capability.is_proven_for(&metadata_kind), "a capability is not a descriptor value");
  assert!(
    !metadata.is_proven_for(&capability),
    "a descriptor does not implement its own trait"
  );

  let descriptor_value = Calcit::Trait(Arc::new(metadata.as_trait_definition().unwrap().clone()));
  assert!(value_matches_type_annotation(&descriptor_value, &metadata));
  assert!(value_matches_type_annotation(&descriptor_value, &source_metadata));
  for value in [
    Calcit::Number(1.0),
    Calcit::Nil,
    Calcit::Unit,
    Calcit::Bool(true),
    Calcit::tag("DomElement"),
  ] {
    assert!(
      !value_matches_type_annotation(&value, &metadata),
      "a non-descriptor must not satisfy concrete descriptor metadata: {value}"
    );
    assert!(!value_matches_type_annotation(&value, &source_metadata));
  }
  assert!(!value_matches_type_annotation(
    &Calcit::Trait(Arc::new(other_metadata.as_trait_definition().unwrap().clone())),
    &metadata
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::Trait(Arc::new(bare_placeholder)),
    &metadata
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::Trait(Arc::new(CalcitTrait::new_reference("other.dom/DomElement"))),
    &source_metadata
  ));
  assert!(value_matches_type_annotation(
    &Calcit::Trait(Arc::new(source_metadata.as_trait_definition().unwrap().clone())),
    &metadata
  ));
  assert!(!value_matches_type_annotation(&descriptor_value, &capability));

  let namespace = "tests.runtime-trait-descriptor";
  let reference = |name: &str| {
    Calcit::Import(CalcitImport {
      ns: Arc::from(namespace),
      def: Arc::from(name),
      info: Arc::new(crate::calcit::ImportInfo::SameFile { at_def: Arc::from("test") }),
      def_id: None,
    })
  };
  crate::program::write_runtime_ready(
    namespace,
    "Descriptor",
    Calcit::Trait(Arc::new(metadata.as_trait_definition().unwrap().clone())),
  )
  .unwrap();
  crate::program::write_runtime_ready(namespace, "Alias", reference("Descriptor")).unwrap();
  for value in [reference("Descriptor"), reference("Alias")] {
    let inferred = infer_runtime_value_type(&value);
    assert_eq!(inferred.as_ref(), &metadata, "runtime imports retain descriptor identity");
    assert!(!inferred.is_proven_for(&capability));
    assert!(inferred.is_proven_for(&metadata_kind));
    assert!(CalcitTypeAnnotation::from_calcit(&value).single_trait().is_some());
  }
  crate::program::write_runtime_ready(namespace, "CycleA", reference("CycleB")).unwrap();
  crate::program::write_runtime_ready(namespace, "CycleB", reference("CycleA")).unwrap();
  assert!(matches!(
    infer_runtime_value_type(&reference("CycleA")).as_ref(),
    CalcitTypeAnnotation::Dynamic
  ));
}

fn symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests"),
      at_def: Arc::from("collect_arg_type_hints"),
    }),
    location: None,
  }
}

#[test]
fn strict_parser_keeps_recursive_struct_name_as_type_ref() {
  let self_symbol = Calcit::Symbol {
    sym: Arc::from("Node"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests"),
      at_def: Arc::from("Node"),
    }),
    location: None,
  };
  let node_list = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEnum), symbol("List"), self_symbol]);

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&node_list, &[]);
  assert!(
    matches!(
      parsed.as_ref(),
      CalcitTypeAnnotation::List(inner)
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Node" && args.is_empty())
    ),
    "recursive field annotation must remain a finite TypeRef, got {parsed:?}"
  );
}

#[test]
fn unscoped_assertion_parser_keeps_qualified_name_as_type_ref() {
  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&symbol("'app.schema/Store"));
  assert!(
    matches!(
      parsed.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "app.schema/Store" && args.is_empty()
    ),
    "expected qualified type reference, got {parsed:?}"
  );
}

#[test]
fn parses_map_wrapped_data_definition_forms() {
  let struct_code = CalcitList::from(&[
    symbol("defstruct"),
    symbol("Store"),
    Calcit::from(vec![symbol("{}"), Calcit::from(vec![Calcit::tag("text"), symbol("'String")])]),
  ] as &[Calcit]);
  let struct_def = parse_defstruct_code(&struct_code).expect("map-wrapped struct definition");
  assert_eq!(struct_def.definition_ref.as_deref(), Some("tests/Store"));
  assert_eq!(struct_def.fields.as_ref(), &[EdnTag::new("text")]);
  assert_eq!(struct_def.field_types.len(), 1);

  let enum_code = CalcitList::from(&[
    symbol("defenum"),
    symbol("Choice"),
    Calcit::from(vec![
      symbol("{}"),
      Calcit::from(vec![Calcit::tag("some"), symbol("'String")]),
      Calcit::from(vec![Calcit::tag("none")]),
    ]),
  ] as &[Calcit]);
  let enum_def = parse_defenum_code(&enum_code).expect("map-wrapped enum definition");
  assert_eq!(enum_def.definition_ref().map(AsRef::as_ref), Some("tests/Choice"));
  assert!(enum_def.find_variant_by_name("some").is_some());
  assert!(enum_def.find_variant_by_name("none").is_some());
}

#[test]
fn nominal_generic_declaration_order_matches_static_and_runtime_paths() {
  let quoted = |name: &str| Calcit::from(vec![symbol("quote"), symbol(name)]);
  // Include a non-adjacent duplicate to preserve the previous deduplication behavior.
  let generics = Calcit::from(vec![Calcit::Proc(CalcitProc::List), quoted("T"), quoted("E"), quoted("T")]);
  let fields = [
    Calcit::from(vec![Calcit::tag("value"), quoted("T")]),
    Calcit::from(vec![Calcit::tag("error"), quoted("E")]),
  ];
  let expected = vec![Arc::<str>::from("T"), Arc::<str>::from("E")];
  let args = vec![symbol("Ordered"), generics.clone(), fields[0].clone(), fields[1].clone()];
  let runtime_args = vec![Calcit::tag("Ordered"), generics, fields[0].clone(), fields[1].clone()];
  let struct_code = CalcitList::from(&[vec![symbol("defstruct")], args.clone()].concat()[..]);
  let enum_code = CalcitList::from(&[vec![symbol("defenum")], args].concat()[..]);
  let static_struct = parse_defstruct_code(&struct_code).expect("static struct");
  let static_enum = parse_defenum_code(&enum_code).expect("static enum");
  let Calcit::StructDef(runtime_struct) = crate::builtins::structs::new_struct(&runtime_args).expect("runtime struct") else {
    panic!("expected StructDef");
  };
  let Calcit::EnumDef(runtime_enum) = crate::builtins::structs::new_enum(&runtime_args).expect("runtime enum") else {
    panic!("expected EnumDef");
  };
  assert_eq!(static_struct.generics.as_ref(), &expected);
  assert_eq!(runtime_struct.generics.as_ref(), &expected);
  assert_eq!(static_enum.generics(), expected.as_slice());
  assert_eq!(runtime_enum.generics(), expected.as_slice());
  // Field/variant sorting is independent of generic parameter order.
  assert_eq!(static_struct.fields.as_ref(), &[EdnTag::new("error"), EdnTag::new("value")]);
}

fn generic_result_enum() -> Arc<CalcitEnumDef> {
  Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("Result"),
        fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
        declaration_fields: None,
        field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
        generics: Arc::new(vec![Arc::from("T"), Arc::from("E")]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      vec![
        Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("E")]))),
        Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("T")]))),
      ],
    ))
    .expect("valid generic enum"),
  )
}

#[test]
fn applied_enum_arguments_survive_schema_serialization() {
  let result = generic_result_enum();
  let applied = CalcitTypeAnnotation::Enum(
    result,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let expected = Edn::List(EdnListView(vec![
    Edn::Symbol(Arc::from("::")),
    Edn::Symbol(Arc::from("Result")),
    Edn::Symbol(Arc::from("Number")),
    Edn::Symbol(Arc::from("String")),
  ]));

  assert_eq!(applied.to_type_edn(), expected);
  let encoded = applied.to_calcit();
  let Calcit::List(items) = encoded else {
    panic!("applied enum should retain its type arguments in Calcit form");
  };
  assert_eq!(items.len(), 4);
}

#[test]
fn trailing_option_sugar_requires_a_core_option_reference() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let core_short = CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![number.clone()]));
  let core_qualified = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![number.clone()]));
  let user_qualified = CalcitTypeAnnotation::TypeRef(Arc::from("app.main/Option"), Arc::new(vec![number.clone()]));
  assert!(core_short.is_option_type());
  assert!(core_qualified.is_option_type());
  assert!(!user_qualified.is_option_type());

  let user_option = CalcitEnumDef::from_struct(CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Option"),
      fields: Arc::new(vec![EdnTag::new("some"), EdnTag::new("none")]),
      declaration_fields: None,
      field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![Calcit::from(vec![symbol("T")]), Calcit::Nil],
  ))
  .expect("valid user Option enum");
  let core_resolved_option = CalcitTypeAnnotation::Enum(
    Arc::new(user_option.clone().with_definition_ref("calcit.core", "Option")),
    Arc::new(vec![number.clone()]),
  );
  assert!(core_resolved_option.is_option_type());
  assert_eq!(core_resolved_option.option_payload().as_deref(), Some(number.as_ref()));

  let resolved_user_option = CalcitTypeAnnotation::Enum(Arc::new(user_option), Arc::new(vec![number]));
  assert!(!resolved_user_option.is_option_type());
}

#[test]
fn struct_and_enum_definitions_do_not_match_instance_types() {
  let person = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Person"), vec![EdnTag::new("name")]));
  let result = generic_result_enum();

  let person_def = CalcitTypeAnnotation::StructDef(person.clone());
  let person_value = CalcitTypeAnnotation::struct_type(person.clone());
  let result_def = CalcitTypeAnnotation::EnumDef(result.clone());
  let result_value = CalcitTypeAnnotation::enum_type(result.clone());

  assert!(!person_def.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("Struct")));
  assert!(person_def.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("StructDef")));
  assert!(person_value.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("Struct")));
  assert!(!person_value.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("StructDef")));
  let struct_type = CalcitTypeAnnotation::from_tag_name("Struct");
  assert!(person_value.prove_with_bindings(&struct_type, &mut TypeBindings::new()).is_proven());
  assert!(!person_def.prove_with_bindings(&struct_type, &mut TypeBindings::new()).is_proven());

  assert!(result_def.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("EnumDef")));
  assert!(!result_value.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("EnumDef")));
  let named_result_value = CalcitTypeAnnotation::Enum(result, Arc::new(vec![]));
  assert!(!named_result_value.is_compatible_with(&CalcitTypeAnnotation::from_tag_name("EnumDef")));

  assert_eq!(person_def.to_brief_string(), "struct-def Person");
  assert_eq!(result_def.to_brief_string(), "enum-def Result");

  let person_definition = Calcit::StructDef(person.clone());
  let person_instance = Calcit::Struct(CalcitStructValue::from_values(person, vec![Calcit::Str(Arc::from("Ada"))]));
  assert!(value_matches_type_annotation(&person_definition, &person_def));
  assert!(!value_matches_type_annotation(&person_definition, &person_value));
  assert!(value_matches_type_annotation(&person_instance, &person_value));
  assert!(!value_matches_type_annotation(&person_instance, &person_def));
}

#[test]
fn entry_type_slots_resolve_configured_bindings() {
  clear_type_slots();
  let bindings = HashMap::from([("dispatch-op".to_owned(), "app.schema/Op".to_owned())]);
  configure_entry_type_slots(&bindings).expect("configure entry type slots");

  assert_eq!(
    resolve_type_slot("dispatch-op"),
    Some(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("app.schema/Op"),
      Arc::new(vec![])
    )))
  );
  clear_type_slots();
  assert!(resolve_type_slot("dispatch-op").is_none());
}

#[test]
fn entry_type_slots_can_be_carried_into_a_worker_thread() {
  clear_type_slots();
  let bindings = HashMap::from([("dispatch-op".to_owned(), "app.schema/Op".to_owned())]);
  configure_entry_type_slots(&bindings).expect("configure entry type slots");
  let captured = entry_type_slots();

  std::thread::spawn(move || {
    assert!(
      resolve_type_slot("dispatch-op").is_none(),
      "bindings are thread-local until installed"
    );
    install_entry_type_slots(captured);
    assert!(matches!(
      resolve_type_slot("dispatch-op").as_deref(),
      Some(CalcitTypeAnnotation::TypeRef(path, _)) if path.as_ref() == "app.schema/Op"
    ));
  })
  .join()
  .expect("worker thread should resolve the installed slot");
  clear_type_slots();
}

#[test]
fn entry_type_slots_require_full_type_paths() {
  clear_type_slots();
  let bindings = HashMap::from([("dispatch-op".to_owned(), "Op".to_owned())]);
  let error = configure_entry_type_slots(&bindings).expect_err("short type path should fail");
  assert!(error.contains("namespace/definition"), "unexpected error: {error}");
  assert!(resolve_type_slot("dispatch-op").is_none());
}

#[test]
fn generic_map_type_ref_accepts_structs_structurally() {
  // Structs are field-name -> value, structurally map-like, so a proc typed
  // as accepting a generic "map" (e.g. `to-pairs`/`keys`) should not warn
  // when called with a struct. See RFC 07-19-type-introspection-consistency.
  let person_struct = CalcitStructDef::from_fields(EdnTag::new("Person"), vec![EdnTag::new("name")]);
  let struct_type = CalcitTypeAnnotation::struct_type(Arc::new(person_struct));
  let map_type = CalcitTypeAnnotation::TypeRef(Arc::from("map"), Arc::new(vec![]));

  let mut bindings = TypeBindings::new();
  assert!(struct_type.compatible_with_bindings(&map_type, &mut bindings));
  assert!(map_type.compatible_with_bindings(&struct_type, &mut bindings));

  // unrelated type-ref names still must not match a struct structurally
  let person_type = CalcitTypeAnnotation::TypeRef(Arc::from("SomeOtherName"), Arc::new(vec![]));
  let mut bindings2 = TypeBindings::new();
  assert!(!struct_type.compatible_with_bindings(&person_type, &mut bindings2));
}

#[test]
fn repeated_identical_type_vars_do_not_create_recursive_self_bindings() {
  let type_var = CalcitTypeAnnotation::TypeVar(Arc::from("T"));
  let mut bindings = TypeBindings::new();

  assert!(type_var.compatible_with_bindings(&type_var, &mut bindings));
  assert!(type_var.compatible_with_bindings(&type_var, &mut bindings));
  assert!(bindings.is_empty(), "an identical type variable needs no self-binding");
}

#[test]
fn call_type_proof_isolates_callee_variables_and_keeps_callers_rigid() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let optional_t = Arc::new(CalcitTypeAnnotation::Nullable(t.clone()));
  let actual = Arc::new(CalcitTypeAnnotation::List(optional_t.clone()));
  let expected = Arc::new(CalcitTypeAnnotation::List(t.clone()));
  let names = [Arc::from("T")];
  let mut proof = CallTypeProof::new(&names, &[expected.clone(), t.clone()], std::slice::from_ref(&actual));
  assert!(proof.prove(&actual, &expected).is_proven());
  assert_eq!(proof.result(&t), Some(optional_t.clone()));
  assert!(!proof.result(&t).unwrap().to_brief_string().contains("#call-type"));
  let conflicting = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String));
  assert!(!proof.prove(&conflicting, &expected).is_proven());
  assert_eq!(proof.result(&t), Some(optional_t));

  let mut rigid = CallTypeProof::new(&names, std::slice::from_ref(&t), std::slice::from_ref(&t));
  assert!(rigid.prove(&t, &t).is_proven());
  assert!(!rigid.prove(&CalcitTypeAnnotation::Number, &t).is_proven());
  assert_eq!(rigid.result(&t), Some(t.clone()));

  let mut independent = CallTypeProof::new(&names, std::slice::from_ref(&t), &[Arc::new(CalcitTypeAnnotation::String)]);
  assert!(independent.prove(&CalcitTypeAnnotation::String, &t).is_proven());
  assert_eq!(independent.result(&t), Some(Arc::new(CalcitTypeAnnotation::String)));
  assert!(!independent.prove(&CalcitTypeAnnotation::Number, &t).is_proven());

  let closed = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let open = Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
  let mut boundary = CallTypeProof::new(&[], std::slice::from_ref(&closed), std::slice::from_ref(&open));
  assert!(!boundary.prove(&open, &closed).is_proven());
  assert!(
    !CalcitTypeAnnotation::Nullable(t.clone())
      .prove_with_bindings(&t, &mut TypeBindings::new())
      .is_proven()
  );
  let mut captured = CallTypeProof::new(&[], std::slice::from_ref(&t), std::slice::from_ref(&t));
  assert!(captured.prove(&t, &t).is_proven());
  assert!(!captured.prove(&CalcitTypeAnnotation::String, &t).is_proven());
  assert!(!captured.prove(&CalcitTypeAnnotation::Dynamic, &t).is_proven());
  assert_eq!(captured.result_or_open(&t), t);
}

#[test]
fn call_type_proof_keeps_proven_return_shape_when_payload_is_open() {
  let key = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K")));
  let value = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V")));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let returned_map = CalcitTypeAnnotation::Map(key.clone(), value);
  let mut proof = CallTypeProof::new(
    &[Arc::from("K"), Arc::from("V")],
    std::slice::from_ref(&key),
    std::slice::from_ref(&number),
  );

  assert!(proof.prove(&number, &key).is_proven());
  assert_eq!(
    proof.result(&returned_map),
    None,
    "the unresolved payload must remain distinguishable"
  );
  assert_eq!(
    proof.result_or_open(&returned_map),
    Arc::new(CalcitTypeAnnotation::Map(number, DYNAMIC_TYPE.clone())),
    "opening an unproved payload must retain the Map and its proven key type"
  );
}

#[test]
fn inferred_never_keeps_generic_bindings_and_ref_invariance_sound() {
  let variable = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&variable), &[]);
  assert!(proof.prove(&CalcitTypeAnnotation::Never, &variable).is_proven());
  assert_eq!(
    proof.result(&variable),
    Some(NEVER_TYPE.clone()),
    "absence is retained until live argument evidence arrives"
  );
  assert!(proof.prove(&number, &variable).is_proven());
  assert_eq!(proof.result(&variable), Some(number.clone()));
  let mut caller = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&variable), std::slice::from_ref(&variable));
  assert!(caller.prove(&CalcitTypeAnnotation::Never, &variable).is_proven());
  assert!(caller.prove(&variable, &variable).is_proven());
  assert_eq!(caller.result(&variable), Some(variable.clone()));
  assert!(!caller.prove(&number, &variable).is_proven());
  assert!(CalcitTypeAnnotation::Never.is_proven_for(&number));
  assert!(!number.is_proven_for(&CalcitTypeAnnotation::Never));
  assert!(!DYNAMIC_TYPE.is_proven_for(&number));
  let empty_ref = CalcitTypeAnnotation::Ref(NEVER_TYPE.clone(), FnOpenReasonNote(None));
  let live_ref = CalcitTypeAnnotation::Ref(number, FnOpenReasonNote(None));
  assert!(!empty_ref.is_proven_for(&live_ref));
  assert!(!live_ref.is_proven_for(&empty_ref));
  let mut ref_proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&variable), &[]);
  assert!(ref_proof.prove(&empty_ref, &variable).is_proven());
  assert!(!ref_proof.prove(&live_ref, &variable).is_proven());
  assert_eq!(ref_proof.result(&variable), Some(Arc::new(empty_ref)));
  assert_eq!(
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&CalcitTypeAnnotation::Never.to_type_edn()).as_ref(),
    &CalcitTypeAnnotation::Never,
  );
  assert!(!value_matches_type_annotation(&Calcit::Number(1.0), &CalcitTypeAnnotation::Never));
}

#[test]
fn call_type_proof_does_not_keep_concrete_precision_after_dynamic_transport() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let trait_value = Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(CalcitTrait::new_reference(
    "tests/StoredTrait",
  ))));
  let mut stored = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), std::slice::from_ref(&trait_value));
  stored.prepare_inputs([(trait_value.as_ref(), t.as_ref())]);
  assert!(stored.prove(&trait_value, &t).is_proven());
  assert_eq!(stored.result(&t), Some(trait_value));
  for actual in [[number.clone(), DYNAMIC_TYPE.clone()], [DYNAMIC_TYPE.clone(), number.clone()]] {
    let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), &actual);
    for argument in &actual {
      assert!(proof.prove(argument, &t).is_proven());
    }
    assert_eq!(proof.result(&t), Some(DYNAMIC_TYPE.clone()));
    let mut concrete = CallTypeProof::new(&[], std::slice::from_ref(&number), &actual);
    assert!(!concrete.prove(&CalcitTypeAnnotation::Dynamic, &number).is_proven());
  }

  let key = Arc::new(CalcitTypeAnnotation::Tag);
  let expected = Arc::new(CalcitTypeAnnotation::Map(key.clone(), t.clone()));
  let narrow = Arc::new(CalcitTypeAnnotation::Map(key.clone(), number.clone()));
  let open = Arc::new(CalcitTypeAnnotation::Map(key.clone(), DYNAMIC_TYPE.clone()));
  let text = Arc::new(CalcitTypeAnnotation::Map(key, Arc::new(CalcitTypeAnnotation::String)));
  for actual in [
    vec![narrow.clone(), open.clone()],
    vec![open.clone(), narrow.clone()],
    vec![narrow.clone(), text.clone(), open.clone()],
    vec![open.clone(), text.clone(), narrow.clone()],
  ] {
    let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&expected), &actual);
    proof.prepare_inputs(actual.iter().map(|actual| (actual.as_ref(), expected.as_ref())));
    for argument in &actual {
      assert!(proof.prove(argument, &expected).is_proven());
    }
    assert_eq!(proof.result(&expected), Some(open.clone()));
  }
  for actual in [[narrow.clone(), text.clone()], [text, narrow]] {
    let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&expected), &actual);
    proof.prepare_inputs(actual.iter().map(|actual| (actual.as_ref(), expected.as_ref())));
    assert!(actual.iter().any(|actual| !proof.prove(actual, &expected).is_proven()));
    assert!(
      proof.result(&expected).is_none(),
      "conflicting closed inputs cannot expose a narrow result"
    );
  }

  let caller = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Caller")));
  for actual in [[caller.clone(), number.clone()], [number.clone(), caller]] {
    let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), &actual);
    proof.prepare_inputs(actual.iter().map(|actual| (actual.as_ref(), t.as_ref())));
    assert!(actual.iter().any(|actual| !proof.prove(actual, &t).is_proven()));
    assert!(proof.result(&t).is_none());
  }
  let invariant = Arc::new(CalcitTypeAnnotation::Ref(t.clone(), FnOpenReasonNote(None)));
  let actual = [
    Arc::new(CalcitTypeAnnotation::Ref(number.clone(), FnOpenReasonNote(None))),
    Arc::new(CalcitTypeAnnotation::Ref(DYNAMIC_TYPE.clone(), FnOpenReasonNote(None))),
  ];
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&invariant), &actual);
  proof.prepare_inputs(actual.iter().map(|actual| (actual.as_ref(), invariant.as_ref())));
  assert!(actual.iter().any(|actual| !proof.prove(actual, &invariant).is_proven()));

  let callback = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![t.clone()], number.clone()));
  let narrow_callback = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], number.clone()));
  let mut proof = CallTypeProof::new(
    &[Arc::from("T")],
    &[callback.clone(), t.clone()],
    &[narrow_callback.clone(), DYNAMIC_TYPE.clone()],
  );
  proof.prepare_inputs([(narrow_callback.as_ref(), callback.as_ref()), (DYNAMIC_TYPE.as_ref(), t.as_ref())]);
  assert!(
    !proof.prove(&narrow_callback, &callback).is_proven(),
    "callback inputs remain contravariant"
  );

  let pair = Arc::new(CalcitTypeAnnotation::Map(t.clone(), Arc::new(CalcitTypeAnnotation::String)));
  let actual = Arc::new(CalcitTypeAnnotation::Map(number.clone(), DYNAMIC_TYPE.clone()));
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&pair), std::slice::from_ref(&actual));
  proof.prepare_inputs([(actual.as_ref(), pair.as_ref())]);
  assert!(!proof.prove(&actual, &pair).is_proven());
  assert_eq!(
    proof.result(&t),
    Some(number),
    "an independent payload survives an unrelated open boundary"
  );
}

#[test]
fn polymorphic_rest_callback_does_not_capture_a_call_variable() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut signature = match CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Bool)) {
    CalcitTypeAnnotation::Fn(signature) => signature.as_ref().clone(),
    _ => unreachable!(),
  };
  signature.rest_type = Some(t.clone());
  let expected = CalcitTypeAnnotation::Fn(Arc::new(signature.clone()));
  signature.generics = Arc::new(vec![Arc::from("T")]);
  let actual = CalcitTypeAnnotation::Fn(Arc::new(signature));
  let mut proof = CallTypeProof::new(&[Arc::from("T")], &[Arc::new(expected.clone())], &[Arc::new(actual.clone())]);
  assert!(proof.prove(&actual, &expected).is_proven());
  assert!(
    proof.result(&t).is_none(),
    "a universally callable callback does not provide a concrete rest payload"
  );
}

#[test]
fn polymorphic_callback_does_not_drop_trait_requirements() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut signature = match CalcitTypeAnnotation::from_function_parts(vec![t], Arc::new(CalcitTypeAnnotation::Bool)) {
    CalcitTypeAnnotation::Fn(signature) => signature.as_ref().clone(),
    _ => unreachable!(),
  };
  signature.generics = Arc::new(vec![Arc::from("T")]);
  signature.where_bounds = Arc::new(vec![CalcitGenericBound {
    name: Arc::from("T"),
    traits: Arc::new(vec![Arc::new(CalcitTrait::new_reference("tests.callback/Readable"))]),
  }]);
  let actual = CalcitTypeAnnotation::Fn(Arc::new(signature));
  let expected = CalcitTypeAnnotation::from_function_parts(vec![DYNAMIC_TYPE.clone()], Arc::new(CalcitTypeAnnotation::Bool));
  let mut proof = CallTypeProof::new(&[], &[Arc::new(expected.clone())], &[Arc::new(actual.clone())]);
  assert!(!proof.prove(&actual, &expected).is_proven());
}

#[test]
fn polymorphic_callback_has_invocation_local_variables() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut signature = match CalcitTypeAnnotation::from_function_parts(vec![t.clone()], Arc::new(CalcitTypeAnnotation::Bool)) {
    CalcitTypeAnnotation::Fn(signature) => signature.as_ref().clone(),
    _ => unreachable!(),
  };
  signature.generics = Arc::new(vec![Arc::from("T")]);
  let polymorphic = CalcitTypeAnnotation::Fn(Arc::new(signature));
  for input in [DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::Number), t.clone()] {
    let expected = CalcitTypeAnnotation::from_function_parts(vec![input], Arc::new(CalcitTypeAnnotation::Bool));
    let mut proof = CallTypeProof::new(&[], &[Arc::new(expected.clone())], &[Arc::new(polymorphic.clone())]);
    assert!(proof.prove(&polymorphic, &expected).is_proven());
  }
  let wrong_output = CalcitTypeAnnotation::from_function_parts(vec![t], Arc::new(CalcitTypeAnnotation::String));
  let mut proof = CallTypeProof::new(&[], &[Arc::new(wrong_output.clone())], &[Arc::new(polymorphic.clone())]);
  assert!(proof.prove(&polymorphic, &wrong_output).is_mismatch());
  let CalcitTypeAnnotation::Fn(signature) = polymorphic else {
    unreachable!()
  };
  assert_eq!(signature.generics.as_slice(), &[Arc::<str>::from("T")]);
}

#[test]
fn callback_input_instantiation_keeps_output_proof_and_caller_rigidity() {
  let u = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let strings = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
  let numbers = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let expected = CalcitTypeAnnotation::from_function_parts(vec![u.clone()], u.clone());
  let valid = CalcitTypeAnnotation::from_function_parts(vec![strings.clone()], strings.clone());
  let invalid = CalcitTypeAnnotation::from_function_parts(vec![strings.clone()], numbers);
  let mut proof = CallTypeProof::new(&[Arc::from("U")], &[Arc::new(expected.clone())], &[Arc::new(valid.clone())]);
  assert!(proof.prove(&invalid, &expected).is_mismatch());
  assert!(proof.result(&u).is_none(), "a failed callback must not commit its input bindings");
  assert!(proof.prove(&valid, &expected).is_proven());
  assert_eq!(proof.result(&u), Some(strings));
  let mut rigid = CallTypeProof::new(&[], &[Arc::new(expected.clone())], &[Arc::new(valid.clone())]);
  assert!(
    !rigid.prove(&valid, &expected).is_proven(),
    "a captured U is not a callee inference variable"
  );
}

#[test]
fn call_type_proof_resolves_invariant_evidence_without_rebinding_the_caller() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let reference = Arc::new(CalcitTypeAnnotation::Ref(t.clone(), FnOpenReasonNote(None)));
  let mut proof = CallTypeProof::new(
    &[Arc::from("T")],
    std::slice::from_ref(&reference),
    std::slice::from_ref(&reference),
  );
  assert!(proof.prove(&reference, &reference).is_proven());
  assert_eq!(proof.result(&t), Some(t));
  let concrete = CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Number), FnOpenReasonNote(None));
  assert!(!proof.prove(&concrete, &reference).is_proven());

  let a = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")));
  let b = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B")));
  let mut cyclic = TypeBindings::from([(Arc::from("A"), b), (Arc::from("B"), a.clone())]);
  assert!(matches!(
    a.prove_available_bindings(&CalcitTypeAnnotation::Number, &mut cyclic),
    TypeProof::NeedsBoundary(TypeBoundaryReason::RecursiveTypeVariable)
  ));
}

#[test]
fn call_type_proof_deferred_inputs_respect_primary_evidence_conflicts_and_non_reflexive_producers() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let num = Arc::new(CalcitTypeAnnotation::Number);
  let text = Arc::new(CalcitTypeAnnotation::String);
  let trait_type = Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(CalcitTrait::new_reference(
    "calcit.core/Countable",
  ))));

  // 1. Binds a variable that received no primary constraints.
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), std::slice::from_ref(&num));
  proof.prepare_inputs(std::iter::empty());
  proof.prepare_deferred_inputs([(&*num, &*t)]);
  assert_eq!(proof.result(&t), Some(num.clone()));

  // 2. Does not override an already-bound variable.
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), std::slice::from_ref(&num));
  proof.prepare_inputs([(&*num, &*t)]);
  proof.prepare_deferred_inputs([(&*text, &*t)]);
  assert_eq!(proof.result(&t), Some(num.clone()));

  // 3. Does not override a conflicted variable in `unresolved_inputs`.
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), &[num.clone(), text.clone()]);
  proof.prepare_inputs([(&*num, &*t), (&*text, &*t)]);
  proof.prepare_deferred_inputs([(&*num, &*t)]);
  assert!(proof.result(&t).is_none());

  // 4. Does not override a variable seen as a single non-reflexive primary producer.
  let unresolved_slot = Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("tests/missing-slot")));
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), &[unresolved_slot.clone(), num.clone()]);
  proof.prepare_inputs([(&*unresolved_slot, &*t)]);
  assert!(
    proof.result(&t).is_none(),
    "single non-reflexive producer must be deferred from prepare_inputs"
  );
  proof.prepare_deferred_inputs([(&*num, &*t)]);
  assert!(
    proof.result(&t).is_none(),
    "primary non-reflexive producer must block deferred overwrite"
  );
  assert!(proof.prove(&unresolved_slot, &t).is_proven());
  assert_eq!(proof.result(&t), Some(unresolved_slot));

  // 5. Existing reflexive trait values remain bound by primary evidence and are not overwritten.
  let mut proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&t), &[trait_type.clone(), num.clone()]);
  proof.prepare_inputs([(&*trait_type, &*t)]);
  proof.prepare_deferred_inputs([(&*num, &*t)]);
  assert_eq!(proof.result(&t), Some(trait_type));
}

#[test]
fn call_type_proof_reconciles_distinct_definition_values_to_closed_meta_type() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let left_struct = Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(CalcitStructDef::from_fields(
    EdnTag::new("LeftRecord"),
    vec![EdnTag::new("x")],
  ))));
  let right_struct = Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(CalcitStructDef::from_fields(
    EdnTag::new("RightRecord"),
    vec![EdnTag::new("y")],
  ))));
  let make_enum = |name: &str, variant: &str| {
    let struct_ref = Arc::new(CalcitStructDef::from_fields(EdnTag::new(name), vec![EdnTag::new(variant)]));
    let values = vec![Calcit::from(CalcitList::default())];
    Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(
      CalcitEnumDef::from_struct(CalcitStructValue::from_values(struct_ref, values)).expect("enum def"),
    )))
  };
  let left_enum = make_enum("LeftEnum", "a");
  let right_enum = make_enum("RightEnum", "b");

  assert_eq!(left_struct.describe(), "struct-def LeftRecord");
  assert_eq!(left_enum.describe(), "enum-def LeftEnum");

  let mut struct_proof = CallTypeProof::new(
    &[Arc::from("T")],
    &[t.clone(), t.clone()],
    &[left_struct.clone(), right_struct.clone()],
  );
  struct_proof.prepare_inputs([(&*left_struct, &*t), (&*right_struct, &*t)]);
  let resolved_struct = struct_proof.result(&t).expect("distinct struct defs reconcile to StructDef");
  assert!(matches!(
    resolved_struct.as_ref(),
    CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::StructDef)
  ));
  assert!(resolved_struct.satisfies_trait_bound(&CalcitTrait::new_reference("calcit.core/Eq")));

  let mut enum_proof = CallTypeProof::new(&[Arc::from("T")], &[t.clone(), t.clone()], &[left_enum.clone(), right_enum.clone()]);
  enum_proof.prepare_inputs([(&*left_enum, &*t), (&*right_enum, &*t)]);
  let resolved_enum = enum_proof.result(&t).expect("distinct enum defs reconcile to EnumDef");
  assert!(matches!(
    resolved_enum.as_ref(),
    CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::EnumDef)
  ));
  assert!(resolved_enum.satisfies_trait_bound(&CalcitTrait::new_reference("calcit.core/Eq")));

  let mut mixed_proof = CallTypeProof::new(
    &[Arc::from("T")],
    &[t.clone(), t.clone()],
    &[left_struct.clone(), left_enum.clone()],
  );
  mixed_proof.prepare_inputs([(&*left_struct, &*t), (&*left_enum, &*t)]);
  assert!(mixed_proof.result(&t).is_none());

  let never = Arc::new(CalcitTypeAnnotation::Never);
  let mut never_and_struct_proof = CallTypeProof::new(
    &[Arc::from("T")],
    &[t.clone(), t.clone(), t.clone()],
    &[never.clone(), left_struct.clone(), right_struct.clone()],
  );
  never_and_struct_proof.prepare_inputs([(&*never, &*t), (&*left_struct, &*t), (&*right_struct, &*t)]);
  assert!(matches!(
    never_and_struct_proof.result(&t).as_deref(),
    Some(CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::StructDef))
  ));
}

#[test]
fn nested_type_vars_do_not_create_recursive_occurs_bindings() {
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let optional_type_var = CalcitTypeAnnotation::Nullable(type_var);
  let expected_type_var = CalcitTypeAnnotation::TypeVar(Arc::from("T"));
  let mut bindings = TypeBindings::new();

  assert!(optional_type_var.compatible_with_bindings(&expected_type_var, &mut bindings));
  assert!(bindings.is_empty(), "T must not be bound to Optional<T>");

  assert!(CalcitTypeAnnotation::Tag.compatible_with_bindings(&expected_type_var, &mut bindings));
  assert_eq!(bindings.get("T").map(AsRef::as_ref), Some(&CalcitTypeAnnotation::Tag));

  let reverse_type_var = CalcitTypeAnnotation::TypeVar(Arc::from("T"));
  let reverse_optional = CalcitTypeAnnotation::Nullable(Arc::new(reverse_type_var.clone()));
  let mut reverse_bindings = TypeBindings::new();
  assert!(reverse_type_var.compatible_with_bindings(&reverse_optional, &mut reverse_bindings));
  assert!(
    reverse_bindings.is_empty(),
    "T must not be bound to Optional<T> in the reverse direction"
  );
  assert!(reverse_type_var.compatible_with_bindings(&CalcitTypeAnnotation::String, &mut reverse_bindings));
  assert_eq!(reverse_bindings.get("T").map(AsRef::as_ref), Some(&CalcitTypeAnnotation::String));
}

fn nested_list_type(depth: usize, leaf: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  (0..depth).fold(leaf, |inner, _| Arc::new(CalcitTypeAnnotation::List(inner)))
}

#[test]
fn deep_type_analysis_uses_bounded_iterative_paths() {
  let depth = 2_048;
  let actual = nested_list_type(depth, Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))));
  let expected = nested_list_type(depth, Arc::new(CalcitTypeAnnotation::String));
  let mut bindings = TypeBindings::new();
  bindings.insert(Arc::from("T"), Arc::new(CalcitTypeAnnotation::String));

  let started = std::time::Instant::now();
  assert!(actual.contains_type_var());
  let substituted = actual.substitute_type_vars(&bindings);
  assert!(!substituted.contains_type_var());
  assert!(substituted.is_compatible_with(&expected));
  let diagnostic = substituted.describe();
  let elapsed = started.elapsed();

  assert!(diagnostic.contains('…'), "deep diagnostics must preserve a truncation marker");
  assert!(
    diagnostic.len() < 512,
    "deep diagnostics must stay bounded, got {} bytes",
    diagnostic.len()
  );
  eprintln!(
    "type-analysis depth={depth} visits={} elapsed_us={}",
    depth + 1,
    elapsed.as_micros()
  );
}

#[test]
fn deep_map_option_and_nominal_relations_remain_precise() {
  for depth in [32usize, 256, 2_048] {
    let map_actual = (0..depth).fold(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))), |value, _| {
      Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::String), value))
    });
    let map_expected = (0..depth).fold(Arc::new(CalcitTypeAnnotation::Number), |value, _| {
      Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::String), value))
    });
    let option_actual = (0..depth).fold(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))), |value, _| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![value]),
      ))
    });
    let option_expected = (0..depth).fold(Arc::new(CalcitTypeAnnotation::Number), |value, _| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![value]),
      ))
    });
    let nominal_actual = (0..depth).fold(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))), |value, _| {
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("tests/Node"), Arc::new(vec![value])))
    });
    let nominal_expected = (0..depth).fold(Arc::new(CalcitTypeAnnotation::Number), |value, _| {
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("tests/Node"), Arc::new(vec![value])))
    });

    for (actual, expected) in [
      (&map_actual, &map_expected),
      (&option_actual, &option_expected),
      (&nominal_actual, &nominal_expected),
    ] {
      let mut bindings = TypeBindings::new();
      assert!(actual.compatible_with_bindings(expected, &mut bindings));
      assert_eq!(bindings.get("T").map(Arc::as_ref), Some(&CalcitTypeAnnotation::Number));
    }
  }
}

#[test]
fn substituted_shared_subtypes_keep_arc_identity() {
  let shared = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests/Shared"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
  ));
  let root = CalcitTypeAnnotation::TypeRef(Arc::from("tests/Pair"), Arc::new(vec![shared.clone(), shared]));
  let bindings = TypeBindings::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::String))]);

  let substituted = root.substitute_type_vars(&bindings);
  let CalcitTypeAnnotation::TypeRef(_, args) = substituted.as_ref() else {
    panic!("expected substituted named pair");
  };
  assert!(Arc::ptr_eq(&args[0], &args[1]));
  assert!(!substituted.contains_type_var());
}

#[test]
fn relation_budget_rejects_oversized_shapes_without_dynamic_fallback() {
  let oversized = TYPE_RELATION_NODE_LIMIT + 1;
  let actual = CalcitTypeAnnotation::TypeRef(
    Arc::from("app/Wide"),
    Arc::new((0..oversized).map(|_| Arc::new(CalcitTypeAnnotation::String)).collect()),
  );
  let expected = CalcitTypeAnnotation::TypeRef(
    Arc::from("app/Wide"),
    Arc::new((0..oversized).map(|_| Arc::new(CalcitTypeAnnotation::String)).collect()),
  );

  assert!(!actual.is_compatible_with(&expected));
}

#[test]
fn recursive_type_slot_relation_is_rejected_and_scope_is_cleaned_up() {
  clear_type_slots();
  let left: Arc<str> = Arc::from("tests/Left");
  let right: Arc<str> = Arc::from("tests/Right");
  install_entry_type_slots(HashMap::from([
    (left.clone(), Arc::new(CalcitTypeAnnotation::TypeSlot(right.clone()))),
    (right, Arc::new(CalcitTypeAnnotation::TypeSlot(left.clone()))),
  ]));

  let recursive = CalcitTypeAnnotation::TypeSlot(left);
  assert!(!recursive.is_compatible_with(&CalcitTypeAnnotation::Number));
  assert_eq!(
    recursive.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::RecursiveTypeSlot)
  );

  for actual in [CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::Struct)] {
    for expected in [recursive.clone(), CalcitTypeAnnotation::Nullable(Arc::new(recursive.clone()))] {
      let mut bindings = TypeBindings::new();
      assert_eq!(
        actual.prove_with_bindings(&expected, &mut bindings),
        TypeProof::NeedsBoundary(TypeBoundaryReason::RecursiveTypeSlot)
      );
      assert!(bindings.is_empty(), "a cyclic boundary must not commit generic bindings");
    }
  }

  clear_type_slots();
  assert!(recursive.is_compatible_with(&CalcitTypeAnnotation::Number));
}

#[test]
fn generic_occurs_check_follows_existing_alias_bindings() {
  let generic_t = CalcitTypeAnnotation::TypeVar(Arc::from("T"));
  let generic_u = CalcitTypeAnnotation::TypeVar(Arc::from("U"));
  let optional_t = CalcitTypeAnnotation::Nullable(Arc::new(generic_t.clone()));
  let mut bindings = TypeBindings::new();

  assert!(generic_u.compatible_with_bindings(&generic_t, &mut bindings));
  assert_eq!(bindings.get("T").map(AsRef::as_ref), Some(&generic_u));

  assert!(optional_t.compatible_with_bindings(&generic_t, &mut bindings));
  assert!(
    !bindings.contains_key("U"),
    "U must not be bound to Optional<T> through the T -> U alias"
  );

  assert!(CalcitTypeAnnotation::Tag.compatible_with_bindings(&generic_t, &mut bindings));
  assert_eq!(bindings.get("U").map(AsRef::as_ref), Some(&CalcitTypeAnnotation::Tag));
}

#[test]
fn sibling_callbacks_share_generic_return_bindings() {
  let generic_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let generic_u = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let expected_none = CalcitTypeAnnotation::from_function_parts(vec![], generic_u.clone());
  let expected_some = CalcitTypeAnnotation::from_function_parts(vec![generic_t], generic_u);
  let actual_none = CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::String));
  let actual_some =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Number));
  let mut bindings = TypeBindings::new();

  assert!(actual_none.compatible_with_bindings(&expected_none, &mut bindings));
  assert!(
    !actual_some.compatible_with_bindings(&expected_some, &mut bindings),
    "a sibling callback must return the U bound by the first callback"
  );
}

#[test]
fn failed_callback_signature_does_not_leak_partial_generic_bindings() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let expected = CalcitTypeAnnotation::from_function_parts(vec![generic.clone(), generic], Arc::new(CalcitTypeAnnotation::Unit));
  let actual = CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)],
    Arc::new(CalcitTypeAnnotation::Unit),
  );
  let mut bindings = TypeBindings::new();

  assert!(!actual.compatible_with_bindings(&expected, &mut bindings));
  assert!(bindings.is_empty(), "a failed callback match must not constrain later arguments");
}

#[test]
fn collect_arg_type_hints_keeps_non_variadic() {
  let body_items = vec![Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::AssertType, Arc::from("tests")),
    symbol("a"),
    Calcit::Tag(EdnTag::from("number")),
  ])))];

  let params = vec![Arc::from("a")];
  let arg_types = CalcitTypeAnnotation::collect_arg_type_hints_from_body(&body_items, &params, &[]);

  assert!(matches!(arg_types[0].as_ref(), CalcitTypeAnnotation::Number));
}

#[test]
fn extracts_return_type_from_schema_first_hint() {
  let ns: Arc<str> = Arc::from("tests");
  let hint_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::HintFn, ns),
    Calcit::List(Arc::new(CalcitList::from(&[
      symbol("{}"),
      Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Tag(EdnTag::from("return")),
        Calcit::Tag(EdnTag::from("number")),
      ]))),
    ]))),
  ])));

  let detected = CalcitTypeAnnotation::extract_return_type_from_hint_form(&hint_form).expect("return type from schema");
  assert!(matches!(detected.as_ref(), CalcitTypeAnnotation::Number));
}

#[test]
fn async_fn_schema_roundtrips_and_changes_callback_contract() {
  let schema_form = Calcit::from(vec![
    symbol("{}"),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("args")), Calcit::from(vec![symbol("[]")])]),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("return")), symbol("String")]),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("async")), Calcit::Bool(true)]),
  ]);
  let hint = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), schema_form]);
  let annotation = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&hint).expect("async fn annotation");
  let CalcitTypeAnnotation::Fn(async_signature) = annotation.as_ref() else {
    panic!("expected fn annotation")
  };
  assert!(async_signature.is_async_invocation());

  let serialized = async_signature.to_schema_edn();
  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&serialized).expect("roundtrip async schema");
  assert!(parsed.is_async_invocation());

  let sync_signature = CalcitFnTypeAnnotation {
    features: Arc::new(HashSet::new()),
    ..async_signature.as_ref().clone()
  };
  assert!(!async_signature.compatible_signature_with_bindings(&sync_signature, &mut TypeBindings::new()));
  assert!(!sync_signature.compatible_signature_with_bindings(async_signature, &mut TypeBindings::new()));
  assert_ne!(
    CalcitTypeAnnotation::Fn(async_signature.clone()).cmp(&CalcitTypeAnnotation::Fn(Arc::new(sync_signature))),
    Ordering::Equal
  );
}

#[test]
fn async_only_schema_is_valid_but_target_hint_does_not_mark_definition() {
  let async_schema = Calcit::from(vec![
    symbol("{}"),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("async")), Calcit::Bool(true)]),
  ]);
  let definition_hint = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), async_schema.clone()]);

  let annotation = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&definition_hint).expect("async-only fn schema");
  assert!(matches!(annotation.as_ref(), CalcitTypeAnnotation::Fn(signature) if signature.is_async_invocation()));
  assert!(CalcitTypeAnnotation::hint_form_marks_async(&definition_hint));

  let anonymous = Calcit::from(vec![
    symbol("fn"),
    Calcit::from(vec![]),
    definition_hint.clone(),
    Calcit::Number(7.0),
  ]);
  assert!(CalcitTypeAnnotation::function_form_marks_async(&anonymous));
  let named = Calcit::from(vec![
    symbol("defn"),
    symbol("sample"),
    Calcit::from(vec![]),
    definition_hint,
    Calcit::Number(7.0),
  ]);
  assert!(CalcitTypeAnnotation::function_form_marks_async(&named));
  let surrounding = Calcit::from(vec![symbol("fn"), Calcit::from(vec![]), anonymous]);
  assert!(!CalcitTypeAnnotation::function_form_marks_async(&surrounding));

  let target_hint = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")),
    symbol("target"),
    async_schema,
  ]);
  assert!(!CalcitTypeAnnotation::hint_form_marks_async(&target_hint));
}

#[test]
fn reserved_async_feature_cannot_override_explicit_false() {
  let reserved = EdnTag::from(ASYNC_INVOCATION_FEATURE);
  let source_schema = Calcit::from(vec![
    symbol("{}"),
    Calcit::from(vec![
      Calcit::Tag(EdnTag::from("features")),
      Calcit::Set([Calcit::Tag(reserved.clone())].into_iter().collect()),
    ]),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("async")), Calcit::Bool(false)]),
  ]);
  let source_hint = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests")), source_schema]);
  let source = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&source_hint).expect("source fn schema");
  let CalcitTypeAnnotation::Fn(source) = source.as_ref() else {
    panic!("expected source fn annotation")
  };
  assert!(!source.is_async_invocation());
  assert!(!source.features.contains(&reserved));

  let literal_features = Calcit::from(vec![
    symbol("#{}"),
    Calcit::Tag(EdnTag::from("js-ffi")),
    Calcit::Tag(reserved.clone()),
  ]);
  let parsed_features = CalcitTypeAnnotation::parse_fn_features_from_form(Some(&literal_features));
  assert!(parsed_features.contains(&EdnTag::from("js-ffi")));
  assert!(!parsed_features.contains(&reserved));

  let mut features = EdnSetView::default();
  features.insert(Edn::Tag(reserved.clone()));
  let edn_schema = Edn::Map(EdnMapView::from(HashMap::from([
    (Edn::tag("features"), Edn::Set(features)),
    (Edn::tag("async"), Edn::Bool(false)),
  ])));
  let edn = CalcitTypeAnnotation::parse_fn_schema_from_edn(&edn_schema).expect("EDN fn schema");
  assert!(!edn.is_async_invocation());
  assert!(!edn.features.contains(&reserved));
}

#[test]
fn nested_callable_schema_preserves_async_and_feature_metadata() {
  let mut features = EdnSetView::default();
  features.insert(Edn::tag("js-ffi"));
  let nested = Edn::enum_value(
    "Fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(vec![Edn::Symbol("Number".into())].into())),
      (Edn::tag("return"), Edn::Symbol("Number".into())),
      (Edn::tag("async"), Edn::Bool(true)),
      (Edn::tag("features"), Edn::Set(features)),
    ])))],
  );
  let annotation = CalcitTypeAnnotation::parse_type_annotation_from_edn(&nested);
  let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref() else {
    panic!("expected nested Fn")
  };
  assert!(signature.is_async_invocation());
  assert!(signature.features.contains(&EdnTag::from("js-ffi")));
  assert_eq!(annotation.to_type_edn(), nested);
}

#[test]
fn extracts_generics_from_schema_first_hint() {
  let ns: Arc<str> = Arc::from("tests");
  let hint_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::HintFn, ns),
    Calcit::List(Arc::new(CalcitList::from(&[
      symbol("{}"),
      Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Tag(EdnTag::from("generics")),
        Calcit::List(Arc::new(CalcitList::from(&[symbol("T"), symbol("U")]))),
      ]))),
    ]))),
  ])));

  let vars = CalcitTypeAnnotation::extract_generics_from_hint_form(&hint_form).expect("generics from schema");
  assert_eq!(vars, vec![Arc::from("T"), Arc::from("U")]);
}

#[test]
fn scoped_parser_distinguishes_type_var_and_named_ref() {
  let generics = vec![Arc::from("T")];

  let generic = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&symbol("T"), generics.as_slice());
  assert!(matches!(generic.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"));

  let quoted_result = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
    symbol("Result"),
  ])));
  let named = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&quoted_result, generics.as_slice());
  assert!(matches!(named.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Result" && args.is_empty()));
}

#[test]
fn lexical_hint_keeps_captured_variables_out_of_its_owned_generics() {
  let hint = Calcit::from(vec![
    symbol("fn-type"),
    Calcit::from(vec![
      symbol("{}"),
      Calcit::from(vec![
        Calcit::Tag(EdnTag::from("args")),
        Calcit::from(vec![symbol("[]"), symbol("T")]),
      ]),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("return")), symbol("U")]),
    ]),
  ]);
  let scope = vec![Arc::from("T"), Arc::from("U")];
  let scoped = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(&hint, &scope).unwrap();
  let CalcitTypeAnnotation::Fn(signature) = scoped.as_ref() else {
    panic!("expected function annotation")
  };
  assert!(signature.generics.is_empty());
  assert!(matches!(signature.arg_types[0].as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"));
  assert!(matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "U"));
  assert_eq!(free_type_variable_names(std::slice::from_ref(&scoped)), scope);
  let mut owned = signature.as_ref().clone();
  owned.generics = Arc::new(vec![Arc::from("T")]);
  assert_eq!(
    free_type_variable_names(&[Arc::new(CalcitTypeAnnotation::Fn(Arc::new(owned)))]),
    vec![Arc::from("U")]
  );
  let unscoped = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(&hint).unwrap();
  let CalcitTypeAnnotation::Fn(signature) = unscoped.as_ref() else {
    panic!("expected function annotation")
  };
  assert!(matches!(signature.arg_types[0].as_ref(), CalcitTypeAnnotation::TypeRef(name, _) if name.as_ref() == "T"));
}

#[test]
fn scoped_parser_keeps_named_type_applications() {
  let generics = vec![Arc::from("T"), Arc::from("E")];
  let applied_named_items = vec![
    symbol("::"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      symbol("Result"),
    ]))),
    symbol("T"),
    symbol("E"),
  ];
  let applied_named = Calcit::List(Arc::new(CalcitList::from(applied_named_items.as_slice())));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&applied_named, generics.as_slice());
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "Result" && args.len() == 2));
  let CalcitTypeAnnotation::TypeRef(_, args) = parsed.as_ref() else {
    panic!("expected named type application, got {parsed:?}");
  };
  assert!(matches!(args.first().map(|t| t.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"));
  assert!(matches!(args.get(1).map(|t| t.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "E"));
}

#[test]
fn unscoped_parser_keeps_applied_quoted_name_as_type_ref() {
  let applied = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      symbol("Box"),
    ]))),
    Calcit::Tag(EdnTag::from("number")),
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&applied);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::TypeRef(name, args)
      if name.as_ref() == "Box"
        && matches!(args.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Number))));
}

#[test]
fn zero_argument_nil_applications_keep_nil_type() {
  let list_form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      symbol("Nil"),
    ]))),
  ])));
  let enum_form = CalcitTypeAnnotation::edn_type_to_calcit(&Edn::enum_value("Nil", vec![]));

  assert!(matches!(
    CalcitTypeAnnotation::parse_type_annotation_form(&list_form).as_ref(),
    CalcitTypeAnnotation::Nil
  ));
  assert!(matches!(
    CalcitTypeAnnotation::parse_type_annotation_form(&enum_form).as_ref(),
    CalcitTypeAnnotation::Nil
  ));
}

#[test]
fn zero_argument_numeric_applications_keep_refinement_type() {
  let list_form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      symbol("Int8"),
    ]))),
  ])));
  let enum_form = CalcitTypeAnnotation::edn_type_to_calcit(&Edn::enum_value("Int8", vec![]));

  for form in [&list_form, &enum_form] {
    assert!(matches!(
      CalcitTypeAnnotation::parse_type_annotation_form(form).as_ref(),
      CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int8)
    ));
  }
}

#[test]
fn unscoped_parser_keeps_applied_qualified_name_as_type_ref() {
  let applied = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    symbol("'app.schema/Box"),
    symbol("'String"),
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&applied);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::TypeRef(name, args)
      if name.as_ref() == "app.schema/Box"
        && matches!(args.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "String"))));
}

#[test]
fn parses_hashmap_fn_type_syntax() {
  let type_var_t = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
    symbol("T"),
  ])));
  let payload_items = vec![
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Tag(EdnTag::from("generics")),
      Calcit::List(Arc::new(CalcitList::from(&[symbol("[]"), symbol("T")]))),
    ]))),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Tag(EdnTag::from("args")),
      Calcit::List(Arc::new(CalcitList::from(&[symbol("[]"), type_var_t.to_owned()]))),
    ]))),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::Tag(EdnTag::from("return")), type_var_t]))),
  ];
  let payload = Calcit::List(Arc::new(CalcitList::from(payload_items.as_slice())));
  let form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::Tag(EdnTag::from("fn")),
    payload,
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&form);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::Fn(fn_annot) if fn_annot.generics.as_ref() == &[Arc::from("T")]));
  let CalcitTypeAnnotation::Fn(fn_annot) = parsed.as_ref() else {
    panic!("expected fn annotation, got {parsed:?}");
  };
  assert!(matches!(fn_annot.arg_types.first().map(|t| t.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"));
  assert!(matches!(fn_annot.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"));
}

#[test]
fn fn_annotation_serializes_to_hashmap_payload() {
  let annotation = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));

  let edn = annotation.to_type_edn();
  let Edn::Enum(view) = &edn else {
    panic!("fn annotation should serialize as tuple, got {edn:?}");
  };
  assert_eq!(view.variant.as_ref(), "Fn");
  let Some(Edn::Map(map)) = view.extra.first() else {
    panic!("fn payload should be schema map: {edn:?}");
  };
  assert!(
    map.tag_get("kind").is_none(),
    "nested fn payload should omit default :kind :fn: {edn:?}"
  );
}

#[test]
fn legacy_positional_fn_syntax_falls_back_to_dynamic_fn() {
  let type_var_a = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
    symbol("A"),
  ])));
  let type_var_b = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
    symbol("B"),
  ])));
  let form = Calcit::List(Arc::new(CalcitList::from(
    vec![
      symbol("::"),
      Calcit::Tag(EdnTag::from("fn")),
      Calcit::List(Arc::new(CalcitList::from(vec![symbol("[]"), type_var_a].as_slice()))),
      type_var_b,
    ]
    .as_slice(),
  )));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&form);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::DynFn));
}

#[test]
fn malformed_nested_fn_schema_falls_back_to_dynfn_on_return_only_payload() {
  let payload = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::Nil, Calcit::Tag(EdnTag::from("bool"))]))),
  ])));
  let form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::Tag(EdnTag::from("fn")),
    payload,
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&form);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::DynFn));
}

#[test]
fn malformed_nested_fn_schema_falls_back_to_dynfn_on_args_only_payload() {
  let payload = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Nil,
      Calcit::List(Arc::new(CalcitList::from(&[symbol("[]"), Calcit::Tag(EdnTag::from("number"))]))),
    ]))),
  ])));
  let form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::Tag(EdnTag::from("fn")),
    payload,
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&form);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::DynFn));
}

#[test]
fn malformed_empty_nested_fn_schema_becomes_dynfn() {
  let payload = Calcit::List(Arc::new(CalcitList::from(vec![symbol("{}")].as_slice())));
  let form = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::Tag(EdnTag::from("fn")),
    payload,
  ])));

  let parsed = CalcitTypeAnnotation::parse_type_annotation_form(&form);
  assert!(matches!(parsed.as_ref(), CalcitTypeAnnotation::DynFn));
}

#[test]
fn nested_macro_fn_annotation_keeps_kind() {
  let annotation = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Bool),
    fn_kind: SchemaKind::Macro,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));

  let edn = annotation.to_type_edn();
  let Edn::Enum(view) = &edn else {
    panic!("fn annotation should serialize as tuple, got {edn:?}");
  };
  let Some(Edn::Map(map)) = view.extra.first() else {
    panic!("fn payload should be schema map: {edn:?}");
  };
  assert!(matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "macro"));
  assert!(matches!(map.tag_get("return"), Some(Edn::Symbol(name)) if name.as_ref() == "Bool"));
}

#[test]
fn parse_fn_schema_keeps_explicit_dynamic_schema() {
  let schema = Edn::Map(EdnMapView::from(HashMap::from([
    (Edn::tag("kind"), Edn::tag("fn")),
    (Edn::tag("args"), Edn::List(EdnListView(vec![]))),
    (Edn::tag("return"), Edn::tag("dynamic")),
  ])));

  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).expect("explicit fn schema should be preserved");
  assert_eq!(parsed.fn_kind, SchemaKind::Fn);
  assert!(parsed.arg_types.is_empty());
  assert!(matches!(parsed.return_type.as_ref(), CalcitTypeAnnotation::Dynamic));
}

#[test]
fn parse_wrapped_top_level_fn_schema_from_edn() {
  let schema = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::tag("number")]))),
      (Edn::tag("return"), Edn::tag("string")),
    ])))],
  );

  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).expect("wrapped schema should parse");
  assert!(matches!(parsed.arg_types.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Number)));
  assert!(matches!(parsed.return_type.as_ref(), CalcitTypeAnnotation::String));
}

#[test]
fn parse_wrapped_top_level_fn_schema_from_edn_keeps_where_bounds() {
  let schema = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("C"))]))),
      (Edn::tag("generics"), Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("C"))]))),
      (
        Edn::tag("where"),
        Edn::Map(EdnMapView::from(HashMap::from([(
          Edn::Symbol(Arc::from("C")),
          Edn::Symbol(Arc::from("Mappable")),
        )]))),
      ),
      (Edn::tag("return"), Edn::tag("dynamic")),
    ])))],
  );

  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).expect("wrapped schema with where should parse");
  assert_eq!(parsed.where_bounds.len(), 1);
  assert_eq!(parsed.where_bounds[0].name.as_ref(), "C");
  assert_eq!(parsed.where_bounds[0].traits.len(), 1);
  assert_eq!(parsed.where_bounds[0].traits[0].name.ref_str(), "Mappable");
}

#[test]
fn extracts_where_bounds_from_hint_form() {
  let show_trait = CalcitTrait::new(
    EdnTag::new("Show"),
    vec![EdnTag::new("show")],
    vec![crate::calcit::DYNAMIC_TYPE.clone()],
  );
  let generics = Calcit::List(Arc::new(CalcitList::from(&[symbol("[]"), symbol("T")])));
  let where_map = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[symbol("T"), Calcit::Trait(Arc::new(show_trait))]))),
  ])));
  let schema_map = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("generics"), generics]))),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("where"), where_map]))),
  ])));
  let hint_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests.where")),
    schema_map,
  ])));

  let bounds = CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&hint_form).expect("where bounds should parse");
  assert_eq!(bounds.len(), 1);
  assert_eq!(bounds[0].name.as_ref(), "T");
  assert_eq!(bounds[0].traits.len(), 1);
  assert_eq!(bounds[0].traits[0].name.ref_str(), "Show");
}

#[test]
fn extracts_symbol_trait_placeholder_from_strict_where_hint() {
  let generics = Calcit::List(Arc::new(CalcitList::from(&[symbol("[]"), symbol("T")])));
  let where_map = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[symbol("T"), symbol("Show")]))),
  ])));
  let schema_map = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("{}"),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("generics"), generics]))),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("where"), where_map]))),
  ])));
  let hint_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests.where")),
    schema_map,
  ])));

  let bounds = CalcitTypeAnnotation::extract_where_bounds_from_hint_form(&hint_form).expect("symbol trait bound should parse");
  assert_eq!(bounds.len(), 1);
  assert_eq!(bounds[0].name.as_ref(), "T");
  assert_eq!(bounds[0].traits.len(), 1);
  assert_eq!(bounds[0].traits[0].name.ref_str(), "Show");
  assert!(
    bounds[0].traits[0].methods.is_empty(),
    "source resolution happens during preprocessing"
  );
}

#[test]
fn qualified_trait_bounds_keep_their_nominal_source_reference() {
  let source_form = symbol("respo.dom/DomElement");
  let trait_def = Arc::new(CalcitTrait::new(EdnTag::new("DomElement"), vec![], vec![]));

  let qualified = CalcitTypeAnnotation::trait_bound_with_source_ref(&source_form, &trait_def);

  assert_eq!(qualified.definition_ref.as_deref(), Some("respo.dom/DomElement"));
}

#[test]
fn wrapped_top_level_fn_schema_emits_where_bounds_in_edn_shape() {
  let schema = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![Arc::new(CalcitTrait::new(
        EdnTag::new("Show"),
        vec![EdnTag::new("show")],
        vec![crate::calcit::DYNAMIC_TYPE.clone()],
      ))]),
    }]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };

  let edn = schema.to_wrapped_schema_edn();
  let Edn::Enum(view) = edn else {
    panic!("wrapped schema should serialize as tuple");
  };
  let Some(Edn::Map(map)) = view.extra.first() else {
    panic!("wrapped schema payload should be a map");
  };
  let Some(Edn::Map(where_map)) = map.tag_get("where") else {
    panic!("wrapped schema should contain where map");
  };
  assert!(matches!(where_map.0.get(&Edn::Symbol(Arc::from("T"))), Some(Edn::Symbol(name)) if name.as_ref() == "Show"));
}

#[test]
fn wrapped_top_level_fn_schema_emits_multi_trait_where_bounds() {
  let schema = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![
        Arc::new(CalcitTrait::new(
          EdnTag::new("Show"),
          vec![EdnTag::new("show")],
          vec![crate::calcit::DYNAMIC_TYPE.clone()],
        )),
        Arc::new(CalcitTrait::new(
          EdnTag::new("Eq"),
          vec![EdnTag::new("eq")],
          vec![crate::calcit::DYNAMIC_TYPE.clone()],
        )),
      ]),
    }]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };

  let edn = schema.to_wrapped_schema_edn();
  let Edn::Enum(view) = edn else {
    panic!("wrapped schema should serialize as tuple");
  };
  let Some(Edn::Map(map)) = view.extra.first() else {
    panic!("wrapped schema payload should be a map");
  };
  let Some(Edn::Map(where_map)) = map.tag_get("where") else {
    panic!("wrapped schema should contain where map");
  };
  let Some(Edn::List(traits)) = where_map.0.get(&Edn::Symbol(Arc::from("T"))) else {
    panic!("multi trait where-bound should serialize as list");
  };
  assert_eq!(traits.0.len(), 2);
  assert!(matches!(traits.0.first(), Some(Edn::Symbol(name)) if name.as_ref() == "Show"));
  assert!(matches!(traits.0.get(1), Some(Edn::Symbol(name)) if name.as_ref() == "Eq"));
}

#[test]
fn parse_fn_schema_rejects_legacy_quoted_generic_symbol() {
  let schema = Edn::Map(EdnMapView::from(HashMap::from([
    (Edn::tag("kind"), Edn::tag("fn")),
    (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::tag("number")]))),
    (Edn::tag("generics"), Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("'T"))]))),
    (Edn::tag("return"), Edn::tag("number")),
  ])));

  assert!(
    CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).is_none(),
    "legacy quoted generic symbol should be rejected"
  );
}

#[test]
fn parse_wrapped_top_level_macro_schema_from_edn() {
  let schema = Edn::enum_value(
    "macro",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::tag("dynamic")]))),
      (Edn::tag("return"), Edn::tag("dynamic")),
    ])))],
  );

  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema).expect("wrapped macro schema should parse");
  assert_eq!(parsed.fn_kind, SchemaKind::Macro);
  assert!(matches!(parsed.arg_types.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Dynamic)));
}

#[test]
fn wrapped_top_level_fn_schema_omits_default_kind_but_keeps_rest() {
  let schema = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: Some(Arc::new(CalcitTypeAnnotation::Tag)),
    features: Arc::new(HashSet::new()),
  };

  let edn = schema.to_wrapped_schema_edn();
  let Edn::Enum(view) = edn else {
    panic!("wrapped schema should serialize as tuple");
  };
  let Some(Edn::Map(map)) = view.extra.first() else {
    panic!("wrapped schema payload should be a map");
  };
  assert!(map.tag_get("kind").is_none(), "default fn kind should be omitted");
  assert!(matches!(map.tag_get("rest"), Some(Edn::Symbol(name)) if name.as_ref() == "Tag"));
}

#[test]
fn retired_any_tag_is_no_longer_a_dynamic_alias() {
  let tag_any = CalcitTypeAnnotation::from_tag_name("any");
  assert!(matches!(
    CalcitTypeAnnotation::from_tag_name("dynamic"),
    CalcitTypeAnnotation::Dynamic
  ));
  assert!(matches!(
    CalcitTypeAnnotation::from_tag_name("Dynamic"),
    CalcitTypeAnnotation::Dynamic
  ));
  assert!(matches!(CalcitTypeAnnotation::from_tag_name("any-box"), CalcitTypeAnnotation::Any));
  assert!(matches!(tag_any, CalcitTypeAnnotation::Tag));
  assert!(matches!(
    CalcitTypeAnnotation::from_calcit(&Calcit::Tag(EdnTag::from("any"))),
    CalcitTypeAnnotation::Tag
  ));
  assert!(!CalcitTypeAnnotation::Number.is_compatible_with(&tag_any));
  assert!(!tag_any.is_compatible_with(&CalcitTypeAnnotation::Number));
  assert_eq!(CalcitTypeAnnotation::canonical_type_symbol_name("any"), None);
  assert_eq!(CalcitTypeAnnotation::canonical_type_symbol_name("Any"), Some("Any"));
  assert_eq!(CalcitTypeAnnotation::canonical_type_symbol_name("Dynamic"), Some("Dynamic"));
}

#[test]
fn canonical_symbol_schema_types_parse_like_legacy_tags() {
  let legacy = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::enum_value("list", vec![Edn::tag("string")]));
  let canonical =
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::enum_value("List", vec![Edn::Symbol(Arc::from("String"))]));
  assert_eq!(canonical, legacy);
  assert_eq!(
    canonical.to_type_edn(),
    Edn::enum_value("List", vec![Edn::Symbol(Arc::from("String"))])
  );
  assert!(matches!(
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::Symbol(Arc::from("Dynamic"))).as_ref(),
    CalcitTypeAnnotation::Dynamic
  ));
}

#[test]
fn explicit_dynamic_container_arguments_round_trip_without_becoming_bare() {
  for name in ["List", "Set", "Ref"] {
    let explicit =
      CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::enum_value(name, vec![Edn::Symbol(Arc::from("Dynamic"))]));
    assert_eq!(
      explicit.to_type_edn(),
      Edn::enum_value(name, vec![Edn::Symbol(Arc::from("Dynamic"))]),
      "explicit {name}<Dynamic> must remain auditable"
    );

    let bare = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::Symbol(Arc::from(name)));
    assert_eq!(
      bare.to_type_edn(),
      Edn::Symbol(Arc::from(name)),
      "bare {name} must remain distinguishable"
    );
  }

  let explicit_map = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::enum_value(
    "Map",
    vec![Edn::Symbol(Arc::from("Dynamic")), Edn::Symbol(Arc::from("Dynamic"))],
  ));
  assert_eq!(
    explicit_map.to_type_edn(),
    Edn::enum_value("Map", vec![Edn::Symbol(Arc::from("Dynamic")), Edn::Symbol(Arc::from("Dynamic"))])
  );
  let bare_map = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::Symbol(Arc::from("Map")));
  assert_eq!(bare_map.to_type_edn(), Edn::Symbol(Arc::from("Map")));

  let nested = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::enum_value(
    "List",
    vec![Edn::enum_value("List", vec![Edn::Symbol(Arc::from("Dynamic"))])],
  ));
  assert_eq!(
    nested.to_type_edn(),
    Edn::enum_value("List", vec![Edn::enum_value("List", vec![Edn::Symbol(Arc::from("Dynamic"))])])
  );
}

#[test]
fn rejects_type_args_on_non_generic_struct_annotation() {
  let pair = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Pair"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let annotation = CalcitTypeAnnotation::Struct(
    Arc::new(pair),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );

  let err = annotation
    .validate_applied_type_args()
    .expect_err("non-generic struct should reject type args");
  assert!(err.contains("struct `Pair` is not generic"), "unexpected error: {err}");
}

#[test]
fn rejects_wrong_arity_on_generic_struct_annotation() {
  let pair = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Pair"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![Arc::from("A"), Arc::from("B")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let annotation = CalcitTypeAnnotation::Struct(Arc::new(pair), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));

  let err = annotation
    .validate_applied_type_args()
    .expect_err("generic struct should enforce arity");
  assert!(
    err.contains("expects 2 type argument(s), but received 1"),
    "unexpected error: {err}"
  );
}

#[test]
fn matching_named_struct_ref_binds_generic_args_from_struct_annotation() {
  let pair = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Pair"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![Arc::from("A"), Arc::from("B")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let actual = CalcitTypeAnnotation::Struct(
    pair,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let expected = CalcitTypeAnnotation::TypeRef(Arc::from("Pair"), Arc::new(vec![]));
  let mut bindings = TypeBindings::new();

  assert!(actual.compatible_with_bindings(&expected, &mut bindings));
  assert!(matches!(bindings.get("A"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::Number)));
  assert!(matches!(bindings.get("B"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::String)));
}

#[test]
fn matching_bare_struct_annotation_binds_generic_args_from_named_struct_ref() {
  let pair = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Pair"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![Arc::from("A"), Arc::from("B")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let actual = CalcitTypeAnnotation::TypeRef(
    Arc::from("Pair"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let expected = CalcitTypeAnnotation::Struct(pair, Arc::new(vec![]));
  let mut bindings = TypeBindings::new();

  assert!(actual.compatible_with_bindings(&expected, &mut bindings));
  assert!(matches!(bindings.get("A"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::Number)));
  assert!(matches!(bindings.get("B"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::String)));
}

#[test]
fn matching_named_enum_ref_binds_generic_args_from_enum_annotation() {
  let result = generic_result_enum();
  let actual = CalcitTypeAnnotation::Enum(
    result,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let expected = CalcitTypeAnnotation::TypeRef(Arc::from("Result"), Arc::new(vec![]));
  let mut bindings = TypeBindings::new();

  assert!(actual.compatible_with_bindings(&expected, &mut bindings));
  assert!(matches!(bindings.get("T"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::Number)));
  assert!(matches!(bindings.get("E"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::String)));
}

#[test]
fn matching_bare_enum_annotation_binds_generic_args_from_named_enum_ref() {
  let result = generic_result_enum();
  let actual = CalcitTypeAnnotation::TypeRef(
    Arc::from("Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let expected = CalcitTypeAnnotation::Enum(result, Arc::new(vec![]));
  let mut bindings = TypeBindings::new();

  assert!(actual.compatible_with_bindings(&expected, &mut bindings));
  assert!(matches!(bindings.get("T"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::Number)));
  assert!(matches!(bindings.get("E"), Some(bound) if matches!(bound.as_ref(), CalcitTypeAnnotation::String)));
}

#[test]
fn proof_distinguishes_legacy_compatibility_boundaries() {
  let mut bindings = TypeBindings::new();
  assert_eq!(
    CalcitTypeAnnotation::Dynamic.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
  );
  assert_eq!(
    CalcitTypeAnnotation::Tag.prove_with_bindings(&CalcitTypeAnnotation::DynFn, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::TagCallable)
  );
  assert_eq!(
    CalcitTypeAnnotation::TypeSlot(Arc::from("unbound")).prove_with_bindings(&CalcitTypeAnnotation::String, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedTypeSlot)
  );
  assert!(bindings.is_empty());
}

#[test]
fn same_bound_slot_relation_preserves_resolved_evidence() {
  clear_type_slots();
  let name: Arc<str> = Arc::from("tests/SameCallbackSlot");
  let slot = CalcitTypeAnnotation::TypeSlot(name.clone());
  install_entry_type_slots(HashMap::from([(name.clone(), Arc::new(CalcitTypeAnnotation::Number))]));
  assert!(slot.is_compatible_with(&slot));
  assert_eq!(slot.prove_with_bindings(&slot, &mut TypeBindings::new()), TypeProof::Proven);
  let callback = CalcitTypeAnnotation::from_function_parts(vec![Arc::new(slot.clone())], Arc::new(CalcitTypeAnnotation::Unit));
  assert!(callback.is_compatible_with(&callback));
  assert_eq!(callback.prove_with_bindings(&callback, &mut TypeBindings::new()), TypeProof::Proven);
  assert!(!slot.is_proven_for(&CalcitTypeAnnotation::String));
  clear_type_slots();

  let other_name: Arc<str> = Arc::from("tests/OtherCallbackSlot");
  let other = CalcitTypeAnnotation::TypeSlot(other_name.clone());
  assert_eq!(
    slot.prove_with_bindings(&other, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedTypeSlot)
  );
  install_entry_type_slots(HashMap::from([
    (name.clone(), Arc::new(CalcitTypeAnnotation::Number)),
    (other_name, Arc::new(CalcitTypeAnnotation::String)),
  ]));
  assert_eq!(slot.prove_with_bindings(&other, &mut TypeBindings::new()), TypeProof::Mismatch);
  clear_type_slots();

  install_entry_type_slots(HashMap::from([(name.clone(), crate::calcit::DYNAMIC_TYPE.clone())]));
  assert_eq!(slot.prove_with_bindings(&slot, &mut TypeBindings::new()), TypeProof::Proven);
  assert_eq!(
    slot.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
  );
  clear_type_slots();
  assert_eq!(
    slot.prove_with_bindings(&slot, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedTypeSlot)
  );

  install_entry_type_slots(HashMap::from([(name, Arc::new(slot.clone()))]));
  assert!(!slot.is_compatible_with(&slot));
  assert_eq!(
    slot.prove_with_bindings(&slot, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::RecursiveTypeSlot)
  );
  clear_type_slots();
}

#[test]
fn proof_preserves_direction_when_the_expected_type_slot_resolves() {
  clear_type_slots();
  let slot_name: Arc<str> = Arc::from("dispatch");
  let concrete_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::new("Point"),
    vec![EdnTag::new("x")],
  ))));
  install_entry_type_slots(HashMap::from([(slot_name.clone(), concrete_struct.clone())]));

  let mut bindings = TypeBindings::new();
  let anonymous = CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::Struct);
  let slot = CalcitTypeAnnotation::TypeSlot(slot_name);
  let before = bindings.clone();
  assert_eq!(
    anonymous.prove_with_bindings(&slot, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::UnresolvedNominalIdentity),
  );
  assert!(
    !anonymous.is_proven_for(&slot),
    "erased identity cannot prove a resolved nominal slot"
  );
  assert_eq!(bindings, before, "missing nominal evidence must not commit bindings");
  assert_eq!(concrete_struct.prove_with_bindings(&anonymous, &mut bindings), TypeProof::Proven);

  clear_type_slots();
}

#[test]
fn compatibility_preserves_direction_when_the_expected_type_slot_resolves() {
  clear_type_slots();
  let slot_name: Arc<str> = Arc::from("maybe-count");
  let js_nullish_number = Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number)));
  install_entry_type_slots(HashMap::from([(slot_name.clone(), js_nullish_number)]));
  let slot = CalcitTypeAnnotation::TypeSlot(slot_name);
  let mut bindings = TypeBindings::new();
  // `Number` fits a slot bound to `JsNullish<Number>`, not the other way round.
  assert!(CalcitTypeAnnotation::Number.compatible_with_bindings(&slot, &mut bindings));
  assert!(!slot.compatible_with_bindings(&CalcitTypeAnnotation::Number, &mut bindings));
  clear_type_slots();
}

#[test]
fn bound_type_var_matches_whole_nullable_type() {
  let var: Arc<str> = Arc::from("T");
  let nullable = CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number));
  {
    let mut bindings = TypeBindings::new();
    bindings.insert(var.clone(), Arc::new(nullable.clone()));
    assert!(
      CalcitTypeAnnotation::TypeVar(var.clone()).compatible_with_bindings(&nullable, &mut bindings),
      "a generic bound to `{}` should accept the same type",
      nullable.to_brief_string()
    );
    assert!(!CalcitTypeAnnotation::TypeVar(var.clone()).compatible_with_bindings(&CalcitTypeAnnotation::Number, &mut bindings));
    assert!(CalcitTypeAnnotation::Nil.compatible_with_bindings(&CalcitTypeAnnotation::TypeVar(var.clone()), &mut bindings));
    assert_eq!(bindings.get(&var).map(Arc::as_ref), Some(&nullable));

    bindings.insert(var.clone(), Arc::new(CalcitTypeAnnotation::Nil));
    assert!(CalcitTypeAnnotation::TypeVar(var.clone()).compatible_with_bindings(&nullable, &mut bindings));
    assert!(matches!(bindings.get(&var).map(Arc::as_ref), Some(CalcitTypeAnnotation::Nil)));
  }
}

/// A generic Struct built inside a generic function: the Struct's generic binds
/// to the function's own variable through a `Ref` callback field, and stays tied
/// to it through later concrete and open arguments.
#[test]
fn callee_generic_binds_to_caller_variable_inside_ref_callback() {
  let callback = |input: CalcitTypeAnnotation| {
    Arc::new(CalcitTypeAnnotation::Ref(
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(input)],
        Arc::new(CalcitTypeAnnotation::Unit),
      )),
      FnOpenReasonNote(None),
    ))
  };
  let callee: Arc<str> = Arc::from("Op");
  let caller = CalcitTypeAnnotation::TypeVar(Arc::from("P"));
  let expected = callback(CalcitTypeAnnotation::TypeVar(callee.clone()));
  let actual = callback(caller);

  let mut proof = CallTypeProof::new(
    std::slice::from_ref(&callee),
    std::slice::from_ref(&expected),
    std::slice::from_ref(&actual),
  );
  assert!(
    proof.prove(&actual, &expected).is_proven(),
    "a struct generic must bind to the caller's variable"
  );
  assert_eq!(proof.result(&expected).as_deref(), Some(actual.as_ref()));

  // The caller variable stays rigid: once Op is bound to P, a callback over a
  // concrete type is not accepted for the same field type.
  let concrete = callback(CalcitTypeAnnotation::Number);
  assert!(!proof.prove(&concrete, &expected).is_proven());

  // An open value transported through Op must not erase the relation to P,
  // so a later concrete argument for Op is still rejected.
  let op = CalcitTypeAnnotation::TypeVar(callee);
  assert!(proof.prove(&CalcitTypeAnnotation::Dynamic, &op).is_proven());
  assert!(!proof.prove(&CalcitTypeAnnotation::Number, &op).is_proven());
  assert_eq!(proof.result(&expected).as_deref(), Some(actual.as_ref()));
}

#[test]
fn proof_is_transactional_and_does_not_synthesize_optional_bindings() {
  let var: Arc<str> = Arc::from("T");
  let expected = CalcitTypeAnnotation::TypeVar(var.clone());
  let mut bindings = TypeBindings::new();

  assert_eq!(
    CalcitTypeAnnotation::Nil.prove_with_bindings(&expected, &mut bindings),
    TypeProof::Proven
  );
  assert!(matches!(bindings.get(&var).map(AsRef::as_ref), Some(CalcitTypeAnnotation::Nil)));

  let before = bindings.clone();
  assert_eq!(
    CalcitTypeAnnotation::Number.prove_with_bindings(&expected, &mut bindings),
    TypeProof::Mismatch
  );
  assert_eq!(bindings, before, "a failed sibling proof must not widen or leak bindings");
}

#[test]
fn proof_rejects_dynamic_inside_ref_and_erased_applied_arguments() {
  let mut bindings = TypeBindings::new();
  let dynamic_ref = CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Dynamic), FnOpenReasonNote(None));
  let number_ref = CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Number), FnOpenReasonNote(None));
  assert_eq!(
    dynamic_ref.prove_with_bindings(&number_ref, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
  );
  assert_eq!(
    number_ref.prove_with_bindings(&dynamic_ref, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
  );

  let optional_number_ref = CalcitTypeAnnotation::Ref(
    Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number))),
    FnOpenReasonNote(None),
  );
  assert!(!number_ref.prove_with_bindings(&optional_number_ref, &mut bindings).is_proven());

  let bare = CalcitTypeAnnotation::TypeRef(Arc::from("app/Box"), Arc::new(vec![]));
  let applied = CalcitTypeAnnotation::TypeRef(Arc::from("app/Box"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
  assert!(bare.is_compatible_with(&applied));
  assert_eq!(
    bare.prove_with_bindings(&applied, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::ErasedTypeArguments)
  );
}

#[test]
fn nominal_proof_uses_qualified_definition_and_schema_identity() {
  let user = |namespace: &str, field_type: Arc<CalcitTypeAnnotation>| {
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from(format!("{namespace}/User"))),
      name: EdnTag::new("User"),
      fields: Arc::new(vec![EdnTag::new("id")]),
      declaration_fields: None,
      field_types: Arc::new(vec![field_type]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    })
  };
  let app_user = user("app.models", Arc::new(CalcitTypeAnnotation::Number));
  let admin_user = user("admin.models", Arc::new(CalcitTypeAnnotation::Number));
  let reloaded_user = user("app.models", Arc::new(CalcitTypeAnnotation::String));

  let app_type = CalcitTypeAnnotation::Struct(app_user.clone(), Arc::new(vec![]));
  let admin_type = CalcitTypeAnnotation::Struct(admin_user, Arc::new(vec![]));
  let reloaded_type = CalcitTypeAnnotation::Struct(reloaded_user, Arc::new(vec![]));
  assert!(!app_type.is_compatible_with(&admin_type));
  assert_eq!(
    app_type.prove_with_bindings(&admin_type, &mut TypeBindings::new()),
    TypeProof::Mismatch
  );
  assert_eq!(
    app_type.prove_with_bindings(&reloaded_type, &mut TypeBindings::new()),
    TypeProof::Mismatch,
    "a schema change at the same declaration path must invalidate an old proof"
  );

  let mut decorated = app_user.as_ref().clone();
  decorated.impls.push(Arc::new(CalcitImpl {
    name: EdnTag::new("UserDebug"),
    origin: None,
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  }));
  let decorated_type = CalcitTypeAnnotation::Struct(Arc::new(decorated), Arc::new(vec![]));
  assert_eq!(
    app_type.prove_with_bindings(&decorated_type, &mut TypeBindings::new()),
    TypeProof::Proven,
    "impl decoration must preserve the base data identity"
  );

  let app_ref = CalcitTypeAnnotation::TypeRef(Arc::from("app.models/User"), Arc::new(vec![]));
  let admin_ref = CalcitTypeAnnotation::TypeRef(Arc::from("admin.models/User"), Arc::new(vec![]));
  assert_eq!(app_ref.prove_with_bindings(&app_type, &mut TypeBindings::new()), TypeProof::Proven);
  assert_eq!(
    admin_ref.prove_with_bindings(&app_type, &mut TypeBindings::new()),
    TypeProof::Mismatch
  );
}

#[test]
fn nominal_schema_serialization_preserves_source_owner() {
  let generated_return = |annotation| {
    let CalcitTypeAnnotation::Fn(signature) = CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(annotation)) else {
      unreachable!()
    };
    let hint = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(CORE_NS)),
      signature.to_schema_calcit(),
    ]);
    let parsed = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(&hint).expect("generated hint");
    let CalcitTypeAnnotation::Fn(parsed) = parsed.as_ref() else {
      panic!("function hint")
    };
    parsed.return_type.to_type_edn()
  };
  let definition = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.models/Item")),
    name: EdnTag::new("Item"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  assert_eq!(
    generated_return(CalcitTypeAnnotation::struct_type(definition.clone())),
    Edn::Symbol(Arc::from("app.models/Item"))
  );
  let mut generic = definition.as_ref().clone();
  generic.generics = Arc::new(vec![Arc::from("T")]);
  generic.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]);
  let applied = CalcitTypeAnnotation::Struct(Arc::new(generic), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
  assert_eq!(
    generated_return(applied),
    Edn::enum_value("app.models/Item", vec![Edn::Symbol(Arc::from("Number"))])
  );
  let mut local = definition.as_ref().clone();
  local.definition_ref = None;
  assert_eq!(
    generated_return(CalcitTypeAnnotation::struct_type(Arc::new(local))),
    Edn::Symbol(Arc::from("Item"))
  );
  let enumeration = Arc::new(generic_result_enum().as_ref().clone().with_definition_ref("app.models", "Result"));
  assert_eq!(
    generated_return(CalcitTypeAnnotation::enum_type(enumeration)),
    Edn::Symbol(Arc::from("app.models/Result"))
  );
}

#[test]
fn nominal_proof_preserves_applied_arguments_and_rejects_bare_wildcards() {
  let box_def = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.models/Box")),
    name: EdnTag::new("Box"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let number = CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
  let string = CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]));
  let bare = CalcitTypeAnnotation::Struct(box_def, Arc::new(vec![]));

  assert_eq!(number.prove_with_bindings(&string, &mut TypeBindings::new()), TypeProof::Mismatch);
  assert_ne!(
    number.cmp(&string),
    Ordering::Equal,
    "applied nominal arguments participate in ordering"
  );
  assert_eq!(
    bare.prove_with_bindings(&number, &mut TypeBindings::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::ErasedTypeArguments)
  );
}

#[test]
fn resolved_struct_schema_serialization_preserves_nominal_identity() {
  let parameter = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Op")));
  for namespace in ["app.models", "admin.models"] {
    let definition = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from(format!("{namespace}/Record"))),
      name: EdnTag::new("Record"),
      fields: Arc::new(vec![EdnTag::new("op")]),
      declaration_fields: None,
      field_types: Arc::new(vec![parameter.clone()]),
      generics: Arc::new(vec![Arc::from("Op")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let reference: Arc<str> = Arc::from(format!("{namespace}/Record"));
    let generic = CalcitTypeAnnotation::Struct(definition.clone(), Arc::new(vec![parameter.clone()]));
    assert_eq!(
      generic.to_type_edn(),
      Edn::List(cirru_edn::EdnListView(vec![
        Edn::Symbol(Arc::from("::")),
        Edn::Symbol(reference.clone()),
        Edn::Symbol(Arc::from("Op")),
      ]))
    );
    let payload = Arc::new(CalcitTypeAnnotation::Number);
    let applied = CalcitTypeAnnotation::Struct(definition.clone(), Arc::new(vec![payload.clone()]));
    let expected = CalcitTypeAnnotation::TypeRef(reference.clone(), Arc::new(vec![payload.clone()]));
    let restored_edn = CalcitTypeAnnotation::parse_type_annotation_from_edn(&applied.to_type_edn());
    assert_eq!(restored_edn.as_ref(), &expected);
    let restored = CalcitTypeAnnotation::parse_type_annotation_form(&applied.to_calcit());
    assert!(matches!(restored.as_ref(), CalcitTypeAnnotation::TypeRef(name, args)
      if name == &reference && matches!(args.as_slice(), [arg] if arg.as_ref() == payload.as_ref())));

    assert_eq!(CalcitTypeAnnotation::struct_type(definition).to_type_edn(), Edn::Symbol(reference));
    let resolved_callback = CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(applied.clone())))],
      Arc::new(applied),
    );
    let reference_callback = CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(expected.clone())))],
      Arc::new(expected),
    );
    let restored_callback = CalcitTypeAnnotation::parse_type_annotation_from_edn(&resolved_callback.to_type_edn());
    assert_eq!(restored_callback.as_ref(), &reference_callback);
  }
  let local = CalcitStructDef::from_fields(EdnTag::new("Draft"), vec![EdnTag::new("text")]);
  assert_eq!(
    CalcitTypeAnnotation::struct_type(Arc::new(local)).to_type_edn(),
    Edn::Symbol(Arc::from("Draft")),
    "local declarations without source identity retain their existing spelling"
  );
}

#[test]
fn nominal_enum_proof_rejects_same_short_name_from_another_namespace() {
  let app_result = Arc::new(generic_result_enum().as_ref().clone().with_definition_ref("app.models", "Result"));
  let admin_result = Arc::new(generic_result_enum().as_ref().clone().with_definition_ref("admin.models", "Result"));
  let app_type = CalcitTypeAnnotation::Enum(
    app_result,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );
  let admin_type = CalcitTypeAnnotation::Enum(
    admin_result,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  );

  assert!(!app_type.is_compatible_with(&admin_type));
  assert_eq!(
    app_type.prove_with_bindings(&admin_type, &mut TypeBindings::new()),
    TypeProof::Mismatch
  );
  for (annotation, qualified_name) in [(&app_type, "app.models/Result"), (&admin_type, "admin.models/Result")] {
    let encoded = annotation.to_type_edn();
    let Edn::List(items) = &encoded else {
      panic!("applied enum schema must retain its qualified identity");
    };
    assert_eq!(items.0.get(1), Some(&Edn::Symbol(Arc::from(qualified_name))));
    let restored = CalcitTypeAnnotation::parse_type_annotation_from_edn(&encoded);
    assert!(
      matches!(restored.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == qualified_name && args.len() == 2),
      "schema round trip must retain {qualified_name}: {restored:?}"
    );
    let restored_from_calcit = CalcitTypeAnnotation::parse_type_annotation_form(&annotation.to_calcit());
    assert!(
      matches!(restored_from_calcit.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == qualified_name && args.len() == 2),
      "Calcit round trip must retain {qualified_name}: {restored_from_calcit:?}"
    );
  }
}

#[test]
fn projection_proof_preserves_dynamic_as_an_open_generic_binding() {
  let actual = CalcitTypeAnnotation::TypeRef(
    Arc::from("app/Result"),
    Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::Dynamic),
    ]),
  );
  let expected = CalcitTypeAnnotation::TypeRef(
    Arc::from("app/Result"),
    Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E"))),
    ]),
  );
  let mut bindings = TypeBindings::new();
  assert_eq!(actual.prove_available_bindings(&expected, &mut bindings), TypeProof::Proven);
  assert!(matches!(bindings.get("T").map(AsRef::as_ref), Some(CalcitTypeAnnotation::Number)));
  assert!(matches!(bindings.get("E").map(AsRef::as_ref), Some(CalcitTypeAnnotation::Dynamic)));
}

#[test]
fn proof_requires_a_declared_callable_signature() {
  let signature =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::String));
  let mut bindings = TypeBindings::new();
  assert_eq!(
    CalcitTypeAnnotation::DynFn.prove_with_bindings(&signature, &mut bindings),
    TypeProof::NeedsBoundary(TypeBoundaryReason::UnknownCallable)
  );
  assert_eq!(signature.prove_with_bindings(&signature, &mut bindings), TypeProof::Proven);
  assert_eq!(
    signature.prove_with_bindings(&CalcitTypeAnnotation::DynFn, &mut bindings),
    TypeProof::Proven
  );
}

#[test]
fn conflicting_generic_siblings_roll_back_the_whole_projection() {
  let var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let actual = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
  let expected = CalcitTypeAnnotation::List(var.clone());
  let mut bindings = TypeBindings::new();
  assert_eq!(actual.prove_available_bindings(&expected, &mut bindings), TypeProof::Proven);
  let committed = bindings.clone();

  let conflicting = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String));
  assert_eq!(
    conflicting.prove_available_bindings(&CalcitTypeAnnotation::List(var), &mut bindings),
    TypeProof::Mismatch
  );
  assert_eq!(bindings, committed);
}

#[test]
fn resolves_enum_definition_through_def_and_impl_traits_wrappers() {
  let enum_form = Calcit::from(vec![
    symbol("defenum"),
    symbol("Result"),
    Calcit::from(vec![Calcit::tag("ok"), symbol("Number")]),
  ]);
  let wrapped = Calcit::from(vec![
    symbol("def"),
    symbol("Result"),
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeEnumImplTraits),
      enum_form,
      symbol("ResultOpsImpl"),
    ]),
  ]);

  assert!(matches!(resolve_type_def_from_code(&wrapped), Some(Calcit::EnumDef(_))));
}

#[test]
fn variadic_function_satisfies_fixed_arity_callback_contract() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let actual = CalcitTypeAnnotation::from_function_parts(
    vec![number.clone(), Arc::new(CalcitTypeAnnotation::Variadic(number.clone()))],
    number,
  );
  let expected = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("U"), Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    ],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));

  assert!(actual.is_compatible_with(&expected));
  assert_eq!(actual.to_brief_string(), "fn(:number, & :number) -> :number");
}

#[test]
fn fixed_arity_function_satisfies_variadic_contract_only_when_it_takes_the_fixed_values() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let actual = CalcitTypeAnnotation::from_function_parts(vec![number.clone()], number.clone());
  let binary_expected = CalcitTypeAnnotation::from_function_parts(vec![number.clone(), number.clone()], number.clone());
  let variadic_expected = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![number.clone()],
    return_type: number.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: Some(number),
    features: Arc::new(HashSet::new()),
  }));

  assert!(!actual.is_compatible_with(&binary_expected));
  // #2612: `fn(Number)` takes the fixed Number of `Fn Number & Number` and no rest values.
  assert!(actual.is_compatible_with(&variadic_expected));
  assert!(actual.is_proven_for(&variadic_expected));
  let CalcitTypeAnnotation::Fn(variadic) = &variadic_expected else {
    unreachable!()
  };
  let wider_fixed = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    arg_types: vec![variadic.arg_types[0].clone(), variadic.arg_types[0].clone()],
    ..variadic.as_ref().clone()
  }));
  assert!(
    !actual.is_compatible_with(&wider_fixed),
    "one parameter cannot take two fixed values"
  );
  let mixed = CalcitTypeAnnotation::from_function_parts(
    vec![variadic.arg_types[0].clone(), Arc::new(CalcitTypeAnnotation::String)],
    variadic.return_type.clone(),
  );
  assert!(
    !mixed.is_compatible_with(&variadic_expected),
    "an extra String parameter does not accept Number rest values"
  );
}

#[test]
fn callback_parameter_matching_is_contravariant() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let actual = CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Nullable(number.clone()))],
    Arc::new(CalcitTypeAnnotation::Nullable(number.clone())),
  );
  let expected = CalcitTypeAnnotation::from_function_parts(vec![number.clone()], Arc::new(CalcitTypeAnnotation::Nullable(number)));

  assert!(actual.is_compatible_with(&expected));
}

#[test]
fn proc_call_range_survives_projection_without_changing_parameter_types() {
  let proc = crate::calcit::CalcitProc::Trim;
  let signature = proc.get_type_signature().unwrap();
  let actual = CalcitTypeAnnotation::from_proc_parts(signature.arg_types.clone(), signature.return_type.clone(), proc.arity());
  let actual = actual.substitute_type_vars(&HashMap::new());
  let callable = actual.resolve_to_nonoptional_fn().unwrap();
  assert_eq!(callable.call_arity(), super::super::ProcArity { min: 1, max: Some(2) });
  assert_eq!(callable.arg_types, vec![Arc::new(CalcitTypeAnnotation::String); 2]);
  let string = Arc::new(CalcitTypeAnnotation::String);
  for (arguments, accepted) in [
    (vec![string.clone()], true),
    (vec![string.clone(), string.clone()], true),
    (vec![], false),
    (vec![string.clone(); 3], false),
    (vec![Arc::new(CalcitTypeAnnotation::Number)], false),
    (vec![string.clone(), Arc::new(CalcitTypeAnnotation::Number)], false),
    // A fixed-arity function fills a variadic slot when it takes the fixed values
    // and its extra parameters accept the rest element (#2612).
    (vec![string.clone(), Arc::new(CalcitTypeAnnotation::Variadic(string.clone()))], true),
    (
      vec![
        string.clone(),
        Arc::new(CalcitTypeAnnotation::Variadic(Arc::new(CalcitTypeAnnotation::Number))),
      ],
      false,
    ),
  ] {
    let expected = CalcitTypeAnnotation::from_function_parts(arguments, string.clone());
    assert_eq!(actual.is_compatible_with(&expected), accepted, "compatibility for {expected}");
    assert_eq!(
      actual.prove_with_bindings(&expected, &mut HashMap::new()).is_proven(),
      accepted,
      "proof for {expected}"
    );
  }
}

#[test]
fn generic_callback_parameter_specializes_from_expected_contract() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let actual = CalcitTypeAnnotation::from_function_parts(vec![generic], Arc::new(CalcitTypeAnnotation::Bool));
  let expected =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Bool));

  assert!(actual.is_compatible_with(&expected));
}

#[test]
fn macro_callback_type_ref_uses_same_named_outer_generic_binding() {
  let actual = CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("T"), Arc::new(vec![])))],
    Arc::new(CalcitTypeAnnotation::Bool),
  );
  let expected = CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    Arc::new(CalcitTypeAnnotation::Bool),
  );
  let mut bindings = TypeBindings::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::Number))]);

  assert!(actual.compatible_with_bindings(&expected, &mut bindings));
}

#[test]
fn js_nullish_boundary_accepts_inner_and_nil_only() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let js_nullish = CalcitTypeAnnotation::Nullable(number.clone());

  assert!(CalcitTypeAnnotation::Number.is_compatible_with(&js_nullish));
  assert!(CalcitTypeAnnotation::Nil.is_compatible_with(&js_nullish));
  assert!(!CalcitTypeAnnotation::Unit.is_compatible_with(&js_nullish));
  assert!(!js_nullish.is_compatible_with(&CalcitTypeAnnotation::Number));
  assert_eq!(js_nullish.to_type_edn(), Edn::enum_value("JsNullish", vec![number.to_type_edn()]));
}

#[test]
fn runtime_proc_annotations_preserve_callee_owned_variables() {
  let value = Calcit::Proc(CalcitProc::NativeListEmpty);
  let runtime = infer_runtime_value_type(&value);
  let CalcitTypeAnnotation::Fn(signature) = runtime.as_ref() else {
    panic!("proc should expose a callable contract");
  };
  assert_eq!(signature.generics.as_slice(), &[Arc::<str>::from("T")]);
  assert_eq!(runtime.as_ref(), &CalcitTypeAnnotation::from_calcit(&value));
}

#[test]
fn declared_generic_never_shadows_the_bottom_type() {
  use CalcitTypeAnnotation as T;
  let name = Arc::<str>::from("Never");
  for form in [T::make_symbol(&name), T::quote_symbol(&name)] {
    assert_eq!(T::parse_type_annotation_form_inner(&form, &[], true).as_ref(), &T::Never);
    assert_eq!(
      T::parse_type_annotation_form_inner(&form, std::slice::from_ref(&name), true).as_ref(),
      &T::TypeVar(name.clone())
    );
  }
}

#[test]
fn nil_and_unit_are_distinct_static_and_runtime_types() {
  assert_eq!(
    CalcitTypeAnnotation::builtin_type_from_tag_name("nil"),
    Some(CalcitTypeAnnotation::Nil)
  );
  assert_eq!(
    CalcitTypeAnnotation::builtin_type_from_tag_name("unit"),
    Some(CalcitTypeAnnotation::Unit)
  );
  assert!(!CalcitTypeAnnotation::Nil.is_compatible_with(&CalcitTypeAnnotation::Unit));
  assert!(!CalcitTypeAnnotation::Unit.is_compatible_with(&CalcitTypeAnnotation::Nil));
  assert!(value_matches_type_annotation(&Calcit::Nil, &CalcitTypeAnnotation::Nil));
  assert!(!value_matches_type_annotation(&Calcit::Nil, &CalcitTypeAnnotation::Unit));
  assert!(value_matches_type_annotation(&Calcit::Unit, &CalcitTypeAnnotation::Unit));
  assert!(!value_matches_type_annotation(&Calcit::Unit, &CalcitTypeAnnotation::Nil));
  assert_eq!(infer_runtime_value_type(&Calcit::Nil).as_ref(), &CalcitTypeAnnotation::Nil);
  assert_eq!(infer_runtime_value_type(&Calcit::Unit).as_ref(), &CalcitTypeAnnotation::Unit);
}

#[test]
fn runtime_container_checks_walk_their_elements() {
  use CalcitTypeAnnotation as T;
  let numbers = T::List(Arc::new(T::Number));
  let good = Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
  let mixed = Calcit::from(vec![Calcit::Number(1.0), Calcit::Str("bad".into())]);
  assert!(value_matches_type_annotation(&good, &numbers));
  assert!(!value_matches_type_annotation(&mixed, &numbers));
  // Open element types accept any content.
  assert!(value_matches_type_annotation(&mixed, &T::List(Arc::new(T::Dynamic))));
  // Nested containers are checked to the leaves.
  let nested = T::List(Arc::new(numbers));
  assert!(value_matches_type_annotation(&Calcit::from(vec![good.clone()]), &nested));
  assert!(!value_matches_type_annotation(&Calcit::from(vec![good, mixed]), &nested));

  let tag_numbers = T::Map(Arc::new(T::Tag), Arc::new(T::Number));
  let entries = |value: Calcit| Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("a"), value));
  assert!(value_matches_type_annotation(&entries(Calcit::Number(1.0)), &tag_numbers));
  assert!(!value_matches_type_annotation(&entries(Calcit::Str("x".into())), &tag_numbers));
  let wrong_key = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::Number(1.0), Calcit::Number(1.0)));
  assert!(!value_matches_type_annotation(&wrong_key, &tag_numbers));

  let number_ref = T::Ref(Arc::new(T::Number), FnOpenReasonNote(None));
  let cell = |value: Calcit| Calcit::Ref(Arc::from("deep-check"), Arc::new(std::sync::Mutex::new(value)));
  assert!(value_matches_type_annotation(&cell(Calcit::Number(1.0)), &number_ref));
  assert!(!value_matches_type_annotation(&cell(Calcit::Str("x".into())), &number_ref));

  let strings = T::Set(Arc::new(T::String));
  assert!(value_matches_type_annotation(
    &Calcit::Set(rpds::HashTrieSet::new_sync().insert(Calcit::Str("a".into()))),
    &strings
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::Set(rpds::HashTrieSet::new_sync().insert(Calcit::Number(1.0))),
    &strings
  ));

  // Tags can stand in for functions, so a list of callables keeps the kind-only check.
  let callables = Calcit::from(vec![Calcit::tag("name")]);
  assert!(value_matches_type_annotation(&callables, &T::List(Arc::new(T::DynFn))));
  assert!(value_matches_type_annotation(
    &Calcit::from(vec![callables]),
    &T::List(Arc::new(T::List(Arc::new(T::DynFn))))
  ));
  // The nested container still has to be a list, and map keys are still checked.
  assert!(!value_matches_type_annotation(
    &Calcit::from(vec![Calcit::Number(1.0)]),
    &T::List(Arc::new(T::List(Arc::new(T::DynFn))))
  ));
  let number_callables = T::Map(Arc::new(T::Number), Arc::new(T::DynFn));
  let keyed = |key: Calcit| Calcit::Map(rpds::HashTrieMap::new_sync().insert(key, Calcit::tag("name")));
  assert!(value_matches_type_annotation(
    &Calcit::from(vec![keyed(Calcit::Number(1.0))]),
    &T::List(Arc::new(number_callables.clone()))
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::from(vec![keyed(Calcit::Str("a".into()))]),
    &T::List(Arc::new(number_callables.clone()))
  ));
  assert!(!value_matches_type_annotation(
    &Calcit::from(vec![Calcit::Number(1.0)]),
    &T::List(Arc::new(number_callables))
  ));
}

#[test]
fn generic_bindings_do_not_synthesize_nullable_types() {
  let var = Arc::<str>::from("T");
  let mut nil_first = TypeBindings::new();
  assert!(CalcitTypeAnnotation::Nil.compatible_with_bindings(&CalcitTypeAnnotation::TypeVar(var.clone()), &mut nil_first));
  assert!(!CalcitTypeAnnotation::Bool.compatible_with_bindings(&CalcitTypeAnnotation::TypeVar(var.clone()), &mut nil_first));
  assert!(matches!(nil_first.get(&var).map(Arc::as_ref), Some(CalcitTypeAnnotation::Nil)));

  let mut value_first = TypeBindings::new();
  assert!(CalcitTypeAnnotation::Bool.compatible_with_bindings(&CalcitTypeAnnotation::TypeVar(var.clone()), &mut value_first));
  assert!(!CalcitTypeAnnotation::Nil.compatible_with_bindings(&CalcitTypeAnnotation::TypeVar(var.clone()), &mut value_first));
  assert!(matches!(value_first.get(&var).map(Arc::as_ref), Some(CalcitTypeAnnotation::Bool)));

  // Reverse matching must preserve the binding as well (e.g. callback inputs).
  assert!(!CalcitTypeAnnotation::TypeVar(var.clone()).compatible_with_bindings(&CalcitTypeAnnotation::Bool, &mut nil_first));
  assert!(!CalcitTypeAnnotation::TypeVar(var.clone()).compatible_with_bindings(&CalcitTypeAnnotation::Nil, &mut value_first));
  assert!(matches!(nil_first.get(&var).map(Arc::as_ref), Some(CalcitTypeAnnotation::Nil)));
  assert!(matches!(value_first.get(&var).map(Arc::as_ref), Some(CalcitTypeAnnotation::Bool)));

  assert!(!CalcitTypeAnnotation::Unit.compatible_with_bindings(
    &CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Bool)),
    &mut TypeBindings::new()
  ));
}

#[test]
fn concrete_struct_matches_struct_category() {
  let actual = CalcitTypeAnnotation::Struct(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("Person"), vec![EdnTag::new("name")])),
    Arc::new(vec![]),
  );
  let expected = CalcitTypeAnnotation::from_tag_name("struct");

  assert!(actual.is_compatible_with(&expected));
}

#[test]
fn data_definition_heads_are_recognized_without_parsing() {
  let list = |items: Vec<Calcit>| Calcit::from(items);
  let defstruct = list(vec![
    symbol("defstruct"),
    symbol("Point"),
    list(vec![Calcit::tag("x"), symbol("Number")]),
  ]);
  assert!(code_declares_data_definition(&defstruct));
  assert!(code_declares_data_definition(&list(vec![symbol("defenum"), symbol("Shape")])));
  assert!(code_declares_data_definition(&list(vec![symbol("defunion"), symbol("Value")])));
  let wrapped = list(vec![
    Calcit::Proc(CalcitProc::NativeStructImplTraits),
    defstruct,
    symbol("ShowPoint"),
  ]);
  assert!(
    code_declares_data_definition(&wrapped),
    "generated attachment keeps the data definition"
  );
  let quoted = list(vec![symbol("quote"), list(vec![symbol("def"), symbol("Point"), wrapped])]);
  assert!(code_declares_data_definition(&quoted), "quote and def wrappers are peeled");
  // Heads alone decide: a field list that would not parse still counts.
  assert!(code_declares_data_definition(&list(vec![symbol("defstruct"), Calcit::Nil])));
  assert!(!code_declares_data_definition(&list(vec![symbol("deftrait"), symbol("Show")])));
  assert!(!code_declares_data_definition(&list(vec![symbol("defn"), symbol("f")])));
  assert!(
    !code_declares_data_definition(&symbol("Point")),
    "aliases are left to the full resolver"
  );
}

#[test]
fn closed_defunion_propagates_shared_traits_and_guards_cycles() {
  let make_core_trait = |name: &str| CalcitTrait::new(EdnTag::new(name), vec![], vec![]).with_definition_ref(CORE_NS, name);
  let debug_trait = make_core_trait("Debug");
  let eq_trait = make_core_trait("Eq");
  let hash_trait = make_core_trait("Hash");
  let compare_trait = CalcitTrait::new(
    EdnTag::new("Compare"),
    vec![EdnTag::new("compare")],
    vec![Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
      ],
      Arc::new(CalcitTypeAnnotation::Number),
    ))],
  )
  .with_definition_ref(CORE_NS, "Compare");

  let mixed_debug_union = CalcitUnionDef::new(
    EdnTag::new("MixedDebug"),
    vec![
      Calcit::Symbol {
        sym: Arc::from("String"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("test.union"),
          at_def: Arc::from("MixedDebug"),
        }),
        location: None,
      },
      Calcit::from(vec![
        Calcit::Symbol {
          sym: Arc::from("Ref"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("test.union"),
            at_def: Arc::from("MixedDebug"),
          }),
          location: None,
        },
        Calcit::Symbol {
          sym: Arc::from("Number"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("test.union"),
            at_def: Arc::from("MixedDebug"),
          }),
          location: None,
        },
      ]),
    ],
  );
  let mixed_annot = DYNAMIC_TYPE.as_ref();
  assert!(mixed_annot.union_satisfies_trait_bound(&mixed_debug_union, &debug_trait));
  assert!(!mixed_annot.union_satisfies_trait_bound(&mixed_debug_union, &eq_trait));
  assert!(!mixed_annot.union_satisfies_trait_bound(&mixed_debug_union, &hash_trait));
  assert!(!mixed_annot.union_satisfies_trait_bound(&mixed_debug_union, &compare_trait));

  let ordered_union = CalcitUnionDef::new(
    EdnTag::new("OrderedScalar"),
    ["Number", "String", "Tag", "Bool", "Symbol"]
      .into_iter()
      .map(|name| Calcit::Symbol {
        sym: Arc::from(name),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("test.union"),
          at_def: Arc::from("OrderedScalar"),
        }),
        location: None,
      })
      .collect(),
  );
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &debug_trait));
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &eq_trait));
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &hash_trait));
  assert!(
    !DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &compare_trait),
    "heterogeneous defunion cannot combine same-Self ordering traits across distinct members"
  );

  let hashable_with_buffer = CalcitUnionDef::new(
    EdnTag::new("TextOrBytes"),
    ["String", "Buffer"]
      .into_iter()
      .map(|name| Calcit::Symbol {
        sym: Arc::from(name),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("test.union"),
          at_def: Arc::from("TextOrBytes"),
        }),
        location: None,
      })
      .collect(),
  );
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&hashable_with_buffer, &debug_trait));
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&hashable_with_buffer, &eq_trait));
  assert!(DYNAMIC_TYPE.union_satisfies_trait_bound(&hashable_with_buffer, &hash_trait));
  assert!(!DYNAMIC_TYPE.union_satisfies_trait_bound(&hashable_with_buffer, &compare_trait));

  // Only `calcit.core/Eq` gets the structural union exemption; a user-defined
  // binary `Eq` trait in another namespace must be rejected on unions.
  let user_eq = CalcitTrait::new(
    EdnTag::new("Eq"),
    vec![EdnTag::new("eq?")],
    vec![Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
      ],
      Arc::new(CalcitTypeAnnotation::Bool),
    ))],
  )
  .with_definition_ref("app.main", "Eq");
  assert!(
    !DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &user_eq),
    "non-core Eq trait taking non-receiver Self must be rejected on unions"
  );
  let requires_only_compare = CalcitTrait::new(EdnTag::new("ChildCompare"), vec![], vec![])
    .with_definition_ref("app.main", "ChildCompare")
    .with_requires(vec![Arc::new(compare_trait)])
    .expect("requires Compare");
  assert!(
    !DYNAMIC_TYPE.union_satisfies_trait_bound(&ordered_union, &requires_only_compare),
    "requires-only trait inheriting binary Compare must be rejected on unions"
  );

  // Active union cycle assumption short-circuits instead of recursing forever.
  let cycle_union = CalcitUnionDef::new(
    EdnTag::new("Cyclic"),
    vec![
      Calcit::Symbol {
        sym: Arc::from("String"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("test.union"),
          at_def: Arc::from("Cyclic"),
        }),
        location: None,
      },
      Calcit::from(vec![
        Calcit::Symbol {
          sym: Arc::from("Ref"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("test.union"),
            at_def: Arc::from("Cyclic"),
          }),
          location: None,
        },
        Calcit::Symbol {
          sym: Arc::from("Number"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("test.union"),
            at_def: Arc::from("Cyclic"),
          }),
          location: None,
        },
      ]),
    ],
  );
  {
    let _guard = enter_union_trait_assumption(&cycle_union, &eq_trait).expect("fresh cycle assumption should enter");
    assert!(
      DYNAMIC_TYPE.union_satisfies_trait_bound(&cycle_union, &eq_trait),
      "active cycle assumption should return true without infinite recursion"
    );
  }
  assert!(
    !DYNAMIC_TYPE.union_satisfies_trait_bound(&cycle_union, &eq_trait),
    "removing cycle assumption restores member checking"
  );
}

#[test]
fn call_type_proof_retains_never_for_fresh_empty_collection_generics() {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let list_t = Arc::new(CalcitTypeAnnotation::List(t_var.clone()));
  let empty_list = Arc::new(CalcitTypeAnnotation::List(NEVER_TYPE.clone()));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let list_number = Arc::new(CalcitTypeAnnotation::List(number.clone()));

  let mut empty_proof = CallTypeProof::new(&[Arc::from("T")], std::slice::from_ref(&list_t), std::slice::from_ref(&empty_list));
  empty_proof.prepare_inputs(std::iter::once((empty_list.as_ref(), list_t.as_ref())));
  assert!(empty_proof.prove(&empty_list, &list_t).is_proven());
  assert_eq!(empty_proof.result(&t_var), Some(NEVER_TYPE.clone()));
  assert_eq!(empty_proof.result_or_open(&list_t), empty_list);

  let mut refined_proof = CallTypeProof::new(
    &[Arc::from("T")],
    &[list_t.clone(), list_t.clone()],
    &[empty_list.clone(), list_number.clone()],
  );
  refined_proof.prepare_inputs([(empty_list.as_ref(), list_t.as_ref()), (list_number.as_ref(), list_t.as_ref())]);
  assert!(refined_proof.prove(&empty_list, &list_t).is_proven());
  assert!(refined_proof.prove(&list_number, &list_t).is_proven());
  assert_eq!(refined_proof.result(&t_var), Some(number));

  let rigid_u = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")))));
  let mut rigid_proof = CallTypeProof::new(&[], std::slice::from_ref(&rigid_u), std::slice::from_ref(&empty_list));
  assert!(rigid_proof.prove(&empty_list, &rigid_u).is_proven());
  assert_eq!(rigid_proof.result(&rigid_u), Some(rigid_u));
}

#[test]
fn call_type_proof_rejects_callback_param_invalidated_by_return_refinement() {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let u_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let list_t = Arc::new(CalcitTypeAnnotation::List(t_var.clone()));
  let list_u = Arc::new(CalcitTypeAnnotation::List(u_var.clone()));
  let list_never = Arc::new(CalcitTypeAnnotation::List(NEVER_TYPE.clone()));
  let list_number = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));

  let actual_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![list_never.clone()], list_number));
  let expected_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![list_t.clone()], list_t));
  let mut bad_proof = CallTypeProof::new(
    &[Arc::from("T")],
    std::slice::from_ref(&expected_cb),
    std::slice::from_ref(&actual_cb),
  );
  assert!(
    !bad_proof.prove(&actual_cb, &expected_cb).is_proven(),
    "return refinement T = Number must invalidate prior List Never callback param proof"
  );

  let cov_actual_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![NEVER_TYPE.clone()], list_never));
  let cov_expected_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![t_var.clone()], list_u));
  let mut cov_proof = CallTypeProof::new(
    &[Arc::from("T"), Arc::from("U")],
    std::slice::from_ref(&cov_expected_cb),
    std::slice::from_ref(&cov_actual_cb),
  );
  assert!(cov_proof.prove(&cov_actual_cb, &cov_expected_cb).is_proven());
  assert_eq!(cov_proof.result(&t_var), Some(NEVER_TYPE.clone()));
  assert_eq!(cov_proof.result(&u_var), Some(NEVER_TYPE.clone()));
}

#[test]
fn dyn_trait_and_any_have_distinct_ordering() {
  let dyn_show = CalcitTypeAnnotation::DynTrait(Arc::new(CalcitTrait::new(EdnTag::new("Show"), vec![], vec![])));
  assert_ne!(CalcitTypeAnnotation::Any, dyn_show);
  assert_ne!(CalcitTypeAnnotation::Any.cmp(&dyn_show), std::cmp::Ordering::Equal);
  assert_ne!(dyn_show.cmp(&CalcitTypeAnnotation::Any), std::cmp::Ordering::Equal);
  assert_eq!(
    CalcitTypeAnnotation::Any.cmp(&dyn_show),
    dyn_show.cmp(&CalcitTypeAnnotation::Any).reverse()
  );
}

#[test]
fn closed_syntax_type_annotation_parses_roundtrips_and_enforces_directional_proof() {
  let syntax_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
    symbol("Syntax"),
  ])));
  let parsed_syntax = CalcitTypeAnnotation::parse_type_annotation_form(&syntax_form);
  assert_eq!(
    parsed_syntax.as_ref(),
    &CalcitTypeAnnotation::Syntax(Arc::new(MacroSyntaxType::Syntax))
  );
  assert_eq!(parsed_syntax.to_brief_string(), "Syntax");

  let list_syntax_form = Calcit::List(Arc::new(CalcitList::from(&[symbol("::"), syntax_form.clone()])));
  let list_syntax_applied = Calcit::List(Arc::new(CalcitList::from(&[
    symbol("::"),
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      symbol("List"),
    ]))),
    syntax_form,
  ])));
  assert_eq!(CalcitTypeAnnotation::parse_type_annotation_form(&list_syntax_form), parsed_syntax);

  let parsed_list_syntax = CalcitTypeAnnotation::parse_type_annotation_form(&list_syntax_applied);
  assert_eq!(parsed_list_syntax.as_ref(), &CalcitTypeAnnotation::List(parsed_syntax.clone()));

  // Round-trip `Syntax` through both EDN and Calcit, and parameterized `List Syntax` through schema EDN.
  let syntax_via_calcit = CalcitTypeAnnotation::parse_type_annotation_form(&parsed_syntax.to_calcit());
  assert_eq!(syntax_via_calcit, parsed_syntax);
  for expected in [&parsed_syntax, &parsed_list_syntax] {
    let via_edn = CalcitTypeAnnotation::parse_type_annotation_form(&CalcitTypeAnnotation::edn_type_to_calcit(&expected.to_type_edn()));
    assert_eq!(&via_edn, expected);
  }

  // Directional closed-AST proofs: concrete syntax atoms and `List Syntax`
  // prove `Syntax`, while `Syntax` requires an explicit boundary before concrete value types.
  for atom in [
    CalcitTypeAnnotation::Symbol,
    CalcitTypeAnnotation::Tag,
    CalcitTypeAnnotation::Number,
    CalcitTypeAnnotation::String,
    CalcitTypeAnnotation::Bool,
    CalcitTypeAnnotation::Nil,
  ] {
    assert!(atom.is_proven_for(&parsed_syntax), "{atom:?} should prove Syntax");
    assert!(
      !parsed_syntax.is_proven_for(&atom),
      "closed Syntax must not implicitly flow into {atom:?}"
    );
  }
  assert!(parsed_list_syntax.is_proven_for(&parsed_syntax));
  assert!(
    !parsed_syntax.is_proven_for(&CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    "closed Syntax must not implicitly flow into List<Number>"
  );

  // Proof-mode container checks against `Syntax` and `SyntaxList`:
  // `List<Dynamic>` and tuples containing `Dynamic` require `Boundary::Dynamic`
  // rather than silently proving, concrete AST lists prove, and `List<DynFn>` rejects.
  let syntax_list_contract = CalcitTypeAnnotation::Syntax(Arc::new(MacroSyntaxType::SyntaxList));
  let list_dynamic = CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone());
  let tuple_with_dynamic = CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::Symbol), DYNAMIC_TYPE.clone()]));
  let list_symbol = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Symbol));
  let list_number = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
  let list_fn = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::DynFn));

  for target in [parsed_syntax.as_ref(), &syntax_list_contract] {
    assert_eq!(
      list_dynamic.prove_with_bindings(target, &mut HashMap::new()),
      TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
    );
    assert_eq!(
      tuple_with_dynamic.prove_with_bindings(target, &mut HashMap::new()),
      TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic)
    );
    assert_eq!(list_symbol.prove_with_bindings(target, &mut HashMap::new()), TypeProof::Proven);
    assert_eq!(list_number.prove_with_bindings(target, &mut HashMap::new()), TypeProof::Proven);
    assert_eq!(list_fn.prove_with_bindings(target, &mut HashMap::new()), TypeProof::Mismatch);
  }
  assert_eq!(
    parsed_syntax.prove_with_bindings(&syntax_list_contract, &mut HashMap::new()),
    TypeProof::NeedsBoundary(TypeBoundaryReason::SyntaxValue)
  );
}

#[test]
fn impl_annotation_compatibility_accepts_origin_refinement_across_method_lowering() {
  let show_tag = EdnTag::new("Show");
  let method_tag = EdnTag::new("show");
  let pre_lowered = CalcitTypeAnnotation::ImplDef(Arc::new(CalcitImpl {
    name: show_tag.clone(),
    origin: None,
    fields: Arc::new(vec![method_tag.clone()]),
    values: Arc::new(vec![Calcit::from(vec![symbol("fn"), Calcit::from(vec![symbol("self")])])]),
    associated_types: Arc::new(vec![]),
  }));
  let show_trait = Arc::new(
    CalcitTrait::new_runtime(show_tag.clone(), vec![method_tag.clone()], vec![DYNAMIC_TYPE.clone()])
      .with_definition_ref("app.main", "Show"),
  );
  let post_lowered = CalcitTypeAnnotation::ImplDef(Arc::new(CalcitImpl {
    name: show_tag,
    origin: Some(show_trait),
    fields: Arc::new(vec![method_tag]),
    values: Arc::new(vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("app.main")),
      symbol("f%"),
      Calcit::from(vec![symbol("self")]),
    ])]),
    associated_types: Arc::new(vec![]),
  }));

  assert!(
    post_lowered.is_proven_for(&pre_lowered),
    "post-lowered nominal impl should satisfy pre-lowered impl placeholder"
  );
  assert!(
    pre_lowered.is_proven_for(&post_lowered),
    "cycle-deferred impl placeholder with matching name and fields should match across macro lowering"
  );

  let conflicting_trait = Arc::new(
    CalcitTrait::new_runtime(EdnTag::new("Show"), vec![EdnTag::new("show")], vec![DYNAMIC_TYPE.clone()])
      .with_definition_ref("other.ns", "Show"),
  );
  let conflicting_impl = CalcitTypeAnnotation::ImplDef(Arc::new(CalcitImpl {
    name: EdnTag::new("Show"),
    origin: Some(conflicting_trait),
    fields: Arc::new(vec![EdnTag::new("show")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  }));
  assert!(
    !post_lowered.is_proven_for(&conflicting_impl),
    "impls from distinct qualified trait definitions must not conflate"
  );

  // Under `--check-only`, repeated evaluation of the same source `deftrait` can
  // mint distinct `runtime_id`s with the same `definition_ref`.
  let reevaluated_show_trait = Arc::new(
    CalcitTrait::new_runtime(EdnTag::new("Show"), vec![EdnTag::new("show")], vec![DYNAMIC_TYPE.clone()])
      .with_definition_ref("app.main", "Show"),
  );
  let reevaluated_impl = CalcitTypeAnnotation::ImplDef(Arc::new(CalcitImpl {
    name: EdnTag::new("Show"),
    origin: Some(reevaluated_show_trait),
    fields: Arc::new(vec![EdnTag::new("show")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  }));
  assert!(
    post_lowered.is_proven_for(&reevaluated_impl),
    "impls for the same nominal trait definition_ref must match across --check-only passes"
  );
}

#[test]
fn shared_subtyping_option_nullable_and_tuple_trait_helpers_agree() {
  let num = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let opt_num = CalcitTypeAnnotation::core_option_type(num.clone());
  assert!(opt_num.is_option_type());
  assert_eq!(opt_num.core_option_payload().map(Arc::as_ref), Some(&CalcitTypeAnnotation::Number));
  assert_eq!(opt_num.option_payload().as_deref(), Some(&CalcitTypeAnnotation::Number));

  // `lift_with_nil` avoids double-wrapping `Nullable` or `Nil`.
  let nullable_num = CalcitTypeAnnotation::lift_with_nil(&num);
  assert_eq!(nullable_num.as_ref(), &CalcitTypeAnnotation::Nullable(num.clone()));
  assert_eq!(CalcitTypeAnnotation::lift_with_nil(&nullable_num), nullable_num);
  assert_eq!(
    CalcitTypeAnnotation::lift_with_nil(&Arc::new(CalcitTypeAnnotation::Nil)).as_ref(),
    &CalcitTypeAnnotation::Nil
  );

  // Homogeneous vs heterogeneous tuple builtin trait tables.
  assert!(CalcitTypeAnnotation::builtin_tuple_trait_names(&[num.clone(), num.clone()]).contains(&"Iterable"));
  assert!(!CalcitTypeAnnotation::builtin_tuple_trait_names(&[num.clone(), str_ty.clone()]).contains(&"Iterable"));
  assert!(CalcitTypeAnnotation::builtin_tuple_trait_names(&[num, str_ty]).contains(&"Len"));

  // Symmetric TypeRef name matching and leaf subtyping.
  assert!(CalcitTypeAnnotation::type_ref_names_match_symmetric("calcit.core/Option", "Option"));
  assert!(CalcitTypeAnnotation::type_ref_names_match_symmetric("Option", "calcit.core/Option"));
  assert!(!CalcitTypeAnnotation::type_ref_names_match_symmetric("app.a/Foo", "app.b/Foo"));
  assert_eq!(CalcitTypeAnnotation::Nil.leaf_subtype_relation(nullable_num.as_ref()), Some(true));
  assert_eq!(
    CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32).leaf_subtype_relation(&CalcitTypeAnnotation::Number),
    Some(true)
  );
  assert_eq!(
    CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32)
      .leaf_subtype_relation(&CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
    Some(false)
  );

  // Recursive `contains_dynamic` covers containers and fn signatures.
  assert!(!opt_num.contains_dynamic());
  assert!(CalcitTypeAnnotation::core_option_type(DYNAMIC_TYPE.clone()).contains_dynamic());
}

#[test]
fn join_never_types_unifies_multi_param_generics_symmetrically_and_keeps_soundness() {
  let num = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
  let never = NEVER_TYPE.clone();
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));

  // 2-param generic Enum (`Result<T, E>`).
  let mut result_struct = CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok"), EdnTag::new("err")]);
  result_struct.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
  let result_enum = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(result_struct),
      vec![
        Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("T")] as &[Calcit]))),
        Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("E")] as &[Calcit]))),
      ],
    ))
    .expect("Result enum"),
  );
  let res_ok_num = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![num.clone(), never.clone()]),
  ));
  let res_err_str = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![never.clone(), str_ty.clone()]),
  ));
  let res_num_str = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![num.clone(), str_ty.clone()]),
  ));
  let res_ok_str = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![str_ty.clone(), never.clone()]),
  ));
  let res_err_num = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![never.clone(), num.clone()]),
  ));

  // Both orders join to Result<Number, String>.
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&res_err_str, &res_ok_num),
    Some(res_num_str.clone())
  );
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&res_ok_num, &res_err_str),
    Some(res_num_str.clone())
  );

  // CallTypeProof binds T = Result<Number, String> in both orders.
  for (first, second) in [(&res_err_str, &res_ok_num), (&res_ok_num, &res_err_str)] {
    let mut proof = CallTypeProof::new(&[Arc::from("T")], &[t_var.clone(), t_var.clone()], &[first.clone(), second.clone()]);
    proof.prepare_inputs([(first.as_ref(), t_var.as_ref()), (second.as_ref(), t_var.as_ref())]);
    assert!(proof.prove(first, &t_var).is_proven());
    assert!(proof.prove(second, &t_var).is_proven());
    assert_eq!(proof.result(&t_var), Some(res_num_str.clone()));
    assert_eq!(proof.widened_input_binding("T"), Some(res_num_str.clone()));
  }

  // Conflicting Ok or Err payloads still fail strictly.
  assert_eq!(CalcitTypeAnnotation::join_never_types(&res_ok_num, &res_ok_str), None);
  assert_eq!(CalcitTypeAnnotation::join_never_types(&res_err_num, &res_err_str), None);
  let mut bad_ok = CallTypeProof::new(
    &[Arc::from("T")],
    &[t_var.clone(), t_var.clone()],
    &[res_ok_num.clone(), res_ok_str.clone()],
  );
  bad_ok.prepare_inputs([(res_ok_num.as_ref(), t_var.as_ref()), (res_ok_str.as_ref(), t_var.as_ref())]);
  assert!(bad_ok.prove(&res_ok_num, &t_var).is_proven());
  assert!(bad_ok.prove(&res_ok_str, &t_var).is_mismatch());

  // 3-arg call with conflicting 3rd argument rejects the 3rd argument.
  let mut bad_three = CallTypeProof::new(
    &[Arc::from("T")],
    &[t_var.clone(), t_var.clone(), t_var.clone()],
    &[res_ok_num.clone(), res_err_str.clone(), res_ok_str.clone()],
  );
  bad_three.prepare_inputs([
    (res_ok_num.as_ref(), t_var.as_ref()),
    (res_err_str.as_ref(), t_var.as_ref()),
    (res_ok_str.as_ref(), t_var.as_ref()),
  ]);
  assert!(bad_three.prove(&res_ok_num, &t_var).is_proven());
  assert!(bad_three.prove(&res_err_str, &t_var).is_proven());
  assert!(bad_three.prove(&res_ok_str, &t_var).is_mismatch());

  // Map<Never, Number> + Map<Tag, Never> -> Map<Tag, Number>.
  let map_never_num = Arc::new(CalcitTypeAnnotation::Map(never.clone(), num.clone()));
  let map_tag_never = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), never.clone()));
  let map_tag_num = Arc::new(CalcitTypeAnnotation::Map(tag_ty, num.clone()));
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&map_never_num, &map_tag_never),
    Some(map_tag_num.clone())
  );
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&map_tag_never, &map_never_num),
    Some(map_tag_num)
  );

  // 2-param generic Struct (`Pair<A, B>`).
  let mut pair_def = CalcitStructDef::from_fields(EdnTag::new("Pair"), vec![EdnTag::new("left"), EdnTag::new("right")]);
  pair_def.generics = Arc::new(vec![Arc::from("A"), Arc::from("B")]);
  let pair_def = Arc::new(pair_def);
  let pair_never_str = Arc::new(CalcitTypeAnnotation::Struct(
    pair_def.clone(),
    Arc::new(vec![never.clone(), str_ty.clone()]),
  ));
  let pair_num_never = Arc::new(CalcitTypeAnnotation::Struct(
    pair_def.clone(),
    Arc::new(vec![num.clone(), never.clone()]),
  ));
  let pair_num_str = Arc::new(CalcitTypeAnnotation::Struct(pair_def, Arc::new(vec![num.clone(), str_ty.clone()])));
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&pair_never_str, &pair_num_never),
    Some(pair_num_str)
  );

  // Nested List + Tuple + Nullable.
  let tuple_a = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::List(never.clone())),
    num.clone(),
  ])));
  let tuple_b = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::List(str_ty.clone())),
    never.clone(),
  ])));
  let tuple_ab = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::List(str_ty)),
    num.clone(),
  ])));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&tuple_a, &tuple_b), Some(tuple_ab));

  let nullable_a = Arc::new(CalcitTypeAnnotation::Nullable(res_err_str.clone()));
  let nullable_b = Arc::new(CalcitTypeAnnotation::Nullable(res_ok_num.clone()));
  let nullable_ab = Arc::new(CalcitTypeAnnotation::Nullable(res_num_str));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&nullable_a, &nullable_b), Some(nullable_ab));

  // Invariant `Ref<Never>` vs `Ref<Number>` must NOT join.
  let ref_never = Arc::new(CalcitTypeAnnotation::Ref(never, FnOpenReasonNote::default()));
  let ref_num = Arc::new(CalcitTypeAnnotation::Ref(num.clone(), FnOpenReasonNote::default()));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&ref_never, &ref_num), None);
  assert_eq!(CalcitTypeAnnotation::join_never_types(&ref_num, &ref_never), None);

  // Must never widen a concrete slot to `Dynamic`.
  let res_num_dyn = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![num.clone(), DYNAMIC_TYPE.clone()]),
  ));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&res_err_str, &res_num_dyn), None);

  // Caller rigid TypeVar `U` must NOT be speculatively bound to `String`:
  // `Result<Never, U>` + `Result<Number, String>` must fail, while
  // `Result<Never, U>` + `Result<Number, U>` joins cleanly to `Result<Number, U>`.
  let u_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let res_never_u = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum.clone(),
    Arc::new(vec![NEVER_TYPE.clone(), u_var.clone()]),
  ));
  let res_num_u = Arc::new(CalcitTypeAnnotation::Enum(result_enum.clone(), Arc::new(vec![num.clone(), u_var])));
  let res_num_str_2 = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum,
    Arc::new(vec![num, Arc::new(CalcitTypeAnnotation::String)]),
  ));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&res_never_u, &res_num_str_2), None);
  assert_eq!(CalcitTypeAnnotation::join_never_types(&res_num_str_2, &res_never_u), None);
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&res_never_u, &res_num_u),
    Some(res_num_u.clone())
  );
  assert_eq!(
    CalcitTypeAnnotation::join_never_types(&res_num_u, &res_never_u),
    Some(res_num_u.clone())
  );

  let mut rigid_bad = CallTypeProof::new(
    &[Arc::from("T")],
    &[t_var.clone(), t_var.clone()],
    &[res_never_u.clone(), res_num_str_2.clone()],
  );
  assert!(rigid_bad.prove(&res_never_u, &t_var).is_proven());
  assert!(
    !rigid_bad.prove(&res_num_str_2, &t_var).is_proven(),
    "Result<Number, String> must not unify with Result<Never, U> by speculatively binding rigid U"
  );

  let mut rigid_ok = CallTypeProof::new(
    &[Arc::from("T")],
    &[t_var.clone(), t_var.clone()],
    &[res_never_u.clone(), res_num_u.clone()],
  );
  rigid_ok.prepare_inputs([(res_never_u.as_ref(), t_var.as_ref()), (res_num_u.as_ref(), t_var.as_ref())]);
  assert!(rigid_ok.prove(&res_never_u, &t_var).is_proven());
  assert!(rigid_ok.prove(&res_num_u, &t_var).is_proven());
  assert_eq!(rigid_ok.result(&t_var), Some(res_num_u));
}

#[test]
fn contains_dynamic_inspects_fn_guards_and_active_overload_cases() {
  let make_fn = |arg_types: Vec<Arc<CalcitTypeAnnotation>>,
                 return_type: Arc<CalcitTypeAnnotation>,
                 guard: Option<Arc<CalcitTypeAnnotation>>,
                 cases: Vec<Arc<CalcitFnTypeAnnotation>>| CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Arc::new(cases),
    guard,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(Default::default()),
  };

  let guarded_dynamic = CalcitTypeAnnotation::Fn(Arc::new(make_fn(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::Bool),
    Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic)))),
    vec![],
  )));
  assert!(
    guarded_dynamic.contains_dynamic(),
    "Fn Number (-> Bool) (:guard (List Dynamic)) must report contains_dynamic() == true"
  );

  let static_case = Arc::new(make_fn(
    vec![
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      Arc::new(CalcitTypeAnnotation::Tag),
    ],
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    None,
    vec![],
  ));
  let overloaded_static = CalcitTypeAnnotation::Fn(Arc::new(make_fn(
    vec![
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      Arc::new(CalcitTypeAnnotation::Dynamic),
    ],
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    None,
    vec![static_case],
  )));
  assert!(
    !overloaded_static.contains_dynamic(),
    "overloaded Fn with Dynamic outer dispatch arg and static :cases must not report contains_dynamic()"
  );

  let dynamic_guard_case = Arc::new(make_fn(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::Bool),
    Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic)))),
    vec![],
  ));
  let overloaded_guarded_dynamic = CalcitTypeAnnotation::Fn(Arc::new(make_fn(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::Bool),
    None,
    vec![dynamic_guard_case],
  )));
  assert!(
    overloaded_guarded_dynamic.contains_dynamic(),
    "overloaded Fn with Dynamic inside a :cases guard must report contains_dynamic() == true"
  );
}

#[test]
fn parameterized_buf_list_parsing_invariance_and_runtime_match() {
  let num = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let buf_num = CalcitTypeAnnotation::BufList(num);
  let buf_str = CalcitTypeAnnotation::BufList(str_ty);
  let buf_never = CalcitTypeAnnotation::BufList(NEVER_TYPE.clone());
  let buf_dyn = CalcitTypeAnnotation::BufList(DYNAMIC_TYPE.clone());

  assert_eq!(buf_num.to_brief_string(), "buf-list<:number>");
  assert_eq!(buf_num.describe(), "buf-list<number>");
  assert_eq!(buf_dyn.describe(), "buf-list");
  assert_eq!(
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&buf_num.to_type_edn()).as_ref(),
    &buf_num
  );
  assert_eq!(
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&buf_dyn.to_type_edn()).as_ref(),
    &buf_dyn
  );

  // Invariant in proof mode (mutable container, like Ref<T>)
  assert!(buf_num.is_proven_for(&buf_num));
  assert!(!buf_num.is_proven_for(&buf_str));
  assert!(!buf_never.is_proven_for(&buf_num));
  assert!(!buf_num.is_proven_for(&buf_never));
  assert!(!buf_dyn.is_proven_for(&buf_num));
  assert!(!buf_num.contains_dynamic());
  assert!(buf_dyn.contains_dynamic());

  // Runtime value matching checks elements
  let num_buf_val = Calcit::BufList(Arc::new(std::sync::Mutex::new(vec![Calcit::Number(1.0), Calcit::Number(2.0)])));
  let mixed_buf_val = Calcit::BufList(Arc::new(std::sync::Mutex::new(vec![
    Calcit::Number(1.0),
    Calcit::Str(Arc::from("x")),
  ])));
  assert!(value_matches_type_annotation(&num_buf_val, &buf_num));
  assert!(!value_matches_type_annotation(&num_buf_val, &buf_str));
  assert!(!value_matches_type_annotation(&mixed_buf_val, &buf_num));
  assert!(value_matches_type_annotation(&mixed_buf_val, &buf_dyn));
}

#[test]
fn js_promise_parses_prints_substitutes_and_checks_compatibility() {
  let promise_num =
    CalcitTypeAnnotation::parse_type_annotation_form(&Calcit::from(vec![symbol("::"), symbol("JsPromise"), symbol("Number")]));
  let promise_unit =
    CalcitTypeAnnotation::parse_type_annotation_form(&Calcit::from(vec![symbol("::"), symbol("JsPromise"), symbol("Unit")]));
  let promise_str =
    CalcitTypeAnnotation::parse_type_annotation_form(&Calcit::from(vec![symbol("::"), symbol("JsPromise"), symbol("String")]));
  let promise_nullish_num = CalcitTypeAnnotation::parse_type_annotation_form(&Calcit::from(vec![
    symbol("::"),
    symbol("JsPromise"),
    Calcit::from(vec![symbol("::"), symbol("JsNullish"), symbol("Number")]),
  ]));
  let promise_t = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
    &Calcit::from(vec![symbol("::"), symbol("JsPromise"), symbol("T")]),
    &[Arc::from("T")],
  );

  assert_eq!(
    promise_num.as_ref(),
    &CalcitTypeAnnotation::JsPromise(Arc::new(CalcitTypeAnnotation::Number))
  );
  assert_eq!(
    promise_unit.as_ref(),
    &CalcitTypeAnnotation::JsPromise(Arc::new(CalcitTypeAnnotation::Unit))
  );
  assert_eq!(
    promise_nullish_num.as_ref(),
    &CalcitTypeAnnotation::JsPromise(Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number))))
  );
  assert_eq!(promise_num.to_brief_string(), "js-promise<:number>");
  assert_eq!(promise_num.describe(), "js-promise<number>");
  assert_eq!(promise_nullish_num.to_brief_string(), "js-promise<js-nullish<:number>>");

  // EDN and Calcit round-trips
  assert_eq!(
    CalcitTypeAnnotation::parse_type_annotation_from_edn(&promise_nullish_num.to_type_edn()),
    promise_nullish_num
  );
  assert_eq!(CalcitTypeAnnotation::from_calcit(&promise_num.to_calcit()), *promise_num);

  // Compatibility & proof: covariant in T and compatible with legacy JsObject
  assert!(promise_num.is_compatible_with(&promise_num));
  assert!(promise_num.is_proven_for(&promise_num));
  assert!(promise_num.is_compatible_with(&CalcitTypeAnnotation::JsObject));
  assert!(promise_num.is_proven_for(&CalcitTypeAnnotation::JsObject));
  assert!(promise_num.is_compatible_with(&promise_nullish_num));
  assert!(promise_num.is_proven_for(&promise_nullish_num));

  // Negative compatibility checks
  assert!(!promise_num.is_compatible_with(&promise_str));
  assert!(!promise_num.is_proven_for(&promise_str));
  assert!(!promise_num.is_compatible_with(&CalcitTypeAnnotation::Number));
  assert!(!CalcitTypeAnnotation::Number.is_compatible_with(&promise_num));
  assert!(!CalcitTypeAnnotation::JsObject.is_compatible_with(&promise_num));
  assert!(!CalcitTypeAnnotation::JsObject.is_proven_for(&promise_num));

  // Generic substitution and binding
  let bindings = TypeBindings::from([(Arc::from("T"), Arc::new(CalcitTypeAnnotation::Number))]);
  let substituted = promise_t.substitute_type_vars(&bindings);
  assert_eq!(substituted, promise_num);

  let mut inferred = TypeBindings::new();
  assert!(promise_num.prove_with_bindings(&promise_t, &mut inferred).is_proven());
  assert_eq!(inferred.get("T").map(Arc::as_ref), Some(&CalcitTypeAnnotation::Number));
}

#[test]
fn foldable_trait_bounds_and_item_associated_type_resolution() {
  struct TestTraitCtx;
  impl TraitImplContext for TestTraitCtx {
    fn unfold(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
      Arc::new(ty.clone())
    }
    fn hydrate_trait(&self, t: &Arc<CalcitTrait>) -> Arc<CalcitTrait> {
      t.clone()
    }
    fn resolve_closed_union_members(&self, _ty: &CalcitTypeAnnotation) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
      None
    }
    fn resolve_trait(&self, ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTrait>> {
      match ty {
        CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
        _ => None,
      }
    }
    fn resolve_struct(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
      match ty {
        CalcitTypeAnnotation::Struct(s, args) => Some((s.clone(), args.as_ref().clone())),
        _ => None,
      }
    }
    fn resolve_enum(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
      match ty {
        CalcitTypeAnnotation::Enum(e, args) => Some((e.clone(), args.as_ref().clone())),
        _ => None,
      }
    }
    fn program_has_impl_for_nominal(
      &self,
      _expected_trait: &CalcitTrait,
      _target_struct: Option<&Arc<CalcitStructDef>>,
      _target_enum: Option<&Arc<CalcitEnumDef>>,
    ) -> bool {
      false
    }
  }

  let num = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

  let foldable_core = Arc::new(CalcitTrait::new_reference("calcit.core/Foldable"));
  let foldable_other = Arc::new(CalcitTrait::new_reference("app.custom/Foldable"));

  // Build Option<T> enum with definition_ref = "calcit.core/Option" and an attached Foldable impl binding Item = T.
  let mut option_struct = CalcitStructDef::from_fields(EdnTag::new("Option"), vec![EdnTag::new("some"), EdnTag::new("none")]);
  option_struct.generics = Arc::new(vec![Arc::from("T")]);
  let option_foldable_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("OptionFoldableImpl"),
    origin: Some(foldable_core.clone()),
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![crate::calcit::CalcitAssociatedTypeBinding::simple(
      EdnTag::new("Item"),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    )]),
  });
  let option_bare_enum = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(option_struct),
      vec![
        Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("T")] as &[Calcit]))),
        Calcit::List(Arc::new(CalcitList::default())),
      ],
    ))
    .expect("Option enum")
    .with_definition_ref("calcit.core", "Option"),
  );
  let mut option_with_impl_val = option_bare_enum.as_ref().clone();
  option_with_impl_val.set_impls(vec![option_foldable_impl]);
  let option_with_impl_enum = Arc::new(option_with_impl_val);

  let mut result_struct = CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok"), EdnTag::new("err")]);
  result_struct.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
  let result_enum = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(result_struct),
      vec![
        Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("T")] as &[Calcit]))),
        Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("E")] as &[Calcit]))),
      ],
    ))
    .expect("Result enum")
    .with_definition_ref("calcit.core", "Result"),
  );

  let list_num = Arc::new(CalcitTypeAnnotation::List(num.clone()));
  let set_str = Arc::new(CalcitTypeAnnotation::Set(str_ty.clone()));
  let map_tag_num = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), num.clone()));
  let homo_tuple_num = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num.clone(), num.clone()])));
  let hetero_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num.clone(), str_ty.clone()])));
  let opt_bare_bool = Arc::new(CalcitTypeAnnotation::Enum(option_bare_enum, Arc::new(vec![bool_ty.clone()])));
  let opt_impl_bool = Arc::new(CalcitTypeAnnotation::Enum(option_with_impl_enum, Arc::new(vec![bool_ty.clone()])));
  let res_num_str = Arc::new(CalcitTypeAnnotation::Enum(result_enum, Arc::new(vec![num.clone(), str_ty.clone()])));

  // Builtin trait tables include "Foldable" for list/set/map/homogeneous tuple only.
  assert!(CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-list-impls").contains(&"Foldable"));
  assert!(CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-set-impls").contains(&"Foldable"));
  assert!(CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-map-impls").contains(&"Foldable"));
  assert!(CalcitTypeAnnotation::BUILTIN_HOMOGENEOUS_TUPLE_TRAIT_NAMES.contains(&"Foldable"));
  assert!(!CalcitTypeAnnotation::BUILTIN_TUPLE_TRAIT_NAMES.contains(&"Foldable"));

  // `satisfies_trait_bound` and `type_implements_trait_with` agree across all Foldable types.
  let empty_bounds = HashMap::new();
  for ty in [&list_num, &set_str, &map_tag_num, &homo_tuple_num, &opt_bare_bool, &opt_impl_bool] {
    assert!(
      ty.satisfies_trait_bound(&foldable_core),
      "expected {ty:?} to satisfy calcit.core/Foldable"
    );
    assert!(
      type_implements_trait_with(&TestTraitCtx, ty, &foldable_core, &empty_bounds),
      "expected {ty:?} to implement calcit.core/Foldable via bounds::type_implements_trait_with"
    );
    assert!(
      !ty.satisfies_trait_bound(&foldable_other),
      "expected {ty:?} not to satisfy unrelated app.custom/Foldable"
    );
    assert!(
      !type_implements_trait_with(&TestTraitCtx, ty, &foldable_other, &empty_bounds),
      "expected {ty:?} not to implement unrelated app.custom/Foldable"
    );
  }

  for non_foldable in [&hetero_tuple, &res_num_str, &num, &str_ty] {
    assert!(
      !non_foldable.satisfies_trait_bound(&foldable_core),
      "expected {non_foldable:?} NOT to satisfy calcit.core/Foldable"
    );
    assert!(
      !type_implements_trait_with(&TestTraitCtx, non_foldable, &foldable_core, &empty_bounds),
      "expected {non_foldable:?} NOT to implement calcit.core/Foldable"
    );
  }

  // Generic `:where (C Foldable)` fn schema parsing and `C::Item` substitution/projection.
  let where_schema = Edn::enum_value(
    "fn",
    vec![Edn::Map(EdnMapView::from(HashMap::from([
      (Edn::tag("args"), Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("C"))]))),
      (Edn::tag("generics"), Edn::List(EdnListView(vec![Edn::Symbol(Arc::from("C"))]))),
      (
        Edn::tag("where"),
        Edn::Map(EdnMapView::from(HashMap::from([(
          Edn::Symbol(Arc::from("C")),
          Edn::Symbol(Arc::from("Foldable")),
        )]))),
      ),
      (Edn::tag("return"), Edn::Symbol(Arc::from("C::Item"))),
    ])))],
  );
  let parsed = CalcitTypeAnnotation::parse_fn_schema_from_edn(&where_schema).expect("Fn with :where (C Foldable)");
  assert_eq!(parsed.where_bounds.len(), 1);
  assert_eq!(parsed.where_bounds[0].name.as_ref(), "C");
  assert_eq!(parsed.where_bounds[0].traits[0].name.ref_str(), "Foldable");
  assert_eq!(
    parsed.return_type.as_ref(),
    &CalcitTypeAnnotation::AssocType(
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("C"))),
      EdnTag::new("Item"),
      Arc::new(vec![]),
    )
  );

  // Generic type variable `C` with `:where (C Foldable)` bound satisfies `Foldable`.
  let mut tv_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
  tv_bounds.insert(Arc::from("C"), vec![foldable_core.clone()]);
  assert!(type_implements_trait_with(
    &TestTraitCtx,
    &CalcitTypeAnnotation::TypeVar(Arc::from("C")),
    &foldable_core,
    &tv_bounds,
  ));

  // Verify `C::Item` resolves to the exact expected item type for each Foldable container.
  let c_item = parsed.return_type;
  let cases: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = vec![
    (list_num, num.clone()),
    (set_str, str_ty),
    (
      map_tag_num,
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tag_ty, num.clone()]))),
    ),
    (opt_impl_bool, bool_ty),
    (homo_tuple_num, num),
  ];
  for (container, expected_item) in cases {
    let bindings = TypeBindings::from([(Arc::from("C"), container.clone())]);
    assert_eq!(
      c_item.substitute_type_vars(&bindings),
      expected_item,
      "C::Item via substitute_type_vars for {container:?}"
    );
    assert_eq!(
      CalcitTypeAnnotation::project_associated_type(container.clone(), EdnTag::new("Item")),
      expected_item,
      "project_associated_type(Item) for {container:?}"
    );
  }
}
