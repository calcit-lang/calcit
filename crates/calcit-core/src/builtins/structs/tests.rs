use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use super::*;
use crate::calcit::{
  Calcit, CalcitErrKind, CalcitGenericBound, CalcitImpl, CalcitList, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitTrait,
  CalcitTypeAnnotation,
};

fn dyn_fn_trait(name: &str, methods: &[&str]) -> CalcitTrait {
  CalcitTrait::new_runtime(
    EdnTag::new(name),
    methods.iter().map(|method| EdnTag::new(*method)).collect(),
    methods.iter().map(|_| Arc::new(CalcitTypeAnnotation::DynFn)).collect(),
  )
}

fn impl_pair(name: &str, value: Calcit) -> Calcit {
  Calcit::from(vec![Calcit::tag(name), value])
}

fn callable_proc() -> Calcit {
  Calcit::Proc(CalcitProc::NativeResetGenSymIndex)
}

#[test]
fn type_def_constructors_require_tag_names_and_enum_variants() {
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("tests.structs"),
      at_def: Arc::from("test"),
    }),
    location: None,
  };

  // `&struct-def:new`, `&enum-def:new`, and `&union-def:new` declare `Fn Tag ...`
  // and macros emit `turn-tag name`; runtime must reject Symbol names consistently.
  let struct_err = new_struct(&[sym("Point")]).expect_err("Symbol name must be rejected by &struct-def:new");
  assert_eq!(struct_err.kind, CalcitErrKind::Type);
  assert!(struct_err.msg.contains("expects a tag name"), "unexpected: {struct_err}");
  assert!(new_struct(&[Calcit::tag("Point")]).is_ok());

  let enum_err =
    new_enum(&[sym("Color"), Calcit::from(vec![Calcit::tag("red")])]).expect_err("Symbol name must be rejected by &enum-def:new");
  assert_eq!(enum_err.kind, CalcitErrKind::Type);
  assert!(enum_err.msg.contains("expects a tag name"), "unexpected: {enum_err}");
  assert!(new_enum(&[Calcit::tag("Color"), Calcit::from(vec![Calcit::tag("red")])]).is_ok());

  // Passing generics metadata without any variant must still be rejected as an arity error.
  let generics = Calcit::from(vec![Calcit::Proc(CalcitProc::List), sym("T")]);
  let missing_variant_err =
    new_enum(&[Calcit::tag("Empty"), generics]).expect_err("generics without variants must be rejected by &enum-def:new");
  assert_eq!(missing_variant_err.kind, CalcitErrKind::Arity);
  assert!(
    missing_variant_err.msg.contains("at least one variant"),
    "unexpected: {missing_variant_err}"
  );

  let union_err = new_union(&[sym("Val"), sym("String"), sym("Number")]).expect_err("Symbol name must be rejected by &union-def:new");
  assert_eq!(union_err.kind, CalcitErrKind::Type);
  assert!(union_err.msg.contains("expects a tag name"), "unexpected: {union_err}");
  assert!(new_union(&[Calcit::tag("Val"), sym("String"), sym("Number")]).is_ok());
}

#[test]
fn struct_fields_report_malformed_compact_types() {
  let field = |code: &str| {
    let type_form = crate::data::cirru::code_to_calcit(&cirru_parser::parse(code).unwrap()[0], "app.main", "main!", vec![]).unwrap();
    Calcit::from(vec![Calcit::tag("x"), type_form])
  };
  for code in ["quote $ List number", "quote $ list Number"] {
    let error = new_struct(&[Calcit::tag("Foo"), field(code)]).expect_err(code);
    assert_eq!(error.code(), Some("E_SYNTAX"), "unexpected error: {error}");
    assert!(error.location.is_some(), "{code}: error should carry the field location");
  }
  let Calcit::StructDef(def) = new_struct(&[Calcit::tag("Foo"), field("quote $ List Number")]).expect("compact field type") else {
    panic!("expected a struct definition");
  };
  assert!(
    matches!(def.field_types[0].as_ref(), CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number))
  );
}

