use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::quick_build_atom;
use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{
  self, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitList, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation, EnumVariant,
};

use super::map_decoder::MapDecoder;
use super::*;

fn person_struct() -> Arc<CalcitStructDef> {
  Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Person"),
    fields: Arc::new(vec![EdnTag::new("age"), EdnTag::new("name")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  })
}

#[test]
fn runtime_list_decode_keeps_identity_only_when_every_element_is_unchanged() {
  let numbers = DataShapeGraph::from_nodes(0, vec![DataShapeNode::List(1), DataShapeNode::Number]).unwrap();
  let input = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(1.0), Calcit::Number(2.0)])));
  let decoded = decode_map(&numbers, &input).expect("valid list");
  assert!(crate::builtins::is_identical(&input, &decoded));
  let unusual = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(f64::NAN), Calcit::Number(-0.0)])));
  let decoded = decode_map(&numbers, &unusual).expect("valid non-finite number");
  assert!(crate::builtins::is_identical(&unusual, &decoded));

  let invalid = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(1.0), Calcit::Bool(false)])));
  assert_eq!(decode_map(&numbers, &invalid).unwrap_err().path, "$[1]");

  let option = option_enum();
  let optional_numbers = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::List(1),
      DataShapeNode::MapOption {
        nominal: option,
        nominal_path: None,
        inner: 2,
      },
      DataShapeNode::Number,
    ],
  )
  .unwrap();
  let converted = decode_map(&optional_numbers, &input).expect("raw numbers lift to Option");
  assert!(!crate::builtins::is_identical(&input, &converted));
  let Calcit::List(items) = converted else { panic!("expected list") };
  assert!(matches!(items.first(), Some(Calcit::Enum(_))));
}

fn option_enum() -> Arc<CalcitEnumDef> {
  let prototype = CalcitStructValue {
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
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("option enum"))
}

#[test]
fn closed_wire_decoder_rejects_foreign_and_malformed_nominal_values() {
  let shape = DataShapeGraph::from_nodes(0, vec![DataShapeNode::Number]).unwrap();
  let base = option_enum();
  let make = |ns: &str, tag: &str, extra: Vec<Calcit>| {
    Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag(tag)),
      extra: extra.into(),
      sum_type: Some(Arc::new((*base).clone().with_definition_ref(ns, "EdnValue"))),
    })
  };
  let foreign = make("another.namespace", "number", vec![Calcit::Number(7.0)]);
  assert!(decode_map(&shape, &foreign).is_err(), "a foreign enum must not be unwrapped");
  let malformed = make("calcit.core", "number", vec![Calcit::Bool(false)]);
  assert!(decode_map(&shape, &malformed).is_err(), "invalid wire payload must not be accepted");
}

#[test]
fn dynamic_wire_map_decodes_nested_list_keys() {
  let nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "EdnValue"));
  let wire = |tag: &str, payload: Calcit| {
    Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag(tag)),
      extra: vec![payload].into(),
      sum_type: Some(nominal.clone()),
    })
  };
  let key = wire(
    "list",
    Calcit::from(vec![wire("number", Calcit::Number(1.0)), wire("number", Calcit::Number(2.0))]),
  );
  let mut entries = rpds::HashTrieMap::new_sync();
  entries.insert_mut(key, wire("number", Calcit::Number(3.0)));
  let input = wire("map", Calcit::Map(entries));
  let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::Dynamic, "tests.edn").unwrap();
  let Calcit::Map(decoded) = decode_map(&shape, &input).expect("decode wire map") else {
    panic!("expected map");
  };
  let key = Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
  assert_eq!(decoded.get(&key), Some(&Calcit::Number(3.0)));
}

