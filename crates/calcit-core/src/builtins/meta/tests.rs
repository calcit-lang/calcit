use crate::builtins;
use crate::calcit::{
  self, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitErrKind, CalcitImpl, CalcitList, CalcitProc, CalcitStructValue, CalcitSyntax,
  CalcitTrait, CalcitTypeAnnotation,
};
use crate::call_stack::CallStackList;
use crate::program;
use cirru_edn::EdnTag;
use std::collections::HashMap;
use std::sync::Arc;

use super::methods::collect_optional_core_impls;

use super::*;
use crate::calcit::CalcitStructDef;

#[test]
fn implicit_self_generic_is_added_to_trait_fn_schemas() {
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("app.main"),
      at_def: Arc::from("T"),
    }),
    location: None,
  };
  let arrow = |ret: Calcit| Calcit::from(vec![sym("->"), ret]);
  let compact = Calcit::from(vec![sym("Fn"), sym("Self"), arrow(sym("Self"))]);
  assert_eq!(
    with_implicit_self_generic(&compact).to_string(),
    Calcit::from(vec![
      sym("Fn"),
      sym("Self"),
      arrow(sym("Self")),
      Calcit::from(vec![Calcit::tag("generics"), sym("Self")])
    ])
    .to_string()
  );
  let with_clause = Calcit::from(vec![
    sym("Fn"),
    sym("Self"),
    sym("K"),
    arrow(sym("Bool")),
    Calcit::from(vec![Calcit::tag("generics"), sym("K")]),
  ]);
  let generics_clause = Calcit::from(vec![Calcit::tag("generics"), sym("Self"), sym("K")]).to_string();
  assert!(with_implicit_self_generic(&with_clause).to_string().contains(&generics_clause));
  let declared = Calcit::from(vec![
    sym("Fn"),
    sym("Self"),
    arrow(sym("Self")),
    Calcit::from(vec![Calcit::tag("generics"), sym("Self")]),
  ]);
  assert_eq!(with_implicit_self_generic(&declared).to_string(), declared.to_string());
  let no_self = Calcit::from(vec![sym("Fn"), sym("T"), arrow(sym("T"))]);
  assert_eq!(with_implicit_self_generic(&no_self).to_string(), no_self.to_string());

  for generics_key in [Calcit::new_str("generics"), sym("generics")] {
    let schema_map = Calcit::from(vec![
      sym("{}"),
      Calcit::from(vec![Calcit::tag("args"), Calcit::from(vec![sym("[]"), sym("'Self"), sym("'T")])]),
      Calcit::from(vec![Calcit::tag("return"), sym("'Self")]),
      Calcit::from(vec![generics_key, Calcit::from(vec![sym("[]"), sym("'T")])]),
    ]);
    let rewritten = with_implicit_self_generic(&schema_map);
    let parsed = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&Calcit::from(vec![sym("fn-type"), rewritten]))
      .expect("rewritten schema map should parse");
    let CalcitTypeAnnotation::Fn(signature) = parsed.as_ref() else {
      panic!("expected Fn annotation, got {parsed:?}");
    };
    assert_eq!(signature.generics.as_slice(), &[Arc::<str>::from("Self"), Arc::<str>::from("T")]);
  }

  for head in ["fn", "core/fn", "calcit.core/fn"] {
    let method = Calcit::from(vec![
      sym(head),
      Calcit::from(vec![sym("self")]),
      Calcit::from(vec![sym("fn-type"), compact.clone()]),
      sym("self"),
    ]);
    assert!(
      with_implicit_self_generic_in_method_hint(&method)
        .to_string()
        .contains(&Calcit::from(vec![Calcit::tag("generics"), sym("Self")]).to_string()),
      "expected implicit Self generic for `{head}`"
    );
  }
  let unrelated = Calcit::from(vec![
    sym("other/fn"),
    Calcit::from(vec![sym("self")]),
    Calcit::from(vec![sym("fn-type"), compact]),
    sym("self"),
  ]);
  assert_eq!(
    with_implicit_self_generic_in_method_hint(&unrelated).to_string(),
    unrelated.to_string()
  );
}
use crate::calcit::{
  CalcitFn, CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitGenericBound, CalcitLocal, CalcitScope, CalcitSymbolInfo,
};