#[test]
fn struct_field_defaults_accept_only_matching_literals() {
  let code =
    |text: &str| crate::data::cirru::code_to_calcit(&cirru_parser::parse(text).unwrap()[0], "app.main", "main!", vec![]).unwrap();
  let field = |type_code: &str, default_code: &str| {
    Calcit::from(vec![
      Calcit::tag("x"),
      code(type_code),
      // `defstruct` passes the default form quoted.
      code(&format!("quote {default_code}")),
    ])
  };
  for (type_code, default_code, expected) in [
    ("quote Number", "8080", Calcit::Number(8080.0)),
    ("quote String", "|guest", Calcit::Str("guest".into())),
    ("quote Tag", ":read", Calcit::tag("read")),
    ("quote Bool", "false", Calcit::Bool(false)),
    ("quote $ List String", "([])", Calcit::from(vec![])),
    ("quote Dynamic", "({})", Calcit::Map(Default::default())),
  ] {
    let Calcit::StructDef(def) = new_struct(&[Calcit::tag("Foo"), field(type_code, default_code)]).expect(default_code) else {
      panic!("expected a struct definition");
    };
    assert_eq!(def.field_default(0), Some(&expected), "{default_code}");
  }
  for (type_code, default_code) in [("quote Number", "|x"), ("quote Number", "(+ 1 2)"), ("quote $ Option Number", "1")] {
    let error = new_struct(&[Calcit::tag("Foo"), field(type_code, default_code)]).expect_err(default_code);
    assert!(error.to_string().contains("invalid default"), "unexpected error: {error}");
  }
}

fn indexed_struct_fixture() -> Calcit {
  Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("Point"),
      vec![EdnTag::new("x"), EdnTag::new("y")],
    )),
    vec![Calcit::Number(1.0), Calcit::Number(2.0)],
  ))
}

#[test]
fn struct_origin_match_rejects_stale_data_schemas() {
  // Host values and hot reload can retain an owner while changing its schema;
  // ordinary Calcit constructors cannot manufacture that historical state.
  let mut definition =
    CalcitStructDef::from_fields(EdnTag::new("Point"), vec![EdnTag::new("x")]).with_definition_ref("tests.struct-origin", "Point");
  definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
  let value = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(definition.clone()),
    vec![Calcit::Number(1.0)],
  ));
  assert_eq!(
    matches(&[value.clone(), Calcit::StructDef(Arc::new(definition.clone()))]).unwrap(),
    Calcit::Bool(true)
  );
  let mut changed_type = definition.clone();
  changed_type.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let mut changed_layout = definition.clone();
  changed_layout.fields = Arc::new(vec![EdnTag::new("y")]);
  let mut changed_owner = definition.clone();
  changed_owner.definition_ref = Some(Arc::from("tests.other/Point"));
  for stale in [changed_type, changed_layout, changed_owner] {
    assert_eq!(
      matches(&[value.clone(), Calcit::StructDef(Arc::new(stale))]).unwrap(),
      Calcit::Bool(false)
    );
  }
  let Calcit::Impl(marker) = new_impl(&[Calcit::Trait(Arc::new(dyn_fn_trait("OriginMarker", &[])))]).unwrap() else {
    panic!("marker must be an impl");
  };
  let mut decorated = definition.clone();
  decorated.impls.push(marker);
  assert_eq!(
    matches(&[value.clone(), Calcit::StructDef(Arc::new(decorated))]).unwrap(),
    Calcit::Bool(true)
  );
  let mut ownerless = definition.clone();
  ownerless.definition_ref = None;
  let unbound_value = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(ownerless.clone()),
    vec![Calcit::Number(1.0)],
  ));
  assert_eq!(
    matches(&[unbound_value, Calcit::StructDef(Arc::new(definition))]).unwrap(),
    Calcit::Bool(false)
  );
  assert_eq!(
    matches(&[value, Calcit::StructDef(Arc::new(ownerless))]).unwrap(),
    Calcit::Bool(true)
  );
}