#[test]
fn runtime_map_decode_validates_and_preserves_matching_struct_values() {
  let person = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Person"),
    fields: Arc::new(vec![EdnTag::new("age"), EdnTag::new("name")]),
    declaration_fields: None,
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      Arc::new(CalcitTypeAnnotation::String),
    ]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Struct {
        nominal: person.clone(),
        nominal_path: None,
        type_args: Arc::from([Arc::new(CalcitTypeAnnotation::Number)]),
        fields: vec![(EdnTag::new("age"), 1), (EdnTag::new("name"), 2)],
      },
      DataShapeNode::Number,
      DataShapeNode::String,
    ],
  )
  .expect("person shape");
  let input = Calcit::Struct(CalcitStructValue::from_values(
    person.clone(),
    vec![Calcit::Number(30.0), Calcit::Str(Arc::from("Ada"))],
  ));

  let decoded = decode_map(&shape, &input).expect("matching nominal struct should decode");
  let Calcit::Struct(decoded) = decoded else {
    panic!("expected struct")
  };
  let Calcit::Struct(original) = input else { unreachable!() };
  assert!(
    Arc::ptr_eq(&original.values, &decoded.values),
    "unchanged struct payload should be retained"
  );
  assert!(Arc::ptr_eq(&person, &decoded.struct_ref));

  let wrong_payload = Calcit::Struct(CalcitStructValue::from_values(
    person.clone(),
    vec![Calcit::Str(Arc::from("thirty")), Calcit::Str(Arc::from("Ada"))],
  ));
  let error = decode_map(&shape, &wrong_payload).expect_err("wrong field payload must be rejected");
  assert_eq!(error.path, "$.age");

  let other_definition = Arc::new(person.as_ref().clone());
  let incompatible = Calcit::Struct(CalcitStructValue::from_values(
    other_definition,
    vec![Calcit::Number(30.0), Calcit::Str(Arc::from("Ada"))],
  ));
  let error = decode_map(&shape, &incompatible).expect_err("same-named but unrelated struct must be rejected");
  assert!(error.message.contains("expected nominal struct"));
}

#[test]
fn runtime_map_decode_requires_fields_lifts_option_and_rejects_unknown_keys() {
  let response = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Response"),
    fields: Arc::new(vec![EdnTag::new("code"), EdnTag::new("message"), EdnTag::new("body")]),
    declaration_fields: None,
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::Dynamic),
      Arc::new(CalcitTypeAnnotation::Dynamic),
    ]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let option = option_enum();
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Struct {
        nominal: response,
        nominal_path: None,
        type_args: Arc::from([]),
        fields: vec![(EdnTag::new("code"), 1), (EdnTag::new("message"), 2), (EdnTag::new("body"), 4)],
      },
      DataShapeNode::Number,
      DataShapeNode::MapOption {
        nominal: option.clone(),
        nominal_path: None,
        inner: 3,
      },
      DataShapeNode::String,
      DataShapeNode::Dynamic,
    ],
  )
  .expect("response shape");
  let raw = Calcit::Map(
    rpds::HashTrieMap::new_sync()
      .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(200.0))
      .insert(Calcit::Tag(EdnTag::new("message")), Calcit::Str(Arc::from("ok")))
      .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
  );
  let decoded = decode_map(&shape, &raw).expect("decode response");
  let Calcit::Struct(response_value) = decoded else {
    panic!("expected response struct")
  };
  assert_eq!(response_value.values[0], Calcit::Number(200.0));
  assert!(
    matches!(&response_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("some")) && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
  );
  let no_message = Calcit::Map(
    rpds::HashTrieMap::new_sync()
      .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(204.0))
      .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
  );
  let Calcit::Struct(no_message_value) = decode_map(&shape, &no_message).expect("decode missing Option") else {
    panic!("expected response struct")
  };
  assert!(
    matches!(&no_message_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("none")) && value.extra.is_empty() && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
  );
  let prewrapped = Calcit::Map(
    rpds::HashTrieMap::new_sync()
      .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(201.0))
      .insert(
        Calcit::Tag(EdnTag::new("message")),
        Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(EdnTag::new("some"))),
          extra: vec![Calcit::Str(Arc::from("already"))].into(),
          sum_type: Some(option.clone()),
        }),
      )
      .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
  );
  let Calcit::Struct(prewrapped_value) = decode_map(&shape, &prewrapped).expect("decode Option") else {
    panic!("expected response struct")
  };
  assert!(
    matches!(&prewrapped_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("some")) && value.extra[..] == [Calcit::Str(Arc::from("already"))] && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
  );
  let missing = Calcit::Map(rpds::HashTrieMap::new_sync());
  assert!(
    decode_map(&shape, &missing)
      .expect_err("missing required code")
      .message
      .contains("missing required field :code")
  );
  let unknown = Calcit::Map(
    rpds::HashTrieMap::new_sync()
      .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(200.0))
      .insert(Calcit::Tag(EdnTag::new("extra")), Calcit::Bool(true)),
  );
  assert!(
    decode_map(&shape, &unknown)
      .expect_err("unknown key")
      .message
      .contains("unknown field :extra")
  );
}

