use std::cmp::Ordering::Equal;

use super::*;
use cirru_edn::EdnTag;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

fn calcit_hash(value: &Calcit) -> u64 {
  let mut hasher = DefaultHasher::new();
  value.hash(&mut hasher);
  hasher.finish()
}

#[test]
fn recur_requests_do_not_hash_like_lists() {
  let items = vec![Calcit::Number(1.0), Calcit::Number(2.0)];
  let recur = Calcit::Recur(items.clone());
  let list = Calcit::from(items);
  assert_ne!(recur, list);
  assert_ne!(calcit_hash(&recur), calcit_hash(&list));
  assert_eq!(calcit_hash(&recur), calcit_hash(&recur.clone()));
}

#[test]
fn display_methods_with_literal_syntax() {
  let dynamic = Calcit::Method(Arc::from("ceil"), MethodKind::Invoke(DYNAMIC_TYPE.clone()));
  let typed = Calcit::Method(Arc::from("display-by"), MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::Number)));

  assert_eq!(dynamic.to_string(), ".ceil");
  assert_eq!(typed.to_string(), ".display-by");
  assert_eq!(typed.turn_string(), ".display-by");
}

#[test]
fn infers_warning_arity_from_expects_message() {
  let warning = LocatedWarning::new_with_detail(
    String::from("[Warn] sample"),
    NodeLocation::new(Arc::from("app.main"), Arc::from("gen%"), Arc::from(vec![])),
    Some(String::from("P_SAMPLE")),
    Some(String::from("hint text")),
  );
  let payload = warning.as_json();

  assert_eq!(payload.get("code").and_then(|v| v.as_str()), Some("P_SAMPLE"));
  assert_eq!(payload.get("hint").and_then(|v| v.as_str()), Some("hint text"));
}

#[test]
fn infers_warning_arity_from_expected_message() {
  let warning = LocatedWarning::new(
    String::from("[Warn] fn expected 3 arguments, but received: 2"),
    NodeLocation::new(Arc::from("app.main"), Arc::from("gen%"), Arc::from(vec![])),
  );
  let payload = warning.as_json();

  assert_eq!(payload.get("code").and_then(|v| v.as_str()), None);
  assert_eq!(payload.get("hint").and_then(|v| v.as_str()), None);
}

#[test]
fn cmp_sets_does_not_panic_on_same_size() {
  let mut left = rpds::HashTrieSet::new_sync();
  left.insert_mut(Calcit::Number(1.0));
  left.insert_mut(Calcit::Number(3.0));

  let mut right = rpds::HashTrieSet::new_sync();
  right.insert_mut(Calcit::Number(2.0));
  right.insert_mut(Calcit::Number(3.0));

  let lv = Calcit::Set(left);
  let rv = Calcit::Set(right);
  let ord = lv.cmp(&rv);
  assert_eq!(ord, rv.cmp(&lv).reverse());
}

#[test]
fn cmp_maps_does_not_panic_on_same_size() {
  let mut left = rpds::HashTrieMap::new_sync();
  left.insert_mut(Calcit::tag("a"), Calcit::Number(1.0));
  left.insert_mut(Calcit::tag("b"), Calcit::Number(2.0));

  let mut right = rpds::HashTrieMap::new_sync();
  right.insert_mut(Calcit::tag("a"), Calcit::Number(1.0));
  right.insert_mut(Calcit::tag("b"), Calcit::Number(3.0));

  let lv = Calcit::Map(left);
  let rv = Calcit::Map(right);
  let ord = lv.cmp(&rv);
  assert_eq!(ord, rv.cmp(&lv).reverse());
}

#[test]
fn cmp_structs_compares_values_when_same_name() {
  let struct_ref = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Person"), vec![EdnTag::new("age")]));
  let left = Calcit::Struct(CalcitStructValue::from_values(struct_ref.clone(), vec![Calcit::Number(1.0)]));
  let right = Calcit::Struct(CalcitStructValue::from_values(struct_ref, vec![Calcit::Number(2.0)]));

  let ord = left.cmp(&right);
  assert_eq!(ord, right.cmp(&left).reverse());
}