#[test]
fn required_recursive_field_returns_a_type_error_without_recursing() {
  let struct_def = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("RequiredNode"),
    fields: Arc::new(vec![EdnTag::new("next")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("RequiredNode"),
      Arc::new(vec![]),
    ))]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };

  let err = call_struct(&[Calcit::StructDef(Arc::new(struct_def)), Calcit::tag("next"), Calcit::Nil])
    .expect_err("a required recursive field must reject nil instead of recursing");

  assert!(err.msg.contains("expects type `'RequiredNode`"), "unexpected error: {err:?}");
}

#[test]
fn struct_field_validation_expands_schema_aliases() {
  use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

  let _guard = lock_program_test_state();
  PROGRAM_CODE_DATA.write().expect("seed Items alias").insert(
    Arc::from("tests.struct-alias"),
    ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("Items"),
        ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::Unit,
          schema: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  let box_def = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("tests.struct-alias/Box")),
    name: EdnTag::new("Box"),
    fields: Arc::new(vec![EdnTag::new("items")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("tests.struct-alias/Items"),
      Arc::new(vec![]),
    ))]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };

  let result = call_struct(&[
    Calcit::StructDef(Arc::new(box_def)),
    Calcit::tag("items"),
    Calcit::List(Arc::new(CalcitList::default())),
  ])
  .expect("a List value should satisfy its schema alias in a Struct field");
  assert!(matches!(result, Calcit::Struct(_)));
}

#[test]
fn struct_get_rejects_missing_fields_instead_of_returning_nil() {
  let struct_value = indexed_struct_fixture();
  let err = get(&[struct_value, Calcit::tag("missing")]).expect_err("missing struct field must not become nil");

  assert_eq!(err.kind, CalcitErrKind::Type);
  assert!(err.msg.contains("does not define field `:missing`"), "unexpected error: {err:?}");
}

#[test]
fn indexed_struct_updates_reject_stale_field_tags() {
  let struct_value = indexed_struct_fixture();
  let assoc_error = struct_assoc_at(&[struct_value.clone(), Calcit::Number(0.0), Calcit::tag("y"), Calcit::Number(3.0)])
    .expect_err("stale assoc tag must fail");
  assert!(assoc_error.msg.contains("expects field `:x`"));

  let with_error =
    struct_with_at(&[struct_value, Calcit::Number(1.0), Calcit::tag("x"), Calcit::Number(3.0)]).expect_err("stale with tag must fail");
  assert!(with_error.msg.contains("expects field `:y`"));
}

#[test]
fn indexed_struct_reads_validate_indices_and_field_tags() {
  let struct_value = indexed_struct_fixture();
  let stale = struct_nth(&[struct_value.clone(), Calcit::Number(0.0), Calcit::tag("y")]).expect_err("stale read tag must fail");
  assert!(stale.msg.contains("expects field `:x`"));

  let invalid =
    struct_nth(&[struct_value.clone(), Calcit::Number(0.5), Calcit::tag("x")]).expect_err("fractional read index must fail");
  assert!(invalid.msg.contains("non-negative integer index"));

  assert_eq!(
    struct_nth(&[struct_value, Calcit::Number(1.0), Calcit::tag("y")]).expect("matching index/tag read"),
    Calcit::Number(2.0)
  );
}

#[test]
fn indexed_struct_updates_validate_indices_and_apply_matching_tags() {
  let struct_value = indexed_struct_fixture();
  let invalid_index = struct_assoc_at(&[struct_value.clone(), Calcit::Number(-1.0), Calcit::tag("x"), Calcit::Number(3.0)])
    .expect_err("negative index must fail");
  assert!(invalid_index.msg.contains("non-negative integer index"));

  let updated =
    struct_assoc_at(&[struct_value, Calcit::Number(0.0), Calcit::tag("x"), Calcit::Number(3.0)]).expect("matching index/tag update");
  let Calcit::Struct(updated) = updated else {
    panic!("updated value must remain a struct");
  };
  assert_eq!(updated.values.as_ref(), &[Calcit::Number(3.0), Calcit::Number(2.0)]);
}

