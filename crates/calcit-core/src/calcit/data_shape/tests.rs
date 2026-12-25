use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cirru_edn::EdnTag;

use super::cache::{FIELD_WRITE_CACHE, FIELD_WRITE_CACHE_ENTRIES, FIELD_WRITE_CACHE_NODES, FIELD_WRITE_GENERATION};
use super::*;
use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitEnumValue, CalcitGenericBound, CalcitImpl, CalcitList, CalcitStructDef, CalcitStructValue, CalcitTrait,
  CalcitTypeAnnotation,
};
use crate::program;

#[test]
fn nominal_paths_include_union_targets() {
  // A union of builtin members has no struct/enum node, so the union itself
  // must be reported for compiled decoders to be invalidated on reload.
  let graph = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("Scale"),
        nominal_path: Some((Arc::from("tests.shape-union"), Arc::from("Scale"))),
        members: vec![1, 2],
      },
      DataShapeNode::Number,
      DataShapeNode::List(1),
    ],
  )
  .expect("union graph");
  assert_eq!(graph.nominal_paths(), vec![(Arc::from("tests.shape-union"), Arc::from("Scale"))]);
}

#[test]
fn field_write_cache_reuses_live_annotations_and_invalidates_on_reload() {
  let _guard = program::lock_program_test_state();
  let mut definition = CalcitStructDef::from_fields(EdnTag::new("CacheBox"), vec![EdnTag::new("items")])
    .with_definition_ref("tests.shape-cache", "CacheBox");
  definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
  let first = field_write_shape(&definition, 0).expect("list shape");
  let second = field_write_shape(&definition, 0).expect("cached list shape");
  assert!(Arc::ptr_eq(&first, &second), "cloned definitions share immutable annotations");

  let mut different = definition.clone();
  different.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))]);
  let changed = field_write_shape(&different, 0).expect("different same-named schema");
  assert_ne!(first.fingerprint(), changed.fingerprint());
  program::clear_runtime_caches_for_changes(&crate::snapshot::ChangesDict::default(), false).unwrap();
  let reloaded = field_write_shape(&definition, 0).expect("reloaded shape");
  assert!(!Arc::ptr_eq(&first, &reloaded), "retained values cannot reuse a pre-reload graph");
  assert_eq!(first.fingerprint(), reloaded.fingerprint());

  let (ready_tx, ready_rx) = std::sync::mpsc::channel();
  let (reload_tx, reload_rx) = std::sync::mpsc::channel();
  std::thread::scope(|scope| {
    scope.spawn(move || {
      let before = field_write_shape(&definition, 0).unwrap();
      ready_tx.send(()).unwrap();
      reload_rx.recv().unwrap();
      let after = field_write_shape(&definition, 0).unwrap();
      assert!(!Arc::ptr_eq(&before, &after), "worker cache must also observe reload");
    });
    ready_rx.recv().unwrap();
    program::clear_runtime_caches_for_changes(&crate::snapshot::ChangesDict::default(), false).unwrap();
    reload_tx.send(()).unwrap();
  });
}

#[test]
fn field_write_cache_retries_unresolved_types_and_tracks_replaced_nominals() {
  let _guard = program::lock_program_test_state();
  let mut parent = CalcitStructDef::from_fields(EdnTag::new("CacheParent"), vec![EdnTag::new("item")]);
  parent.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.shape-cache/Child"),
    Arc::new(vec![]),
  ))]);
  assert!(field_write_shape(&parent, 0).is_none());
  let mut child = CalcitStructDef::from_fields(EdnTag::new("Child"), vec![EdnTag::new("value")]);
  child.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
  program::write_runtime_ready("tests.shape-cache", "Child", Calcit::StructDef(Arc::new(child.clone()))).unwrap();
  let number = field_write_shape(&parent, 0).expect("newly resolved nominal");
  child.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  program::write_runtime_ready("tests.shape-cache", "Child", Calcit::StructDef(Arc::new(child))).unwrap();
  let string = field_write_shape(&parent, 0).expect("replaced nested nominal");
  assert_ne!(number.fingerprint(), string.fingerprint());
}