#[test]
fn decodes_struct_fields_deeply_and_preserves_nominal_identity() {
  let person = person_struct();
  let shape =
    DataShapeGraph::build(&CalcitTypeAnnotation::Struct(person.clone(), Arc::new(vec![])), "tests.edn").expect("derive person shape");
  let input = cirru_edn::parse("%{} :Person (:age 23) (:name |Ada)").expect("parse edn");
  let decoded = decode(&shape, &input).expect("decode person");
  let Calcit::Struct(struct_value) = decoded else {
    panic!("expected struct");
  };
  assert!(Arc::ptr_eq(&struct_value.struct_ref, &person));
  assert_eq!(struct_value.values.as_ref(), &[Calcit::Number(23.0), Calcit::Str(Arc::from("Ada"))]);
}

#[test]
fn reports_nested_field_path() {
  let person = person_struct();
  let target = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Struct(person, Arc::new(vec![]))));
  let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive list shape");
  let input = cirru_edn::parse("[] $ %{} :Person (:age |old) (:name |Ada)").expect("parse edn");
  let error = decode(&shape, &input).expect_err("age must fail");
  assert_eq!(error.path, "$[0].age");
  assert!(error.message.contains("expected number, got string"));
}

#[test]
fn rejects_duplicate_struct_fields() {
  let person = person_struct();
  let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(person, Arc::new(vec![])), "tests.edn").expect("derive person shape");
  let input = cirru_edn::parse("%{} :Person (:age 23) (:age 24) (:name |Ada)").expect("parse duplicate fields");
  let error = decode(&shape, &input).expect_err("duplicate fields must fail");
  assert_eq!(error.path, "$");
  assert!(error.message.contains("duplicate fields [age]"), "unexpected error: {error}");
}

#[test]
fn rejects_duplicate_decoded_set_values() {
  let target = CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![]))));
  let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive person set shape");
  let input = cirru_edn::parse("#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:name |Ada) (:age 23))")
    .expect("parse colliding set values");
  let error = decode(&shape, &input).expect_err("decoded set values must remain unique");
  assert_eq!(error.path, "$.item");
  assert_eq!(error.message, "duplicate decoded set value");
}

#[test]
fn rejects_duplicate_decoded_map_keys() {
  let key = Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![])));
  let target = CalcitTypeAnnotation::Map(key, Arc::new(CalcitTypeAnnotation::String));
  let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive person map shape");
  let input = cirru_edn::parse("{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:name |Ada) (:age 23)) |second)")
    .expect("parse colliding map keys");
  let error = decode(&shape, &input).expect_err("decoded map keys must remain unique");
  assert_eq!(error.path, "$.key");
  assert_eq!(error.message, "duplicate decoded map key");
}

#[test]
fn decodes_unique_set_values_and_map_keys() {
  let person = Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![])));
  let set_shape = DataShapeGraph::build(&CalcitTypeAnnotation::Set(person.clone()), "tests.edn").expect("derive person set shape");
  let set_input =
    cirru_edn::parse("#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:age 24) (:name |Bob))").expect("parse unique set values");
  let Calcit::Set(set) = decode(&set_shape, &set_input).expect("decode unique set values") else {
    panic!("expected set");
  };
  assert_eq!(set.size(), 2);

  let map_shape = DataShapeGraph::build(
    &CalcitTypeAnnotation::Map(person, Arc::new(CalcitTypeAnnotation::String)),
    "tests.edn",
  )
  .expect("derive person map shape");
  let map_input = cirru_edn::parse("{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:age 24) (:name |Bob)) |second)")
    .expect("parse unique map keys");
  let Calcit::Map(map) = decode(&map_shape, &map_input).expect("decode unique map keys") else {
    panic!("expected map");
  };
  assert_eq!(map.size(), 2);
}