#[test]
fn nominal_impl_requires_the_exact_trait_method_set() {
  let trait_def = Arc::new(dyn_fn_trait("Renderable", &["render", "debug"]));
  let missing =
    new_impl(&[Calcit::Trait(trait_def.clone()), impl_pair("render", callable_proc())]).expect_err("missing trait method must fail");
  assert!(missing.msg.contains("missing methods") && missing.msg.contains("debug"));

  let unexpected = new_impl(&[
    Calcit::Trait(trait_def),
    impl_pair("render", callable_proc()),
    impl_pair("debug", callable_proc()),
    impl_pair("extra", callable_proc()),
  ])
  .expect_err("unexpected trait method must fail");
  assert!(unexpected.msg.contains("not declared") && unexpected.msg.contains("extra"));
}

#[test]
fn nominal_impl_rejects_non_callable_method_values() {
  let err = new_impl(&[
    Calcit::Trait(Arc::new(dyn_fn_trait("Renderable", &["render"]))),
    impl_pair("render", Calcit::Nil),
  ])
  .expect_err("non-callable trait method must fail");

  assert!(err.msg.contains("expects trait method .render to be a function"));
}

#[test]
fn nominal_impl_checks_available_method_signatures() {
  let trait_def = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Renderable"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      crate::calcit::DYNAMIC_TYPE.clone(),
    ))],
  ));
  let err =
    new_impl(&[Calcit::Trait(trait_def), impl_pair("render", callable_proc())]).expect_err("wrong callable signature must fail");

  assert!(err.msg.contains("does not match trait Renderable signature"));
}

#[test]
fn inherent_method_bag_can_be_promoted_to_a_nominal_impl() {
  let method_bag = new_impl(&[Calcit::tag("legacy-methods"), impl_pair("render", callable_proc())]).expect("originless method bag");
  let trait_def = Arc::new(dyn_fn_trait("Renderable", &["render"]));
  let promoted = new_impl(&[Calcit::Trait(trait_def.clone()), method_bag]).expect("promoted nominal impl");
  let Calcit::Impl(promoted) = promoted else {
    panic!("expected impl value");
  };

  assert!(promoted.implements_trait(&trait_def));
  assert!(!promoted.is_inherent());
  assert!(promoted.get("render").is_some());
}

fn shown_box_struct(show_trait: Arc<CalcitTrait>) -> Arc<CalcitStructDef> {
  Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("ShownBox"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![show_trait]),
    }]),
    impls: vec![],
  })
}

fn value_with_trait(trait_def: Arc<CalcitTrait>) -> Calcit {
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::new("ShownValue"), vec![]);
  struct_def.impls.push(Arc::new(CalcitImpl {
    name: trait_def.name.clone(),
    origin: Some(trait_def),
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  }));
  Calcit::Struct(CalcitStructValue::from_values(Arc::new(struct_def), vec![]))
}

#[test]
fn generic_struct_where_bounds_accept_nominal_trait_values() {
  let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
  let result = call_struct(&[
    Calcit::StructDef(shown_box_struct(show_trait.clone())),
    Calcit::tag("value"),
    value_with_trait(show_trait),
  ]);

  assert!(result.is_ok(), "expected shown box creation to pass: {result:?}");
}

#[test]
fn generic_struct_where_bounds_reject_missing_nominal_trait() {
  let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
  let err = call_struct(&[
    Calcit::StructDef(shown_box_struct(show_trait)),
    Calcit::tag("value"),
    Calcit::Proc(CalcitProc::NativeResetGenSymIndex),
  ])
  .expect_err("expected shown box creation to fail on non-Show payload");

  assert!(
    err.msg.contains("does not satisfy `trait Renderable`") || err.msg.contains("does not satisfy `Renderable`"),
    "unexpected error: {err:?}"
  );
}

