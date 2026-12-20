use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  self, Calcit, CalcitEnumDef, CalcitList, CalcitLocal, CalcitStructDef, CalcitStructValue, CalcitSymbolInfo, CalcitTypeAnnotation,
};

use super::{super::ScopeTypes, is_syntax_member, resolve_checked_call_contract};

pub(super) fn symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests"),
      at_def: Arc::from("checked_call_contract"),
    }),
    location: None,
  }
}

pub(super) fn result_enum(namespace: &str) -> Arc<CalcitEnumDef> {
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
    .expect("valid Result enum")
    .with_definition_ref(namespace, "Result"),
  )
}

pub(super) fn local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from(name)),
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.checked-call"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info,
  })
}

#[test]
fn sequence_associated_item_projection_replaces_hardcoded_checked_contracts() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  for (receiver, member) in [
    (Arc::new(CalcitTypeAnnotation::List(number.clone())), number),
    (Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)),
    (
      Arc::new(CalcitTypeAnnotation::enum_type(result_enum(calcit::CORE_NS))),
      crate::calcit::DYNAMIC_TYPE.clone(),
    ),
  ] {
    let seq_trait = calcit::CalcitTrait::new_reference("calcit.core/Sequence");
    assert!(receiver.satisfies_trait_bound(&seq_trait));
    assert_eq!(
      CalcitTypeAnnotation::project_associated_type(receiver.clone(), EdnTag::new("Item")),
      member
    );
    for operation in ["first", "last", "nth"] {
      let mut args = vec![local("sequence", receiver.clone())];
      if operation == "nth" {
        args.push(Calcit::Number(0.0));
      }
      let args = CalcitList::from(args.as_slice());
      assert!(
        resolve_checked_call_contract(calcit::CORE_NS, operation, &args, &ScopeTypes::new()).is_none(),
        "`{operation}` now resolves through the `Sequence` associated-type schema instead of a hardcoded contract"
      );
    }
  }
}

#[test]
fn mappable_gat_replaces_hardcoded_list_and_set_map_contract() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let list_receiver = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let set_receiver = Arc::new(CalcitTypeAnnotation::Set(number.clone()));
  let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number], string.clone()));
  let list_args = CalcitList::from(&[local("items", list_receiver.clone()), local("render", mapper.clone())] as &[Calcit]);
  let set_args = CalcitList::from(&[local("items", set_receiver.clone()), local("render", mapper)] as &[Calcit]);

  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "map", &list_args, &ScopeTypes::new()).is_none(),
    "`map` on List now resolves through the `Mappable` GAT schema instead of a hardcoded contract"
  );
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "map", &set_args, &ScopeTypes::new()).is_none(),
    "`map` on Set now resolves through the `Mappable` GAT schema instead of a hardcoded contract"
  );
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type_for_trait_with_args(
      list_receiver,
      EdnTag::new("Mapped"),
      Arc::new(vec![string.clone()]),
      Some("calcit.core/Mappable"),
    ),
    Arc::new(CalcitTypeAnnotation::List(string.clone()))
  );
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type_for_trait_with_args(
      set_receiver,
      EdnTag::new("Mapped"),
      Arc::new(vec![string.clone()]),
      Some("calcit.core/Mappable"),
    ),
    Arc::new(CalcitTypeAnnotation::Set(string))
  );
}

#[test]
fn map_list_kv_contract_preserves_both_map_members_and_callback_output() {
  let key = Arc::new(CalcitTypeAnnotation::Tag);
  let value = Arc::new(CalcitTypeAnnotation::String);
  let output = Arc::new(CalcitTypeAnnotation::Number);
  let receiver = Arc::new(CalcitTypeAnnotation::Map(key.clone(), value.clone()));
  let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![key.clone(), value.clone()],
    output.clone(),
  ));
  let args = CalcitList::from(&[local("options", receiver.clone()), local("measure", mapper)] as &[Calcit]);

  let contract = resolve_checked_call_contract(calcit::CORE_NS, "map-list-kv", &args, &ScopeTypes::new())
    .expect("typed map-list-kv should have a checked contract");
  let expected_types = contract.expected_types.as_ref().expect("map-list-kv should bind checking evidence");
  assert_eq!(expected_types[0], receiver);
  let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
    panic!("map-list-kv callback should be checked as a function");
  };
  assert_eq!(callback.arg_types.as_slice(), &[key, value]);
  assert_eq!(callback.return_type, output);
  assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::List(output)));
  assert_eq!(contract.lowering, None);
}

