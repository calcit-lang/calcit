use super::super::{resolve_type_value, tag_annotation};
use super::*;
use crate::calcit::{self, CalcitFn, CalcitLocal, CalcitProc, CalcitStructDef, CalcitSymbolInfo};
use cirru_edn::EdnTag;
use std::collections::HashMap;

fn make_local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  let sym: Arc<str> = Arc::from(name);
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym: sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.update"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info,
  })
}

fn make_core_fn(name: &str, arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> CalcitFn {
  let arity = arg_types.len();
  CalcitFn {
    name: Arc::from(name),
    def_ns: Arc::from(calcit::CORE_NS),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(Default::default()),
    args: Arc::new(crate::calcit::CalcitFnArgs::Args(
      (0..arity)
        .map(|idx| u16::try_from(idx).expect("test function arity should fit local indices"))
        .collect(),
    )),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(arity),
    body: vec![],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    arg_types,
    rest_type: None,
  }
}

#[test]
fn js_nullish_exit_proof_keeps_generic_payload_rigid() {
  let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let other = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let expected = CalcitTypeAnnotation::Nullable(payload.clone());
  let scope = ScopeTypes::new();
  assert!(expression_is_proven_for(&Calcit::Nil, &expected, &scope, false));
  assert!(expression_is_proven_for(&make_local("payload", payload), &expected, &scope, false));
  assert!(!expression_is_proven_for(&make_local("other", other), &expected, &scope, false));
  assert!(!expression_is_proven_for(&Calcit::Number(42.0), &expected, &scope, false));
}

#[test]
fn js_ffi_mismatches_include_boundary_guidance() {
  let message = append_js_ffi_type_hint(
    "type mismatch".to_owned(),
    &CalcitTypeAnnotation::Number,
    &CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject)),
  );
  assert!(message.contains("stay opaque after JsNullish checks"));
  assert!(message.contains("unsafe-coerce"));

  let open = append_js_ffi_type_hint(
    "type mismatch".to_owned(),
    &CalcitTypeAnnotation::DynFn,
    &CalcitTypeAnnotation::JsObject,
  );
  assert!(open.contains("local with `let`"));
  assert!(open.contains("guarding an import name directly does not narrow it"));
  assert!(open.contains("not parameter, return or async contracts"));
  assert!(!open.contains("unsafe-coerce"));

  let signature =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit));
  let concrete = append_js_ffi_type_hint("type mismatch".to_owned(), &signature, &CalcitTypeAnnotation::JsObject);
  assert!(concrete.contains("concrete signature still requires"));
  assert!(!concrete.contains("unsafe-coerce"));
  let container = append_js_ffi_type_hint(
    "type mismatch".to_owned(),
    &CalcitTypeAnnotation::DynFn,
    &CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::JsObject)),
  );
  assert!(!container.contains("guard that local"));
  assert_eq!(
    append_js_ffi_type_hint(
      "type mismatch".to_owned(),
      &CalcitTypeAnnotation::DynFn,
      &CalcitTypeAnnotation::Number
    ),
    "type mismatch"
  );
}

#[test]
fn diagnostic_types_preserve_container_members_and_scalar_tags() {
  let list = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
  let map = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::String));

  assert_eq!(diagnostic_type_string(&list), "list<number>");
  assert_eq!(diagnostic_type_string(&map), "map<tag, string>");
  assert_eq!(diagnostic_type_string(&CalcitTypeAnnotation::Number), ":number");
}

#[test]
fn generic_return_contract_still_checks_outer_shape() {
  let body = vec![Calcit::Number(1.0)];
  let expected = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      Arc::new(CalcitTypeAnnotation::String),
    ]),
  ));
  let warnings = RefCell::new(vec![]);

  check_function_return_type(
    &body,
    &expected,
    false,
    &ScopeTypes::new(),
    None,
    CallTypeCheckInfo {
      file_ns: "tests.return",
      def_name: "callback",
      call_location: None,
    },
    &warnings,
  )
  .expect("ordinary checking retains return warnings");

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1, "a generic payload must not erase the Result wrapper contract");
  assert_eq!(warnings[0].code(), Some("E_FN_RETURN_TYPE_MISMATCH"));
}