#[test]
fn field_write_cache_tracks_entry_type_slots_and_bounds_retention() {
  let _guard = program::lock_program_test_state();
  clear_local_field_write_shapes();
  crate::calcit::clear_type_slots();
  let name: Arc<str> = Arc::from("field-write-cache-slot");
  let mut definition = CalcitStructDef::from_fields(EdnTag::new("SlotBox"), vec![EdnTag::new("item")]);
  definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeSlot(name.clone()))]);
  crate::calcit::install_entry_type_slots(HashMap::from([(name.clone(), Arc::new(CalcitTypeAnnotation::Number))]));
  let number = field_write_shape(&definition, 0).expect("number slot");
  crate::calcit::install_entry_type_slots(HashMap::from([(name.clone(), Arc::new(CalcitTypeAnnotation::String))]));
  let string = field_write_shape(&definition, 0).expect("string slot");
  crate::calcit::install_entry_type_slots(HashMap::from([(name, Arc::new(CalcitTypeAnnotation::Number))]));
  let restored = field_write_shape(&definition, 0).expect("restored number slot");
  crate::calcit::clear_type_slots();
  assert_ne!(number.fingerprint(), string.fingerprint());
  assert_eq!(number.fingerprint(), restored.fingerprint());
  assert!(field_write_shape(&definition, 0).is_none());

  let definitions = (0..FIELD_WRITE_CACHE_ENTRIES + 1)
    .map(|_| {
      let mut definition = definition.clone();
      definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
      assert!(field_write_shape(&definition, 0).is_some());
      definition
    })
    .collect::<Vec<_>>();
  FIELD_WRITE_CACHE.with(|cache| {
    let cache = cache.borrow();
    assert_eq!(cache.entries.len(), FIELD_WRITE_CACHE_ENTRIES);
    assert!(cache.nodes <= FIELD_WRITE_CACHE_NODES);
  });
  let uncached = definitions.last().unwrap();
  assert!(!Arc::ptr_eq(
    &field_write_shape(uncached, 0).unwrap(),
    &field_write_shape(uncached, 0).unwrap()
  ));
  clear_local_field_write_shapes();
  FIELD_WRITE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    cache.generation = FIELD_WRITE_GENERATION.load(Ordering::Acquire);
    cache.nodes = FIELD_WRITE_CACHE_NODES;
  });
  assert!(field_write_shape(uncached, 0).is_some(), "node budget does not disable validation");
  FIELD_WRITE_CACHE.with(|cache| assert!(cache.borrow().entries.is_empty()));
  clear_local_field_write_shapes();
}

#[test]
fn field_write_cache_reclaims_expired_annotations_before_admission() {
  let _guard = program::lock_program_test_state();
  clear_local_field_write_shapes();
  let definitions = (0..FIELD_WRITE_CACHE_ENTRIES)
    .map(|_| {
      let mut definition = CalcitStructDef::from_fields(EdnTag::new("Temporary"), vec![EdnTag::new("items")]);
      definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
      assert!(field_write_shape(&definition, 0).is_some());
      definition
    })
    .collect::<Vec<_>>();
  let retained = definitions[0].clone();
  let retained_shape = field_write_shape(&retained, 0).unwrap();
  drop(definitions);
  FIELD_WRITE_CACHE.with(|cache| assert_eq!(cache.borrow().entries.len(), FIELD_WRITE_CACHE_ENTRIES));

  let mut fresh = retained.clone();
  fresh.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))]);
  let shape = field_write_shape(&fresh, 0).unwrap();
  assert!(Arc::ptr_eq(&shape, &field_write_shape(&fresh, 0).unwrap()));
  assert!(Arc::ptr_eq(&retained_shape, &field_write_shape(&retained, 0).unwrap()));
  FIELD_WRITE_CACHE.with(|cache| {
    let cache = cache.borrow();
    assert_eq!(cache.entries.len(), 2, "only live definitions should remain");
    assert_eq!(cache.nodes, retained_shape.nodes.len() + shape.nodes.len());
  });
  clear_local_field_write_shapes();
}

fn phantom_box() -> Arc<CalcitStructDef> {
  Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("PhantomBox"),
    fields: Arc::new(vec![]),
    declaration_fields: None,
    field_types: Arc::new(vec![]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  })
}

#[test]
fn fingerprint_includes_nominal_type_arguments_even_when_fields_do_not() {
  let nominal = phantom_box();
  let number = DataShapeGraph::build(
    &CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
    "tests.shape",
  )
  .expect("number shape");
  let string = DataShapeGraph::build(
    &CalcitTypeAnnotation::Struct(nominal, Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)])),
    "tests.shape",
  )
  .expect("string shape");

  assert_ne!(number.fingerprint(), string.fingerprint());
}