#[test]
fn decodes_enum_and_checks_payload_arity() {
  let prototype = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("ResultText"),
      fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
    ]),
  };
  let enum_def = Arc::new(CalcitEnumDef::from_struct(prototype).expect("enum prototype"));
  assert!(matches!(enum_def.variants(), [EnumVariant { .. }, EnumVariant { .. }]));
  let shape =
    DataShapeGraph::build(&CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(vec![])), "tests.edn").expect("derive enum shape");
  let input = cirru_edn::parse("%:: :ResultText :err |oops").expect("parse edn");
  let decoded = decode(&shape, &input).expect("decode enum");
  let Calcit::Enum(enum_value) = decoded else {
    panic!("expected enum");
  };
  assert!(enum_value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &enum_def)));

  let invalid = cirru_edn::parse("%:: :ResultText :ok 1").expect("parse invalid enum");
  let error = decode(&shape, &invalid).expect_err("arity must fail");
  assert!(error.message.contains("expects 0 payload(s), got 1"));
}

#[test]
fn runtime_enum_decoder_preserves_declaration_identity_across_arc_clones() {
  let anonymous = option_enum();
  let nominal = Arc::new((*anonymous).clone().with_definition_ref("tests.edn", "Option"));
  let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(vec![])), "tests.edn")
    .expect("derive named enum shape");
  let mut value = CalcitEnumValue {
    tag: Arc::new(Calcit::tag("none")),
    extra: vec![].into(),
    sum_type: Some(Arc::new((*nominal).clone())),
  };
  assert!(!Arc::ptr_eq(value.sum_type.as_ref().unwrap(), &nominal));
  let Calcit::Enum(decoded) = decode_map(&shape, &Calcit::Enum(value.clone())).expect("decode declaration clone") else {
    panic!("expected enum");
  };
  assert!(Arc::ptr_eq(&decoded.extra, &value.extra), "an unchanged enum value is retained");

  value.sum_type = Some(Arc::new((*nominal).clone().with_definition_ref("tests.other", "Option")));
  assert!(decode_map(&shape, &Calcit::Enum(value.clone())).is_err());

  let mut changed = nominal.to_struct_prototype();
  changed.values = Arc::from([
    Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
    Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("number")]))),
  ]);
  value.sum_type = Some(Arc::new(CalcitEnumDef::from_struct(changed).expect("changed declaration")));
  assert!(decode_map(&shape, &Calcit::Enum(value.clone())).is_err());

  let anonymous_shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(anonymous.clone(), Arc::new(vec![])), "tests.edn")
    .expect("derive unbound enum shape");
  value.sum_type = Some(Arc::new((*anonymous).clone()));
  assert!(decode_map(&anonymous_shape, &Calcit::Enum(value)).is_err());
}

#[test]
fn decode_map_accepts_ffi_resource_and_rejects_unmanaged_anyref_or_forged_values() {
  extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
    0
  }

  let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::FfiResource, "tests.edn").expect("derive ffi-resource shape");
  let resource = Calcit::AnyRef(
    crate::wasm::ffi_abi::new_test_resource_anyref("decode_test_lib", 21, 3, release_stub).expect("create test resource"),
  );
  let decoded = decode_map(&shape, &resource).expect("decode genuine FfiResource");
  assert_eq!(decoded, resource);

  let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(String::from("unmanaged")));
  let err = decode_map(&shape, &plain_anyref).expect_err("unmanaged AnyRef must fail decode-map-as");
  assert!(err.message.contains("expected ffi-resource, got any-ref"), "err: {err}");

  let string_err = decode_map(&shape, &Calcit::new_str("token")).expect_err("string must fail decode-map-as");
  assert!(
    string_err.message.contains("expected ffi-resource, got string"),
    "err: {string_err}"
  );
}