#[test]
fn generic_return_contract_accepts_matching_wrapper() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let expected = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![generic]),
  ));
  let actual = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let local = CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("value")),
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.return"),
      at_def: Arc::from("callback"),
    }),
    location: None,
    type_info: actual,
  };
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("value"), local.type_info.clone());
  let warnings = RefCell::new(vec![]);

  check_function_return_type(
    &[Calcit::Local(local)],
    &expected,
    false,
    &scope_types,
    None,
    CallTypeCheckInfo {
      file_ns: "tests.return",
      def_name: "callback",
      call_location: None,
    },
    &warnings,
  )
  .expect("ordinary checking retains generic return compatibility");

  assert!(warnings.borrow().is_empty(), "matching generic wrappers should remain valid");
}

#[test]
fn local_function_rest_arguments_are_checked() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let fn_type = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![number.clone(), Arc::new(CalcitTypeAnnotation::Variadic(number.clone()))],
    number,
  ));
  let head_form = make_local("sum", fn_type);
  let Calcit::Local(local) = &head_form else {
    unreachable!("make_local should produce a local")
  };
  let args = CalcitList::from(&[Calcit::Number(1.0), Calcit::Tag(EdnTag::new("bad"))]);
  let warnings = RefCell::new(vec![]);
  let call_info = CallTypeCheckInfo {
    file_ns: "tests.rest",
    def_name: "demo",
    call_location: None,
  };

  check_local_fn_call_arg_types(&head_form, local, &args, &ScopeTypes::new(), &call_info, &warnings);

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1, "typed local rest args should produce one mismatch: {warnings:?}");
  assert_eq!(warnings[0].code(), Some("E_FN_ARG_TYPE_MISMATCH"));
  assert!(warnings[0].message().contains("arg 2 expects type `:number`"));
}

#[test]
fn specialize_dissoc_uses_collection_index_or_key_type() {
  let fn_info = make_core_fn("dissoc", vec![crate::calcit::DYNAMIC_TYPE.clone()]);
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);

  let list_args = CalcitList::from(&[
    make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
    Calcit::Tag(EdnTag::new("bad")),
  ]);
  let list_rest = specialize_core_rest_type(&fn_info, &list_args, &ScopeTypes::new()).expect("list dissoc should specialize");
  assert_eq!(list_rest, number);

  let map_args = CalcitList::from(&[
    make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number))),
    Calcit::Number(0.0),
  ]);
  let map_rest = specialize_core_rest_type(&fn_info, &map_args, &ScopeTypes::new()).expect("map dissoc should specialize");
  assert_eq!(map_rest, string);
}

#[test]
fn specialize_update_uses_struct_field_type_for_callback() {
  let task_struct = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Task"),
    fields: Arc::new(vec![EdnTag::new("done?")]),
    declaration_fields: None,
    field_types: Arc::new(vec![tag_annotation("bool")]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });

  let fn_info = CalcitFn {
    name: Arc::from("update"),
    def_ns: Arc::from(calcit::CORE_NS),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(Default::default()),
    args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![0, 1, 2])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(3),
    body: vec![],
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::struct_type(task_struct.clone())),
      crate::calcit::DYNAMIC_TYPE.clone(),
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      )),
    ],
    rest_type: None,
  };

  let args = CalcitList::from(&[
    make_local("task", Arc::new(CalcitTypeAnnotation::struct_type(task_struct))),
    Calcit::Tag(EdnTag::new("done?")),
    make_local(
      "not",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![tag_annotation("bool")],
        tag_annotation("bool"),
      )),
    ),
  ]);

  let scope_types = ScopeTypes::new();
  let specialized = specialize_core_expected_types(&fn_info, &args, &scope_types, fn_info.arg_types.as_slice())
    .expect("update callback type should specialize from struct field");

  let CalcitTypeAnnotation::Fn(callback) = specialized[2].as_ref() else {
    panic!("specialized callback should be fn type");
  };
  assert!(matches!(callback.arg_types.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Bool)));
  assert!(matches!(callback.return_type.as_ref(), CalcitTypeAnnotation::Bool));
}