#[test]
fn rejects_invalid_child_references() {
  let error = DataShapeGraph::from_nodes(0, vec![DataShapeNode::List(1)]).expect_err("missing child must fail");
  assert!(error.to_string().contains("missing child #1"));
}

#[test]
fn rejects_dynamic_and_incomplete_generic_types() {
  let dynamic = DataShapeGraph::build(&CalcitTypeAnnotation::Dynamic, "tests.shape").expect_err("dynamic must fail");
  assert!(dynamic.to_string().contains("Dynamic is forbidden"));

  let generic = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Box"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(Vec::<CalcitGenericBound>::new()),
    impls: vec![],
  });
  let incomplete = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(generic, Arc::new(vec![])), "tests.shape")
    .expect_err("missing generic argument must fail");
  assert!(incomplete.to_string().contains("expected 1 generic argument"));
}

#[test]
fn rejects_recursive_type_slots() {
  crate::calcit::clear_type_slots();
  let name: Arc<str> = Arc::from("data-shape-recursive-slot");
  crate::calcit::install_entry_type_slots(HashMap::from([(
    name.clone(),
    Arc::new(CalcitTypeAnnotation::TypeSlot(name.clone())),
  )]));
  let error = DataShapeGraph::build(&CalcitTypeAnnotation::TypeSlot(name), "tests.shape")
    .expect_err("recursive slot must fail without overflowing the stack");
  crate::calcit::clear_type_slots();

  assert!(error.to_string().contains("recursive type slot"), "unexpected error: {error}");
}

#[test]
fn rejects_structurally_equal_but_distinct_nominal_declarations() {
  let nominal = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Point"), vec![]));
  let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(nominal, Arc::new(vec![])), "tests.shape").expect("point shape");
  let impostor = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Point"), vec![]));
  let struct_value = Calcit::Struct(CalcitStructValue::from_values(impostor, vec![]));

  let error = shape
    .validate_value(&struct_value)
    .expect_err("distinct struct declaration must fail");
  assert!(error.message.contains("expected nominal struct"), "unexpected error: {error}");

  let enum_prototype = || {
    CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("Outcome"), vec![EdnTag::new("none")])),
      vec![Calcit::List(Arc::new(CalcitList::default()))],
    )
  };
  let nominal = Arc::new(CalcitEnumDef::from_struct(enum_prototype()).expect("outcome enum"));
  let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(nominal, Arc::new(vec![])), "tests.shape").expect("outcome shape");
  let impostor = Arc::new(CalcitEnumDef::from_struct(enum_prototype()).expect("impostor outcome enum"));
  let enum_value = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
    extra: vec![].into(),
    sum_type: Some(impostor),
  });

  let error = shape.validate_value(&enum_value).expect_err("distinct enum declaration must fail");
  assert!(error.message.contains("expected nominal enum"), "unexpected error: {error}");
}

#[test]
fn qualified_nominal_shapes_accept_clones_but_reject_stale_schema_reloads() {
  let nominal = Arc::new(CalcitStructDef::from_fields(EdnTag::new("User"), vec![]).with_definition_ref("app.models", "User"));
  let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(vec![])), "tests.shape")
    .expect("qualified user shape");
  let cloned_value = Calcit::Struct(CalcitStructValue::from_values(Arc::new(nominal.as_ref().clone()), vec![]));
  shape
    .validate_value(&cloned_value)
    .expect("a clone of the same qualified declaration and schema remains the same data type");

  let mut reloaded = CalcitStructDef::from_fields(EdnTag::new("User"), vec![EdnTag::new("name")]);
  reloaded.definition_ref = Some(Arc::from("app.models/User"));
  reloaded.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let stale_value = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(reloaded),
    vec![Calcit::Str(Arc::from("Ada"))],
  ));
  let error = shape
    .validate_value(&stale_value)
    .expect_err("a changed schema must invalidate the old shape proof");
  assert!(error.message.contains("expected nominal struct"), "unexpected error: {error}");
}