#[test]
fn map_indexed_contract_preserves_open_members_without_narrowing_them() {
  let dynamic = crate::calcit::DYNAMIC_TYPE.clone();
  let output = Arc::new(CalcitTypeAnnotation::List(dynamic.clone()));
  let receiver = Arc::new(CalcitTypeAnnotation::List(dynamic.clone()));
  let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number), dynamic.clone()],
    output.clone(),
  ));
  let args = CalcitList::from(&[local("items", receiver.clone()), local("with-index", mapper)] as &[Calcit]);

  let contract = resolve_checked_call_contract(calcit::CORE_NS, "map-indexed", &args, &ScopeTypes::new())
    .expect("typed map-indexed should derive one receiver-bound contract");
  let expected_types = contract.expected_types.as_ref().expect("map-indexed should bind callback evidence");
  assert_eq!(expected_types[0], receiver);
  let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
    panic!("map-indexed callback should be checked as a function");
  };
  assert_eq!(callback.arg_types.as_slice(), &[Arc::new(CalcitTypeAnnotation::Number), dynamic]);
  assert_eq!(callback.return_type, output);
  assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::List(output)));
  assert_eq!(contract.lowering, None);
}

#[test]
fn result_map_contract_preserves_ok_error_and_callback_output_types() {
  let input = Arc::new(CalcitTypeAnnotation::Tag);
  let error = Arc::new(CalcitTypeAnnotation::String);
  let output = Arc::new(CalcitTypeAnnotation::Number);
  let receiver = CalcitTypeAnnotation::core_result_type(input.clone(), error.clone());
  let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![input.clone()], output.clone()));
  let args = CalcitList::from(&[local("result", receiver.clone()), local("measure", mapper)] as &[Calcit]);

  let contract = resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new())
    .expect("typed result:map should have a checked contract");
  let expected_types = contract.expected_types.as_ref().expect("result:map should bind checking evidence");
  assert_eq!(expected_types[0], receiver);
  let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
    panic!("result:map callback should be checked as a function");
  };
  assert_eq!(callback.arg_types.as_slice(), &[input]);
  assert_eq!(callback.return_type, output);
  assert_eq!(contract.return_type, CalcitTypeAnnotation::core_result_type(output, error));
  assert_eq!(contract.lowering, None);
}

#[test]
fn result_map_contract_checks_constructor_produced_core_result_locals() {
  let input = Arc::new(CalcitTypeAnnotation::String);
  let error = Arc::new(CalcitTypeAnnotation::Tag);
  let output = Arc::new(CalcitTypeAnnotation::Number);
  let receiver = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum(calcit::CORE_NS),
    Arc::new(vec![input.clone(), error.clone()]),
  ));
  let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![input.clone()], output.clone()));
  let args = CalcitList::from(&[local("constructed", receiver.clone()), local("measure", mapper)] as &[Calcit]);

  let contract = resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new())
    .expect("constructor-produced core Result should retain its checked map contract");
  let expected_types = contract.expected_types.as_ref().expect("result:map should bind checking evidence");
  assert_eq!(expected_types[0], receiver);
  let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
    panic!("result:map callback should be checked as a function");
  };
  assert_eq!(callback.arg_types.as_slice(), &[input]);
  assert_eq!(callback.return_type, output);
  assert_eq!(contract.return_type, CalcitTypeAnnotation::core_result_type(output, error));

  let user_receiver = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum("app.models"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Tag)]),
  ));
  let user_args = CalcitList::from(&[
    local("user-result", user_receiver),
    local(
      "measure",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Number),
      )),
    ),
  ] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "result:map", &user_args, &ScopeTypes::new()).is_none(),
    "a user enum with the same short name must not acquire the core Result contract"
  );

  let user_ref = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("app.models/Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Tag)]),
  ));
  let args = CalcitList::from(&[
    local("user-result-ref", user_ref),
    local(
      "measure",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Number),
      )),
    ),
  ] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new()).is_none(),
    "an explicitly user-qualified Result reference must not acquire the core contract"
  );
}

