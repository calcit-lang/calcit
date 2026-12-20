use std::{cell::RefCell, sync::Arc};

use cirru_edn::EdnTag;

use crate::calcit::{
  self, Calcit, CalcitAssociatedTypeBinding, CalcitAssociatedTypeDecl, CalcitFn, CalcitGenericBound, CalcitImpl, CalcitList,
  CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, type_annotation::CallTypeProof,
};

use super::{
  super::{ScopeTypes, type_checking::CallTypeCheckInfo},
  collection_checks::{check_collection_update_call, fold_collection_receiver_error},
  tests_contracts::{local, result_enum, symbol},
};

#[test]
fn trait_scoped_assoc_projection_disambiguates_lookup_and_updatable_in_both_orders() {
  let mut lookup_trait = CalcitTrait::new_reference("calcit.core/Lookup");
  lookup_trait.associated_types = Arc::new(vec![
    CalcitAssociatedTypeDecl::simple(EdnTag::new("Key")),
    CalcitAssociatedTypeDecl::simple(EdnTag::new("Value")),
  ]);
  let lookup_trait = Arc::new(lookup_trait);

  let mut updatable_trait = CalcitTrait::new_reference("calcit.core/Updatable");
  updatable_trait.associated_types = Arc::new(vec![
    CalcitAssociatedTypeDecl::simple(EdnTag::new("Key")),
    CalcitAssociatedTypeDecl::simple(EdnTag::new("Value")),
  ]);
  let updatable_trait = Arc::new(updatable_trait);

  let lookup_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("DualLookup"),
    origin: Some(lookup_trait),
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![
      CalcitAssociatedTypeBinding::simple(EdnTag::new("Key"), Arc::new(CalcitTypeAnnotation::String)),
      CalcitAssociatedTypeBinding::simple(EdnTag::new("Value"), Arc::new(CalcitTypeAnnotation::Number)),
    ]),
  });
  let updatable_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("DualUpdatable"),
    origin: Some(updatable_trait.clone()),
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![
      CalcitAssociatedTypeBinding::simple(EdnTag::new("Key"), Arc::new(CalcitTypeAnnotation::Tag)),
      CalcitAssociatedTypeBinding::simple(EdnTag::new("Value"), Arc::new(CalcitTypeAnnotation::String)),
    ]),
  });

  for (order_name, impls) in [
    ("Lookup-then-Updatable", vec![lookup_impl.clone(), updatable_impl.clone()]),
    ("Updatable-then-Lookup", vec![updatable_impl, lookup_impl]),
  ] {
    let struct_def = Arc::new(CalcitStructDef {
      name: EdnTag::new("DualBox"),
      fields: Arc::new(vec![]),
      declaration_fields: None,
      field_types: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      definition_ref: None,
      impls,
    });
    let receiver = Arc::new(CalcitTypeAnnotation::Struct(struct_def, Arc::new(vec![])));

    assert_eq!(
      CalcitTypeAnnotation::project_associated_type_for_trait(receiver.clone(), EdnTag::new("Key"), Some("calcit.core/Lookup")),
      Arc::new(CalcitTypeAnnotation::String),
      "{order_name}: Lookup::Key must be String"
    );
    assert_eq!(
      CalcitTypeAnnotation::project_associated_type_for_trait(receiver.clone(), EdnTag::new("Value"), Some("calcit.core/Lookup")),
      Arc::new(CalcitTypeAnnotation::Number),
      "{order_name}: Lookup::Value must be Number"
    );
    assert_eq!(
      CalcitTypeAnnotation::project_associated_type_for_trait(receiver.clone(), EdnTag::new("Key"), Some("calcit.core/Updatable")),
      Arc::new(CalcitTypeAnnotation::Tag),
      "{order_name}: Updatable::Key must be Tag"
    );
    assert_eq!(
      CalcitTypeAnnotation::project_associated_type_for_trait(receiver.clone(), EdnTag::new("Value"), Some("calcit.core/Updatable")),
      Arc::new(CalcitTypeAnnotation::String),
      "{order_name}: Updatable::Value must be String"
    );

    // Verify CallTypeProof with Updatable where-bound accepts Tag + (String -> String) and rejects (Number -> Number).
    let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let t_key = Arc::new(CalcitTypeAnnotation::AssocType(t_var.clone(), EdnTag::new("Key"), Arc::new(vec![])));
    let t_val = Arc::new(CalcitTypeAnnotation::AssocType(
      t_var.clone(),
      EdnTag::new("Value"),
      Arc::new(vec![]),
    ));
    let cb_expected = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![t_val.clone()], t_val));
    let updatable_bounds = vec![CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![updatable_trait.clone()]),
    }];
    let valid_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::String),
    ));
    let invalid_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
    ));

    let expected_all = vec![t_var.clone(), t_key.clone(), cb_expected.clone()];
    let actual_ok = vec![receiver.clone(), Arc::new(CalcitTypeAnnotation::Tag), valid_cb.clone()];
    let mut proof_ok = CallTypeProof::new(&[Arc::from("T")], &expected_all, &actual_ok).with_where_bounds(&updatable_bounds);
    assert!(proof_ok.prove(&receiver, &t_var).is_proven(), "{order_name}: receiver");
    assert!(
      proof_ok.prove(&CalcitTypeAnnotation::Tag, &t_key).is_proven(),
      "{order_name}: Updatable::Key should accept Tag"
    );
    assert!(
      proof_ok.prove(&valid_cb, &cb_expected).is_proven(),
      "{order_name}: Updatable callback should accept String -> String"
    );

    let actual_bad = vec![receiver.clone(), Arc::new(CalcitTypeAnnotation::Tag), invalid_cb.clone()];
    let mut proof_bad = CallTypeProof::new(&[Arc::from("T")], &expected_all, &actual_bad).with_where_bounds(&updatable_bounds);
    assert!(proof_bad.prove(&receiver, &t_var).is_proven());
    assert!(
      proof_bad.prove(&invalid_cb, &cb_expected).is_mismatch(),
      "{order_name}: Updatable callback must reject Number -> Number (Lookup::Value)"
    );
  }

  // Plain Struct without attached Updatable must NOT satisfy Updatable generically.
  let plain_struct = Arc::new(CalcitStructDef {
    name: EdnTag::new("PlainPoint"),
    fields: Arc::new(vec![EdnTag::new("x")]),
    declaration_fields: Some(Arc::new(vec![EdnTag::new("x")])),
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    field_defaults: Arc::new(vec![None]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    definition_ref: None,
    impls: vec![],
  });
  let plain_ty = Arc::new(CalcitTypeAnnotation::Struct(plain_struct, Arc::new(vec![])));
  assert!(
    !CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES.contains(&"Updatable"),
    "plain Struct must not declare Updatable as a builtin generic trait"
  );
  assert!(
    !plain_ty.has_attached_trait_impl(&updatable_trait),
    "plain Struct must not report an attached Updatable impl"
  );
}