#[test]
fn trait_member_types_qualify_only_outside_callable_schema_heads() {
  let _guard = program::lock_program_test_state();
  let ns = "test.meta.trait-member-qualify";
  let entry = || program::ProgramDefEntry {
    code: Calcit::Nil,
    schema: crate::calcit::DYNAMIC_TYPE.clone(),
    doc: Arc::from(""),
    examples: vec![],
    ffi: None,
    tags: Default::default(),
  };
  program::install_internal_source_namespace(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(Arc::from("Box"), entry()), (Arc::from("Style"), entry())]),
    },
  )
  .expect("install namespace");
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(ns),
      at_def: Arc::from("Host"),
    }),
    location: None,
  };
  let quote = |item: Calcit| Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from(ns)), item]);
  let qualify = |form: Calcit| qualify_trait_member_type_form(&form, ns).to_string();

  let leaf = qualify(quote(sym("Style")));
  let fn_argument = qualify(quote(Calcit::from(vec![sym("Box"), sym("Fn")])));
  let macro_argument = qualify(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeEnum),
    quote(sym("Box")),
    quote(sym("Macro")),
  ]));
  let compact_schema = qualify(quote(Calcit::from(vec![sym("Fn"), sym("Style")])));
  let canonical_schema = qualify(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeEnum),
    quote(sym("Fn")),
    quote(sym("Style")),
  ]));
  let missing = qualify(quote(sym("Missing")));
  program::remove_internal_source_namespace(ns);

  assert!(leaf.contains("test.meta.trait-member-qualify/Style"), "{leaf}");
  assert!(fn_argument.contains("test.meta.trait-member-qualify/Box"), "{fn_argument}");
  assert!(macro_argument.contains("test.meta.trait-member-qualify/Box"), "{macro_argument}");
  assert!(!compact_schema.contains("trait-member-qualify/"), "{compact_schema}");
  assert!(!canonical_schema.contains("trait-member-qualify/"), "{canonical_schema}");
  assert!(!missing.contains("trait-member-qualify/"), "{missing}");
}

fn symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("test.meta"),
      at_def: Arc::from("enum-where-tests"),
    }),
    location: None,
  }
}

fn shown_maybe_enum(show_trait: Arc<CalcitTrait>) -> CalcitEnumDef {
  CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("ShownMaybe"),
      fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![CalcitGenericBound {
        name: Arc::from("T"),
        traits: Arc::new(vec![show_trait]),
      }]),
      impls: vec![],
    }),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("T")]))),
    ]),
  })
  .expect("valid enum")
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
  Calcit::Struct(CalcitStructValue {
    struct_ref: Arc::new(struct_def),
    values: crate::calcit::empty_struct_values(),
  })
}