#[test]
fn decode_map_preserves_identity_for_unchanged_map_set_and_tuple() {
  use rpds::{HashTrieMap, HashTrieSet};

  let dynamic_map_shape = DataShapeGraph::build_open(
    &CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Dynamic), Arc::new(CalcitTypeAnnotation::Dynamic)),
    "tests.edn",
  )
  .expect("derive Map Dynamic Dynamic shape");
  let mut map_entries = HashTrieMap::new_sync();
  map_entries.insert_mut(Calcit::tag("key"), Calcit::Number(1.0));
  map_entries.insert_mut(Calcit::tag("nan"), Calcit::Number(f64::NAN));
  let raw_map = Calcit::Map(map_entries);
  let decoded_map = decode_map(&dynamic_map_shape, &raw_map).expect("decode unchanged Map Dynamic Dynamic");
  assert!(
    crate::builtins::is_identical(&raw_map, &decoded_map),
    "unchanged validated map must keep original identity"
  );

  let set_shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number)), "tests.edn")
    .expect("derive Set Number shape");
  let mut set_items = HashTrieSet::new_sync();
  set_items.insert_mut(Calcit::Number(1.0));
  set_items.insert_mut(Calcit::Number(2.0));
  let raw_set = Calcit::Set(set_items);
  let decoded_set = decode_map(&set_shape, &raw_set).expect("decode unchanged Set Number");
  assert!(
    crate::builtins::is_identical(&raw_set, &decoded_set),
    "unchanged validated set must keep original identity"
  );

  let tuple_shape = DataShapeGraph::build_open(
    &CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ])),
    "tests.edn",
  )
  .expect("derive Tuple shape");
  let raw_tuple = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("k"), Calcit::Number(2.0)])));
  let decoded_tuple = decode_map(&tuple_shape, &raw_tuple).expect("decode unchanged Tuple");
  assert!(
    crate::builtins::is_identical(&raw_tuple, &decoded_tuple),
    "unchanged validated tuple must keep original identity"
  );

  let option_map_shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Map { key: 1, value: 2 },
      DataShapeNode::Tag,
      DataShapeNode::MapOption {
        nominal: option_enum(),
        nominal_path: None,
        inner: 3,
      },
      DataShapeNode::Number,
    ],
  )
  .expect("derive Map Tag (Option Number) shape");
  let mut transform_entries = HashTrieMap::new_sync();
  transform_entries.insert_mut(Calcit::tag("key"), Calcit::Number(1.0));
  let raw_transform_map = Calcit::Map(transform_entries);
  let decoded_transform_map = decode_map(&option_map_shape, &raw_transform_map).expect("wrap raw value into Option");
  assert!(
    !crate::builtins::is_identical(&raw_transform_map, &decoded_transform_map),
    "transformed map value must allocate a new Map"
  );
}

#[test]
fn map_option_preserves_nesting_limit_when_trying_nil_payload() {
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::MapOption {
        nominal: option_enum(),
        nominal_path: None,
        inner: 1,
      },
      DataShapeNode::Nil,
    ],
  )
  .expect("Option Nil shape");
  let decoder = MapDecoder::new(&shape);
  let at_limit = decoder
    .decode_node(0, &Calcit::Nil, "$", MAX_DECODE_DEPTH - 1)
    .expect("inner nil is within the budget");
  assert!(matches!(at_limit, Calcit::Enum(v) if v.tag.as_ref() == &Calcit::tag("some")));
  let error = decoder
    .decode_node(0, &Calcit::Nil, "$", MAX_DECODE_DEPTH)
    .expect_err("the inner nil depth limit must propagate");
  assert!(error.depth_exceeded);
}

#[test]
fn union_with_option_member_decodes_raw_and_wire_nil_as_none_without_wrapping_plain_values() {
  let option_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "Option"));
  let edn_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "EdnValue"));
  let json_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "JsonValue"));
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("OptOrStr"),
        nominal_path: None,
        members: vec![1, 3],
      },
      DataShapeNode::MapOption {
        nominal: option_nominal.clone(),
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("Option"))),
        inner: 2,
      },
      DataShapeNode::Number,
      DataShapeNode::String,
    ],
  )
  .expect("union with Option shape");

  let expected_none = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag("none")),
    extra: vec![].into(),
    sum_type: Some(option_nominal),
  });
  assert_eq!(decode_map(&shape, &Calcit::Nil).expect("raw nil -> None"), expected_none);

  let edn_nil = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag("nil")),
    extra: vec![].into(),
    sum_type: Some(edn_nominal),
  });
  assert_eq!(decode_map(&shape, &edn_nil).expect("EdnValue :nil -> None"), expected_none);

  let json_null = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag("null")),
    extra: vec![].into(),
    sum_type: Some(json_nominal),
  });
  assert_eq!(decode_map(&shape, &json_null).expect("JsonValue :null -> None"), expected_none);

  assert!(
    decode_map(&shape, &Calcit::Number(7.0)).is_err(),
    "plain non-nil Number must not implicitly wrap into Option inside a union"
  );
}