#[test]
fn fold_collection_receiver_error_distinguishes_supported_open_and_closed_types() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let list_ty = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let set_ty = Arc::new(CalcitTypeAnnotation::Set(number.clone()));
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
  let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    number.clone(),
    Arc::new(CalcitTypeAnnotation::String),
  ])));

  for supported in [&list_ty, &set_ty, &map_ty, &tuple_ty] {
    assert!(
      fold_collection_receiver_error(supported).is_none(),
      "expected supported: {supported}"
    );
  }

  for open in [
    &crate::calcit::DYNAMIC_TYPE,
    &crate::calcit::type_annotation::NEVER_TYPE,
    &Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    &Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unbound-slot"))),
    &Arc::new(CalcitTypeAnnotation::Nullable(list_ty)),
  ] {
    assert!(fold_collection_receiver_error(open).is_none(), "expected open: {open}");
  }

  let any_struct_ty = CalcitTypeAnnotation::parse_type_annotation_form(&symbol("AnyStruct"));
  let result_enum_ty = Arc::new(CalcitTypeAnnotation::Enum(
    result_enum(calcit::CORE_NS),
    Arc::new(vec![number.clone(), Arc::new(CalcitTypeAnnotation::String)]),
  ));
  for unsupported in [
    &number,
    &Arc::new(CalcitTypeAnnotation::String),
    &Arc::new(CalcitTypeAnnotation::Bool),
    &Arc::new(CalcitTypeAnnotation::Tag),
    &Arc::new(CalcitTypeAnnotation::Nil),
    &Arc::new(CalcitTypeAnnotation::Unit),
    &Arc::new(CalcitTypeAnnotation::FfiResource),
    &Arc::new(CalcitTypeAnnotation::JsObject),
    &any_struct_ty,
    &result_enum_ty,
    &Arc::new(CalcitTypeAnnotation::Nullable(number.clone())),
  ] {
    assert!(
      fold_collection_receiver_error(unsupported).is_some(),
      "expected unsupported: {unsupported}"
    );
  }
}