#[test]
fn cmp_any_ref_does_not_panic() {
  let left = Calcit::AnyRef(EdnAnyRef::new(1_i64));
  let right = Calcit::AnyRef(EdnAnyRef::new(2_i64));

  let ord = left.cmp(&right);
  assert_eq!(ord, right.cmp(&left).reverse());
}

#[test]
fn hash_any_ref_does_not_panic() {
  let value = Calcit::AnyRef(EdnAnyRef::new(1_i64));

  let mut hasher = DefaultHasher::new();
  value.hash(&mut hasher);
  let _hash = hasher.finish();
}

#[test]
fn symbol_local_import_are_not_cross_variant_equal() {
  let symbol = Calcit::Symbol {
    sym: Arc::from("foo"),
    info: Arc::new(CalcitSymbolInfo {
      at_def: Arc::from("demo"),
      at_ns: Arc::from("app.main"),
    }),
    location: None,
  };
  let local = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("foo"),
    info: Arc::new(CalcitSymbolInfo {
      at_def: Arc::from("demo"),
      at_ns: Arc::from("app.main"),
    }),
    location: None,
    type_info: DYNAMIC_TYPE.clone(),
  });
  let import = Calcit::Import(CalcitImport {
    ns: Arc::from("lib.demo"),
    def: Arc::from("foo"),
    info: Arc::new(ImportInfo::NsReferDef {
      at_def: Arc::from("demo"),
      at_ns: Arc::from("app.main"),
    }),
    def_id: None,
  });

  assert_ne!(symbol, local);
  assert_ne!(symbol, import);
  assert_ne!(local, import);
}

#[test]
fn cmp_equal_matches_eq_for_complex_named_variants() {
  let trait_left = CalcitTrait::new(EdnTag::new("X"), vec![EdnTag::new("foo")], vec![DYNAMIC_TYPE.clone()]);
  let trait_right = CalcitTrait::new(EdnTag::new("X"), vec![EdnTag::new("bar")], vec![DYNAMIC_TYPE.clone()]);
  let trait_left_value = Calcit::Trait(Arc::new(trait_left.clone()));
  let trait_right_value = Calcit::Trait(Arc::new(trait_right.clone()));
  assert_ne!(trait_left_value, trait_right_value);
  assert_ne!(trait_left_value.cmp(&trait_right_value), Equal);

  // Unevaluated schema placeholders cannot be constructed by source-level
  // tests: evaluating a declaration assigns a nominal runtime identity.
  let mut schema_method = trait_left.clone();
  schema_method.runtime_id = None;
  let mut schema_field = schema_method.clone();
  schema_field.member_kinds = Arc::new(vec![CalcitTraitMemberKind::Field]);
  let schema_method_value = Calcit::Trait(Arc::new(schema_method));
  let schema_field_value = Calcit::Trait(Arc::new(schema_field));
  assert_ne!(schema_method_value, schema_field_value);
  assert_ne!(schema_method_value.cmp(&schema_field_value), Equal);

  let impl_left = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("Box"),
    origin: Some(Arc::new(trait_left)),
    fields: Arc::new(vec![EdnTag::new("foo")]),
    values: Arc::new(vec![Calcit::Number(1.0)]),
    associated_types: Arc::new(vec![]),
  }));
  let impl_right = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("Box"),
    origin: Some(Arc::new(trait_right)),
    fields: Arc::new(vec![EdnTag::new("foo")]),
    values: Arc::new(vec![Calcit::Number(1.0)]),
    associated_types: Arc::new(vec![]),
  }));
  assert_ne!(impl_left, impl_right);
  assert_ne!(impl_left.cmp(&impl_right), Equal);

  let struct_left = Calcit::StructDef(Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Person"),
    fields: Arc::new(vec![EdnTag::new("age")]),
    declaration_fields: None,
    field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  }));
  let struct_right = Calcit::StructDef(Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Person"),
    fields: Arc::new(vec![EdnTag::new("age")]),
    declaration_fields: None,
    field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  }));
  assert_ne!(struct_left, struct_right);
  assert_ne!(struct_left.cmp(&struct_right), Equal);

  let enum_left_struct = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
    vec![Calcit::List(Arc::new(CalcitList::Vector(vec![])))],
  );
  let enum_right_struct = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
    vec![Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")])))],
  );
  let enum_left = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_left_struct).expect("valid enum")));
  let enum_right = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_right_struct).expect("valid enum")));
  assert_ne!(enum_left, enum_right);
  assert_ne!(enum_left.cmp(&enum_right), Equal);
}