#[test]
fn enforces_generic_where_bounds_while_deriving() {
  let marker = Arc::new(CalcitTrait::new(EdnTag::new("DataMarker"), vec![], vec![]));
  let bounded = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("MarkedBox"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![marker.clone()]),
    }]),
    impls: vec![],
  });

  let rejected = DataShapeGraph::build(
    &CalcitTypeAnnotation::Struct(bounded.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
    "tests.shape",
  )
  .expect_err("Number does not implement the nominal marker trait");
  assert!(rejected.to_string().contains("does not satisfy"));

  let mut marked_value = CalcitStructDef::from_fields(EdnTag::new("MarkedValue"), vec![]);
  marked_value.impls.push(Arc::new(CalcitImpl {
    name: EdnTag::new("MarkedValueDataMarker"),
    origin: Some(marker),
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  }));
  DataShapeGraph::build(
    &CalcitTypeAnnotation::Struct(
      bounded,
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Struct(
        Arc::new(marked_value),
        Arc::new(vec![]),
      ))]),
    ),
    "tests.shape",
  )
  .expect("nominal marker implementation should satisfy the bound");
}

#[test]
fn ffi_resource_data_shape_enforces_non_serializable_and_runtime_lease_invariants() {
  use std::sync::atomic::AtomicUsize;

  static RELEASES: AtomicUsize = AtomicUsize::new(0);
  extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
    RELEASES.fetch_add(1, Ordering::SeqCst);
    0
  }

  let regex_struct = Arc::new(CalcitStructDef {
    definition_ref: Some(Arc::from("regex.core/Regex")),
    name: EdnTag::new("Regex"),
    fields: Arc::new(vec![EdnTag::new("source"), EdnTag::new("handle")]),
    declaration_fields: None,
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::FfiResource),
    ]),
    field_defaults: Arc::new(vec![None, None]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let regex_type = CalcitTypeAnnotation::Struct(regex_struct, Arc::new(vec![]));

  // Closed EDN parsing and map encoding must reject FfiResource (non-serializable).
  assert!(
    DataShapeGraph::build(&CalcitTypeAnnotation::FfiResource, "regex.core")
      .expect_err("closed EDN shape must reject FfiResource")
      .to_string()
      .contains("non-serializable")
  );
  assert!(
    DataShapeGraph::build(&regex_type, "regex.core")
      .expect_err("closed EDN shape must reject struct with FfiResource field")
      .to_string()
      .contains("non-serializable")
  );
  assert!(
    DataShapeGraph::build_for_encode(&CalcitTypeAnnotation::FfiResource, "regex.core")
      .expect_err("encode-map-as shape must reject FfiResource")
      .to_string()
      .contains("non-serializable")
  );
  assert!(
    DataShapeGraph::build_for_encode(&regex_type, "regex.core")
      .expect_err("encode-map-as shape must reject struct with FfiResource field")
      .to_string()
      .contains("non-serializable")
  );

  // Open runtime decode shape accepts genuine NativeFfiResource and rejects everything else.
  let open_shape =
    DataShapeGraph::build_open(&CalcitTypeAnnotation::FfiResource, "regex.core").expect("open runtime shape should accept FfiResource");
  assert!(open_shape.validate_value(&Calcit::new_str("not-a-resource")).is_err());
  assert!(open_shape.validate_value(&Calcit::Nil).is_err());
  let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(42usize));
  let plain_err = open_shape
    .validate_value(&plain_anyref)
    .expect_err("non-resource AnyRef must be rejected");
  assert!(plain_err.message.contains("expected ffi-resource, got any-ref"));

  let before = RELEASES.load(Ordering::SeqCst);
  {
    let resource = Calcit::AnyRef(
      crate::wasm::ffi_abi::new_test_resource_anyref("regex_test_lib", 11, 2, release_stub).expect("create test resource"),
    );
    open_shape.validate_value(&resource).expect("genuine resource must validate");
    assert!(crate::calcit::value_matches_type_annotation(
      &resource,
      &CalcitTypeAnnotation::FfiResource
    ));
    assert!(!crate::calcit::value_matches_type_annotation(
      &plain_anyref,
      &CalcitTypeAnnotation::FfiResource
    ));
  }
  assert_eq!(
    RELEASES.load(Ordering::SeqCst),
    before + 1,
    "dropping final FfiResource lease must trigger release exactly once"
  );
}