#[test]
fn specialize_map_relates_collection_members_and_callback_shapes() {
  let fn_info = make_core_fn(
    "map",
    vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
  );
  let number = Arc::new(CalcitTypeAnnotation::Number);

  for receiver in [
    CalcitTypeAnnotation::List(number.clone()),
    CalcitTypeAnnotation::Set(number.clone()),
  ] {
    let args = CalcitList::from(&[
      make_local("items", Arc::new(receiver)),
      make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    assert!(
      specialize_core_expected_types(&fn_info, &args, &ScopeTypes::new(), &fn_info.arg_types).is_none(),
      "list and set map now resolve through Mappable GAT instead of hardcoded checked_call_contract"
    );
  }

  let map_args = CalcitList::from(&[
    make_local(
      "entries",
      Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number)),
    ),
    make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);
  let map_specialized =
    specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types).expect("map mapper should specialize");
  let CalcitTypeAnnotation::Fn(mapper) = map_specialized[1].as_ref() else {
    panic!("map mapper should be a function");
  };
  // The mapper takes the `Tuple K V` entry and returns a `Tuple K2 V2` pair (#2561).
  assert!(matches!(
    mapper.arg_types.as_slice(),
    [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::Tuple(slots)
      if matches!(slots.as_slice(), [key, value]
        if matches!(key.as_ref(), CalcitTypeAnnotation::Tag) && matches!(value.as_ref(), CalcitTypeAnnotation::Number)))
  ));
  assert!(matches!(
    mapper.return_type.as_ref(),
    CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2
  ));
}

#[test]
fn collection_callback_specialization_skips_syntax_members() {
  let fn_info = make_core_fn(
    "map",
    vec![crate::calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
  );
  let args = CalcitList::from(&[
    make_local(
      "items",
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
        calcit::MacroSyntaxType::Syntax,
      ))))),
    ),
    make_local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);

  assert!(specialize_core_expected_types(&fn_info, &args, &ScopeTypes::new(), &fn_info.arg_types).is_none());
}

#[test]
fn empty_constructor_proof_keeps_generic_members_rigid() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let scope = ScopeTypes::new();
  let families = [
    (CalcitProc::List, CalcitTypeAnnotation::List(t.clone())),
    (CalcitProc::Set, CalcitTypeAnnotation::Set(t.clone())),
    (CalcitProc::NativeMap, CalcitTypeAnnotation::Map(t.clone(), t.clone())),
  ];
  for (proc, expected) in &families {
    let empty = Calcit::from(vec![Calcit::Proc(*proc)]);
    assert!(expression_is_proven_for(&empty, expected, &scope, false));
    for (other, _) in &families {
      if other != proc {
        let wrong_family = Calcit::from(vec![Calcit::Proc(*other)]);
        assert!(!expression_is_proven_for(&wrong_family, expected, &scope, false));
      }
    }
    let open = make_local("open", Arc::new(expected.clone()));
    assert!(!expression_is_proven_for(&open, expected, &scope, false));
  }
  let list_t = CalcitTypeAnnotation::List(t.clone());
  let nonempty = Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(1.0)]);
  assert!(!expression_is_proven_for(&nonempty, &list_t, &scope, false));
  let empty = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
  assert!(!expression_is_proven_for(&empty, &t, &scope, false));
  let dynamic = make_local("open", Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone())));
  assert!(!expression_is_proven_for(&dynamic, &list_t, &scope, false));
}

#[test]
fn empty_fold_accumulator_uses_only_same_family_callback_input() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let typed_list = Arc::new(CalcitTypeAnnotation::List(number));
  let open_list = Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()));
  let callback = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![typed_list.clone(), string.clone()],
    typed_list.clone(),
  ));
  let expected = vec![crate::calcit::DYNAMIC_TYPE.clone(); 3];
  let args = |initial| {
    CalcitList::from(&[
      make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
      initial,
      make_local("callback", callback.clone()),
    ])
  };
  let empty_list = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
  let specialized = specialize_collection_fold_expected_types(&args(empty_list), &ScopeTypes::new(), &expected).unwrap();
  assert_eq!(specialized[1], typed_list);
  for initial in [
    make_local("open", open_list),
    Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Str(Arc::from("existing"))]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Set)]),
    Calcit::Number(0.0),
  ] {
    let original = resolve_type_value(&initial, &ScopeTypes::new()).unwrap();
    let specialized = specialize_collection_fold_expected_types(&args(initial), &ScopeTypes::new(), &expected).unwrap();
    assert_eq!(
      specialized[1], original,
      "only an empty literal of the same family supplies no conflicting element evidence"
    );
  }
}