#[test]
fn enum_display_includes_variants() {
  let enum_struct = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("Result"),
      vec![EdnTag::new("ok"), EdnTag::new("err")],
    )),
    vec![
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
    ],
  );
  let enum_value = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid enum")));
  let text = enum_value.to_string();
  assert!(text.starts_with("(%enum-def 'Result"), "unexpected display: {text}");
  assert!(text.contains(":ok)"), "missing zero-payload variant: {text}");
  assert!(text.contains(":err :string)"), "missing payload variant: {text}");
}

#[test]
fn named_data_display_uses_symbol_name() {
  let struct_value = Calcit::Struct(CalcitStructValue::from_values(
    Arc::new(CalcitStructDef::from_fields(EdnTag::new("TodoState"), vec![EdnTag::new("draft")])),
    vec![Calcit::Str(Arc::from(""))],
  ));
  let struct_def = Calcit::StructDef(Arc::new(CalcitStructDef::from_fields(
    EdnTag::new("TodoState"),
    vec![EdnTag::new("draft")],
  )));

  assert_eq!(struct_value.to_string(), "(%{} 'TodoState (:draft |))");
  assert!(struct_def.to_string().starts_with("(%struct-def 'TodoState"));
}

#[test]
fn hash_matches_eq_for_complex_named_variants() {
  let trait_value = Calcit::Trait(Arc::new(CalcitTrait::new(
    EdnTag::new("Display"),
    vec![EdnTag::new("show")],
    vec![DYNAMIC_TYPE.clone()],
  )));
  let impl_value = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("Box"),
    origin: Some(Arc::new(CalcitTrait::new(
      EdnTag::new("Display"),
      vec![EdnTag::new("show")],
      vec![DYNAMIC_TYPE.clone()],
    ))),
    fields: Arc::new(vec![EdnTag::new("show")]),
    associated_types: Arc::new(vec![]),
    values: Arc::new(vec![Calcit::Fn {
      id: Arc::from("fn-1"),
      info: Arc::new(CalcitFn {
        name: Arc::from("show"),
        def_ns: Arc::from("app.main"),
        def_ref: None,
        usage: CalcitFnUsageMeta::default(),
        scope: Arc::new(CalcitScope::default()),
        args: Arc::new(CalcitFnArgs::Args(vec![])),
        call_shape: CalcitFnCallShape::fixed(0),
        body: vec![Calcit::Str(Arc::from("ok"))],
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        return_type: DYNAMIC_TYPE.clone(),
        arg_types: vec![],
        rest_type: None,
      }),
    }]),
  }));
  let struct_value = Calcit::StructDef(Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("S"),
    fields: Arc::new(vec![EdnTag::new("v")]),
    declaration_fields: None,
    field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  }));

  for value in [trait_value, impl_value, struct_value] {
    let cloned = value.clone();
    assert_eq!(value, cloned);
    assert_eq!(value.cmp(&cloned), Equal);
    assert_eq!(calcit_hash(&value), calcit_hash(&cloned));
  }
}

#[test]
fn number_hash_distinguishes_negative_and_fractional_values() {
  let samples = [-1.0, -2.0, -3.5, -1000.0, 0.5, 0.25, 0.125, 1.0, 2.0, 1e300, -1e300];
  let mut seen = std::collections::HashSet::new();
  for n in samples {
    assert!(seen.insert(calcit_hash(&Calcit::Number(n))), "hash collision for {n}");
  }
}

#[test]
fn number_hash_matches_eq_for_zero_and_nan() {
  assert_eq!(Calcit::Number(0.0), Calcit::Number(-0.0));
  assert_eq!(calcit_hash(&Calcit::Number(0.0)), calcit_hash(&Calcit::Number(-0.0)));
  assert_eq!(calcit_hash(&Calcit::Number(f64::NAN)), calcit_hash(&Calcit::Number(-f64::NAN)));
}