#[test]
fn build_open_expands_deftype_alias_through_bound_type_slot() {
  let _guard = program::lock_program_test_state();
  let mut file = crate::program::ProgramFileData {
    import_map: HashMap::new(),
    defs: HashMap::new(),
  };
  let alias_code = cirru_parser::parse("deftype PluginState (Map Tag Bool)")
    .expect("alias parses")
    .remove(0);
  let alias_calcit = crate::data::cirru::code_to_calcit(&alias_code, "app.schema", "PluginState", vec![]).expect("calcit parses");
  file.defs.insert(
    Arc::from("PluginState"),
    crate::program::ProgramDefEntry {
      tags: HashSet::new(),
      code: alias_calcit,
      schema: crate::calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
      ffi: None,
    },
  );
  crate::program::PROGRAM_CODE_DATA
    .write()
    .expect("write program")
    .insert(Arc::from("app.schema"), file);

  crate::calcit::clear_type_slots();
  crate::calcit::install_entry_type_slots(HashMap::from([(
    Arc::from("plugin-state"),
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("app.schema/PluginState"), Arc::new(vec![]))),
  )]));

  let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::TypeSlot(Arc::from("plugin-state")), "alerts.core")
    .expect("bound TypeSlot targeting a deftype alias must build a decoder DataShapeGraph");
  let valid = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("open"), Calcit::Bool(true)));
  let invalid = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("open"), Calcit::new_str("bad")));
  shape.validate_value(&valid).expect("bool value matches PluginState");
  assert!(shape.validate_value(&invalid).is_err(), "string value must fail PluginState check");

  crate::calcit::clear_type_slots();
}

#[test]
fn union_with_ffi_resource_enforces_open_decode_only_and_release() {
  use crate::calcit::CalcitUnionDef;
  use std::sync::atomic::AtomicUsize;

  static RELEASES: AtomicUsize = AtomicUsize::new(0);
  extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
    RELEASES.fetch_add(1, Ordering::SeqCst);
    0
  }

  let _guard = program::lock_program_test_state();
  let info = Arc::new(crate::calcit::CalcitSymbolInfo {
    at_ns: Arc::from("regex.core"),
    at_def: Arc::from("PatternHandle"),
  });
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: info.clone(),
    location: None,
  };
  let union_def = CalcitUnionDef::new(EdnTag::new("PatternHandle"), vec![sym("String"), sym("FfiResource")])
    .with_definition_ref("regex.core", "PatternHandle");
  crate::program::PROGRAM_CODE_DATA.write().expect("write program").insert(
    Arc::from("regex.core"),
    crate::program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("PatternHandle"),
        crate::program::ProgramDefEntry {
          tags: HashSet::new(),
          code: Calcit::UnionDef(Arc::new(union_def)),
          schema: crate::calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );

  let union_ty = CalcitTypeAnnotation::TypeRef(Arc::from("regex.core/PatternHandle"), Arc::new(vec![]));
  assert!(
    DataShapeGraph::build(&union_ty, "regex.core")
      .expect_err("closed EDN shape must reject PatternHandle with FfiResource")
      .to_string()
      .contains("non-serializable")
  );
  assert!(
    DataShapeGraph::build_for_encode(&union_ty, "regex.core")
      .expect_err("encode-map-as shape must reject PatternHandle with FfiResource")
      .to_string()
      .contains("non-serializable")
  );

  let open_shape = DataShapeGraph::build_open(&union_ty, "regex.core").expect("open shape must accept PatternHandle");
  open_shape
    .validate_value(&Calcit::new_str("abc"))
    .expect("String member must validate");
  assert!(open_shape.validate_value(&Calcit::Number(1.0)).is_err());
  let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(99usize));
  assert!(
    open_shape.validate_value(&plain_anyref).is_err(),
    "unmanaged AnyRef must not pass PatternHandle open decode"
  );

  let before = RELEASES.load(Ordering::SeqCst);
  {
    let resource = Calcit::AnyRef(
      crate::wasm::ffi_abi::new_test_resource_anyref("regex_union_lib", 17, 1, release_stub).expect("create test resource"),
    );
    open_shape
      .validate_value(&resource)
      .expect("genuine FfiResource lease must validate in PatternHandle");
  }
  assert_eq!(
    RELEASES.load(Ordering::SeqCst),
    before + 1,
    "dropping final FfiResource lease from PatternHandle decode must release once"
  );

  crate::program::PROGRAM_CODE_DATA
    .write()
    .expect("cleanup program")
    .remove("regex.core");
}