fn edn_value_enum() -> Arc<CalcitEnumDef> {
  let prototype = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/EdnValue")),
      name: EdnTag::new("EdnValue"),
      fields: Arc::new(vec![
        EdnTag::new("bool"),
        EdnTag::new("list"),
        EdnTag::new("map"),
        EdnTag::new("nil"),
        EdnTag::new("number"),
        EdnTag::new("set"),
        EdnTag::new("string"),
        EdnTag::new("symbol"),
        EdnTag::new("tag"),
      ]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(); 9]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    values: Arc::from([
      Calcit::from(vec![Calcit::tag("bool")]),
      Calcit::from(vec![Calcit::tag("dynamic")]),
      Calcit::from(vec![Calcit::tag("dynamic")]),
      Calcit::from(vec![]),
      Calcit::from(vec![Calcit::tag("number")]),
      Calcit::from(vec![Calcit::tag("dynamic")]),
      Calcit::from(vec![Calcit::tag("string")]),
      Calcit::from(vec![Calcit::tag("string")]),
      Calcit::from(vec![Calcit::tag("string")]),
    ]),
  };
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("EdnValue enum"))
}

fn store_with_states_shape() -> (Arc<CalcitStructDef>, Arc<CalcitEnumDef>, DataShapeGraph) {
  let ev = edn_value_enum();
  let store = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("tests.edn/Store")),
    name: EdnTag::new("Store"),
    fields: Arc::new(vec![EdnTag::new("states")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Dynamic)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  // Nodes:
  // 0: Struct Store { states: 1 }
  // 1: Map { key: 2 (CoordKey), value: 5 (EdnValue) }
  // 2: Union CoordKey (3: Tag, 4: String)
  // 3: Tag
  // 4: String
  // 5: Enum calcit.core/EdnValue
  // 6: Bool, 7: Number, 8: List(5), 9: Set(5), 10: Map(5, 5)
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Struct {
        nominal: store.clone(),
        nominal_path: Some((Arc::from("tests.edn"), Arc::from("Store"))),
        type_args: Arc::from([]),
        fields: vec![(EdnTag::new("states"), 1)],
      },
      DataShapeNode::Map { key: 2, value: 5 },
      DataShapeNode::Union {
        name: Arc::from("CoordKey"),
        nominal_path: Some((Arc::from("tests.edn"), Arc::from("CoordKey"))),
        members: vec![3, 4],
      },
      DataShapeNode::Tag,
      DataShapeNode::String,
      DataShapeNode::Enum {
        nominal: ev.clone(),
        nominal_path: Some((Arc::from("calcit.core"), Arc::from("EdnValue"))),
        type_args: Arc::from([]),
        variants: vec![
          (EdnTag::new("bool"), vec![6]),
          (EdnTag::new("list"), vec![8]),
          (EdnTag::new("map"), vec![10]),
          (EdnTag::new("nil"), vec![]),
          (EdnTag::new("number"), vec![7]),
          (EdnTag::new("set"), vec![9]),
          (EdnTag::new("string"), vec![4]),
          (EdnTag::new("symbol"), vec![4]),
          (EdnTag::new("tag"), vec![4]),
        ],
      },
      DataShapeNode::Bool,
      DataShapeNode::Number,
      DataShapeNode::List(5),
      DataShapeNode::Set(5),
      DataShapeNode::Map { key: 5, value: 5 },
    ],
  )
  .expect("Store shape with Map CoordKey EdnValue");
  (store, ev, shape)
}