#[test]
fn specialize_collection_fold_relates_accumulator_and_members() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let expected = vec![
    crate::calcit::DYNAMIC_TYPE.clone(),
    crate::calcit::DYNAMIC_TYPE.clone(),
    Arc::new(CalcitTypeAnnotation::DynFn),
  ];

  for receiver in [
    CalcitTypeAnnotation::List(string.clone()),
    CalcitTypeAnnotation::Set(string.clone()),
  ] {
    let args = CalcitList::from(&[
      make_local("items", Arc::new(receiver.clone())),
      make_local("initial", number.clone()),
      make_local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let specialized =
      specialize_collection_fold_expected_types(&args, &ScopeTypes::new(), &expected).expect("list and set folds should specialize");
    assert_eq!(specialized[0].as_ref(), &receiver);
    assert_eq!(specialized[1], number);
    let CalcitTypeAnnotation::Fn(reducer) = specialized[2].as_ref() else {
      panic!("fold reducer should be a function");
    };
    assert_eq!(reducer.arg_types.as_slice(), &[number.clone(), string.clone()]);
    assert_eq!(reducer.return_type, number);
  }

  let map_args = CalcitList::from(&[
    make_local(
      "entries",
      Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), string)),
    ),
    make_local("initial", number.clone()),
    make_local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);
  let specialized =
    specialize_collection_fold_expected_types(&map_args, &ScopeTypes::new(), &expected).expect("map folds should specialize");
  let CalcitTypeAnnotation::Fn(reducer) = specialized[2].as_ref() else {
    panic!("map fold reducer should be a function");
  };
  assert!(matches!(
    reducer.arg_types.as_slice(),
    [accumulator, pair]
      if accumulator == &number
        && matches!(pair.as_ref(), CalcitTypeAnnotation::Tuple(items)
          if matches!(items.as_slice(), [key, value]
            if matches!(key.as_ref(), CalcitTypeAnnotation::Tag)
              && matches!(value.as_ref(), CalcitTypeAnnotation::String)))
  ));
  assert_eq!(reducer.return_type, number);
}

#[test]
fn map_fold_recognizes_an_open_list_alias_in_the_callback_contract() {
  use crate::program;

  let _guard = program::lock_program_test_state();
  let ns = "tests.fold-open-pair";
  let open_list = Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()));
  program::PROGRAM_CODE_DATA.write().unwrap().insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("OpenPair"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::Nil,
          schema: open_list.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  let alias = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/OpenPair")), Arc::new(vec![])));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let map = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
  let reducer = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone(), alias], number));
  let args = CalcitList::from(&[make_local("map", map), Calcit::Number(0.0), make_local("reducer", reducer)]);
  let expected = &CalcitProc::Foldl.get_type_signature().unwrap().arg_types;
  let specialized = specialize_collection_fold_expected_types(&args, &ScopeTypes::new(), expected).unwrap();
  assert_eq!(specialized[2].as_function().unwrap().arg_types[1], open_list);
}