#[test]
fn build_open_rejects_nested_option_hidden_behind_deftype_alias() {
  let _guard = program::lock_program_test_state();
  let option_prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("Option"),
      vec![EdnTag::new("none"), EdnTag::new("some")],
    )),
    vec![
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
    ],
  );
  let option_def = Arc::new(
    CalcitEnumDef::from_struct(option_prototype)
      .expect("option enum")
      .with_definition_ref("calcit.core", "Option"),
  );
  let prev_core_opt = program::lookup_runtime_ready("calcit.core", "Option");
  program::write_runtime_ready("calcit.core", "Option", Calcit::EnumDef(option_def)).expect("register core Option");

  let mut file = crate::program::ProgramFileData {
    import_map: HashMap::new(),
    defs: HashMap::new(),
  };
  let alias_code = cirru_parser::parse("deftype MaybeNum (Option Number)")
    .expect("alias parses")
    .remove(0);
  let alias_calcit = crate::data::cirru::code_to_calcit(&alias_code, "app.opt-alias", "MaybeNum", vec![]).expect("calcit parses");
  file.defs.insert(
    Arc::from("MaybeNum"),
    crate::program::ProgramDefEntry {
      tags: HashSet::new(),
      code: alias_calcit,
      schema: crate::calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
      ffi: None,
    },
  );
  crate::program::PROGRAM_CODE_DATA
    .write()
    .expect("write program")
    .insert(Arc::from("app.opt-alias"), file);

  let nested_via_alias = CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("app.opt-alias/MaybeNum"),
      Arc::new(vec![]),
    ))]),
  );
  let err = DataShapeGraph::build_open(&nested_via_alias, "app.opt-alias")
    .expect_err("Option<AliasToOption> must be rejected identically to Option<Option<T>>");
  assert!(
    err
      .to_string()
      .contains("nested Option<Option<T>> is not supported by decode-map-as"),
    "unexpected error: {err}"
  );
  assert!(
    DataShapeGraph::build_for_edn_encode(&nested_via_alias, "app.opt-alias").is_err(),
    "format-cirru-edn-as must also reject nested Option<Option<T>>"
  );
  let legacy_decode_shape = DataShapeGraph::build_for_edn_decode(&nested_via_alias, "app.opt-alias")
    .expect("try-parse-cirru-edn-as must preserve legacy explicit nested Option<Option<T>> decoding");
  assert!(
    matches!(legacy_decode_shape.nodes[legacy_decode_shape.root], DataShapeNode::Enum { .. }),
    "outer Option of legacy nested Option<Option<T>> must use explicit Enum shape"
  );

  crate::program::PROGRAM_CODE_DATA
    .write()
    .expect("cleanup program")
    .remove("app.opt-alias");
  if let Some(prev) = prev_core_opt {
    let _ = program::write_runtime_ready("calcit.core", "Option", prev);
  }
}