#[test]
fn decodes_plain_and_explicit_edn_into_edn_value_field_and_rejects_non_plain() {
  let (_store, ev, shape) = store_with_states_shape();
  let plain_wire = cirru_edn::parse(
    "%{} :Store (:states ({} (:root ({} (:nil nil) (:flag true) (:num 42) (:text |hi) (:tag :ok) (:sym 'alpha) (:items ([] 1 |two :three)) (:uniq (#{} :a :b)))) (|str-key false)))",
  )
  .expect("parse plain wire");
  let decoded = decode(&shape, &plain_wire).expect("decode plain EDN into EdnValue field");
  let Calcit::Struct(store_val) = &decoded else {
    panic!("expected Store struct");
  };
  let Calcit::Map(states) = &store_val.values[0] else {
    panic!("expected states map");
  };
  assert_eq!(states.size(), 2);
  assert_eq!(
    states.get(&Calcit::Str(Arc::from("str-key"))),
    Some(&make_edn_value(&ev, "bool", vec![Calcit::Bool(false)]))
  );
  let Some(Calcit::Enum(root_ev)) = states.get(&Calcit::tag("root")) else {
    panic!("expected EdnValue for :root");
  };
  assert_eq!(root_ev.tag.as_ref(), &Calcit::tag("map"));
  let Calcit::Map(root_entries) = &root_ev.extra[0] else {
    panic!("expected inner map");
  };
  assert_eq!(
    root_entries.get(&make_edn_value(&ev, "tag", vec![Calcit::new_str("nil")])),
    Some(&make_edn_value(&ev, "nil", vec![]))
  );
  assert_eq!(
    root_entries.get(&make_edn_value(&ev, "tag", vec![Calcit::new_str("sym")])),
    Some(&make_edn_value(&ev, "symbol", vec![Calcit::new_str("alpha")]))
  );

  // Explicit %:: :EdnValue wire representation also decodes cleanly.
  let explicit_wire = cirru_edn::parse("%{} :Store (:states ({} (:k (%:: :EdnValue :list ([] (%:: :EdnValue :number 7))))))")
    .expect("parse explicit wire");
  let explicit_decoded = decode(&shape, &explicit_wire).expect("decode explicit EdnValue");
  let Calcit::Struct(explicit_store) = &explicit_decoded else {
    panic!("expected Store");
  };
  let Calcit::Map(explicit_states) = &explicit_store.values[0] else {
    panic!("expected map");
  };
  assert_eq!(
    explicit_states.get(&Calcit::tag("k")),
    Some(&make_edn_value(
      &ev,
      "list",
      vec![Calcit::from(vec![make_edn_value(&ev, "number", vec![Calcit::Number(7.0)])])]
    ))
  );

  // encode-map-as -> decode-map-as round-trip preserves decoded value.
  let encoded = crate::data::map_encode::encode_map(&shape, &decoded).expect("encode_map");
  let round_tripped = decode_map(&shape, &encoded).expect("decode_map round-trip");
  assert_eq!(round_tripped, decoded);

  // decode-map-as directly from plain runtime Calcit map also converts into EdnValue.
  let mut inner_plain = rpds::HashTrieMap::new_sync();
  inner_plain.insert_mut(Calcit::tag("n"), Calcit::Number(9.0));
  inner_plain.insert_mut(Calcit::tag("empty"), Calcit::Nil);
  let mut plain_states = rpds::HashTrieMap::new_sync();
  plain_states.insert_mut(Calcit::tag("a"), Calcit::Map(inner_plain));
  let mut plain_store = rpds::HashTrieMap::new_sync();
  plain_store.insert_mut(Calcit::tag("states"), Calcit::Map(plain_states));
  let from_plain_map = decode_map(&shape, &Calcit::Map(plain_store)).expect("decode plain runtime map");
  assert!(matches!(from_plain_map, Calcit::Struct(_)));

  // Negative rejections for wire EDN.
  let bad_struct = cirru_edn::parse("%{} :Store (:states ({} (:k (%{} :Other (:x 1)))))").expect("parse bad struct");
  assert!(
    decode(&shape, &bad_struct).is_err(),
    "nominal struct inside EdnValue must be rejected"
  );
  let bad_enum = cirru_edn::parse("%{} :Store (:states ({} (:k (%:: :Other :a 1))))").expect("parse bad enum");
  assert!(
    decode(&shape, &bad_enum).is_err(),
    "arbitrary nominal enum inside EdnValue must be rejected"
  );
  let bad_anon_enum = cirru_edn::parse("%{} :Store (:states ({} (:k (:: :a 1))))").expect("parse anon enum");
  assert!(
    decode(&shape, &bad_anon_enum).is_err(),
    "anonymous enum inside EdnValue must be rejected"
  );

  // Negative rejections for runtime map decode (non-finite number, struct, ref, other enum).
  let mut bad_nan_states = rpds::HashTrieMap::new_sync();
  bad_nan_states.insert_mut(Calcit::tag("k"), Calcit::Number(f64::NAN));
  let mut bad_nan_store = rpds::HashTrieMap::new_sync();
  bad_nan_store.insert_mut(Calcit::tag("states"), Calcit::Map(bad_nan_states));
  assert!(
    decode_map(&shape, &Calcit::Map(bad_nan_store)).is_err(),
    "NaN inside EdnValue must be rejected"
  );

  let mut bad_ref_states = rpds::HashTrieMap::new_sync();
  bad_ref_states.insert_mut(Calcit::tag("k"), quick_build_atom(Calcit::Number(1.0)));
  let mut bad_ref_store = rpds::HashTrieMap::new_sync();
  bad_ref_store.insert_mut(Calcit::tag("states"), Calcit::Map(bad_ref_states));
  assert!(
    decode_map(&shape, &Calcit::Map(bad_ref_store)).is_err(),
    "Ref inside EdnValue must be rejected"
  );
}