#[test]
fn map_with_negative_and_fractional_keys_keeps_all_entries() {
  let mut map: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
  for i in 0..2000 {
    map = map.insert(Calcit::Number(-(i as f64) - 1.0), Calcit::Number(i as f64));
    map = map.insert(Calcit::Number(i as f64 / 2000.0 + 0.0001), Calcit::Number(i as f64));
  }
  assert_eq!(map.size(), 4000);
  assert_eq!(map.get(&Calcit::Number(-1001.0)), Some(&Calcit::Number(1000.0)));
}

#[test]
fn node_location_uses_dot_separator() {
  let loc = NodeLocation::new(
    Arc::from("app.comp.sidebar"),
    Arc::from("comp-sidebar"),
    Arc::from(vec![3, 2, 1, 0]),
  );
  assert_eq!(loc.to_string(), "app.comp.sidebar/comp-sidebar @3.2.1.0");
}

#[test]
fn buf_list_compares_by_identity_without_locking() {
  let a = Calcit::BufList(Arc::new(Mutex::new(vec![Calcit::Number(1.0)])));
  let same_content = Calcit::BufList(Arc::new(Mutex::new(vec![Calcit::Number(1.0)])));
  let alias = a.clone();

  // self comparison used to lock the same mutex twice and hang
  assert_eq!(a, a);
  assert_eq!(a, alias);
  assert_eq!(a.cmp(&alias), std::cmp::Ordering::Equal);
  assert_ne!(a, same_content);
  assert_ne!(a.cmp(&same_content), std::cmp::Ordering::Equal);
  assert_eq!(calcit_hash(&a), calcit_hash(&alias));
}

#[test]
fn buf_list_hash_is_stable_across_mutation() {
  let buf = Arc::new(Mutex::new(Vec::new()));
  let value = Calcit::BufList(buf.clone());
  let before = calcit_hash(&value);

  let mut set: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
  set = set.insert(value.clone());
  buf.lock().expect("BufList lock").push(Calcit::Number(1.0));
  // a self-referencing push must not recurse into hashing or comparison either
  buf.lock().expect("BufList lock").push(value.clone());

  assert_eq!(calcit_hash(&value), before);
  assert!(set.contains(&value));
}

#[test]
fn struct_values_from_different_definitions_are_not_equal() {
  let build = |definition_ref: Option<&str>, value: f64| {
    let mut def = CalcitStructDef::from_fields(EdnTag::new("Point"), vec![EdnTag::new("x")]);
    def.definition_ref = definition_ref.map(Arc::from);
    Calcit::Struct(CalcitStructValue::from_values(Arc::new(def), vec![Calcit::Number(value)]))
  };

  let a = build(Some("app.a/Point"), 1.0);
  let b = build(Some("app.b/Point"), 1.0);
  assert_ne!(a, b);
  assert_ne!(a.cmp(&b), Equal);

  // the same definition path stays equal, e.g. after hot code swapping re-creates the definition
  let reloaded = build(Some("app.a/Point"), 1.0);
  assert_eq!(a, reloaded);
  assert_eq!(a.cmp(&reloaded), Equal);
  assert_eq!(calcit_hash(&a), calcit_hash(&reloaded));

  // untyped data (no definition) is a separate identity class: it equals neither distinct
  // nominal definition, so equality stays transitive and agrees with `Ord` and `Hash`
  let untyped = build(None, 1.0);
  assert_ne!(untyped, a);
  assert_ne!(untyped, b);
  assert_ne!(untyped.cmp(&a), Equal);
  assert_ne!(untyped.cmp(&b), Equal);
  assert_ne!(calcit_hash(&untyped), calcit_hash(&a));
  assert_ne!(calcit_hash(&untyped), calcit_hash(&b));
  assert_eq!(untyped, build(None, 1.0));
  assert_eq!(untyped.cmp(&build(None, 1.0)), Equal);
  assert_ne!(untyped, build(None, 2.0));
}