#[test]
fn build_for_edn_encode_rejects_nil_admitting_option_and_ambiguous_union_arms() {
  let option_prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("Option"),
      vec![EdnTag::new("none"), EdnTag::new("some")],
    )),
    vec![
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
    ],
  );
  let option_def = Arc::new(
    CalcitEnumDef::from_struct(option_prototype)
      .expect("option enum")
      .with_definition_ref("calcit.core", "Option"),
  );
  let edn_prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("EdnValue"), vec![EdnTag::new("nil")])),
    vec![Calcit::List(Arc::new(CalcitList::default()))],
  );
  let edn_def = Arc::new(
    CalcitEnumDef::from_struct(edn_prototype)
      .expect("EdnValue enum")
      .with_definition_ref("calcit.core", "EdnValue"),
  );
  let flag_prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("Flag"), vec![EdnTag::new("ready")])),
    vec![Calcit::List(Arc::new(CalcitList::default()))],
  );
  let flag_def = Arc::new(CalcitEnumDef::from_struct(flag_prototype).expect("Flag enum"));
  let empty_struct = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Empty"), vec![]));
  let non_empty_struct = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Item"), vec![EdnTag::new("id")]));

  // 1. Option<EdnValue> is rejected for format-cirru-edn-as.
  let opt_ev = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::MapOption {
        nominal: option_def.clone(),
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("Option"))),
        inner: 1,
      },
      DataShapeNode::Enum {
        nominal: edn_def,
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("EdnValue"))),
        type_args: vec![].into(),
        variants: vec![(EdnTag::new("nil"), vec![])],
      },
    ],
  )
  .expect("build Option<EdnValue> graph");
  assert!(
    opt_ev.validate_edn_encode_representable().is_err(),
    "Option<EdnValue> must be rejected by validate_edn_encode_representable"
  );

  // 2. Union(Map Number Number, Empty) is rejected because both emit `{}`.
  let map_vs_empty = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("MapOrEmpty"),
        nominal_path: None,
        members: vec![1, 3],
      },
      DataShapeNode::Map { key: 2, value: 2 },
      DataShapeNode::Number,
      DataShapeNode::Struct {
        nominal: empty_struct,
        nominal_path: None,
        type_args: vec![].into(),
        fields: vec![],
      },
    ],
  )
  .expect("MapOrEmpty graph");
  assert!(
    map_vs_empty.validate_edn_encode_representable().is_err(),
    "Map Number Number + zero-field Struct must be rejected"
  );

  // 3. Union(Map Number Number, Item(:id String)) remains valid.
  let map_vs_item = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("MapOrItem"),
        nominal_path: None,
        members: vec![1, 3],
      },
      DataShapeNode::Map { key: 2, value: 2 },
      DataShapeNode::Number,
      DataShapeNode::Struct {
        nominal: non_empty_struct,
        nominal_path: None,
        type_args: vec![].into(),
        fields: vec![(EdnTag::new("id"), 4)],
      },
      DataShapeNode::String,
    ],
  )
  .expect("MapOrItem graph");
  map_vs_item
    .validate_edn_encode_representable()
    .expect("Map Number Number + required-field Struct must remain allowed");

  // 4. Union(Option Tag, Flag(:ready)) is rejected, while Union(Option Number, Flag(:ready)) is valid.
  let opt_tag_vs_flag = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("OptTagOrFlag"),
        nominal_path: None,
        members: vec![1, 3],
      },
      DataShapeNode::MapOption {
        nominal: option_def.clone(),
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("Option"))),
        inner: 2,
      },
      DataShapeNode::Tag,
      DataShapeNode::Enum {
        nominal: flag_def.clone(),
        nominal_path: None,
        type_args: vec![].into(),
        variants: vec![(EdnTag::new("ready"), vec![])],
      },
    ],
  )
  .expect("OptTagOrFlag graph");
  assert!(
    opt_tag_vs_flag.validate_edn_encode_representable().is_err(),
    "Option Tag + zero-payload Enum must be rejected"
  );

  let opt_num_vs_flag = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("OptNumOrFlag"),
        nominal_path: None,
        members: vec![1, 3],
      },
      DataShapeNode::MapOption {
        nominal: option_def,
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("Option"))),
        inner: 2,
      },
      DataShapeNode::Number,
      DataShapeNode::Enum {
        nominal: flag_def,
        nominal_path: None,
        type_args: vec![].into(),
        variants: vec![(EdnTag::new("ready"), vec![])],
      },
    ],
  )
  .expect("OptNumOrFlag graph");
  opt_num_vs_flag
    .validate_edn_encode_representable()
    .expect("Option Number + zero-payload Enum must remain allowed");
}