#[test]
fn recursive_union_enum_retries_stay_linear_on_deep_failing_chains() {
  let make_chain_enum = |name: &str, leaf: &str| {
    let proto = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new(name),
        vec![EdnTag::new(leaf), EdnTag::new("next")],
      )),
      vec![
        Calcit::List(Arc::new(CalcitList::default())),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Nil]))),
      ],
    );
    Arc::new(CalcitEnumDef::from_struct(proto).expect("chain enum"))
  };
  let left_def = make_chain_enum("Left", "l_end");
  let right_def = make_chain_enum("Right", "r_end");
  let ev_def = edn_value_enum();

  // Node 0: Tree = Left(1) | Right(2), both having `:next -> 0`
  let shape = DataShapeGraph::from_nodes(
    0,
    vec![
      DataShapeNode::Union {
        name: Arc::from("Tree"),
        nominal_path: None,
        members: vec![1, 2],
      },
      DataShapeNode::Enum {
        nominal: left_def,
        nominal_path: None,
        type_args: vec![].into(),
        variants: vec![(EdnTag::new("l_end"), vec![]), (EdnTag::new("next"), vec![0])],
      },
      DataShapeNode::Enum {
        nominal: right_def,
        nominal_path: None,
        type_args: vec![].into(),
        variants: vec![(EdnTag::new("r_end"), vec![]), (EdnTag::new("next"), vec![0])],
      },
    ],
  )
  .expect("recursive Tree shape");

  // 80 levels of anonymous `(:: :next ...)` / wire `[:next ...]` ending in `:unknown`:
  // Without failure memoization this performs > 2^80 recursive attempts; with memoization it completes in microseconds.
  let mut edn_input = cirru_edn::Edn::tag("unknown");
  let mut wire_input = make_edn_value(&ev_def, "tag", vec![Calcit::new_str("unknown")]);
  for _ in 0..80 {
    edn_input = cirru_edn::Edn::Enum(cirru_edn::EdnEnumView {
      type_name: None,
      variant: Arc::from("next"),
      extra: vec![edn_input],
    });
    wire_input = make_edn_value(
      &ev_def,
      "list",
      vec![Calcit::from(vec![
        make_edn_value(&ev_def, "tag", vec![Calcit::new_str("next")]),
        wire_input,
      ])],
    );
  }

  let err_edn = decode(&shape, &edn_input).expect_err("deep unknown variant in EDN must fail");
  assert!(err_edn.message.contains("has no variant :unknown"), "got: {err_edn}");

  let err_wire = decode_map(&shape, &wire_input).expect_err("deep unknown variant in closed wire must fail");
  assert!(err_wire.message.contains("has no variant :unknown"), "got: {err_wire}");
}