fn constant_method(value: &str) -> Calcit {
  Calcit::Fn {
    id: crate::calcit::gen_core_id(),
    info: Arc::new(CalcitFn {
      name: Arc::from("render"),
      def_ns: Arc::from("test.meta"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(CalcitScope::default()),
      args: Arc::new(CalcitFnArgs::Args(vec![CalcitLocal::track_sym(&Arc::from("self"))])),
      call_shape: CalcitFnCallShape::fixed(1),
      body: vec![Calcit::Str(Arc::from(value))],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![crate::calcit::DYNAMIC_TYPE.clone()],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      rest_type: None,
    }),
  }
}

#[test]
fn explicit_trait_call_selects_exact_nominal_origin() {
  // Trait lookup can lazily compile core impls loaded by another test.
  let _guard = crate::program::lock_program_test_state();
  let left = Arc::new(
    CalcitTrait::new_runtime(
      EdnTag::new("Show"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    )
    .with_definition_ref("app.a", "Show"),
  );
  let right = Arc::new(
    CalcitTrait::new_runtime(
      EdnTag::new("Show"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    )
    .with_definition_ref("app.b", "Show"),
  );
  let mut receiver_def = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  receiver_def.impls = vec![
    Arc::new(CalcitImpl {
      name: EdnTag::new("LeftShow"),
      origin: Some(left.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![constant_method("A")]),
      associated_types: Arc::new(vec![]),
    }),
    Arc::new(CalcitImpl {
      name: EdnTag::new("RightShow"),
      origin: Some(right.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![constant_method("B")]),
      associated_types: Arc::new(vec![]),
    }),
  ];
  let receiver = Calcit::Struct(CalcitStructValue {
    struct_ref: Arc::new(receiver_def),
    values: crate::calcit::empty_struct_values(),
  });

  let left_result = trait_call(
    &[Calcit::Trait(left), Calcit::tag("render"), receiver.clone()],
    &CallStackList::default(),
  )
  .expect("left origin call");
  let right_result =
    trait_call(&[Calcit::Trait(right), Calcit::tag("render"), receiver], &CallStackList::default()).expect("right origin call");
  assert_eq!(left_result, Calcit::Str(Arc::from("A")));
  assert_eq!(right_result, Calcit::Str(Arc::from("B")));
}

#[test]
fn explicit_trait_runtime_rejects_duplicates_after_evaluating_arguments_once() {
  // Host-created tables bypass preprocessing. Exercise the evaluator, not
  // just trait_call with already evaluated arguments, to preserve effects.
  let _guard = crate::program::lock_program_test_state();
  let origin = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Show"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let list = |items| Calcit::List(Arc::new(CalcitList::Vector(items)));
  let new_counter = |name: &str| Calcit::Ref(Arc::from(name), Arc::new(Mutex::new(Calcit::Number(0.0))));
  let arguments = new_counter("test.meta/dispatch-arguments");
  let calls = new_counter("test.meta/dispatch-candidates");
  let increment = |counter: &Calcit| {
    list(vec![
      Calcit::Syntax(CalcitSyntax::Reset, Arc::from("test.meta")),
      counter.clone(),
      list(vec![
        Calcit::Proc(CalcitProc::NativeAdd),
        list(vec![Calcit::Proc(CalcitProc::AtomDeref), counter.clone()]),
        Calcit::Number(1.0),
      ]),
    ])
  };
  let Calcit::Fn { mut info, .. } = constant_method("unused") else {
    unreachable!()
  };
  let method = Arc::make_mut(&mut info);
  method.args = Arc::new(CalcitFnArgs::Args(vec![
    CalcitLocal::track_sym(&Arc::from("self")),
    CalcitLocal::track_sym(&Arc::from("argument")),
  ]));
  method.call_shape = CalcitFnCallShape::fixed(2);
  method.arg_types = vec![crate::calcit::DYNAMIC_TYPE.clone(); 2];
  method.return_type = Arc::new(CalcitTypeAnnotation::Number);
  method.body = vec![increment(&calls)];
  let make_impl = |name| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(origin.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![Calcit::Fn {
        id: calcit::gen_core_id(),
        info: info.clone(),
      }]),
      associated_types: Arc::new(vec![]),
    })
  };
  let first = make_impl("First");
  let second = make_impl("Second");
  let make_receiver = |impls: Vec<Arc<CalcitImpl>>, is_enum| {
    let mut definition = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
    definition.impls = impls;
    if is_enum {
      let mut prototype = definition;
      prototype.fields = Arc::new(vec![EdnTag::new("card")]);
      prototype.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
      let definition = CalcitEnumDef::from_struct(CalcitStructValue {
        struct_ref: Arc::new(prototype),
        values: Arc::from([list(vec![])]),
      })
      .expect("host enum definition");
      Calcit::Enum(CalcitEnumValue::new(
        Arc::new(Calcit::tag("card")),
        vec![],
        Some(Arc::new(definition)),
      ))
    } else {
      Calcit::Struct(CalcitStructValue {
        struct_ref: Arc::new(definition),
        values: crate::calcit::empty_struct_values(),
      })
    }
  };
  let invoke = |receiver, selected: &Arc<CalcitTrait>| {
    runner::evaluate_expr(
      &list(vec![
        Calcit::Proc(CalcitProc::NativeTraitCall),
        Calcit::Trait(selected.clone()),
        Calcit::tag("render"),
        receiver,
        increment(&arguments),
      ]),
      &CalcitScope::default(),
      "test.meta",
      &CallStackList::default(),
    )
  };
  let read = |counter: &Calcit| builtins::refs::atom_deref(std::slice::from_ref(counter)).unwrap();
  let mut expected_arguments = 0.0;
  let mut expected_calls = 0.0;
  for is_enum in [false, true] {
    // A control proves the candidate's observable effect really executes.
    invoke(make_receiver(vec![first.clone()], is_enum), &origin).expect("unique origin dispatch");
    expected_arguments += 1.0;
    expected_calls += 1.0;
    let before_calls = read(&calls);
    assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
    assert_eq!(before_calls, Calcit::Number(expected_calls));
    for impls in [
      vec![first.clone(), second.clone()],
      vec![second.clone(), first.clone()],
      vec![first.clone(), first.clone()],
    ] {
      let error = invoke(make_receiver(impls, is_enum), &origin).expect_err("duplicate origins must reject at runtime");
      expected_arguments += 1.0;
      assert_eq!(error.code(), Some("E_DUPLICATE_TRAIT_IMPL"));
      assert!(error.msg.contains("duplicate impls"), "{error}");
      assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
      assert_eq!(read(&calls), before_calls, "neither candidate may run");
    }
    let fresh = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Show"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let error = invoke(make_receiver(vec![first.clone()], is_enum), &fresh).expect_err("stale origin cannot satisfy a fresh trait");
    expected_arguments += 1.0;
    assert!(error.msg.contains("cannot find impl"), "{error}");
    assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
    assert_eq!(read(&calls), before_calls);
  }
}

#[test]
fn generic_enum_where_bounds_accept_nominal_trait_values() {
  let _guard = crate::program::lock_program_test_state();
  let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
  let result = new_named_enum_value(&[
    Calcit::EnumDef(Arc::new(shown_maybe_enum(show_trait.clone()))),
    Calcit::tag("some"),
    value_with_trait(show_trait),
  ]);

  assert!(result.is_ok(), "expected shown maybe creation to pass: {result:?}");
}

#[test]
fn generic_enum_where_bounds_reject_missing_nominal_trait() {
  let _guard = crate::program::lock_program_test_state();
  let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
  let err = new_named_enum_value(&[
    Calcit::EnumDef(Arc::new(shown_maybe_enum(show_trait))),
    Calcit::tag("some"),
    Calcit::Proc(CalcitProc::NativeResetGenSymIndex),
  ])
  .expect_err("expected shown maybe creation to fail on non-Show payload");

  assert!(
    err.msg.contains("does not satisfy `trait Renderable`") || err.msg.contains("does not satisfy `Renderable`"),
    "unexpected error: {err:?}"
  );
}

#[test]
fn optional_core_impl_lookup_allows_embedding_without_core_entries() {
  let _guard = crate::program::lock_program_test_state();
  let impls = collect_optional_core_impls("&missing-test-core-impls", &CallStackList::default())
    .expect("missing core impl list should be treated as unavailable");
  assert!(impls.is_empty());
}