#[test]
fn try_turn_map_extracts_owned_and_wire_structs_and_returns_none_for_non_structs() {
  use crate::calcit::{CORE_NS, CalcitEnumDef};
  use crate::program::{PROGRAM_CODE_DATA, ProgramDefEntry, ProgramFileData, lock_program_test_state};

  let _guard = lock_program_test_state();
  let option_prototype = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Option"),
      fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Dynamic),
        Arc::new(CalcitTypeAnnotation::Dynamic),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
    ]),
  };
  let option_enum = Arc::new(CalcitEnumDef::from_struct(option_prototype).expect("option enum"));
  let prev_core = {
    let mut prgm = PROGRAM_CODE_DATA.write().expect("seed Option enum");
    let prev = prgm.get(CORE_NS).cloned();
    let entry = prgm.entry(Arc::from(CORE_NS)).or_insert_with(|| ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::new(),
    });
    entry.defs.entry(Arc::from("Option")).or_insert(ProgramDefEntry {
      tags: Default::default(),
      code: Calcit::EnumDef(option_enum.clone()),
      schema: crate::calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
      ffi: None,
    });
    prev
  };

  let wire_struct = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("FswatchEvent"),
      vec![EdnTag::new("kind"), EdnTag::new("path")],
    )),
    vec![Calcit::tag("modify"), Calcit::new_str("/tmp/demo")],
  ));
  let nominal_struct = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("demo.fs/FswatchEvent")),
      name: EdnTag::new("FswatchEvent"),
      fields: Arc::new(vec![EdnTag::new("kind"), EdnTag::new("path")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::String)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![Calcit::tag("modify"), Calcit::new_str("/tmp/demo")],
  ));

  let expected_map = rpds::HashTrieMap::new_sync()
    .insert(Calcit::tag("kind"), Calcit::tag("modify"))
    .insert(Calcit::tag("path"), Calcit::new_str("/tmp/demo"));

  for value in [nominal_struct, wire_struct] {
    let extracted = try_turn_map(&[value]).expect("struct value returns Option :some");
    let Calcit::Enum(enum_val) = extracted else {
      panic!("expected Option enum");
    };
    assert_eq!(*enum_val.tag, Calcit::tag("some"));
    assert_eq!(enum_val.extra.as_ref(), &[Calcit::Map(expected_map.clone())]);
  }

  let sample_enum = Calcit::Enum(crate::calcit::CalcitEnumValue::new(
    Arc::new(Calcit::tag("none")),
    vec![],
    Some(option_enum),
  ));
  for non_struct in [
    Calcit::Map(expected_map),
    Calcit::new_str("str"),
    Calcit::Number(1.0),
    Calcit::Nil,
    Calcit::from(vec![]),
    sample_enum,
  ] {
    let extracted = try_turn_map(&[non_struct]).expect("non-struct returns Option :none");
    let Calcit::Enum(enum_val) = extracted else {
      panic!("expected Option enum");
    };
    assert_eq!(*enum_val.tag, Calcit::tag("none"));
    assert!(enum_val.extra.is_empty());
  }

  let empty_err = try_turn_map(&[]).expect_err("0 args must fail with arity error");
  assert_eq!(empty_err.kind, CalcitErrKind::Arity);
  let extra_err = try_turn_map(&[Calcit::Nil, Calcit::Nil]).expect_err("2 args must fail with arity error");
  assert_eq!(extra_err.kind, CalcitErrKind::Arity);

  let mut prgm = PROGRAM_CODE_DATA.write().expect("restore core state");
  if let Some(prev) = prev_core {
    prgm.insert(Arc::from(CORE_NS), prev);
  } else {
    prgm.remove(CORE_NS);
  }
}