#[test]
fn specialize_collection_sort_relates_comparator_to_members() {
  let string = Arc::new(CalcitTypeAnnotation::String);
  let receiver = Arc::new(CalcitTypeAnnotation::List(string.clone()));
  let args = CalcitList::from(&[
    make_local("items", receiver.clone()),
    make_local("comparator", Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);
  let expected = CalcitProc::Sort.get_type_signature().expect("sort signature");
  let specialized = specialize_collection_sort_expected_types(&args, &ScopeTypes::new(), &expected.arg_types)
    .expect("typed list sort should specialize");
  assert_eq!(specialized[0], receiver);
  let CalcitTypeAnnotation::Fn(comparator) = specialized[1].as_ref() else {
    panic!("sort comparator should be a function");
  };
  assert_eq!(comparator.arg_types.as_slice(), &[string.clone(), string]);
  assert!(matches!(comparator.return_type.as_ref(), CalcitTypeAnnotation::Number));

  let syntax = Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  let syntax_receiver = Arc::new(CalcitTypeAnnotation::List(syntax));
  let syntax_args = CalcitList::from(&[
    make_local("forms", syntax_receiver.clone()),
    make_local("comparator", Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);
  let syntax_specialized = specialize_collection_sort_expected_types(&syntax_args, &ScopeTypes::new(), &expected.arg_types)
    .expect("Syntax list sort should restore its open comparator contract");
  assert_eq!(syntax_specialized[0], syntax_receiver);
  assert!(matches!(syntax_specialized[1].as_ref(), CalcitTypeAnnotation::DynFn));
}

#[test]
fn specialize_assoc_uses_collection_key_and_value_types() {
  let fn_info = make_core_fn(
    "assoc",
    vec![
      crate::calcit::DYNAMIC_TYPE.clone(),
      crate::calcit::DYNAMIC_TYPE.clone(),
      crate::calcit::DYNAMIC_TYPE.clone(),
    ],
  );
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);

  let list_args = CalcitList::from(&[
    make_local("items", Arc::new(CalcitTypeAnnotation::List(string.clone()))),
    Calcit::Tag(EdnTag::new("bad")),
    Calcit::Number(0.0),
  ]);
  let list_specialized = specialize_core_expected_types(&fn_info, &list_args, &ScopeTypes::new(), &fn_info.arg_types)
    .expect("list association should specialize");
  assert_eq!(list_specialized[1], number);
  assert_eq!(list_specialized[2], string);

  let map_args = CalcitList::from(&[
    make_local("counts", Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()))),
    Calcit::Number(0.0),
    Calcit::Tag(EdnTag::new("bad")),
  ]);
  let map_specialized = specialize_core_expected_types(&fn_info, &map_args, &ScopeTypes::new(), &fn_info.arg_types)
    .expect("map association should specialize");
  assert_eq!(map_specialized[1], string);
  assert_eq!(map_specialized[2], number);

  let task_struct = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Task"),
    fields: Arc::new(vec![EdnTag::new("done?")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Bool)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let struct_args = CalcitList::from(&[
    make_local("task", Arc::new(CalcitTypeAnnotation::struct_type(task_struct.clone()))),
    Calcit::Tag(EdnTag::new("done?")),
    Calcit::Number(0.0),
  ]);
  let struct_specialized = specialize_core_expected_types(&fn_info, &struct_args, &ScopeTypes::new(), &fn_info.arg_types)
    .expect("struct association should specialize from field evidence");
  assert!(matches!(struct_specialized[2].as_ref(), CalcitTypeAnnotation::Bool));

  let optional_struct_args = CalcitList::from(&[
    make_local(
      "maybe-task",
      Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::struct_type(
        task_struct,
      )))),
    ),
    Calcit::Tag(EdnTag::new("done?")),
    Calcit::Bool(false),
  ]);
  assert!(
    specialize_core_expected_types(&fn_info, &optional_struct_args, &ScopeTypes::new(), &fn_info.arg_types).is_none(),
    "Option<Struct> is an Enum wrapper and must be narrowed before Struct association"
  );

  let result_enum_def = Arc::new(
    crate::calcit::CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
      vec![Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("number")] as &[Calcit])))],
    ))
    .expect("build Result enum"),
  );
  let enum_args = CalcitList::from(&[
    make_local("result", Arc::new(CalcitTypeAnnotation::enum_type(result_enum_def))),
    Calcit::Tag(EdnTag::new("bad")),
    Calcit::Number(0.0),
  ]);
  let enum_specialized = specialize_core_expected_types(&fn_info, &enum_args, &ScopeTypes::new(), &fn_info.arg_types)
    .expect("enum association should specialize its payload index");
  assert!(matches!(enum_specialized[1].as_ref(), CalcitTypeAnnotation::Number));
}

fn fn_type_with_features(features: &[&str]) -> Arc<CalcitTypeAnnotation> {
  let CalcitTypeAnnotation::Fn(signature) =
    CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit))
  else {
    unreachable!("from_function_parts builds a Fn")
  };
  let mut updated = signature.as_ref().clone();
  updated.features = Arc::new(features.iter().map(|feature| EdnTag::from(*feature)).collect());
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))
}