#[test]
fn map_and_set_hash_do_not_depend_on_insertion_order() {
  let keys: Vec<Calcit> = (0..64).map(|i| Calcit::Number(f64::from(i) - 20.5)).collect();

  let mut set_forward: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
  let mut set_backward: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
  let mut map_forward: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
  let mut map_backward: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
  for key in &keys {
    set_forward = set_forward.insert(key.clone());
    map_forward = map_forward.insert(key.clone(), Calcit::Tag(EdnTag::new("v")));
  }
  for key in keys.iter().rev() {
    set_backward = set_backward.insert(key.clone());
    map_backward = map_backward.insert(key.clone(), Calcit::Tag(EdnTag::new("v")));
  }

  assert_eq!(Calcit::Set(set_forward.clone()), Calcit::Set(set_backward.clone()));
  assert_eq!(
    calcit_hash(&Calcit::Set(set_forward.clone())),
    calcit_hash(&Calcit::Set(set_backward))
  );
  assert_eq!(Calcit::Map(map_forward.clone()), Calcit::Map(map_backward.clone()));
  assert_eq!(
    calcit_hash(&Calcit::Map(map_forward.clone())),
    calcit_hash(&Calcit::Map(map_backward))
  );

  // a changed element or value, a missing entry, and key/value swaps must change the hash
  let changed_value = map_forward.insert(keys[0].clone(), Calcit::Tag(EdnTag::new("other")));
  assert_ne!(calcit_hash(&Calcit::Map(map_forward)), calcit_hash(&Calcit::Map(changed_value)));
  let smaller = set_forward.remove(&keys[0]);
  assert_ne!(calcit_hash(&Calcit::Set(set_forward)), calcit_hash(&Calcit::Set(smaller)));
  let swapped: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync()
    .insert(Calcit::Number(1.0), Calcit::Number(2.0))
    .insert(Calcit::Number(2.0), Calcit::Number(1.0));
  let straight: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync()
    .insert(Calcit::Number(1.0), Calcit::Number(1.0))
    .insert(Calcit::Number(2.0), Calcit::Number(2.0));
  assert_ne!(calcit_hash(&Calcit::Map(swapped)), calcit_hash(&Calcit::Map(straight)));
}

#[test]
fn nested_map_and_set_hash_are_consistent_with_equality() {
  let inner_a: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync()
    .insert(Calcit::Number(1.0))
    .insert(Calcit::Number(2.0));
  let inner_b: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync()
    .insert(Calcit::Number(2.0))
    .insert(Calcit::Number(1.0));
  let left: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync().insert(Calcit::Set(inner_a), Calcit::Nil);
  let right: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync().insert(Calcit::Set(inner_b), Calcit::Nil);
  assert_eq!(Calcit::Map(left.clone()), Calcit::Map(right.clone()));
  assert_eq!(calcit_hash(&Calcit::Map(left)), calcit_hash(&Calcit::Map(right)));
}

#[test]
fn cloning_a_buffer_shares_its_bytes() {
  let original = Calcit::Buffer(Arc::from(vec![1u8, 2, 3, 4]));
  let cloned = original.clone();
  let (Calcit::Buffer(a), Calcit::Buffer(b)) = (&original, &cloned) else {
    panic!("buffers expected");
  };
  assert!(Arc::ptr_eq(a, b), "clone must share the allocation");
  assert_eq!(original, cloned);
  assert_eq!(calcit_hash(&original), calcit_hash(&cloned));
  assert_ne!(original, Calcit::Buffer(Arc::from(vec![1u8, 2, 3, 5])));
  assert_eq!(original.to_string(), "(&buffer 01 02 03 04)");
}

#[test]
fn calcit_enum_size_stays_compact() {
  assert!(
    std::mem::size_of::<Calcit>() <= 56,
    "Calcit enum size regressed to {} bytes",
    std::mem::size_of::<Calcit>()
  );
  assert_eq!(std::mem::size_of::<CalcitStructValue>(), 24);
  assert_eq!(std::mem::size_of::<CalcitEnumValue>(), 32);

  let unit_enum_a = CalcitEnumValue::new(Arc::new(Calcit::tag("none")), vec![], None);
  let unit_enum_b = CalcitEnumValue::new(Arc::new(Calcit::tag("none")), vec![], None);
  assert!(Arc::ptr_eq(&unit_enum_a.extra, &unit_enum_b.extra));

  let empty_def = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Marker"), vec![]));
  let empty_struct_a = CalcitStructValue::from_values(empty_def.clone(), vec![]);
  let empty_struct_b = CalcitStructValue::from_values(empty_def, vec![]);
  assert!(Arc::ptr_eq(&empty_struct_a.values, &empty_struct_b.values));
}