#[test]
fn collection_update_call_checks_closed_receivers_and_dissoc_arity() {
  let make_fn = |name: &str| CalcitFn {
    name: Arc::from(name),
    def_ns: Arc::from(calcit::CORE_NS),
    def_ref: None,
    usage: Default::default(),
    scope: Arc::new(Default::default()),
    args: Arc::new(calcit::CalcitFnArgs::Args(vec![])),
    call_shape: calcit::CalcitFnCallShape::fixed(0),
    body: vec![],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: calcit::DYNAMIC_TYPE.clone(),
    arg_types: vec![],
    rest_type: None,
  };
  let head = |name: &str| {
    Calcit::Import(calcit::CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from(name),
      info: Arc::new(calcit::ImportInfo::Core {
        at_ns: Arc::from("tests.collection-update"),
      }),
      def_id: None,
    })
  };
  let call_info = CallTypeCheckInfo {
    file_ns: "tests.collection-update",
    def_name: "demo",
    call_location: None,
  };
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let list_num = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let map_tag_num = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
  let mixed_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    number,
    Arc::new(CalcitTypeAnnotation::String),
  ])));

  for (op, args, expected_code) in [
    (
      "assoc",
      vec![Calcit::Number(42.0), Calcit::Tag(EdnTag::new("x")), Calcit::Number(1.0)],
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "dissoc",
      vec![Calcit::Number(42.0), Calcit::Tag(EdnTag::new("x"))],
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "dissoc",
      vec![local("xs", mixed_tuple), Calcit::Number(0.0)],
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    (
      "dissoc",
      vec![
        local("enum-val", Arc::new(CalcitTypeAnnotation::enum_type(result_enum(calcit::CORE_NS)))),
        Calcit::Number(0.0),
      ],
      "E_FN_ARG_TYPE_MISMATCH",
    ),
    ("dissoc", vec![local("xs", list_num.clone())], "E_ARITY"),
    (
      "dissoc",
      vec![local("xs", list_num.clone()), Calcit::Number(0.0), Calcit::Number(1.0)],
      "E_ARITY",
    ),
    ("dissoc", vec![local("m", map_tag_num.clone())], "E_ARITY"),
  ] {
    let warnings = RefCell::new(vec![]);
    let fn_info = make_fn(op);
    let handled = check_collection_update_call(
      &fn_info,
      &head(op),
      &CalcitList::from(args.as_slice()),
      &ScopeTypes::new(),
      &call_info,
      &warnings,
    );
    assert!(handled, "{op} should reject {args:?}");
    let warnings = warnings.borrow();
    assert_eq!(warnings.len(), 1, "{op}: {warnings:?}");
    assert_eq!(warnings[0].code(), Some(expected_code), "{op}: {warnings:?}");
  }

  for (op, args) in [
    ("dissoc", vec![local("xs", list_num), Calcit::Number(0.0)]),
    ("dissoc", vec![local("m", map_tag_num.clone()), Calcit::Tag(EdnTag::new("a"))]),
    (
      "dissoc",
      vec![
        local("m", map_tag_num),
        Calcit::Tag(EdnTag::new("a")),
        Calcit::Tag(EdnTag::new("b")),
      ],
    ),
    (
      "assoc",
      vec![
        local("open", calcit::DYNAMIC_TYPE.clone()),
        Calcit::Tag(EdnTag::new("x")),
        Calcit::Number(1.0),
      ],
    ),
    (
      "dissoc",
      vec![local("open", calcit::DYNAMIC_TYPE.clone()), Calcit::Tag(EdnTag::new("x"))],
    ),
  ] {
    let warnings = RefCell::new(vec![]);
    let fn_info = make_fn(op);
    let handled = check_collection_update_call(
      &fn_info,
      &head(op),
      &CalcitList::from(args.as_slice()),
      &ScopeTypes::new(),
      &call_info,
      &warnings,
    );
    assert!(!handled, "{op} should accept {args:?}");
    assert!(warnings.borrow().is_empty(), "{op}: {:?}", warnings.borrow());
  }
}