#[test]
fn callback_effect_mismatch_reports_missing_effects_and_pass_hint() {
  let pure_cb = fn_type_with_features(&[]);
  let state_io_cb = fn_type_with_features(&["state", "io"]);
  let hof = CalcitFn {
    name: Arc::from("apply-op"),
    def_ns: Arc::from("app.main"),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(Default::default()),
    args: Arc::new(crate::calcit::CalcitFnArgs::Args(vec![0, 1])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(2),
    body: vec![],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number), pure_cb.clone()],
    rest_type: None,
  };
  let head_form = Calcit::Import(crate::calcit::CalcitImport {
    ns: Arc::from("app.main"),
    def: Arc::from("apply-op"),
    info: Arc::new(crate::calcit::ImportInfo::NsAs {
      alias: Arc::from("main"),
      at_ns: Arc::from("app.main"),
      at_def: Arc::from("main!"),
    }),
    def_id: None,
  });
  let args = CalcitList::from(&[Calcit::Number(1.0), make_local("dispatch", state_io_cb.clone())]);
  let warnings = RefCell::new(vec![]);
  let call_info = CallTypeCheckInfo {
    file_ns: "app.main",
    def_name: "main!",
    call_location: None,
  };

  check_user_fn_arg_types(&hof, &head_form, &args, &ScopeTypes::new(), &call_info, &warnings);

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1, "expected one E_FN_ARG_TYPE_MISMATCH: {warnings:?}");
  assert_eq!(warnings[0].code(), Some("E_FN_ARG_TYPE_MISMATCH"));
  assert!(
    warnings[0].message().contains("`:state`, `:io`"),
    "message should name disallowed effects: {}",
    warnings[0].message()
  );
  let hint = warnings[0].hint().expect("effect mismatch should include fix hint");
  assert!(
    hint.contains("(:features :state :io)"),
    "hint should suggest concrete features: {hint}"
  );
  assert!(hint.contains("(:features :pass)"), "hint should suggest :pass forwarding: {hint}");
  assert!(
    hint.contains("arg 2 of `app.main/apply-op`"),
    "hint should identify callee parameter: {hint}"
  );

  // Partial overlap: expected allows :state, actual carries :state and :io.
  let state_cb = fn_type_with_features(&["state"]);
  let partial = callback_effect_mismatch_for_target(&state_cb, &state_io_cb, "arg 2 of `app.main/apply-op`", true)
    .expect("partial effect overlap should still report missing :io");
  assert!(partial.detail.contains("`:io`"), "{}", partial.detail);
  assert!(!partial.detail.contains("`:state`"), "{}", partial.detail);
  assert!(partial.hint.contains("(:features :state :io)"), "{}", partial.hint);
  assert!(partial.hint.contains("(:features :pass)"), "{}", partial.hint);

  // `:pass` callback escaping into a non-`:pass` slot.
  let pass_cb = fn_type_with_features(&["pass"]);
  let pass_escape = callback_effect_mismatch_for_target(&pure_cb, &pass_cb, "arg 2 of `app.main/apply-op`", true)
    .expect(":pass callback into pure slot should report mismatch");
  assert!(pass_escape.detail.contains(":pass"), "{}", pass_escape.detail);
  assert!(pass_escape.hint.contains("(:features :pass)"), "{}", pass_escape.hint);

  // Stored struct fields cannot use `:pass`; hint must only suggest concrete features.
  let struct_field = callback_effect_mismatch_for_target(&pure_cb, &state_io_cb, "struct `Button` field `:on-click`", false)
    .expect("struct field effect mismatch should report hint");
  assert!(struct_field.hint.contains("(:features :state :io)"), "{}", struct_field.hint);
  assert!(!struct_field.hint.contains("(:features :pass)"), "{}", struct_field.hint);
}