#[test]
fn cirru_parse_errors_keep_detailed_context_in_the_error_value() {
  let invalid = Calcit::new_str(")");

  for (label, result) in [
    ("parse-cirru", parse_cirru(std::slice::from_ref(&invalid))),
    ("parse-cirru-list", parse_cirru_list(std::slice::from_ref(&invalid))),
  ] {
    let error = result.expect_err("invalid Cirru must fail");
    assert!(error.msg.contains(label), "missing operation name: {}", error.msg);
    assert!(
      error.msg.contains("Unexpected closing parenthesis"),
      "missing parser detail: {}",
      error.msg
    );
    assert!(error.msg.contains("line 1, column 1"), "missing source location: {}", error.msg);
  }
}

#[test]
fn one_line_cirru_formatter_rejects_non_list_at_runtime() {
  for invalid in [Calcit::Number(1.0), Calcit::new_str("leaf")] {
    let error = format_cirru_one_liner(&[invalid]).expect_err("outer Cirru expression must be a list");
    assert_eq!(error.kind, CalcitErrKind::Type);
    assert!(
      error.msg.contains("format-cirru-one-liner expected a list"),
      "unexpected error: {error:?}"
    );
  }
}

#[test]
fn cirru_formatters_reject_non_boolean_flags_at_runtime() {
  for invalid in [Calcit::Nil, Calcit::Number(0.0), Calcit::new_str("false")] {
    let error =
      format_cirru(&[Calcit::List(CalcitList::default().into()), invalid.clone()]).expect_err("host flags require Bool values");
    assert_eq!(error.kind, CalcitErrKind::Type);
    assert!(error.msg.contains("boolean inline option"));
    let error = format_cirru_edn(&[Calcit::Number(42.0), invalid]).expect_err("host flags require Bool values");
    assert_eq!(error.kind, CalcitErrKind::Type);
    assert!(error.msg.contains("boolean inline option"));
  }
}

#[test]
fn turn_symbol_runtime_preserves_legacy_inputs_and_rejects_numbers() {
  let from_string = turn_symbol(&[Calcit::new_str("hello")]).expect("string converts to symbol");
  assert!(matches!(&from_string, Calcit::Symbol { sym, .. } if sym.as_ref() == "hello"));
  let from_tag = turn_symbol(&[Calcit::tag("hello")]).expect("legacy tag converts to symbol");
  assert!(matches!(&from_tag, Calcit::Symbol { sym, .. } if sym.as_ref() == "hello"));
  assert_eq!(
    turn_symbol(std::slice::from_ref(&from_string)).expect("legacy symbol remains a symbol"),
    from_string
  );
  let error = turn_symbol(&[Calcit::Number(42.0)]).expect_err("number must not convert to symbol");
  assert!(
    error.msg.contains("turn-symbol cannot convert to symbol"),
    "unexpected error: {error:?}"
  );
}

#[test]
fn impl_traits_procs_reject_duplicate_nominal_origins() {
  let _guard = crate::program::lock_program_test_state();
  let show = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Show"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let first = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("FirstShow"),
    origin: Some(show.clone()),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![constant_method("A")]),
    associated_types: Arc::new(vec![]),
  }));
  let second = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("SecondShow"),
    origin: Some(show),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![constant_method("B")]),
    associated_types: Arc::new(vec![]),
  }));

  let struct_def = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![]);
  let mut proto = CalcitStructDef::from_fields(EdnTag::new("Choice"), vec![EdnTag::new("item")]);
  proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
  let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(proto),
    values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
  })
  .expect("enum def");

  for (label, res) in [
    (
      "struct-def",
      struct_impl_traits(&[Calcit::StructDef(Arc::new(struct_def)), first.clone(), second.clone()]),
    ),
    ("enum-def", enum_impl_traits(&[Calcit::EnumDef(Arc::new(enum_def)), first, second])),
  ] {
    let err = res.expect_err(&format!("{label} must reject duplicate nominal trait origin"));
    assert_eq!(err.code(), Some("E_DUPLICATE_TRAIT_IMPL"), "{label}: {err:?}");
  }
}