#[test]
fn iterable_associated_item_projection_replaces_hardcoded_checked_contracts() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let tag = Arc::new(CalcitTypeAnnotation::Tag);
  let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let set_type = Arc::new(CalcitTypeAnnotation::Set(tag.clone()));
  let map_type = Arc::new(CalcitTypeAnnotation::Map(tag.clone(), number.clone()));
  let predicate = Arc::new(CalcitTypeAnnotation::DynFn);

  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(list_type.clone(), EdnTag::new("Item")),
    number
  );
  assert_eq!(CalcitTypeAnnotation::project_associated_type(set_type, EdnTag::new("Item")), tag);
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(map_type, EdnTag::new("Item")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tag, number])))
  );

  for fn_name in ["any?", "every?", "each"] {
    let args = CalcitList::from(&[local("items", list_type.clone()), local("predicate", predicate.clone())] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, fn_name, &args, &ScopeTypes::new()).is_none(),
      "{fn_name} should use its pure Iterable associated-type schema instead of a hardcoded checked contract"
    );
  }
}

#[test]
fn iteration_contracts_keep_syntax_members_open() {
  let syntax = Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  for member in [syntax.clone(), Arc::new(CalcitTypeAnnotation::List(syntax))] {
    let syntax_args = CalcitList::from(&[
      local("forms", Arc::new(CalcitTypeAnnotation::List(member))),
      local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, "map", &syntax_args, &ScopeTypes::new()).is_none(),
      "macro syntax lists no longer require a hardcoded map contract"
    );
  }
  assert!(!is_syntax_member(&CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone())));
}

#[test]
fn lookup_and_updatable_projections_replace_hardcoded_get_and_collection_update_contracts() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let map_type = Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()));
  let lookup_trait = calcit::CalcitTrait::new_reference("calcit.core/Lookup");
  let updatable_trait = calcit::CalcitTrait::new_reference("calcit.core/Updatable");

  assert!(map_type.satisfies_trait_bound(&lookup_trait));
  assert!(map_type.satisfies_trait_bound(&updatable_trait));
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(map_type.clone(), EdnTag::new("Key")),
    string
  );
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(map_type.clone(), EdnTag::new("Value")),
    number
  );
  let get_args = CalcitList::from(&[local("counts", map_type), Calcit::Str(Arc::from("a"))] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "get", &get_args, &ScopeTypes::new()).is_none(),
    "`get` now resolves through the `Lookup` associated-type schema instead of a hardcoded contract"
  );

  let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  assert!(list_type.satisfies_trait_bound(&updatable_trait));
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(list_type.clone(), EdnTag::new("Key")),
    number
  );
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(list_type.clone(), EdnTag::new("Value")),
    number
  );
  let updater = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], number));
  let update_args = CalcitList::from(&[local("items", list_type), Calcit::Number(0.0), local("increment", updater)] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "update", &update_args, &ScopeTypes::new()).is_none(),
    "`update` on List/Map now resolves through the `Updatable` associated-type schema instead of a hardcoded contract"
  );
}

#[test]
fn open_receivers_keep_the_compatibility_path() {
  let args = CalcitList::from(&[
    local("items", crate::calcit::DYNAMIC_TYPE.clone()),
    local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
  ] as &[Calcit]);
  assert!(resolve_checked_call_contract(calcit::CORE_NS, "map", &args, &ScopeTypes::new()).is_none());

  let predicate_args = CalcitList::from(&[
    local("items", crate::calcit::DYNAMIC_TYPE.clone()),
    local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
  ] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "every?", &predicate_args, &ScopeTypes::new()).is_none(),
    "an open receiver must not invent a callback member type"
  );

  let slot_args = CalcitList::from(&[
    local("items", Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unbound-items")))),
    local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
  ] as &[Calcit]);
  assert!(resolve_checked_call_contract(calcit::CORE_NS, "map", &slot_args, &ScopeTypes::new()).is_none());

  let syntax_args = CalcitList::from(&[
    local(
      "forms",
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
        calcit::MacroSyntaxType::Syntax,
      ))))),
    ),
    local("transform", Arc::new(CalcitTypeAnnotation::DynFn)),
  ] as &[Calcit]);
  assert!(resolve_checked_call_contract(calcit::CORE_NS, "map", &syntax_args, &ScopeTypes::new()).is_none());
}

#[test]
fn map_lookup_preserves_cross_namespace_keys_and_nested_option_payloads() {
  let account = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("accounts/User"), Arc::new(vec![])));
  let optional_number = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  let receiver = Arc::new(CalcitTypeAnnotation::Map(account.clone(), optional_number.clone()));
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(receiver.clone(), EdnTag::new("Key")),
    account
  );
  assert_eq!(
    CalcitTypeAnnotation::project_associated_type(receiver, EdnTag::new("Value")),
    optional_number,
    "lookup absence must not flatten a field payload that is already Option"
  );
}