#[test]
fn user_fn_arg_mismatch_includes_parameter_name_provenance_and_fix_hints() {
  let make_user_fn = |name: &str, param_names: &[&str], arg_types: Vec<Arc<CalcitTypeAnnotation>>| CalcitFn {
    name: Arc::from(name),
    def_ns: Arc::from("demo.app"),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(Default::default()),
    args: Arc::new(crate::calcit::CalcitFnArgs::Args(
      param_names.iter().map(|p| CalcitLocal::track_sym(&Arc::from(*p))).collect(),
    )),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(arg_types.len()),
    body: vec![],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    arg_types,
    rest_type: None,
  };

  let call_info = CallTypeCheckInfo {
    file_ns: "demo.app",
    def_name: "main",
    call_location: None,
  };

  // 1. Plain parameter type mismatch names the parameter in the hint.
  let greet_fn = make_user_fn(
    "greet",
    &["user-name", "age"],
    vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Number)],
  );
  let head_greet = Calcit::Fn {
    id: Arc::from("demo.app/greet"),
    info: Arc::new(greet_fn.clone()),
  };
  let warnings = RefCell::new(vec![]);
  check_user_fn_arg_types(
    &greet_fn,
    &head_greet,
    &CalcitList::from(&[Calcit::Str(Arc::from("Ada")), Calcit::Str(Arc::from("thirty"))]),
    &ScopeTypes::new(),
    &call_info,
    &warnings,
  );
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_FN_ARG_TYPE_MISMATCH"));
  assert!(warnings[0].message().contains("arg 2 expects type `:number`, but got `:string`"));
  assert_eq!(
    warnings[0].hint(),
    Some("parameter `age` of `demo.app/greet` is declared as `:number` (got `:string`)")
  );

  // 2. Passing plain T where Option<T> is expected suggests Option :some.
  let find_fn = make_user_fn(
    "find-user",
    &["email"],
    vec![Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ))],
  );
  let head_find = Calcit::Fn {
    id: Arc::from("demo.app/find-user"),
    info: Arc::new(find_fn.clone()),
  };
  let warnings = RefCell::new(vec![]);
  check_user_fn_arg_types(
    &find_fn,
    &head_find,
    &CalcitList::from(&[Calcit::Str(Arc::from("ada@example.com"))][..]),
    &ScopeTypes::new(),
    &call_info,
    &warnings,
  );
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  let hint = warnings[0].hint().expect("Option mismatch should carry a hint");
  assert!(hint.contains("parameter `email` of `demo.app/find-user`"), "got: {hint}");
  assert!(hint.contains("Option :some"), "got: {hint}");

  // 3. Passing Ref<Number> where Number is expected suggests @<ref>.
  let consume_fn = make_user_fn("consume", &["count"], vec![Arc::new(CalcitTypeAnnotation::Number)]);
  let head_consume = Calcit::Fn {
    id: Arc::from("demo.app/consume"),
    info: Arc::new(consume_fn.clone()),
  };
  let ref_local = make_local(
    "counter",
    Arc::new(CalcitTypeAnnotation::Ref(
      Arc::new(CalcitTypeAnnotation::Number),
      crate::calcit::FnOpenReasonNote(None),
    )),
  );
  let warnings = RefCell::new(vec![]);
  check_user_fn_arg_types(
    &consume_fn,
    &head_consume,
    &CalcitList::from(&[ref_local][..]),
    &ScopeTypes::new(),
    &call_info,
    &warnings,
  );
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  let hint = warnings[0].hint().expect("Ref mismatch should carry a hint");
  assert!(hint.contains("parameter `count` of `demo.app/consume`"), "got: {hint}");
  assert!(hint.contains("deref the `Ref` with `@<ref>`"), "got: {hint}");
}

#[test]
fn return_type_mismatch_includes_schema_provenance_and_fix_hints() {
  // 1. Returning Number when Result<Number, String> is declared suggests Result :ok.
  let result_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let warnings = RefCell::new(vec![]);
  check_function_return_type(
    &[Calcit::Number(1.0)],
    &result_ty,
    false,
    &ScopeTypes::new(),
    None,
    CallTypeCheckInfo {
      file_ns: "tests.return",
      def_name: "load",
      call_location: None,
    },
    &warnings,
  )
  .expect("return mismatch emits warning");
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_FN_RETURN_TYPE_MISMATCH"));
  let hint = warnings[0].hint().expect("return mismatch should include a hint");
  assert!(hint.contains("return schema of `tests.return/load`"), "got: {hint}");
  assert!(hint.contains("Result :ok"), "got: {hint}");

  // 2. Returning Result<Number, String> when Number is declared suggests unwrapping.
  let result_local = make_local("res", result_ty);
  let mut scope = ScopeTypes::new();
  scope.insert(
    Arc::from("res"),
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
    )),
  );
  let warnings = RefCell::new(vec![]);
  check_function_return_type(
    &[result_local],
    &Arc::new(CalcitTypeAnnotation::Number),
    false,
    &scope,
    None,
    CallTypeCheckInfo {
      file_ns: "tests.return",
      def_name: "unwrap-needed",
      call_location: None,
    },
    &warnings,
  )
  .expect("return mismatch emits warning");
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  let hint = warnings[0].hint().expect("Result-to-Number return mismatch should include a hint");
  assert!(
    hint.contains("unwrap the `Result` with `let?`, `match`, or `.unwrap-or`"),
    "got: {hint}"
  );
}