#[test]
fn runtime_invoke_method_rejects_ambiguous_user_traits_without_executing_candidates() {
  let _guard = crate::program::lock_program_test_state();
  let trait_a = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Alpha"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let trait_b = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Beta"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let calls = Calcit::Ref(
    Arc::from("test.meta/runtime-ambiguous-calls"),
    Arc::new(Mutex::new(Calcit::Number(0.0))),
  );
  let Calcit::Fn { mut info, .. } = constant_method("unused") else {
    unreachable!()
  };
  let method = Arc::make_mut(&mut info);
  method.body = vec![Calcit::List(Arc::new(CalcitList::Vector(vec![
    Calcit::Syntax(CalcitSyntax::Reset, Arc::from("test.meta")),
    calls.clone(),
    Calcit::List(Arc::new(CalcitList::Vector(vec![
      Calcit::Proc(CalcitProc::NativeAdd),
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        Calcit::Proc(CalcitProc::AtomDeref),
        calls.clone(),
      ]))),
      Calcit::Number(1.0),
    ]))),
  ])))];
  let make_impl = |name: &str, origin: Arc<CalcitTrait>| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(origin),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![Calcit::Fn {
        id: calcit::gen_core_id(),
        info: info.clone(),
      }]),
      associated_types: Arc::new(vec![]),
    })
  };
  let make_struct = |impls: Vec<Arc<CalcitImpl>>| {
    let mut def = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
    def.impls = impls;
    Calcit::Struct(CalcitStructValue {
      struct_ref: Arc::new(def),
      values: crate::calcit::empty_struct_values(),
    })
  };
  let make_enum = |impls: Vec<Arc<CalcitImpl>>| {
    let mut proto = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![EdnTag::new("card")]);
    proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
    proto.impls = impls;
    let def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(proto),
      values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
    })
    .expect("enum def");
    Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag("card")),
      extra: vec![].into(),
      sum_type: Some(Arc::new(def)),
    })
  };

  for (label, receiver) in [
    (
      "struct-distinct",
      make_struct(vec![make_impl("AlphaA", trait_a.clone()), make_impl("BetaB", trait_b.clone())]),
    ),
    (
      "enum-distinct",
      make_enum(vec![make_impl("AlphaA", trait_a.clone()), make_impl("BetaB", trait_b)]),
    ),
  ] {
    let err = invoke_method("render", &[receiver], &CallStackList::default())
      .expect_err(&format!("{label} must fail with E_AMBIGUOUS_TRAIT_METHOD"));
    assert_eq!(err.code(), Some("E_AMBIGUOUS_TRAIT_METHOD"), "{label}: {err:?}");
    assert!(err.msg.contains("&trait-call"), "{label}: {err:?}");
  }

  for (label, receiver) in [
    (
      "struct-dup",
      make_struct(vec![make_impl("Alpha1", trait_a.clone()), make_impl("Alpha2", trait_a.clone())]),
    ),
    (
      "enum-dup",
      make_enum(vec![make_impl("Alpha1", trait_a.clone()), make_impl("Alpha2", trait_a)]),
    ),
  ] {
    let err = invoke_method("render", &[receiver], &CallStackList::default())
      .expect_err(&format!("{label} must fail with E_DUPLICATE_TRAIT_IMPL"));
    assert_eq!(err.code(), Some("E_DUPLICATE_TRAIT_IMPL"), "{label}: {err:?}");
  }

  assert_eq!(
    builtins::refs::atom_deref(std::slice::from_ref(&calls)).unwrap(),
    Calcit::Number(0.0),
    "ambiguous runtime dispatch must not invoke any candidate"
  );
}

#[test]
fn runtime_impl_traits_enforces_requires_on_struct_values() {
  let parent = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Parent"),
    vec![EdnTag::new("label")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let mut child_def = CalcitTrait::new_runtime(
    EdnTag::new("Child"),
    vec![EdnTag::new("greet")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  );
  child_def.requires = Arc::new(vec![parent.clone()]);
  let child = Arc::new(child_def);

  let parent_impl = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("ParentImpl"),
    origin: Some(parent),
    fields: Arc::new(vec![EdnTag::new("label")]),
    values: Arc::new(vec![constant_method("p")]),
    associated_types: Arc::new(vec![]),
  }));
  let child_impl = Calcit::Impl(Arc::new(CalcitImpl {
    name: EdnTag::new("ChildImpl"),
    origin: Some(child),
    fields: Arc::new(vec![EdnTag::new("greet")]),
    values: Arc::new(vec![constant_method("c")]),
    associated_types: Arc::new(vec![]),
  }));

  let plain_def = Calcit::StructDef(Arc::new(CalcitStructDef::from_fields(EdnTag::new("Widget"), vec![])));

  let err = struct_impl_traits(&[plain_def.clone(), child_impl.clone()]).expect_err("plain struct without parent must fail");
  assert_eq!(err.code(), Some("E_MISSING_TRAIT_IMPL"), "{err:?}");

  let decorated = struct_impl_traits(&[plain_def, parent_impl]).expect("attach parent impl");
  struct_impl_traits(&[decorated, child_impl]).expect("decorated struct with parent impl attaches child impl");
}

#[test]
fn try_parse_edn_value_rejects_wrong_arity_and_non_enum_args() {
  let arity_err = try_parse_edn_value(&[Calcit::new_str("do 1")]).expect_err("wrong arity should fail");
  assert_eq!(arity_err.kind, CalcitErrKind::Arity);
  assert!(arity_err.msg.contains("&try-parse-edn-value expected 3 arguments"));

  let type_err = try_parse_edn_value(&[Calcit::Nil, Calcit::Nil, Calcit::new_str("do 1")]).expect_err("non-enum args should fail");
  assert_eq!(type_err.kind, CalcitErrKind::Type);
  assert!(type_err.msg.contains("expected Result enum, EdnValue enum, and a string"));
}