#[test]
fn codec_derive_errors_include_nested_field_variant_path_and_fix_hints() {
  // 1. Nested Ref inside Struct field -> Map<value> in Cirru EDN encoder.
  let app_state = Arc::new(CalcitStructDef {
    name: EdnTag::new("AppState"),
    fields: Arc::new(vec![EdnTag::new("cache")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Ref(
        Arc::new(CalcitTypeAnnotation::Number),
        crate::calcit::FnOpenReasonNote(None),
      )),
    ))]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: Some(Arc::from("app.codec/AppState")),
    impls: vec![],
  });
  let ref_err = DataShapeGraph::build_for_edn_encode(&CalcitTypeAnnotation::Struct(app_state, Arc::new(vec![])), "app.codec")
    .expect_err("Ref inside struct field map value must be rejected");
  assert!(
    ref_err.to_string().contains("(at AppState.:cache -> Map<value>)"),
    "expected nested field/map path, got: {ref_err}"
  );
  assert!(
    ref_err.hint().is_some_and(|h| h.contains("deref Ref<T>")),
    "expected actionable Ref hint, got: {:?}",
    ref_err.hint()
  );

  // 2. Nested Dynamic inside Enum variant payload in Cirru EDN decoder.
  let payload_prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("Payload"),
      vec![EdnTag::new("ok"), EdnTag::new("raw")],
    )),
    vec![
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Tag(EdnTag::new("string"))]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Tag(EdnTag::new("dynamic"))]))),
    ],
  );
  let payload_enum = Arc::new(CalcitEnumDef::from_struct(payload_prototype).expect("Payload enum"));
  let dyn_err = DataShapeGraph::build_for_edn_decode(&CalcitTypeAnnotation::Enum(payload_enum, Arc::new(vec![])), "app.codec")
    .expect_err("Dynamic inside enum variant must be rejected");
  assert!(
    dyn_err.to_string().contains("(at Payload:::raw)"),
    "expected enum variant path, got: {dyn_err}"
  );
  assert!(
    dyn_err
      .hint()
      .is_some_and(|h| h.contains("narrow Dynamic") && h.contains("EdnValue")),
    "expected actionable Dynamic hint, got: {:?}",
    dyn_err.hint()
  );

  // 3. Nested Unit and FfiResource inside Struct fields.
  let unit_struct = Arc::new(CalcitStructDef {
    name: EdnTag::new("Wrapper"),
    fields: Arc::new(vec![EdnTag::new("flag")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Unit)]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: Some(Arc::from("app.codec/Wrapper")),
    impls: vec![],
  });
  let unit_err = DataShapeGraph::build_for_edn_encode(&CalcitTypeAnnotation::Struct(unit_struct, Arc::new(vec![])), "app.codec")
    .expect_err("Unit inside struct field must be rejected");
  assert!(
    unit_err.to_string().contains("(at Wrapper.:flag)"),
    "expected struct field path, got: {unit_err}"
  );
  assert!(
    unit_err.hint().is_some_and(|h| h.contains("replace Unit (&unit)")),
    "expected actionable Unit hint, got: {:?}",
    unit_err.hint()
  );

  let res_struct = Arc::new(CalcitStructDef {
    name: EdnTag::new("Holder"),
    fields: Arc::new(vec![EdnTag::new("handle")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::FfiResource)]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: Some(Arc::from("app.codec/Holder")),
    impls: vec![],
  });
  let res_err = DataShapeGraph::build_for_edn_encode(&CalcitTypeAnnotation::Struct(res_struct, Arc::new(vec![])), "app.codec")
    .expect_err("FfiResource inside struct field must be rejected");
  assert!(
    res_err.to_string().contains("(at Holder.:handle)"),
    "expected struct field path, got: {res_err}"
  );
  assert!(
    res_err.hint().is_some_and(|h| h.contains("FfiResource")),
    "expected actionable FfiResource hint, got: {:?}",
    res_err.hint()
  );

  // 4. Colliding Union nested inside Struct field reports path and Enum hint.
  let env_struct = Arc::new(CalcitStructDef {
    name: EdnTag::new("Envelope"),
    fields: Arc::new(vec![EdnTag::new("body")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Dynamic)]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: Some(Arc::from("app.codec/Envelope")),
    impls: vec![],
  });
  let nested_collision = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Struct {
        nominal: env_struct,
        nominal_path: Some((Arc::from("app.codec"), Arc::from("Envelope"))),
        type_args: vec![].into(),
        fields: vec![(EdnTag::new("body"), 1)],
      },
      DataShapeNode::Union {
        name: Arc::from("Ambiguous"),
        nominal_path: None,
        members: vec![2, 3],
      },
      DataShapeNode::Number,
      DataShapeNode::Number,
    ],
  )
  .expect("Envelope graph");
  let union_err = nested_collision
    .validate_edn_encode_representable()
    .expect_err("colliding nested union must be rejected");
  assert!(
    union_err.to_string().contains("(at Envelope.:body)"),
    "expected nested union field path, got: {union_err}"
  );
  assert!(
    union_err.hint().is_some_and(|h| h.contains("tagged nominal Enum")),
    "expected actionable union hint, got: {:?}",
    union_err.hint()
  );

  // 5. Non-String/Tag Map key inside Struct field in JSON codec.
  let json_doc = Arc::new(CalcitStructDef {
    name: EdnTag::new("JsonDoc"),
    fields: Arc::new(vec![EdnTag::new("index")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::String),
    ))]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: Some(Arc::from("app.codec/JsonDoc")),
    impls: vec![],
  });
  let json_err = DataShapeGraph::build_for_json(&CalcitTypeAnnotation::Struct(json_doc, Arc::new(vec![])), "app.codec")
    .expect_err("Number-keyed Map inside JSON struct must be rejected");
  assert!(
    json_err.to_string().contains("(at JsonDoc.:index)"),
    "expected JSON struct field path, got: {json_err}"
  );
  assert!(
    json_err.hint().is_some_and(|h| h.contains("String or Tag keys")),
    "expected actionable JSON map key hint, got: {:?}",
    json_err.hint()
  );
}