#[test]
fn extract_code_into_edn_rejects_any_box() {
  let boxed = Calcit::AnyBox(Arc::new(crate::calcit::CalcitAnyBox {
    type_key: Arc::from("number"),
    type_hash: crate::calcit::canonical_type_hash("number"),
    value: Calcit::Number(42.0),
  }));
  let err = extract_code_into_edn(&[boxed]).expect_err("AnyBox cannot be extracted as code");
  assert_eq!(err.kind, CalcitErrKind::Type);
  assert!(err.msg.contains("any-box"), "unexpected error: {}", err.msg);
}

#[test]
fn struct_and_enum_defs_keep_trait_dispatch_separate_from_instance_impls() {
  let marker = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("CustomMarker"),
    vec![EdnTag::new("mark")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let marker_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("MarkerImpl"),
    origin: Some(marker.clone()),
    fields: Arc::new(vec![EdnTag::new("mark")]),
    values: Arc::new(vec![constant_method("marked")]),
    associated_types: Arc::new(vec![]),
  });

  let mut struct_def = CalcitStructDef::from_fields(EdnTag::new("BoxDef"), vec![]);
  struct_def.impls = vec![marker_impl.clone()];
  let struct_def = Arc::new(struct_def);
  let struct_def_val = Calcit::StructDef(struct_def.clone());
  let struct_val = Calcit::Struct(CalcitStructValue {
    struct_ref: struct_def,
    values: crate::calcit::empty_struct_values(),
  });

  let mut enum_proto = CalcitStructDef::from_fields(EdnTag::new("ChoiceDef"), vec![EdnTag::new("a")]);
  enum_proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
  enum_proto.impls = vec![marker_impl];
  let enum_def = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(enum_proto),
      values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
    })
    .expect("enum def"),
  );
  let enum_def_val = Calcit::EnumDef(enum_def.clone());
  let enum_val = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag("a")),
    extra: vec![].into(),
    sum_type: Some(enum_def),
  });

  let trait_val = Calcit::Trait(marker);
  let mark_tag = Calcit::Tag(EdnTag::new("mark"));
  let stack = CallStackList::default();

  for (label, def_val, inst_val) in [("struct", &struct_def_val, &struct_val), ("enum", &enum_def_val, &enum_val)] {
    let err = trait_call(&[trait_val.clone(), mark_tag.clone(), def_val.clone()], &stack)
      .expect_err(&format!("{label} def must not dispatch instance trait impl"));
    assert!(err.msg.contains("cannot find impl for trait"), "{label}: {err}");

    let assert_err = assert_traits(&[def_val.clone(), trait_val.clone()], &stack)
      .expect_err(&format!("{label} def must not satisfy instance trait assertion"));
    assert!(assert_err.msg.contains("does not nominally implement"), "{label}: {assert_err}");

    assert_eq!(
      trait_call(&[trait_val.clone(), mark_tag.clone(), inst_val.clone()], &stack).unwrap(),
      Calcit::new_str("marked")
    );
    assert_eq!(assert_traits(&[inst_val.clone(), trait_val.clone()], &stack).unwrap(), *inst_val);
  }
}

#[test]
fn buffer_from_utf8_encodes_utf8_and_validates_arity_and_type() {
  assert_eq!(buffer_from_utf8(&[Calcit::new_str("")]).unwrap(), Calcit::Buffer(Vec::new().into()));
  assert_eq!(
    buffer_from_utf8(&[Calcit::new_str("abc")]).unwrap(),
    Calcit::Buffer(vec![0x61, 0x62, 0x63].into())
  );
  assert_eq!(
    buffer_from_utf8(&[Calcit::new_str("你好🚀")]).unwrap(),
    Calcit::Buffer("你好🚀".as_bytes().to_vec().into())
  );

  let zero_arity = buffer_from_utf8(&[]).expect_err("0 args should fail");
  assert_eq!(zero_arity.kind, CalcitErrKind::Arity);
  assert!(zero_arity.msg.contains("&buffer:from-utf8 expected 1 argument, got 0"));

  let two_arity = buffer_from_utf8(&[Calcit::new_str("a"), Calcit::new_str("b")]).expect_err("2 args should fail");
  assert_eq!(two_arity.kind, CalcitErrKind::Arity);
  assert!(two_arity.msg.contains("&buffer:from-utf8 expected 1 argument, got 2"));

  for bad in [
    Calcit::Number(1.0),
    Calcit::Nil,
    Calcit::tag("abc"),
    Calcit::Buffer(vec![1u8, 2u8].into()),
  ] {
    let type_err = buffer_from_utf8(&[bad]).expect_err("non-String should fail");
    assert_eq!(type_err.kind, CalcitErrKind::Type);
    assert!(type_err.msg.contains("&buffer:from-utf8 expected a String"));
  }
}

#[test]
fn buffer_zero_args_and_buffer_count_validate_arity_and_type() {
  let empty = buffer(&[]).expect("0-arg &buffer should create an empty buffer");
  assert_eq!(empty, Calcit::Buffer(Vec::new().into()));
  assert_eq!(empty.to_string(), "(&buffer)");
  assert_eq!(buffer_count(&[empty]).unwrap(), Calcit::Number(0.0));
  assert_eq!(
    buffer_count(&[Calcit::Buffer(vec![0x0a, 0xff, 0x01].into())]).unwrap(),
    Calcit::Number(3.0)
  );

  let zero_arity = buffer_count(&[]).expect_err("0 args should fail");
  assert_eq!(zero_arity.kind, CalcitErrKind::Arity);
  assert!(zero_arity.msg.contains("&buffer:count expected 1 argument, got 0"));

  let two_arity =
    buffer_count(&[Calcit::Buffer(Vec::new().into()), Calcit::Buffer(Vec::new().into())]).expect_err("2 args should fail");
  assert_eq!(two_arity.kind, CalcitErrKind::Arity);
  assert!(two_arity.msg.contains("&buffer:count expected 1 argument, got 2"));

  for bad in [Calcit::Number(1.0), Calcit::Nil, Calcit::new_str("ff"), Calcit::tag("buf")] {
    let type_err = buffer_count(&[bad]).expect_err("non-Buffer should fail");
    assert_eq!(type_err.kind, CalcitErrKind::Type);
    assert!(type_err.msg.contains("&buffer:count expected a Buffer"));
  }
}

#[test]
fn buffer_from_bytes_and_to_bytes_roundtrip_and_validate() {
  let empty_list = Calcit::from(Vec::<Calcit>::new());
  let empty_buf = buffer_from_bytes(std::slice::from_ref(&empty_list)).expect("empty list should build empty buffer");
  assert_eq!(empty_buf, Calcit::Buffer(Vec::new().into()));
  assert_eq!(buffer_to_bytes(&[empty_buf]).unwrap(), empty_list);

  // Boundary, rounding, and saturation match `&buffer` numeric conversion semantics.
  let sample_nums = Calcit::from(vec![
    Calcit::Number(0.0),
    Calcit::Number(1.0),
    Calcit::Number(127.4),
    Calcit::Number(127.5),
    Calcit::Number(255.0),
    Calcit::Number(-10.0),
    Calcit::Number(300.0),
    Calcit::Number(f64::NAN),
  ]);
  let sample_buf = buffer_from_bytes(&[sample_nums]).expect("numeric list should build buffer");
  assert_eq!(sample_buf, Calcit::Buffer(vec![0, 1, 127, 128, 255, 0, 255, 0].into()));
  assert_eq!(
    buffer_to_bytes(&[sample_buf]).unwrap(),
    Calcit::from(vec![
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(127.0),
      Calcit::Number(128.0),
      Calcit::Number(255.0),
      Calcit::Number(0.0),
      Calcit::Number(255.0),
      Calcit::Number(0.0),
    ])
  );

  let large_nums: Vec<Calcit> = (0..1024).map(|i| Calcit::Number((i % 256) as f64)).collect();
  let large_list = Calcit::from(large_nums);
  let large_buf = buffer_from_bytes(std::slice::from_ref(&large_list)).expect("1024-byte list should build buffer");
  assert_eq!(buffer_count(std::slice::from_ref(&large_buf)).unwrap(), Calcit::Number(1024.0));
  assert_eq!(buffer_to_bytes(&[large_buf]).unwrap(), large_list);

  // Arity and type validation for `&buffer:from-bytes`.
  let from_zero = buffer_from_bytes(&[]).expect_err("0 args should fail");
  assert_eq!(from_zero.kind, CalcitErrKind::Arity);
  assert!(from_zero.msg.contains("&buffer:from-bytes expected 1 argument, got 0"));

  let from_two = buffer_from_bytes(&[empty_list.clone(), empty_list]).expect_err("2 args should fail");
  assert_eq!(from_two.kind, CalcitErrKind::Arity);
  assert!(from_two.msg.contains("&buffer:from-bytes expected 1 argument, got 2"));

  for bad in [
    Calcit::Number(1.0),
    Calcit::Nil,
    Calcit::new_str("ff"),
    Calcit::Buffer(vec![1].into()),
  ] {
    let type_err = buffer_from_bytes(&[bad]).expect_err("non-List should fail");
    assert_eq!(type_err.kind, CalcitErrKind::Type);
    assert!(type_err.msg.contains("&buffer:from-bytes expected a List"));
  }

  let bad_elem =
    buffer_from_bytes(&[Calcit::from(vec![Calcit::Number(1.0), Calcit::new_str("ff")])]).expect_err("non-number element should fail");
  assert_eq!(bad_elem.kind, CalcitErrKind::Type);
  assert!(bad_elem.msg.contains("&buffer:from-bytes expected a List of numbers"));

  // Arity and type validation for `&buffer:to-bytes`.
  let to_zero = buffer_to_bytes(&[]).expect_err("0 args should fail");
  assert_eq!(to_zero.kind, CalcitErrKind::Arity);
  assert!(to_zero.msg.contains("&buffer:to-bytes expected 1 argument, got 0"));

  let to_two =
    buffer_to_bytes(&[Calcit::Buffer(Vec::new().into()), Calcit::Buffer(Vec::new().into())]).expect_err("2 args should fail");
  assert_eq!(to_two.kind, CalcitErrKind::Arity);
  assert!(to_two.msg.contains("&buffer:to-bytes expected 1 argument, got 2"));

  for bad in [
    Calcit::Number(1.0),
    Calcit::Nil,
    Calcit::new_str("ff"),
    Calcit::from(vec![Calcit::Number(1.0)]),
  ] {
    let type_err = buffer_to_bytes(&[bad]).expect_err("non-Buffer should fail");
    assert_eq!(type_err.kind, CalcitErrKind::Type);
    assert!(type_err.msg.contains("&buffer:to-bytes expected a Buffer"));
  }
}

#[test]
fn buffer_get_slice_and_concat_validate_arity_types_and_bounds() {
  let buf = Calcit::Buffer(vec![10, 20, 30, 40].into());

  // `&buffer:get` arity/type errors
  assert_eq!(buffer_get(&[]).expect_err("0 args").kind, CalcitErrKind::Arity);
  assert_eq!(
    buffer_get(std::slice::from_ref(&buf)).expect_err("1 arg").kind,
    CalcitErrKind::Arity
  );
  assert_eq!(
    buffer_get(&[Calcit::Number(1.0), Calcit::Number(0.0)])
      .expect_err("non-Buffer")
      .kind,
    CalcitErrKind::Type
  );
  assert_eq!(
    buffer_get(&[buf.clone(), Calcit::new_str("0")]).expect_err("non-Number idx").kind,
    CalcitErrKind::Type
  );

  // `&buffer:slice` happy path + clamping + arity/type errors
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(1.0), Calcit::Number(3.0)]).unwrap(),
    Calcit::Buffer(vec![20, 30].into())
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(2.0)]).unwrap(),
    Calcit::Buffer(vec![30, 40].into())
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(2.0), Calcit::Number(99.0)]).unwrap(),
    Calcit::Buffer(vec![30, 40].into())
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(3.0), Calcit::Number(1.0)]).unwrap(),
    Calcit::Buffer(vec![].into())
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(1e20)]).unwrap(),
    Calcit::Buffer(vec![].into())
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(-1.0)]).expect_err("neg start").kind,
    CalcitErrKind::Type
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(0.5)]).expect_err("frac start").kind,
    CalcitErrKind::Type
  );
  assert_eq!(
    buffer_slice(&[buf.clone(), Calcit::Number(0.0), Calcit::Number(-1.0)])
      .expect_err("neg end")
      .kind,
    CalcitErrKind::Type
  );
  assert_eq!(
    buffer_slice(std::slice::from_ref(&buf)).expect_err("1 arg").kind,
    CalcitErrKind::Arity
  );

  // `&buffer:concat` happy path + arity/type errors
  let b2 = Calcit::Buffer(vec![50, 60].into());
  assert_eq!(
    buffer_concat(&[buf.clone(), b2]).unwrap(),
    Calcit::Buffer(vec![10, 20, 30, 40, 50, 60].into())
  );
  assert_eq!(buffer_concat(&[Calcit::Buffer(vec![].into()), buf.clone()]).unwrap(), buf);
  assert_eq!(
    buffer_concat(std::slice::from_ref(&buf)).expect_err("1 arg").kind,
    CalcitErrKind::Arity
  );
  assert_eq!(
    buffer_concat(&[buf, Calcit::Number(1.0)]).expect_err("non-Buffer").kind,
    CalcitErrKind::Type
  );
}

#[test]
fn generate_id_honors_size_charset_and_validates_bounds() {
  let default_a = generate_id(&[]).expect("0-arg generate-id!");
  let default_b = generate_id(&[]).expect("0-arg generate-id! second call");
  assert_ne!(default_a, default_b);

  let Calcit::Str(sized) = generate_id(&[Calcit::Number(8.0)]).expect("1-arg generate-id!") else {
    panic!("expected string");
  };
  assert_eq!(sized.chars().count(), 8);

  let Calcit::Str(custom) = generate_id(&[Calcit::Number(12.0), Calcit::new_str("ab")]).expect("2-arg generate-id!") else {
    panic!("expected string");
  };
  assert_eq!(custom.chars().count(), 12);
  assert!(custom.chars().all(|c| c == 'a' || c == 'b'), "got {custom}");

  let Calcit::Str(empty_len) = generate_id(&[Calcit::Number(0.0), Calcit::new_str("ab")]).expect("0-length generate-id!") else {
    panic!("expected string");
  };
  assert!(empty_len.is_empty());

  let empty_charset = generate_id(&[Calcit::Number(4.0), Calcit::new_str("")]).expect_err("empty charset must fail");
  assert_eq!(empty_charset.kind, CalcitErrKind::Type);
  assert!(empty_charset.msg.contains("charset cannot be empty"));

  let bad_charset = generate_id(&[Calcit::Number(4.0), Calcit::Number(1.0)]).expect_err("non-string charset must fail");
  assert_eq!(bad_charset.kind, CalcitErrKind::Type);

  let neg_size = generate_id(&[Calcit::Number(-1.0)]).expect_err("negative size must fail");
  assert_eq!(neg_size.kind, CalcitErrKind::Type);

  let too_many = generate_id(&[Calcit::Number(4.0), Calcit::new_str("ab"), Calcit::Number(1.0)]).expect_err("3 args must fail");
  assert_eq!(too_many.kind, CalcitErrKind::Arity);
}
