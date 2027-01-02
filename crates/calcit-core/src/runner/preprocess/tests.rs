use super::*;
use crate::calcit::{
  CalcitEnumDef, CalcitFn, CalcitFnArgs, CalcitFnCallShape, CalcitFnDefRef, CalcitFnUsageMeta, CalcitImport, CalcitMacro, CalcitScope,
  CalcitStructDef, CalcitStructValue, ImportInfo,
};
use crate::data::cirru::code_to_calcit;
use cirru_parser::Cirru;

#[test]
fn owned_definition_context_restores_caller_evidence_and_permissions_on_unwind() {
  let _state = lock_preprocess_test_state();
  let _restore = DefinitionContextScope::enter("tests.context", "restore", &Calcit::Nil);
  let signature = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  });
  let _caller = offer_callback(Some(ExpectedFunctionContext {
    signature: signature.clone(),
    member_inputs: true,
    immediate: true,
    callee_owned_generics: Arc::from([]),
    offered_return: None,
    check_return: false,
    redundant_hint: RedundantHintContext::SameAsExpected,
  }));
  // The offer addresses the form one level below the caller.
  let offered_callback = || {
    let _form = tail_context::DepthGuard::enter();
    tail_context::peek_for_current().and_then(|expected| expected.callback)
  };
  session::with_session(|s| {
    *s.lexical.current_fn_features.borrow_mut() = Some(Arc::new(HashSet::from([EdnTag::from("js-ffi")])));
    *s.lexical.host_nullish_return_forms.borrow_mut() = HashSet::from([1usize]);
  });
  let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let _owned = DefinitionContextScope::enter("tests.context", "owned", &Calcit::Nil);
    assert!(offered_callback().is_none());
    assert!(session::with_session(|s| s.lexical.current_fn_features.borrow().is_none()));
    assert!(session::with_session(|s| s.lexical.host_nullish_return_forms.borrow().is_empty()));
    panic!("exercise owned-context unwinding");
  }));
  assert!(result.is_err());
  let restored = offered_callback().expect("restore caller function context");
  assert!(restored.member_inputs);
  assert!(restored.immediate);
  assert!(Arc::ptr_eq(&restored.signature, &signature));
  assert!(session::with_session(|s| {
    s.lexical
      .current_fn_features
      .borrow()
      .as_ref()
      .is_some_and(|features| features.contains(&EdnTag::from("js-ffi")))
  }));
  assert!(session::with_session(|s| s.lexical.host_nullish_return_forms.borrow().contains(&1)));
}

#[test]
fn top_level_def_fn_detected_for_parameter_context() {
  let source_fn = Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![Cirru::leaf("x")])]);
  let calcit_fn = code_to_calcit(&source_fn, "tests.context", "fn-demo", vec![]).unwrap();
  assert!(is_top_level_fn_expression(&calcit_fn));

  let source_def_fn = Cirru::List(vec![
    Cirru::leaf("def"),
    Cirru::leaf("foo"),
    Cirru::List(vec![Cirru::leaf("fn"), Cirru::List(vec![Cirru::leaf("x")])]),
  ]);
  let calcit_def_fn = code_to_calcit(&source_def_fn, "tests.context", "foo", vec![]).unwrap();
  assert!(is_top_level_fn_expression(&calcit_def_fn));

  let source_def_val = Cirru::List(vec![Cirru::leaf("def"), Cirru::leaf("bar"), Cirru::leaf("1")]);
  let calcit_def_val = code_to_calcit(&source_def_val, "tests.context", "bar", vec![]).unwrap();
  assert!(!is_top_level_fn_expression(&calcit_def_val));
}

#[test]
fn snapshot_source_trace_retains_unlocated_reader_heads_and_comment_indexes() {
  let _state = lock_preprocess_test_state();
  let ns = "tests.source-trace";
  let def = "original";
  let warnings = RefCell::new(vec![]);
  // These calls contain no located symbols from which to guess a call path.
  let source = Cirru::List(vec![
    Cirru::leaf("&+"),
    Cirru::List(vec![Cirru::leaf(";"), Cirru::leaf("reader drops this comment")]),
    Cirru::leaf("1"),
    Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("2"), Cirru::leaf("3")]),
  ]);
  let evidence = trace_snapshot_source_expressions(&source, ns, def, &warnings, &CallStackList::default())
    .expect("trace reader-resolved primitive calls");
  for path in [vec![], vec![3]] {
    let call = unique_source_expression_at_path(&evidence, ns, def, &path).expect("unique original source call");
    assert!(matches!(call.inferred_type.as_deref(), Some(CalcitTypeAnnotation::Number)));
  }
  assert!(unique_source_expression_at_path(&evidence, ns, def, &[2]).is_none());
  let syntax = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("1"), Cirru::leaf(":number")]);
  let evidence =
    trace_snapshot_source_expressions(&syntax, ns, def, &warnings, &CallStackList::default()).expect("trace reader-resolved syntax");
  let call = unique_source_expression_at_path(&evidence, ns, def, &[]).expect("syntax has its own source identity");
  assert!(matches!(call.inferred_type.as_deref(), Some(CalcitTypeAnnotation::Number)));
  let duplicate = vec![call.clone(), call.clone()];
  assert!(unique_source_expression_at_path(&duplicate, ns, def, &[]).is_none());
  assert!(warnings.borrow().is_empty());
  assert!(session::with_session(|s| s.audit.source_expression_trace.borrow().is_none()));
}

#[test]
fn single_use_unbounded_generic_param_accepts_any_value() {
  let var: Arc<str> = Arc::from("T");
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(var.clone()));
  let string = Arc::new(CalcitTypeAnnotation::String);
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let mut signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![var.clone()]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![string, type_var.clone()],
    return_type: number,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  assert!(generic_param_accepts_any_value(&signature, 1, 2, &type_var));

  signature.return_type = type_var.clone();
  assert!(
    !generic_param_accepts_any_value(&signature, 1, 2, &type_var),
    "a generic flowing to the return still needs argument evidence"
  );

  signature.return_type = Arc::new(CalcitTypeAnnotation::Number);
  signature.arg_types[0] = type_var.clone();
  assert!(
    !generic_param_accepts_any_value(&signature, 1, 2, &type_var),
    "a generic shared by two arguments relates them"
  );

  let variadic = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![var]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(type_var.clone()))],
    return_type: Arc::new(CalcitTypeAnnotation::Bool),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  assert!(generic_param_accepts_any_value(&variadic, 0, 1, &type_var));
  assert!(
    !generic_param_accepts_any_value(&variadic, 0, 2, &type_var),
    "an open first variadic argument must not skip proof before a later argument binds the generic"
  );
  let rest = CalcitFnTypeAnnotation {
    arg_types: vec![],
    rest_type: Some(type_var.clone()),
    ..variadic
  };
  assert!(!generic_param_accepts_any_value(&rest, 0, 2, &type_var));
}

#[test]
fn rest_spread_proof_projection_preserves_operand_and_fixed_arity() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let mut signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![number.clone()],
    return_type: number.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: Some(number.clone()),
    features: Arc::new(HashSet::new()),
  };
  let spread = Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("tests.spread"));
  let operand = Calcit::Symbol {
    sym: Arc::from("items"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.spread"),
      at_def: Arc::from("main"),
    }),
    location: None,
  };
  let args = CalcitList::from(&[Calcit::Number(1.0), spread.clone(), operand.clone()] as &[Calcit]);
  let (projected, contract) = typed_rest_spread_contract(&signature, &args).expect("fixed prefix and final rest spread");
  assert_eq!(projected.to_vec(), vec![Calcit::Number(1.0), operand.clone()]);
  assert_eq!(args.len(), 3, "proof projection must not mutate the executable call");
  assert!(contract.rest_type.is_none());
  let expected = contract.arg_types.last().unwrap();
  let mut callable = operand.clone();
  if let Calcit::Symbol { sym, .. } = &mut callable {
    *sym = Arc::from("sink");
  }
  let call = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from("tests.spread")),
    callable,
    Calcit::Number(1.0),
    spread.clone(),
    operand.clone(),
  ]);
  let mut scope = ScopeTypes::from([(Arc::from("sink"), Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.clone()))))]);
  for (element, accepted) in [
    (number.clone(), true),
    (Arc::new(CalcitTypeAnnotation::String), false),
    (calcit::DYNAMIC_TYPE.clone(), false),
  ] {
    let actual = CalcitTypeAnnotation::List(element);
    assert_eq!(actual.prove_with_bindings(expected, &mut HashMap::new()).is_proven(), accepted);
    scope.insert(Arc::from("items"), Arc::new(actual));
    assert_eq!(resolve_type_value(&call, &scope), accepted.then(|| number.clone()));
  }
  assert!(
    !CalcitTypeAnnotation::Dynamic
      .prove_with_bindings(expected, &mut HashMap::new())
      .is_proven()
  );
  for invalid in [
    vec![spread.clone(), operand.clone()],
    vec![Calcit::Number(1.0), spread.clone(), operand.clone(), Calcit::Number(2.0)],
    vec![Calcit::Number(1.0), spread.clone(), operand.clone(), spread, operand],
  ] {
    assert!(typed_rest_spread_contract(&signature, &CalcitList::from(invalid.as_slice())).is_none());
  }
  signature.rest_type = None;
  assert!(
    typed_rest_spread_contract(&signature, &args).is_none(),
    "fixed arity still requires known spread length"
  );
  signature.arg_types.push(Arc::new(CalcitTypeAnnotation::Variadic(number)));
  assert!(
    typed_rest_spread_contract(&signature, &args).is_some(),
    "proc variadic contracts use the same projection"
  );
}

#[test]
fn helper_recursion_scan_rejects_qualified_recur_before_concrete_return() {
  let _state = lock_preprocess_test_state();
  // Test the compiled import representation independently of earlier CLI checks.
  let recur = core_import("recur", "tests.helper-inference");
  let body = Calcit::from(vec![Calcit::from(vec![recur]), Calcit::Number(1.0)]);
  assert!(helper_body_has_recursive_edge(&body));
  let ordinary = Calcit::from(vec![core_import("count", "tests.helper-inference"), Calcit::Number(1.0)]);
  assert!(!helper_body_has_recursive_edge(&ordinary));
}

#[test]
fn direct_self_tail_lowering_keeps_non_tail_and_shadowed_calls() {
  let _state = lock_preprocess_test_state();
  let ns = "tests.tail-call";
  let def = "walk";
  let self_import = Calcit::Import(CalcitImport {
    ns: Arc::from(ns),
    def: Arc::from(def),
    info: Arc::new(ImportInfo::SameFile { at_def: Arc::from(def) }),
    def_id: None,
  });
  let self_call = Calcit::from(vec![self_import, Calcit::Number(1.0)]);
  let lowered = lower_direct_self_tail_call(&self_call, ns, def, &mut vec![]).expect("direct self-call in tail position");
  let Calcit::List(lowered_items) = lowered else {
    panic!("expected a call")
  };
  assert!(matches!(lowered_items.first(), Some(Calcit::Proc(CalcitProc::Recur))));

  let non_tail = Calcit::from(vec![core_import("&+", ns), Calcit::Number(1.0), self_call.clone()]);
  assert!(lower_direct_self_tail_call(&non_tail, ns, def, &mut vec![]).is_none());
  let shadowed = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from(def)),
    sym: Arc::from(def),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(ns),
      at_def: Arc::from(def),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  assert!(lower_direct_self_tail_call(&Calcit::from(vec![shadowed, Calcit::Number(1.0)]), ns, def, &mut vec![]).is_none());

  let if_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit::CORE_NS)),
    Calcit::Bool(true),
    self_call.clone(),
    Calcit::Number(0.0),
  ]);
  let lowered_if = lower_direct_self_tail_call(&if_form, ns, def, &mut vec![]).expect("tail branch should lower");
  let Calcit::List(if_items) = lowered_if else {
    panic!("expected if")
  };
  assert_eq!(if_items.get(1), Some(&Calcit::Bool(true)));
  assert!(matches!(if_items.get(2), Some(Calcit::List(branch)) if matches!(branch.first(), Some(Calcit::Proc(CalcitProc::Recur)))));
  assert_eq!(if_items.get(3), Some(&Calcit::Number(0.0)));

  let core_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit::CORE_NS)),
    Calcit::from(vec![]),
    Calcit::Number(2.0),
    self_call,
  ]);
  let lowered_let = lower_direct_self_tail_call(&core_let, ns, def, &mut vec![]).expect("final let body should lower");
  let Calcit::List(let_items) = lowered_let else {
    panic!("expected let")
  };
  assert_eq!(let_items.get(2), Some(&Calcit::Number(2.0)));
  assert!(matches!(let_items.get(3), Some(Calcit::List(branch)) if matches!(branch.first(), Some(Calcit::Proc(CalcitProc::Recur)))));
}

fn strict_macro_signature(
  required_inputs: Vec<MacroSyntaxType>,
  optional_inputs: Vec<MacroSyntaxType>,
  rest_input: Option<MacroSyntaxType>,
  expansion: MacroExpansionType,
) -> MacroSignature {
  MacroSignature {
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    required_inputs: Arc::new(required_inputs),
    optional_inputs: Arc::new(optional_inputs),
    rest_input,
    expansion,
    capabilities: Arc::new(HashSet::new()),
    features: Arc::new(HashSet::new()),
  }
}

fn test_symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.macro-signature"),
      at_def: Arc::from("demo"),
    }),
    location: Some(Arc::from(vec![1, 2, 3])),
  }
}

#[test]
fn cached_macro_recur_rebinds_final_generic_contract() {
  // Cache hits and exact runtime identities cannot be requested through the
  // source test API. Exercise that internal boundary with a lowered macro.
  let _guard = runner::macro_cache::TEST_LOCK.lock().expect("serialize macro cache tests");
  runner::macro_cache::reset(true);
  let signature = strict_macro_signature(
    vec![MacroSyntaxType::Expr(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))],
    vec![],
    None,
    MacroExpansionType::Expr(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))),
  );
  let idx = CalcitLocal::track_sym(&Arc::from("cached-macro-value"));
  let local = Calcit::Local(CalcitLocal {
    idx,
    sym: Arc::from("cached-macro-value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.macro-cache-recur"),
      at_def: Arc::from("normalize"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let output = Calcit::new_str("normalized");
  let info = CalcitMacro::new(
    Arc::from("normalize"),
    Arc::from("tests.macro-cache-recur"),
    Arc::new(vec![CalcitArgLabel::Idx(idx)]),
    Arc::new(vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.macro-cache-recur")),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NumberQuestion), local]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), output.clone()]),
      output.clone(),
    ])]),
    Arc::new(signature),
  );
  let inputs = CalcitList::from(&[Calcit::Number(1.0)] as &[Calcit]);
  let id = Arc::from("cached-macro-recur");
  let scope_defs = HashSet::new();
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let ctx = PreprocessContext {
    scope_defs: &scope_defs,
    scope_types: &mut scope_types,
    file_ns: "tests.macro-cache-recur",
    check_warnings: &warnings,
    call_stack: &stack,
    call_location: Some(NodeLocation::new(
      Arc::from("tests.macro-cache-recur"),
      Arc::from("main"),
      Arc::new(vec![2]),
    )),
  };
  for cached in [false, true] {
    let initial = validate_macro_call_inputs(
      "tests.macro-cache-recur",
      "normalize",
      &info.signature,
      &inputs,
      ctx.scope_types,
      &stack,
      None,
    )
    .expect("initial Number input");
    assert_eq!(initial.get("T").map(Arc::as_ref), Some(&CalcitTypeAnnotation::Number));
    let expansion = evaluate_macro_expansion(&info, &id, "tests.macro-cache-recur/normalize", &inputs, initial, &ctx)
      .expect("cold and warm macro evaluation");
    assert_eq!(expansion.code, output);
    assert_eq!(expansion.recur_inputs, vec![vec![output.clone()]]);
    assert_eq!(
      expansion.type_bindings.get("T").map(Arc::as_ref),
      Some(&CalcitTypeAnnotation::String)
    );
    validate_macro_expansion_result(
      "normalize",
      &info.signature,
      (&expansion.code, &expansion.code),
      ctx.scope_types,
      expansion.type_bindings,
      &stack,
      None,
    )
    .expect("result follows the final recur binding, not the initial Number input");
    if cached {
      assert!(expansion.cache_miss.is_none(), "second evaluation must actually hit the cache");
    } else {
      runner::macro_cache::store(
        expansion.cache_miss.expect("first evaluation must miss"),
        &expansion.code,
        &expansion.recur_inputs,
        expansion.evaluator_gensym_end.expect("evaluator gensym end"),
      );
    }
  }
  runner::macro_cache::reset(false);
}

#[test]
fn optional_function_needs_a_presence_proof_before_it_is_callable() {
  let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::String),
  ));
  assert!(is_callable_type(signature.as_ref()));
  assert!(!is_callable_type(&CalcitTypeAnnotation::Nullable(signature)));
}

#[test]
fn lowers_valid_core_let_pairs_to_nested_core_let_forms() {
  let pair_a = Calcit::from(vec![test_symbol("a"), Calcit::Number(1.0)]);
  let pair_b = Calcit::from(vec![test_symbol("b"), Calcit::Number(2.0)]);
  let pairs = Calcit::from(vec![pair_a.clone(), pair_b.clone()]);
  let body = test_symbol("b");
  let args = CalcitList::from(&[pairs, body] as &[Calcit]);

  let lowered = try_lower_core_let_macro(&args, "tests.core-let").expect("valid pairs use native lowering");
  let Calcit::List(outer) = lowered else {
    panic!("expected outer core let")
  };
  assert!(matches!(outer.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))));
  assert_eq!(outer.get(1), Some(&pair_a));
  let Some(Calcit::List(inner)) = outer.get(2) else {
    panic!("multiple pairs should nest core lets")
  };
  assert!(matches!(inner.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))));
  assert_eq!(inner.get(1), Some(&pair_b));
}

#[test]
fn leaves_malformed_core_let_pairs_on_the_general_macro_path() {
  for pair in [
    Calcit::from(vec![test_symbol("x")]),
    Calcit::from(vec![test_symbol("x"), Calcit::Number(1.0), Calcit::Number(2.0)]),
    Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0)]),
  ] {
    let pairs = Calcit::from(vec![pair]);
    let args = CalcitList::from(&[pairs, Calcit::Number(2.0)] as &[Calcit]);
    assert!(try_lower_core_let_macro(&args, "tests.core-let").is_none());
  }

  let empty_pair = Calcit::from(CalcitList::default());
  let args = CalcitList::from(&[Calcit::from(vec![empty_pair]), Calcit::Number(2.0)] as &[Calcit]);
  assert!(try_lower_core_let_macro(&args, "tests.core-let").is_some());
}

#[test]
fn lowers_valid_core_map_pairs_to_the_flat_native_map_constructor() {
  let pair_a = Calcit::from(vec![Calcit::Tag(EdnTag::from("a")), Calcit::Number(1.0)]);
  let pair_b = Calcit::from(vec![Calcit::Tag(EdnTag::from("b")), Calcit::Number(2.0)]);
  let args = CalcitList::from(&[pair_a, pair_b] as &[Calcit]);
  let lowered = try_lower_core_map_macro(&args).expect("valid pairs use native lowering");
  let Calcit::List(items) = lowered else {
    panic!("expected native map call")
  };
  assert!(matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeMap))));
  assert_eq!(items.len(), 5);
  assert_eq!(items.get(1), Some(&Calcit::Tag(EdnTag::from("a"))));
  assert_eq!(items.get(4), Some(&Calcit::Number(2.0)));
}

#[test]
fn leaves_malformed_core_map_pairs_on_the_general_macro_path() {
  for pair in [Calcit::Number(1.0), Calcit::from(vec![Calcit::Tag(EdnTag::from("a"))])] {
    let args = CalcitList::from(&[pair] as &[Calcit]);
    assert!(try_lower_core_map_macro(&args).is_none());
  }
  assert!(try_lower_core_map_macro(&CalcitList::default()).is_some());
}

#[test]
fn phase_aware_macro_inputs_distinguish_symbols_lists_quotes_and_expr_generics() {
  let signature = strict_macro_signature(
    vec![
      MacroSyntaxType::SyntaxSymbol,
      MacroSyntaxType::Expr(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))),
    ],
    vec![MacroSyntaxType::SyntaxList],
    Some(MacroSyntaxType::Syntax),
    MacroExpansionType::Expr(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))),
  );
  let syntax_list = Calcit::from(vec![test_symbol("f"), Calcit::Number(1.0)]);
  let quoted_literal = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.macro-signature")),
    test_symbol("literal"),
  ]);
  let args = CalcitList::from(vec![test_symbol("name"), Calcit::Number(1.0), syntax_list, quoted_literal].as_slice());
  let bindings = validate_macro_call_inputs(
    "tests.macro-signature",
    "typed-macro",
    &signature,
    &args,
    &ScopeTypes::new(),
    &CallStackList::default(),
    None,
  )
  .expect("valid syntax contracts");
  assert!(matches!(bindings.get("T").map(Arc::as_ref), Some(CalcitTypeAnnotation::Number)));

  let invalid = CalcitList::from(vec![Calcit::from(vec![test_symbol("quoted")]), Calcit::Number(1.0)].as_slice());
  let err = validate_macro_call_inputs(
    "tests.macro-signature",
    "typed-macro",
    &signature,
    &invalid,
    &ScopeTypes::new(),
    &CallStackList::default(),
    None,
  )
  .expect_err("a list is not symbol syntax");
  assert_eq!(err.code.as_deref(), Some("E_MACRO_CONTRACT"));
  assert!(err.msg.contains("input-syntax violation"));

  validate_macro_expansion_result(
    "typed-macro",
    &signature,
    (&Calcit::Number(2.0), &Calcit::Number(2.0)),
    &ScopeTypes::new(),
    bindings.clone(),
    &CallStackList::default(),
    None,
  )
  .expect("generic expansion type follows Expr<T> input");
  let err = validate_macro_expansion_result(
    "typed-macro",
    &signature,
    (&Calcit::Str(Arc::from("wrong")), &Calcit::Str(Arc::from("wrong"))),
    &ScopeTypes::new(),
    bindings,
    &CallStackList::default(),
    None,
  )
  .expect_err("wrong expansion result type");
  assert_eq!(err.code.as_deref(), Some("E_MACRO_CONTRACT"));
  assert!(err.msg.contains("expansion-result violation"));
}

#[test]
fn strict_macro_rest_body_binding_is_a_list_of_declared_syntax() {
  let rest_contract = MacroSyntaxType::Expr(Arc::new(CalcitTypeAnnotation::Dynamic));
  let signature = strict_macro_signature(vec![], vec![], Some(rest_contract.clone()), MacroExpansionType::Dynamic);
  let parameter_types = strict_macro_body_parameter_types(&signature);
  assert!(matches!(
    parameter_types.as_slice(),
    [item]
      if matches!(
        item.as_ref(),
        CalcitTypeAnnotation::List(inner)
          if matches!(inner.as_ref(), CalcitTypeAnnotation::Syntax(contract) if contract.as_ref() == &rest_contract)
      )
  ));

  let list_signature = strict_macro_signature(
    vec![MacroSyntaxType::SyntaxList, MacroSyntaxType::SyntaxSymbol],
    vec![],
    None,
    MacroExpansionType::Dynamic,
  );
  let parameter_types = strict_macro_body_parameter_types(&list_signature);
  assert!(matches!(parameter_types[0].as_ref(), CalcitTypeAnnotation::List(_)));
  assert!(matches!(parameter_types[1].as_ref(), CalcitTypeAnnotation::Symbol));
}

#[test]
fn phase_aware_macro_definition_and_declarations_outputs_are_distinct() {
  let definition = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.macro-signature")),
    test_symbol("generated"),
    Calcit::from(vec![]),
    Calcit::Number(1.0),
  ]);
  let definition_signature = strict_macro_signature(
    vec![],
    vec![],
    None,
    MacroExpansionType::Definition(Arc::new(CalcitTypeAnnotation::Dynamic)),
  );
  validate_macro_expansion_result(
    "define-one",
    &definition_signature,
    (&definition, &definition),
    &ScopeTypes::new(),
    HashMap::new(),
    &CallStackList::default(),
    None,
  )
  .expect("definition output");

  let declarations_signature = strict_macro_signature(vec![], vec![], None, MacroExpansionType::Declarations);
  let err = validate_macro_expansion_result(
    "define-many",
    &declarations_signature,
    (&Calcit::Number(1.0), &Calcit::Number(1.0)),
    &ScopeTypes::new(),
    HashMap::new(),
    &CallStackList::default(),
    None,
  )
  .expect_err("expression is not declarations");
  assert_eq!(err.code.as_deref(), Some("E_MACRO_CONTRACT"));
}

fn lock_preprocess_test_state() -> crate::program::ProgramTestStateGuard {
  crate::program::lock_program_test_state()
}

#[test]
fn specializes_public_map_for_set_receivers() {
  let _guard = lock_preprocess_test_state();
  let sym = Arc::from("items");
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.map"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number))),
  });
  let args = CalcitList::from(&[receiver, Calcit::Nil]);

  let specialized = try_specialize_polymorphic_call(calcit::CORE_NS, "map", &args, &ScopeTypes::new(), "tests.map")
    .expect("set map should use the native set dispatcher");
  let Calcit::List(items) = specialized else {
    panic!("specialized set map should remain a call")
  };
  assert!(matches!(
    items.first(),
    Some(Calcit::Import(import)) if import.def.as_ref() == "&set:map"
  ));
}

fn match_branch(tag: &str, body: &str) -> Calcit {
  Calcit::from(vec![
    Calcit::from(vec![Calcit::Tag(cirru_edn::EdnTag::from(tag))]),
    Calcit::Tag(cirru_edn::EdnTag::from(body)),
  ])
}

fn wildcard_match_branch(body: &str) -> Calcit {
  Calcit::from(vec![
    Calcit::Symbol {
      sym: Arc::from("_"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.match"),
        at_def: Arc::from("dispatch"),
      }),
      location: None,
    },
    Calcit::Tag(cirru_edn::EdnTag::from(body)),
  ])
}

fn indexed_match_enum() -> CalcitEnumDef {
  let fields = vec![
    cirru_edn::EdnTag::from("idle"),
    cirru_edn::EdnTag::from("running"),
    cirru_edn::EdnTag::from("done"),
  ];
  CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(cirru_edn::EdnTag::from("State"), fields)),
    values: Arc::from([Calcit::from(vec![]), Calcit::from(vec![]), Calcit::from(vec![])]),
  })
  .expect("valid enum")
}

#[test]
fn indexed_match_table_uses_variant_order_and_declines_ambiguous_forms() {
  let enum_def = indexed_match_enum();
  let done = match_branch("done", "finished");
  let idle = match_branch("idle", "waiting");
  let wildcard = wildcard_match_branch("unknown");
  let table = build_indexed_match_table(&enum_def, &[done.clone(), idle.clone(), wildcard.clone()]).expect("indexed table");
  let Calcit::List(slots) = table else { panic!("expected table") };

  assert_eq!(slots[0], idle);
  assert!(matches!(slots[1], Calcit::Nil));
  assert_eq!(slots[2], done);
  assert_eq!(slots[3], wildcard);
  assert!(build_indexed_match_table(&enum_def, &[match_branch("idle", "first"), match_branch("idle", "second")]).is_none());
  assert!(build_indexed_match_table(&enum_def, &[wildcard_match_branch("early"), match_branch("done", "late")]).is_none());
  assert!(build_indexed_match_table(&enum_def, &[match_branch("missing", "unknown")]).is_none());
}

#[test]
fn replay_warning_dedup_preserves_codes_details_and_prior_occurrences() {
  let at = NodeLocation::new(Arc::from("tests.warning-replay"), Arc::from(GENERATED_DEF), Arc::new(vec![]));
  let original = LocatedWarning::new_with_detail(
    "same message".to_owned(),
    at.clone(),
    Some("W_A".to_owned()),
    Some("hint".to_owned()),
  );
  let other_code = LocatedWarning::new_with_detail(
    "same message".to_owned(),
    at.clone(),
    Some("W_B".to_owned()),
    Some("hint".to_owned()),
  );
  let other_hint = LocatedWarning::new_with_detail(
    "same message".to_owned(),
    at.clone(),
    Some("W_A".to_owned()),
    Some("other hint".to_owned()),
  );
  let typed = |expected: &str, actual: &str| {
    LocatedWarning::new_with_types(
      "same message".to_owned(),
      at.clone(),
      Some("W_A".to_owned()),
      expected.to_owned(),
      actual.to_owned(),
    )
  };
  let first_typed = typed("Number", "String");
  let other_expected = typed("Bool", "String");
  let other_actual = typed("Number", "Bool");
  let mut warnings = vec![original.clone(), original.clone(), first_typed.clone()];
  let replayed_from = warnings.len();
  warnings.extend([
    original.clone(),
    first_typed.clone(),
    other_code.clone(),
    other_hint.clone(),
    other_expected.clone(),
    other_actual.clone(),
  ]);
  discard_duplicate_replay_warnings(&mut warnings, 1, replayed_from);
  assert_eq!(
    warnings,
    vec![
      original.clone(),
      original.clone(),
      first_typed,
      other_code,
      other_hint,
      other_expected,
      other_actual
    ]
  );

  // An earlier identical warning outside this traversal is not a duplicate.
  let mut unrelated = vec![original.clone(), original.clone()];
  discard_duplicate_replay_warnings(&mut unrelated, 1, 1);
  assert_eq!(unrelated, vec![original.clone(), original]);
}

#[test]
fn reentrant_capture_recheck_discards_duplicate_body_warnings() {
  let _state = lock_preprocess_test_state();
  let ns = "tests.capture-recheck";
  let def = "main";
  let dependency = cirru_parser::parse("defn helper () missing-dependency-local")
    .expect("parse dependency")
    .remove(0);
  program::install_internal_source_namespace(
    Arc::from("tests.capture-dependency"),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("helper"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: code_to_calcit(&dependency, "tests.capture-dependency", "helper", vec![]).expect("read dependency"),
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  )
  .expect("install dependency compiled only on the first traversal");
  let source = cirru_parser::parse(
    "defn retry (index)\n  tests.capture-dependency/helper 1\n  missing-local\n  set! captured |changed\n  recur index",
  )
  .expect("parse re-entrant function")
  .remove(0);
  let code = code_to_calcit(&source, ns, def, vec![]).expect("read re-entrant function");
  // Public trace entrypoints own a fresh scope, so activate their collectors
  // directly to exercise an immediate caller's captured evidence as well.
  struct RestoreTraces(Option<SourceExpressionTrace>, Option<Vec<ResolvedSourceUsage>>);
  impl Drop for RestoreTraces {
    fn drop(&mut self) {
      session::with_session(|s| {
        s.audit.source_expression_trace.replace(self.0.take());
        s.audit.resolved_source_usage_trace.replace(self.1.take());
      });
    }
  }
  let mut trace = SourceExpressionTrace::default();
  let Calcit::List(forms) = &code else { panic!("function source") };
  for (index, form) in forms.iter().enumerate() {
    if let Calcit::List(items) = form {
      trace.reader_locations.insert(
        Arc::as_ptr(items) as usize,
        NodeLocation::new(ns.into(), def.into(), Arc::new(vec![index as u16])),
      );
    }
  }
  let _traces = session::with_session(|s| {
    RestoreTraces(
      s.audit.source_expression_trace.replace(Some(trace)),
      s.audit.resolved_source_usage_trace.replace(Some(vec![])),
    )
  });
  let warnings = RefCell::new(vec![LocatedWarning::new(
    "prior warning".to_owned(),
    NodeLocation::new(ns.into(), def.into(), Arc::new(vec![])),
  )]);
  let signature = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::from([EdnTag::from("js-ffi")])),
  });
  let _context = offer_callback(Some(ExpectedFunctionContext {
    signature,
    member_inputs: true,
    immediate: true,
    callee_owned_generics: Arc::from([]),
    offered_return: None,
    check_return: false,
    redundant_hint: RedundantHintContext::SameAsExpected,
  }));
  let mut scope = ScopeTypes::new();
  scope.insert(Arc::from("captured"), calcit::DYNAMIC_TYPE.clone());
  scope.refine(Arc::from("captured"), Arc::new(CalcitTypeAnnotation::Number));
  preprocess_expr(
    &code,
    &HashSet::from([Arc::from("captured")]),
    &mut scope,
    ns,
    &warnings,
    &CallStackList::default(),
  )
  .expect("a warning does not prevent rechecking an expanded body");
  let warnings = warnings.borrow();
  assert_eq!(warnings.iter().filter(|warning| warning.message() == "prior warning").count(), 1);
  assert_eq!(
    warnings
      .iter()
      .filter(|warning| warning.message().contains("unknown `missing-local`"))
      .count(),
    1,
    "discard the first body's warning, not its final replay: {warnings:?}"
  );
  assert_eq!(
    warnings
      .iter()
      .filter(|warning| warning.message().contains("unknown `missing-dependency-local`"))
      .count(),
    1,
    "keep warnings belonging to cached dependencies: {warnings:?}"
  );
  assert_eq!(
    warnings
      .iter()
      .filter(|warning| {
        warning.location().def.as_ref() == def
          && warning.location().coord.as_slice() == [3]
          && warning.message().contains("expected 0 args")
      })
      .count(),
    1,
    "arity body warnings must not be emitted twice: {warnings:?}"
  );
  session::with_session(|s| {
    let trace = s.audit.source_expression_trace.borrow();
    let evidence = &trace.as_ref().expect("active query trace").expressions;
    unique_source_expression_at_path(evidence, ns, def, &[5]).expect("the replay's assignment has one original source identity");
  });
  session::with_session(|s| {
    assert_eq!(
      s.audit
        .resolved_source_usage_trace
        .borrow()
        .as_ref()
        .unwrap()
        .iter()
        .filter(|usage| usage.target_ns.as_ref() == "tests.capture-dependency" && usage.target_def.as_ref() == "helper")
        .count(),
      1,
      "the retained source reference is re-resolved exactly once"
    );
  });
}

#[test]
fn parameter_recheck_removes_only_marked_generated_hints() {
  // Source cannot construct executable metadata. Test the provenance bit
  // directly, independently of strict mode and program-owned definitions.
  let signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let hint_items = vec![
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests.recheck")),
    signature.to_schema_calcit(),
  ];
  let source_hint = Calcit::from(hint_items.clone());
  let generated_hint = Calcit::from(CalcitList::executable(hint_items, CalcitCallKind::GeneratedFnHint));
  let definition = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.recheck")),
    code_to_calcit(&Cirru::leaf("nested"), "tests.recheck", "main", vec![]).expect("function name"),
    Calcit::from(vec![]),
    Calcit::Number(7.0),
    source_hint.clone(),
    generated_hint,
  ]);
  let retried = body_for_parameter_recheck(&definition);
  let Calcit::List(forms) = &retried else {
    panic!("expected definition")
  };
  assert_eq!(forms.len(), 5);
  assert_eq!(forms.iter().last(), Some(&source_hint));
  // Rechecking again must not mistake the now-trailing source hint for an
  // inferred contract, including in a quoted definition.
  assert_eq!(body_for_parameter_recheck(&retried), retried);
  let quoted = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.recheck")), definition]);
  assert_eq!(body_for_parameter_recheck(&quoted), quoted);
}

#[test]
fn preprocessed_calls_use_contiguous_nodes() {
  let expr = Cirru::List(vec![
    Cirru::leaf("+"),
    Cirru::leaf("1"),
    Cirru::List(vec![Cirru::leaf("*"), Cirru::leaf("2"), Cirru::leaf("3")]),
  ]);
  let code = code_to_calcit(&expr, "tests.executable", "main", vec![]).expect("parse call");
  let warnings = RefCell::new(vec![]);

  let resolved = preprocess_expr(
    &code,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.executable",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess call");

  let Calcit::List(outer) = resolved else {
    panic!("expected outer call")
  };
  assert!(matches!(outer.as_ref(), CalcitList::Call(_, CalcitCallKind::Normal)));
  assert!(matches!(
    outer.get(2),
    Some(Calcit::List(inner)) if matches!(inner.as_ref(), CalcitList::Call(_, CalcitCallKind::Normal))
  ));
}

#[test]
fn executable_conversion_makes_syntax_contiguous_and_keeps_quoted_lists_persistent() {
  let quoted = Calcit::List(Arc::new(CalcitList::List(FingerVec::from(vec![
    Calcit::Number(1.0),
    Calcit::Number(2.0),
  ]))));
  let code = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.executable")), quoted]);
  let warnings = RefCell::new(vec![]);

  let resolved = preprocess_expr(
    &code,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.executable",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess quote");

  let Calcit::List(outer) = resolved else {
    panic!("expected quote call")
  };
  assert!(matches!(outer.as_ref(), CalcitList::Call(_, CalcitCallKind::Normal)));
  assert!(matches!(
    outer.get(1),
    Some(Calcit::List(inner)) if matches!(inner.as_ref(), CalcitList::List(_))
  ));
}

#[test]
fn classifies_exact_number_binary_native_calls() {
  let typed_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("typed-number")),
    sym: Arc::from("typed-number"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.executable"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let args = [typed_local, Calcit::Number(1.0)];

  for (proc, operation) in [
    (CalcitProc::NativeAdd, CalcitNumberBinaryOp::Add),
    (CalcitProc::NativeMinus, CalcitNumberBinaryOp::Subtract),
    (CalcitProc::NativeMultiply, CalcitNumberBinaryOp::Multiply),
    (CalcitProc::NativeDivide, CalcitNumberBinaryOp::Divide),
    (CalcitProc::NativeNumberRem, CalcitNumberBinaryOp::Remainder),
    (CalcitProc::NativeLessThan, CalcitNumberBinaryOp::LessThan),
    (CalcitProc::NativeGreaterThan, CalcitNumberBinaryOp::GreaterThan),
  ] {
    assert_eq!(
      classify_number_binary_call(&Calcit::Proc(proc), &args, &ScopeTypes::new()),
      CalcitCallKind::NumberBinary(operation)
    );
  }
}

#[test]
fn preprocessed_number_binary_call_carries_static_operation() {
  let expr = Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("1"), Cirru::leaf("2")]);
  let code = code_to_calcit(&expr, "tests.executable", "main", vec![]).expect("parse native number call");
  let warnings = RefCell::new(vec![]);

  let resolved = preprocess_expr(
    &code,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.executable",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess native number call");

  let Calcit::List(call) = resolved else {
    panic!("expected executable call")
  };
  assert_eq!(call.call_kind(), &CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Add));
}

#[test]
fn statically_inlined_method_call_retains_number_operation_metadata() {
  let typed_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("typed-number")),
    sym: Arc::from("typed-number"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.executable"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let args = CalcitList::from(&[typed_local, Calcit::Number(3.0)] as &[Calcit]);

  let resolved = build_inlined_call(Calcit::Proc(CalcitProc::NativeNumberRem), &args, &ScopeTypes::new(), "tests");
  let Calcit::List(call) = resolved else {
    panic!("expected executable call")
  };

  assert!(matches!(
    call.as_ref(),
    CalcitList::Call(_, CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Remainder))
  ));
}

#[test]
fn statically_inlined_method_call_keeps_dynamic_arguments_on_normal_dispatch() {
  let dynamic_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("dynamic-number")),
    sym: Arc::from("dynamic-number"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.executable"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let args = CalcitList::from(&[dynamic_local, Calcit::Number(3.0)] as &[Calcit]);

  let resolved = build_inlined_call(Calcit::Proc(CalcitProc::NativeNumberRem), &args, &ScopeTypes::new(), "tests");
  let Calcit::List(call) = resolved else {
    panic!("expected executable call")
  };

  assert!(matches!(call.as_ref(), CalcitList::Call(_, CalcitCallKind::Normal)));
}

#[test]
fn leaves_dynamic_and_non_binary_native_calls_unspecialized() {
  let dynamic_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("dynamic-number")),
    sym: Arc::from("dynamic-number"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.executable"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: crate::calcit::DYNAMIC_TYPE.clone(),
  });
  let dynamic_args = [dynamic_local, Calcit::Number(1.0)];
  let unary_args = [Calcit::Number(1.0)];

  assert_eq!(
    classify_number_binary_call(&Calcit::Proc(CalcitProc::NativeAdd), &dynamic_args, &ScopeTypes::new()),
    CalcitCallKind::Normal
  );
  assert_eq!(
    classify_number_binary_call(&Calcit::Proc(CalcitProc::NativeAdd), &unary_args, &ScopeTypes::new()),
    CalcitCallKind::Normal
  );
}

#[test]
fn expands_typed_optional_access_to_collection_primitives() {
  let _guard = lock_preprocess_test_state();
  let map_type = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let typed_map = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("source-map")),
    sym: Arc::from("source-map"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.typed-access"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: map_type,
  });
  let stack = CallStackList::default();
  let get_args = CalcitList::from(&[typed_map, Calcit::tag("score")] as &[Calcit]);
  let expanded_get =
    try_expand_typed_optional_access_call(calcit::CORE_NS, "get", &get_args, &ScopeTypes::new(), "tests.typed-access", &stack)
      .expect("build typed get expansion")
      .expect("Map get should specialize");
  let get_code = expanded_get.lisp_str();
  assert!(
    get_code.contains("&map:get"),
    "typed Map get lowers to the Option-returning primitive"
  );
  assert!(!get_code.contains("&map:contains?"));
  assert!(!get_code.contains("map?"));
  assert!(!get_code.contains("calcit.core/get"));
  assert_eq!(get_code.matches("source-map").count(), 1, "caller receiver is evaluated once");
  assert_eq!(get_code.matches(":score").count(), 1, "caller key is evaluated once");

  let typed_list = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("source-list")),
    sym: Arc::from("source-list"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.typed-access"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
  });
  let nth_args = CalcitList::from(&[typed_list.to_owned(), Calcit::Number(2.0)] as &[Calcit]);
  let expanded_nth =
    try_expand_typed_optional_access_call(calcit::CORE_NS, "nth", &nth_args, &ScopeTypes::new(), "tests.typed-access", &stack)
      .expect("build typed nth expansion")
      .expect("List nth should specialize");
  let nth_code = expanded_nth.lisp_str();
  assert!(nth_code.contains("&list:count"));
  assert!(nth_code.contains("&list:nth"));
  assert!(!nth_code.contains("list?"));
  assert_eq!(nth_code.matches("source-list").count(), 1, "caller receiver is evaluated once");

  let first_args = CalcitList::from(std::slice::from_ref(&typed_list));
  let expanded_first = try_expand_typed_optional_access_call(
    calcit::CORE_NS,
    "first",
    &first_args,
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
  )
  .expect("build typed first expansion")
  .expect("List first should specialize");
  let first_code = expanded_first.lisp_str();
  assert!(first_code.contains("&list:empty?"));
  assert!(!first_code.contains("&list:first"));
  assert!(!first_code.contains("&list:count"));
  assert!(first_code.contains("&list:nth"));
  assert_eq!(first_code.matches("source-list").count(), 1, "caller receiver is evaluated once");

  let last_args = CalcitList::from(&[typed_list] as &[Calcit]);
  let expanded_last = try_expand_typed_optional_access_call(
    calcit::CORE_NS,
    "last",
    &last_args,
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
  )
  .expect("build typed last expansion")
  .expect("List last should specialize");
  let last_code = expanded_last.lisp_str();
  assert!(!last_code.contains("&list:last"));
  assert!(last_code.contains("&list:count"));
  assert!(last_code.contains("&list:nth"));
  assert_eq!(last_code.matches("source-list").count(), 1, "caller receiver is evaluated once");
}

#[test]
fn leaves_dynamic_optional_access_on_the_compatibility_path() {
  let _guard = lock_preprocess_test_state();
  let dynamic_receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("dynamic-source")),
    sym: Arc::from("dynamic-source"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.typed-access"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let args = CalcitList::from(&[dynamic_receiver, Calcit::Number(0.0)] as &[Calcit]);
  assert!(
    try_expand_typed_optional_access_call(
      calcit::CORE_NS,
      "get",
      &args,
      &ScopeTypes::new(),
      "tests.typed-access",
      &CallStackList::default(),
    )
    .expect("dynamic access should remain valid")
    .is_none()
  );
}

#[test]
fn strict_types_reject_concrete_unsupported_optional_access_receivers() {
  let _guard = lock_preprocess_test_state();
  let _slots = TypeSlotsGuard::cleared();
  let stack = CallStackList::default();

  {
    let _compat = StrictTypesGuard::new(false);
    let args = CalcitList::from(&[Calcit::Number(1.0)] as &[Calcit]);
    assert!(
      try_expand_typed_optional_access_call(calcit::CORE_NS, "first", &args, &ScopeTypes::new(), "tests.typed-access", &stack)
        .expect("compatibility mode keeps runtime dispatch")
        .is_none()
    );
  }

  let _strict = StrictTypesGuard::new(true);
  for (fn_def, args) in [
    ("first", CalcitList::from(&[Calcit::Number(1.0)] as &[Calcit])),
    ("last", CalcitList::from(&[Calcit::Bool(true)] as &[Calcit])),
    (
      "nth",
      CalcitList::from(&[Calcit::Tag(EdnTag::new("not-indexed")), Calcit::Number(0.0)] as &[Calcit]),
    ),
    (
      "get",
      CalcitList::from(&[Calcit::Number(1.0), Calcit::Tag(EdnTag::new("field"))] as &[Calcit]),
    ),
  ] {
    let error = try_expand_typed_optional_access_call(calcit::CORE_NS, fn_def, &args, &ScopeTypes::new(), "tests.typed-access", &stack)
      .expect_err("strict mode should reject a concrete unsupported receiver");
    assert_eq!(error.code.as_deref(), Some("E_FN_ARG_TYPE_MISMATCH"));
    assert!(error.msg.contains(fn_def));
    assert!(error.msg.contains("strict indexed access supports"));
  }

  let struct_def = Arc::new(CalcitStructDef {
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
    generic_relation_test_local("task", Arc::new(CalcitTypeAnnotation::struct_type(struct_def))),
    Calcit::Tag(EdnTag::new("done?")),
  ] as &[Calcit]);
  let struct_error = try_expand_typed_optional_access_call(
    calcit::CORE_NS,
    "get",
    &struct_args,
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
  )
  .expect_err("strict mode should direct Struct lookup to declared field access");
  assert_eq!(struct_error.code.as_deref(), Some("E_STRUCT_CONTRACT"));
  assert!(struct_error.msg.contains("use `(:field value)`"));

  let dynamic_receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("reviewed-open-source")),
    sym: Arc::from("reviewed-open-source"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.typed-access"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let dynamic_args = CalcitList::from(&[dynamic_receiver, Calcit::Number(0.0)] as &[Calcit]);
  assert!(
    try_expand_typed_optional_access_call(
      calcit::CORE_NS,
      "get",
      &dynamic_args,
      &ScopeTypes::new(),
      "tests.typed-access",
      &stack,
    )
    .expect("an explicitly Dynamic receiver remains a reviewed open boundary")
    .is_none()
  );

  calcit::install_entry_type_slots(HashMap::from([(
    Arc::from("indexed-receiver"),
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
  )]));
  let bound_list = generic_relation_test_local(
    "bound-list",
    Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("indexed-receiver"))),
  );
  let bound_list_args = CalcitList::from(&[bound_list, Calcit::Number(0.0)] as &[Calcit]);
  let bound_list_expansion = try_expand_typed_optional_access_call(
    calcit::CORE_NS,
    "get",
    &bound_list_args,
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
  )
  .expect("a bound List slot should be accepted")
  .expect("a bound List slot should specialize checked optional access");
  assert!(bound_list_expansion.lisp_str().contains("&list:nth"));
  calcit::clear_type_slots();

  calcit::install_entry_type_slots(HashMap::from([(
    Arc::from("unsupported-receiver"),
    Arc::new(CalcitTypeAnnotation::Number),
  )]));
  let bound_number = generic_relation_test_local(
    "bound-number",
    Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unsupported-receiver"))),
  );
  let bound_number_args = CalcitList::from(&[bound_number, Calcit::Tag(EdnTag::new("field"))] as &[Calcit]);
  let bound_number_error = try_expand_typed_optional_access_call(
    calcit::CORE_NS,
    "get",
    &bound_number_args,
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
  )
  .expect_err("a bound Number slot should be rejected as a concrete unsupported receiver");
  assert_eq!(bound_number_error.code.as_deref(), Some("E_FN_ARG_TYPE_MISMATCH"));
  calcit::clear_type_slots();

  let call_loc = NodeLocation::new(Arc::from("tests.typed-access"), Arc::from("main"), Arc::from(vec![3]));
  let literal_error = try_expand_typed_optional_access_call_at(
    calcit::CORE_NS,
    "first",
    &CalcitList::from(&[Calcit::Number(42.0)] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.typed-access",
    &stack,
    Some(call_loc.clone()),
  )
  .expect_err("literal unsupported receiver should use call location fallback");
  assert_eq!(literal_error.code.as_deref(), Some("E_FN_ARG_TYPE_MISMATCH"));
  assert_eq!(literal_error.location.as_deref(), Some(&call_loc));
}

#[test]
fn generated_path_guards_suppress_only_their_synthetic_warnings() {
  let _guard = lock_preprocess_test_state();
  let _ = take_advisories();
  let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let option_value = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("optional-value")),
    sym: Arc::from("optional-value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.typed-path"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: option_number,
  });
  let guard = generated_call(vec![Calcit::Proc(CalcitProc::NilQuestion), option_value]);
  let direct_warnings = RefCell::new(vec![]);
  let mut direct_scope_types = ScopeTypes::new();
  preprocess_expr(
    &guard,
    &HashSet::new(),
    &mut direct_scope_types,
    "tests.typed-path",
    &direct_warnings,
    &CallStackList::default(),
  )
  .expect("preprocess synthetic guard with the normal warning sink");
  // `nil?` on an Option is blocking since 0.41.0 (#2653).
  let direct_codes = take_advisories().iter().map(|a| a.code().map(str::to_owned)).collect::<Vec<_>>();
  assert_eq!(direct_codes, vec![Some(crate::snapshot::OPTION_NIL_CHECK_ERROR.to_owned())]);
  assert!(direct_warnings.borrow().is_empty());

  let mut generated_scope_types = ScopeTypes::new();
  preprocess_generated_specialization(
    &guard,
    &HashSet::new(),
    &mut generated_scope_types,
    "tests.typed-path",
    &CallStackList::default(),
  )
  .expect("preprocess synthetic guard with its private warning sink");
  assert!(take_advisories().is_empty(), "generated guards raise no blocking diagnostics");
}

#[test]
fn removed_data_apis_point_to_their_struct_enum_replacements() {
  let cases = [
    ("&record:get", "&struct:get"),
    ("&record:struct", "&struct:definition"),
    ("&tuple:nth", "&enum:nth"),
    ("&tuple:enum", "&enum:definition"),
    ("&tuple:enum-has-variant?", "&enum-def:has-variant?"),
    ("&tuple:enum-variant-arity", "&enum-def:variant-arity"),
    ("&tuple:validate-enum", "&enum:validate"),
  ];

  for (legacy, replacement) in cases {
    assert_eq!(
      removed_data_api_migration(legacy).and_then(|migration| migration.replacement),
      Some(replacement.to_owned())
    );
  }
  // The old enum predicates are plain retired core names now, so `Tuple`
  // is never redirected to Enum outside the removed `&tuple:*` APIs.
  assert_eq!(removed_data_api_migration("tuple?"), None);
  assert_eq!(removed_data_api_migration("tuple-enum"), None);
  assert_eq!(removed_data_api_migration("&map:get"), None);
}

#[test]
fn js_nullish_ffi_values_require_safe_dereference_and_dedicated_predicates() {
  let _lock = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  program::PROGRAM_CODE_DATA
    .write()
    .unwrap()
    .extend(program::extract_program_data(&core).expect("core source"));
  let _strict = StrictTypesGuard::new(false);
  let sym: Arc<str> = Arc::from("host");
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.js-ffi"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject))),
  });
  let args = CalcitList::from(std::slice::from_ref(&receiver));
  let warnings = RefCell::new(vec![]);

  reject_or_warn_on_nullable_js_ffi_dereference(
    &Calcit::Method(Arc::from("read"), calcit::MethodKind::InvokeNative),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi",
    "demo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("compatibility mode should retain the nullable dereference warning");
  assert_eq!(warnings.borrow().len(), 1);
  assert_eq!(warnings.borrow()[0].code(), Some("E_JS_FFI_CONTRACT"));

  let optional_warnings = RefCell::new(vec![]);
  reject_or_warn_on_nullable_js_ffi_dereference(
    &Calcit::Method(Arc::from("read"), calcit::MethodKind::InvokeNativeOptional),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi",
    "demo",
    &optional_warnings,
    &CallStackList::default(),
  )
  .expect("optional host access remains valid");
  assert!(optional_warnings.borrow().is_empty());

  let predicate_warnings = RefCell::new(vec![]);
  reject_or_warn_on_js_nullish_predicate_mismatch(
    &Calcit::Proc(CalcitProc::NilQuestion),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi",
    "demo",
    &predicate_warnings,
    &CallStackList::default(),
  )
  .expect("compatibility mode should retain the legacy predicate warning");
  assert_eq!(predicate_warnings.borrow().len(), 1);
  assert_eq!(predicate_warnings.borrow()[0].code(), Some("E_JS_FFI_CONTRACT"));

  let non_nil_warnings = RefCell::new(vec![]);
  reject_or_warn_on_js_nullish_predicate_mismatch(
    &Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from("non-nil?"),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.js-ffi"),
      }),
      def_id: None,
    }),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi",
    "demo",
    &non_nil_warnings,
    &CallStackList::default(),
  )
  .expect("compatibility mode should retain the explicit non-nil predicate warning");
  assert_eq!(non_nil_warnings.borrow().len(), 1);
  assert!(non_nil_warnings.borrow()[0].message().contains("`non-nil?`"));

  let mut scope_types = ScopeTypes::new();
  scope_types.insert(
    Arc::from("host"),
    Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject))),
  );
  let predicate = Calcit::from(vec![
    Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from("js-present?"),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.js-ffi"),
      }),
      def_id: None,
    }),
    receiver,
  ]);
  let narrowing = extract_predicate_bindings(&predicate, &scope_types);
  assert!(matches!(
    narrowing.true_binding,
    Some((name, inferred)) if name.as_ref() == "host" && matches!(inferred.as_ref(), CalcitTypeAnnotation::JsObject)
  ));
}

#[test]
fn predicate_narrowing_requires_resolved_core_origin() {
  let _lock = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  program::PROGRAM_CODE_DATA
    .write()
    .unwrap()
    .extend(program::extract_program_data(&core).expect("core source"));
  let sym: Arc<str> = Arc::from("value");
  let target = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym: sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.predicate-origin"),
      at_def: Arc::from("check"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let scope_types = ScopeTypes::from([(
    sym,
    Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::String))),
  )]);
  for name in ["string?", "list?", "cirru-quote?", "nil?", "non-nil?", "js-nullish?", "js-present?"] {
    let heads = [
      core_import(name, "tests.predicate-origin"),
      Calcit::Import(CalcitImport {
        ns: Arc::from("tests.user"),
        def: Arc::from(name),
        info: Arc::new(ImportInfo::Core {
          at_ns: Arc::from("tests.predicate-origin"),
        }),
        def_id: None,
      }),
      Calcit::Symbol {
        sym: Arc::from(name),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.predicate-origin"),
          at_def: Arc::from("check"),
        }),
        location: None,
      },
    ];
    for head in &heads[1..] {
      let narrowing = extract_predicate_bindings(&Calcit::from(vec![head.clone(), target.clone()]), &scope_types);
      assert!(
        narrowing.true_binding.is_none(),
        "{name} must not grant evidence without core origin"
      );
      assert!(
        narrowing.false_binding.is_none(),
        "{name} must not grant inverse evidence without core origin"
      );
    }
    // Core aliases preserve their existing contracts, including predicates
    // whose success branch does not refine this particular nullable input.
    let trusted = extract_predicate_bindings(&Calcit::from(vec![heads[0].clone(), target.clone()]), &scope_types);
    assert!(
      trusted.true_binding.is_some() || trusted.false_binding.is_some(),
      "{name} core contract remains available"
    );
  }

  // Changing even a dependency in a source-supplied core removes its
  // provenance. A predicate's unchanged short name cannot restore it.
  let mut source = program::PROGRAM_CODE_DATA.write().unwrap();
  let entry = source.get_mut(calcit::CORE_NS).unwrap().defs.get_mut("js-nullish?").unwrap();
  entry.code = Calcit::Bool(false);
  drop(source);
  for name in ["js-present?", "js-nullish?", "non-nil?", "cirru-quote?"] {
    let narrowed = extract_predicate_bindings(
      &Calcit::from(vec![core_import(name, "tests.predicate-origin"), target.clone()]),
      &scope_types,
    );
    assert!(
      narrowed.true_binding.is_none() && narrowed.false_binding.is_none(),
      "{name} needs bundled provenance"
    );
  }
  let primitive = extract_predicate_bindings(&Calcit::from(vec![Calcit::Proc(CalcitProc::StringQuestion), target]), &scope_types);
  assert!(primitive.true_binding.is_some(), "actual primitive identity remains trusted");
}

#[test]
fn strict_types_reject_nullable_js_ffi_dereference_and_legacy_predicates() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let sym: Arc<str> = Arc::from("host");
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.js-ffi-strict"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::JsObject))),
  });
  let args = CalcitList::from(std::slice::from_ref(&receiver));

  let dereference_error = reject_or_warn_on_nullable_js_ffi_dereference(
    &Calcit::Method(Arc::from("read"), calcit::MethodKind::InvokeNative),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi-strict",
    "demo",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("strict project source must narrow a JsNullish receiver before dereferencing it");
  assert_eq!(dereference_error.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
  assert!(dereference_error.msg.contains("js-present?"));

  let predicate_error = reject_or_warn_on_js_nullish_predicate_mismatch(
    &Calcit::Proc(CalcitProc::NilQuestion),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi-strict",
    "demo",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("strict project source must use a dedicated JavaScript nullish predicate");
  assert_eq!(predicate_error.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
  assert!(predicate_error.msg.contains("js-nullish?"));

  let non_nil_error = reject_or_warn_on_js_nullish_predicate_mismatch(
    &Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from("non-nil?"),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.js-ffi-strict"),
      }),
      def_id: None,
    }),
    &args,
    &ScopeTypes::new(),
    "tests.js-ffi-strict",
    "demo",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("strict project source must not erase JsNullish with non-nil?");
  assert_eq!(non_nil_error.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
  assert!(non_nil_error.msg.contains("`non-nil?`"));
}

#[test]
fn nominal_options_warn_on_legacy_nil_and_enum_operations() {
  // `take_advisories` drains a process-wide queue shared with other tests.
  let _guard = lock_preprocess_test_state();
  let core_head = |operation: &str| {
    Calcit::Import(CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from(operation),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.option-migration"),
      }),
      def_id: None,
    })
  };
  let sym: Arc<str> = Arc::from("found");
  let option_value = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    )),
  });
  let args = CalcitList::from(std::slice::from_ref(&option_value));

  // `nil?` / `non-nil?` on an Option are blocking since 0.41.0 (#2653).
  take_advisories();
  for operation in ["nil?", "non-nil?"] {
    let warnings = RefCell::new(vec![]);
    warn_on_nominal_enum_legacy_absence_use(
      &core_head(operation),
      &args,
      &ScopeTypes::new(),
      "tests.option-migration",
      "demo",
      &warnings,
    );
    assert!(warnings.borrow().is_empty(), "{operation} is an error, not a warning");
    let advisories = take_advisories();
    assert_eq!(advisories.len(), 1, "{operation} should fail");
    assert_eq!(advisories[0].code(), Some(crate::snapshot::OPTION_NIL_CHECK_ERROR));
  }

  for operation in [
    "get",
    "assoc",
    "assoc-in",
    "update",
    "update-in",
    "dissoc",
    "merge",
    "&compare",
    "struct?",
  ] {
    let head = core_head(operation);
    let warnings = RefCell::new(vec![]);
    warn_on_nominal_enum_legacy_absence_use(&head, &args, &ScopeTypes::new(), "tests.option-migration", "demo", &warnings);
    assert_eq!(warnings.borrow().len(), 1, "{operation} should warn");
    assert_eq!(warnings.borrow()[0].code(), Some("E_ENUM_CONTRACT"));
  }

  let method_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &Calcit::Method(Arc::from("count"), calcit::MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
    &args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &method_warnings,
  );
  assert_eq!(method_warnings.borrow().len(), 1, "structural Option methods should warn");
  assert!(method_warnings.borrow()[0].message().contains(".unwrap-or"));

  let some_method_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &Calcit::Method(Arc::from("some?"), calcit::MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
    &args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &some_method_warnings,
  );
  assert!(
    some_method_warnings.borrow().is_empty(),
    "the nominal `.some?` method must not reuse the nullable `non-nil?` warning"
  );

  let direct_get = Calcit::from(vec![core_head("get"), Calcit::Nil, Calcit::Number(0.0)]);
  let direct_get_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("count"),
    &CalcitList::from(std::slice::from_ref(&direct_get)),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &direct_get_warnings,
  );
  assert_eq!(direct_get_warnings.borrow().len(), 1, "direct get payload misuse should warn");
  assert!(direct_get_warnings.borrow()[0].message().contains(".unwrap-or"));

  let equality_head = core_head("=");
  let mixed_equality_args = CalcitList::from(&[option_value.to_owned(), Calcit::Number(1.0)] as &[Calcit]);
  let mixed_equality_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &equality_head,
    &mixed_equality_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &mixed_equality_warnings,
  );
  assert_eq!(mixed_equality_warnings.borrow().len(), 1, "Option-to-payload equality should warn");

  let nominal_equality_args = CalcitList::from(&[option_value.to_owned(), option_value.to_owned()] as &[Calcit]);
  let nominal_equality_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &equality_head,
    &nominal_equality_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &nominal_equality_warnings,
  );
  assert!(
    nominal_equality_warnings.borrow().is_empty(),
    "Option-to-Option equality should stay valid"
  );

  let option_constructor = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    core_head("Option"),
    Calcit::tag("some"),
    Calcit::Number(1.0),
  ]);
  let constructor_equality_args = CalcitList::from(&[option_value.to_owned(), option_constructor.to_owned()] as &[Calcit]);
  let constructor_equality_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &equality_head,
    &constructor_equality_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &constructor_equality_warnings,
  );
  assert!(
    constructor_equality_warnings.borrow().is_empty(),
    "Option equality with a core Option constructor should stay valid"
  );

  let option_set_sym: Arc<str> = Arc::from("option-set");
  let option_set = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&option_set_sym),
    sym: option_set_sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    )))),
  });
  let option_membership_args = CalcitList::from(&[option_set.to_owned(), option_value.to_owned()] as &[Calcit]);
  let option_membership_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("includes?"),
    &option_membership_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &option_membership_warnings,
  );
  assert!(
    option_membership_warnings.borrow().is_empty(),
    "membership in a Set<Option<T>> should compare nominal Option values without warning"
  );

  let specialized_option_membership_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &Calcit::Proc(CalcitProc::NativeSetIncludes),
    &CalcitList::from(&[option_set, option_constructor.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &specialized_option_membership_warnings,
  );
  assert!(
    specialized_option_membership_warnings.borrow().is_empty(),
    "the specialized Set membership proc should retain the Option membership exemption"
  );

  let literal_option_set = Calcit::from(vec![Calcit::Proc(CalcitProc::Set), option_constructor.to_owned()]);
  let literal_option_membership_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("includes?"),
    &CalcitList::from(&[literal_option_set, option_constructor] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &literal_option_membership_warnings,
  );
  assert!(
    literal_option_membership_warnings.borrow().is_empty(),
    "a Set literal with Option elements should remain warning-free before generic return inference"
  );

  let literal_option_list = Calcit::from(vec![Calcit::Proc(CalcitProc::List), option_value.to_owned()]);
  let list_contains_option_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("contains?"),
    &CalcitList::from(&[literal_option_list, option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &list_contains_option_warnings,
  );
  assert_eq!(
    list_contains_option_warnings.borrow().len(),
    1,
    "List contains? checks an index, so it must not use the element-membership exemption"
  );

  let mixed_literal_option_set = Calcit::from(vec![Calcit::Proc(CalcitProc::Set), option_value.to_owned(), Calcit::Number(1.0)]);
  let mixed_literal_option_membership_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("includes?"),
    &CalcitList::from(&[mixed_literal_option_set, option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &mixed_literal_option_membership_warnings,
  );
  assert_eq!(
    mixed_literal_option_membership_warnings.borrow().len(),
    1,
    "a mixed literal cannot prove Option membership is intentional"
  );

  let option_key_sym: Arc<str> = Arc::from("option-key-map");
  let option_key_map = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&option_key_sym),
    sym: option_key_sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
      )),
      Arc::new(CalcitTypeAnnotation::String),
    )),
  });
  let option_key_map_args = CalcitList::from(&[option_key_map.to_owned(), option_value.to_owned()] as &[Calcit]);
  let option_key_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("contains?"),
    &option_key_map_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &option_key_map_warnings,
  );
  assert!(
    option_key_map_warnings.borrow().is_empty(),
    "Map<Option<T>, V> key membership via contains? should compare nominal Option keys without warning"
  );

  let option_value_sym: Arc<str> = Arc::from("option-value-map");
  let option_value_map = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&option_value_sym),
    sym: option_value_sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
      )),
    )),
  });
  let option_value_map_args = CalcitList::from(&[option_value_map.to_owned(), option_value.to_owned()] as &[Calcit]);
  let option_value_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("includes?"),
    &option_value_map_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &option_value_map_warnings,
  );
  assert!(
    option_value_map_warnings.borrow().is_empty(),
    "Map<K, Option<T>> value membership via includes? should compare nominal Option values without warning"
  );

  let reversed_option_key_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("includes?"),
    &CalcitList::from(&[option_key_map.to_owned(), option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &reversed_option_key_map_warnings,
  );
  assert_eq!(
    reversed_option_key_map_warnings.borrow().len(),
    1,
    "includes? on Map<Option<T>, V> checks the String value, so the Option key must not suppress the warning"
  );

  let reversed_option_value_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("contains?"),
    &CalcitList::from(&[option_value_map.to_owned(), option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &reversed_option_value_map_warnings,
  );
  assert_eq!(
    reversed_option_value_map_warnings.borrow().len(),
    1,
    "contains? on Map<K, Option<T>> checks the String key, so the Option value must not suppress the warning"
  );

  let specialized_option_key_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &Calcit::Proc(CalcitProc::NativeMapContains),
    &CalcitList::from(&[option_key_map, option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &specialized_option_key_map_warnings,
  );
  assert!(
    specialized_option_key_map_warnings.borrow().is_empty(),
    "the specialized Map contains proc should retain the Option key membership exemption"
  );

  let specialized_option_value_map_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &Calcit::Proc(CalcitProc::NativeMapIncludes),
    &CalcitList::from(&[option_value_map, option_value.to_owned()] as &[Calcit]),
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &specialized_option_value_map_warnings,
  );
  assert!(
    specialized_option_value_map_warnings.borrow().is_empty(),
    "the specialized Map includes proc should retain the Option value membership exemption"
  );

  let application_get = Calcit::Symbol {
    sym: Arc::from("get"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let application_get_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &application_get,
    &args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &application_get_warnings,
  );
  assert!(
    application_get_warnings.borrow().is_empty(),
    "application-defined get must not warn"
  );

  let application_option_sym: Arc<str> = Arc::from("application-option");
  let application_option = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&application_option_sym),
    sym: application_option_sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.option-migration"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("app.model/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    )),
  });
  let application_option_args = CalcitList::from(std::slice::from_ref(&application_option));
  let application_option_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_legacy_absence_use(
    &core_head("non-nil?"),
    &application_option_args,
    &ScopeTypes::new(),
    "tests.option-migration",
    "demo",
    &application_option_warnings,
  );
  assert!(
    application_option_warnings.borrow().is_empty(),
    "application-defined Option must not warn"
  );

  take_advisories();
  let truthiness_warnings = RefCell::new(vec![]);
  warn_on_nominal_enum_truthiness(
    &option_value,
    None,
    &ScopeTypes::new(),
    "tests.option-migration",
    &truthiness_warnings,
  );
  assert!(
    truthiness_warnings.borrow().is_empty(),
    "Option truthiness is an error since 0.41.0"
  );
  let advisories = take_advisories();
  assert_eq!(advisories.len(), 1, "Option truthiness should fail");
  assert_eq!(advisories[0].code(), Some(crate::snapshot::OPTION_NIL_CHECK_ERROR));
}

#[test]
fn strict_types_reject_implicit_option_and_result_stringification() {
  let _lock = lock_preprocess_test_state();
  let typed_local = |name: &str, type_ref: &str, type_args: Vec<Arc<CalcitTypeAnnotation>>| {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.nominal-stringification"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(type_ref), Arc::new(type_args))),
    })
  };
  let option = typed_local("option-value", "calcit.core/Option", vec![Arc::new(CalcitTypeAnnotation::Tag)]);
  let result = typed_local(
    "result-value",
    "calcit.core/Result",
    vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)],
  );
  let core_str = core_import("str", "tests.nominal-stringification");
  let stack = CallStackList::default();

  {
    let _compat = StrictTypesGuard::new(false);
    reject_strict_nominal_enum_stringification(
      &core_str,
      &CalcitList::from(&[Calcit::Str(Arc::from("prefix")), option.to_owned()][..]),
      &ScopeTypes::new(),
      "tests.nominal-stringification",
      "demo",
      &stack,
    )
    .expect("compatibility mode should preserve enum rendering");
  }

  let _strict = StrictTypesGuard::new(true);
  let option_error = reject_strict_nominal_enum_stringification(
    &core_str,
    &CalcitList::from(&[Calcit::Str(Arc::from("prefix")), option][..]),
    &ScopeTypes::new(),
    "tests.nominal-stringification",
    "demo",
    &stack,
  )
  .expect_err("strict str should reject an Option in any variadic position");
  assert_eq!(option_error.code.as_deref(), Some("E_ENUM_CONTRACT"));
  assert!(option_error.msg.contains("pattern-match the Option"));
  assert!(option_error.msg.contains(".unwrap-or"));
  assert!(option_error.msg.contains("to-lispy-string"));

  let result_error = reject_strict_nominal_enum_stringification(
    &Calcit::Proc(CalcitProc::TurnString),
    &CalcitList::from(std::slice::from_ref(&result)),
    &ScopeTypes::new(),
    "tests.nominal-stringification",
    "demo",
    &stack,
  )
  .expect_err("strict &turn-string should reject a Result");
  assert_eq!(result_error.code.as_deref(), Some("E_ENUM_CONTRACT"));
  assert!(result_error.msg.contains("pattern-match the Result"));

  let application_option = typed_local("application-option", "app.model/Option", vec![Arc::new(CalcitTypeAnnotation::Tag)]);
  reject_strict_nominal_enum_stringification(
    &core_str,
    &CalcitList::from(std::slice::from_ref(&application_option)),
    &ScopeTypes::new(),
    "tests.nominal-stringification",
    "demo",
    &stack,
  )
  .expect("an unrelated application enum named Option must not be treated as calcit.core/Option");
}

struct DenyMigrationWarningsGuard {
  prev: bool,
}

impl DenyMigrationWarningsGuard {
  fn new(enabled: bool) -> Self {
    let prev = is_deny_migration_warnings_enabled();
    set_deny_migration_warnings(enabled);
    Self { prev }
  }
}

impl Drop for DenyMigrationWarningsGuard {
  fn drop(&mut self) {
    set_deny_migration_warnings(self.prev);
  }
}

#[test]
fn runtime_type_predicates_block_by_default_and_downgrade_with_open_reason() {
  let predicate_error = LocatedWarning::new_with_detail(
    "[Error] runtime type check `type-of` relies on dynamic inspection".to_owned(),
    NodeLocation::new("app.main".into(), "inspect".into(), Arc::from(vec![3])),
    Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR.to_owned()),
    None,
  );
  let _guard = DenyMigrationWarningsGuard::new(false);
  let (blocking, notes) = split_blocking_advisories(vec![predicate_error]);
  assert_eq!(blocking.len(), 1, "E_RUNTIME_TYPE_PREDICATE must always block");
  assert!(notes.is_empty());

  let predicate_warning = LocatedWarning::new_with_detail(
    "[Warn] runtime type check `type-of` relies on dynamic inspection on an `(:open ...)` boundary".to_owned(),
    NodeLocation::new("app.main".into(), "inspect".into(), Arc::from(vec![3])),
    Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING.to_owned()),
    None,
  );
  let (blocking, notes) = split_blocking_advisories(vec![predicate_warning.clone()]);
  assert!(
    blocking.is_empty(),
    "downgraded W_RUNTIME_TYPE_PREDICATE on (:open :reflect|:decode) should stay a note by default"
  );
  assert_eq!(notes.len(), 1);

  set_deny_migration_warnings(true);
  let (blocking, notes) = split_blocking_advisories(vec![predicate_warning]);
  assert_eq!(blocking.len(), 1, "downgraded W_RUNTIME_TYPE_PREDICATE must block when denied");
  assert!(notes.is_empty());
}

struct StrictTypesGuard {
  prev: bool,
}

impl StrictTypesGuard {
  fn new(enabled: bool) -> Self {
    let prev = strict_types_enabled();
    set_strict_types(enabled);
    Self { prev }
  }
}

impl Drop for StrictTypesGuard {
  fn drop(&mut self) {
    set_strict_types(self.prev);
  }
}

struct ProjectNamespacesGuard {
  previous: HashSet<Arc<str>>,
}

impl ProjectNamespacesGuard {
  fn new(namespaces: &[&str]) -> Self {
    let previous = session::with_session(|s| {
      std::mem::replace(
        &mut *s.audit.test_project_namespaces.borrow_mut(),
        namespaces.iter().map(|ns| Arc::from(*ns)).collect(),
      )
    });
    Self { previous }
  }
}

impl Drop for ProjectNamespacesGuard {
  fn drop(&mut self) {
    session::with_session(|s| *s.audit.test_project_namespaces.borrow_mut() = std::mem::take(&mut self.previous));
  }
}

#[test]
fn preprocess_test_policies_are_thread_local() {
  use std::sync::Barrier;

  let _strict = StrictTypesGuard::new(false);
  let _project_namespaces = ProjectNamespacesGuard::new(&[]);
  let configured = Arc::new(Barrier::new(2));
  let inspected = Arc::new(Barrier::new(2));
  let worker = std::thread::spawn({
    let configured = Arc::clone(&configured);
    let inspected = Arc::clone(&inspected);
    move || {
      set_strict_types(true);
      set_project_namespaces(&HashSet::from(["app.main".to_owned()]));
      configured.wait();
      inspected.wait();
      assert!(strict_types_enabled());
      assert!(!should_emit_project_source_lint("tests.struct"));
    }
  });

  configured.wait();
  assert!(!strict_types_enabled());
  assert!(should_emit_project_source_lint("tests.struct"));
  inspected.wait();
  worker.join().expect("policy test worker should finish");
}

struct CurrentFnFeaturesGuard {
  previous: Option<Arc<HashSet<EdnTag>>>,
}

impl CurrentFnFeaturesGuard {
  fn js_ffi() -> Self {
    Self::with("js-ffi")
  }

  fn with(feature: &str) -> Self {
    let previous = session::with_session(|s| {
      s.lexical
        .current_fn_features
        .borrow_mut()
        .replace(Arc::new(HashSet::from([EdnTag::new(feature)])))
    });
    Self { previous }
  }
}

impl Drop for CurrentFnFeaturesGuard {
  fn drop(&mut self) {
    session::with_session(|s| *s.lexical.current_fn_features.borrow_mut() = self.previous.take());
  }
}

struct TypeSlotsGuard;

impl TypeSlotsGuard {
  fn cleared() -> Self {
    calcit::clear_type_slots();
    Self
  }
}

impl Drop for TypeSlotsGuard {
  fn drop(&mut self) {
    calcit::clear_type_slots();
  }
}

struct StackTrackingGuard {
  prev: bool,
}

impl StackTrackingGuard {
  fn new(enabled: bool) -> Self {
    let prev = crate::call_stack::using_stack();
    crate::call_stack::set_using_stack(enabled);
    Self { prev }
  }
}

impl Drop for StackTrackingGuard {
  fn drop(&mut self) {
    crate::call_stack::set_using_stack(self.prev);
  }
}

fn legacy_optional_definition() -> Calcit {
  let expr = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("demo"),
    Cirru::List(vec![Cirru::leaf("?"), Cirru::leaf("value")]),
    Cirru::leaf("value"),
  ]);
  code_to_calcit(&expr, "tests.strict-nil", "demo", vec![]).expect("parse optional definition")
}

fn preprocess_test_expr(expr: &Calcit) -> Result<Calcit, CalcitErr> {
  let warnings = RefCell::new(vec![]);
  preprocess_expr(
    expr,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.strict-nil",
    &warnings,
    &CallStackList::default(),
  )
}

#[test]
fn removed_optional_parameters_fail_in_strict_and_compat_modes() {
  let _state = lock_preprocess_test_state();
  let code = legacy_optional_definition();

  for strict in [false, true] {
    let _strict = StrictTypesGuard::new(strict);
    let error = preprocess_test_expr(&code).expect_err("removed `?` parameter syntax must fail in all modes");
    assert_eq!(error.code.as_deref(), Some("E_LEGACY_SYNTAX"));
    assert!(error.msg.contains("Option<T>"));
    assert!(error.location.is_some(), "diagnostic should retain the definition location");
  }
}

#[test]
fn removed_optional_parameters_fail_inside_macro_expansions_too() {
  let _state = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let code = legacy_optional_definition();
  let warnings = RefCell::new(vec![]);
  let macro_stack = CallStackList::default().extend("calcit.core", "\\", StackKind::Macro, &Calcit::Nil, &[]);

  let error = preprocess_expr(
    &code,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.strict-nil",
    &warnings,
    &macro_stack,
  )
  .expect_err("macro expansions must also reject removed `?` syntax");
  assert_eq!(error.code.as_deref(), Some("E_LEGACY_SYNTAX"));
}

#[test]
fn removed_partial_struct_constructors_fail_in_strict_and_compat_modes() {
  let _state = lock_preprocess_test_state();
  for strict in [false, true] {
    let _strict = StrictTypesGuard::new(strict);
    for constructor in ["%{}?", "&%{}?"] {
      let source_call = Cirru::List(vec![Cirru::leaf(constructor), Cirru::leaf("Profile")]);
      let source_code =
        code_to_calcit(&source_call, "tests.strict-nil", "build-profile", vec![]).expect("parse source partial Struct constructor");
      let source_error = preprocess_test_expr(&source_code).expect_err("removed constructor must fail before expansion");
      assert_eq!(source_error.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"));
      assert!(source_error.msg.contains("Option :none"));
    }
  }
}

#[test]
fn strict_types_rejects_nil_for_unit_but_compat_mode_keeps_the_existing_warning_path() {
  let _state = lock_preprocess_test_state();
  let body = vec![Calcit::Nil];
  let declared = Arc::new(CalcitTypeAnnotation::Unit);
  let fallback_location = NodeLocation::new("tests.strict-nil".into(), "unit-step".into(), Arc::new(vec![3]));

  {
    let _strict = StrictTypesGuard::new(false);
    reject_strict_nil_for_unit_return(
      &body,
      &declared,
      &ScopeTypes::new(),
      "tests.strict-nil",
      "unit-step",
      &CallStackList::default(),
      Some(fallback_location.clone()),
    )
    .expect("compatibility mode should keep the existing return mismatch warning path");

    let warnings = RefCell::new(vec![]);
    check_function_return_type(
      &body,
      &declared,
      false,
      &ScopeTypes::new(),
      None,
      CallTypeCheckInfo {
        file_ns: "tests.strict-nil",
        def_name: "unit-step",
        call_location: None,
      },
      &warnings,
    )
    .expect("ordinary checking retains return warnings");
    assert_eq!(warnings.borrow()[0].code(), Some("E_FN_RETURN_TYPE_MISMATCH"));
  }

  let _strict = StrictTypesGuard::new(true);
  let error = reject_strict_nil_for_unit_return(
    &body,
    &declared,
    &ScopeTypes::new(),
    "tests.strict-nil",
    "unit-step",
    &CallStackList::default(),
    Some(fallback_location),
  )
  .expect_err("strict mode should reject Nil as Unit");
  assert_eq!(error.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"));
  assert!(error.msg.contains("&unit"));
  assert!(error.location.is_some());
}

#[test]
fn rejects_empty_hint_and_keeps_call_location_without_stack_tracking() {
  let _state = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let _stack_tracking = StackTrackingGuard::new(false);
  let expr = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("unit-step"),
    Cirru::List(vec![]),
    Cirru::List(vec![
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf("'Unit")]),
      ]),
    ]),
    Cirru::List(vec![Cirru::leaf("fn-type")]),
  ]);
  let code = code_to_calcit(&expr, "tests.strict-nil", "unit-step", vec![7]).expect("parse legacy nil definition");

  let error = preprocess_test_expr(&code).expect_err("the removed `;nil` expansion is now an invalid empty hint");
  assert_eq!(error.kind, CalcitErrKind::Arity);
  assert!(error.msg.contains("fn-type expects") && error.msg.contains("got 0 arguments"));
  let location = error
    .location
    .expect("strict diagnostic should retain the definition call location");
  assert_eq!(location.coord.as_ref(), &vec![7, 4]);
}

#[test]
fn static_method_descriptors_follow_user_impl_precedence() {
  let low_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("LowImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("low"), EdnTag::new("shared")]),
    values: Arc::new(vec![Calcit::Nil, Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let high_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("HighImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("high"), EdnTag::new("shared")]),
    values: Arc::new(vec![Calcit::Nil, Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let type_value = CalcitTypeAnnotation::Struct(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Demo"),
      fields: Arc::new(vec![]),
      declaration_fields: None,
      field_types: Arc::new(vec![]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![low_impl, high_impl],
    }),
    Arc::new(vec![]),
  );

  let methods = static_method_descriptors(&type_value).expect("struct method metadata should resolve");

  assert_eq!(
    methods,
    vec![
      StaticMethodDescriptor {
        name: ".high".to_owned(),
        origin: "<originless>/HighImpl".to_owned(),
      },
      StaticMethodDescriptor {
        name: ".shared".to_owned(),
        origin: "<originless>/HighImpl".to_owned(),
      },
      StaticMethodDescriptor {
        name: ".low".to_owned(),
        origin: "<originless>/LowImpl".to_owned(),
      },
    ]
  );
}

#[test]
fn static_method_contract_reports_ambiguity_and_missing_evidence() {
  let low_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("LowImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("shared")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let high_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("HighImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("shared")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Demo"), vec![]);
  nominal.impls = vec![low_impl, high_impl];
  let receiver = CalcitTypeAnnotation::struct_type(Arc::new(nominal));
  let duplicate = static_method_contract(&receiver, ".shared");
  assert_eq!(duplicate.status, "ambiguous");
  assert!(duplicate.detail.unwrap().contains("HighImpl"));
  assert!(duplicate.arg_types.is_none());

  let single_trait = CalcitTypeAnnotation::trait_bound(source_trait("app.a", "Show", "render"));
  let open = static_method_contract(&single_trait, ".render");
  assert_eq!(open.status, "open");
  assert_eq!(open.definition.as_deref(), Some("app.a/Show"));
  assert!(open.arg_types.is_none(), "DynFn must not become a callable proof");

  let trait_set = CalcitTypeAnnotation::TraitSet(Arc::new(vec![
    source_trait("app.a", "Show", "render"),
    source_trait("app.b", "Show", "render"),
  ]));
  let conflict = static_method_contract(&trait_set, ".render");
  assert_eq!(conflict.status, "ambiguous");
  assert!(conflict.detail.unwrap().contains("app.b/Show"));
  assert!(conflict.return_type.is_none());

  assert!(static_method_contracts(&CalcitTypeAnnotation::Dynamic).is_none());
}

#[test]
fn static_method_discovery_reuses_transitive_dispatch_origins_and_open_evidence() {
  let root = Arc::new(
    CalcitTrait::new_with_member_kinds(
      EdnTag::new("Root"),
      vec![EdnTag::new("render"), EdnTag::new("total")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn), Arc::new(CalcitTypeAnnotation::Number)],
      Some(vec![CalcitTraitMemberKind::Method, CalcitTraitMemberKind::Field]),
    )
    .with_definition_ref("app.base", "Root"),
  );
  let mut left = source_trait("app.left", "Left", "left").as_ref().clone();
  left.requires = Arc::new(vec![root.clone()]);
  let mut right = source_trait("app.right", "Right", "right").as_ref().clone();
  right.requires = Arc::new(vec![root.clone()]);
  let mut child = source_trait("app.child", "Child", "child").as_ref().clone();
  child.requires = Arc::new(vec![Arc::new(left), Arc::new(right)]);
  let receiver = CalcitTypeAnnotation::trait_bound(Arc::new(child));
  let methods = static_method_contracts(&receiver).expect("diamond method metadata should resolve");
  assert_eq!(methods.len(), 4, "deduplicate shared parent by origin and exclude fields");
  let (descriptor, contract) = methods.iter().find(|(item, _)| item.name == ".render").unwrap();
  assert_eq!(descriptor.origin, "app.base/Root");
  assert_eq!(contract.definition.as_deref(), Some("app.base/Root"));
  assert_eq!(contract.status, "open", "inherited DynFn must not become proven");
  assert!(contract.arg_types.is_none());

  let trait_set = CalcitTypeAnnotation::TraitSet(Arc::new(vec![root.clone(), source_trait("app.other", "Root", "render")]));
  let ambiguous = static_method_contracts(&trait_set).expect("trait-set methods should resolve");
  assert_eq!(ambiguous.len(), 1, "same method name has one ambiguous entry");
  assert_eq!(ambiguous[0].1.status, "ambiguous", "same short name is not the same origin");

  let mut incomplete = root.as_ref().clone();
  incomplete.method_types = Arc::new(vec![]);
  assert!(static_method_contracts(&CalcitTypeAnnotation::trait_bound(Arc::new(incomplete))).is_none());

  let mut cycle = root.as_ref().clone();
  cycle.requires = Arc::new(vec![root]);
  assert!(static_method_contracts(&CalcitTypeAnnotation::trait_bound(Arc::new(cycle))).is_none());
}

#[test]
fn static_method_contract_retains_origin_but_not_signature_when_generic_binding_fails() {
  let var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let expected_receiver = Arc::new(CalcitTypeAnnotation::Map(var.clone(), var.clone()));
  let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![expected_receiver, var.clone()], var));
  let trait_def = Arc::new(
    CalcitTrait::new(EdnTag::new("Same"), vec![EdnTag::new("same")], vec![signature]).with_definition_ref("app.contracts", "Same"),
  );
  let traits = [trait_def];
  let mismatched = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String));
  let open = static_method_contract_with_impls(&mismatched, ".same", Some(&traits), None, None);
  assert_eq!(open.status, "open");
  assert_eq!(open.definition.as_deref(), Some("app.contracts/Same"));
  assert!(open.detail.unwrap().contains("cannot prove schema receiver"));
  assert!(open.arg_types.is_none());
  assert!(open.return_type.is_none());

  let matched = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number));
  let proven = static_method_contract_with_impls(&matched, ".same", Some(&traits), None, None);
  assert_eq!(proven.status, "proven");
  assert_eq!(proven.arg_types.unwrap()[0].describe(), "number");
  assert_eq!(proven.return_type.unwrap().describe(), "number");
}

#[test]
fn method_schema_refinement_preserves_capability_obligations() {
  let receiver = CalcitTypeAnnotation::Number;
  let callback = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::String),
  ));
  let implementation = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(receiver.clone()), callback],
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let mut capability = CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(receiver.clone()), Arc::new(CalcitTypeAnnotation::DynFn)],
    Arc::new(CalcitTypeAnnotation::Number),
  )
  .as_function()
  .unwrap()
  .clone();
  capability.features = Arc::new(HashSet::from([EdnTag::new("io")]));
  let refined = refined_impl_method_schema(
    &receiver,
    Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(capability.clone())))),
    Some(implementation.clone()),
  )
  .unwrap();
  let signature = refined.as_function().unwrap();
  assert_eq!(signature.arg_types[1].describe(), "fn(number) -> string");
  assert!(signature.features.contains(&EdnTag::new("io")));

  capability.where_bounds = Arc::new(vec![crate::calcit::CalcitGenericBound {
    name: Arc::from("Unbound"),
    traits: Arc::new(vec![source_trait("app.contracts", "Required", "render")]),
  }]);
  let unresolved = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(capability)));
  assert_eq!(
    refined_impl_method_schema(&receiver, Some(unresolved.clone()), Some(implementation.clone())),
    Some(unresolved),
    "independent implementation variables cannot erase a trait obligation"
  );
  let precise = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(receiver.clone()), Arc::new(CalcitTypeAnnotation::String)],
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  assert_eq!(
    refined_impl_method_schema(&receiver, Some(precise.clone()), Some(implementation)),
    Some(precise),
    "an implementation cannot replace a closed trait contract"
  );

  let elem_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let out_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let self_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self")));
  let pass_features = Arc::new(HashSet::from([EdnTag::new("pass")]));
  let mut pass_callback = CalcitTypeAnnotation::from_function_parts(vec![elem_var.clone()], out_var.clone())
    .as_function()
    .unwrap()
    .clone();
  pass_callback.features = pass_features;
  let pass_callback = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(pass_callback)));
  let mut self_trait = CalcitTypeAnnotation::from_function_parts(vec![self_var.clone(), pass_callback.clone()], self_var)
    .as_function()
    .unwrap()
    .clone();
  self_trait.generics = Arc::new(vec![Arc::from("Self"), Arc::from("T"), Arc::from("U")]);
  let self_trait = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(self_trait)));

  let option_t = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![elem_var]),
  ));
  let option_u = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![out_var]),
  ));
  let option_number = CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  );
  let mut option_impl = CalcitTypeAnnotation::from_function_parts(vec![option_t, pass_callback], option_u)
    .as_function()
    .unwrap()
    .clone();
  option_impl.generics = Arc::new(vec![Arc::from("T"), Arc::from("U")]);
  let option_impl = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(option_impl)));
  assert_eq!(
    refined_impl_method_schema(&option_number, Some(self_trait), Some(option_impl.clone())),
    Some(option_impl),
    "an equally closed implementation specializing a bare Self receiver refines the trait signature"
  );

  let legacy_fspath_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("FsPath")));
  let result_string = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let qualified_result_string = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let fs_path_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(vec![])));
  let fspath_trait = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![legacy_fspath_var], result_string));
  let fspath_impl = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![fs_path_ref.clone()],
    qualified_result_string,
  ));
  assert_eq!(
    refined_impl_method_schema(&fs_path_ref, Some(fspath_trait.clone()), Some(fspath_impl)),
    Some(fspath_trait),
    "an equally closed non-Self TypeVar receiver stays on the trait contract"
  );
}

fn source_trait(ns: &str, name: &str, method: &str) -> Arc<CalcitTrait> {
  Arc::new(
    CalcitTrait::new(
      EdnTag::new(name),
      vec![EdnTag::new(method)],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    )
    .with_definition_ref(ns, name),
  )
}

fn method_test_receiver(type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("value")),
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.trait-origin"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info,
  })
}

#[test]
fn trait_bound_method_uses_source_trait_identity() {
  let trait_def = source_trait("app.contracts", "Contains", "contains?");
  let receiver_type = Arc::new(CalcitTypeAnnotation::trait_bound(trait_def));
  let receiver = method_test_receiver(receiver_type.clone());
  let head = Calcit::Method(Arc::from("contains?"), calcit::MethodKind::Invoke(receiver_type));
  let args = CalcitList::from(&[receiver.clone(), Calcit::Tag(EdnTag::new("value"))][..]);

  let lowered = qualify_trait_bound_method_call(&head, &args, &ScopeTypes::new(), "app.consumer", "has-value?")
    .expect("a unique trait bound must select its source definition");
  let Calcit::List(items) = lowered else {
    panic!("expected qualified call")
  };
  assert!(matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitCall))));
  let Some(Calcit::Import(trait_import)) = items.get(1) else {
    panic!("source trait identity must be loaded rather than reconstructed");
  };
  assert_eq!(trait_import.ns.as_ref(), "app.contracts");
  assert_eq!(trait_import.def.as_ref(), "Contains");
  assert!(matches!(trait_import.info.as_ref(), ImportInfo::NsReferDef { .. }));
  assert_eq!(items.get(2), Some(&Calcit::Tag(EdnTag::new("contains?"))));
  assert_eq!(items.get(3), Some(&receiver));
}

#[test]
fn trait_bound_method_requires_stable_trait_identity() {
  let runtime_trait = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Contains"),
    vec![EdnTag::new("contains?")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let runtime_type = Arc::new(CalcitTypeAnnotation::trait_bound(runtime_trait.clone()));
  let runtime_head = Calcit::Method(Arc::from("contains?"), calcit::MethodKind::Invoke(runtime_type.clone()));
  let runtime_args = CalcitList::from(&[method_test_receiver(runtime_type)][..]);
  let qualified = qualify_trait_bound_method_call(&runtime_head, &runtime_args, &ScopeTypes::new(), "app.consumer", "has-value?")
    .expect("runtime identity can be cloned safely");
  let Calcit::List(items) = qualified else {
    panic!("expected qualified call")
  };
  assert!(matches!(items.get(1), Some(Calcit::Trait(trait_def)) if trait_def.runtime_id == runtime_trait.runtime_id));

  let placeholder = Arc::new(CalcitTrait::new(
    EdnTag::new("Contains"),
    vec![EdnTag::new("contains?")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let placeholder_type = Arc::new(CalcitTypeAnnotation::trait_bound(placeholder));
  let placeholder_head = Calcit::Method(Arc::from("contains?"), calcit::MethodKind::Invoke(placeholder_type.clone()));
  let placeholder_args = CalcitList::from(&[method_test_receiver(placeholder_type)][..]);
  assert!(
    qualify_trait_bound_method_call(
      &placeholder_head,
      &placeholder_args,
      &ScopeTypes::new(),
      "app.consumer",
      "has-value?"
    )
    .is_none(),
    "an identity-free placeholder cannot be embedded as a runtime trait"
  );
}

#[test]
fn strict_trait_set_rejects_same_short_name_from_distinct_origins() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let left = source_trait("app.a", "Show", "render");
  let right = source_trait("app.b", "Show", "render");
  let receiver_type = Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(vec![left, right])));
  let receiver = method_test_receiver(receiver_type.clone());
  let head = Calcit::Method(Arc::from("render"), calcit::MethodKind::Invoke(receiver_type));
  let args = CalcitList::from(&[receiver][..]);

  let error = validate_method_call(&head, &args, &ScopeTypes::new(), "tests.trait-origin", &CallStackList::default())
    .expect_err("strict dispatch must not pick between distinct Show origins");
  assert_eq!(error.code(), Some("E_AMBIGUOUS_TRAIT_METHOD"));
  assert!(error.msg.contains("app.a/Show"), "error: {error}");
  assert!(error.msg.contains("app.b/Show"), "error: {error}");
  assert!(error.msg.contains("&trait-call"), "error: {error}");
}

#[test]
fn ambiguous_trait_set_returns_none_without_picking_candidate_zero() {
  let left = source_trait("app.a", "Show", "render");
  let right = source_trait("app.b", "Show", "render");
  let traits = vec![left, right];
  assert!(
    selected_trait_method(&traits, "render").is_none(),
    "ambiguous trait method must never silently pick candidate 0"
  );
}

#[test]
fn strict_nominal_dispatch_rejects_duplicate_impls_of_one_trait() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let show = source_trait("app.shared", "Show", "render");
  let make_impl = |name: &str| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(show.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    })
  };
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  nominal.impls = vec![make_impl("FirstShow"), make_impl("SecondShow")];
  let receiver_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(nominal)));
  let receiver = method_test_receiver(receiver_type.clone());
  let head = Calcit::Method(Arc::from("render"), calcit::MethodKind::Invoke(receiver_type));

  let error = validate_method_call(
    &head,
    &CalcitList::from(&[receiver][..]),
    &ScopeTypes::new(),
    "tests.trait-origin",
    &CallStackList::default(),
  )
  .expect_err("strict dispatch must reject duplicate impl attachments");
  assert_eq!(error.code(), Some("E_DUPLICATE_TRAIT_IMPL"));
  assert!(error.msg.contains("app.shared/Show"), "error: {error}");
}

#[test]
fn coherence_check_does_not_stop_at_originless_impl() {
  let parent = source_trait("app.shared", "Parent", "label");
  let mut child = CalcitTrait::new(
    EdnTag::new("Child"),
    vec![EdnTag::new("greet")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  )
  .with_definition_ref("app.shared", "Child");
  child.requires = Arc::new(vec![parent]);
  let child = Arc::new(child);

  let originless = Arc::new(CalcitImpl {
    name: EdnTag::new("LegacyBag"),
    origin: None,
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  });
  let child_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("ChildImpl"),
    origin: Some(child),
    fields: Arc::new(vec![EdnTag::new("greet")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });

  let mut base_struct = CalcitStructDef::from_fields(EdnTag::new("Widget"), vec![]);
  base_struct.impls = vec![originless];
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("base"), Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(base_struct))));
  scope_types.insert(Arc::from("child_impl"), Arc::new(CalcitTypeAnnotation::ImplDef(child_impl)));
  let base_ref = method_test_receiver(Arc::new(CalcitTypeAnnotation::Dynamic));
  let Calcit::Local(mut base_local) = base_ref else { unreachable!() };
  base_local.sym = Arc::from("base");
  let mut child_local = base_local.clone();
  child_local.sym = Arc::from("child_impl");

  let missing = type_inference::check_impl_attachment_coherence(
    &CalcitList::from(&[Calcit::Local(base_local.clone()), Calcit::Local(child_local.clone())][..]),
    &scope_types,
  );
  assert_eq!(missing.as_ref().map(|(code, _)| *code), Some("E_MISSING_TRAIT_IMPL"));

  let dup = type_inference::check_impl_attachment_coherence(
    &CalcitList::from(
      &[
        Calcit::Local(base_local),
        Calcit::Local(child_local.clone()),
        Calcit::Local(child_local),
      ][..],
    ),
    &scope_types,
  );
  assert_eq!(dup.as_ref().map(|(code, _)| *code), Some("E_DUPLICATE_TRAIT_IMPL"));
}

#[test]
fn wasm_static_trait_resolution_rejects_duplicate_nominal_implementations() {
  let _guard = lock_preprocess_test_state();
  let show = source_trait("app.shared", "Show", "render");
  let make_impl = |name: &str| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(show.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    })
  };
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  nominal.impls = vec![make_impl("FirstShow"), make_impl("SecondShow")];
  let receiver_type = CalcitTypeAnnotation::struct_type(Arc::new(nominal));

  let error = resolve_static_trait_callable(&Calcit::Trait(show), "render", &receiver_type, "tests.trait-origin")
    .expect_err("WASM must not choose between duplicate implementations");
  assert!(error.contains("multiple implementations of app.shared/Show"), "error: {error}");
}

#[test]
fn wasm_runtime_method_resolution_rejects_ambiguous_nominal_traits() {
  let _guard = lock_preprocess_test_state();
  let show = source_trait("app.shared", "Show", "render");
  let debug = source_trait("app.debug", "Debug", "render");
  let show_callable = Calcit::Proc(crate::calcit::CalcitProc::NativeStr);
  let debug_callable = Calcit::Proc(crate::calcit::CalcitProc::TypeOf);
  let show_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("ShowCard"),
    origin: Some(show.clone()),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![show_callable.clone()]),
    associated_types: Arc::new(vec![]),
  });
  let debug_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("DebugCard"),
    origin: Some(debug.clone()),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![debug_callable.clone()]),
    associated_types: Arc::new(vec![]),
  });
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  nominal.impls = vec![show_impl, debug_impl];
  let receiver_type = CalcitTypeAnnotation::struct_type(Arc::new(nominal));

  let error = resolve_runtime_method_callable(&receiver_type, true, "render", "tests.trait-origin")
    .expect_err("ambiguous nominal method resolution must fail rather than pick the first trait");
  assert!(error.contains("E_AMBIGUOUS_TRAIT_METHOD"), "unexpected error: {error}");

  let resolved_show = resolve_static_trait_callable(&Calcit::Trait(show), "render", &receiver_type, "tests.trait-origin")
    .expect("explicit trait call to app.shared/Show should still resolve unambiguously");
  assert_eq!(resolved_show, show_callable);

  let resolved_debug = resolve_static_trait_callable(&Calcit::Trait(debug), "render", &receiver_type, "tests.trait-origin")
    .expect("explicit trait call to app.debug/Debug should still resolve unambiguously");
  assert_eq!(resolved_debug, debug_callable);
}

#[test]
fn strict_nominal_dispatch_rejects_originless_legacy_method_bag() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  nominal.impls = vec![Arc::new(CalcitImpl {
    name: EdnTag::new("&core-struct-methods"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  })];
  let receiver_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(nominal)));
  let receiver = method_test_receiver(receiver_type.clone());
  let head = Calcit::Method(Arc::from("render"), calcit::MethodKind::Invoke(receiver_type));

  let error = validate_method_call(
    &head,
    &CalcitList::from(&[receiver][..]),
    &ScopeTypes::new(),
    "tests.trait-origin",
    &CallStackList::default(),
  )
  .expect_err("strict typed source must not dispatch through an originless method bag");
  assert_eq!(error.code(), Some("E_UNKNOWN_METHOD"));
  assert!(error.msg.contains("&core-struct-methods"), "error: {error}");
  assert!(error.msg.contains("deftrait"), "error: {error}");
}

#[test]
fn typed_builtin_method_precedence_stays_static_without_weakening_nominal_dispatch() {
  let list_type = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
  let builtin = Arc::new(CalcitImpl {
    name: EdnTag::new("&core-list-methods"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("count")]),
    values: Arc::new(vec![Calcit::Str(Arc::from("builtin-count"))]),
    associated_types: Arc::new(vec![]),
  });
  let count_trait = source_trait("calcit.core", "Countable", "count");
  let nominal = Arc::new(CalcitImpl {
    name: EdnTag::new("CoreCountImpl"),
    origin: Some(count_trait),
    fields: Arc::new(vec![EdnTag::new("count")]),
    values: Arc::new(vec![Calcit::Str(Arc::from("trait-count"))]),
    associated_types: Arc::new(vec![]),
  });
  let impls = vec![builtin, nominal];
  let ImplMethodResolution::Selected(selected) = resolve_impl_method(&list_type, &impls, "count") else {
    panic!("typed built-in method should resolve at compile time")
  };
  assert_eq!(selected.impl_value.name().ref_str(), "&core-list-methods");
  assert!(is_builtin_method_candidate(&list_type, &selected));

  let first = source_trait("app.a", "Show", "show");
  let second = source_trait("app.b", "Show", "show");
  let make_show = |name: &str, origin: Arc<CalcitTrait>| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(origin),
      fields: Arc::new(vec![EdnTag::new("show")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    })
  };
  let conflicting = vec![make_show("FirstShow", first), make_show("SecondShow", second)];
  assert!(matches!(
    resolve_impl_method(&list_type, &conflicting, "show"),
    ImplMethodResolution::Ambiguous(_)
  ));
}

#[test]
fn ambiguous_method_dispatch_and_invalid_trait_metadata_error_by_default() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(false);
  let left = source_trait("app.a", "Show", "render");
  let right = source_trait("app.b", "Show", "render");
  let make_impl = |name: &str, origin: Arc<CalcitTrait>| {
    Arc::new(CalcitImpl {
      name: EdnTag::new(name),
      origin: Some(origin),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    })
  };
  let mut nominal = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
  nominal.impls = vec![make_impl("LeftShow", left.clone()), make_impl("RightShow", right.clone())];
  let receiver_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(nominal)));
  let receiver = method_test_receiver(receiver_type.clone());
  let head = Calcit::Method(Arc::from("render"), calcit::MethodKind::Invoke(receiver_type.clone()));
  let args = CalcitList::from(&[receiver][..]);

  let err = validate_method_call(&head, &args, &ScopeTypes::new(), "tests.trait-origin", &CallStackList::default())
    .expect_err("ambiguous method dispatch must fail even when strict_types is false");
  assert_eq!(err.code(), Some("E_AMBIGUOUS_TRAIT_METHOD"));
  let impls = get_impls_from_type(receiver_type.as_ref()).expect("nominal impls");
  assert!(find_method_entry_for_type(receiver_type.as_ref(), &impls, "render").is_none());

  let warnings = RefCell::new(vec![]);
  warn_on_method_name_conflict(&head, &args, &ScopeTypes::new(), "tests.trait-origin", "demo", &warnings);
  assert_eq!(warnings.borrow().len(), 1, "warnings: {warnings:?}");
  assert_eq!(warnings.borrow()[0].code(), Some("E_AMBIGUOUS_TRAIT_METHOD"));
  assert!(is_blocking_advisory(&warnings.borrow()[0]));
  let message = warnings.borrow()[0].to_string();
  assert!(message.contains("app.a/Show"), "error: {message}");
  assert!(message.contains("app.b/Show"), "error: {message}");
  assert!(message.contains("&trait-call"), "error: {message}");

  let mut broken = CalcitTrait::new(
    EdnTag::new("Broken"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  )
  .with_definition_ref("tests.trait-origin", "Broken");
  broken.method_types = Arc::new(vec![]);
  let invalid_trait = Arc::new(broken);
  let trait_receiver_type = Arc::new(CalcitTypeAnnotation::trait_bound(invalid_trait));
  let trait_receiver = method_test_receiver(trait_receiver_type.clone());
  let trait_head = Calcit::Method(Arc::from("render"), calcit::MethodKind::Invoke(trait_receiver_type));
  let trait_args = CalcitList::from(&[trait_receiver][..]);
  let trait_err = validate_method_call(
    &trait_head,
    &trait_args,
    &ScopeTypes::new(),
    "tests.trait-origin",
    &CallStackList::default(),
  )
  .expect_err("invalid trait metadata must fail even when strict_types is false");
  assert_eq!(trait_err.code(), Some("E_INVALID_TRAIT_SCHEMA"));

  let invalid_warnings = RefCell::new(vec![]);
  warn_on_method_name_conflict(
    &trait_head,
    &trait_args,
    &ScopeTypes::new(),
    "tests.trait-origin",
    "demo",
    &invalid_warnings,
  );
  assert_eq!(invalid_warnings.borrow().len(), 1);
  assert_eq!(invalid_warnings.borrow()[0].code(), Some("E_INVALID_TRAIT_SCHEMA"));
  assert!(is_blocking_advisory(&invalid_warnings.borrow()[0]));

  let trait_set_type = Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(vec![left, right])));
  let mut scope_types = ScopeTypes::from([(Arc::from("x"), trait_set_type)]);
  let scope_defs = HashSet::from([Arc::from("x")]);
  let expr = cirru_parser::parse("x .render").expect("parse postfix call").remove(0);
  let call = code_to_calcit(&expr, "tests.trait-origin", "demo", vec![]).expect("code_to_calcit");
  let postfix_warnings = RefCell::new(vec![]);
  preprocess_expr(
    &call,
    &scope_defs,
    &mut scope_types,
    "tests.trait-origin",
    &postfix_warnings,
    &CallStackList::default(),
  )
  .expect("blocking diagnostic is recorded in check_warnings");
  assert!(
    postfix_warnings
      .borrow()
      .iter()
      .any(|warning| warning.code() == Some("E_AMBIGUOUS_TRAIT_METHOD") && is_blocking_advisory(warning)),
    "postfix trait-set .render must emit blocking E_AMBIGUOUS_TRAIT_METHOD even in non-strict mode: {postfix_warnings:?}"
  );
}

#[test]
fn rejects_retired_any_type_alias_in_special_forms_while_keeping_any_box_and_dynamic() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let _features = CurrentFnFeaturesGuard::js_ffi();

  for source in [
    "assert-type x :any",
    "assert-type x $ List :any",
    "unsafe-coerce x :any",
    "decode-map-as x :any",
  ] {
    let expr = cirru_parser::parse(source).expect("parse").remove(0);
    let code = code_to_calcit(&expr, "tests.retired-any", "demo", vec![]).expect("code_to_calcit");
    let scope_defs = HashSet::from([Arc::from("x")]);
    let mut scope_types = ScopeTypes::from([(Arc::from("x"), Arc::new(CalcitTypeAnnotation::Dynamic))]);
    let warnings = RefCell::new(vec![]);
    let err = preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.retired-any",
      &warnings,
      &CallStackList::default(),
    )
    .expect_err(&format!("{source} must reject retired :any"));
    assert_eq!(err.code(), Some("E_LEGACY_SYNTAX"), "{source}: {err}");
    assert!(
      !err.msg.contains("[E_LEGACY_SYNTAX] [E_LEGACY_SYNTAX]"),
      "{source} must not duplicate error code prefix: {err}"
    );
  }

  for source in ["deftype Foo :any", "deftype Foo (:generics T) (List :any)"] {
    let expr = cirru_parser::parse(source).expect("parse").remove(0);
    let code = code_to_calcit(&expr, "tests.retired-any", "Foo", vec![]).expect("code_to_calcit");
    let scope_types = ScopeTypes::new();
    let err = object_safety::reject_non_object_safe_dyn_traits_in_deftype(
      "tests.retired-any",
      "Foo",
      &code,
      &scope_types,
      &CallStackList::default(),
    )
    .expect_err(&format!("{source} must reject retired :any"));
    assert_eq!(err.code(), Some("E_LEGACY_SYNTAX"), "{source}: {err}");
  }

  for source in ["assert-type x Dynamic", "assert-type b Any"] {
    let expr = cirru_parser::parse(source).expect("parse").remove(0);
    let code = code_to_calcit(&expr, "tests.retired-any", "demo", vec![]).expect("code_to_calcit");
    let scope_defs = HashSet::from([Arc::from("x"), Arc::from("b")]);
    let mut scope_types = ScopeTypes::from([
      (Arc::from("x"), Arc::new(CalcitTypeAnnotation::Dynamic)),
      (Arc::from("b"), Arc::new(CalcitTypeAnnotation::Any)),
    ]);
    let warnings = RefCell::new(vec![]);
    preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.retired-any",
      &warnings,
      &CallStackList::default(),
    )
    .unwrap_or_else(|err| panic!("{source} must remain valid: {err}"));
  }
}

#[test]
fn function_features_scope_restores_parent_after_unwinding() {
  let _guard = lock_preprocess_test_state();
  let _parent = CurrentFnFeaturesGuard::js_ffi();
  let previous = session::with_session(|s| s.lexical.current_fn_features.borrow().clone());
  let panic = std::panic::catch_unwind(|| {
    let _scope = FunctionFeaturesScope {
      previous: session::with_session(|s| s.lexical.current_fn_features.replace(Some(Arc::new(HashSet::new())))),
    };
    assert!(session::with_session(|s| s
      .lexical
      .current_fn_features
      .borrow()
      .as_ref()
      .unwrap()
      .is_empty()));
    panic!("feature cleanup probe");
  });
  assert!(panic.is_err());
  session::with_session(|s| {
    assert!(Arc::ptr_eq(
      s.lexical.current_fn_features.borrow().as_ref().unwrap(),
      previous.as_ref().unwrap()
    ));
  });
}

#[test]
fn number_fits_narrows_numeric_refinement_for_core_converters() {
  let _lock = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  program::PROGRAM_CODE_DATA
    .write()
    .unwrap()
    .extend(program::extract_program_data(&core).expect("core source"));
  let sym: Arc<str> = Arc::from("value");
  let value = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym: sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.number-fits"),
      at_def: Arc::from("check"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let predicate = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNumberFits),
    value,
    Calcit::Tag(cirru_edn::EdnTag::new("uint32")),
  ]);
  let scope_types = ScopeTypes::from([(sym, Arc::new(CalcitTypeAnnotation::Number))]);
  let narrowing = extract_predicate_bindings(&predicate, &scope_types);
  assert!(matches!(
    narrowing.true_binding,
    Some((name, inferred))
      if name.as_ref() == "value"
        && matches!(inferred.as_ref(), CalcitTypeAnnotation::Numeric(calcit::CalcitNumericRefinement::UInt32))
  ));

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  with_assertion_proof(|| {
    for def in [
      "number->int8",
      "number->uint8",
      "number->int16",
      "number->uint16",
      "number->int32",
      "number->uint32",
      "number->int64",
      "number->uint64",
      "number->float32",
      "number->float64",
    ] {
      ensure_ns_def_compiled(calcit::CORE_NS, def, &warnings, &stack)
        .unwrap_or_else(|err| panic!("calcit.core/{def} should pass assertion proof: {err}"));
    }
    Ok::<(), String>(())
  })
  .expect("core numeric refinement converters pass assertion proof");
}

#[test]
fn assertion_audit_restores_policy_and_keeps_input_scope_on_failure() {
  let _guard = lock_preprocess_test_state();
  let expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf("Number")]);
  let code = code_to_calcit(&expr, "tests.assert", "audit", vec![]).expect("parse assertion");
  let scope_defs = HashSet::from([Arc::from("x")]);
  let mut scope_types = ScopeTypes::from([(Arc::from("x"), calcit::DYNAMIC_TYPE.clone())]);
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let error = with_assertion_proof(|| {
    with_assertion_proof(|| preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack))
      .expect_err("the outer audit remains enabled after nested scope cleanup")
  });
  assert_eq!(error.code(), Some("E_ASSERT_TYPE_UNPROVEN"));
  assert!(error.location.is_some());
  assert!(matches!(scope_types["x"].as_ref(), CalcitTypeAnnotation::Dynamic));
  assert!(!REQUIRE_ASSERTION_PROOF.with(Cell::get));
  let panic = std::panic::catch_unwind(|| with_assertion_proof(|| panic!("audit cleanup probe")));
  assert!(panic.is_err());
  assert!(!REQUIRE_ASSERTION_PROOF.with(Cell::get));
  preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack)
    .expect("ordinary compilation retains its existing policy");
}

#[test]
fn assertion_audit_restores_compiled_cache_on_success_error_and_unwind() {
  let _guard = lock_preprocess_test_state();
  let ns = "tests.audit-cache";
  let entry = |number| program::ProgramDefEntry {
    tags: Default::default(),
    code: Calcit::Number(number),
    schema: calcit::DYNAMIC_TYPE.clone(),
    doc: Arc::from(""),
    examples: vec![],
    ffi: None,
  };
  program::install_internal_source_namespace(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(Arc::from("warm"), entry(3.0)), (Arc::from("temporary"), entry(5.0))]),
    },
  )
  .expect("install isolated cache fixture");
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  ensure_ns_def_compiled(ns, "warm", &warnings, &stack).expect("populate ordinary cache");
  let ordinary = program::clone_existing_compiled_program();
  for outcome in 0..3 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      with_assertion_proof(|| {
        let mut changed = program::lookup_compiled_def(ns, "warm").unwrap();
        changed.preprocessed_code = Calcit::Number(9.0);
        program::write_compiled_def(ns, "warm", changed);
        ensure_ns_def_compiled(ns, "temporary", &warnings, &stack).expect("populate audit-only cache");
        assert!(program::lookup_compiled_def(ns, "temporary").is_some());
        match outcome {
          0 => Ok(()),
          1 => Err("audit error"),
          _ => panic!("audit cache cleanup probe"),
        }
      })
    }));
    assert_eq!(result.is_err(), outcome == 2);
    assert_eq!(program::clone_existing_compiled_program(), ordinary, "audit outcome {outcome}");
    assert!(!REQUIRE_ASSERTION_PROOF.with(Cell::get));
  }
}

#[test]
fn assertion_audit_isolates_slot_declarations_and_preserves_bindings() {
  let _guard = lock_preprocess_test_state();
  calcit::clear_type_slots();
  let ns = "tests.audit-slots";
  let entry = |def| program::ProgramDefEntry {
    tags: Default::default(),
    code: code_to_calcit(
      &Cirru::List(vec![Cirru::leaf("deftype-slot"), Cirru::leaf(":dispatch-op")]),
      ns,
      def,
      vec![],
    )
    .unwrap(),
    schema: calcit::DYNAMIC_TYPE.clone(),
    doc: Arc::from(""),
    examples: vec![],
    ffi: None,
  };
  program::install_internal_source_namespace(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(Arc::from("slot"), entry("slot")), (Arc::from("duplicate"), entry("duplicate"))]),
    },
  )
  .unwrap();
  calcit::configure_entry_type_slots(&HashMap::from([("dispatch-op".to_owned(), "app.schema/Op".to_owned())])).unwrap();
  let binding = calcit::resolve_type_slot("dispatch-op").unwrap();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  ensure_ns_def_compiled(ns, "slot", &warnings, &stack).expect("ordinary declaration");
  for outcome in 0..3 {
    let temporary: Arc<str> = Arc::from(format!("audit-only-{outcome}"));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      with_assertion_proof(|| {
        ensure_ns_def_compiled(ns, "slot", &warnings, &stack).expect("replay ordinary declaration");
        with_assertion_proof(|| ensure_ns_def_compiled(ns, "slot", &warnings, &stack)).expect("nested audit shares declarations");
        assert_eq!(calcit::resolve_type_slot("dispatch-op").unwrap(), binding);
        let duplicate = ensure_ns_def_compiled(ns, "duplicate", &warnings, &stack).expect_err("distinct duplicate must fail");
        assert!(duplicate.headline().contains("type slot already declared: dispatch-op"));
        calcit::register_type_slot(temporary.clone()).unwrap();
        match outcome {
          0 => Ok(()),
          1 => Err("audit error"),
          _ => panic!("slot audit cleanup probe"),
        }
      })
    }));
    assert_eq!(result.is_err(), outcome == 2);
    assert!(
      calcit::register_type_slot(Arc::from("dispatch-op")).is_err(),
      "restore original declaration"
    );
    calcit::register_type_slot(temporary.clone()).expect("audit declaration must not leak");
    // A fresh outer checkpoint must discard this ordinary declaration too.
    with_assertion_proof(|| calcit::register_type_slot(temporary.clone())).unwrap();
  }
  assert_eq!(calcit::resolve_type_slot("dispatch-op").unwrap(), binding);
  calcit::clear_type_slots();
}

#[test]
fn passes_assert_type_through_preprocess() {
  let expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf(":fn")]);
  let code = code_to_calcit(&expr, "tests.assert", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("x"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");

  assert!(matches!(resolved, Calcit::Local(_)), "local assert-type should return typed local");

  // Check that type info is stored in scope_types
  assert!(scope_types.contains_key("x"), "type should be registered in scope");
  if let Some(type_val) = scope_types.get("x") {
    assert!(matches!(type_val.as_ref(), CalcitTypeAnnotation::DynFn), "type should be fn");
  }
}

#[test]
fn assert_type_resolves_local_struct_definitions() {
  let expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf("LocalPerson")]);
  let code = code_to_calcit(&expr, "tests.assert", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("x"));
  scope_defs.insert(Arc::from("LocalPerson"));
  let struct_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Person"), vec![EdnTag::from("name")]));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("LocalPerson"),
    Arc::new(CalcitTypeAnnotation::StructDef(struct_def.clone())),
  );
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");

  assert!(
    matches!(resolve_type_value(&resolved, &scope_types).as_deref(), Some(CalcitTypeAnnotation::Struct(def, args)) if def == &struct_def && args.is_empty()),
    "a local StructDef in type position should become its instance type, got {resolved}"
  );
}

#[test]
fn inspect_type_locations_use_at_paths_without_brackets() {
  assert_eq!(format_inspect_type_coord(&[3, 5, 1]), "@3.5.1");
}

#[test]
fn broad_assert_type_does_not_erase_inferred_element_type() {
  let expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("xs"), Cirru::leaf(":list")]);
  let code = code_to_calcit(&expr, "tests.assert", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("xs"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("xs"),
    Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
  );
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");

  assert!(matches!(
    resolve_type_value(&resolved, &scope_types).as_deref(),
    Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn unsafe_coerce_preserves_boundary_node_and_declared_expression_type() {
  let _state = lock_preprocess_test_state();
  let expr = Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("x"), Cirru::leaf(":number")]);
  let code = code_to_calcit(&expr, "tests.unsafe-coerce", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("x"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.unsafe-coerce", &warnings, &stack).expect("preprocess coercion");

  let Calcit::List(nodes) = &resolved else {
    panic!("unsafe-coerce should remain visible in the preprocessed tree");
  };
  assert!(matches!(nodes.first(), Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _))));
  assert!(matches!(
    infer_type_from_expr(&resolved, &scope_types).map(|t| t.as_ref().clone()),
    Some(CalcitTypeAnnotation::Number)
  ));
  assert!(
    !scope_types.contains_key("x"),
    "coercing one expression must not retype every later use of the local"
  );
  assert!(warnings.borrow().is_empty());
}

#[test]
fn strict_types_require_a_lexical_js_ffi_feature_for_unsafe_coerce() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let expr = Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("host"), Cirru::leaf("'String")]);
  let code = code_to_calcit(&expr, "js-ffi.raw.ids", "make-id", vec![]).expect("parse unsafe host assertion");
  let scope_defs = HashSet::from([Arc::from("host")]);
  let warnings = RefCell::new(vec![]);

  let error = preprocess_expr(
    &code,
    &scope_defs,
    &mut ScopeTypes::new(),
    "js-ffi.raw.ids",
    &warnings,
    &CallStackList::default(),
  )
  .expect_err("adapter-like namespace naming must not grant an unsafe-coerce exemption");
  assert_eq!(error.code.as_deref(), Some("E_UNSCOPED_UNSAFE_COERCE"));
  assert!(error.msg.contains("`:js-ffi` or `:erased-cache` boundary"));
  assert!(error.msg.contains("structured `Fn` schema"));
  assert!(error.msg.contains("`calcit edit ffi` only changes CodeEntry export metadata"));
  assert!(error.msg.contains("--add-feature js-ffi"));

  let _features = CurrentFnFeaturesGuard::js_ffi();
  let resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut ScopeTypes::new(),
    "js-ffi.raw.ids",
    &warnings,
    &CallStackList::default(),
  )
  .expect("the same assertion is allowed inside the lexically marked adapter");
  assert!(matches!(
    resolved,
    Calcit::List(nodes) if matches!(nodes.first(), Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _)))
  ));
}

#[test]
fn strict_types_allow_unsafe_coerce_inside_a_lexical_erased_cache_feature() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let expr = Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("cached"), Cirru::leaf("'String")]);
  let code = code_to_calcit(&expr, "app.memo", "restore", vec![]).expect("parse erased cache restore");
  let scope_defs = HashSet::from([Arc::from("cached")]);
  let warnings = RefCell::new(vec![]);

  let error = preprocess_expr(
    &code,
    &scope_defs,
    &mut ScopeTypes::new(),
    "app.memo",
    &warnings,
    &CallStackList::default(),
  )
  .expect_err("an unmarked cache restore stays rejected");
  assert_eq!(error.code.as_deref(), Some("E_UNSCOPED_UNSAFE_COERCE"));
  assert!(error.msg.contains("--add-feature erased-cache"));

  let _features = CurrentFnFeaturesGuard::with("erased-cache");
  assert!(
    !current_function_has_js_ffi_feature(),
    "erased-cache must not grant JS FFI capabilities"
  );
  let resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut ScopeTypes::new(),
    "app.memo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("the restore is allowed inside the lexically marked adapter");
  assert!(matches!(
    resolved,
    Calcit::List(nodes) if matches!(nodes.first(), Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _)))
  ));
}

#[test]
fn strict_edn_decode_rejects_dynamic_during_preprocess() {
  let expr = Cirru::List(vec![
    Cirru::leaf("parse-cirru-edn-as"),
    Cirru::leaf("|do 1"),
    Cirru::leaf(":dynamic"),
  ]);
  let code = code_to_calcit(&expr, "tests.edn", "main", vec![]).expect("parse strict decoder");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let error = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.edn", &warnings, &stack)
    .expect_err("Dynamic decoder must be rejected before runtime");
  assert!(error.msg.contains("Dynamic is forbidden"), "unexpected error: {error:?}");
}

#[test]
fn safe_strict_edn_decode_rejects_known_non_string_input() {
  let expr = Cirru::List(vec![
    Cirru::leaf("try-parse-cirru-edn-as"),
    Cirru::leaf("1"),
    Cirru::leaf(":number"),
  ]);
  let code = code_to_calcit(&expr, "tests.edn", "main", vec![]).expect("parse safe strict decoder");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let error = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.edn", &warnings, &stack)
    .expect_err("known non-String input must be rejected before runtime");
  assert!(
    error.msg.contains("expected String input, got :number"),
    "unexpected error: {error:?}"
  );
  assert_eq!(error.code(), Some("E_CODEC_DERIVE"));
}

#[test]
fn strict_edn_decode_retains_compiled_data_shape() {
  let expr = Cirru::List(vec![Cirru::leaf("parse-cirru-edn-as"), Cirru::leaf("|1"), Cirru::leaf(":number")]);
  let code = code_to_calcit(&expr, "tests.edn", "main", vec![]).expect("parse strict decoder");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.edn", &warnings, &stack).expect("preprocess strict decoder");
  let Calcit::List(nodes) = resolved else {
    panic!("strict decoder should remain a syntax node");
  };
  assert_eq!(nodes.len(), 4);
  assert!(
    nodes
      .get(3)
      .and_then(crate::calcit::data_shape::DataShapeGraph::from_calcit_handle)
      .is_some(),
    "preprocessing should retain the compiled graph"
  );
}

#[test]
fn warns_on_dynamic_postfix_method_when_enabled() {
  let _lock = lock_preprocess_test_state();
  let expr = Cirru::List(vec![Cirru::leaf("receiver"), Cirru::leaf(".show")]);
  let code = code_to_calcit(&expr, "tests.dynamic-postfix", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("receiver"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.dynamic-postfix", &warnings, &stack)
    .expect("dynamic postfix call should continue preprocessing");

  let warnings = warnings.borrow();
  let matched = warnings
    .iter()
    .filter(|warning| warning.code() == Some("P_DYNAMIC_METHOD_DISPATCH"))
    .collect::<Vec<_>>();
  assert_eq!(matched.len(), 1, "expected one dynamic postfix warning, got: {warnings:?}");
  assert!(matched[0].message().contains("missing static receiver schema"));
  assert!(matched[0].message().contains("add a structured receiver schema"));
}

#[test]
fn classifies_dynamic_dispatch_receiver_sources() {
  let _slots = TypeSlotsGuard::cleared();
  let dynamic = calcit::DYNAMIC_TYPE.clone();
  assert_eq!(
    classify_dynamic_dispatch_receiver(None, false),
    Some(DynamicDispatchReceiverCause::MissingSchema)
  );
  assert_eq!(
    classify_dynamic_dispatch_receiver(Some(dynamic.as_ref()), false),
    Some(DynamicDispatchReceiverCause::DynamicSchema)
  );
  assert_eq!(
    classify_dynamic_dispatch_receiver(Some(dynamic.as_ref()), true),
    Some(DynamicDispatchReceiverCause::ExplicitJsFfiBoundary)
  );
  assert_eq!(
    classify_dynamic_dispatch_receiver(Some(&CalcitTypeAnnotation::DynFn), false),
    Some(DynamicDispatchReceiverCause::DynamicCallable)
  );
  assert_eq!(
    classify_dynamic_dispatch_receiver(Some(&CalcitTypeAnnotation::TypeVar(Arc::from("T"))), false),
    Some(DynamicDispatchReceiverCause::UnboundGeneric(Arc::from("T")))
  );
  assert_eq!(
    classify_dynamic_dispatch_receiver(Some(&CalcitTypeAnnotation::TypeSlot(Arc::from("receiver"))), false),
    Some(DynamicDispatchReceiverCause::UnboundTypeSlot(Arc::from("receiver")))
  );
  assert_eq!(classify_dynamic_dispatch_receiver(Some(&CalcitTypeAnnotation::Number), false), None);
}

#[test]
fn strict_types_reject_general_dynamic_dispatch_in_both_call_forms() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);

  for (expr, expected_code) in [
    (
      Cirru::List(vec![Cirru::leaf("receiver"), Cirru::leaf(".custom")]),
      "E_DYNAMIC_METHOD_DISPATCH",
    ),
    (
      Cirru::List(vec![Cirru::leaf(".custom"), Cirru::leaf("receiver")]),
      "E_DYNAMIC_METHOD_DISPATCH",
    ),
  ] {
    let code = code_to_calcit(&expr, "tests.dynamic-general-strict", "main", vec![]).expect("parse dynamic method call");
    let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
    scope_defs.insert(Arc::from("receiver"));
    let mut scope_types = ScopeTypes::from([(Arc::from("receiver"), calcit::DYNAMIC_TYPE.clone())]);
    let warnings = RefCell::new(vec![]);

    let error = preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.dynamic-general-strict",
      &warnings,
      &CallStackList::default(),
    )
    .expect_err("strict mode should reject a method call that still needs runtime receiver dispatch");
    assert_eq!(error.code.as_deref(), Some(expected_code));
    assert!(error.msg.contains("`.custom`"), "method should be named: {error:?}");
    assert!(
      error.msg.contains("resolves to Dynamic"),
      "receiver source should be classified: {error:?}"
    );
    assert!(
      error.msg.contains("narrow or validate"),
      "migration should be actionable: {error:?}"
    );
  }
}

#[test]
fn nominal_container_methods_warn_on_dynamic_receivers_without_opt_in() {
  let _lock = lock_preprocess_test_state();
  let expr = Cirru::List(vec![Cirru::leaf("receiver"), Cirru::leaf(".unwrap-or"), Cirru::leaf("0")]);
  let code = code_to_calcit(&expr, "tests.dynamic-option", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("receiver"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.dynamic-option", &warnings, &stack)
    .expect("dynamic Option method should preprocess far enough to report a warning");

  let warnings = warnings.borrow();
  let matched = warnings
    .iter()
    .filter(|warning| warning.code() == Some("E_DYNAMIC_METHOD_DISPATCH"))
    .collect::<Vec<_>>();
  assert_eq!(matched.len(), 1, "expected one Dynamic nominal-method warning, got: {warnings:?}");
  assert!(matched[0].message().contains("statically known Option or Result receiver"));
  assert!(matched[0].message().contains("`option:*` or `result:*`"));
  assert!(
    warnings.iter().all(|warning| warning.code() != Some("P_DYNAMIC_METHOD_DISPATCH")),
    "the unconditional diagnostic should not be duplicated by the opt-in policy warning"
  );
}

#[test]
fn strict_types_reject_dynamic_nominal_method_dispatch_in_both_call_forms() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);

  for (expr, expected_code) in [
    (
      Cirru::List(vec![Cirru::leaf("receiver"), Cirru::leaf(".unwrap-or"), Cirru::leaf("0")]),
      "E_DYNAMIC_METHOD_DISPATCH",
    ),
    (
      Cirru::List(vec![Cirru::leaf(".unwrap-or"), Cirru::leaf("receiver"), Cirru::leaf("0")]),
      "E_DYNAMIC_METHOD_DISPATCH",
    ),
  ] {
    let code = code_to_calcit(&expr, "tests.dynamic-option-strict", "main", vec![]).expect("parse dynamic nominal call");
    let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
    scope_defs.insert(Arc::from("receiver"));
    let mut scope_types: ScopeTypes = ScopeTypes::new();
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();

    let error = preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.dynamic-option-strict",
      &warnings,
      &stack,
    )
    .expect_err("strict mode should reject nominal method dispatch on a Dynamic receiver");
    assert_eq!(error.code.as_deref(), Some(expected_code));
    assert!(error.msg.contains("`.unwrap-or`"), "method should be named: {error:?}");
    assert!(
      error.msg.contains("statically known Option or Result schema"),
      "receiver migration should be actionable: {error:?}"
    );
    assert!(
      error.msg.contains("`option:*` or `result:*`"),
      "explicit-boundary alternative should be named: {error:?}"
    );
  }
}

#[test]
fn native_js_members_do_not_trigger_dynamic_nominal_method_warning() {
  let _lock = lock_preprocess_test_state();

  for method in [".-unwrap-or", ".!unwrap-or"] {
    let expr = Cirru::List(vec![Cirru::leaf("receiver"), Cirru::leaf(method), Cirru::leaf("0")]);
    let code = code_to_calcit(&expr, "tests.dynamic-js-member", "main", vec![]).expect("parse cirru");
    let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
    scope_defs.insert(Arc::from("receiver"));
    let mut scope_types: ScopeTypes = ScopeTypes::new();
    let warnings = RefCell::new(vec![]);

    preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.dynamic-js-member",
      &warnings,
      &CallStackList::default(),
    )
    .expect("native JavaScript member token should remain outside nominal method diagnostics");

    assert!(
      warnings
        .borrow()
        .iter()
        .all(|warning| warning.code() != Some("E_DYNAMIC_METHOD_DISPATCH")),
      "{method} must not be treated as an Option/Result method"
    );
  }
}

#[test]
fn parses_js_nullish_type_annotation_without_treating_it_as_optional() {
  let expr = Cirru::List(vec![
    Cirru::leaf("assert-type"),
    Cirru::leaf("x"),
    Cirru::List(vec![Cirru::leaf("::"), Cirru::leaf(":js-nullish"), Cirru::leaf(":js-object")]),
  ]);
  let code = code_to_calcit(&expr, "tests.assert", "main", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("x"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");

  assert!(matches!(
    scope_types.get("x").map(AsRef::as_ref),
    Some(CalcitTypeAnnotation::Nullable(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::JsObject)
  ));
}

#[test]
fn propagates_type_info_across_scope() {
  let expr = Cirru::List(vec![
    Cirru::leaf("&let"),
    Cirru::List(vec![Cirru::leaf("x"), Cirru::leaf("1")]),
    Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf(":number")]),
    Cirru::leaf("x"),
  ]);
  let code = code_to_calcit(&expr, "tests.assert", "demo", vec![]).expect("parse cirru");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");
  let nodes = match resolved {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list, got {other}"),
  };

  let assert_typed_result = nodes.get(2);
  // local assert-type should become typed local while local type info is injected
  assert!(
    matches!(assert_typed_result, Some(Calcit::Local(_))),
    "local assert-type should be preprocessed into typed local"
  );

  // Check that type info persists in the trailing reference
  if let Some(Calcit::Local(local)) = nodes.get(3) {
    assert!(
      !matches!(*local.type_info, CalcitTypeAnnotation::Dynamic),
      "type info should persist for later usages"
    );
    // Verify the type value
    assert!(
      matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Number),
      "type should remain number"
    );
  } else {
    panic!("expected trailing local expression");
  }
}

#[test]
fn passes_assert_type_expression_without_local_binding() {
  let expr = Cirru::List(vec![
    Cirru::leaf("assert-type"),
    Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("1"), Cirru::leaf("2")]),
    Cirru::leaf(":number"),
  ]);
  let code = code_to_calcit(&expr, "tests.assert", "expr", vec![]).expect("parse cirru");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-type");

  let nodes = match resolved {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("assert-type should remain syntax form, got {other}"),
  };
  assert!(
    matches!(nodes.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _))),
    "assert-type head should remain syntax"
  );
  assert!(scope_types.is_empty(), "expression assert-type should not mutate local scope types");
}

#[test]
fn assert_type_direct_def_resolution_rejects_visible_values() {
  let _guard = lock_preprocess_test_state();

  program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
    Arc::from("tests.assert"),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("answer"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::Number(42.0),
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );

  let assert_value_expr = Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("x"), Cirru::leaf("answer")]);
  let value_code = code_to_calcit(&assert_value_expr, "tests.assert", "demo", vec![]).expect("parse assert-type value");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("x"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let resolved = preprocess_expr(&value_code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack)
    .expect("preprocess visible value assert-type");
  let asserted_type = resolve_type_value(&resolved, &scope_types);
  assert!(
    matches!(resolved, Calcit::Local(local) if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Number)),
    "a visible value name must not be treated as a resolved nominal type, got {asserted_type:?}"
  );
}

#[test]
fn passes_assert_traits_expression_without_local_binding() {
  let _guard = lock_preprocess_test_state();
  let expr = Cirru::List(vec![
    Cirru::leaf("assert-traits"),
    Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("1"), Cirru::leaf("2")]),
    Cirru::leaf("Show"),
  ]);
  let code = code_to_calcit(&expr, "tests.assert", "expr", vec![]).expect("parse cirru");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.assert", &warnings, &stack).expect("preprocess assert-traits");

  match resolved {
    Calcit::List(xs) => {
      assert!(
        matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeAssertTraits))),
        "assert-traits expression should compile to runtime assert proc"
      );
    }
    other => panic!("assert-traits expression should be preserved for runtime check, got {other}"),
  }

  assert!(
    scope_types.is_empty(),
    "expression assert-traits should not mutate local scope types"
  );
}

#[test]
fn local_assert_type_widening_keeps_scope_narrow_and_widens_value_position() {
  let _guard = lock_preprocess_test_state();
  // Statement position: `(assert-type x (List Dynamic))` on `x: List Number` keeps `x` narrow in scope.
  let stmt_expr = Cirru::List(vec![
    Cirru::leaf("&let"),
    Cirru::List(vec![Cirru::leaf("x"), Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf("1")])]),
    Cirru::List(vec![
      Cirru::leaf("assert-type"),
      Cirru::leaf("x"),
      Cirru::List(vec![Cirru::leaf("List"), Cirru::leaf("Dynamic")]),
    ]),
    Cirru::leaf("x"),
  ]);
  let stmt_code = code_to_calcit(&stmt_expr, "tests.assert", "stmt", vec![]).expect("parse stmt");
  let mut stmt_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let stmt_resolved =
    preprocess_expr(&stmt_code, &HashSet::new(), &mut stmt_types, "tests.assert", &warnings, &stack).expect("stmt preprocess");
  let trailing_type = match stmt_resolved {
    Calcit::List(nodes) => resolve_type_value(&nodes[3], &stmt_types).expect("trailing local type"),
    other => panic!("expected let list, got {other}"),
  };
  assert_eq!(
    trailing_type.as_ref(),
    &CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)),
    "statement-position assert-type must not degrade subsequent local uses in scope"
  );

  // Value position: `(let ((acc (assert-type xs (List Dynamic)))) acc)` widens the new binding.
  let bind_expr = Cirru::List(vec![
    Cirru::leaf("&let"),
    Cirru::List(vec![Cirru::leaf("xs"), Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf("1")])]),
    Cirru::List(vec![
      Cirru::leaf("&let"),
      Cirru::List(vec![
        Cirru::leaf("acc"),
        Cirru::List(vec![
          Cirru::leaf("assert-type"),
          Cirru::leaf("xs"),
          Cirru::List(vec![Cirru::leaf("List"), Cirru::leaf("Dynamic")]),
        ]),
      ]),
      Cirru::leaf("acc"),
    ]),
  ]);
  let bind_code = code_to_calcit(&bind_expr, "tests.assert", "bind", vec![]).expect("parse bind");
  let mut bind_types: ScopeTypes = ScopeTypes::new();
  let bind_resolved =
    preprocess_expr(&bind_code, &HashSet::new(), &mut bind_types, "tests.assert", &warnings, &stack).expect("bind preprocess");
  let acc_type = match bind_resolved {
    Calcit::List(outer) => match &outer[2] {
      Calcit::List(inner) => resolve_type_value(&inner[2], &bind_types).expect("acc local type"),
      other => panic!("expected inner let, got {other}"),
    },
    other => panic!("expected outer let, got {other}"),
  };
  assert_eq!(
    acc_type.as_ref(),
    &CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone()),
    "value-position widening assert-type must initialize the bound local with the asserted wider type"
  );
}

#[test]
fn lookup_trait_for_preprocess_reads_source_backed_trait_without_runtime_value() {
  let _guard = lock_preprocess_test_state();

  let trait_code = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("deftrait"),
      Cirru::leaf("MySourceTrait"),
      Cirru::List(vec![Cirru::leaf(".show"), Cirru::leaf(":fn")]),
    ]),
    "tests.source-trait",
    "MySourceTrait",
    vec![],
  )
  .expect("parse trait def");

  let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
  program_code.insert(
    Arc::from("tests.source-trait"),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("MySourceTrait"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: trait_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  drop(program_code);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let trait_def = lookup_trait_ns_def_for_preprocess("tests.source-trait", "MySourceTrait", &warnings, &stack)
    .expect("lookup trait")
    .expect("trait should resolve from source-backed compiled data");

  assert_eq!(trait_def.name.ref_str(), "MySourceTrait");
  assert_eq!(trait_def.definition_ref.as_deref(), Some("tests.source-trait/MySourceTrait"));
  assert!(trait_def.has_method("show"));
}

fn seed_external_field_trait(writable: bool) -> Arc<CalcitTrait> {
  let ns = "tests.external-field";
  let def = "HostElement";
  let trait_code = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("deftrait"),
      Cirru::leaf(def),
      Cirru::List(vec![Cirru::leaf(":value"), Cirru::leaf("'String")]),
      Cirru::List(vec![Cirru::leaf(".focus"), Cirru::leaf(":fn")]),
    ]),
    ns,
    def,
    vec![],
  )
  .expect("parse external trait");
  let trait_def = resolve_trait_def_from_source_code(&trait_code, "tests.trait")
    .expect("resolve external trait")
    .with_definition_ref(ns, def);
  program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from(def),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: trait_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: Some(cirru_edn::Edn::map_from_iter(
            [
              (cirru_edn::Edn::tag("backend"), cirru_edn::Edn::tag("js")),
              (cirru_edn::Edn::tag("kind"), cirru_edn::Edn::tag("external-object")),
              (
                cirru_edn::Edn::tag("names"),
                cirru_edn::Edn::map_from_iter([
                  (cirru_edn::Edn::tag("value"), cirru_edn::Edn::str("valueText")),
                  (cirru_edn::Edn::tag("focus"), cirru_edn::Edn::str("focusNow")),
                ]),
              ),
            ]
            .into_iter()
            .chain(writable.then(|| {
              (
                cirru_edn::Edn::tag("writable"),
                cirru_edn::Edn::Set(cirru_edn::EdnSetView(HashSet::from([cirru_edn::Edn::tag("value")]))),
              )
            })),
          )),
        },
      )]),
    },
  );
  Arc::new(trait_def)
}

#[test]
fn external_field_predicate_checks_the_declaring_trait() {
  let _guard = lock_preprocess_test_state();
  let external = seed_external_field_trait(true);
  let local = source_trait("tests.local-field", "LocalField", "local");
  let trait_set = CalcitTypeAnnotation::TraitSet(Arc::new(vec![external, local]));

  assert!(!is_external_trait_field(&trait_set, "local"));
  assert!(is_external_trait_field(&trait_set, "value"));
}

#[test]
fn qualified_expression_type_ref_resolves_source_backed_external_trait() {
  let _guard = lock_preprocess_test_state();
  seed_external_field_trait(true);
  let type_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.external-field")),
    external_field_test_symbol("tests.external-field/HostElement"),
  ]);
  let expression = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::UnsafeCoerce, Arc::from("tests.external-field")),
    Calcit::Nil,
    type_form,
  ]);
  let resolved = infer_type_from_expr(&expression, &ScopeTypes::new()).expect("unsafe-coerce should retain its declared trait type");

  let Some(trait_def) = resolved.single_trait() else {
    panic!("qualified external trait should resolve from source, got {resolved:?}");
  };
  assert_eq!(trait_def.definition_ref.as_deref(), Some("tests.external-field/HostElement"));
  assert!(trait_is_external_object(trait_def.as_ref()));
}

#[test]
fn inline_unsafe_coerce_external_members_keep_trait_lowering() {
  let _guard = lock_preprocess_test_state();
  seed_external_field_trait(true);
  let host = external_field_test_symbol("host");
  let type_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.external-field")),
    external_field_test_symbol("tests.external-field/HostElement"),
  ]);
  let coerced = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::UnsafeCoerce, Arc::from("tests.external-field")),
    host,
    type_form,
  ]);
  let scope_defs = HashSet::from([Arc::from("host")]);
  let mut scope_types = ScopeTypes::from([(Arc::from("host"), Arc::new(CalcitTypeAnnotation::JsObject))]);
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let method_call = Calcit::from(vec![
    Calcit::Method(Arc::from("focus"), calcit::MethodKind::Invoke(calcit::DYNAMIC_TYPE.clone())),
    coerced.clone(),
  ]);
  let lowered_method = preprocess_expr(
    &method_call,
    &scope_defs,
    &mut scope_types,
    "tests.external-field",
    &warnings,
    &stack,
  )
  .expect("typed inline coercion method should preprocess");
  assert!(matches!(
    lowered_method,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Method(name, calcit::MethodKind::ExternalInvoke(_))) if name.as_ref() == "focus")
  ));

  let field_read = Calcit::from(vec![Calcit::Method(Arc::from("value"), calcit::MethodKind::Access), coerced]);
  let lowered_field = preprocess_expr(
    &field_read,
    &scope_defs,
    &mut scope_types,
    "tests.external-field",
    &warnings,
    &stack,
  )
  .expect("typed inline coercion field should preprocess");
  assert!(matches!(
    lowered_field,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Method(name, calcit::MethodKind::ExternalAccess(_))) if name.as_ref() == "value")
  ));
}

#[test]
fn unresolved_expression_type_ref_is_not_invented_as_a_trait() {
  let _guard = lock_preprocess_test_state();
  let unresolved = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.external-field/MissingType"),
    Arc::new(vec![]),
  ));
  let resolved = resolve_program_trait_refs_for_body(unresolved.clone());
  assert_eq!(resolved, unresolved);
}

struct JsFfiFeaturePolicyGuard;

impl JsFfiFeaturePolicyGuard {
  fn with(policy: crate::snapshot::FeaturePolicy) -> Self {
    program::configure_entry_feature_policy(&HashMap::from([("js-ffi".to_owned(), policy)]));
    Self
  }

  fn require() -> Self {
    Self::with(crate::snapshot::FeaturePolicy::Error)
  }

  fn warn() -> Self {
    Self::with(crate::snapshot::FeaturePolicy::Warn)
  }
}

impl Drop for JsFfiFeaturePolicyGuard {
  fn drop(&mut self) {
    program::configure_entry_feature_policy(&HashMap::new());
  }
}

fn external_field_test_symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.external-field"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  }
}

fn external_field_test_receiver(trait_def: Arc<CalcitTrait>) -> Calcit {
  let sym: Arc<str> = Arc::from("element");
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.external-field"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::trait_bound(trait_def)),
  })
}

#[test]
fn js_get_infers_external_trait_field_payload() {
  let _guard = lock_preprocess_test_state();
  let receiver = external_field_test_receiver(seed_external_field_trait(true));
  let expression = Calcit::from(vec![
    external_field_test_symbol("js-get"),
    receiver,
    Calcit::Tag(EdnTag::new("value")),
  ]);

  assert!(matches!(
    infer_static_type_from_expr(&expression).as_deref(),
    Some(CalcitTypeAnnotation::Nullable(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::String)
  ));

  let receiver = external_field_test_receiver(seed_external_field_trait(true));
  let rewritten = rewrite_typed_js_field_operation(
    &external_field_test_symbol("js-get"),
    &CalcitList::from(&[receiver, Calcit::Tag(EdnTag::new("value"))]),
    &ScopeTypes::new(),
  )
  .expect("typed js-get should rewrite");
  assert!(matches!(
    rewritten,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Method(name, calcit::MethodKind::ExternalGet(_))) if name.as_ref() == "value")
  ));
}

#[test]
fn typed_js_field_rewrite_obeys_js_ffi_capability_policy() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();
  let receiver = external_field_test_receiver(seed_external_field_trait(true));
  let rewritten = rewrite_typed_js_field_operation(
    &external_field_test_symbol("js-get"),
    &CalcitList::from(&[receiver, Calcit::Tag(EdnTag::new("value"))]),
    &ScopeTypes::new(),
  )
  .expect("typed js-get should rewrite");
  let rewritten_head = match &rewritten {
    Calcit::List(items) => items.first().expect("typed JS field rewrite must have a head"),
    _ => &rewritten,
  };
  let error = require_js_ffi_feature_for_operation(
    rewritten_head,
    "tests.external-field",
    "unmarked",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("rewritten typed js-get must require the js-ffi feature");

  assert_eq!(error.code(), Some("E_JS_FFI_FEATURE_REQUIRED"));
  assert!(error.to_string().contains("calcit docs read js-interop.md --full"));
}

#[test]
fn unlowered_js_field_operations_still_require_js_ffi_capability() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();

  for (operation, key) in [
    ("js-get", Calcit::Tag(EdnTag::new("missing"))),
    ("aget", untyped_js_ffi_test_receiver()),
  ] {
    let expression = Calcit::from(vec![external_field_test_symbol(operation), untyped_js_ffi_test_receiver(), key]);
    let scope_defs = HashSet::new();
    let mut scope_types = ScopeTypes::new();
    let warnings = RefCell::new(vec![]);
    let error = preprocess_expr(
      &expression,
      &scope_defs,
      &mut scope_types,
      "tests.untyped-ffi",
      &warnings,
      &CallStackList::default(),
    )
    .expect_err("raw JS field operations must be gated even when typed lowering is unavailable");
    assert_eq!(error.code(), Some("E_JS_FFI_FEATURE_REQUIRED"), "operation: {operation}");
  }
}

#[test]
fn js_set_checks_external_trait_static_fields() {
  let _guard = lock_preprocess_test_state();
  let receiver = external_field_test_receiver(seed_external_field_trait(true));
  let head = external_field_test_symbol("js-set");

  let valid_warnings = RefCell::new(vec![]);
  check_typed_js_field_operation(
    &head,
    &CalcitList::from(&[receiver.clone(), Calcit::Tag(EdnTag::new("value")), Calcit::Str(Arc::from("ok"))]),
    &ScopeTypes::new(),
    "tests.external-field",
    "valid",
    &valid_warnings,
    &CallStackList::default(),
  )
  .expect("writable external field should be accepted");
  assert!(valid_warnings.borrow().is_empty());
  let rewritten = rewrite_typed_js_field_operation(
    &head,
    &CalcitList::from(&[receiver.clone(), Calcit::Tag(EdnTag::new("value")), Calcit::Str(Arc::from("ok"))]),
    &ScopeTypes::new(),
  )
  .expect("typed js-set should rewrite");
  assert!(matches!(
    rewritten,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Method(name, calcit::MethodKind::ExternalSet(_))) if name.as_ref() == "value")
  ));

  let unknown_warnings = RefCell::new(vec![]);
  check_typed_js_field_operation(
    &head,
    &CalcitList::from(&[receiver.clone(), Calcit::Tag(EdnTag::new("missing")), Calcit::Str(Arc::from("x"))]),
    &ScopeTypes::new(),
    "tests.external-field",
    "unknown",
    &unknown_warnings,
    &CallStackList::default(),
  )
  .expect("unknown external field remains a warning");
  assert_eq!(unknown_warnings.borrow()[0].code(), Some("E_JS_FFI_CONTRACT"));
  let unknown_message = unknown_warnings.borrow()[0].message().to_owned();
  assert!(unknown_message.contains("minimal external-object capability"));
  assert!(unknown_message.contains("`js-cast` at the `:js-ffi` boundary"));
  assert!(unknown_message.contains("calcit docs read js-interop.md --full"));
  assert!(!unknown_message.contains("dynamic key"));
  assert!(!unknown_message.contains("raw `aget`/`aset`"));

  let mismatch_warnings = RefCell::new(vec![]);
  check_typed_js_field_operation(
    &head,
    &CalcitList::from(&[receiver, Calcit::Tag(EdnTag::new("value")), Calcit::Number(1.0)]),
    &ScopeTypes::new(),
    "tests.external-field",
    "mismatch",
    &mismatch_warnings,
    &CallStackList::default(),
  )
  .expect("mismatched external field value remains a warning");
  assert_eq!(mismatch_warnings.borrow()[0].code(), Some("E_JS_FFI_CONTRACT"));
}

#[test]
fn js_set_requires_external_field_writable_metadata() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::warn();
  let receiver = external_field_test_receiver(seed_external_field_trait(false));
  let warnings = RefCell::new(vec![]);
  check_typed_js_field_operation(
    &external_field_test_symbol("js-set"),
    &CalcitList::from(&[receiver, Calcit::Tag(EdnTag::new("value")), Calcit::Str(Arc::from("blocked"))]),
    &ScopeTypes::new(),
    "tests.external-field",
    "readonly",
    &warnings,
    &CallStackList::default(),
  )
  .expect("warn policy should not reject a read-only field");

  assert_eq!(warnings.borrow().len(), 1);
  assert_eq!(warnings.borrow()[0].code(), Some("E_JS_FFI_CONTRACT"));
}

#[test]
fn js_set_error_policy_rejects_readonly_external_field() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();
  let receiver = external_field_test_receiver(seed_external_field_trait(false));
  let error = check_typed_js_field_operation(
    &external_field_test_symbol("js-set"),
    &CalcitList::from(&[receiver, Calcit::Tag(EdnTag::new("value")), Calcit::Str(Arc::from("blocked"))]),
    &ScopeTypes::new(),
    "tests.external-field",
    "readonly",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("error policy must reject a read-only external field");

  assert_eq!(error.code(), Some("E_JS_FFI_CONTRACT"));
  assert!(error.to_string().contains("calcit docs read js-interop.md --full"));
}

#[test]
fn js_ffi_error_policy_rejects_unmarked_host_operations() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();
  let warnings = RefCell::new(vec![]);
  let error = require_js_ffi_feature(
    "raw JavaScript global `js/document`",
    None,
    "tests.js-ffi",
    "unmarked",
    &warnings,
    &CallStackList::default(),
  )
  .expect_err("strict policy must reject an unmarked host operation");

  assert_eq!(error.code(), Some("E_JS_FFI_FEATURE_REQUIRED"));
  assert!(error.to_string().contains("calcit docs read js-interop.md --full"));
  assert!(warnings.borrow().is_empty());
}

fn untyped_js_ffi_test_receiver() -> Calcit {
  let sym: Arc<str> = Arc::from("host");
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.untyped-ffi"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::JsObject),
  })
}

#[test]
fn warns_on_untyped_js_ffi_field_access_when_enabled() {
  let _lock = lock_preprocess_test_state();
  let receiver = untyped_js_ffi_test_receiver();
  let head = Calcit::Method(Arc::from("value"), calcit::MethodKind::Access);
  let warnings = RefCell::new(vec![]);

  reject_or_warn_on_untyped_js_ffi_field_access(
    &head,
    &CalcitList::from(std::slice::from_ref(&receiver)),
    &ScopeTypes::new(),
    "tests.untyped-ffi",
    "demo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("compatibility inventory should remain a warning");

  assert_eq!(warnings.borrow()[0].code(), Some("W_JS_FFI_UNTYPED_ACCESS"));
}

#[test]
fn strict_types_reject_all_untyped_js_object_method_access_with_a_static_field() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let receiver = untyped_js_ffi_test_receiver();
  for (kind, operation) in [
    (calcit::MethodKind::Access, ".-value"),
    (calcit::MethodKind::AccessOptional, ".?-value"),
    (calcit::MethodKind::InvokeNative, ".!value"),
    (calcit::MethodKind::InvokeNativeOptional, ".?!value"),
  ] {
    let head = Calcit::Method(Arc::from("value"), kind);
    let warnings = RefCell::new(vec![]);
    let error = reject_or_warn_on_untyped_js_ffi_field_access(
      &head,
      &CalcitList::from(std::slice::from_ref(&receiver)),
      &ScopeTypes::new(),
      "tests.untyped-ffi",
      "demo",
      &warnings,
      &CallStackList::default(),
    )
    .expect_err("strict project source must attach an external-object trait");

    assert_eq!(error.code.as_deref(), Some("E_JS_FFI_CONTRACT"));
    assert!(error.msg.contains(operation));
    assert!(error.msg.contains("inferred `JsObject`"));
    assert!(error.msg.contains("external-object trait"));
    assert!(error.msg.contains("lexical `:js-ffi` adapter"));
    assert!(warnings.borrow().is_empty());
  }
}

#[test]
fn strict_types_report_dependency_untyped_access_as_warning() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let _project_namespaces = ProjectNamespacesGuard::new(&["app.main"]);
  let receiver = untyped_js_ffi_test_receiver();
  let head = Calcit::Method(Arc::from("value"), calcit::MethodKind::Access);
  let warnings = RefCell::new(vec![]);

  reject_or_warn_on_untyped_js_ffi_field_access(
    &head,
    &CalcitList::from(std::slice::from_ref(&receiver)),
    &ScopeTypes::new(),
    "dependency.host",
    "demo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("strict dependency access stays outside project-source hard errors");

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1, "dependency inventory always records W_JS_FFI_UNTYPED_ACCESS");
  assert_eq!(warnings[0].code(), Some("W_JS_FFI_UNTYPED_ACCESS"));
}

#[test]
fn untyped_js_ffi_field_access_warning_is_scoped() {
  let _lock = lock_preprocess_test_state();
  let receiver = untyped_js_ffi_test_receiver();

  // A dynamic (non-literal) key gives no actionable static field to suggest.
  let dynamic_key_warnings = RefCell::new(vec![]);
  reject_or_warn_on_untyped_js_ffi_field_access(
    &external_field_test_symbol("aget"),
    &CalcitList::from(&[receiver, external_field_test_symbol("k")]),
    &ScopeTypes::new(),
    "tests.untyped-ffi",
    "demo",
    &dynamic_key_warnings,
    &CallStackList::default(),
  )
  .expect("dynamic keys retain explicit raw lookup semantics");
  assert!(dynamic_key_warnings.borrow().is_empty());

  // Already-typed external-object receivers are covered by other diagnostics.
  let typed_receiver = external_field_test_receiver(seed_external_field_trait(true));
  let typed_warnings = RefCell::new(vec![]);
  reject_or_warn_on_untyped_js_ffi_field_access(
    &external_field_test_symbol("aget"),
    &CalcitList::from(&[typed_receiver, Calcit::Tag(EdnTag::new("value"))]),
    &ScopeTypes::new(),
    "tests.untyped-ffi",
    "demo",
    &typed_warnings,
    &CallStackList::default(),
  )
  .expect("external-object traits remain statically checked");
  assert!(typed_warnings.borrow().is_empty());
}

#[test]
fn snapshot_compilation_never_caches_contradictory_value_schemas() {
  let _guard = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  program::PROGRAM_CODE_DATA
    .write()
    .unwrap()
    .extend(program::extract_program_data(&core).expect("core source definitions"));
  let ns = "tests.snapshot-value-schema";
  let mut defs = HashMap::new();
  for (name, schema) in [
    ("invalid", Arc::new(CalcitTypeAnnotation::String)),
    ("valid", Arc::new(CalcitTypeAnnotation::Number)),
    ("open", calcit::DYNAMIC_TYPE.clone()),
  ] {
    let code = code_to_calcit(
      &Cirru::List(vec![Cirru::leaf("def"), Cirru::leaf(name), Cirru::leaf("42")]),
      ns,
      name,
      vec![],
    )
    .expect("source initializer");
    defs.insert(
      Arc::from(name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema,
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
  }
  program::PROGRAM_CODE_DATA.write().unwrap().insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs,
    },
  );
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let error = compile_source_def_for_snapshot(ns, "invalid", &warnings, &stack).expect_err("snapshot must reject before caching");
  assert_eq!(error.code.as_deref(), Some("E_SCHEMA_DEF_MISMATCH"));
  assert!(program::lookup_compiled_def(ns, "invalid").is_none());
  let error = ensure_ns_def_compiled(ns, "invalid", &warnings, &stack).expect_err("ordinary check must not borrow an invalid cache");
  assert_eq!(error.code.as_deref(), Some("E_SCHEMA_DEF_MISMATCH"));
  assert!(program::lookup_compiled_def(ns, "invalid").is_none());
  for name in ["valid", "open"] {
    compile_source_def_for_snapshot(ns, name, &warnings, &stack).expect("valid snapshot publication");
    let before = program::lookup_compiled_def(ns, name).expect("valid compiled value");
    ensure_ns_def_compiled(ns, name, &warnings, &stack).expect("reuse valid snapshot cache");
    let after = program::lookup_compiled_def(ns, name).expect("valid cache retained");
    assert_eq!(before, after);
  }
}

#[test]
fn named_function_schema_types_are_visible_inside_the_body() {
  let _guard = lock_preprocess_test_state();

  let ns = "tests.named-schema-body";
  let def = "add-one";
  let source_code = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf(def),
      Cirru::List(vec![Cirru::leaf("x")]),
      Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("x"), Cirru::leaf("1")]),
    ]),
    ns,
    def,
    vec![],
  )
  .expect("parse typed function");
  let number_type = Arc::new(CalcitTypeAnnotation::Number);
  let schema = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number_type.clone()], number_type));

  let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
  program_code.insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from(def),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: source_code,
          schema,
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  drop(program_code);

  let warnings = RefCell::new(vec![]);
  compile_source_def_for_snapshot(ns, def, &warnings, &CallStackList::default()).expect("compile typed source function");
  let compiled = program::lookup_compiled_def(ns, def).expect("compiled output");
  let Calcit::List(defn_nodes) = compiled.preprocessed_code else {
    panic!("expected preprocessed defn");
  };
  let Calcit::List(params) = defn_nodes.get(2).expect("parameter list") else {
    panic!("expected parameter list");
  };
  let Some(Calcit::Local(param)) = params.first() else {
    panic!("expected local parameter");
  };
  assert!(matches!(param.type_info.as_ref(), CalcitTypeAnnotation::Number));

  let Calcit::List(body) = defn_nodes.get(defn_nodes.len() - 1).expect("function body") else {
    panic!("expected call body");
  };
  let Some(Calcit::Local(reference)) = body.get(1) else {
    panic!("expected local reference in body");
  };
  assert!(matches!(reference.type_info.as_ref(), CalcitTypeAnnotation::Number));
  assert!(warnings.borrow().is_empty(), "typed body should not emit warnings");
}

#[test]
fn infers_imported_generic_return_type_from_compiled_function_without_runtime_ready() {
  let _guard = lock_preprocess_test_state();

  let ns = "tests.generic-infer";
  let def = "identity";
  let def_id = program::lookup_def_id(ns, def).unwrap_or_else(|| {
    program::mark_runtime_def_cold(ns, def);
    program::lookup_def_id(ns, def).expect("register def id")
  });

  let generic_name: Arc<str> = Arc::from("T");
  program::write_compiled_def(
    ns,
    def,
    program::CompiledDef {
      proven_guard: None,
      synthesized_impl: None,
      def_id,
      version_id: 0,
      kind: program::CompiledDefKind::Fn,
      preprocessed_code: Calcit::Fn {
        id: Arc::from("tests.generic-infer/identity"),
        info: Arc::new(CalcitFn {
          name: Arc::from(def),
          def_ns: Arc::from(ns),
          def_ref: None,
          usage: CalcitFnUsageMeta::default(),
          scope: Arc::new(CalcitScope::default()),
          args: Arc::new(CalcitFnArgs::Args(vec![CalcitLocal::track_sym(&Arc::from("x"))])),
          call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
          body: vec![],
          generics: Arc::new(vec![generic_name.clone()]),
          where_bounds: Arc::new(vec![]),
          return_type: Arc::new(CalcitTypeAnnotation::TypeVar(generic_name.clone())),
          arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic_name))],
          rest_type: None,
        }),
      },
      codegen_form: Calcit::Nil,
      deps: vec![],
      type_summary: None,
      source_code: None,
      schema: calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
    },
  );

  let call = Calcit::List(Arc::new(CalcitList::from(
    &[
      Calcit::Import(CalcitImport {
        ns: Arc::from(ns),
        def: Arc::from(def),
        info: Arc::new(ImportInfo::NsReferDef {
          at_ns: Arc::from("tests.caller"),
          at_def: Arc::from("demo"),
        }),
        def_id: Some(def_id.0),
      }),
      Calcit::Number(1.0),
    ][..],
  )));

  let inferred = infer_type_from_expr(&call, &ScopeTypes::new()).expect("infer import call type");
  assert!(matches!(inferred.as_ref(), CalcitTypeAnnotation::Number));

  let call = Calcit::List(Arc::new(CalcitList::from(
    &[
      Calcit::Symbol {
        sym: Arc::from(def),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from("demo"),
        }),
        location: None,
      },
      Calcit::Number(1.0),
    ][..],
  )));

  let inferred = infer_type_from_expr(&call, &ScopeTypes::new()).expect("infer symbol call type");
  assert!(matches!(inferred.as_ref(), CalcitTypeAnnotation::Number));
}

#[test]
fn ensure_ns_def_compiled_refreshes_source_backed_output_even_when_runtime_is_ready() {
  let _guard = lock_preprocess_test_state();

  let ns = "tests.runtime-shortcut";
  let def = "value";
  let source_code = Calcit::Number(1.0);

  let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
  program_code.insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from(def),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: source_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  drop(program_code);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  program::write_runtime_ready(ns, def, Calcit::Number(99.0)).expect("seed stale runtime value");

  ensure_ns_def_compiled(ns, def, &warnings, &stack).expect("compile source-backed def with ready runtime cell");
  let compiled = program::lookup_compiled_def(ns, def).expect("compiled output should exist");
  assert_eq!(compiled.preprocessed_code, Calcit::Number(1.0));
}

#[test]
fn ensure_ns_def_compiled_handles_recursive_source_with_compile_guard() {
  let _guard = lock_preprocess_test_state();

  let ns = "tests.recursive-compile";
  let def = "loop";
  let recursive_code = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf(def),
      Cirru::List(vec![]),
      Cirru::List(vec![Cirru::leaf(def)]),
    ]),
    ns,
    def,
    vec![],
  )
  .expect("parse recursive fn");

  let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
  program_code.insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from(def),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: recursive_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  drop(program_code);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  ensure_ns_def_compiled(ns, def, &warnings, &stack).expect("compile recursive source def");
  assert!(
    program::lookup_compiled_def(ns, def).is_some(),
    "recursive source def should compile once"
  );
  with_assertion_proof(|| ensure_ns_def_compiled(ns, def, &warnings, &stack))
    .expect("audit reprocesses cached recursive dependencies through the same compile guard");
}

#[test]
fn validates_struct_field_access() {
  use cirru_edn::EdnTag;

  // Create a test struct type with fields: name, age
  let test_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ))));

  let expr = Cirru::List(vec![Cirru::leaf("&struct:get"), Cirru::leaf("user"), Cirru::leaf(":name")]);

  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse cirru");
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();

  // Manually insert the struct type for testing
  scope_types.insert(Arc::from("user"), test_struct);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess should succeed");

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_STRUCT_CONTRACT"));
  assert!(warnings[0].message().contains("Use `(:name value)`"));
}

#[test]
fn strict_types_reject_handwritten_raw_primitives() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);

  for (expr, primitive) in [
    (
      Cirru::List(vec![Cirru::leaf("&struct:get"), Cirru::leaf("store"), Cirru::leaf(":states")]),
      "&struct:get",
    ),
    (
      Cirru::List(vec![
        Cirru::leaf("&struct:nth"),
        Cirru::leaf("store"),
        Cirru::leaf("1"),
        Cirru::leaf(":states"),
      ]),
      "&struct:nth",
    ),
    (
      Cirru::List(vec![Cirru::leaf("&get-raw"), Cirru::leaf("store"), Cirru::leaf(":states")]),
      "&get-raw",
    ),
    (
      Cirru::List(vec![
        Cirru::leaf("&%{}"),
        Cirru::leaf("Store"),
        Cirru::leaf(":states"),
        Cirru::leaf("1"),
      ]),
      "&%{}",
    ),
  ] {
    let code = code_to_calcit(&expr, "tests.raw-strict", "demo", vec![]).expect("parse raw primitive");
    let scope_defs = HashSet::from([Arc::from("store"), Arc::from("Store")]);
    let mut scope_types = ScopeTypes::from([(Arc::from("store"), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))))]);
    let warnings = RefCell::new(vec![]);

    let error = preprocess_expr(
      &code,
      &scope_defs,
      &mut scope_types,
      "tests.raw-strict",
      &warnings,
      &CallStackList::default(),
    )
    .expect_err("strict project source must reject a hand-written raw primitive");
    assert_eq!(error.code.as_deref(), Some("E_STRUCT_CONTRACT"));
    assert!(error.msg.contains(primitive), "diagnostic must name {primitive}: {error:?}");
  }

  let record_get = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("record-get"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.raw-strict"),
    }),
    def_id: None,
  });
  let record_error = reject_raw_primitive_in_strict_source(
    &record_get,
    &CalcitList::default(),
    &ScopeTypes::new(),
    "tests.raw-strict",
    &CallStackList::default(),
    None,
  )
  .expect_err("legacy record-get must receive its own Struct-access diagnostic");
  assert!(record_error.msg.contains("`record-get`"));
  assert!(record_error.msg.contains("`(:field value)`"));
}

#[test]
fn opaque_component_stream_cannot_be_constructed_as_a_struct() {
  let stream_definition = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("ReadableByteStream"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.component-stream"),
    }),
    def_id: None,
  });
  let direct_error =
    reject_opaque_component_handle_construction(&stream_definition, &CalcitList::default(), &CallStackList::default(), None)
      .expect_err("the public nominal definition must not construct an opaque host stream");
  assert_eq!(direct_error.code.as_deref(), Some("E_COMPONENT_IR_CONTRACT"));

  let raw_args = CalcitList::from(std::slice::from_ref(&stream_definition));
  let raw_error =
    reject_opaque_component_handle_construction(&Calcit::Proc(CalcitProc::NativeStruct), &raw_args, &CallStackList::default(), None)
      .expect_err("the raw Struct constructor must not bypass opaque host-stream ownership");
  assert_eq!(raw_error.code.as_deref(), Some("E_COMPONENT_IR_CONTRACT"));
}

#[test]
fn strict_raw_policy_accepts_public_or_evidence_complete_struct_constructors() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let head = Calcit::Proc(CalcitProc::NativeStruct);
  let args = CalcitList::default();
  let core_origin = CallStackList::default().extend(calcit::CORE_NS, "%{}", StackKind::Macro, &Calcit::Nil, &[]);
  reject_raw_primitive_in_strict_source(&head, &args, &ScopeTypes::new(), "tests.raw-strict", &core_origin, None)
    .expect("the public core constructor macro may lower to &%{}");

  let project_origin = CallStackList::default().extend("tests.raw-strict", "%{}", StackKind::Macro, &Calcit::Nil, &[]);
  let error = reject_raw_primitive_in_strict_source(&head, &args, &ScopeTypes::new(), "tests.raw-strict", &project_origin, None)
    .expect_err("a project macro with the same name must not grant a raw-constructor exemption");
  assert_eq!(error.code.as_deref(), Some("E_STRUCT_CONTRACT"));

  let person = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ));
  let list = |items: Vec<Calcit>| CalcitList::from(items.as_slice());
  let complete_args = list(vec![
    Calcit::StructDef(person.clone()),
    Calcit::Tag(EdnTag::from("name")),
    Calcit::Str(Arc::from("Alice")),
    Calcit::Tag(EdnTag::from("age")),
    Calcit::Number(20.0),
  ]);
  reject_raw_primitive_in_strict_source(
    &head,
    &complete_args,
    &ScopeTypes::new(),
    "tests.raw-strict",
    &CallStackList::default(),
    None,
  )
  .expect("persisted raw IR may reorder fields when its concrete Struct layout remains exact");

  let snapshot_ns = "tests.raw-constructor-snapshot";
  let struct_source_marker = Calcit::from(vec![Calcit::Symbol {
    sym: Arc::from("defstruct"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(snapshot_ns),
      at_def: Arc::from("Person"),
    }),
    location: None,
  }]);
  program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
    Arc::from(snapshot_ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("Person"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: struct_source_marker,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  program::write_runtime_ready(snapshot_ns, "Person", Calcit::StructDef(person.clone())).expect("register Snapshot Struct metadata");
  let snapshot_args = list(vec![
    Calcit::Symbol {
      sym: Arc::from("Person"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(snapshot_ns),
        at_def: Arc::from("make-person"),
      }),
      location: None,
    },
    Calcit::Tag(EdnTag::from("age")),
    Calcit::Number(20.0),
    Calcit::Tag(EdnTag::from("name")),
    Calcit::Str(Arc::from("Alice")),
  ]);
  reject_raw_primitive_in_strict_source(
    &head,
    &snapshot_args,
    &ScopeTypes::new(),
    snapshot_ns,
    &CallStackList::default(),
    None,
  )
  .expect("namespace-local Snapshot symbols must resolve back to their concrete defstruct layout");

  let shadowed_scope = ScopeTypes::from([(Arc::from("Person"), Arc::new(CalcitTypeAnnotation::struct_type(person.clone())))]);
  let shadowed_error =
    reject_raw_primitive_in_strict_source(&head, &snapshot_args, &shadowed_scope, snapshot_ns, &CallStackList::default(), None)
      .expect_err("a lexical binding must not borrow evidence from a shadowed global defstruct");
  assert_eq!(shadowed_error.code.as_deref(), Some("E_STRUCT_CONTRACT"));

  for invalid_args in [
    list(vec![
      Calcit::StructDef(person.clone()),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Alice")),
    ]),
    list(vec![
      Calcit::StructDef(person.clone()),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Alice")),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("duplicate")),
    ]),
    list(vec![
      Calcit::StructDef(person),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Alice")),
      Calcit::Tag(EdnTag::from("unknown")),
      Calcit::Number(20.0),
    ]),
  ] {
    let error = reject_raw_primitive_in_strict_source(
      &head,
      &invalid_args,
      &ScopeTypes::new(),
      "tests.raw-strict",
      &CallStackList::default(),
      None,
    )
    .expect_err("missing, duplicate, or unknown fields must not count as exact constructor evidence");
    assert_eq!(error.code.as_deref(), Some("E_STRUCT_CONTRACT"));
  }
}

#[test]
fn rejects_source_struct_index_access_in_generic_helpers() {
  let _lock = lock_preprocess_test_state();
  let expr = Cirru::List(vec![
    Cirru::leaf("&struct:nth"),
    Cirru::leaf("store"),
    Cirru::leaf("1"),
    Cirru::leaf(":states"),
  ]);
  let code = code_to_calcit(&expr, "tests.struct", "update-states", vec![]).expect("parse raw indexed field access");
  let scope_defs = HashSet::from([Arc::from("store")]);
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("store"), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))));
  let warnings = RefCell::new(vec![]);

  let _resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess raw indexed field access");

  let warnings = warnings.borrow();
  assert!(
    warnings
      .iter()
      .any(|warning| warning.code() == Some("E_STRUCT_CONTRACT") && is_blocking_advisory(warning)),
    "raw source index must error by default without --warn-dyn-method: {warnings:?}"
  );
  assert!(warnings.iter().any(|warning| warning.message().contains("matching type evidence")));
}

#[test]
fn accepts_persisted_struct_index_ir_with_matching_nominal_layout() {
  let _lock = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let expr = Cirru::List(vec![
    Cirru::leaf("&struct:nth"),
    Cirru::leaf("store"),
    Cirru::leaf("1"),
    Cirru::leaf(":states"),
  ]);
  let code = code_to_calcit(&expr, "tests.struct", "read-states", vec![]).expect("parse indexed field IR");
  let scope_defs = HashSet::from([Arc::from("store")]);
  let store_def = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Store"),
    vec![EdnTag::from("count"), EdnTag::from("states")],
  ));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(
    Arc::from("store"),
    Arc::new(CalcitTypeAnnotation::Struct(store_def, Arc::new(vec![]))),
  );
  let warnings = RefCell::new(vec![]);

  let _resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess persisted indexed field IR");

  assert!(
    warnings.borrow().iter().all(|warning| warning.code() != Some("E_STRUCT_CONTRACT")),
    "matching typed Snapshot IR must not be treated as hand-written unsafe access"
  );
}

#[test]
fn rejects_decode_map_as_on_an_already_typed_struct() {
  let store_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Store"), vec![EdnTag::from("states")]));
  let store = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("store")),
    sym: Arc::from("store"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.decode"),
      at_def: Arc::from("updater"),
    }),
    location: Some(Arc::from(vec![1, 2, 3])),
    type_info: Arc::new(CalcitTypeAnnotation::Struct(store_def, Arc::new(vec![]))),
  });
  let args = CalcitList::from(&[
    store,
    Calcit::Symbol {
      sym: Arc::from("Dynamic"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.decode"),
        at_def: Arc::from("updater"),
      }),
      location: Some(Arc::from(vec![1, 2, 4])),
    },
  ]);
  let scope_defs = HashSet::from([Arc::from("store")]);
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();
  let mut context = PreprocessContext::new(&scope_defs, &mut scope_types, "tests.decode", &warnings, &stack);

  let error = preprocess_decode_map_as(&CalcitSyntax::DecodeMapAs, calcit::CORE_NS, &args, &mut context)
    .expect_err("an already decoded Struct must fail before runtime");

  assert_eq!(error.code(), Some("E_CODEC_DERIVE"));
  assert!(error.to_string().contains("Use the typed Struct directly"));
}

#[test]
fn quoted_local_struct_definition_resolves_parameter_type_refs() {
  let box_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("Box"), Arc::new(CalcitTypeAnnotation::StructDef(box_def.clone())));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let annotation = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("'Box"), Arc::new(vec![number.clone()])));

  let resolved = resolve_local_type_refs_for_body(annotation, &scope_types);

  assert!(
    matches!(resolved.as_ref(), CalcitTypeAnnotation::Struct(def, args) if def == &box_def && args.as_slice() == [number]),
    "local defstruct should become a concrete applied Struct annotation, got {resolved}"
  );
}

#[test]
fn nested_struct_field_type_inherits_the_declaring_namespace() {
  let _guard = lock_preprocess_test_state();

  let ns = "tests.nested-struct-owner";
  let mut router_def = CalcitStructDef::from_fields(EdnTag::from("Router"), vec![EdnTag::from("name")]);
  router_def.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
  let router_def = Arc::new(router_def);
  let mut store_def = CalcitStructDef::from_fields(EdnTag::from("ClientStore"), vec![EdnTag::from("router")]);
  store_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Router"), Arc::new(vec![])))]);
  let store_def = Arc::new(store_def);
  let event_def = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef::from_fields(EdnTag::from("Event"), vec![EdnTag::from("none")])),
      values: Arc::from([Calcit::Nil]),
    })
    .expect("valid Event enum"),
  );

  program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([
        (
          Arc::from("Router"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::StructDef(router_def.clone()),
            schema: crate::calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
        (
          Arc::from("ClientStore"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::StructDef(store_def.clone()),
            schema: crate::calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
        (
          Arc::from("Event"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::EnumDef(event_def.clone()),
            schema: crate::calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
      ]),
    },
  );
  program::write_runtime_ready(ns, "Router", Calcit::StructDef(router_def)).expect("register Router runtime metadata");
  program::write_runtime_ready(ns, "ClientStore", Calcit::StructDef(store_def)).expect("register ClientStore runtime metadata");
  program::write_runtime_ready(ns, "Event", Calcit::EnumDef(event_def)).expect("register Event runtime metadata");

  let store_type = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from(format!("{ns}/ClientStore")),
    Arc::new(vec![]),
  ));
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("store")),
    sym: Arc::from("store"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.consumer"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: store_type,
  });

  let inferred = infer_struct_field_type(&receiver, "router", &ScopeTypes::new());
  assert!(
    matches!(
      inferred.as_deref(),
      Some(CalcitTypeAnnotation::TypeRef(name, args)) if name.as_ref() == format!("{ns}/Router") && args.is_empty()
    ),
    "nested field should resolve relative to its owner, got {inferred:?}"
  );

  let struct_marker = CalcitTypeAnnotation::from_tag_name("struct-def");
  let enum_marker = CalcitTypeAnnotation::from_tag_name("enum-def");
  let struct_ref = CalcitTypeAnnotation::TypeRef(Arc::from("Router"), Arc::new(vec![]));
  let enum_ref = CalcitTypeAnnotation::TypeRef(Arc::from("Event"), Arc::new(vec![]));
  crate::calcit::with_type_annotation_warning_context(format!("{ns}/ClientStore"), || {
    assert!(
      struct_ref.is_compatible_with(&struct_marker),
      "unqualified struct TypeRef should resolve in its source namespace"
    );
    assert!(
      enum_ref.is_compatible_with(&enum_marker),
      "unqualified enum TypeRef should resolve in its source namespace"
    );
  });
}

#[test]
fn match_resolves_local_enum_definitions_with_applied_args() {
  use crate::calcit::{CalcitEnumDef, CalcitStructValue};

  let generic: Arc<str> = Arc::from("T");
  let enum_struct = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::from("Wrapped"),
    fields: Arc::new(vec![EdnTag::from("empty"), EdnTag::from("some")]),
    declaration_fields: None,
    field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![generic.clone()]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let enum_def = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(enum_struct),
      values: Arc::from([
        Calcit::from(CalcitList::default()),
        Calcit::from(vec![CalcitTypeAnnotation::TypeVar(generic).to_calcit()]),
      ]),
    })
    .expect("valid local enum fixture"),
  );
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("Wrapped"), Arc::new(CalcitTypeAnnotation::EnumDef(enum_def.clone())));
  let type_ref = CalcitTypeAnnotation::TypeRef(Arc::from("Wrapped"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));

  assert_eq!(
    resolve_enum_type_for_match(&type_ref, "tests.enum", &scope_types),
    Some(enum_def.as_ref().to_owned())
  );
}

#[test]
fn raw_struct_access_requires_static_evidence_outside_defimpl() {
  let head = Calcit::Proc(CalcitProc::NativeStructGet);
  let receiver = Calcit::Symbol {
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let args = CalcitList::from(&[receiver, Calcit::Tag(EdnTag::from("name"))][..]);
  let warnings = RefCell::new(vec![]);

  check_struct_field_access(
    &head,
    &args,
    &ScopeTypes::new(),
    "tests.struct",
    &CallStackList::default(),
    &warnings,
  );

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_STRUCT_CONTRACT"));
  assert!(warnings[0].message().contains("Add/narrow a named Struct schema"));
}

#[test]
fn raw_struct_access_explains_unresolved_nominal_receivers() {
  let head = Calcit::Proc(CalcitProc::NativeStructGet);
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("router")),
    sym: Arc::from("router"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.consumer"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Router"), Arc::new(vec![]))),
  });
  let args = CalcitList::from(&[receiver, Calcit::Tag(EdnTag::from("name"))][..]);
  let warnings = RefCell::new(vec![]);

  check_struct_field_access(
    &head,
    &args,
    &ScopeTypes::new(),
    "tests.consumer",
    &CallStackList::default(),
    &warnings,
  );

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_STRUCT_CONTRACT"));
  assert!(warnings[0].message().contains("unresolved nominal receiver `'Router`"));
  assert!(warnings[0].message().contains("qualified schema such as `'app.schema/Type`"));
}

#[test]
fn dynamic_raw_struct_field_keys_do_not_suggest_tag_syntax() {
  let head = Calcit::Proc(CalcitProc::NativeStructGet);
  let receiver = Calcit::Symbol {
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let field = Calcit::Symbol {
    sym: Arc::from("field"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let args = CalcitList::from(&[receiver, field][..]);
  let warnings = RefCell::new(vec![]);

  check_struct_field_access(
    &head,
    &args,
    &ScopeTypes::new(),
    "tests.struct",
    &CallStackList::default(),
    &warnings,
  );

  assert!(warnings.borrow().is_empty());
}

#[test]
fn project_source_lints_exclude_loaded_module_namespaces() {
  let namespaces = HashSet::from([Arc::from("app.main"), Arc::from("app.comp")]);
  assert!(namespace_is_project_source(&namespaces, "app.comp"));
  assert!(!namespace_is_project_source(&namespaces, "respo.core"));
  assert!(namespace_is_project_source(&HashSet::new(), "tests.default"));
}

#[test]
fn reusable_defimpl_may_use_explicit_raw_struct_access() {
  let head = Calcit::Proc(CalcitProc::NativeStructGet);
  let receiver = Calcit::Symbol {
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let args = CalcitList::from(&[receiver, Calcit::Tag(EdnTag::from("name"))][..]);
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default().push_left(crate::call_stack::CalcitStack {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("defimpl"),
    kind: StackKind::Macro,
    code: Calcit::Nil,
    args: vec![],
  });

  check_struct_field_access(&head, &args, &ScopeTypes::new(), "tests.struct", &stack, &warnings);

  assert!(warnings.borrow().is_empty());
}

#[test]
fn common_get_does_not_emit_a_migration_warning() {
  let struct_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("name")],
  ))));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("person"), struct_type);

  let head = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("get"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.struct"),
    }),
    def_id: None,
  });
  let args = CalcitList::from(
    &[
      Calcit::Symbol {
        sym: Arc::from("person"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.struct"),
          at_def: Arc::from("demo"),
        }),
        location: None,
      },
      Calcit::Tag(EdnTag::from("missing")),
    ][..],
  );
  let warnings = RefCell::new(vec![]);

  check_struct_field_access(&head, &args, &scope_types, "tests.struct", &CallStackList::default(), &warnings);

  assert!(warnings.borrow().is_empty());
}

#[test]
fn prefix_map_field_access_requires_a_typed_struct() {
  // Invalid tag access still lowers through core/get. Other tests can load
  // or replace that shared source, so isolate the whole preprocessing call.
  let _state = lock_preprocess_test_state();
  let expr = Cirru::List(vec![Cirru::leaf(":name"), Cirru::leaf("record")]);
  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse required field access");
  let mut scope_defs = HashSet::new();
  scope_defs.insert(Arc::from("record"));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(
    Arc::from("record"),
    Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::String),
    )),
  );

  let warnings = RefCell::new(vec![]);
  let _ = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  );

  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1, "{warnings:?}");
  assert_eq!(warnings[0].code(), Some("E_STRUCT_CONTRACT"));
  assert!(warnings[0].message().contains("needs a statically typed Struct"));
  assert!(
    warnings[0]
      .message()
      .contains("use `(get value :name)` only when absence is intentional")
  );
}

#[test]
fn macro_generated_prefix_field_probe_does_not_emit_required_struct_warning() {
  let receiver = Calcit::Tag(EdnTag::from("guide"));
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default().extend(calcit::CORE_NS, "%{}", StackKind::Macro, &Calcit::Nil, &[]);

  warn_required_struct_field_type(
    "key",
    &receiver,
    Some(&CalcitTypeAnnotation::Tag),
    RequiredStructFieldWarningContext {
      file_ns: "tests.consumer",
      def_name: "demo",
      location: None,
      call_stack: &stack,
    },
    &warnings,
  );

  assert!(
    warnings.borrow().is_empty(),
    "generated macro probes must not be reported as source-level Struct reads"
  );

  let source_warnings = RefCell::new(vec![]);
  warn_required_struct_field_type(
    "key",
    &receiver,
    Some(&CalcitTypeAnnotation::Tag),
    RequiredStructFieldWarningContext {
      file_ns: "tests.consumer",
      def_name: "demo",
      location: Some(NodeLocation::new(Arc::from("tests.consumer"), Arc::from("demo"), Arc::new(vec![1]))),
      call_stack: &stack,
    },
    &source_warnings,
  );
  assert_eq!(
    source_warnings.borrow().first().and_then(LocatedWarning::code),
    Some("E_STRUCT_CONTRACT"),
    "macro arguments with a source coordinate must keep required Struct diagnostics"
  );

  let nested_receiver = code_to_calcit(
    &Cirru::List(vec![Cirru::leaf("identity"), Cirru::leaf("value")]),
    "tests.consumer",
    "demo",
    vec![2],
  )
  .expect("parse source-located receiver");
  let nested_source_warnings = RefCell::new(vec![]);
  warn_required_struct_field_type(
    "key",
    &nested_receiver,
    Some(&CalcitTypeAnnotation::Tag),
    RequiredStructFieldWarningContext {
      file_ns: "tests.consumer",
      def_name: "demo",
      location: None,
      call_stack: &stack,
    },
    &nested_source_warnings,
  );
  assert_eq!(
    nested_source_warnings.borrow().first().and_then(LocatedWarning::code),
    Some("E_STRUCT_CONTRACT"),
    "source locations nested in a receiver expression must keep required Struct diagnostics"
  );

  let mixed_location_warnings = RefCell::new(vec![]);
  warn_required_struct_field_type(
    "key",
    &nested_receiver,
    Some(&CalcitTypeAnnotation::Tag),
    RequiredStructFieldWarningContext {
      file_ns: "tests.consumer",
      def_name: "demo",
      location: Some(NodeLocation::new(
        Arc::from("tests.consumer"),
        Arc::from(GENERATED_DEF),
        Arc::new(vec![]),
      )),
      call_stack: &stack,
    },
    &mixed_location_warnings,
  );
  let mixed_location_warnings = mixed_location_warnings.borrow();
  assert_eq!(
    mixed_location_warnings.first().and_then(LocatedWarning::code),
    Some("E_STRUCT_CONTRACT"),
    "a generated location must not hide an attributable receiver location"
  );
  assert_eq!(mixed_location_warnings[0].location().def.as_ref(), "demo");
}

#[test]
fn postfix_nominal_struct_access_uses_direct_field_lookup() {
  let expr = Cirru::List(vec![Cirru::leaf("person"), Cirru::leaf(":name")]);
  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse postfix field access");
  let mut scope_defs = HashSet::new();
  scope_defs.insert(Arc::from("person"));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(
    Arc::from("person"),
    Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Person"),
      vec![EdnTag::from("name")],
    )))),
  );

  let warnings = RefCell::new(vec![]);
  let resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess nominal postfix field access");

  let Calcit::List(items) = resolved else {
    panic!("expected specialized field access call");
  };
  assert!(
    matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructNth))),
    "nominal field access should bypass Option-producing get: {items}"
  );
}

#[test]
fn postfix_loose_struct_access_requires_a_nominal_declaration() {
  let expr = Cirru::List(vec![Cirru::leaf("record"), Cirru::leaf(":name")]);
  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse postfix field access");
  let mut scope_defs = HashSet::new();
  scope_defs.insert(Arc::from("record"));
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("record"), tag_annotation("record"));

  let warnings = RefCell::new(vec![]);
  let resolved = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess loose record postfix field access");

  let Calcit::List(items) = resolved else {
    panic!("expected required record get call");
  };
  assert!(
    matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructGet))),
    "loose record access keeps the raw lookup only after recording a hard diagnostic: {items}"
  );
  let warnings = warnings.borrow();
  assert_eq!(warnings.len(), 1);
  assert_eq!(warnings[0].code(), Some("E_STRUCT_CONTRACT"));
  assert!(warnings[0].message().contains("with a declared `:name` field"));
}

#[test]
fn rewrites_struct_head_call_to_struct_ctor() {
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let person_struct = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("name"), EdnTag::from("age")],
  ));

  let expr = Cirru::List(vec![
    Cirru::leaf("Person"),
    Cirru::leaf(":name"),
    Cirru::leaf("|Alice"),
    Cirru::leaf(":age"),
    Cirru::leaf("20"),
  ]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::StructDef(person_struct.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Person"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Person"),
    Arc::new(CalcitTypeAnnotation::Struct(person_struct.clone(), Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess struct head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))));
  match items.get(1) {
    Some(Calcit::StructDef(struct_def)) => assert_eq!(struct_def.name, person_struct.name),
    other => panic!("expected struct prototype at position 1, got {other:?}"),
  }
  assert_eq!(*items.get(2).expect("name field key"), Calcit::Tag(EdnTag::from("name")));
  assert_eq!(*items.get(4).expect("age field key"), Calcit::Tag(EdnTag::from("age")));
  assert_eq!(*items.get(3).expect("name value"), Calcit::Str(Arc::from("Alice")));
  assert_eq!(*items.get(5).expect("age value"), Calcit::Number(20.0));
}

#[test]
fn rewrites_omitted_option_struct_field_to_none() {
  // Omitted fields allocate a core Option import in the shared DefId index.
  let _state = lock_preprocess_test_state();
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let mut person_struct = CalcitStructDef::from_fields(EdnTag::from("Person"), vec![EdnTag::from("name"), EdnTag::from("trace")]);
  person_struct.field_types = Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::String),
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    )),
  ]);

  let person_struct = Arc::new(person_struct);

  let expr = Cirru::List(vec![Cirru::leaf("Person"), Cirru::leaf(":name"), Cirru::leaf("|Alice")]);
  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::StructDef(person_struct.clone());
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Person"),
    Arc::new(CalcitTypeAnnotation::Struct(person_struct, Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let result = try_rewrite_struct_enum_constructor_head_call(
    code_items.first().expect("struct head"),
    &CalcitList::from(&code_items[1..]),
    &scope_types,
    "tests.struct",
    "demo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("rewrite struct ctor")
  .expect("struct ctor should rewrite");
  let Calcit::List(items) = result else {
    panic!("expected rewritten struct list");
  };
  assert!(matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))));
  assert!(matches!(items.get(3), Some(Calcit::Str(value)) if value.as_ref() == "Alice"));
  let Some(Calcit::List(none_call)) = items.get(5) else {
    panic!("expected omitted Option field to become an `Option :none` call");
  };
  assert!(
    matches!(none_call.first(), Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "Option")
  );
  assert!(matches!(none_call.get(1), Some(Calcit::Tag(variant)) if variant.ref_str() == "none"));
  assert!(warnings.borrow().is_empty());
}

#[test]
fn rewrites_enum_head_call_to_enum_ctor() {
  use crate::calcit::CalcitEnumDef;
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("ok"), EdnTag::from("err")],
    )),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::default())),
    ]),
  };
  let result_enum = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid result enum"));

  let expr = Cirru::List(vec![Cirru::leaf("Result"), Cirru::leaf(":ok")]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse enum ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::EnumDef(result_enum.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Result"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Result"),
    Arc::new(CalcitTypeAnnotation::Enum(result_enum.clone(), Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess enum head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))));
  match items.get(1) {
    Some(Calcit::Struct(enum_struct)) => assert_eq!(enum_struct.struct_ref.name, *result_enum.name()),
    other => panic!("expected enum prototype at position 1, got {other:?}"),
  }
  assert_eq!(*items.get(2).expect("tag key"), Calcit::Tag(EdnTag::from("ok")));
  assert_eq!(items.len(), 3);
}

#[test]
fn preserves_import_path_for_direct_named_enum_constructor() {
  let head = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.schema"),
    def: Arc::from("Op"),
    info: Arc::new(ImportInfo::NsAs {
      alias: Arc::from("schema"),
      at_ns: Arc::from("tests.consumer"),
      at_def: Arc::from("make-op"),
    }),
    def_id: Some(7),
  });

  assert_eq!(
    constructor_definition_path(&head),
    Some((Arc::from("tests.schema"), Arc::from("Op")))
  );
}

#[test]
fn recognizes_generic_enum_constructor_behind_impl_traits() {
  let generic_params = Calcit::from(vec![test_symbol("[]"), test_symbol("K"), test_symbol("V")]);
  let keep_variant = Calcit::from(vec![Calcit::Tag(EdnTag::from("keep")), test_symbol("K"), test_symbol("V")]);
  let drop_variant = Calcit::from(vec![Calcit::Tag(EdnTag::from("drop"))]);
  let enum_form = Calcit::from(vec![
    test_symbol("defenum"),
    test_symbol("MapEntryDecision"),
    generic_params,
    keep_variant,
    drop_variant,
  ]);
  let wrapped = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeEnumImplTraits),
    enum_form,
    test_symbol("MapEntryDecisionOps"),
  ]);

  assert_eq!(data_definition_kind_from_code(&wrapped), Some("defenum"));
}

#[test]
fn rejects_struct_head_call_with_odd_args() {
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let person_struct = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("name"), EdnTag::from("age")],
  ));

  let expr = Cirru::List(vec![Cirru::leaf("Person"), Cirru::leaf(":name")]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::StructDef(person_struct.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Person"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Person"),
    Arc::new(CalcitTypeAnnotation::Struct(person_struct, Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess struct head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))),
    "should not rewrite when struct constructor args are odd"
  );

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on odd key/value arguments");
  assert!(
    warnings_vec.iter().any(|w| w.to_string().contains("expected key/value pairs")),
    "warning should mention expected key/value pairs"
  );
}

#[test]
fn rejects_struct_head_call_with_unknown_field() {
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let person_struct = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("name"), EdnTag::from("age")],
  ));

  let expr = Cirru::List(vec![
    Cirru::leaf("Person"),
    Cirru::leaf(":email"),
    Cirru::leaf("|alice@example.com"),
    Cirru::leaf(":age"),
    Cirru::leaf("20"),
  ]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::StructDef(person_struct.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Person"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Person"),
    Arc::new(CalcitTypeAnnotation::Struct(person_struct, Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess struct head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))),
    "should not rewrite when key not in struct fields"
  );

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on unknown struct field");
  assert!(
    warnings_vec.iter().any(|w| w.to_string().contains(":email")),
    "warning should mention unknown field"
  );
}

#[test]
fn rejects_struct_head_call_with_duplicate_or_missing_required_field() {
  use cirru_edn::EdnTag;

  let person_struct = Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("name"), EdnTag::from("age")],
  ));
  let warnings = RefCell::new(vec![]);
  let scope_types = ScopeTypes::new();
  let stack = CallStackList::default();

  let duplicate_args = CalcitList::from(
    vec![
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Alice")),
      Calcit::Tag(EdnTag::from("name")),
      Calcit::Str(Arc::from("Bob")),
    ]
    .as_slice(),
  );
  let duplicate_result = try_rewrite_struct_enum_constructor_head_call(
    &Calcit::StructDef(person_struct.clone()),
    &duplicate_args,
    &scope_types,
    "tests.struct",
    "demo",
    &warnings,
    &stack,
  )
  .expect("check duplicate fields");
  assert!(duplicate_result.is_none());
  assert!(
    warnings
      .borrow()
      .iter()
      .any(|warning| warning.to_string().contains("duplicate field"))
  );

  warnings.borrow_mut().clear();
  let missing_args = CalcitList::from(vec![Calcit::Tag(EdnTag::from("name")), Calcit::Str(Arc::from("Alice"))].as_slice());
  let missing_result = try_rewrite_struct_enum_constructor_head_call(
    &Calcit::StructDef(person_struct),
    &missing_args,
    &scope_types,
    "tests.struct",
    "demo",
    &warnings,
    &stack,
  )
  .expect("check missing fields");
  assert!(missing_result.is_none());
  assert!(
    warnings
      .borrow()
      .iter()
      .any(|warning| warning.to_string().contains("required field `:age` is missing"))
  );
}

#[test]
fn struct_and_enum_instances_are_not_constructor_heads() {
  use crate::calcit::{CalcitEnumDef, CalcitEnumValue};
  use cirru_edn::EdnTag;

  let person_struct = CalcitStructDef::from_fields(EdnTag::from("Person"), vec![EdnTag::from("name")]);
  let person = Calcit::Struct(CalcitStructValue {
    struct_ref: Arc::new(person_struct),
    values: Arc::from([Calcit::Str(Arc::from("Alice"))]),
  });
  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(EdnTag::from("Result"), vec![EdnTag::from("ok")])),
    values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
  };
  let result_enum = CalcitEnumDef::from_struct(enum_struct).expect("valid enum");
  let enum_value = Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::Tag(EdnTag::from("ok"))),
    extra: vec![].into(),
    sum_type: Some(Arc::new(result_enum)),
  });
  let args = CalcitList::from(vec![Calcit::Tag(EdnTag::from("name")), Calcit::Str(Arc::from("Bob"))].as_slice());
  let scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  assert!(
    try_rewrite_struct_enum_constructor_head_call(&person, &args, &scope_types, "tests.struct", "demo", &warnings, &stack,)
      .expect("record instance boundary")
      .is_none()
  );
  assert!(
    try_rewrite_struct_enum_constructor_head_call(&enum_value, &args, &scope_types, "tests.struct", "demo", &warnings, &stack,)
      .expect("enum instance boundary")
      .is_none()
  );
  assert!(warnings.borrow().is_empty());
}

#[test]
fn validates_typed_struct_update_fields_after_generic_substitution() {
  use cirru_edn::EdnTag;

  let generic: Arc<str> = Arc::from("T");
  let mut box_struct = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
  box_struct.generics = Arc::new(vec![generic.clone()]);
  box_struct.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic))]);
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("box")),
    sym: Arc::from("box"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Struct(
      Arc::new(box_struct),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    )),
  });
  let args = CalcitList::from(vec![receiver, Calcit::Tag(EdnTag::from("value")), Calcit::Str(Arc::from("wrong"))].as_slice());
  let warnings = RefCell::new(vec![]);

  check_struct_update_fields(
    &Calcit::Proc(CalcitProc::NativeStructAssoc),
    &args,
    &ScopeTypes::new(),
    "tests.struct",
    "demo",
    &warnings,
  );

  assert!(warnings.borrow().iter().any(|warning| {
    let message = warning.to_string();
    message.contains("struct update field `:value`") && message.contains("expects type `:number`")
  }));
}

#[test]
fn preserves_struct_postfix_method_calls() {
  use crate::calcit::MethodKind;
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let cat_struct = CalcitStructDef::from_fields(EdnTag::from("Cat"), vec![EdnTag::from("name"), EdnTag::from("color")]);

  let expr = Cirru::List(vec![Cirru::leaf("kitty"), Cirru::leaf(".rename"), Cirru::leaf("|LagopusB")]);
  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct method call");

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("kitty"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("kitty"),
    Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(cat_struct))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess struct method call");

  let nodes = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(nodes.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))),
    "method-call path should not be rewritten as a struct constructor"
  );
  assert!(
    matches!(nodes.first(), Some(Calcit::Method(_, MethodKind::Invoke(_)))),
    "method-call should become typed method form"
  );
  assert!(warnings.borrow().is_empty(), "should not warn for valid method-call syntax");
}

#[test]
fn typed_postfix_method_lowers_to_its_internal_callable_head() {
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let _guard = lock_preprocess_test_state();

  let internal_target = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("&demo:rename"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.struct"),
    }),
    def_id: None,
  });
  let rename_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("CatRename"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("rename")]),
    values: Arc::new(vec![internal_target]),
    associated_types: Arc::new(vec![]),
  });
  let mut cat_struct = CalcitStructDef::from_fields(EdnTag::from("Cat"), vec![EdnTag::from("name")]);
  cat_struct.impls = vec![rename_impl];

  let expr = Cirru::List(vec![Cirru::leaf("kitty"), Cirru::leaf(".rename"), Cirru::leaf("|LagopusB")]);
  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse struct method call");
  let scope_defs = HashSet::from([Arc::from("kitty")]);
  let mut scope_types = ScopeTypes::from([(
    Arc::from("kitty"),
    Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(cat_struct))),
  )]);
  let warnings = RefCell::new(vec![]);

  let result = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.struct",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess typed postfix method");

  let Calcit::List(nodes) = result else {
    panic!("expected specialized call")
  };
  assert!(
    matches!(
      nodes.first(),
      Some(Calcit::Import(CalcitImport { ns, def, .. }))
        if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "&demo:rename"
    ),
    "typed postfix method should expose the internal callable head: {nodes}"
  );
  assert!(warnings.borrow().is_empty());
}

#[test]
fn anonymous_nominal_impl_method_gets_a_stable_direct_callable() {
  let _guard = lock_preprocess_test_state();
  let impl_ns: Arc<str> = Arc::from("tests.nominal-impl");
  let receiver_idx = CalcitLocal::track_sym(&Arc::from("self"));
  let anonymous_method = Calcit::Fn {
    id: calcit::gen_core_id(),
    info: Arc::new(CalcitFn {
      name: Arc::from("f%"),
      def_ns: impl_ns.clone(),
      def_ref: Some(CalcitFnDefRef {
        def_ns: impl_ns.clone(),
        def_name: Arc::from("f%"),
        coord: None,
        is_defn: true,
        is_macro_gen: true,
      }),
      usage: CalcitFnUsageMeta {
        used_in_impl: true,
        ..Default::default()
      },
      scope: Arc::new(CalcitScope::default()),
      args: Arc::new(CalcitFnArgs::Args(vec![receiver_idx])),
      call_shape: CalcitFnCallShape::fixed(1),
      body: vec![Calcit::Str(Arc::from("cat"))],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: Arc::new(CalcitTypeAnnotation::String),
      arg_types: vec![calcit::DYNAMIC_TYPE.clone()],
      rest_type: None,
    }),
  };
  let display_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("CatDisplayImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("display-name")]),
    values: Arc::new(vec![anonymous_method.clone()]),
    associated_types: Arc::new(vec![]),
  });
  let source_entry = program::ProgramDefEntry {
    tags: Default::default(),
    code: Calcit::Nil,
    schema: calcit::DYNAMIC_TYPE.clone(),
    doc: Arc::from(""),
    examples: vec![],
    ffi: None,
  };
  program::install_internal_source_namespace(
    impl_ns.clone(),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(Arc::from("CatDisplayImpl"), source_entry.clone())]),
    },
  )
  .expect("install impl source fixture");
  program::write_runtime_ready(&impl_ns, "CatDisplayImpl", Calcit::Impl(display_impl.clone())).expect("install evaluated impl fixture");
  let mut cat_struct = CalcitStructDef::from_fields(EdnTag::from("CatProfile"), vec![EdnTag::from("name")]);
  cat_struct.impls = vec![display_impl.clone()];
  let receiver_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(cat_struct)));
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("kitty")),
    sym: Arc::from("kitty"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.nominal-call"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: receiver_type.clone(),
  });
  let head = Calcit::Method(Arc::from("display-name"), calcit::MethodKind::Invoke(receiver_type.clone()));
  let args = CalcitList::from(&[receiver] as &[Calcit]);

  let lowered = try_inline_method_call(
    &head,
    &args,
    &ScopeTypes::new(),
    &CallTypeCheckInfo {
      file_ns: "tests.nominal-call",
      def_name: "demo",
      call_location: None,
    },
    &CallStackList::default(),
  )
  .expect("lower anonymous nominal impl")
  .expect("anonymous nominal impl should get a direct callable");
  let Calcit::List(call) = lowered else {
    panic!("expected direct call")
  };
  assert!(matches!(
    call.first(),
    Some(Calcit::Import(CalcitImport { ns, def, .. }))
      if ns.as_ref() == impl_ns.as_ref() && def.as_ref() == "&cat-profile:display-name:impl-436174446973706c6179496d706c"
  ));

  let generated_name = "&cat-profile:display-name:impl-436174446973706c6179496d706c";
  let compiled =
    program::lookup_compiled_def(&impl_ns, generated_name).expect("stable callable should be registered as a compiled definition");
  assert_eq!(compiled.kind, program::CompiledDefKind::Fn);
  assert_eq!(
    compiled.synthesized_impl,
    Some(program::SynthesizedImplMeta {
      method_name: Arc::from("display-name"),
      impl_owner: Some(Arc::from("CatDisplayImpl")),
    })
  );
  assert!(
    compiled.deps.contains(&program::ensure_def_id(&impl_ns, "CatDisplayImpl")),
    "changing the source defimpl must invalidate its generated callable"
  );
  assert!(matches!(
    &compiled.preprocessed_code,
    Calcit::List(items)
      if matches!(items.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == generated_name)
  ));

  let callable = runner::evaluate_symbol_from_program(generated_name, &impl_ns, None, &CallStackList::default())
    .expect("evaluate generated callable");
  let Calcit::Fn { info, .. } = callable else {
    panic!("generated callable should evaluate to a function")
  };
  assert_eq!(
    runner::run_fn(&[Calcit::Nil], &info, &CallStackList::default()).expect("invoke generated callable"),
    Calcit::Str(Arc::from("cat"))
  );

  let Calcit::Fn { info: original_info, .. } = anonymous_method else {
    panic!("fixture method should remain a function")
  };
  let mut conflicting_info = original_info.as_ref().clone();
  conflicting_info.body = vec![Calcit::Str(Arc::from("different implementation"))];
  let collision = synthesize_nominal_impl_callable(
    &conflicting_info,
    display_impl.as_ref(),
    receiver_type.as_ref(),
    "display-name",
    "tests.nominal-call",
    &CallStackList::default(),
  )
  .expect_err("different generated bodies must not silently overwrite the same callable symbol");
  assert_eq!(collision.code(), Some("E_INVALID_TRAIT_SCHEMA"));
  program::remove_internal_source_namespace(&impl_ns);

  program::install_internal_source_namespace(
    impl_ns.clone(),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([
        (Arc::from("CatDisplayImpl"), source_entry.clone()),
        (Arc::from(generated_name), source_entry),
      ]),
    },
  )
  .expect("install source collision fixture");
  let collision = synthesize_nominal_impl_callable(
    &original_info,
    display_impl.as_ref(),
    receiver_type.as_ref(),
    "display-name",
    "tests.nominal-call",
    &CallStackList::default(),
  )
  .expect_err("a generated callable must not overwrite a source definition");
  assert_eq!(collision.code(), Some("E_INVALID_TRAIT_SCHEMA"));
  program::remove_internal_source_namespace(&impl_ns);
}

#[test]
fn nominal_callable_scope_qualifies_cross_namespace_type_refs() {
  let receiver = CalcitTypeAnnotation::TypeRef(Arc::from("app.models/CatProfile"), Arc::new(vec![]));
  assert_eq!(nominal_callable_scope_name(&receiver, "app.models").as_deref(), Some("cat-profile"));
  assert_eq!(
    nominal_callable_scope_name(&receiver, "app.impls").as_deref(),
    Some("app-models-cat-profile")
  );
}

#[test]
fn nominal_callable_cache_tracks_trait_schema_owner() {
  let _guard = lock_preprocess_test_state();
  let owner_ns: Arc<str> = Arc::from("tests.trait-cache-owner");
  program::install_internal_source_namespace(
    owner_ns.clone(),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([
        (
          Arc::from("Render"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
        (
          Arc::from("CardRenderImpl"),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: Calcit::Nil,
            schema: calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        ),
      ]),
    },
  )
  .expect("install cache owner fixture");
  let origin = source_trait(owner_ns.as_ref(), "Render", "render");
  let impl_value = CalcitImpl {
    name: EdnTag::new("CardRenderImpl"),
    origin: Some(origin),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  };
  program::write_runtime_ready(&owner_ns, "CardRenderImpl", Calcit::Impl(Arc::new(impl_value.clone())))
    .expect("install impl runtime fixture");

  let (impl_owner, deps) = nominal_callable_owner_deps(
    owner_ns.as_ref(),
    &impl_value,
    &CalcitTypeAnnotation::TypeRef(Arc::from("tests.trait-cache-owner/Card"), Arc::new(vec![])),
  );
  assert_eq!(impl_owner.as_deref(), Some("CardRenderImpl"));
  assert!(deps.contains(&program::ensure_def_id(&owner_ns, "CardRenderImpl")));
  assert!(
    deps.contains(&program::ensure_def_id(&owner_ns, "Render")),
    "changing a trait method/default schema must invalidate its generated callable"
  );
  program::remove_internal_source_namespace(&owner_ns);
}

#[test]
fn nominal_callable_tracks_inline_type_owner_or_falls_back_without_source() {
  let _guard = lock_preprocess_test_state();
  let owner_ns: Arc<str> = Arc::from("tests.inline-impl-owner");
  program::install_internal_source_namespace(
    owner_ns.clone(),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("CatProfile"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::Nil,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  )
  .expect("install inline impl owner fixture");
  let inline_impl = CalcitImpl {
    name: EdnTag::new("InlineDisplayImpl"),
    origin: None,
    fields: Arc::new(vec![]),
    values: Arc::new(vec![]),
    associated_types: Arc::new(vec![]),
  };
  let receiver = CalcitTypeAnnotation::TypeRef(Arc::from("tests.inline-impl-owner/CatProfile"), Arc::new(vec![]));
  assert_eq!(
    nominal_callable_owner_deps(&owner_ns, &inline_impl, &receiver),
    (None, vec![program::ensure_def_id(&owner_ns, "CatProfile")]),
    "inline impl-traits must be invalidated through the nominal type source"
  );

  let missing_receiver = CalcitTypeAnnotation::TypeRef(Arc::from("tests.missing/CatProfile"), Arc::new(vec![]));
  assert!(
    nominal_callable_owner_deps(&owner_ns, &inline_impl, &missing_receiver).1.is_empty(),
    "callable synthesis must fall back when no source owner can invalidate it"
  );
  program::remove_internal_source_namespace(&owner_ns);
}

#[test]
fn capture_free_non_nominal_impl_method_stays_on_runtime_dispatch() {
  let method = Calcit::Fn {
    id: calcit::gen_core_id(),
    info: Arc::new(CalcitFn {
      name: Arc::from("f%"),
      def_ns: Arc::from("tests.non-nominal-impl"),
      def_ref: None,
      usage: CalcitFnUsageMeta {
        used_in_impl: true,
        ..Default::default()
      },
      scope: Arc::new(CalcitScope::default()),
      args: Arc::new(CalcitFnArgs::Args(vec![])),
      call_shape: CalcitFnCallShape::fixed(0),
      body: vec![Calcit::Nil],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![],
      rest_type: None,
    }),
  };
  let impl_value = CalcitImpl {
    name: EdnTag::new("DynamicDisplayImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("display")]),
    values: Arc::new(vec![method.clone()]),
    associated_types: Arc::new(vec![]),
  };
  let receiver = CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct);
  assert!(
    pick_callable_from_method_entry(
      &method,
      &impl_value,
      &receiver,
      "display",
      "tests.non-nominal-impl",
      &CallStackList::default(),
    )
    .expect("non-nominal method selection must remain valid")
    .is_none(),
    "a non-nominal receiver cannot safely own a generated callable"
  );
}

#[test]
fn captured_impl_closure_stays_on_runtime_dispatch() {
  let captured_idx = CalcitLocal::track_sym(&Arc::from("captured"));
  let mut captured_scope = CalcitScope::default();
  captured_scope.insert_mut(captured_idx, Calcit::Str(Arc::from("value")));
  let method = Calcit::Fn {
    id: calcit::gen_core_id(),
    info: Arc::new(CalcitFn {
      name: Arc::from("f%"),
      def_ns: Arc::from("tests.captured-impl"),
      def_ref: None,
      usage: CalcitFnUsageMeta {
        used_in_impl: true,
        ..Default::default()
      },
      scope: Arc::new(captured_scope),
      args: Arc::new(CalcitFnArgs::Args(vec![])),
      call_shape: CalcitFnCallShape::fixed(0),
      body: vec![Calcit::Local(CalcitLocal {
        idx: captured_idx,
        sym: Arc::from("captured"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.captured-impl"),
          at_def: Arc::from("f%"),
        }),
        location: None,
        type_info: Arc::new(CalcitTypeAnnotation::String),
      })],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: Arc::new(CalcitTypeAnnotation::String),
      arg_types: vec![],
      rest_type: None,
    }),
  };
  let implementation = CalcitImpl {
    name: EdnTag::new("CapturedImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("value")]),
    values: Arc::new(vec![method.clone()]),
    associated_types: Arc::new(vec![]),
  };
  let receiver_type = CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(EdnTag::new("CapturedBox"), vec![])));

  assert!(
    pick_callable_from_method_entry(
      &method,
      &implementation,
      &receiver_type,
      "value",
      "tests.captured-call",
      &CallStackList::default(),
    )
    .expect("captured closure is a supported runtime boundary")
    .is_none()
  );
  assert!(program::lookup_compiled_def("tests.captured-impl", "&captured-box:value").is_none());
}

#[test]
fn rejects_enum_head_call_with_missing_tag() {
  use crate::calcit::{CalcitEnumDef, CalcitStructValue};
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("ok"), EdnTag::from("err")],
    )),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::default())),
    ]),
  };
  let result_enum = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid result enum"));

  let expr = Cirru::List(vec![Cirru::leaf("Result")]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse enum ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::EnumDef(result_enum.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Result"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Result"),
    Arc::new(CalcitTypeAnnotation::Enum(result_enum, Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess enum head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))),
    "should not rewrite when enum constructor lacks variant tag"
  );

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on missing enum variant tag");
  assert!(
    warnings_vec.iter().any(|w| w.to_string().contains("missing variant tag")),
    "warning should mention missing variant tag"
  );
}

#[test]
fn rejects_enum_head_call_with_invalid_tag() {
  use crate::calcit::{CalcitEnumDef, CalcitStructValue};
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("ok"), EdnTag::from("err")],
    )),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::default())),
    ]),
  };
  let result_enum = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid result enum"));

  let expr = Cirru::List(vec![Cirru::leaf("Result"), Cirru::leaf(":bad")]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse enum ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::EnumDef(result_enum.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Result"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("Result"),
    Arc::new(CalcitTypeAnnotation::Enum(result_enum, Arc::new(vec![]))),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess enum head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))),
    "should not rewrite when enum variant is not valid"
  );

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on invalid enum variant");
  assert!(
    warnings_vec.iter().any(|w| w.to_string().contains("does not have variant")),
    "warning should mention unknown enum variant"
  );
}

#[test]
fn rejects_enum_head_call_with_non_tag_first_arg() {
  use crate::calcit::{CalcitEnumDef, CalcitStructValue};
  use crate::data::cirru::code_to_calcit;
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Mode"),
      vec![EdnTag::from("dark"), EdnTag::from("light")],
    )),
    values: Arc::from([
      Calcit::List(Arc::new(CalcitList::default())),
      Calcit::List(Arc::new(CalcitList::default())),
    ]),
  };
  let mode_enum = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid mode enum"));

  let expr = Cirru::List(vec![Cirru::leaf("Mode"), Cirru::leaf("dark")]);

  let parsed = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse enum ctor");
  let Calcit::List(parsed_items) = parsed else {
    panic!("expected parsed call");
  };
  let mut code_items = parsed_items.to_vec();
  code_items[0] = Calcit::EnumDef(mode_enum.clone());
  let code = Calcit::from(code_items);

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("Mode"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(Arc::from("Mode"), Arc::new(CalcitTypeAnnotation::Enum(mode_enum, Arc::new(vec![]))));

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess enum head call");

  let items = match result {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew))),
    "should not rewrite when enum variant prefix is not a tag"
  );

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on non-tag first arg");
  assert!(
    warnings_vec
      .iter()
      .any(|w| w.to_string().contains("first argument should be a variant tag")),
    "warning should mention non-tag first argument"
  );
}

#[test]
fn warns_on_invalid_struct_field() {
  use cirru_edn::EdnTag;

  let _state = lock_preprocess_test_state();
  let _compat = StrictTypesGuard::new(false);

  // Create a test struct type with fields: name, age
  let test_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ))));

  // Test expression: (&struct:get user :email) with user already typed
  let expr = Cirru::List(vec![
    Cirru::leaf("&struct:get"),
    Cirru::leaf("user"),
    Cirru::leaf(":email"), // invalid field
  ]);

  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse cirru");

  // Set up scope with user variable
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  // Pre-populate with struct type
  scope_types.insert(Arc::from("user"), test_struct);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess should succeed");

  // Should have a warning about invalid field
  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for invalid field");
  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("email"),
    "warning should mention the invalid field: {warning_msg}"
  );
  assert!(
    warning_msg.contains("Person"),
    "warning should mention the struct type: {warning_msg}"
  );
}

#[test]
fn rewrites_method_call_when_class_and_method_are_known() {
  use cirru_edn::EdnTag;

  let expr = Cirru::List(vec![Cirru::leaf(".greet"), Cirru::leaf("user")]);
  let code = code_to_calcit(&expr, "tests.method", "demo", vec![]).expect("parse cirru");

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();

  let method_import = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.method.ns"),
    def: Arc::from("greet"),
    info: Arc::new(ImportInfo::SameFile { at_def: Arc::from("demo") }),
    def_id: None,
  });

  let method_impl = CalcitImpl {
    name: EdnTag::from("Greeter"),
    origin: None,
    fields: Arc::new(vec![EdnTag::from("greet")]),
    values: Arc::new(vec![method_import.clone()]),
    associated_types: Arc::new(vec![]),
  };

  let class_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::from("Greeter"),
      fields: Arc::new(vec![EdnTag::from("greet")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![Arc::new(method_impl)],
    }),
    values: Arc::from([method_import]),
  };
  scope_types.insert(
    Arc::from("user"),
    Arc::new(CalcitTypeAnnotation::struct_type(class_struct.struct_ref)),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.method", &warnings, &stack).expect("preprocess method call");

  let nodes = match resolved {
    Calcit::List(xs) => xs.to_vec(),
    other => panic!("expected list form, got {other}"),
  };

  assert!(
    matches!(nodes.first(), Some(Calcit::Import(_))),
    "method head should be rewritten to import"
  );
  assert_eq!(nodes.len(), 2, "call should keep receiver argument");
}

#[test]
fn validates_method_field_access() {
  let _state = lock_preprocess_test_state();
  use cirru_edn::EdnTag;

  // Create a test struct type with fields: name, age
  let test_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ))));

  // Test expression: (user.-name) - wrapped in a list to trigger method parsing
  let expr = Cirru::List(vec![Cirru::leaf("user.-name")]);

  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse cirru");

  // Set up scope with user variable
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  // Pre-populate with struct type
  scope_types.insert(Arc::from("user"), test_struct);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess should succeed");

  // Should not have warnings for valid field
  let warnings_vec = warnings.borrow();
  assert!(
    warnings_vec.is_empty(),
    "should not have warnings for valid field access, got: {warnings_vec:?}"
  );
}

#[test]
fn rejects_legacy_trait_impl_method_tag_syntax() {
  let _lock = lock_preprocess_test_state();

  let expr = Cirru::List(vec![
    Cirru::leaf("defimpl"),
    Cirru::leaf("MyFooImpl"),
    Cirru::leaf("MyFoo"),
    Cirru::List(vec![Cirru::leaf(":foo"), Cirru::leaf("myfoo:foo")]),
  ]);
  let code = code_to_calcit(&expr, "tests.trait", "demo", vec![]).expect("parse cirru");

  let args = match code {
    Calcit::List(xs) => xs.drop_left(),
    other => panic!("expected list form, got {other}"),
  };

  let macro_info = CalcitMacro::new(
    Arc::from("defimpl"),
    Arc::from(calcit::CORE_NS),
    Arc::new(vec![]),
    Arc::new(vec![]),
    Arc::new(strict_macro_signature(vec![], vec![], None, MacroExpansionType::Dynamic)),
  );

  let stack = CallStackList::default();
  let error = reject_legacy_trait_method_tag_syntax(&macro_info, &args, "tests.trait", "demo", &stack)
    .expect_err("legacy tag method key must be rejected");
  assert_eq!(error.code(), Some("E_LEGACY_SYNTAX"));
  assert!(error.to_string().contains(".foo"), "error: {error}");

  let dot_expr = Cirru::List(vec![
    Cirru::leaf("defimpl"),
    Cirru::leaf("MyFooImpl"),
    Cirru::leaf("MyFoo"),
    Cirru::List(vec![Cirru::leaf(".foo"), Cirru::leaf("myfoo:foo")]),
  ]);
  let dot_code = code_to_calcit(&dot_expr, "tests.trait", "demo", vec![]).expect("parse dot method");
  let Calcit::List(dot_items) = dot_code else {
    panic!("expected list form");
  };
  reject_legacy_trait_method_tag_syntax(&macro_info, &dot_items.drop_left(), "tests.trait", "demo", &stack)
    .expect("dot method key remains supported");

  let trait_expr = Cirru::List(vec![
    Cirru::leaf("deftrait"),
    Cirru::leaf("MyFoo"),
    Cirru::List(vec![Cirru::leaf(":foo"), Cirru::leaf(":fn")]),
  ]);
  let trait_code = code_to_calcit(&trait_expr, "tests.trait", "demo", vec![]).expect("parse trait");
  let Calcit::List(trait_items) = trait_code else {
    panic!("expected list form");
  };
  let trait_info = CalcitMacro::new(
    Arc::from("deftrait"),
    macro_info.def_ns,
    macro_info.args,
    macro_info.body,
    macro_info.signature,
  );
  let trait_error = reject_legacy_trait_method_tag_syntax(&trait_info, &trait_items.drop_left(), "tests.trait", "demo", &stack)
    .expect_err("legacy tag trait method key must be rejected");
  assert_eq!(trait_error.code(), Some("E_LEGACY_SYNTAX"));
}

#[test]
fn rejects_legacy_hint_fn_clause_syntax() {
  use crate::data::cirru::code_to_calcit;

  let hint_form = Cirru::List(vec![
    Cirru::leaf("fn-type"),
    Cirru::List(vec![Cirru::leaf("return-type"), Cirru::leaf(":string")]),
    Cirru::List(vec![
      Cirru::leaf("generics"),
      Cirru::List(vec![Cirru::leaf("quote"), Cirru::leaf("T")]),
    ]),
  ]);
  let hint = code_to_calcit(&hint_form, "tests.hint", "demo", vec![]).expect("parse cirru");

  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let err = preprocess_expr(&hint, &scope_defs, &mut scope_types, "tests.hint", &warnings, &stack)
    .expect_err("legacy fn-type clauses should be rejected");
  let msg = err.msg;
  assert!(
    msg.contains("legacy fn-type clauses are no longer supported") && msg.contains("return-type") && msg.contains("generics"),
    "expected hard error for legacy fn-type clauses, got: {msg}"
  );
}

#[test]
fn accepts_schema_hint_fn_syntax() {
  use crate::data::cirru::code_to_calcit;

  let hint_form = Cirru::List(vec![
    Cirru::leaf("fn-type"),
    Cirru::List(vec![
      Cirru::leaf("{}"),
      Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]")])]),
      Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":string")]),
    ]),
  ]);
  let hint = code_to_calcit(&hint_form, "tests.hint", "demo", vec![]).expect("parse cirru");

  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result = preprocess_expr(&hint, &scope_defs, &mut scope_types, "tests.hint", &warnings, &stack);

  assert!(result.is_ok(), "schema fn-type should preprocess successfully: {result:?}");
}

#[test]
fn two_argument_hint_fn_target_is_rejected() {
  use crate::data::cirru::code_to_calcit;

  let hint_form = Cirru::List(vec![
    Cirru::leaf("fn-type"),
    Cirru::leaf("f"),
    Cirru::List(vec![
      Cirru::leaf("{}"),
      Cirru::List(vec![
        Cirru::leaf(":args"),
        Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf(":number")]),
      ]),
      Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":number")]),
    ]),
  ]);
  let hint = code_to_calcit(&hint_form, "tests.hint", "demo", vec![]).expect("parse fn-type");

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("f"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(Arc::from("f"), Arc::new(CalcitTypeAnnotation::DynFn));
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let error = preprocess_expr(&hint, &scope_defs, &mut scope_types, "tests.hint", &warnings, &stack)
    .expect_err("the two-argument form was removed in 0.32.0");
  assert_eq!(error.code(), Some("E_LEGACY_SYNTAX"), "{error}");
  assert!(matches!(
    scope_types.get("f").map(|t| t.as_ref()),
    Some(CalcitTypeAnnotation::DynFn)
  ));
}

#[test]
fn body_hint_fn_fills_omitted_parameter_types() {
  use crate::data::cirru::code_to_calcit;

  let schema = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":number")]),
  ]);
  let expr = Cirru::List(vec![
    Cirru::leaf("&let"),
    Cirru::List(vec![
      Cirru::leaf("f"),
      Cirru::List(vec![
        Cirru::leaf("defn"),
        Cirru::leaf("f%"),
        Cirru::List(vec![Cirru::leaf("x")]),
        Cirru::List(vec![Cirru::leaf("fn-type"), schema]),
        Cirru::List(vec![Cirru::leaf("&+"), Cirru::leaf("x"), Cirru::leaf("1")]),
      ]),
    ]),
    Cirru::List(vec![Cirru::leaf("f"), Cirru::leaf("1")]),
  ]);
  let code = code_to_calcit(&expr, "tests.hint", "demo", vec![]).expect("parse local function");
  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.hint", &warnings, &stack).expect("preprocess body fn-type");
  let inferred = infer_type_from_expr(&resolved, &scope_types).expect("infer hinted anonymous function call");
  assert!(
    matches!(inferred.as_ref(), CalcitTypeAnnotation::Number),
    "expected number return from body-hinted function, got {inferred:?}; resolved: {resolved}"
  );
  assert!(warnings.borrow().is_empty(), "valid body hint should not emit warnings");
}

#[test]
fn named_body_hint_parameter_keeps_its_declared_type() {
  let labelled = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("n"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let parameter = Arc::from("n");

  assert!(matches!(
    unwrap_named_body_parameter_type(labelled, Some(&parameter)).as_ref(),
    CalcitTypeAnnotation::Number
  ));
}

#[test]
fn warns_on_invalid_method_field_access() {
  let _state = lock_preprocess_test_state();
  use cirru_edn::EdnTag;

  // Create a test struct type with fields: name, age
  let test_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ))));

  // Test expression: (user.-email) - invalid field, wrapped in list
  let expr = Cirru::List(vec![Cirru::leaf("user.-email")]);

  let code = code_to_calcit(&expr, "tests.struct", "demo", vec![]).expect("parse cirru");

  // Set up scope with user variable
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  // Pre-populate with struct type
  scope_types.insert(Arc::from("user"), test_struct);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.struct", &warnings, &stack).expect("preprocess should succeed");

  // Should have a warning about invalid field
  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for invalid field");

  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("email"),
    "warning should mention the invalid field: {warning_msg}"
  );
  assert!(
    warning_msg.contains("Person"),
    "warning should mention the struct type: {warning_msg}"
  );
}

#[test]
fn rejects_method_on_struct_without_field() {
  use cirru_edn::EdnTag;

  // Create a test struct type with limited methods
  let test_struct = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("Person"),
    vec![EdnTag::from("age"), EdnTag::from("name")],
  ))));

  // Test expression: (.slice person 1 3) - trying to call non-existent method
  let expr = Cirru::List(vec![
    Cirru::leaf(".slice"),
    Cirru::leaf("person"),
    Cirru::leaf("1"),
    Cirru::leaf("3"),
  ]);

  let code = code_to_calcit(&expr, "tests.method", "demo", vec![]).expect("parse cirru");

  // Set up scope with person variable
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("person"));

  let mut scope_types: ScopeTypes = ScopeTypes::new();
  // Pre-populate with struct type
  scope_types.insert(Arc::from("person"), test_struct);

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.method", &warnings, &stack);
  assert!(result.is_err(), "preprocess should reject method call on struct without that field");
  if let Err(err) = result {
    let msg = format!("{err}");
    assert!(msg.contains(".slice"), "error should mention the method name: {msg}");
    assert!(
      msg.contains("Person") || msg.contains("struct"),
      "error should mention the struct type: {msg}"
    );
  }
}

#[test]
fn string_method_receiver_hint_names_inferred_type_and_function_form() {
  let receiver_type = Arc::new(CalcitTypeAnnotation::struct_type(Arc::new(CalcitStructDef::from_fields(
    EdnTag::from("MapLike"),
    vec![],
  ))));
  let head = Calcit::Method(Arc::from("trim"), calcit::MethodKind::Invoke(receiver_type.clone()));
  let receiver = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.method"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: receiver_type,
  });
  let args = CalcitList::from(&[receiver][..]);

  let error = validate_method_call(&head, &args, &ScopeTypes::new(), "tests.method", &CallStackList::default())
    .expect_err("trim should reject a non-String receiver through method validation");
  let message = error.to_string();

  assert!(message.contains("requires a String receiver"), "message: {message}");
  assert!(message.contains("inferred as `struct MapLike`"), "message: {message}");
  assert!(message.contains("`(trim receiver)`"), "message: {message}");
}

#[test]
fn show_on_builtin_value_is_a_type_error_but_debug_is_a_typed_method() {
  let show_expr = Cirru::List(vec![Cirru::leaf("1"), Cirru::leaf(".show")]);
  let show_code = code_to_calcit(&show_expr, "tests.method", "demo", vec![]).expect("parse show call");
  let warnings = RefCell::new(vec![]);
  let mut scope_types = ScopeTypes::new();
  let show_error = preprocess_expr(
    &show_code,
    &HashSet::new(),
    &mut scope_types,
    "tests.method",
    &warnings,
    &CallStackList::default(),
  )
  .expect_err("a Number must not receive the opt-in Show method");
  assert!(show_error.to_string().contains("unknown method `.show`"), "error: {show_error}");

  let debug_expr = Cirru::List(vec![Cirru::leaf("1"), Cirru::leaf(".debug")]);
  let debug_code = code_to_calcit(&debug_expr, "tests.method", "demo", vec![]).expect("parse debug call");
  let debug_value = preprocess_expr(
    &debug_code,
    &HashSet::new(),
    &mut scope_types,
    "tests.method",
    &warnings,
    &CallStackList::default(),
  )
  .expect("a Number should receive the built-in Debug method");
  let Calcit::List(debug_call) = debug_value else {
    panic!("debug call should stay a list");
  };
  assert!(matches!(debug_call.first(), Some(Calcit::Method(name, calcit::MethodKind::Invoke(_))) if name.as_ref() == "debug"));
}

#[test]
fn option_mismatch_between_nominal_payloads_does_not_suggest_unwrap() {
  let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let option_string = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let fn_info = CalcitFn {
    name: Arc::from("expects-option-number"),
    def_ns: Arc::from("tests.option"),
    def_ref: None,
    usage: crate::calcit::CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![0])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
    body: vec![Calcit::Nil],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![option_number],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
  };
  let args = CalcitList::from(
    &[Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from("value"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.option"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: option_string,
    })][..],
  );
  let head = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.option"),
    def: Arc::from("expects-option-number"),
    info: Arc::new(ImportInfo::NsReferDef {
      at_ns: Arc::from("tests.option"),
      at_def: Arc::from("demo"),
    }),
    def_id: None,
  });
  let warnings = RefCell::new(vec![]);
  let call_info = CallTypeCheckInfo {
    file_ns: "tests.option",
    def_name: "demo",
    call_location: None,
  };

  check_user_fn_arg_types(&fn_info, &head, &args, &ScopeTypes::new(), &call_info, &warnings);

  let warnings = warnings.borrow();
  let warning = warnings.first().expect("Option payload mismatch should warn");
  assert_eq!(warning.code(), Some("E_FN_ARG_TYPE_MISMATCH"));
  assert!(!warning.message().contains("option:unwrap-or"), "warning: {warning:?}");
  assert!(!warning.message().contains("tag-match"), "warning: {warning:?}");
}

#[test]
fn checks_user_function_arg_types() {
  // Test the check_user_fn_arg_types function directly
  let fn_info = CalcitFn {
    name: Arc::from("demo-fn"),
    def_ns: Arc::from("tests.user_fn"),
    def_ref: None,
    usage: crate::calcit::CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![0, 1])), // two args
    call_shape: crate::calcit::CalcitFnCallShape::fixed(2),
    body: vec![Calcit::Nil],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![
      Arc::new(CalcitTypeAnnotation::from_tag_name("number")),
      Arc::new(CalcitTypeAnnotation::from_tag_name("string")),
    ],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
  };

  // Create arguments: ("|hello" 42) - reversed types
  let args = CalcitList::from(
    &vec![
      Calcit::Str(Arc::from("hello")), // string
      Calcit::Number(42.0),            // number
    ][..],
  );

  let scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);

  let dummy_head = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.user_fn"),
    def: Arc::from("demo-fn"),
    info: Arc::new(ImportInfo::NsReferDef {
      at_ns: Arc::from("tests.user_fn"),
      at_def: Arc::from("demo-fn"),
    }),
    def_id: None,
  });
  let call_info = CallTypeCheckInfo {
    file_ns: "tests.user_fn",
    def_name: "demo",
    call_location: None,
  };
  check_user_fn_arg_types(&fn_info, &dummy_head, &args, &scope_types, &call_info, &warnings);

  // Should have warnings about type mismatches
  let warnings_vec = warnings.borrow();

  assert!(
    warnings_vec.len() >= 2,
    "should have at least 2 warnings for arg type mismatches, got {} warnings: {:?}",
    warnings_vec.len(),
    warnings_vec.iter().map(|w| w.to_string()).collect::<Vec<_>>()
  );

  // Check first warning (arg 1: expected number, got string)
  let warning1 = warnings_vec
    .iter()
    .find(|w| w.to_string().contains("arg 1"))
    .unwrap_or_else(|| panic!("should have warning for arg 1, warnings: {warnings_vec:?}"));
  assert_eq!(warning1.expected(), Some(":number"));
  assert_eq!(warning1.actual(), Some(":string"));
  let msg1 = warning1.to_string();
  assert!(
    msg1.contains("number") || msg1.contains(":number"),
    "warning should mention expected type: {msg1}"
  );
  assert!(
    msg1.contains("string") || msg1.contains(":string"),
    "warning should mention actual type: {msg1}"
  );

  // Check second warning (arg 2: expected string, got number)
  let warning2 = warnings_vec
    .iter()
    .find(|w| w.to_string().contains("arg 2"))
    .unwrap_or_else(|| panic!("should have warning for arg 2, warnings: {warnings_vec:?}"));
  assert_eq!(warning2.expected(), Some(":string"));
  assert_eq!(warning2.actual(), Some(":number"));
  let msg2 = warning2.to_string();
  assert!(
    msg2.contains("string") || msg2.contains(":string"),
    "warning should mention expected type: {msg2}"
  );
  assert!(
    msg2.contains("number") || msg2.contains(":number"),
    "warning should mention actual type: {msg2}"
  );
}

#[test]
fn user_function_arg_warning_falls_back_to_call_location_for_literal_args() {
  let fn_info = CalcitFn {
    name: Arc::from("plus1"),
    def_ns: Arc::from("tests.user_fn"),
    def_ref: None,
    usage: CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![0])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
    body: vec![Calcit::Nil],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::from_tag_name("number"))],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
  };

  let expr = Cirru::List(vec![Cirru::leaf("plus1"), Cirru::leaf(":tag")]);
  let code = code_to_calcit(&expr, "tests.user_fn", "demo", vec![9]).expect("parse cirru");
  let Calcit::List(items) = code else {
    panic!("expected list call");
  };
  let head = items.first().expect("call head");
  let args = items.drop_left();
  let call_location = derive_call_expr_location(head).expect("source-backed call location");

  let warnings = RefCell::new(vec![]);
  let dummy_head = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.user_fn"),
    def: Arc::from("plus1"),
    info: Arc::new(ImportInfo::NsReferDef {
      at_ns: Arc::from("tests.user_fn"),
      at_def: Arc::from("demo"),
    }),
    def_id: None,
  });

  let call_info = CallTypeCheckInfo {
    file_ns: "tests.user_fn",
    def_name: "demo",
    call_location: Some(call_location.clone()),
  };
  check_user_fn_arg_types(&fn_info, &dummy_head, &args, &ScopeTypes::new(), &call_info, &warnings);

  let warnings_vec = warnings.borrow();
  assert_eq!(warnings_vec.len(), 1, "expected one warning, got: {warnings_vec:?}");
  assert_eq!(warnings_vec[0].location(), &call_location);
  assert_eq!(warnings_vec[0].location().coord.as_ref(), &vec![9]);
}

#[test]
fn user_function_where_bounds_warn_on_missing_trait_impl() {
  let show_trait = Arc::new(crate::calcit::CalcitTrait::new(
    EdnTag::new("Renderable"),
    vec![EdnTag::new("show")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let hint_generics = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Symbol {
      sym: Arc::from("[]"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.where"),
        at_def: Arc::from("print-it"),
      }),
      location: None,
    },
    Calcit::Symbol {
      sym: Arc::from("T"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.where"),
        at_def: Arc::from("print-it"),
      }),
      location: None,
    },
  ])));
  let where_map = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Symbol {
      sym: Arc::from("{}"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.where"),
        at_def: Arc::from("print-it"),
      }),
      location: None,
    },
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Symbol {
        sym: Arc::from("T"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.where"),
          at_def: Arc::from("print-it"),
        }),
        location: None,
      },
      Calcit::Trait(show_trait.clone()),
    ]))),
  ])));
  let hint_schema = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Symbol {
      sym: Arc::from("{}"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.where"),
        at_def: Arc::from("print-it"),
      }),
      location: None,
    },
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("generics"), hint_generics]))),
    Calcit::List(Arc::new(CalcitList::from(&[Calcit::tag("where"), where_map]))),
  ])));
  let hint_form = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("tests.where")),
    hint_schema,
  ])));

  let fn_info = CalcitFn {
    name: Arc::from("print-it"),
    def_ns: Arc::from("tests.where"),
    def_ref: None,
    usage: crate::calcit::CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![0])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
    body: vec![hint_form],
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![crate::calcit::CalcitGenericBound {
      name: Arc::from("T"),
      traits: Arc::new(vec![show_trait.clone()]),
    }]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
  };

  let arg_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("value")),
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.where"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: crate::calcit::DYNAMIC_TYPE.clone(),
  });
  let args = CalcitList::from(&[arg_local] as &[Calcit]);

  let mut shown_struct = crate::calcit::CalcitStructDef::from_fields(EdnTag::new("Shown"), vec![EdnTag::new("name")]);
  shown_struct.impls = vec![Arc::new(crate::calcit::CalcitImpl {
    name: EdnTag::new("ShowImpl"),
    origin: Some(show_trait),
    fields: Arc::new(vec![EdnTag::new("show")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  })];
  let plain_struct = crate::calcit::CalcitStructDef::from_fields(EdnTag::new("Plain"), vec![EdnTag::new("name")]);

  let mut ok_scope_types: ScopeTypes = ScopeTypes::new();
  ok_scope_types.insert(
    Arc::from("value"),
    Arc::new(CalcitTypeAnnotation::Struct(Arc::new(shown_struct), Arc::new(vec![]))),
  );
  let ok_warnings = RefCell::new(vec![]);
  let dummy_head = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.where"),
    def: Arc::from("print-it"),
    info: Arc::new(ImportInfo::NsReferDef {
      at_ns: Arc::from("tests.where"),
      at_def: Arc::from("demo"),
    }),
    def_id: None,
  });
  let call_info = CallTypeCheckInfo {
    file_ns: "tests.where",
    def_name: "demo",
    call_location: None,
  };
  check_user_fn_arg_types(&fn_info, &dummy_head, &args, &ok_scope_types, &call_info, &ok_warnings);
  assert!(
    ok_warnings.borrow().is_empty(),
    "satisfied where-bound should not warn: {:?}",
    ok_warnings.borrow()
  );

  let mut bad_scope_types: ScopeTypes = ScopeTypes::new();
  bad_scope_types.insert(
    Arc::from("value"),
    Arc::new(CalcitTypeAnnotation::Struct(Arc::new(plain_struct), Arc::new(vec![]))),
  );
  let bad_warnings = RefCell::new(vec![]);
  check_user_fn_arg_types(&fn_info, &dummy_head, &args, &bad_scope_types, &call_info, &bad_warnings);
  let warnings_vec = bad_warnings.borrow();
  assert_eq!(
    warnings_vec.len(),
    1,
    "missing trait impl should emit one warning: {warnings_vec:?}"
  );
  let message = warnings_vec[0].to_string();
  assert!(
    message.contains("trait bound") && message.contains("Renderable"),
    "warning should mention missing where-bound: {message}"
  );
}

#[test]
fn local_function_where_bounds_warn_on_missing_trait_impl() {
  let show_trait = Arc::new(crate::calcit::CalcitTrait::new(
    EdnTag::new("Renderable"),
    vec![EdnTag::new("show")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));

  let local_fn = CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("printer")),
    sym: Arc::from("printer"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.where"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![crate::calcit::CalcitGenericBound {
        name: Arc::from("T"),
        traits: Arc::new(vec![show_trait.clone()]),
      }]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
  };
  let head_form = Calcit::Local(local_fn.clone());

  let arg_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("value")),
    sym: Arc::from("value"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.where"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: crate::calcit::DYNAMIC_TYPE.clone(),
  });
  let args = CalcitList::from(&[arg_local] as &[Calcit]);

  let mut shown_struct = crate::calcit::CalcitStructDef::from_fields(EdnTag::new("Shown"), vec![EdnTag::new("name")]);
  shown_struct.impls = vec![Arc::new(CalcitImpl {
    name: EdnTag::new("ShowImpl"),
    origin: Some(show_trait),
    fields: Arc::new(vec![EdnTag::new("show")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  })];
  let plain_struct = crate::calcit::CalcitStructDef::from_fields(EdnTag::new("Plain"), vec![EdnTag::new("name")]);

  let call_info = CallTypeCheckInfo {
    file_ns: "tests.where",
    def_name: "demo",
    call_location: None,
  };

  let mut ok_scope_types: ScopeTypes = ScopeTypes::new();
  ok_scope_types.insert(
    Arc::from("value"),
    Arc::new(CalcitTypeAnnotation::Struct(Arc::new(shown_struct), Arc::new(vec![]))),
  );
  let ok_warnings = RefCell::new(vec![]);
  check_local_fn_call_arg_types(&head_form, &local_fn, &args, &ok_scope_types, &call_info, &ok_warnings);
  assert!(
    ok_warnings.borrow().is_empty(),
    "satisfied local fn where-bound should not warn: {:?}",
    ok_warnings.borrow()
  );

  let mut bad_scope_types: ScopeTypes = ScopeTypes::new();
  bad_scope_types.insert(
    Arc::from("value"),
    Arc::new(CalcitTypeAnnotation::Struct(Arc::new(plain_struct), Arc::new(vec![]))),
  );
  let bad_warnings = RefCell::new(vec![]);
  check_local_fn_call_arg_types(&head_form, &local_fn, &args, &bad_scope_types, &call_info, &bad_warnings);
  let warnings_vec = bad_warnings.borrow();
  assert_eq!(
    warnings_vec.len(),
    1,
    "missing local fn trait impl should emit one warning: {warnings_vec:?}"
  );
  let message = warnings_vec[0].to_string();
  assert!(
    message.contains("trait bound") && message.contains("Renderable"),
    "local fn warning should mention missing where-bound: {message}"
  );
}

#[test]
fn checks_function_return_type() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  // Test defn with wrong return type
  // (defn wrong-ret () (fn-type ({} (:return :string))) (&+ 1 2))
  // Should return :number but declares :string
  let expr = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("wrong-ret"),
    Cirru::List(vec![]), // no args
    Cirru::List(vec![
      // (fn-type ({} (:return :string)))
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":string")]),
      ]),
    ]),
    Cirru::List(vec![
      // (&+ 1 2) - returns :number
      Cirru::leaf("&+"),
      Cirru::leaf("1"),
      Cirru::leaf("2"),
    ]),
  ]);

  let code = code_to_calcit(&expr, "tests.return_type", "demo", vec![]).expect("parse cirru");

  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  // Preprocess the defn expression
  let _result = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.return_type", &warnings, &stack);

  // Should have warning about return type mismatch
  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for return type mismatch");

  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("return") && warning_msg.contains("type"),
    "warning should mention return type: {warning_msg}"
  );
  assert!(
    warning_msg.contains("string") || warning_msg.contains(":string"),
    "warning should mention declared type: {warning_msg}"
  );
  assert!(
    warning_msg.contains("number") || warning_msg.contains(":number"),
    "warning should mention actual type: {warning_msg}"
  );
}

#[test]
fn todo_placeholder_emits_todo_warning_without_return_type_mismatch() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  let expr = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("unfinished"),
    Cirru::List(vec![]),
    Cirru::List(vec![
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":string")]),
      ]),
    ]),
    Cirru::List(vec![Cirru::leaf("todo!"), Cirru::leaf("|write this")]),
  ]);
  let code = code_to_calcit(&expr, "tests.todo", "unfinished", vec![]).expect("parse todo expression");
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);

  preprocess_expr(
    &code,
    &HashSet::new(),
    &mut scope_types,
    "tests.todo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess todo expression");

  let warning_messages = warnings.borrow().iter().map(ToString::to_string).collect::<Vec<_>>();
  assert!(
    warning_messages
      .iter()
      .any(|message| message.contains("E_TODO") && message.contains("write this")),
    "todo warning missing: {warning_messages:?}"
  );
  assert!(
    !warning_messages.iter().any(|message| message.contains("E_FN_RETURN_TYPE_MISMATCH")),
    "todo should be accepted for any declared return type: {warning_messages:?}"
  );
}

#[test]
fn todo_placeholder_cannot_be_shadowed_by_a_local_binding() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  let code = code_to_calcit(&Cirru::List(vec![Cirru::leaf("todo!")]), "tests.todo", "shadowed", vec![]).expect("parse todo expression");
  let scope_defs = HashSet::from([Arc::from("todo!")]);
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let processed = preprocess_expr(
    &code,
    &scope_defs,
    &mut scope_types,
    "tests.todo",
    &warnings,
    &CallStackList::default(),
  )
  .expect("preprocess todo expression");

  assert!(
    matches!(processed, Calcit::List(ref items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::Todo)))),
    "todo should remain a compiler-known proc: {processed}"
  );
  assert!(warnings.borrow().iter().any(|warning| warning.to_string().contains("E_TODO")));
}

#[test]
fn todo_placeholder_requires_a_static_string_message() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  let code = code_to_calcit(
    &Cirru::List(vec![Cirru::leaf("todo!"), Cirru::leaf("1")]),
    "tests.todo",
    "message",
    vec![],
  )
  .expect("parse todo expression");
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let error = preprocess_expr(
    &code,
    &HashSet::new(),
    &mut scope_types,
    "tests.todo",
    &warnings,
    &CallStackList::default(),
  )
  .expect_err("non-literal todo! message should be rejected before code generation");
  assert!(error.to_string().contains("static String"), "unexpected error: {error}");
  assert!(warnings.borrow().is_empty(), "invalid todo! should not emit a completion warning");
}

#[test]
fn unreachable_folds_call_site_into_single_message() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  let preprocess = |expr: Cirru| {
    let code = code_to_calcit(&expr, "tests.unreachable", "pick", vec![]).expect("parse unreachable expression");
    let mut scope_types = ScopeTypes::new();
    let warnings = RefCell::new(vec![]);
    let processed = preprocess_expr(
      &code,
      &HashSet::from([Arc::from("unreachable!")]),
      &mut scope_types,
      "tests.unreachable",
      &warnings,
      &CallStackList::default(),
    );
    (processed, warnings.into_inner())
  };

  let (processed, warnings) = preprocess(Cirru::List(vec![Cirru::leaf("unreachable!"), Cirru::leaf("|closed")]));
  let processed = processed.expect("preprocess unreachable!");
  assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
  let Calcit::List(items) = &processed else {
    panic!("unreachable! should stay a call: {processed}")
  };
  assert!(
    matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeUnreachable))),
    "{processed}"
  );
  assert_eq!(items.len(), 2, "lowered form carries one message: {processed}");
  assert!(
    matches!(items.get(1), Some(Calcit::Str(message)) if message.as_ref() == "unreachable! reached in tests.unreachable: closed"),
    "{processed}"
  );
  assert!(type_inference::expression_definitely_diverges(&processed));
  let reprocessed = preprocess_expr(
    &processed,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.unreachable",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect("re-preprocess lowered unreachable!");
  assert_eq!(reprocessed, processed, "lowering must not prefix the message twice");

  let (processed, _) = preprocess(Cirru::List(vec![Cirru::leaf("unreachable!"), Cirru::leaf("|a"), Cirru::leaf("|b")]));
  let error = processed.expect_err("two notes should be rejected");
  assert!(error.to_string().contains("E_ARITY"), "unexpected error: {error}");
}

#[test]
fn checks_function_return_type_from_if_expression() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  // (defn wrong-ret-if ()
  //   (fn-type ({} (:return :string)))
  //   (if true 1 2))
  let expr = Cirru::List(vec![
    Cirru::leaf("defn"),
    Cirru::leaf("wrong-ret-if"),
    Cirru::List(vec![]),
    Cirru::List(vec![
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":string")]),
      ]),
    ]),
    Cirru::List(vec![Cirru::leaf("if"), Cirru::leaf("true"), Cirru::leaf("1"), Cirru::leaf("2")]),
  ]);

  let code = code_to_calcit(&expr, "tests.return_type", "demo", vec![]).expect("parse cirru");

  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _result = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.return_type", &warnings, &stack);

  let warnings_vec = warnings.borrow();
  assert!(
    !warnings_vec.is_empty(),
    "should have warning for if-expression return type mismatch"
  );

  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("return") && warning_msg.contains("type"),
    "warning should mention return type: {warning_msg}"
  );
  assert!(
    warning_msg.contains("string") || warning_msg.contains(":string"),
    "warning should mention declared type: {warning_msg}"
  );
  assert!(
    warning_msg.contains("number") || warning_msg.contains(":number"),
    "warning should mention inferred if-branch type: {warning_msg}"
  );
}

#[test]
fn checks_struct_method_arg_types() {
  use cirru_edn::EdnTag;

  let _state = lock_preprocess_test_state();
  let _compat = StrictTypesGuard::new(false);

  // Create a method function: defn greet (name: string, age: number) -> ...
  let method_fn = Arc::new(CalcitFn {
    name: Arc::from("greet"),
    def_ns: Arc::from("tests.method"),
    def_ref: None,
    usage: crate::calcit::CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![1, 2])), // 2 parameters
    call_shape: crate::calcit::CalcitFnCallShape::fixed(2),
    body: vec![Calcit::Nil],
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Number)],
    rest_type: None,
  });

  // Create a struct with the method
  let method_value = Calcit::Fn {
    id: Arc::from("tests.method/greet"),
    info: method_fn,
  };

  let method_impl = CalcitImpl {
    name: EdnTag::from("Person"),
    origin: None,
    fields: Arc::new(vec![EdnTag::from("greet")]),
    values: Arc::new(vec![method_value.clone()]),
    associated_types: Arc::new(vec![]),
  };

  let class_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::from("Person"),
      fields: Arc::new(vec![EdnTag::from("greet")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![Arc::new(method_impl)],
    }),
    values: Arc::from([method_value]),
  };

  // Test expression: (.greet user |hello) - wrong argument type
  // greet expects (string, number) but we pass (string, string)
  let expr = Cirru::List(vec![
    Cirru::leaf(".greet"),
    Cirru::leaf("user"),
    Cirru::leaf("|hello"), // Should be number, but got string
  ]);

  let code = code_to_calcit(&expr, "tests.method", "demo", vec![]).expect("parse cirru");

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(
    Arc::from("user"),
    Arc::new(CalcitTypeAnnotation::struct_type(class_struct.struct_ref)),
  );

  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _result = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.method", &warnings, &stack).expect("preprocess");

  // Should have warning about argument type mismatch
  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for wrong argument type");

  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("Method") || warning_msg.contains("greet"),
    "warning should mention method: {warning_msg}"
  );
  assert!(
    warning_msg.contains("number") && warning_msg.contains("string"),
    "warning should mention type mismatch: {warning_msg}"
  );
}

#[test]
fn checks_enum_invalid_variant() {
  use crate::calcit::CalcitEnumDef;
  use cirru_edn::EdnTag;

  // Create a test enum: Result with :ok and :err variants
  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("err"), EdnTag::from("ok")],
    )),
    // :err expects 1 string payload, :ok expects 0 payloads
    values: Arc::from([
      Calcit::from(vec![Calcit::tag("string")]), // :err payload types
      Calcit::from(CalcitList::default()),       // :ok payload types (empty)
    ]),
  };
  let enum_proto = CalcitEnumDef::from_struct(enum_struct).expect("valid enum");

  // Test: create enum value with invalid variant :invalid
  let args = CalcitList::from(
    &vec![
      Calcit::EnumDef(Arc::new(enum_proto)), // enum prototype
      Calcit::tag("invalid"),                // invalid variant tag
    ][..],
  );

  let scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);

  check_enum_construction(&args, &scope_types, "tests.enum", "demo", &warnings);

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for invalid variant");
  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("invalid") && warning_msg.contains("Result"),
    "warning should mention invalid variant and enum name: {warning_msg}"
  );
  assert!(
    warning_msg.contains("err") || warning_msg.contains("ok"),
    "warning should list available variants: {warning_msg}"
  );
}

#[test]
fn checks_enum_wrong_arity() {
  use crate::calcit::CalcitEnumDef;
  use cirru_edn::EdnTag;

  // Create a test enum: Result with :ok (0 payloads) and :err (1 payload)
  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("err"), EdnTag::from("ok")],
    )),
    values: Arc::from([
      Calcit::from(vec![Calcit::tag("string")]), // :err expects 1 payload
      Calcit::from(CalcitList::default()),       // :ok expects 0 payloads
    ]),
  };
  let enum_proto = CalcitEnumDef::from_struct(enum_struct).expect("valid enum");

  // Test: create :err enum without the required payload
  let args = CalcitList::from(
    &vec![
      Calcit::EnumDef(Arc::new(enum_proto)), // enum prototype
      Calcit::tag("err"),                    // :err variant expects 1 payload
                                             // missing payload!
    ][..],
  );

  let scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);

  check_enum_construction(&args, &scope_types, "tests.enum", "demo", &warnings);

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for wrong arity");
  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("err") && warning_msg.contains("Result"),
    "warning should mention variant and enum name: {warning_msg}"
  );
  assert!(
    warning_msg.contains("expects 1") && warning_msg.contains("got 0"),
    "warning should mention expected vs actual arity: {warning_msg}"
  );
}

#[test]
fn checks_enum_payload_type() {
  use crate::calcit::CalcitEnumDef;
  use cirru_edn::EdnTag;

  // Create a test enum: Result with :err (string payload)
  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Result"),
      vec![EdnTag::from("err"), EdnTag::from("ok")],
    )),
    values: Arc::from([
      Calcit::from(vec![Calcit::tag("string")]), // :err expects string payload
      Calcit::from(CalcitList::default()),       // :ok expects no payloads
    ]),
  };
  let enum_proto = CalcitEnumDef::from_struct(enum_struct).expect("valid enum");

  // Test: create :err enum with number instead of string
  let args = CalcitList::from(
    &vec![
      Calcit::EnumDef(Arc::new(enum_proto)), // enum prototype
      Calcit::tag("err"),                    // :err variant
      Calcit::Number(42.0),                  // should be string, not number!
    ][..],
  );

  let scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);

  check_enum_construction(&args, &scope_types, "tests.enum", "demo", &warnings);

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should have warning for payload type mismatch");
  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("payload 1"),
    "warning should mention payload index: {warning_msg}"
  );
  assert!(
    warning_msg.contains("string") && warning_msg.contains("number"),
    "warning should mention expected and actual types: {warning_msg}"
  );
}

#[test]
fn warns_on_unspecialized_dynamic_method_call() {
  let _lock = lock_preprocess_test_state();

  let expr = Cirru::List(vec![Cirru::leaf(".greet"), Cirru::leaf("user")]);
  let code = code_to_calcit(&expr, "tests.trait", "demo", vec![]).expect("parse cirru");

  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(Arc::from("user"));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let _resolved =
    preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.trait", &warnings, &stack).expect("preprocess method call");

  let warnings_vec = warnings.borrow();
  assert!(!warnings_vec.is_empty(), "should warn on dynamic method dispatch");
  assert_eq!(warnings_vec[0].code(), Some("P_DYNAMIC_METHOD_DISPATCH"));
  let warning_msg = warnings_vec[0].to_string();
  assert!(
    warning_msg.contains("missing static receiver schema") && warning_msg.contains(".greet"),
    "warning should mention the method and receiver source: {warning_msg}"
  );
}

#[test]
fn fails_fast_on_if_with_too_many_arguments() {
  let expr = Cirru::List(vec![
    Cirru::leaf("if"),
    Cirru::leaf("true"),
    Cirru::leaf("1"),
    Cirru::leaf("2"),
    Cirru::leaf("3"),
  ]);
  let code = code_to_calcit(&expr, "tests.if", "demo", vec![]).expect("parse cirru");

  let scope_defs: HashSet<Arc<str>> = HashSet::new();
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let stack = CallStackList::default();

  let result = preprocess_expr(&code, &scope_defs, &mut scope_types, "tests.if", &warnings, &stack);
  assert!(result.is_err(), "preprocess should reject if with too many arguments");
  if let Err(err) = result {
    let msg = format!("{err}");
    assert!(msg.contains("if expects 2 or 3 arguments"), "error should mention if arity: {msg}");
  }
}

fn fn_schema_annotation(kind: SchemaKind, arg_count: usize, has_rest: bool) -> Arc<CalcitTypeAnnotation> {
  let mut arg_types = Vec::with_capacity(arg_count);
  for _ in 0..arg_count {
    arg_types.push(Arc::new(CalcitTypeAnnotation::Number));
  }
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: kind,
    rest_type: has_rest.then(|| Arc::new(CalcitTypeAnnotation::Number)),
    features: Arc::new(HashSet::new()),
  })))
}

#[test]
fn reprocessed_dynamic_local_parameter_shadows_outer_type() {
  let _state = lock_preprocess_test_state();
  let ns: Arc<str> = Arc::from("tests.local-shadow");
  let symbol_info = Arc::new(CalcitSymbolInfo {
    at_ns: ns.clone(),
    at_def: Arc::from("demo"),
  });
  let parameter = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("value")),
    sym: Arc::from("value"),
    info: symbol_info.clone(),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let code = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, ns.clone()),
    Calcit::Symbol {
      sym: Arc::from("demo"),
      info: symbol_info.clone(),
      location: None,
    },
    Calcit::from(vec![parameter]),
    Calcit::Symbol {
      sym: Arc::from("value"),
      info: symbol_info,
      location: None,
    },
  ]);
  let scope_defs = HashSet::from([Arc::from("value")]);
  let mut scope_types = ScopeTypes::from([(Arc::from("value"), Arc::new(CalcitTypeAnnotation::String))]);
  let warnings = RefCell::new(vec![]);
  let result = preprocess_expr(&code, &scope_defs, &mut scope_types, &ns, &warnings, &CallStackList::default())
    .expect("reprocess defn with compiler-generated local parameter");
  assert!(matches!(
    result,
    Calcit::List(items)
      if matches!(items.iter().last(), Some(Calcit::Local(local)) if matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic))
  ));
}

#[test]
fn catches_schema_arity_mismatch_during_preprocess() {
  let args = CalcitList::from(
    &[
      Calcit::Symbol {
        sym: Arc::from("a"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.schema"),
          at_def: Arc::from("demo"),
        }),
        location: None,
      },
      Calcit::Symbol {
        sym: Arc::from("b"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.schema"),
          at_def: Arc::from("demo"),
        }),
        location: None,
      },
    ][..],
  );

  let issues = validate_def_schema_during_preprocess(
    &CalcitSyntax::Defn,
    "tests.schema",
    "demo",
    &args,
    &fn_schema_annotation(SchemaKind::Fn, 3, false),
  );

  assert_eq!(issues.len(), 1, "expected 1 issue, got: {issues:?}");
  assert!(issues[0].contains("schema has 3 required arg(s) but code has 2"));
}

#[test]
fn strict_macro_validates_parameter_shape_during_preprocess() {
  let args = CalcitList::from(
    &[Calcit::Symbol {
      sym: Arc::from("value"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.schema"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    }][..],
  );
  let schema = CalcitTypeAnnotation::Macro(Arc::new(strict_macro_signature(vec![], vec![], None, MacroExpansionType::Dynamic)));
  let issues = validate_def_schema_during_preprocess(&CalcitSyntax::Defmacro, "tests.schema", "demo", &args, &schema);
  assert!(
    issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
    "strict macro schema must constrain parameters: {issues:?}"
  );
}

#[test]
fn strict_types_reject_bare_container_schemas_with_precise_paths() {
  let _state = lock_preprocess_test_state();
  let schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())),
    ))],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let location = NodeLocation::new("tests.schema".into(), "demo".into(), Arc::new(vec![4]));

  {
    let _compat = StrictTypesGuard::new(false);
    reject_strict_bare_container_public_schema("tests.schema", "demo", &schema, &CallStackList::default(), Some(location.clone()))
      .expect("compatibility mode should retain bare container schemas");
  }

  let _strict = StrictTypesGuard::new(true);
  let error = reject_strict_bare_container_public_schema("tests.schema", "demo", &schema, &CallStackList::default(), Some(location))
    .expect_err("strict mode should reject implicit Dynamic container arguments");
  assert_eq!(error.code.as_deref(), Some("E_SCHEMA_DEF_MISMATCH"));
  assert!(error.msg.contains("bare List"));
  assert!(error.msg.contains("schema.args.0.value.item"));
  assert!(error.location.is_some());
}

#[test]
fn strict_types_allow_explicit_dynamic_container_boundaries() {
  let _state = lock_preprocess_test_state();
  let parsed_bare = CalcitTypeAnnotation::parse_type_annotation_from_edn(&cirru_edn::Edn::Symbol(Arc::from("List")));
  let parsed_explicit = CalcitTypeAnnotation::parse_type_annotation_from_edn(&cirru_edn::Edn::enum_value(
    "List",
    vec![cirru_edn::Edn::Symbol(Arc::from("Dynamic"))],
  ));
  assert_eq!(
    find_bare_container_schema(&parsed_bare, "schema"),
    Some(("schema.item".to_owned(), "List"))
  );
  assert_eq!(find_bare_container_schema(&parsed_explicit, "schema"), None);

  let schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![parsed_explicit],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));

  let _strict = StrictTypesGuard::new(true);
  reject_strict_bare_container_public_schema("tests.schema", "open-values", &schema, &CallStackList::default(), None)
    .expect("an explicitly written List<Dynamic> remains an auditable open boundary");
}

#[test]
fn strict_types_reject_reachable_unbound_type_slots_and_allow_explicit_entry_opt_out() {
  let _state = lock_preprocess_test_state();
  let _slots = TypeSlotsGuard::cleared();
  let schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(
        "payload",
      ))))),
    ))],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let location = NodeLocation::new("tests.schema".into(), "dispatch".into(), Arc::new(vec![4]));

  {
    let _compat = StrictTypesGuard::new(false);
    reject_strict_unbound_type_slot_schema(
      "tests.schema",
      "dispatch",
      &schema,
      &CallStackList::default(),
      Some(location.clone()),
    )
    .expect("compatibility mode should retain the existing unresolved-slot analysis path");
  }

  let _strict = StrictTypesGuard::new(true);
  let error = reject_strict_unbound_type_slot_schema("tests.schema", "dispatch", &schema, &CallStackList::default(), Some(location))
    .expect_err("strict mode should reject an unbound slot in a reachable definition");
  assert_eq!(error.code.as_deref(), Some("E_UNBOUND_TYPE_SLOT"));
  assert!(error.msg.contains("*payload"));
  assert!(error.msg.contains("schema.args.0.value.item"));
  assert!(error.msg.contains("calcit config set-type-slot :payload namespace/definition"));
  assert!(error.location.is_some());

  calcit::configure_entry_type_slots(&HashMap::from([("payload".to_owned(), ":dynamic".to_owned())]))
    .expect("explicit Dynamic type-slot opt-out should be accepted");
  reject_strict_unbound_type_slot_schema("tests.schema", "dispatch", &schema, &CallStackList::default(), None)
    .expect("an explicit entry-level Dynamic binding remains visible to quality inventory without an unbound-slot error");
}

#[test]
fn strict_types_reject_whole_dynamic_contracts_but_allow_structured_open_positions() {
  let _state = lock_preprocess_test_state();
  let location = NodeLocation::new("tests.schema".into(), "open-call".into(), Arc::new(vec![4]));
  let missing_schema = calcit::DYNAMIC_TYPE.clone();
  let explicit_dynamic_schema = Arc::new(CalcitTypeAnnotation::Dynamic);

  {
    let _compat = StrictTypesGuard::new(false);
    reject_strict_whole_dynamic_public_schema(
      &CalcitSyntax::Defn,
      "tests.schema",
      "open-call",
      &missing_schema,
      false,
      &CallStackList::default(),
      Some(location.clone()),
    )
    .expect("compatibility mode should retain missing schemas during migration");
    reject_strict_whole_dynamic_public_schema(
      &CalcitSyntax::Defn,
      "tests.schema",
      "open-call",
      &explicit_dynamic_schema,
      false,
      &CallStackList::default(),
      Some(location.clone()),
    )
    .expect("compatibility mode should retain explicitly whole-Dynamic schemas during migration");
  }

  let _strict = StrictTypesGuard::new(true);
  let missing_error = reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defn,
    "tests.schema",
    "open-call",
    &missing_schema,
    false,
    &CallStackList::default(),
    Some(location.clone()),
  )
  .expect_err("strict mode should reject a missing function schema");
  assert_eq!(missing_error.code.as_deref(), Some("E_BROAD_TYPE"));
  assert!(missing_error.msg.contains("no declared function schema"));
  assert!(missing_error.msg.contains("at schema"));
  assert!(missing_error.location.is_some());

  let explicit_error = reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defmacro,
    "tests.schema",
    "open-macro",
    &explicit_dynamic_schema,
    false,
    &CallStackList::default(),
    Some(location),
  )
  .expect_err("strict mode should reject a whole-Dynamic macro schema");
  assert!(explicit_error.msg.contains("whole-Dynamic macro schema"));
  assert!(explicit_error.msg.contains("structured `Macro` schema"));
  assert!(explicit_error.msg.contains("`Expr<Dynamic>`"));

  let macro_with_nested_fn_hint = reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defmacro,
    "tests.schema",
    "open-macro-with-nested-function",
    &explicit_dynamic_schema,
    true,
    &CallStackList::default(),
    None,
  )
  .expect_err("an embedded function hint is not contract evidence for a macro");
  assert_eq!(macro_with_nested_fn_hint.code.as_deref(), Some("E_BROAD_TYPE"));

  let structured_open_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
    return_type: Arc::new(CalcitTypeAnnotation::Dynamic),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defn,
    "tests.schema",
    "reviewed-boundary",
    &structured_open_schema,
    false,
    &CallStackList::default(),
    None,
  )
  .expect("a structured function contract may keep individual Dynamic positions visible for review");

  reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defn,
    "tests.schema",
    "embedded-contract",
    &missing_schema,
    true,
    &CallStackList::default(),
    None,
  )
  .expect("an embedded structured Fn hint is valid static contract evidence");

  let generated_stack = CallStackList::default().extend(calcit::CORE_NS, "if-let", StackKind::Macro, &Calcit::Nil, &[]);
  reject_strict_whole_dynamic_public_schema(
    &CalcitSyntax::Defn,
    "tests.schema",
    "generated-closure",
    &missing_schema,
    false,
    &generated_stack,
    None,
  )
  .expect("macro-generated definitions have no independently maintainable public schema");
}

#[test]
fn strict_types_infer_nested_named_callbacks_without_public_schema() {
  use crate::data::cirru::code_to_calcit;
  use cirru_parser::Cirru;

  let _state = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let nested = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf("%callback"),
      Cirru::List(vec![Cirru::leaf("x")]),
      Cirru::leaf("x"),
    ]),
    "tests.schema",
    "outer",
    vec![],
  )
  .expect("parse nested callback");

  preprocess_expr(
    &nested,
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.schema",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect("a nested named callback is a local function and does not require a public Snapshot schema");
}

fn generic_relation_test_signature(
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  return_type: Arc<CalcitTypeAnnotation>,
  rest_type: Option<Arc<CalcitTypeAnnotation>>,
) -> CalcitFnTypeAnnotation {
  CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type,
    features: Arc::new(HashSet::new()),
  }
}

fn generic_relation_test_local(name: &str, annotation: Arc<CalcitTypeAnnotation>) -> Calcit {
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from(name)),
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.generic-relation"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: annotation,
  })
}

#[test]
fn dynamic_generic_bindings_preserve_transport_but_reject_callback_narrowing() {
  let _state = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let identity = generic_relation_test_signature(vec![type_var.clone()], type_var.clone(), None);
  let dynamic = calcit::DYNAMIC_TYPE.clone();
  let value = generic_relation_test_local("value", dynamic.clone());
  let scope_types = ScopeTypes::from([(Arc::from("value"), dynamic.clone())]);
  let dynamic_args = CalcitList::from(&[value.clone()][..]);
  reject_strict_unproven_generic_relation(
    &test_symbol("identity"),
    &dynamic_args,
    &identity,
    &scope_types,
    "tests.generic-relation",
    &CallStackList::default(),
    None,
  )
  .expect("a pure identity transports Dynamic without claiming a concrete payload");

  let open_list = Arc::new(CalcitTypeAnnotation::List(dynamic.clone()));
  let list_value = generic_relation_test_local("list-value", open_list.clone());
  let related_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))));
  let list_identity = generic_relation_test_signature(vec![related_list.clone()], related_list, None);
  let list_scope = ScopeTypes::from([(Arc::from("list-value"), open_list.clone())]);
  let list_args = CalcitList::from(&[list_value.clone()][..]);
  assert!(
    find_unproven_generic_argument(&list_identity, &list_args, &list_scope).is_none(),
    "List<T> can preserve T as an explicitly open Dynamic binding"
  );
  let empty_list = Calcit::from(CalcitList::from(&[Calcit::Proc(CalcitProc::List)][..]));
  let empty_list_args = CalcitList::from(&[empty_list][..]);
  assert!(
    find_unproven_generic_argument(&list_identity, &empty_list_args, &ScopeTypes::new()).is_none(),
    "an empty List literal has no payload evidence and should adopt the expected generic container type"
  );

  let same_type = generic_relation_test_signature(vec![type_var.clone(), type_var.clone()], Arc::new(CalcitTypeAnnotation::Bool), None);
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let concrete = generic_relation_test_local("concrete", number.clone());
  let same_scope = ScopeTypes::from([(Arc::from("value"), dynamic), (Arc::from("concrete"), number)]);
  for same_args in [
    CalcitList::from(&[value.clone(), concrete.clone()][..]),
    CalcitList::from(&[concrete, value][..]),
  ] {
    assert!(
      find_unproven_generic_argument(&same_type, &same_args, &same_scope).is_none(),
      "a concrete value can be compared or transported through an open generic binding regardless of argument order"
    );
  }

  let mut concrete_callback = generic_relation_test_signature(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::Number),
    None,
  );
  concrete_callback.generics = Arc::new(vec![]);
  let callback_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(concrete_callback)));
  let callback = generic_relation_test_local("callback", callback_type.clone());
  let mut shared_callback = generic_relation_test_signature(vec![type_var.clone()], type_var.clone(), None);
  shared_callback.generics = Arc::new(vec![]);
  let expected_callback = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(shared_callback)));
  let map_signature = generic_relation_test_signature(
    vec![Arc::new(CalcitTypeAnnotation::List(type_var.clone())), expected_callback],
    Arc::new(CalcitTypeAnnotation::List(type_var)),
    None,
  );
  let callback_args = CalcitList::from(&[list_value, callback][..]);
  let callback_scope = ScopeTypes::from([(Arc::from("list-value"), open_list), (Arc::from("callback"), callback_type)]);
  let error = reject_strict_unproven_generic_relation(
    &test_symbol("consume-list"),
    &callback_args,
    &map_signature,
    &callback_scope,
    "tests.generic-relation",
    &CallStackList::default(),
    None,
  )
  .expect_err("a Number-only callback cannot consume an open Dynamic payload");
  assert_eq!(error.code.as_deref(), Some("E_ERASED_GENERIC_RELATION"));
}

#[test]
fn strict_types_reject_dynamic_values_crossing_into_nominal_arguments() {
  let _state = lock_preprocess_test_state();
  let _slots = TypeSlotsGuard::cleared();
  let person_def = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Person"),
    fields: Arc::new(vec![EdnTag::new("name")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let person_type = Arc::new(CalcitTypeAnnotation::Struct(person_def, Arc::new(vec![])));
  calcit::install_entry_type_slots(HashMap::from([(Arc::from("payload"), person_type.clone())]));
  let nominal_slot = CalcitTypeAnnotation::TypeSlot(Arc::from("payload"));
  assert!(contains_nominal_contract(&nominal_slot));
  assert!(dynamic_erases_nominal_contract(&CalcitTypeAnnotation::Dynamic, &nominal_slot));
  calcit::install_entry_type_slots(HashMap::from([(
    Arc::from("direct-cycle"),
    Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("direct-cycle"))),
  )]));
  assert!(contains_nominal_contract(&CalcitTypeAnnotation::TypeSlot(Arc::from(
    "direct-cycle"
  ))));
  calcit::install_entry_type_slots(HashMap::from([
    (Arc::from("cycle-a"), Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-b")))),
    (Arc::from("cycle-b"), Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-a")))),
  ]));
  assert!(contains_nominal_contract(&CalcitTypeAnnotation::TypeSlot(Arc::from("cycle-a"))));
  calcit::clear_type_slots();
  let signature = generic_relation_test_signature(vec![person_type.clone()], Arc::new(CalcitTypeAnnotation::Unit), None);
  let dynamic = calcit::DYNAMIC_TYPE.clone();
  let open_value = generic_relation_test_local("open-value", dynamic.clone());
  let scope_types = ScopeTypes::from([(Arc::from("open-value"), dynamic)]);
  let args = CalcitList::from(&[open_value][..]);

  {
    let _compat = StrictTypesGuard::new(false);
    reject_strict_dynamic_nominal_argument(
      &test_symbol("consume-person"),
      &args,
      &signature,
      &scope_types,
      "tests.dynamic-boundary",
      &CallStackList::default(),
    )
    .expect("compatibility mode should preserve the existing Dynamic boundary during migration");
  }

  let _strict = StrictTypesGuard::new(true);
  let error = reject_strict_dynamic_nominal_argument(
    &test_symbol("consume-person"),
    &args,
    &signature,
    &scope_types,
    "tests.dynamic-boundary",
    &CallStackList::default(),
  )
  .expect_err("strict mode should reject Dynamic entering a closed nominal argument");
  assert_eq!(error.code.as_deref(), Some("E_CALL_ARGUMENT_UNPROVEN"));
  assert!(error.msg.contains("open `dynamic` data at argument 1"));
  assert!(error.msg.contains("closed nominal contract `struct Person`"));
  assert!(error.msg.contains("parse-cirru-edn-as"));
  assert!(error.msg.contains("decode-map-as"));

  let open_list = CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone());
  let people = CalcitTypeAnnotation::List(person_type.clone());
  assert!(dynamic_erases_nominal_contract(&open_list, &people));
  assert!(!dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Dynamic,
    &CalcitTypeAnnotation::Number
  ));

  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let related_signature = generic_relation_test_signature(vec![generic.clone(), generic], Arc::new(CalcitTypeAnnotation::Unit), None);
  let person_value = generic_relation_test_local("person", person_type.clone());
  let related_scope = ScopeTypes::from([
    (Arc::from("open-value"), calcit::DYNAMIC_TYPE.clone()),
    (Arc::from("person"), person_type.clone()),
  ]);
  let related_args = CalcitList::from(
    &[
      generic_relation_test_local("open-value", calcit::DYNAMIC_TYPE.clone()),
      person_value,
    ][..],
  );
  let related_error = reject_strict_dynamic_nominal_argument(
    &test_symbol("same-type"),
    &related_args,
    &related_signature,
    &related_scope,
    "tests.dynamic-boundary",
    &CallStackList::default(),
  )
  .expect_err("later nominal arguments should bind generics before earlier Dynamic arguments are checked");
  assert_eq!(related_error.code.as_deref(), Some("E_CALL_ARGUMENT_UNPROVEN"));
  assert!(related_error.msg.contains("argument 1"));
  assert!(related_error.msg.contains("struct Person"));

  let box_def = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Box"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![calcit::DYNAMIC_TYPE.clone()])),
    &CalcitTypeAnnotation::Struct(box_def, Arc::new(vec![person_type.clone()])),
  ));

  let wrapper_def = Arc::new(indexed_match_enum());
  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Enum(wrapper_def.clone(), Arc::new(vec![calcit::DYNAMIC_TYPE.clone()])),
    &CalcitTypeAnnotation::Enum(wrapper_def, Arc::new(vec![person_type.clone()])),
  ));

  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::TypeRef(Arc::from("tests/Box"), Arc::new(vec![calcit::DYNAMIC_TYPE.clone()])),
    &CalcitTypeAnnotation::TypeRef(Arc::from("tests/Box"), Arc::new(vec![person_type.clone()])),
  ));

  let open_callback = generic_relation_test_signature(vec![calcit::DYNAMIC_TYPE.clone()], Arc::new(CalcitTypeAnnotation::Unit), None);
  let person_callback = generic_relation_test_signature(vec![person_type.clone()], Arc::new(CalcitTypeAnnotation::Unit), None);
  assert!(contains_nominal_contract(&CalcitTypeAnnotation::Fn(Arc::new(
    person_callback.clone()
  ))));
  // #2499: a callback that accepts Dynamic safely satisfies a Person callback
  // slot, while a Person-only callback cannot serve a Dynamic callback slot.
  assert!(!dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Fn(Arc::new(open_callback.clone())),
    &CalcitTypeAnnotation::Fn(Arc::new(person_callback.clone())),
  ));
  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Fn(Arc::new(person_callback)),
    &CalcitTypeAnnotation::Fn(Arc::new(open_callback)),
  ));
  let open_producer = generic_relation_test_signature(vec![], calcit::DYNAMIC_TYPE.clone(), None);
  let person_producer = generic_relation_test_signature(vec![], person_type.clone(), None);
  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Fn(Arc::new(open_producer)),
    &CalcitTypeAnnotation::Fn(Arc::new(person_producer)),
  ));
  assert!(contains_nominal_contract(&CalcitTypeAnnotation::TypeRef(
    Arc::from("tests/Envelope"),
    Arc::new(vec![person_type.clone()]),
  )));
  assert!(dynamic_erases_nominal_contract(
    &CalcitTypeAnnotation::Variadic(calcit::DYNAMIC_TYPE.clone()),
    &CalcitTypeAnnotation::Variadic(person_type.clone()),
  ));

  let partial_generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let partial_signature = generic_relation_test_signature(
    vec![
      Arc::new(CalcitTypeAnnotation::Map(
        partial_generic.clone(),
        Arc::new(CalcitTypeAnnotation::Number),
      )),
      partial_generic,
    ],
    Arc::new(CalcitTypeAnnotation::Unit),
    None,
  );
  let mismatched_map = Arc::new(CalcitTypeAnnotation::Map(person_type, Arc::new(CalcitTypeAnnotation::String)));
  let partial_scope = ScopeTypes::from([
    (Arc::from("bad-map"), mismatched_map.clone()),
    (Arc::from("open-value"), calcit::DYNAMIC_TYPE.clone()),
  ]);
  let partial_args = CalcitList::from(
    &[
      generic_relation_test_local("bad-map", mismatched_map),
      generic_relation_test_local("open-value", calcit::DYNAMIC_TYPE.clone()),
    ][..],
  );
  reject_strict_dynamic_nominal_argument(
    &test_symbol("partial-binding"),
    &partial_args,
    &partial_signature,
    &partial_scope,
    "tests.dynamic-boundary",
    &CallStackList::default(),
  )
  .expect("a mismatching argument must not commit its partial nominal generic binding");
}

#[test]
fn type_slot_struct_annotations_preserve_open_generic_arguments() {
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let box_def = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::new("Box"),
    fields: Arc::new(vec![EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![type_var.clone()]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let dynamic = calcit::DYNAMIC_TYPE.clone();
  let dynamic_value = generic_relation_test_local("dynamic-value", dynamic.clone());
  let value_scope = ScopeTypes::from([(Arc::from("dynamic-value"), dynamic)]);
  let box_value = CalcitStructValue {
    struct_ref: box_def.clone(),
    values: Arc::from([dynamic_value]),
  };

  let inferred = infer_struct_value_annotation(&box_value, &value_scope);
  assert!(
    matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::Struct(_, args)
        if matches!(args.as_slice(), [argument] if matches!(argument.as_ref(), CalcitTypeAnnotation::Dynamic))
    ),
    "a generic Struct value used by entry type-slots must retain its applied Dynamic argument: {inferred:?}"
  );

  let expected_box = Arc::new(CalcitTypeAnnotation::Struct(box_def, Arc::new(vec![type_var])));
  let signature = generic_relation_test_signature(vec![expected_box.clone()], expected_box, None);
  let box_local = generic_relation_test_local("box-value", inferred.clone());
  let box_scope = ScopeTypes::from([(Arc::from("box-value"), inferred)]);
  let args = CalcitList::from(&[box_local][..]);
  assert!(
    find_unproven_generic_argument(&signature, &args, &box_scope).is_none(),
    "Struct<T> should preserve Dynamic as its open payload instead of treating transport as narrowing"
  );
}

#[test]
fn catches_schema_kind_mismatch_during_preprocess() {
  let args = CalcitList::from(
    &[Calcit::Symbol {
      sym: Arc::from("a"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.schema"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    }][..],
  );

  let issues = validate_def_schema_during_preprocess(
    &CalcitSyntax::Defn,
    "tests.schema",
    "demo",
    &args,
    &fn_schema_annotation(SchemaKind::Macro, 1, false),
  );

  assert_eq!(issues.len(), 1, "expected 1 issue, got: {issues:?}");
  assert!(issues[0].contains("schema :kind is :macro but code uses defn"));
}

#[test]
fn rejects_macro_schemas_for_wasm_function_declarations() {
  let args = CalcitList::from(
    &[Calcit::Symbol {
      sym: Arc::from("a"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.schema"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    }][..],
  );

  for head in [CalcitSyntax::DefWasmExport, CalcitSyntax::DefWasmImport] {
    let issues = validate_def_schema_during_preprocess(
      &head,
      "tests.schema",
      "demo",
      &args,
      &fn_schema_annotation(SchemaKind::Macro, 1, false),
    );
    assert_eq!(issues.len(), 1, "expected one issue for {head}");
    assert!(issues[0].contains("schema :kind is :macro"));
  }
}

#[test]
fn validate_def_schema_skips_rest_binding_name() {
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("calcit.core"),
    at_def: Arc::from("include"),
  });
  let args = CalcitList::from(&[
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("base")),
      sym: Arc::from("base"),
      info: info.clone(),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
    Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("test")),
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("xs")),
      sym: Arc::from("xs"),
      info,
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
  ] as &[Calcit]);
  let schema = CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![crate::calcit::DYNAMIC_TYPE.clone()],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: Some(crate::calcit::DYNAMIC_TYPE.clone()),
    features: Arc::new(HashSet::new()),
  }));

  let issues = validate_def_schema_during_preprocess(&CalcitSyntax::Defn, "calcit.core", "include", &args, &schema);
  assert!(issues.is_empty(), "rest binding should not count as a required arg: {issues:?}");
}

#[test]
fn validate_def_schema_reports_macro_required_and_rest_mismatches() {
  let args = CalcitList::from(&[
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("args")),
      sym: Arc::from("args"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("calcit.core"),
        at_def: Arc::from("fn"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
    Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("test")),
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("body")),
      sym: Arc::from("body"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("calcit.core"),
        at_def: Arc::from("fn"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
  ] as &[Calcit]);
  let schema = CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![crate::calcit::DYNAMIC_TYPE.clone()],
    return_type: crate::calcit::DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Macro,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));

  let issues = validate_def_schema_during_preprocess(&CalcitSyntax::Defmacro, "calcit.core", "fn", &args, &schema);
  assert!(issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REST_ARGS]")), "{issues:?}");
}

#[test]
fn validate_def_schema_rejects_removed_optional_marker() {
  let args = CalcitList::from(&[
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("xs")),
      sym: Arc::from("xs"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("calcit.core"),
        at_def: Arc::from("slice"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("n")),
      sym: Arc::from("n"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("calcit.core"),
        at_def: Arc::from("slice"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
    Calcit::Symbol {
      sym: Arc::from("?"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("test"),
        at_def: Arc::from("slice"),
      }),
      location: None,
    },
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("m")),
      sym: Arc::from("m"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("calcit.core"),
        at_def: Arc::from("slice"),
      }),
      location: None,
      type_info: crate::calcit::DYNAMIC_TYPE.clone(),
    }),
  ] as &[Calcit]);

  let shape = analyze_def_schema_param_shape(&args);
  assert!(!shape.errors.is_empty(), "removed `?` marker must fail param shape validation");
}

#[test]
fn preprocess_rejects_pending_async_value_as_call_argument() {
  let signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let fn_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
  let async_name: Arc<str> = Arc::from("load-text");
  let async_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&async_name),
    sym: async_name,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.async"),
      at_def: Arc::from("main!"),
    }),
    location: Some(Arc::from(vec![4, 2])),
    type_info: fn_type,
  });
  let invocation = Calcit::from(vec![async_local]);
  let call = CalcitList::from(&[Calcit::Proc(CalcitProc::NativeStr), invocation] as &[Calcit]);

  let error = preprocess_list_call(
    &Arc::new(call),
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.async",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("pending async values must not flow into synchronous calls");
  assert_eq!(error.code.as_deref(), Some("E_ASYNC_INVOCATION_REQUIRES_AWAIT"));
  assert!(error.msg.contains("argument 1"));
}

#[test]
fn preprocess_rejects_pending_async_value_as_call_receiver() {
  let signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::String),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let fn_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
  let async_name: Arc<str> = Arc::from("load-text");
  let async_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&async_name),
    sym: async_name,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.async"),
      at_def: Arc::from("main!"),
    }),
    location: Some(Arc::from(vec![4, 2])),
    type_info: fn_type,
  });
  let pending_receiver = Calcit::from(vec![async_local]);
  let call = CalcitList::from(&[pending_receiver, Calcit::Tag(EdnTag::from("name"))] as &[Calcit]);

  let error = preprocess_list_call(
    &Arc::new(call),
    &HashSet::new(),
    &mut ScopeTypes::new(),
    "tests.async",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("pending async receivers must be awaited before postfix calls");
  assert_eq!(error.code.as_deref(), Some("E_ASYNC_INVOCATION_REQUIRES_AWAIT"));
  assert!(error.msg.contains("receiver"));
}

fn match_wildcard() -> Calcit {
  Calcit::Symbol {
    sym: Arc::from("_"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.literal-match"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  }
}

fn literal_match_form(value_type: Arc<CalcitTypeAnnotation>, patterns: Vec<Calcit>) -> (Result<Calcit, CalcitErr>, Vec<String>) {
  let x: Arc<str> = Arc::from("x");
  let value = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&x),
    sym: x.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.literal-match"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: value_type.clone(),
  });
  let mut items = vec![Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.literal-match")), value];
  items.extend(
    patterns
      .into_iter()
      .map(|pattern| Calcit::from(CalcitList::from(&[pattern, Calcit::Number(1.0)] as &[Calcit]))),
  );
  let form = Calcit::from(CalcitList::from(items.as_slice()));
  let mut scope_types: ScopeTypes = ScopeTypes::new();
  scope_types.insert(x.clone(), value_type);
  let mut scope_defs: HashSet<Arc<str>> = HashSet::new();
  scope_defs.insert(x);
  let warnings = RefCell::new(vec![]);
  let result = preprocess_expr(
    &form,
    &scope_defs,
    &mut scope_types,
    "tests.literal-match",
    &warnings,
    &CallStackList::default(),
  );
  let messages = warnings.borrow().iter().map(|w| w.message().to_string()).collect();
  (result, messages)
}

#[test]
fn literal_match_lowers_to_value_comparison() {
  let (result, warnings) = literal_match_form(
    Arc::new(CalcitTypeAnnotation::Tag),
    vec![Calcit::tag("a"), Calcit::tag("b"), match_wildcard()],
  );
  let lowered = result.expect("literal match preprocesses");
  assert!(warnings.is_empty(), "{warnings:?}");
  let Calcit::List(items) = lowered else {
    panic!("expected lowered list");
  };
  assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))));
}

#[test]
fn literal_match_warns_on_duplicate_and_mismatched_patterns() {
  let (result, warnings) = literal_match_form(
    Arc::new(CalcitTypeAnnotation::Tag),
    vec![Calcit::tag("a"), Calcit::tag("a"), Calcit::Str(Arc::from("b")), match_wildcard()],
  );
  result.expect("literal match preprocesses");
  assert!(
    warnings.iter().any(|w| w.contains("duplicated literal pattern `:a`")),
    "{warnings:?}"
  );
  assert!(
    warnings.iter().any(|w| w.contains("string pattern `|b` can never equal")),
    "{warnings:?}"
  );
}

#[test]
fn literal_match_rejects_mixing_with_enum_patterns() {
  let enum_pattern = Calcit::from(CalcitList::from(&[Calcit::tag("some")] as &[Calcit]));
  let (result, _) = literal_match_form(Arc::new(CalcitTypeAnnotation::Dynamic), vec![Calcit::tag("a"), enum_pattern]);
  let error = result.expect_err("mixed patterns are rejected");
  assert!(error.msg.contains("mixes literal patterns with enum pattern"), "{}", error.msg);
}

#[test]
fn static_type_predicate_truth_handles_concrete_nullable_and_open_types() {
  let _lock = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core snapshot");
  program::PROGRAM_CODE_DATA
    .write()
    .unwrap()
    .extend(program::extract_program_data(&core).expect("core source"));
  let sym_x: Arc<str> = Arc::from("x");
  let local_x = |ty: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym_x),
      sym: sym_x.clone(),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("test.ns"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: ty,
    })
  };
  let core_pred = |name: &str, arg: Calcit| {
    Calcit::from(vec![
      Calcit::Import(CalcitImport {
        ns: Arc::from(calcit::CORE_NS),
        def: Arc::from(name),
        info: Arc::new(ImportInfo::Core {
          at_ns: Arc::from("test.ns"),
        }),
        def_id: None,
      }),
      arg,
    ])
  };
  let type_of_eq = |arg: Calcit, kind: &str| {
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeEquals),
      Calcit::from(vec![Calcit::Proc(CalcitProc::TypeOf), arg]),
      Calcit::tag(kind),
    ])
  };

  let list_ty = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  let mut scope = ScopeTypes::new();
  scope.insert(Arc::from("x"), list_ty.clone());
  assert_eq!(
    static_type_predicate_truth(&core_pred("list?", local_x(list_ty.clone())), &scope),
    Some(true)
  );
  assert_eq!(
    static_type_predicate_truth(&core_pred("string?", local_x(list_ty.clone())), &scope),
    Some(false)
  );
  assert_eq!(
    static_type_predicate_truth(&core_pred("nil?", local_x(list_ty.clone())), &scope),
    Some(false)
  );
  assert_eq!(
    static_type_predicate_truth(&core_pred("non-nil?", local_x(list_ty.clone())), &scope),
    Some(true)
  );
  assert_eq!(
    static_type_predicate_truth(&type_of_eq(local_x(list_ty.clone()), "list"), &scope),
    Some(true)
  );
  assert_eq!(
    static_type_predicate_truth(&type_of_eq(local_x(list_ty), "string"), &scope),
    Some(false)
  );

  // Tuple shares List's runtime kind, and type-of :list must not widen Tuple to List<Dynamic>.
  let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ])));
  scope.insert(Arc::from("x"), tuple_ty.clone());
  assert_eq!(
    static_type_predicate_truth(&core_pred("list?", local_x(tuple_ty.clone())), &scope),
    Some(true)
  );
  assert_eq!(
    static_type_predicate_truth(&core_pred("map?", local_x(tuple_ty.clone())), &scope),
    Some(false)
  );
  assert!(
    extract_predicate_bindings(&type_of_eq(local_x(tuple_ty), "list"), &scope)
      .true_binding
      .is_none(),
    "type-of :list must preserve existing Tuple slots"
  );

  // Nullable(String) cannot be a List, but nil?/string? remain unknown.
  let nullable_str = Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::String)));
  scope.insert(Arc::from("x"), nullable_str.clone());
  assert_eq!(
    static_type_predicate_truth(&core_pred("list?", local_x(nullable_str.clone())), &scope),
    Some(false)
  );
  assert_eq!(
    static_type_predicate_truth(&core_pred("string?", local_x(nullable_str.clone())), &scope),
    None
  );
  assert_eq!(static_type_predicate_truth(&core_pred("nil?", local_x(nullable_str)), &scope), None);

  // Dynamic and rigid TypeVar must stay unknown; type-of :macro must not bind DynFn.
  let dynamic_ty = calcit::DYNAMIC_TYPE.clone();
  scope.insert(Arc::from("x"), dynamic_ty.clone());
  assert_eq!(
    static_type_predicate_truth(&core_pred("list?", local_x(dynamic_ty.clone())), &scope),
    None
  );
  assert!(
    extract_predicate_bindings(&type_of_eq(local_x(dynamic_ty), "macro"), &scope)
      .true_binding
      .is_none(),
    "type-of :macro must not emit a DynFn binding"
  );

  let tv_ty = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  scope.insert(Arc::from("x"), tv_ty.clone());
  assert_eq!(static_type_predicate_truth(&core_pred("list?", local_x(tv_ty)), &scope), None);
}

#[test]
fn preprocess_if_prunes_statically_unreachable_predicate_branches_without_hiding_live_errors() {
  let _lock = lock_preprocess_test_state();

  let ns = "tests.prune-impossible-pred";
  let def = "check";
  let x_sym: Arc<str> = Arc::from("x");
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let x_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&x_sym),
    sym: x_sym.clone(),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(ns),
      at_def: Arc::from(def),
    }),
    location: None,
    type_info: map_ty.clone(),
  });
  let core_pred = |proc: CalcitProc, arg: Calcit| Calcit::from(vec![Calcit::Proc(proc), arg]);
  let list_nth_x = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeListNth), x_local.clone(), Calcit::Number(0.0)]);
  let map_contains_x = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeMapContains),
    x_local.clone(),
    Calcit::Tag(EdnTag::from("a")),
  ]);

  let run_if = |cond: Calcit, then_branch: Calcit, else_branch: Calcit| -> Result<Calcit, CalcitErr> {
    let mut scope_defs = HashSet::new();
    scope_defs.insert(x_sym.clone());
    let mut scope_types = ScopeTypes::new();
    scope_types.insert(x_sym.clone(), map_ty.clone());
    let warnings = RefCell::new(vec![]);
    let call_stack = CallStackList::default();
    let args = CalcitList::from(&[cond, then_branch, else_branch][..]);
    let mut ctx = PreprocessContext {
      scope_defs: &scope_defs,
      scope_types: &mut scope_types,
      file_ns: ns,
      check_warnings: &warnings,
      call_stack: &call_stack,
      call_location: None,
    };
    let out = preprocess_if(&CalcitSyntax::If, calcit::CORE_NS, &args, &mut ctx)?;
    if let Some(first) = warnings.borrow().first() {
      return Err(CalcitErr::use_msg_stack(
        CalcitErrKind::Type,
        first.message().to_owned(),
        &call_stack,
      ));
    }
    Ok(out)
  };

  // Stale `list?` branch on a known Map is pruned while keeping the condition evaluated
  // via `CoreLet`, leaving only the `map?` branch as the result expression.
  let pruned = run_if(
    core_pred(CalcitProc::ListQuestion, x_local.clone()),
    list_nth_x.clone(),
    run_if(
      core_pred(CalcitProc::MapQuestion, x_local.clone()),
      map_contains_x,
      Calcit::Bool(false),
    )
    .expect("inner map? check succeeds"),
  )
  .expect("unreachable list? branch on known Map must be pruned");
  let Calcit::List(let_items) = &pruned else {
    panic!("expected CoreLet sequencing condition before reachable branch, got: {pruned:?}");
  };
  assert!(
    matches!(let_items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
      && matches!(let_items.get(3), Some(Calcit::List(tail)) if matches!(tail.first(), Some(Calcit::Proc(CalcitProc::NativeMapContains)))),
    "expected pruned result to sequence condition and reachable map branch, got: {pruned:?}"
  );

  // A type error in the reachable branch is still diagnosed.
  let err = run_if(core_pred(CalcitProc::MapQuestion, x_local), list_nth_x.clone(), Calcit::Bool(false))
    .expect_err("type mismatch in reachable map? branch must still fail");
  assert!(
    err.msg.contains("list") || err.code.as_deref() == Some("E_FN_ARG_TYPE_MISMATCH"),
    "unexpected reachable branch error: {err}"
  );

  // Side-effecting condition keeps both branches checked even when outcome is constant.
  let eff_cond = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit::CORE_NS)),
    Calcit::from(CalcitList::default()),
    Calcit::from(vec![Calcit::Proc(CalcitProc::GenerateId)]),
    Calcit::Bool(true),
  ]);
  run_if(eff_cond, Calcit::Bool(true), list_nth_x.clone()).expect_err("side-effecting condition must keep checking both branches");

  // Hand-written literal `if false` keeps checking the false branch.
  run_if(Calcit::Bool(false), list_nth_x, Calcit::Bool(true))
    .expect_err("hand-written literal `if false` must still check the true branch");
}

#[test]
fn case_verification_compiles_uncached_helper_with_advisories_and_restores_case_mode() {
  let _guard = lock_preprocess_test_state();
  let _drained = take_advisories();
  struct ProjectNsReset;
  impl Drop for ProjectNsReset {
    fn drop(&mut self) {
      let _ = take_advisories();
      set_project_namespaces(&HashSet::new());
    }
  }
  let _ns_reset = ProjectNsReset;

  let ns = "tests.cases-helper-advisory";
  let def = "helper-nil";
  set_project_namespaces(&HashSet::from([ns.to_owned()]));

  let core = crate::load_core_snapshot().expect("embedded core");
  let source_code = code_to_calcit(
    &Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf(def),
      Cirru::List(vec![Cirru::leaf("x")]),
      Cirru::List(vec![Cirru::leaf("nil?"), Cirru::leaf("x")]),
    ]),
    ns,
    def,
    vec![],
  )
  .expect("parse helper function");
  let schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Tag)],
    Arc::new(CalcitTypeAnnotation::Bool),
  ));

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from(def),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: source_code,
            schema,
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );
  }

  let warnings = RefCell::new(vec![]);
  let case_mode = CaseBodyVerificationScope::enter();
  assert!(in_case_body_verification());

  compile_source_def_for_snapshot(ns, def, &warnings, &CallStackList::default())
    .expect("uncached helper compilation should succeed inside case verification");
  assert!(
    in_case_body_verification(),
    "compiling an uncached helper must restore active case verification mode"
  );
  drop(case_mode);
  assert!(!in_case_body_verification());

  let advisories = take_advisories();
  assert!(
    advisories
      .iter()
      .any(|warning| warning.code() == Some(crate::snapshot::LEGACY_NIL_USAGE_ERROR) && warning.message().contains("nil?")),
    "expected uncached helper compiled inside case mode to retain E_LEGACY_NIL_USAGE, got: {advisories:?}"
  );
}

#[test]
fn try_inline_trait_call_directs_concrete_receivers_and_preserves_open_receivers() {
  let _lock = lock_preprocess_test_state();

  let ns = "tests.trait-inline";
  let show_trait = Arc::new(CalcitTrait::new_runtime(
    EdnTag::new("Show"),
    vec![EdnTag::new("render")],
    vec![Arc::new(CalcitTypeAnnotation::DynFn)],
  ));
  let method_import = Calcit::Import(CalcitImport {
    ns: Arc::from(ns),
    def: Arc::from("show-box"),
    info: Arc::new(ImportInfo::SameFile {
      at_def: Arc::from("show-box"),
    }),
    def_id: None,
  });
  let box_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("BoxShow"),
    origin: Some(show_trait.clone()),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![method_import.clone()]),
    associated_types: Arc::new(vec![]),
  });
  let mut box_def = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
  box_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
  box_def.impls = vec![box_impl];
  let concrete_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(box_def), Arc::new(vec![])));

  let make_local = |name: &str, ty: Arc<CalcitTypeAnnotation>| {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ns),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: ty,
    })
  };

  let receiver = make_local("boxed", concrete_ty.clone());
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("boxed"), concrete_ty.clone());

  let call_info = CallTypeCheckInfo {
    file_ns: ns,
    def_name: "demo",
    call_location: None,
  };
  let stack = CallStackList::default();
  let concrete_args = CalcitList::from(
    &[
      Calcit::Trait(show_trait.clone()),
      Calcit::tag("render"),
      receiver.clone(),
      Calcit::Number(2.0),
    ][..],
  );

  let inlined = try_inline_trait_call(
    &Calcit::Proc(CalcitProc::NativeTraitCall),
    &concrete_args,
    &scope_types,
    &call_info,
    &stack,
  )
  .expect("inline concrete trait call")
  .expect("concrete nominal receiver should rewrite &trait-call to direct call");
  let Calcit::List(nodes) = inlined else {
    panic!("expected direct call list, got {inlined}");
  };
  assert_eq!(nodes.first(), Some(&method_import));
  assert_eq!(nodes.get(1), Some(&receiver));
  assert_eq!(nodes.get(2), Some(&Calcit::Number(2.0)));
  assert_eq!(nodes.len(), 3);

  for (label, open_ty) in [
    ("dynamic", crate::calcit::DYNAMIC_TYPE.clone()),
    ("dyn-trait", Arc::new(CalcitTypeAnnotation::DynTrait(show_trait.clone()))),
    ("type-var", Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))),
    ("nullable", Arc::new(CalcitTypeAnnotation::Nullable(concrete_ty))),
  ] {
    let open_local = make_local(label, open_ty.clone());
    scope_types.insert(Arc::from(label), open_ty);
    let open_args = CalcitList::from(&[Calcit::Trait(show_trait.clone()), Calcit::tag("render"), open_local][..]);
    let unchanged = try_inline_trait_call(
      &Calcit::Proc(CalcitProc::NativeTraitCall),
      &open_args,
      &scope_types,
      &call_info,
      &stack,
    )
    .expect("open receiver check");
    assert!(
      unchanged.is_none(),
      "{label} receiver must remain on &trait-call dispatch, got {unchanged:?}"
    );
  }
}

#[test]
fn get_impls_from_type_resolves_qualified_enum_typeref() {
  let _lock = lock_preprocess_test_state();

  let ns = "tests.enum-typeref-impls";
  let marker_impl = Arc::new(CalcitImpl {
    name: EdnTag::new("StatusMarker"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("code")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let mut proto = CalcitStructDef::from_fields(EdnTag::from("Status"), vec![EdnTag::from("ok")]);
  proto.impls = vec![marker_impl];
  let enum_def = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(proto),
      values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
    })
    .expect("valid enum definition"),
  );

  program::PROGRAM_CODE_DATA.write().expect("open program code").insert(
    Arc::from(ns),
    program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::from([(
        Arc::from("Status"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: Calcit::EnumDef(enum_def.clone()),
          schema: crate::calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      )]),
    },
  );
  program::write_runtime_ready(ns, "Status", Calcit::EnumDef(enum_def)).expect("register enum runtime metadata");

  let enum_ref = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/Status")), Arc::new(vec![]));
  let impls = get_impls_from_type(&enum_ref).expect("enum TypeRef must resolve impls");
  assert!(
    impls.iter().any(|imp| imp.name().ref_str() == "StatusMarker"),
    "expected StatusMarker impl on enum TypeRef, got {impls:?}"
  );
}

#[test]
fn js_string_boundary_requires_js_ffi_and_js_target() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();

  let js_string_head = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("js-string"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.js-string"),
    }),
    def_id: None,
  });
  let err = require_js_ffi_feature_for_operation(
    &js_string_head,
    "tests.js-string",
    "unmarked",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("js-string without :js-ffi must be rejected in JS codegen mode");
  assert_eq!(err.code(), Some("E_JS_FFI_FEATURE_REQUIRED"));

  struct TargetGuard(Option<crate::snapshot::SnapshotTarget>);
  impl Drop for TargetGuard {
    fn drop(&mut self) {
      program::configure_entry_target(self.0);
    }
  }
  let _target = TargetGuard(program::active_entry_target());
  for target in [crate::snapshot::SnapshotTarget::Native, crate::snapshot::SnapshotTarget::Wasm] {
    program::configure_entry_target(Some(target));
    let target_err = require_js_ffi_feature_for_operation(
      &js_string_head,
      "tests.js-string",
      "native-entry",
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect_err("js-string under non-JS entry target must fail");
    assert_eq!(target_err.code(), Some("E_TARGET_MISMATCH"));

    let alias_err = require_js_string_boundary_for_resolved_reference(
      &js_string_head,
      None,
      "tests.js-string",
      "native-alias",
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect_err("aliased js-string reference under non-JS entry target must fail");
    assert_eq!(alias_err.code(), Some("E_TARGET_MISMATCH"));
  }
}

#[test]
fn js_callable_boundary_requires_js_ffi_and_js_target_and_rejects_direct_construction() {
  let _guard = lock_preprocess_test_state();
  let _feature_policy = JsFfiFeaturePolicyGuard::require();

  let js_callable_head = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("js-callable"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.js-callable"),
    }),
    def_id: None,
  });
  let err = require_js_ffi_feature_for_operation(
    &js_callable_head,
    "tests.js-callable",
    "unmarked",
    &RefCell::new(vec![]),
    &CallStackList::default(),
  )
  .expect_err("js-callable without :js-ffi must be rejected in JS codegen mode");
  assert_eq!(err.code(), Some("E_JS_FFI_FEATURE_REQUIRED"));

  struct TargetGuard(Option<crate::snapshot::SnapshotTarget>);
  impl Drop for TargetGuard {
    fn drop(&mut self) {
      program::configure_entry_target(self.0);
    }
  }
  let _target = TargetGuard(program::active_entry_target());
  for target in [crate::snapshot::SnapshotTarget::Native, crate::snapshot::SnapshotTarget::Wasm] {
    program::configure_entry_target(Some(target));
    let target_err = require_js_ffi_feature_for_operation(
      &js_callable_head,
      "tests.js-callable",
      "non-js-entry",
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect_err("js-callable under non-JS entry target must fail");
    assert_eq!(target_err.code(), Some("E_TARGET_MISMATCH"));

    let alias_err = require_js_string_boundary_for_resolved_reference(
      &js_callable_head,
      None,
      "tests.js-callable",
      "non-js-alias",
      &RefCell::new(vec![]),
      &CallStackList::default(),
    )
    .expect_err("aliased js-callable reference under non-JS entry target must fail");
    assert_eq!(alias_err.code(), Some("E_TARGET_MISMATCH"));
  }

  let callable_def = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("JsCallable"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.js-callable"),
    }),
    def_id: None,
  });
  let direct_err = reject_opaque_js_callable_construction(&callable_def, &CalcitList::default(), &CallStackList::default(), None)
    .expect_err("direct (JsCallable) construction must be rejected");
  assert!(
    direct_err.msg.contains("JsCallable is an opaque JavaScript callable handle"),
    "{direct_err}"
  );

  let raw_args = CalcitList::from(&[callable_def][..]);
  let raw_err =
    reject_opaque_js_callable_construction(&Calcit::Proc(CalcitProc::NativeStruct), &raw_args, &CallStackList::default(), None)
      .expect_err("raw (&%{} JsCallable) construction must be rejected");
  assert!(
    raw_err.msg.contains("JsCallable is an opaque JavaScript callable handle"),
    "{raw_err}"
  );
}

#[test]
fn rejects_opaque_native_async_capability_construction() {
  let capability_def = Calcit::Import(CalcitImport {
    ns: Arc::from(calcit::CORE_NS),
    def: Arc::from("NativeAsyncCapability"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.native-async-capability"),
    }),
    def_id: None,
  });
  let direct_err =
    reject_opaque_native_async_capability_construction(&capability_def, &CalcitList::default(), &CallStackList::default(), None)
      .expect_err("direct (NativeAsyncCapability) construction must be rejected");
  assert!(
    direct_err
      .msg
      .contains("NativeAsyncCapability is an opaque native async host capability handle"),
    "{direct_err}"
  );

  let raw_args = CalcitList::from(&[capability_def.clone()][..]);
  let raw_err = reject_opaque_native_async_capability_construction(
    &Calcit::Proc(CalcitProc::NativeStruct),
    &raw_args,
    &CallStackList::default(),
    None,
  )
  .expect_err("raw (&%{} NativeAsyncCapability) construction must be rejected");
  assert!(
    raw_err
      .msg
      .contains("NativeAsyncCapability is an opaque native async host capability handle"),
    "{raw_err}"
  );

  let from_map_args = CalcitList::from(&[capability_def, Calcit::Map(Default::default())][..]);
  let from_map_err = reject_opaque_native_async_capability_construction(
    &Calcit::Proc(CalcitProc::NativeStructFromMap),
    &from_map_args,
    &CallStackList::default(),
    None,
  )
  .expect_err("raw (&struct:from-map NativeAsyncCapability {}) construction must be rejected");
  assert!(
    from_map_err
      .msg
      .contains("NativeAsyncCapability is an opaque native async host capability handle"),
    "{from_map_err}"
  );
}

#[test]
fn explicit_dynamic_return_uses_fallback_location_for_unlocated_two_arg_if() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);
  let cond = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeGreaterThan),
    Calcit::Number(1.0),
    Calcit::Number(2.0),
  ]);
  let two_arg_if = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("app.main")),
    cond.clone(),
    Calcit::Number(7.0),
  ]);
  let explicit_nil_join = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("app.main")),
    cond,
    Calcit::Number(7.0),
    Calcit::Nil,
  ]);
  let owner_loc = NodeLocation::new(Arc::from("app.main"), Arc::from("probe"), Arc::new(vec![3]));
  let scope_types = ScopeTypes::new();
  let call_stack = CallStackList::default();

  let err = defn_lowering::check_function_return_nil_branch(
    &[two_arg_if],
    &CalcitTypeAnnotation::Dynamic,
    true,
    &scope_types,
    "app.main",
    &call_stack,
    Some(&owner_loc),
  )
  .expect_err("unlocated 2-arg if in explicit -> Dynamic return must report E_NIL_LITERAL_FORBIDDEN");
  assert_eq!(err.code.as_deref(), Some("E_NIL_LITERAL_FORBIDDEN"), "{err:?}");
  assert_eq!(err.location.as_deref(), Some(&owner_loc));

  defn_lowering::check_function_return_nil_branch(
    &[explicit_nil_join],
    &CalcitTypeAnnotation::Dynamic,
    true,
    &scope_types,
    "app.main",
    &call_stack,
    Some(&owner_loc),
  )
  .expect("unlocated explicit nil join in explicit -> Dynamic return must stay allowed");
}

#[test]
fn static_core_rejects_open_ref_host_annotations() {
  let _guard = lock_preprocess_test_state();
  let marked = cirru_parser::parse("Ref Dynamic (:open :host)").expect("parse schema").remove(0);
  let schema = crate::snapshot::parse_schema_annotation_for_write(&marked).expect("open ref schema parses");
  let reason = static_core::find_non_static_core_type_reason(schema.as_ref(), &mut HashSet::new())
    .expect("--static-core must reject open Ref boundary annotations");
  assert!(reason.contains("(:open host)"), "unexpected reason: {reason}");
}

#[test]
fn contextual_enum_and_map_and_callback_input_helpers_preserve_contracts() {
  let _guard = lock_preprocess_test_state();
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let tag = Arc::new(CalcitTypeAnnotation::Tag);
  let handler = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], string.clone()));
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("calcit.core"),
      at_def: Arc::from("Result"),
    }),
    location: None,
  };
  let result_def = crate::calcit::CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue::from_values(
    Arc::new(crate::calcit::CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/Result")),
      name: EdnTag::new("Result"),
      fields: Arc::new(vec![EdnTag::new("ok"), EdnTag::new("err")]),
      declaration_fields: None,
      field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
      generics: Arc::new(vec![Arc::from("T"), Arc::from("E")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![
      Calcit::List(Arc::new(CalcitList::from(&[sym("T")] as &[Calcit]))),
      Calcit::List(Arc::new(CalcitList::from(&[sym("E")] as &[Calcit]))),
    ],
  ))
  .expect("valid Result enum")
  .with_definition_ref("calcit.core", "Result");
  let expected_result = Arc::new(CalcitTypeAnnotation::Enum(
    Arc::new(result_def.clone()),
    Arc::new(vec![handler.clone(), string]),
  ));

  let ok_payload = call_lowering::contextual_enum_payload_type(Some(&expected_result), &result_def, "ok", 0)
    .expect("Result :ok payload should instantiate from offered Result");
  assert_eq!(ok_payload, handler);

  let err_expected = Arc::new(CalcitTypeAnnotation::Enum(
    Arc::new(result_def.clone()),
    Arc::new(vec![number.clone(), handler.clone()]),
  ));
  let err_payload = call_lowering::contextual_enum_payload_type(Some(&err_expected), &result_def, "err", 0)
    .expect("Result :err payload should instantiate from offered Result");
  assert_eq!(err_payload, handler);

  let offered_map = Arc::new(CalcitTypeAnnotation::Map(tag.clone(), handler.clone()));
  assert_eq!(call_lowering::resolve_offered_map_hint(Some(&offered_map)), Some((tag, handler)));

  let generic_fn = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")))],
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B"))),
  ));
  let bindings = HashMap::from([(Arc::from("A"), number.clone())]);
  let filled = call_lowering::offered_callback_inputs(Some(&bindings), Some(&generic_fn))
    .expect("offered bindings fill callback input generics while preserving return pattern");
  let CalcitTypeAnnotation::Fn(filled_sig) = filled.as_ref() else {
    panic!("expected Fn");
  };
  assert_eq!(filled_sig.arg_types, vec![number]);
  assert!(
    matches!(filled_sig.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "B"),
    "return contract must stay untouched so strict return proofs are not weakened"
  );
}

#[test]
fn special_js_intrinsic_signature_and_call_inference_stay_consistent() {
  assert!(special_js_intrinsic_signature("new").is_none());
  assert!(special_js_intrinsic_signature("range").is_none());

  let ns = "tests.js-intrinsics";
  let symbol = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(ns),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };
  let mut scope = ScopeTypes::new();
  scope.insert(
    Arc::from("items"),
    Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())),
  );

  for name in ["js-array", "&js-object"] {
    let shared = special_js_intrinsic_signature(name).expect("intrinsic signature should exist");
    let sig = shared.as_function().expect("intrinsic signature should be Fn");
    assert!(sig.arg_types.is_empty());
    assert!(matches!(sig.rest_type.as_deref(), Some(CalcitTypeAnnotation::Dynamic)));
    assert!(matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::JsObject));

    let fixed_call = Calcit::from(vec![symbol(name), Calcit::Number(1.0)]);
    let fixed_ty = infer_type_from_expr(&fixed_call, &scope).expect("fixed intrinsic call should infer JsObject");
    assert!(matches!(fixed_ty.as_ref(), CalcitTypeAnnotation::JsObject), "{name}: {fixed_ty:?}");

    let spread_call = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from(ns)),
      symbol(name),
      Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from(ns)),
      symbol("items"),
    ]);
    let spread_ty = infer_type_from_expr(&spread_call, &scope).expect("spread intrinsic call should infer JsObject");
    assert!(
      matches!(spread_ty.as_ref(), CalcitTypeAnnotation::JsObject),
      "{name}: {spread_ty:?}"
    );
  }

  let number = Arc::new(CalcitTypeAnnotation::Number);
  scope.insert(
    Arc::from("js-array"),
    Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Variadic(number.clone()))],
      number.clone(),
    )),
  );
  scope.insert(Arc::from("nums"), Arc::new(CalcitTypeAnnotation::List(number)));
  let shadowed = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("js-array")),
    sym: Arc::from("js-array"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(ns),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: calcit::DYNAMIC_TYPE.clone(),
  });
  let shadowed_call = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from(ns)),
    shadowed,
    Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from(ns)),
    symbol("nums"),
  ]);
  let shadowed_ty = infer_type_from_expr(&shadowed_call, &scope).expect("shadowed local spread should use local contract");
  assert!(matches!(shadowed_ty.as_ref(), CalcitTypeAnnotation::Number));
}

#[test]
fn generic_arg_preprocess_order_defers_contextual_tags_only_when_concrete_peer_shares_generic() {
  let t: Arc<str> = Arc::from("T");
  let u: Arc<str> = Arc::from("U");
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(t.clone()));
  let u_var = Arc::new(CalcitTypeAnnotation::TypeVar(u.clone()));
  let empty_bindings = HashMap::new();
  let empty_defs = HashSet::new();
  let empty_types = ScopeTypes::default();
  let concrete = Calcit::Number(1.0);
  let tag_red = Calcit::tag("red");
  let tag_blue = Calcit::tag("blue");

  // `= :red (Color :red)` (variadic rest parameter `T (& T)`): concrete arg 1 runs before contextual arg 0.
  let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
    &CalcitList::from(&[tag_red.clone(), concrete.clone()] as &[Calcit]),
    std::slice::from_ref(&t),
    std::slice::from_ref(&t_var),
    Some(&t_var),
    &empty_bindings,
    true,
    &empty_defs,
    &empty_types,
  );
  assert_eq!(order, vec![1, 0]);
  assert!(reordered);

  // `= (Color :red) :red`: already in Pass 1 / Pass 2 order.
  let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
    &CalcitList::from(&[concrete.clone(), tag_red.clone()] as &[Calcit]),
    std::slice::from_ref(&t),
    std::slice::from_ref(&t_var),
    Some(&t_var),
    &empty_bindings,
    true,
    &empty_defs,
    &empty_types,
  );
  assert_eq!(order, vec![0, 1]);
  assert!(!reordered);

  // `= :red :blue`: no concrete peer shares `T`, so plain tags stay in source order.
  let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
    &CalcitList::from(&[tag_red.clone(), tag_blue.clone()] as &[Calcit]),
    std::slice::from_ref(&t),
    std::slice::from_ref(&t_var),
    Some(&t_var),
    &empty_bindings,
    true,
    &empty_defs,
    &empty_types,
  );
  assert_eq!(order, vec![0, 1]);
  assert!(!reordered);

  // `= :red :blue (Color :red)`: variadic arg 2 runs before both contextual tags.
  let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
    &CalcitList::from(&[tag_red.clone(), tag_blue, concrete.clone()] as &[Calcit]),
    std::slice::from_ref(&t),
    &[t_var.clone(), Arc::new(CalcitTypeAnnotation::Variadic(t_var.clone()))],
    None,
    &empty_bindings,
    true,
    &empty_defs,
    &empty_types,
  );
  assert_eq!(order, vec![2, 0, 1]);
  assert!(reordered);

  // `foldl xs :red (fn (acc x) ...)`: callback parameter does NOT defer the tag seed.
  let callback_param = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![u_var.clone(), t_var.clone()],
    u_var.clone(),
  ));
  let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
    &CalcitList::from(&[concrete.clone(), tag_red, concrete] as &[Calcit]),
    &[t, u],
    &[Arc::new(CalcitTypeAnnotation::List(t_var)), u_var, callback_param],
    None,
    &empty_bindings,
    true,
    &empty_defs,
    &empty_types,
  );
  assert_eq!(order, vec![0, 1, 2]);
  assert!(!reordered);
}

#[test]
fn generic_arg_preprocess_order_defers_generic_constructors_with_contextual_payloads() {
  let t: Arc<str> = Arc::from("T");
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(t.clone()));
  let empty_bindings = HashMap::new();
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.ctor-order"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  };

  let parse_enum = |src: &str| {
    let parsed = cirru_parser::parse(src).expect("parse enum");
    let code = code_to_calcit(&parsed[0], "tests.ctor-order", "demo", vec![]).expect("to calcit");
    match calcit::type_annotation::resolve_type_def_from_code(&code).expect("enum def") {
      Calcit::EnumDef(def) => def,
      other => panic!("expected EnumDef, got {other:?}"),
    }
  };
  let color_enum = parse_enum("defenum Color (:red) (:green)");
  let box_enum = parse_enum("defenum BoxEnum (:generics T) (:val T) (:empty)");
  let mut box_struct_def = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![EdnTag::new("val")]);
  box_struct_def.field_types = Arc::new(vec![t_var.clone()]);
  box_struct_def.generics = Arc::new(vec![t.clone()]);
  let box_struct = Arc::new(box_struct_def);

  let mut swatch_struct_def = CalcitStructDef::from_fields(EdnTag::new("Swatch"), vec![EdnTag::new("color")]);
  swatch_struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Enum(color_enum.clone(), Arc::new(vec![])))]);
  let swatch_struct = Arc::new(swatch_struct_def);

  let mut scope_defs = HashSet::new();
  let mut scope_types = ScopeTypes::default();
  for (name, ty) in [
    ("Color", Arc::new(CalcitTypeAnnotation::EnumDef(color_enum))),
    ("BoxEnum", Arc::new(CalcitTypeAnnotation::EnumDef(box_enum))),
    ("Box", Arc::new(CalcitTypeAnnotation::StructDef(box_struct))),
    ("Swatch", Arc::new(CalcitTypeAnnotation::StructDef(swatch_struct))),
  ] {
    let key: Arc<str> = Arc::from(name);
    scope_defs.insert(key.clone());
    scope_types.insert(key, ty);
  }

  let color_red = Calcit::from(vec![sym("Color"), Calcit::tag("red")]);
  let some_tag = Calcit::from(vec![sym("Some"), Calcit::tag("red")]);
  let some_color = Calcit::from(vec![sym("Some"), color_red.clone()]);
  let result_ok_tag = Calcit::from(vec![sym("Result"), Calcit::tag("ok"), Calcit::tag("red")]);
  let result_ok_color = Calcit::from(vec![sym("Result"), Calcit::tag("ok"), color_red.clone()]);
  let result_err_tag = Calcit::from(vec![sym("Result"), Calcit::tag("err"), Calcit::tag("red")]);
  let result_err_color = Calcit::from(vec![sym("Result"), Calcit::tag("err"), color_red.clone()]);
  let option_none = Calcit::from(vec![sym("Option"), Calcit::tag("none")]);
  let some_empty_list = Calcit::from(vec![sym("Some"), Calcit::from(vec![sym("[]")])]);
  let some_color_list = Calcit::from(vec![sym("Some"), Calcit::from(vec![sym("[]"), color_red.clone()])]);
  let box_enum_tag = Calcit::from(vec![sym("BoxEnum"), Calcit::tag("val"), Calcit::tag("red")]);
  let box_enum_color = Calcit::from(vec![sym("BoxEnum"), Calcit::tag("val"), color_red.clone()]);
  let box_struct_tag = Calcit::from(vec![sym("Box"), Calcit::tag("val"), Calcit::tag("red")]);
  let box_struct_color = Calcit::from(vec![sym("Box"), Calcit::tag("val"), color_red.clone()]);
  let swatch_tag = Calcit::from(vec![sym("Swatch"), Calcit::tag("color"), Calcit::tag("red")]);

  for (lhs, rhs, expected_order, expected_reordered) in [
    (some_tag.clone(), some_color.clone(), vec![1, 0], true),
    (some_color.clone(), some_tag.clone(), vec![0, 1], false),
    (some_tag.clone(), some_tag, vec![0, 1], false),
    (result_ok_tag, result_ok_color, vec![1, 0], true),
    (result_err_tag, result_err_color, vec![1, 0], true),
    (option_none, some_color.clone(), vec![1, 0], true),
    (sym("None"), some_color, vec![1, 0], true),
    (some_empty_list, some_color_list, vec![1, 0], true),
    (box_enum_tag, box_enum_color, vec![1, 0], true),
    (box_struct_tag, box_struct_color, vec![1, 0], true),
    // Non-generic constructors already know their own payload/field types and are not deferred.
    (swatch_tag.clone(), swatch_tag, vec![0, 1], false),
    (color_red, Calcit::tag("red"), vec![0, 1], false),
  ] {
    let (order, reordered) = call_lowering::compute_generic_arg_preprocess_order(
      &CalcitList::from(&[lhs, rhs] as &[Calcit]),
      std::slice::from_ref(&t),
      std::slice::from_ref(&t_var),
      Some(&t_var),
      &empty_bindings,
      true,
      &scope_defs,
      &scope_types,
    );
    assert_eq!(order, expected_order);
    assert_eq!(reordered, expected_reordered);
  }
}

#[test]
fn native_core_macro_lowerers_record_native_fast_path_metrics() {
  let _program_guard = lock_preprocess_test_state();
  let _cache_guard = runner::macro_cache::TEST_LOCK.lock().expect("serialize macro metrics");
  let ns = "tests.native-core-macros-metrics";
  let def = "exercise-macros";
  let core = crate::load_core_snapshot().expect("embedded core");

  let parsed_cirru = cirru_parser::parse(
    r#"
defn exercise-macros (flag x)
  let
      c $ cond
        flag $ -> x (&+ 2) (&* 3)
        true $ ->> x (&- 10) (&+ 1)
      side $ ref 0
      _w1 $ when flag (reset! side 1) 99
      _w2 $ when-not flag (reset! side 2) 88
      _i2 $ if-not flag (reset! side 3)
      branch $ if-not flag 10 20
      r $ let?
          a $ Result :ok c
          _ $ Result :ok branch
          b $ Result :ok $ deref side
        Result :ok $ &+ a b
      o $ let-some?
          m $ Some branch
          _ $ Some 0
        Some $ &+ m 5
    [] r o
"#,
  )
  .expect("parse Cirru snippet");
  let source_code = code_to_calcit(&parsed_cirru[0], ns, def, vec![]).expect("convert Cirru to Calcit");
  let schema = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::Number)],
    calcit::DYNAMIC_TYPE.clone(),
  ));

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from(def),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: source_code,
            schema,
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );
  }

  // Pre-warm core definitions so metrics and warnings isolate the target function.
  let warmup_warnings = RefCell::new(vec![]);
  for core_def in [
    calcit::BUILTIN_IMPLS_ENTRY,
    "cond",
    "->",
    "->>",
    "when",
    "when-not",
    "if-not",
    "let?",
    "let-some?",
    "Result",
    "Option",
    "Some",
    "ref",
    "deref",
  ] {
    ensure_ns_def_compiled(calcit::CORE_NS, core_def, &warmup_warnings, &CallStackList::default())
      .expect("warm core helper definition");
  }

  runner::macro_metrics::reset(true);
  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()).expect("compile exercise-macros");
  let report_str = runner::macro_metrics::report_json().expect("serialize macro metrics");
  runner::macro_metrics::reset(false);
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == ns)
    .cloned()
    .collect();
  assert!(project_warnings.is_empty(), "unexpected warnings: {project_warnings:?}");

  let report: serde_json::Value = serde_json::from_str(&report_str).expect("parse macro metrics JSON");
  for macro_name in [
    "calcit.core/cond",
    "calcit.core/->",
    "calcit.core/->>",
    "calcit.core/when",
    "calcit.core/when-not",
    "calcit.core/if-not",
    "calcit.core/let?",
    "calcit.core/let-some?",
  ] {
    let entry = &report["macros"][macro_name];
    let expansions = entry["expansions"].as_u64().unwrap_or(0);
    assert!(expansions >= 1, "expected {macro_name} to record expansions, got: {entry}");
    assert_eq!(
      entry["cacheBypasses"]["native-fast-path"].as_u64(),
      Some(expansions),
      "expected {macro_name} to take native-fast-path on every expansion, got: {entry}"
    );
    assert_eq!(
      entry["generalEvaluatorFallbacks"].as_u64(),
      Some(0),
      "expected {macro_name} to have zero evaluator fallbacks, got: {entry}"
    );
  }

  let fn_val = runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default()).expect("evaluate exercise-macros");
  let Calcit::Fn { info: fn_info, .. } = fn_val else {
    panic!("expected compiled function, got {fn_val:?}");
  };
  let out_true =
    runner::run_fn(&[Calcit::Bool(true), Calcit::Number(4.0)], &fn_info, &CallStackList::default()).expect("execute true branch");
  assert_eq!(out_true.lisp_str(), "((%:: 'Result :ok 19) (%:: 'Option :some 25))");
  let out_false =
    runner::run_fn(&[Calcit::Bool(false), Calcit::Number(4.0)], &fn_info, &CallStackList::default()).expect("execute false branch");
  assert_eq!(out_false.lisp_str(), "((%:: 'Result :ok 10) (%:: 'Option :some 15))");
}

#[test]
fn native_core_macro_lowerers_fall_back_on_malformed_or_spread_shapes() {
  let file_ns = "tests.native-core-macros-fallback";
  let spread = Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from(file_ns));
  let unquote = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from(file_ns)),
    test_symbol("x"),
  ]);

  // `cond`: empty, non-pair, or missing final `true` falls back to None.
  assert!(try_lower_core_macro("cond", &CalcitList::default(), file_ns).is_none());
  assert!(try_lower_core_macro("cond", &CalcitList::from(&[Calcit::Number(1.0)] as &[Calcit]), file_ns).is_none());
  let missing_true_clause = Calcit::from(vec![test_symbol("flag"), Calcit::Number(1.0)]);
  assert!(try_lower_core_macro("cond", &CalcitList::from(&[missing_true_clause] as &[Calcit]), file_ns).is_none());
  let spread_cond = CalcitList::from(&[spread.clone(), test_symbol("clauses")] as &[Calcit]);
  assert!(try_lower_core_macro("cond", &spread_cond, file_ns).is_none());

  // `->` and `->>`: empty list step, non-step literal, or unquote step falls back to None.
  let empty_step = Calcit::from(CalcitList::default());
  for thread_macro in ["->", "->>"] {
    assert!(try_lower_core_macro(thread_macro, &CalcitList::default(), file_ns).is_none());
    assert!(
      try_lower_core_macro(
        thread_macro,
        &CalcitList::from(&[Calcit::Number(1.0), empty_step.clone()] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
    assert!(
      try_lower_core_macro(
        thread_macro,
        &CalcitList::from(&[Calcit::Number(1.0), Calcit::Number(2.0)] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
    assert!(
      try_lower_core_macro(
        thread_macro,
        &CalcitList::from(&[Calcit::Number(1.0), unquote.clone()] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
  }

  // `when`, `when-not`, `if-not`: invalid arities or top-level spread fall back to None.
  for cond_macro in ["when", "when-not"] {
    assert!(try_lower_core_macro(cond_macro, &CalcitList::from(&[Calcit::Bool(true)] as &[Calcit]), file_ns).is_none());
    assert!(
      try_lower_core_macro(
        cond_macro,
        &CalcitList::from(&[Calcit::Bool(true), spread.clone(), test_symbol("body")] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
  }
  assert!(try_lower_core_macro("if-not", &CalcitList::from(&[Calcit::Bool(true)] as &[Calcit]), file_ns).is_none());
  assert!(
    try_lower_core_macro(
      "if-not",
      &CalcitList::from(&[Calcit::Bool(true), Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)] as &[Calcit]),
      file_ns,
    )
    .is_none()
  );

  // `let?` and `let-some?`: non-list pairs, 1-element binding, or non-symbol binder fall back to None.
  for early_macro in ["let?", "let-some?"] {
    assert!(
      try_lower_core_macro(
        early_macro,
        &CalcitList::from(&[test_symbol("not-a-list"), Calcit::Number(1.0)] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
    let malformed_pair = Calcit::from(vec![Calcit::from(vec![test_symbol("only-one")])]);
    assert!(
      try_lower_core_macro(
        early_macro,
        &CalcitList::from(&[malformed_pair, Calcit::Number(1.0)] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
    let non_symbol_binder = Calcit::from(vec![Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0)])]);
    assert!(
      try_lower_core_macro(
        early_macro,
        &CalcitList::from(&[non_symbol_binder, Calcit::Number(1.0)] as &[Calcit]),
        file_ns,
      )
      .is_none()
    );
  }
}

#[test]
fn let_try_and_let_some_preserve_lexical_hygiene_under_local_and_core_shadowing() {
  let _guard = lock_preprocess_test_state();
  let ns = "tests.native-core-macros-hygiene";
  let core = crate::load_core_snapshot().expect("embedded core");

  // 1. Caller shadows `v`, `ok`, `err`, `res`, plus adversarial `%calcit$hyg$...` locals,
  //    AND shadows `Option`, `Result`, `match`, `if` via enum pattern bindings!
  let shadow_snippets = [
    (
      "Carrier",
      "defenum Carrier (:pack Number Number Number Number)",
      calcit::DYNAMIC_TYPE.clone(),
    ),
    (
      "make-ok",
      "defn make-ok (n)\n  Result :ok n",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        calcit::DYNAMIC_TYPE.clone(),
      )),
    ),
    (
      "make-err",
      "defn make-err (msg)\n  Result :err msg",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        calcit::DYNAMIC_TYPE.clone(),
      )),
    ),
    (
      "make-some",
      "defn make-some (n)\n  Option :some n",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        calcit::DYNAMIC_TYPE.clone(),
      )),
    ),
    (
      "make-none",
      "defn make-none ()\n  Option :none",
      Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], calcit::DYNAMIC_TYPE.clone())),
    ),
    (
      // Same-file definition literally named `Result` to test that `let?` inside `Result`
      // still constructs `calcit.core/Result` rather than recursing into `at_def`!
      "Result",
      r#"
defn Result (fail?)
  let
      v 10
      ok 20
      err 30
      res 40
      %calcit$hyg$let_try_err__1 50
      %calcit$hyg$let_try_unused__1 60
    match (Carrier :pack 1 2 3 4)
      (:pack Option Result match if)
        let?
            a $ make-ok v
            _ $ if-not fail? (make-ok ok) (make-err |boom)
            b $ make-ok $ &+ err res
          make-ok $ &+ (&+ a b) (&+ (&+ %calcit$hyg$let_try_err__1 %calcit$hyg$let_try_unused__1) (&+ Option (&+ Result (&+ match if))))
"#,
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool)],
        calcit::DYNAMIC_TYPE.clone(),
      )),
    ),
    (
      // Same-file definition literally named `Option` to test that `let-some?` inside `Option`
      // still constructs `calcit.core/Option` even when `Option`, `Result`, `match`, `v`, `ok`, `err`, `res` are shadowed!
      "Option",
      r#"
defn Option (missing?)
  let
      v 5
      ok 6
      err 7
      res 8
      %calcit$hyg$let_some_unused__1 9
    match (Carrier :pack 10 20 30 40)
      (:pack Option Result match if)
        let-some?
            a $ make-some v
            _ $ if-not missing? (make-some ok) (make-none)
            b $ make-some $ &+ err res
          make-some $ &+ (&+ a b) (&+ %calcit$hyg$let_some_unused__1 (&+ Option (&+ Result (&+ match if))))
"#,
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool)],
        calcit::DYNAMIC_TYPE.clone(),
      )),
    ),
  ];

  let mut defs = HashMap::new();
  for (name, snippet, schema) in shadow_snippets {
    let parsed = cirru_parser::parse(snippet).expect("parse hygiene snippet");
    let code = code_to_calcit(&parsed[0], ns, name, vec![]).expect("code_to_calcit");
    defs.insert(
      Arc::from(name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema,
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
  }

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs,
      },
    );
  }

  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for name in ["Carrier", "make-ok", "make-err", "make-some", "make-none", "Result", "Option"] {
    ensure_ns_def_compiled(ns, name, &warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("expected {ns}/{name} to compile cleanly without hygiene collision: {err}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == ns)
    .cloned()
    .collect();
  assert!(project_warnings.is_empty(), "unexpected hygiene warnings: {project_warnings:?}");

  let result_fn = runner::evaluate_symbol_from_program("Result", ns, None, &CallStackList::default()).expect("eval Result def");
  let Calcit::Fn { info: result_fn_info, .. } = result_fn else {
    panic!("expected Fn for Result def");
  };
  // 10 + (30 + 40) + (50 + 60) + (1 + 2 + 3 + 4) = 200
  let ok_val = runner::run_fn(&[Calcit::Bool(false)], &result_fn_info, &CallStackList::default()).expect("run Result(false)");
  assert_eq!(ok_val.lisp_str(), "(%:: 'Result :ok 200)");
  let err_val = runner::run_fn(&[Calcit::Bool(true)], &result_fn_info, &CallStackList::default()).expect("run Result(true)");
  assert_eq!(err_val.lisp_str(), "(%:: 'Result :err |boom)");

  let option_fn = runner::evaluate_symbol_from_program("Option", ns, None, &CallStackList::default()).expect("eval Option def");
  let Calcit::Fn { info: option_fn_info, .. } = option_fn else {
    panic!("expected Fn for Option def");
  };
  // 5 + (7 + 8) + 9 + (10 + 20 + 30 + 40) = 129
  let some_val = runner::run_fn(&[Calcit::Bool(false)], &option_fn_info, &CallStackList::default()).expect("run Option(false)");
  assert_eq!(some_val.lisp_str(), "(%:: 'Option :some 129)");
  let none_val = runner::run_fn(&[Calcit::Bool(true)], &option_fn_info, &CallStackList::default()).expect("run Option(true)");
  assert_eq!(none_val.lisp_str(), "(%:: 'Option :none)");
}

#[test]
fn native_core_macro_lowerers_preserve_exact_source_node_locations_on_type_errors() {
  let _guard = lock_preprocess_test_state();
  let ns = "tests.native-core-macros-locations";
  let core = crate::load_core_snapshot().expect("embedded core");

  let cases: &[(&str, &str, CalcitTypeAnnotation, &str, &[u16])] = &[
    // `cond`: `bad` (String) passed to `only-num` inside branch 0 (`[3, 1, 1, 1]`).
    (
      "bad-cond",
      "defn bad-cond (flag bad)\n  cond\n    flag (only-num bad)\n    true 0",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Number),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 1, 1, 1],
    ),
    // `->`: `bad` (String) threaded as first arg into `(add-two 1)` (`[3, 1]`).
    (
      "bad-thread-first",
      "defn bad-thread-first (bad)\n  -> bad (add-two 1)",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::String)], Arc::new(CalcitTypeAnnotation::Number)),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 1],
    ),
    // `->>`: compound step `(add-two |wrong)` in `(->> n (add-two |wrong))` reports step coordinate `[3, 2]`.
    (
      "bad-thread-last",
      "defn bad-thread-last (n)\n  ->> n (add-two |wrong)",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Number)),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 2],
    ),
    // `let?`: `bad` (String) passed to `only-num` inside `(Result :ok (only-num bad))` (`[3, 1, 1, 1, 2, 1]`).
    (
      "bad-let-try",
      "defn bad-let-try (bad)\n  let?\n      a (Result :ok 1)\n      b (Result :ok (only-num bad))\n    Result :ok (&+ a b)",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::String)], calcit::DYNAMIC_TYPE.clone()),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 1, 1, 1, 2, 1],
    ),
    // `let-some?`: `bad` (String) passed to `only-num` inside body (`[3, 2, 1, 1]`).
    (
      "bad-let-some",
      "defn bad-let-some (bad)\n  let-some?\n      a (Some 1)\n    Some (only-num bad)",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::String)], calcit::DYNAMIC_TYPE.clone()),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 2, 1, 1],
    ),
    // `cond` condition expression: `bad` (String) inside condition `(&= (only-num bad) 0)` (`[3, 1, 0, 1, 1]`).
    (
      "bad-cond-condition",
      "defn bad-cond-condition (bad)\n  cond\n    (&= (only-num bad) 0) 1\n    true 0",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::String)], Arc::new(CalcitTypeAnnotation::Number)),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 1, 0, 1, 1],
    ),
    // `when`, `when-not`, `if-not`: `bad` (String) inside guarded body preserves `[3, 2, 1]`.
    (
      "bad-when",
      "defn bad-when (flag bad)\n  when flag (only-num bad)",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 2, 1],
    ),
    (
      "bad-when-not",
      "defn bad-when-not (flag bad)\n  when-not flag (only-num bad)",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 2, 1],
    ),
    (
      "bad-if-not",
      "defn bad-if-not (flag bad)\n  if-not flag (only-num bad) 0",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Number),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      &[3, 2, 1],
    ),
  ];

  let mut defs = HashMap::new();
  for (helper_name, helper_src, helper_schema) in [
    (
      "only-num",
      "defn only-num (x)\n  &+ x 1",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Number)),
    ),
    (
      "add-two",
      "defn add-two (a b)\n  &+ a b",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)],
        Arc::new(CalcitTypeAnnotation::Number),
      ),
    ),
  ] {
    let parsed = cirru_parser::parse(helper_src).expect("parse helper");
    let code = code_to_calcit(&parsed[0], ns, helper_name, vec![]).expect("code_to_calcit helper");
    defs.insert(
      Arc::from(helper_name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema: Arc::new(helper_schema),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
  }

  for &(def_name, snippet, ref schema, _, _) in cases {
    let parsed = cirru_parser::parse(snippet).expect("parse case");
    let code = code_to_calcit(&parsed[0], ns, def_name, vec![]).expect("code_to_calcit case");
    defs.insert(
      Arc::from(def_name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema: Arc::new(schema.clone()),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
  }

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs,
      },
    );
  }

  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let helper_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(ns, "only-num", &helper_warnings, &CallStackList::default()).expect("compile only-num");
  ensure_ns_def_compiled(ns, "add-two", &helper_warnings, &CallStackList::default()).expect("compile add-two");
  assert!(helper_warnings.borrow().iter().all(|w| w.location().ns.as_ref() != ns));

  for &(def_name, _, _, expected_code, expected_coord) in cases {
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(ns, def_name, &warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("expected warning collection for {def_name}, got fatal err: {err}"));
    let collected = warnings.borrow();
    let matching = collected
      .iter()
      .find(|w| w.location().ns.as_ref() == ns && w.code() == Some(expected_code))
      .unwrap_or_else(|| panic!("expected {expected_code} in {ns}/{def_name}, got: {collected:?}"));
    assert_eq!(matching.location().ns.as_ref(), ns, "{def_name} location ns");
    assert_eq!(matching.location().def.as_ref(), def_name, "{def_name} location def");
    assert_eq!(
      matching.location().coord.as_slice(),
      expected_coord,
      "{def_name} expected exact NodeLocation coord {expected_coord:?}, got {:?}",
      matching.location()
    );
  }

  // Empty-pair `let? () 123` and `let-some? () 123` still enforce their `Expr<Result<T, E>>` /
  // `Expr<Option<T>>` expansion contracts via `validate_macro_expansion_result`.
  for (empty_def, empty_src) in [
    ("bad-empty-let-try", "defn bad-empty-let-try ()\n  let? () 123"),
    ("bad-empty-let-some", "defn bad-empty-let-some ()\n  let-some? () 123"),
  ] {
    let parsed = cirru_parser::parse(empty_src).expect("parse empty-pair case");
    let code = code_to_calcit(&parsed[0], ns, empty_def, vec![]).expect("code_to_calcit empty-pair case");
    program::PROGRAM_CODE_DATA
      .write()
      .expect("open program code")
      .get_mut(ns)
      .expect("test ns")
      .defs
      .insert(
        Arc::from(empty_def),
        program::ProgramDefEntry {
          tags: Default::default(),
          code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      );
    let err = ensure_ns_def_compiled(ns, empty_def, &RefCell::new(vec![]), &CallStackList::default())
      .expect_err("empty-pair let?/let-some? returning Number must fail expansion contract");
    assert_eq!(err.code.as_deref(), Some("E_MACRO_CONTRACT"));
  }
}

#[test]
fn replacement_core_macro_definition_uses_evaluator_instead_of_native_lowerer() {
  let _program_guard = lock_preprocess_test_state();
  let _cache_guard = runner::macro_cache::TEST_LOCK.lock().expect("serialize macro metrics");
  let ns = "tests.replacement-core-macro";
  let def = "caller";
  let core = crate::load_core_snapshot().expect("embedded core");

  let replacement_arrow = cirru_parser::parse("defmacro -> (base & xs)\n  quote 99").expect("parse replacement ->");
  let replacement_code = code_to_calcit(&replacement_arrow[0], calcit::CORE_NS, "->", vec![]).expect("convert replacement ->");

  let caller_cirru = cirru_parser::parse("defn caller ()\n  [] (-> 1 (&+ 2)) (->> 1 (&+ 2))").expect("parse caller");
  let caller_code = code_to_calcit(&caller_cirru[0], ns, def, vec![]).expect("convert caller");

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code
      .get_mut(calcit::CORE_NS)
      .expect("calcit.core file")
      .defs
      .get_mut("->")
      .expect("calcit.core/-> entry")
      .code = replacement_code;
    program_code.insert(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from(def),
          program::ProgramDefEntry {
            tags: Default::default(),
            code: caller_code,
            schema: calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );
  }

  let warmup_warnings = RefCell::new(vec![]);
  for core_def in [calcit::BUILTIN_IMPLS_ENTRY, "->", "->>"] {
    ensure_ns_def_compiled(calcit::CORE_NS, core_def, &warmup_warnings, &CallStackList::default()).expect("compile core macro def");
  }

  runner::macro_metrics::reset(true);
  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()).expect("compile caller");
  let report_str = runner::macro_metrics::report_json().expect("serialize macro metrics");
  runner::macro_metrics::reset(false);

  let report: serde_json::Value = serde_json::from_str(&report_str).expect("parse macro metrics JSON");
  assert!(
    report["macros"]["calcit.core/->"]["cacheBypasses"]["native-fast-path"].is_null(),
    "modified calcit.core/-> must not take native-fast-path: {}",
    report["macros"]["calcit.core/->"]
  );
  assert_eq!(
    report["macros"]["calcit.core/->>"]["cacheBypasses"]["native-fast-path"].as_u64(),
    Some(1),
    "untouched calcit.core/->> in same snapshot should retain native-fast-path: {}",
    report["macros"]["calcit.core/->>"]
  );

  let fn_val = runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default()).expect("evaluate caller");
  let Calcit::Fn { info: fn_info, .. } = fn_val else {
    panic!("expected Fn for caller");
  };
  let result = runner::run_fn(&[], &fn_info, &CallStackList::default()).expect("run caller");
  assert_eq!(result.lisp_str(), "(99 3)");
}

#[test]
fn wildcard_bindings_in_let_some_and_let_try_emit_ignored_payload_patterns_without_lexical_shadowing() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.wildcard-ignored-pattern";

  // 1. Direct AST check: wildcard `_` lowers to `(:some _)` and `(:ok _)` without generating a binder symbol.
  let wildcard_pairs = Calcit::from(vec![Calcit::from(vec![test_symbol("_"), test_symbol("rhs")])]);
  let args = CalcitList::from(&[wildcard_pairs, test_symbol("body")] as &[Calcit]);

  let lowered_some = try_lower_core_let_some_macro(&args, file_ns).expect("lower let-some? wildcard");
  let Calcit::List(some_match) = lowered_some else {
    panic!("expected match list for let-some?");
  };
  let Some(Calcit::List(some_branch)) = some_match.get(2) else {
    panic!("expected (:some _) branch");
  };
  let Some(Calcit::List(some_pattern)) = some_branch.first() else {
    panic!("expected (:some _) pattern");
  };
  assert!(
    matches!(some_pattern.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_"),
    "expected ignored payload `_` in (:some _), got: {some_pattern:?}"
  );

  let lowered_try = try_lower_core_let_try_macro(&args, file_ns).expect("lower let? wildcard");
  let Calcit::List(try_match) = lowered_try else {
    panic!("expected match list for let?");
  };
  let Some(Calcit::List(ok_branch)) = try_match.get(2) else {
    panic!("expected (:ok _) branch");
  };
  let Some(Calcit::List(ok_pattern)) = ok_branch.first() else {
    panic!("expected (:ok _) pattern");
  };
  assert!(
    matches!(ok_pattern.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_"),
    "expected ignored payload `_` in (:ok _), got: {ok_pattern:?}"
  );

  // 2. End-to-end macro-introduced identifier test: a macro expanding inside the continuation body
  //    to an outer `%calcit$hyg$let_some_unused__1` or outer `_` sees the outer binding (never the discarded payload).
  let core = crate::load_core_snapshot().expect("embedded core");
  let macro_sig = Arc::new(CalcitTypeAnnotation::Macro(Arc::new(strict_macro_signature(
    vec![],
    vec![],
    None,
    MacroExpansionType::Dynamic,
  ))));
  let snippets = [
    (
      "outer-hyg",
      "defmacro outer-hyg ()\n  quote %calcit$hyg$let_some_unused__1",
      macro_sig.clone(),
    ),
    ("outer-underscore", "defmacro outer-underscore ()\n  quote _", macro_sig),
    (
      "probe",
      r#"
defn probe ()
  let
      _ 10
      %calcit$hyg$let_some_unused__1 42
      s $ let-some?
          _ $ Some 7
        Some $ &+ (outer-hyg) (outer-underscore)
      r $ let?
          _ $ Result :ok 7
        Result :ok $ &+ (outer-hyg) (outer-underscore)
    [] s r
"#,
      calcit::DYNAMIC_TYPE.clone(),
    ),
  ];

  let mut defs = HashMap::new();
  for (name, src, schema) in snippets {
    let parsed = cirru_parser::parse(src).expect("parse snippet");
    let code = code_to_calcit(&parsed[0], file_ns, name, vec![]).expect("code_to_calcit");
    defs.insert(
      Arc::from(name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema,
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
  }

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(file_ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs,
      },
    );
  }

  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for name in ["outer-hyg", "outer-underscore", "probe"] {
    ensure_ns_def_compiled(file_ns, name, &warnings, &CallStackList::default()).expect("compile def");
  }
  assert!(
    warnings.borrow().iter().all(|w| w.location().ns.as_ref() != file_ns),
    "unexpected warnings: {:?}",
    warnings.borrow()
  );

  let probe_fn = runner::evaluate_symbol_from_program("probe", file_ns, None, &CallStackList::default()).expect("eval probe");
  let Calcit::Fn { info: probe_info, .. } = probe_fn else {
    panic!("expected Fn for probe");
  };
  let out = runner::run_fn(&[], &probe_info, &CallStackList::default()).expect("run probe");
  assert_eq!(out.lisp_str(), "((%:: 'Option :some 52) (%:: 'Result :ok 52))");
}

#[test]
fn fresh_hygienic_symbol_skips_occupied_candidates_from_known_counter() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.hygienic-counter-collision";
  builtins::meta::set_gensym_index(file_ns, 1);

  // Occupy both `%calcit$hyg$let_try_err__1` and `%calcit$hyg$let_try_err__2` in the input AST
  // with the counter explicitly starting at 1, and assert the generated `:err` binder skips to `__3`.
  let pairs = Calcit::from(vec![Calcit::from(vec![test_symbol("_"), test_symbol("step_rhs")])]);
  let body = Calcit::from(vec![
    test_symbol("combine"),
    test_symbol("%calcit$hyg$let_try_err__1"),
    test_symbol("%calcit$hyg$let_try_err__2"),
  ]);
  let args = CalcitList::from(&[pairs, body] as &[Calcit]);

  let lowered = try_lower_core_let_try_macro(&args, file_ns).expect("lower let? with occupied candidates");
  let Calcit::List(match_items) = lowered else {
    panic!("expected lowered match form");
  };
  let Some(Calcit::List(err_branch)) = match_items.get(3) else {
    panic!("expected (:err ...) branch");
  };
  let Some(Calcit::List(err_pattern)) = err_branch.first() else {
    panic!("expected (:err sym) pattern");
  };
  let Some(Calcit::Symbol { sym: generated_err, .. }) = err_pattern.get(1) else {
    panic!("expected generated symbol in (:err sym), got: {err_pattern:?}");
  };
  assert_eq!(generated_err.as_ref(), "%calcit$hyg$let_try_err__3");
  assert_eq!(builtins::meta::current_gensym_index(file_ns), 4);
}

#[test]
fn tail_polymorphic_macro_signature_binds_tail_type_and_ignores_side_effect_prefix() {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut signature = strict_macro_signature(
    vec![],
    vec![],
    Some(MacroSyntaxType::Expr(t_var.clone())),
    MacroExpansionType::Expr(t_var),
  );
  signature.generics = Arc::new(vec![Arc::from("T")]);

  let args = CalcitList::from(&[Calcit::Str(Arc::from("effect-prefix")), Calcit::Bool(true), Calcit::Number(42.0)] as &[Calcit]);
  let bindings = validate_macro_call_inputs(
    calcit::CORE_NS,
    "do",
    &signature,
    &args,
    &ScopeTypes::new(),
    &CallStackList::default(),
    None,
  )
  .expect("side-effect prefix args should not conflict with tail Expr<T> binding");
  assert_eq!(
    bindings.get("T").map(|ty| ty.as_ref()),
    Some(&CalcitTypeAnnotation::Number),
    "tail expression should bind T = Number"
  );

  validate_macro_expansion_result(
    "do",
    &signature,
    (&Calcit::Number(42.0), &Calcit::Number(42.0)),
    &ScopeTypes::new(),
    bindings.clone(),
    &CallStackList::default(),
    None,
  )
  .expect("Number expansion matches tail-bound T");

  let err = validate_macro_expansion_result(
    "do",
    &signature,
    (&Calcit::Str(Arc::from("wrong")), &Calcit::Str(Arc::from("wrong"))),
    &ScopeTypes::new(),
    bindings,
    &CallStackList::default(),
    None,
  )
  .expect_err("mismatched tail expansion result must fail");
  assert_eq!(err.code.as_deref(), Some("E_MACRO_CONTRACT"));
  assert!(err.msg.contains("expected Expr<:number>"), "unexpected message: {}", err.msg);

  // A container-producing variadic macro `(& (Expr T)) -> (Expr (List T))` is NOT
  // sequential tail-polymorphic: every rest element must satisfy the shared `T`.
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut list_macro_sig = strict_macro_signature(
    vec![],
    vec![],
    Some(MacroSyntaxType::Expr(t_var.clone())),
    MacroExpansionType::Expr(Arc::new(CalcitTypeAnnotation::List(t_var))),
  );
  list_macro_sig.generics = Arc::new(vec![Arc::from("T")]);
  assert!(!is_tail_polymorphic_rest_input(&list_macro_sig));
  let list_err = validate_macro_call_inputs(
    "tests.macros",
    "collect-list",
    &list_macro_sig,
    &args,
    &ScopeTypes::new(),
    &CallStackList::default(),
    None,
  )
  .expect_err("heterogeneous rest args must fail for Expr<List<T>> macro");
  assert_eq!(list_err.code.as_deref(), Some("E_MACRO_CONTRACT"));
}

#[test]
fn macro_expanded_user_program_passes_typed_ir_lint_with_zero_violations() {
  let _guard = lock_preprocess_test_state();
  let macro_ns = "tests.macro_defs_3263";
  let file_ns = "tests.macro_lint_3263";
  let snapshot_text = r#"{} (:package |tests)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'tests.macro_lint_3263/main) (:mode :native) (:reload-fn 'tests.macro_lint_3263/main)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'tests.macro_defs_3263 $ %{} 'FileEntry
      :ns $ %{} 'CodeEntry (:doc "|")
        :code $ quote
          ns tests.macro_defs_3263
      :defs $ {}
        'wrap-add $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Macro (Expr Number) (Expr Number) $ -> (Expr Number)
          :code $ quote
            defmacro wrap-add (lhs rhs)
              quasiquote $ &+ (~ lhs) (~ rhs)
        'tail-form $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Macro SyntaxList (-> (Expr T)) $ :generics T
          :code $ quote
            defmacro tail-form (forms)
              if (&list:empty? forms)
                raise "|tail-form expects non-empty list"
                &list:nth forms $ &- (&list:count forms) 1
    'tests.macro_lint_3263 $ %{} 'FileEntry
      :ns $ %{} 'CodeEntry (:doc "|")
        :code $ quote
          ns tests.macro_lint_3263
            :require
              tests.macro_defs_3263 :refer $ wrap-add tail-form
      :defs $ {}
        'id-num $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Number $ -> Number
          :code $ quote
            defn id-num (x) x
        'compute-option $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn (Option Number) $ -> (Option Number)
          :code $ quote
            defn compute-option (item)
              let-some? ((n item))
                Some $ wrap-add n 10
        'compute-result $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn (Result Number String) $ -> (Result Number String)
          :code $ quote
            defn compute-result (input)
              let? ((n input))
                Result :ok $ -> n (+ 2) (* 3)
        'main $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> Number
          :code $ quote
            defn main ()
              let
                  base $ id-num $ let
                      seed $ wrap-add 3 4
                    cond
                      (&> seed 10) 0
                      true $ ->> seed (+ 1) (* 2)
                  from-opt $ match (compute-option $ Some base)
                    (:some v) v
                    (:none) 0
                  from-res $ match (compute-result $ Result :ok from-opt)
                    (:ok v) v
                    (:err _msg) 0
                  picked $ tail-form (100 from-res)
                if-not (&> picked 0) 0 picked
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let all_project_ns: HashSet<String> = HashSet::from([macro_ns.to_owned(), file_ns.to_owned()]);
  let runtime_ns: HashSet<String> = HashSet::from([file_ns.to_owned()]);
  set_project_namespaces(&all_project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");

  let warnings = RefCell::new(vec![]);
  for def in ["wrap-add", "tail-form"] {
    ensure_ns_def_compiled(macro_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {macro_ns}/{def} failed: {e}"));
  }
  for def in ["id-num", "compute-option", "compute-result", "main"] {
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {file_ns}/{def} failed: {e}"));
  }
  assert!(
    warnings.borrow().iter().all(|w| !all_project_ns.contains(w.location().ns.as_ref())),
    "unexpected preprocess warnings: {:?}",
    warnings.borrow()
  );

  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled program");
  let lowered = crate::typed_ir::lower_compiled_program(&compiled, Some(&runtime_ns)).expect("lower to Typed Core IR");
  let (report, violations) = crate::typed_ir_lint::lint_typed_program(&lowered);
  assert!(
    violations.is_empty(),
    "expected zero Core Lint violations for macro-expanded user program, got: {violations:#?}"
  );
  assert_eq!(
    report.definitions_checked, 4,
    "expected all 4 runtime user defs to be linted, got {report:?}"
  );

  let main_fn = runner::evaluate_symbol_from_program("main", file_ns, None, &CallStackList::default()).expect("eval main");
  let Calcit::Fn { info: main_info, .. } = main_fn else {
    panic!("expected Fn for main");
  };
  let result = runner::run_fn(&[], &main_info, &CallStackList::default()).expect("run main");
  assert_eq!(result, Calcit::Number(84.0));
}

#[test]
fn macro_pre_expansion_soundness_covers_quasiquote_traits_patterns_generics_and_if() {
  let _guard = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("load core snapshot");
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&core).expect("extract core program data");
  }

  // 1. Quasiquote checks interpolated `~` / `~@` expressions before claiming `List<Syntax>`.
  let mut qq_scope = ScopeTypes::new();
  qq_scope.insert(Arc::from("sym_var"), Arc::new(CalcitTypeAnnotation::Symbol));
  qq_scope.insert(
    Arc::from("map_var"),
    Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    )),
  );
  let qq_syntax = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from(calcit::CORE_NS)),
    Calcit::from(vec![
      test_symbol("foo"),
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from(calcit::CORE_NS)),
        test_symbol("sym_var"),
      ]),
    ]),
  ]);
  let qq_non_syntax = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quasiquote, Arc::from(calcit::CORE_NS)),
    Calcit::from(vec![
      test_symbol("foo"),
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::MacroInterpolate, Arc::from(calcit::CORE_NS)),
        test_symbol("map_var"),
      ]),
    ]),
  ]);
  assert_eq!(
    type_inference::infer_type_from_expr(&qq_syntax, &qq_scope),
    Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(
      Arc::new(MacroSyntaxType::Syntax)
    )))))
  );
  assert_eq!(
    type_inference::infer_type_from_expr(&qq_non_syntax, &qq_scope),
    Some(Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())))
  );

  // 2. Local `&trait::new` forms keep deterministic per-location identities while distinct forms stay distinct.
  let make_located_trait_new = |idx: u16| {
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeTraitNew),
      Calcit::Symbol {
        sym: Arc::from("LocalMarker"),
        info: Arc::new(calcit::CalcitSymbolInfo {
          at_ns: Arc::from("tests.local_traits"),
          at_def: Arc::from("probe"),
        }),
        location: Some(Arc::new(vec![1, idx])),
      },
      Calcit::from(vec![
        Calcit::Proc(CalcitProc::List),
        Calcit::from(vec![
          Calcit::Proc(CalcitProc::List),
          Calcit::Tag(EdnTag::new("ping")),
          Calcit::Tag(EdnTag::new("fn")),
        ]),
      ]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::List)]),
    ])
  };
  let trait_form_a = make_located_trait_new(0);
  let trait_form_b = make_located_trait_new(1);
  let inferred_a1 = type_inference::infer_type_from_expr(&trait_form_a, &ScopeTypes::new()).expect("infer ta pass 1");
  let inferred_a2 = type_inference::infer_type_from_expr(&trait_form_a, &ScopeTypes::new()).expect("infer ta pass 2");
  let inferred_b = type_inference::infer_type_from_expr(&trait_form_b, &ScopeTypes::new()).expect("infer tb");
  assert!(matches!(inferred_a1.as_ref(), CalcitTypeAnnotation::TraitDef(_)));
  assert!(
    inferred_a1.is_proven_for(&inferred_a2),
    "repeated inference on the same local &trait::new form must agree"
  );
  assert!(
    !inferred_a1.is_proven_for(&inferred_b),
    "distinct local &trait::new forms ta and tb must not share origin"
  );

  // 3. Pre-expansion `let-some?` pattern symbol binders shadow outer `x: String` and bind Option payload.
  let boot_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &boot_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let mut outer_scope = ScopeTypes::new();
  outer_scope.insert(Arc::from("x"), Arc::new(CalcitTypeAnnotation::String));
  outer_scope.insert(
    Arc::from("opt_num"),
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    )),
  );
  let some_x = Calcit::from(vec![core_import("Some", "tests.patterns"), test_symbol("x")]);
  let let_some_args = CalcitList::from(&[
    Calcit::from(vec![Calcit::from(vec![test_symbol("x"), test_symbol("opt_num")])]),
    some_x,
  ] as &[Calcit]);
  let lowered_let_some = native_macros::try_lower_core_let_some_macro(&let_some_args, "tests.patterns").expect("lower let-some?");
  let inferred_let_some = type_inference::infer_type_from_expr(&lowered_let_some, &outer_scope).expect("infer let-some?");
  assert!(
    inferred_let_some.is_option_type() && inferred_let_some.option_payload().as_deref() == Some(&CalcitTypeAnnotation::Number),
    "expected Option<Number> (not leaked outer String), got {inferred_let_some:?}"
  );

  // 4. Empty call to `Macro (& (Expr T)) (-> (Expr T))` inside generic `defn<T>` must not bind macro `T` to caller `T`.
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut generic_scope = ScopeTypes::new();
  generic_scope.insert(Arc::from("caller_val"), t_var.clone());
  let mut do_like = strict_macro_signature(
    vec![],
    vec![],
    Some(MacroSyntaxType::Expr(t_var.clone())),
    MacroExpansionType::Expr(t_var.clone()),
  );
  do_like.generics = Arc::new(vec![Arc::from("T")]);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    let mut defs = HashMap::new();
    defs.insert(
      Arc::from("my-do"),
      program::ProgramDefEntry {
        tags: Default::default(),
        code: Calcit::Nil,
        schema: Arc::new(CalcitTypeAnnotation::Macro(Arc::new(do_like))),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
    data.insert(
      Arc::from("tests.generics"),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs,
      },
    );
  }
  let empty_macro_call = CalcitList::from(&[test_symbol("my-do")] as &[Calcit]);
  assert_eq!(
    type_inference::infer_return_type_from_compiled_callable("tests.generics", "my-do", &empty_macro_call, &generic_scope),
    None,
    "empty variadic macro call must not capture caller's T for unbound macro T"
  );
  let bound_macro_call = CalcitList::from(&[test_symbol("my-do"), test_symbol("caller_val")] as &[Calcit]);
  assert_eq!(
    type_inference::infer_return_type_from_compiled_callable("tests.generics", "my-do", &bound_macro_call, &generic_scope),
    Some(t_var)
  );

  // 5. `calcit.core/if` 2-arg schema case requires `Unit` branch rather than erasing arbitrary `A -> Unit`.
  let if_schema = program::lookup_def_schema(calcit::CORE_NS, "if");
  let CalcitTypeAnnotation::Fn(if_fn) = if_schema.as_ref() else {
    panic!("expected Fn schema for calcit.core/if, got {if_schema:?}");
  };
  assert_eq!(
    if_fn.cases[0].arg_types,
    vec![Arc::new(CalcitTypeAnnotation::Bool), Arc::new(CalcitTypeAnnotation::Unit)]
  );
  assert_eq!(if_fn.cases[0].return_type, Arc::new(CalcitTypeAnnotation::Unit));
}

#[test]
fn retired_065_core_functions_and_user_variadic_are_blocking_errors() {
  for (name, expected_hint) in [
    ("apply", "List<T>"),
    ("assoc-in", "defstruct"),
    ("update-in", "defstruct"),
    ("get-in", ".get"),
    ("dissoc-in", "Option<T>"),
    ("contains-in?", ".contains-key?"),
    ("pairs-map", "foldl"),
  ] {
    let Some((version, msg)) = retired_core_function_migration(name) else {
      panic!("expected 0.65.0 removal migration for `{name}`");
    };
    assert_eq!(version, "0.65.0");
    assert!(
      msg.contains(expected_hint),
      "expected `{expected_hint}` in removal migration for `{name}`: {msg}"
    );
  }

  let variadic_error = LocatedWarning::new_with_detail(
    "[Error] variadic `& args` in `demo` was removed for user functions in 0.65.0".to_owned(),
    NodeLocation::new(Arc::from("app.main"), Arc::from("demo"), Arc::from(vec![0u16])),
    Some(crate::snapshot::REMOVED_USER_VARIADIC_ERROR.to_owned()),
    None,
  );
  assert!(
    is_blocking_advisory(&variadic_error),
    "E_REMOVED_SYNTAX must be a blocking compile-time error"
  );
}

#[test]
fn trait_associated_types_negative_compile_errors() {
  let _guard = program::lock_program_test_state();
  let run_case = |ns: &str, defs_block: &str, check_def: &str| -> Result<Vec<LocatedWarning>, CalcitErr> {
    let snapshot_text = format!(
      r#"{{}} (:about |) (:package |assoc-neg)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{check_def}) (:mode :native) (:reload-fn '{ns}/{check_def})
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
{defs_block}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns}
"#
    );
    let edn = cirru_edn::parse(&snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(
      calcit::CORE_NS,
      calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(ns, check_def, &warnings, &CallStackList::default())?;
    Ok(warnings.into_inner())
  };

  // 1. Missing associated type binding in defimpl -> E_INVALID_TRAIT_SCHEMA
  let missing_err = run_case(
    "assoc-neg.missing",
    r#"        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container
            :types Item
            .first-item $ Fn Self (-> Self::Item)
          :examples $ []
          :schema $ quote Trait
        'IntBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct IntBox (:value Number) (:impls Container)
          :examples $ []
          :schema $ quote StructDef
        'IntBoxContainer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IntBox Container
            .first-item $ fn (self)
              fn-type $ Fn IntBox (-> Number)
              :value self
          :examples $ []
          :schema $ quote Impl
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (IntBox :value 1)
          :examples $ []
          :schema $ quote $ Fn (-> IntBox)"#,
    "IntBoxContainer",
  )
  .expect_err("missing associated type in defimpl must fail");
  assert_eq!(missing_err.code(), Some("E_INVALID_TRAIT_SCHEMA"), "err: {missing_err}");

  // 2. Undeclared associated type binding in defimpl -> E_INVALID_TRAIT_SCHEMA
  let unknown_impl_err = run_case(
    "assoc-neg.unknown-impl",
    r#"        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container
            :types Item
            .first-item $ Fn Self (-> Self::Item)
          :examples $ []
          :schema $ quote Trait
        'IntBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct IntBox (:value Number) (:impls Container)
          :examples $ []
          :schema $ quote StructDef
        'IntBoxContainer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IntBox Container
            :types (Item Number) (Extra String)
            .first-item $ fn (self)
              fn-type $ Fn IntBox (-> Number)
              :value self
          :examples $ []
          :schema $ quote Impl"#,
    "IntBoxContainer",
  )
  .expect_err("unknown associated type in defimpl must fail");
  assert_eq!(unknown_impl_err.code(), Some("E_INVALID_TRAIT_SCHEMA"), "err: {unknown_impl_err}");

  // 3. Unknown Self::Bogus projection in deftrait -> E_INVALID_TRAIT_SCHEMA
  let unknown_self_err = run_case(
    "assoc-neg.unknown-self",
    r#"        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container
            :types Item
            .first-item $ Fn Self (-> Self::Bogus)
          :examples $ []
          :schema $ quote Trait"#,
    "Container",
  )
  .expect_err("unknown Self::Bogus in deftrait must fail");
  assert_eq!(unknown_self_err.code(), Some("E_INVALID_TRAIT_SCHEMA"), "err: {unknown_self_err}");

  // 4. Unknown T::Bogus projection in :where-bounded Fn -> E_INVALID_TRAIT_SCHEMA
  let unknown_fn_err = run_case(
    "assoc-neg.unknown-fn",
    r#"        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container
            :types Item
            .first-item $ Fn Self (-> Self::Item)
          :examples $ []
          :schema $ quote Trait
        'bad-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-fn (c) (.first-item c)
          :examples $ []
          :schema $ quote $ Fn T (-> T::Bogus) (:generics T)
            :where $ T Container"#,
    "bad-fn",
  )
  .expect_err("unknown T::Bogus in Fn schema must fail");
  assert_eq!(unknown_fn_err.code(), Some("E_INVALID_TRAIT_SCHEMA"), "err: {unknown_fn_err}");

  // 5. Trait with associated types is not object-safe for (Dyn Trait) -> E_DYN_BOX_TYPE
  let dyn_err = run_case(
    "assoc-neg.dyn",
    r#"        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container
            :types Item
            .first-item $ Fn Self (-> Self::Item)
          :examples $ []
          :schema $ quote Trait
        'use-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-dyn (c) c
          :examples $ []
          :schema $ quote $ Fn (Dyn Container) (-> (Dyn Container))"#,
    "use-dyn",
  )
  .expect_err("(Dyn Container) with associated types must fail object safety");
  assert_eq!(dyn_err.code(), Some("E_DYN_BOX_TYPE"), "err: {dyn_err}");

  // 6. GAT arity mismatch in deftrait Self::Mapped projection -> E_INVALID_TRAIT_SCHEMA
  let gat_self_arity_err = run_case(
    "assoc-neg.gat-self-arity",
    r#"        'BadMapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait BadMapper
            :types Item (Mapped B)
            .map-one $ Fn Self (-> Self::Mapped)
          :examples $ []
          :schema $ quote Trait"#,
    "BadMapper",
  )
  .expect_err("GAT projection with missing type argument must fail");
  assert_eq!(
    gat_self_arity_err.code(),
    Some("E_INVALID_TRAIT_SCHEMA"),
    "err: {gat_self_arity_err}"
  );

  // 7. GAT parameter arity mismatch in defimpl binding -> E_INVALID_TRAIT_SCHEMA
  let gat_impl_arity_err = run_case(
    "assoc-neg.gat-impl-arity",
    r#"        'Mapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Mapper
            :types Item (Mapped B)
            .map-one $ Fn Self
              Fn Self::Item (-> B) (:features :pass)
              -> $ Self::Mapped B
              :generics B
          :examples $ []
          :schema $ quote Trait
        'IntBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct IntBox (:value Number) (:impls Mapper)
          :examples $ []
          :schema $ quote StructDef
        'IntBoxMapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IntBox Mapper
            :types (Item Number) ((Mapped A B) (List A))
            .map-one $ fn (self f) ([] (f (:value self)))
          :examples $ []
          :schema $ quote Impl"#,
    "IntBoxMapper",
  )
  .expect_err("GAT impl binding with wrong parameter count must fail");
  assert_eq!(
    gat_impl_arity_err.code(),
    Some("E_INVALID_TRAIT_SCHEMA"),
    "err: {gat_impl_arity_err}"
  );

  // 6. Type mismatch against projected T::Key argument -> E_FN_ARG_TYPE warning
  let arg_warnings = run_case(
    "assoc-neg.arg-mismatch",
    r#"        'KeyValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait KeyValue
            :types Key Value
            .lookup $ Fn Self Self::Key (-> (Option Self::Value))
          :examples $ []
          :schema $ quote Trait
        'PairStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PairStore (:k String) (:v Number) (:impls KeyValue)
          :examples $ []
          :schema $ quote StructDef
        'PairStoreKV $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl PairStore KeyValue
            :types (Key String) (Value Number)
            .lookup $ fn (self key)
              fn-type $ Fn PairStore String (-> (Option Number))
              if (&= (:k self) key) (Some (:v self)) , None
          :examples $ []
          :schema $ quote Impl
        'fetch-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fetch-key (store k) (.lookup store k)
          :examples $ []
          :schema $ quote $ Fn T T::Key (-> (Option T::Value)) (:generics T)
            :where $ T KeyValue
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((ps (PairStore :k |alice :v 10)))
              fetch-key ps 123
          :examples $ []
          :schema $ quote $ Fn (-> (Option Number))"#,
    "main!",
  )
  .expect("arg mismatch is reported via check warnings");
  assert!(
    arg_warnings.iter().any(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH")),
    "expected E_FN_ARG_TYPE_MISMATCH for projected T::Key mismatch, got: {arg_warnings:?}"
  );
}

#[test]
fn preprocess_include_text_and_bytes_resolve_and_track_files() {
  let _guard = program::lock_program_test_state();
  let dir = tempfile::tempdir().expect("create temp project dir");
  let assets_dir = dir.path().join("assets");
  std::fs::create_dir_all(&assets_dir).expect("create assets dir");
  let text_file = assets_dir.join("greeting.txt");
  let bin_file = assets_dir.join("magic.bin");
  std::fs::write(&text_file, "hello compile-time\n你好").expect("write text asset");
  std::fs::write(&bin_file, [0x00u8, 0xFF, 0x2A, 0x80]).expect("write binary asset");

  program::configure_include_base_dir(Some(dir.path().to_path_buf()));
  program::clear_included_files();

  let scope_defs = HashSet::new();
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();

  let text_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str("assets/greeting.txt"),
  ]);
  let expanded_text = preprocess_expr(&text_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect("include-text should expand to static string");
  assert_eq!(expanded_text, Calcit::new_str("hello compile-time\n你好"));

  let bytes_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeBytes, Arc::from("app.main")),
    Calcit::new_str("./assets/magic.bin"),
  ]);
  let expanded_bytes = preprocess_expr(&bytes_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect("include-bytes should expand to static buffer");
  assert_eq!(expanded_bytes, Calcit::Buffer(Arc::from([0x00u8, 0xFF, 0x2A, 0x80].as_slice())));

  let tracked = program::included_files();
  let canonical_text = std::fs::canonicalize(&text_file).expect("canonicalize text file");
  let canonical_bin = std::fs::canonicalize(&bin_file).expect("canonicalize bin file");
  assert!(tracked.contains(&canonical_text), "expected tracked text file, got {tracked:?}");
  assert!(tracked.contains(&canonical_bin), "expected tracked bin file, got {tracked:?}");
  assert!(warnings.borrow().is_empty(), "unexpected warnings: {:?}", warnings.borrow());
}

#[test]
fn preprocess_include_rejects_dynamic_traversal_missing_and_invalid_utf8() {
  let _guard = program::lock_program_test_state();
  let outer = tempfile::tempdir().expect("create outer temp dir");
  let project_dir = outer.path().join("project");
  std::fs::create_dir_all(&project_dir).expect("create project dir");
  let outside_file = outer.path().join("secret.txt");
  std::fs::write(&outside_file, "top-secret").expect("write outside secret");
  let bad_utf8 = project_dir.join("raw.bin");
  std::fs::write(&bad_utf8, [0xFFu8, 0xFE, 0xFD]).expect("write non-utf8 binary");

  program::configure_include_base_dir(Some(project_dir.clone()));

  let scope_defs = HashSet::new();
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();

  // 1. Dynamic path expression rejected
  let dynamic_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    test_symbol("path-var"),
  ]);
  let err = preprocess_expr(&dynamic_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("dynamic path must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 2. Wrong arity rejected
  let arity_expr = Calcit::from(vec![Calcit::Syntax(CalcitSyntax::IncludeBytes, Arc::from("app.main"))]);
  let err = preprocess_expr(&arity_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("zero-arg include-bytes must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 3. Path traversal escaping project root rejected
  let traversal_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str("../secret.txt"),
  ]);
  let err = preprocess_expr(&traversal_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("parent traversal must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 4. Absolute path rejected
  let abs_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str(outside_file.to_str().expect("utf-8 temp path")),
  ]);
  let err =
    preprocess_expr(&abs_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack).expect_err("absolute path must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 5. Symlink escaping project root rejected
  #[cfg(unix)]
  {
    let symlink_path = project_dir.join("escape-link.txt");
    std::os::unix::fs::symlink(&outside_file, &symlink_path).expect("create escape symlink");
    let symlink_expr = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
      Calcit::new_str("escape-link.txt"),
    ]);
    let err = preprocess_expr(&symlink_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
      .expect_err("escaping symlink must fail");
    assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));
  }

  // 6. Missing file rejected
  let missing_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str("assets/does-not-exist.txt"),
  ]);
  let err = preprocess_expr(&missing_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("missing file must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 7. Invalid UTF-8 rejected for include-text (but allowed for include-bytes)
  let bad_utf8_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str("raw.bin"),
  ]);
  let err = preprocess_expr(&bad_utf8_expr, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("invalid utf-8 must fail include-text");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));
}

#[cfg(unix)]
#[test]
fn preprocess_include_allows_symlinked_module_root_and_rejects_escapes() {
  let _guard = program::lock_program_test_state();
  let outer = tempfile::tempdir().expect("create outer temp dir");
  let project_dir = outer.path().join("project");
  let modules_dir = project_dir.join(".calcit/modules");
  std::fs::create_dir_all(&modules_dir).expect("create .calcit/modules dir");

  let cache_parent = outer.path().join("module-cache/demo-lib/rev1");
  let module_source = cache_parent.join("source");
  let shaders_dir = module_source.join("shaders");
  std::fs::create_dir_all(&shaders_dir).expect("create external module dir");
  let shader_file = shaders_dir.join("hello.wgsl");
  std::fs::write(&shader_file, "fn main() {}").expect("write shader");

  let cache_outside = cache_parent.join("outside.txt");
  std::fs::write(&cache_outside, "secret").expect("write outside file");

  std::os::unix::fs::symlink(&module_source, modules_dir.join("demo-lib")).expect("symlink module dir");
  std::os::unix::fs::symlink(&cache_outside, modules_dir.join("secret-link.txt")).expect("symlink file directly under modules");
  std::os::unix::fs::symlink(&cache_outside, shaders_dir.join("escape.wgsl")).expect("symlink inside module to outside");

  program::configure_include_base_dir(Some(project_dir));
  program::clear_included_files();

  let scope_defs = HashSet::new();
  let mut scope_types = ScopeTypes::new();
  let warnings = RefCell::new(vec![]);
  let call_stack = CallStackList::default();

  // 1. Valid include-text and include-bytes inside symlinked module root
  let ok_text = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str(".calcit/modules/demo-lib/shaders/hello.wgsl"),
  ]);
  let expanded_text = preprocess_expr(&ok_text, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect("symlinked module include-text should succeed");
  assert_eq!(expanded_text, Calcit::new_str("fn main() {}"));

  let ok_bytes = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeBytes, Arc::from("app.main")),
    Calcit::new_str("./.calcit/modules/demo-lib/shaders/hello.wgsl"),
  ]);
  let expanded_bytes = preprocess_expr(&ok_bytes, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect("symlinked module include-bytes should succeed");
  assert_eq!(expanded_bytes, Calcit::Buffer(Arc::from(b"fn main() {}".as_slice())));

  // 2. Parent traversal escaping symlinked module root rejected
  let escape_parent = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str(".calcit/modules/demo-lib/../outside.txt"),
  ]);
  let err = preprocess_expr(&escape_parent, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("parent escape from symlinked module must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 3. Symlink inside module pointing outside module root rejected
  let escape_inner_link = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str(".calcit/modules/demo-lib/shaders/escape.wgsl"),
  ]);
  let err = preprocess_expr(
    &escape_inner_link,
    &scope_defs,
    &mut scope_types,
    "app.main",
    &warnings,
    &call_stack,
  )
  .expect_err("inner symlink escaping module root must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));

  // 4. Direct symlinked file under `.calcit/modules/` rejected
  let direct_file_link = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::IncludeText, Arc::from("app.main")),
    Calcit::new_str(".calcit/modules/secret-link.txt"),
  ]);
  let err = preprocess_expr(&direct_file_link, &scope_defs, &mut scope_types, "app.main", &warnings, &call_stack)
    .expect_err("direct file symlink under .calcit/modules must fail");
  assert_eq!(err.code.as_deref(), Some("E_INCLUDE_RESOURCE"));
}

#[test]
fn unsafe_coerce_js_host_symbol_warns_toward_js_cast() {
  let _guard = lock_preprocess_test_state();
  let _features = CurrentFnFeaturesGuard::js_ffi();
  let _project_ns = ProjectNamespacesGuard::new(&[]);
  let _drained = take_advisories();
  seed_external_field_trait(true);

  let ns = "tests.external-field";
  {
    let raw_host_code = code_to_calcit(
      &Cirru::List(vec![Cirru::leaf("deftype"), Cirru::leaf("RawHost"), Cirru::leaf("JsObject")]),
      ns,
      "RawHost",
      vec![],
    )
    .expect("parse RawHost alias");
    let maybe_raw_code = code_to_calcit(
      &Cirru::List(vec![
        Cirru::leaf("deftype"),
        Cirru::leaf("MaybeRaw"),
        Cirru::List(vec![Cirru::leaf("JsNullish"), Cirru::leaf("JsObject")]),
      ]),
      ns,
      "MaybeRaw",
      vec![],
    )
    .expect("parse MaybeRaw alias");
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    if let Some(file) = program_code.get_mut(ns) {
      file.import_map.insert(
        Arc::from("js-default-pkg"),
        Arc::new(program::ImportRule::NsDefault(Arc::from("|node:fetch"))),
      );
      file
        .import_map
        .insert(Arc::from("js-pkg"), Arc::new(program::ImportRule::NsAs(Arc::from("|node:fetch"))));
      file.defs.insert(
        Arc::from("RawHost"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: raw_host_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      );
      file.defs.insert(
        Arc::from("MaybeRaw"),
        program::ProgramDefEntry {
          tags: Default::default(),
          code: maybe_raw_code,
          schema: calcit::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      );
    }
  }

  let run = |expr: Cirru, scope_defs: &HashSet<Arc<str>>, scope_types: &mut ScopeTypes| {
    let _ = take_advisories();
    let code = code_to_calcit(&expr, ns, "adapter", vec![]).expect("parse expr");
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    preprocess_expr(&code, scope_defs, scope_types, ns, &warnings, &stack).expect("unsafe-coerce should preprocess");
    assert!(
      warnings.borrow().is_empty(),
      "expected no blocking check_warnings: {:?}",
      warnings.borrow()
    );
    take_advisories()
  };

  let empty_defs = HashSet::new();
  let fn_target = Cirru::List(vec![
    Cirru::leaf("Fn"),
    Cirru::leaf("String"),
    Cirru::List(vec![Cirru::leaf("->"), Cirru::leaf("JsObject")]),
  ]);

  // 1. js/fetch -> Fn emits W_LEGACY_SYNTAX guiding js-cast
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js/fetch"), fn_target.clone()]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("js/fetch")
        && w.message().contains("js-cast")
    }),
    "expected W_LEGACY_SYNTAX for `unsafe-coerce js/fetch (Fn ...)`, got: {advisories:?}"
  );

  // 2. js/console -> external-object trait emits W_LEGACY_SYNTAX guiding direct js-cast
  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("unsafe-coerce"),
      Cirru::leaf("js/console"),
      Cirru::leaf("tests.external-field/HostElement"),
    ]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("js/console")
        && w.message().contains("use `js-cast` at a `:features :js-ffi` boundary instead")
        && !w.message().contains("rejects bare `JsObject`")
    }),
    "expected direct js-cast W_LEGACY_SYNTAX for `unsafe-coerce js/console HostElement`, got: {advisories:?}"
  );

  // 3. js/window -> bare JsObject, (JsNullish JsObject), and deftype aliases expanding to JsObject
  //    must advise declaring an `:external-object` trait (or narrowing via JsValue), NOT bare js-cast JsObject
  let assert_bare_jsobject_hint = |advisories: &[LocatedWarning], label: &str| {
    assert!(
      advisories.iter().any(|w| {
        w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
          && w.message().contains("js/window")
          && w.message().contains("rejects bare `JsObject`")
          && w.message().contains(":external-object")
          && w.message().contains("try-js-cast")
          && w.message().contains("JsValue")
          && w.message().contains("js-value:as-*")
          && !w.message().contains("use `js-cast` at a `:features :js-ffi` boundary instead")
      }),
      "expected tailored :external-object hint for `{label}`, got: {advisories:?}"
    );
  };

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("unsafe-coerce"),
      Cirru::leaf("js/window"),
      Cirru::leaf("JsObject"),
    ]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert_bare_jsobject_hint(&advisories, "unsafe-coerce js/window JsObject");

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("unsafe-coerce"),
      Cirru::leaf("js/window"),
      Cirru::List(vec![Cirru::leaf("JsNullish"), Cirru::leaf("JsObject")]),
    ]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert_bare_jsobject_hint(&advisories, "unsafe-coerce js/window (JsNullish JsObject)");

  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js/window"), Cirru::leaf("RawHost")]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert_bare_jsobject_hint(&advisories, "unsafe-coerce js/window RawHost");

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("unsafe-coerce"),
      Cirru::leaf("js/window"),
      Cirru::leaf("MaybeRaw"),
    ]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert_bare_jsobject_hint(&advisories, "unsafe-coerce js/window MaybeRaw");

  // 4. Imported JS :default binding -> Fn emits W_LEGACY_SYNTAX guiding js-cast
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js-default-pkg"), fn_target.clone()]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("js-default-pkg")
        && w.message().contains("js-cast")
    }),
    "expected W_LEGACY_SYNTAX for JS default import binding, got: {advisories:?}"
  );

  // 5. Imported JS :as namespace binding -> Fn emits W_LEGACY_SYNTAX guiding js-cast
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js-pkg/fetch"), fn_target.clone()]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("js-pkg/fetch")
        && w.message().contains("js-cast")
    }),
    "expected W_LEGACY_SYNTAX for JS :as import binding, got: {advisories:?}"
  );

  // Negative 1: js/Math.PI -> Number must NOT warn
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js/Math.PI"), Cirru::leaf("Number")]),
    &empty_defs,
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.is_empty(),
    "primitive coercion on js/Math.PI must not emit js-cast warning: {advisories:?}"
  );

  // Negative 2: non-JS local value -> Fn / external trait must NOT warn
  let local_defs = HashSet::from([Arc::from("local-val")]);
  let mut local_types = ScopeTypes::from([(Arc::from("local-val"), Arc::new(CalcitTypeAnnotation::JsObject))]);
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("local-val"), fn_target]),
    &local_defs,
    &mut local_types,
  );
  assert!(advisories.is_empty(), "non-JS local coercion must not warn: {advisories:?}");

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("unsafe-coerce"),
      Cirru::leaf("local-val"),
      Cirru::leaf("tests.external-field/HostElement"),
    ]),
    &local_defs,
    &mut local_types,
  );
  assert!(
    advisories.is_empty(),
    "non-JS local coercion to external trait must not warn: {advisories:?}"
  );
}

#[test]
fn redundant_hint_compare_with_expected_respects_features_and_async_parity() {
  let _guard = lock_preprocess_test_state();
  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let respo_ns = "tests.respo_ui";
  let app_ns = "tests.app_comp";
  snap.files.insert(
    respo_ns.to_owned(),
    crate::snapshot::create_file_from_snippet(
      r#"ns tests.respo_ui

defstruct Event (:kind Tag)
deftype DispatchFn (Fn Tag Dynamic (-> Unit) (:features :state))
"#,
    )
    .expect("respo snippet parses"),
  );
  snap.files.insert(
    app_ns.to_owned(),
    crate::snapshot::create_file_from_snippet(
      r#"ns tests.app_comp
  :require
    tests.respo_ui :refer $ Event DispatchFn

defn placeholder () &unit
"#,
    )
    .expect("app snippet parses"),
  );
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }

  let make_sig = |args: Vec<Arc<CalcitTypeAnnotation>>, ret: Arc<CalcitTypeAnnotation>, features: &[&str], is_async: bool| {
    let mut sig = CalcitFnTypeAnnotation::simple(vec![], args, None, ret, features.iter().map(|tag| EdnTag::from(*tag)).collect());
    if is_async {
      sig = sig.with_async_invocation();
    }
    sig
  };

  let event_local = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Event"), Arc::new(vec![])));
  let dispatch_local = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("DispatchFn"), Arc::new(vec![])));
  let event_qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("tests.respo_ui/Event"), Arc::new(vec![])));
  let dispatch_qualified = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("tests.respo_ui/DispatchFn"),
    Arc::new(vec![]),
  ));
  let unit = Arc::new(CalcitTypeAnnotation::Unit);

  // Exact `:features :io :state` parity across `:refer` vs qualified types matches.
  let expected_on_click = make_sig(
    vec![event_qualified.clone(), dispatch_qualified.clone()],
    unit.clone(),
    &["io", "state"],
    false,
  );
  let matching_hint = make_sig(
    vec![event_local.clone(), dispatch_local.clone()],
    unit.clone(),
    &["state", "io"],
    false,
  );
  assert_eq!(
    redundant_hint::compare_with_expected(&matching_hint, &expected_on_click, &[], app_ns),
    redundant_hint::HintRepeat::Whole
  );

  // Weaker, empty, stronger, or differing features must NOT match.
  for bad_features in [&[][..], &["io"][..], &["state"][..], &["io", "state", "js-ffi"][..]] {
    let hint = make_sig(vec![event_local.clone(), dispatch_local.clone()], unit.clone(), bad_features, false);
    assert_eq!(
      redundant_hint::compare_with_expected(&hint, &expected_on_click, &[], app_ns),
      redundant_hint::HintRepeat::No,
      "features {bad_features:?} must not match [:io, :state]"
    );
  }

  // `:async` parity: matching `:async` matches, mismatched `:async` does not.
  let expected_async = make_sig(vec![event_qualified.clone()], unit.clone(), &[], true);
  let hint_async = make_sig(vec![event_local.clone()], unit.clone(), &[], true);
  let hint_sync = make_sig(vec![event_local], unit.clone(), &[], false);
  assert_eq!(
    redundant_hint::compare_with_expected(&hint_async, &expected_async, &[], app_ns),
    redundant_hint::HintRepeat::Whole
  );
  assert_eq!(
    redundant_hint::compare_with_expected(&hint_sync, &expected_async, &[], app_ns),
    redundant_hint::HintRepeat::No
  );

  let expected_sync = make_sig(vec![event_qualified], unit.clone(), &[], false);
  assert_eq!(
    redundant_hint::compare_with_expected(&hint_async, &expected_sync, &[], app_ns),
    redundant_hint::HintRepeat::No
  );

  // Combined `:features` + `:async` must match both exactly.
  let expected_both = make_sig(vec![dispatch_qualified], unit.clone(), &["io", "state"], true);
  let hint_both = make_sig(vec![dispatch_local.clone()], unit.clone(), &["io", "state"], true);
  let hint_missing_async = make_sig(vec![dispatch_local], unit, &["io", "state"], false);
  assert_eq!(
    redundant_hint::compare_with_expected(&hint_both, &expected_both, &[], app_ns),
    redundant_hint::HintRepeat::Whole
  );
  assert_eq!(
    redundant_hint::compare_with_expected(&hint_missing_async, &expected_both, &[], app_ns),
    redundant_hint::HintRepeat::No
  );
}

#[test]
fn legacy_fn_constructor_syntax_emits_w_legacy_syntax_in_type_forms() {
  let _guard = lock_preprocess_test_state();
  let _features = CurrentFnFeaturesGuard::js_ffi();
  let _project_ns = ProjectNamespacesGuard::new(&[]);
  let _drained = take_advisories();

  let ns = "tests.legacy-fn-syntax";
  let run = |expr: Cirru, scope_defs: &HashSet<Arc<str>>, scope_types: &mut ScopeTypes| {
    let _ = take_advisories();
    let code = code_to_calcit(&expr, ns, "demo", vec![]).expect("parse expr");
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    preprocess_expr(&code, scope_defs, scope_types, ns, &warnings, &stack).expect("type form should preprocess");
    assert!(
      warnings.borrow().is_empty(),
      "expected no blocking warnings: {:?}",
      warnings.borrow()
    );
    take_advisories()
  };

  let schema_map_canonical = Cirru::List(vec![
    Cirru::leaf("{}"),
    Cirru::List(vec![
      Cirru::leaf(":args"),
      Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf("'Number")]),
    ]),
    Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf("'Number")]),
  ]);
  let legacy_quoted_fn = Cirru::List(vec![Cirru::leaf("::"), Cirru::leaf("'Fn"), schema_map_canonical]);
  let legacy_tag_fn = Cirru::List(vec![
    Cirru::leaf("::"),
    Cirru::leaf(":fn"),
    Cirru::List(vec![
      Cirru::leaf("{}"),
      Cirru::List(vec![
        Cirru::leaf(":args"),
        Cirru::List(vec![Cirru::leaf("[]"), Cirru::leaf(":number")]),
      ]),
      Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":number")]),
    ]),
  ]);
  let canonical_fn = Cirru::List(vec![
    Cirru::leaf("Fn"),
    Cirru::leaf("Number"),
    Cirru::List(vec![Cirru::leaf("->"), Cirru::leaf("Number")]),
  ]);

  let f_defs = HashSet::from([Arc::from("f"), Arc::from("fs"), Arc::from("x")]);
  let fn_type = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let mut base_types = ScopeTypes::from([
    (Arc::from("f"), fn_type.clone()),
    (Arc::from("fs"), Arc::new(CalcitTypeAnnotation::List(fn_type))),
  ]);

  // 1. assert-type with (:: 'Fn ...)
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("f"), legacy_quoted_fn.clone()]),
    &f_defs,
    &mut base_types.clone(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("assert-type")
        && w.message().contains("'Fn")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for assert-type (:: 'Fn ...), got: {advisories:?}"
  );

  // 2. assert-type with (:: :fn ...) and nested (:: 'List (:: 'Fn ...))
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("f"), legacy_tag_fn.clone()]),
    &f_defs,
    &mut base_types.clone(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("assert-type")
        && w.message().contains(":fn")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for assert-type (:: :fn ...), got: {advisories:?}"
  );

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("assert-type"),
      Cirru::leaf("fs"),
      Cirru::List(vec![Cirru::leaf("::"), Cirru::leaf("'List"), legacy_quoted_fn.clone()]),
    ]),
    &f_defs,
    &mut base_types.clone(),
  );
  assert!(
    advisories
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING) && w.message().contains("assert-type")),
    "expected W_LEGACY_SYNTAX for nested (:: 'List (:: 'Fn ...)), got: {advisories:?}"
  );

  // 3. unsafe-coerce with (:: 'Fn ...)
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("x"), legacy_quoted_fn.clone()]),
    &f_defs,
    &mut base_types.clone(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("unsafe-coerce")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for unsafe-coerce (:: 'Fn ...), got: {advisories:?}"
  );

  // 4. fn-type with (:: 'Fn ...) and (:: :fn ...) emits W_LEGACY_SYNTAX before E_SYNTAX,
  //    and nested (:: :fn ...) inside {} schema map succeeds with W_LEGACY_SYNTAX
  let run_err = |expr: Cirru| {
    let _ = take_advisories();
    let code = code_to_calcit(&expr, ns, "demo", vec![]).expect("parse expr");
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    let err = preprocess_expr(&code, &HashSet::new(), &mut ScopeTypes::new(), ns, &warnings, &stack)
      .expect_err("wrapped body schema still fails E_SYNTAX");
    assert_eq!(err.code.as_deref(), Some("E_SYNTAX"));
    take_advisories()
  };
  let advisories = run_err(Cirru::List(vec![Cirru::leaf("fn-type"), legacy_quoted_fn.clone()]));
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("fn-type")
        && w.message().contains("'Fn")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for fn-type (:: 'Fn ...), got: {advisories:?}"
  );

  let advisories = run_err(Cirru::List(vec![Cirru::leaf("fn-type"), legacy_tag_fn.clone()]));
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("fn-type")
        && w.message().contains(":fn")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for fn-type (:: :fn ...), got: {advisories:?}"
  );

  let advisories = run(
    Cirru::List(vec![
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("{}"),
        Cirru::List(vec![Cirru::leaf(":args"), Cirru::List(vec![Cirru::leaf("[]"), legacy_tag_fn])]),
        Cirru::List(vec![Cirru::leaf(":return"), Cirru::leaf(":unit")]),
      ]),
    ]),
    &HashSet::new(),
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories.iter().any(|w| {
      w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING)
        && w.message().contains("fn-type")
        && w.message().contains(":fn")
        && w.message().contains("(Fn ...)")
    }),
    "expected W_LEGACY_SYNTAX for nested (:: :fn ...) in fn-type map, got: {advisories:?}"
  );

  // 5. Combined: unsafe-coerce js/fetch (:: 'Fn ...) emits both legacy syntax & js-cast advisories
  let advisories = run(
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("js/fetch"), legacy_quoted_fn]),
    &HashSet::new(),
    &mut ScopeTypes::new(),
  );
  assert!(
    advisories
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING) && w.message().contains("(Fn ...)")),
    "expected (:: 'Fn ...) advisory, got: {advisories:?}"
  );
  assert!(
    advisories
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING) && w.message().contains("js-cast")),
    "expected js-cast advisory, got: {advisories:?}"
  );

  // Negative: canonical (Fn ...) in assert-type, unsafe-coerce, and fn-type (including nested Fn) must NOT emit W_LEGACY_SYNTAX
  for canonical_expr in [
    Cirru::List(vec![Cirru::leaf("assert-type"), Cirru::leaf("f"), canonical_fn.clone()]),
    Cirru::List(vec![
      Cirru::leaf("assert-type"),
      Cirru::leaf("fs"),
      Cirru::List(vec![Cirru::leaf("List"), canonical_fn.clone()]),
    ]),
    Cirru::List(vec![Cirru::leaf("unsafe-coerce"), Cirru::leaf("x"), canonical_fn.clone()]),
    Cirru::List(vec![Cirru::leaf("fn-type"), canonical_fn.clone()]),
    Cirru::List(vec![
      Cirru::leaf("fn-type"),
      Cirru::List(vec![
        Cirru::leaf("Fn"),
        canonical_fn,
        Cirru::List(vec![Cirru::leaf("->"), Cirru::leaf("Unit")]),
      ]),
    ]),
  ] {
    let advisories = run(canonical_expr.clone(), &f_defs, &mut base_types);
    assert!(
      advisories.is_empty(),
      "canonical (Fn ...) form `{canonical_expr}` must not emit W_LEGACY_SYNTAX, got: {advisories:?}"
    );
  }
}

#[test]
fn redundant_hint_skips_effectful_and_async_callbacks_when_not_lexically_inherited() {
  let _guard = lock_preprocess_test_state();
  clear_redundant_hint_sites();
  let respo_ns = "tests.respo_types";
  let app_ns = "tests.respo_component";
  let mut snap = crate::load_core_snapshot().expect("embedded core");
  snap.files.insert(
    respo_ns.to_owned(),
    crate::snapshot::create_file_from_snippet(
      r#"ns tests.respo_types

defstruct Event (:kind Tag)
deftype DispatchFn (Fn Tag Dynamic (-> Unit) (:features :state))
defstruct ButtonAttrs
  :on-click $ Option (Fn Event DispatchFn (-> Unit) (:features :io :state))
"#,
    )
    .expect("respo types parse"),
  );
  snap.files.insert(
    app_ns.to_owned(),
    crate::snapshot::create_file_from_snippet(
      r#"ns tests.respo_component
  :require
    tests.respo_types :refer $ Event DispatchFn ButtonAttrs

defn run-async (f)
  fn-type $ Fn (Fn Number (-> Number) (:async)) (-> Unit)
  , &unit

defn run-async-io (f)
  fn-type $ Fn (Fn Number (-> Number) (:async) (:features :io)) (-> Unit)
  , &unit

defn as-prompt-task (f)
  fn-type $ Fn (Fn String (-> Unit) (:features :io :state)) (-> (Fn String (-> Unit) (:features :io :state)))
  fn (text)
    fn-type $ Fn String (-> Unit) (:features :io :state)
    f text
    , &unit

defn matching-on-click ()
  fn-type $ Fn (-> ButtonAttrs) (:features :io :state)
  ButtonAttrs :on-click $ fn (e d!)
    fn-type $ Fn Event DispatchFn (-> Unit) (:features :io :state)
    d! (:kind e) &unit

defn pure-on-click ()
  fn-type $ Fn (-> ButtonAttrs)
  ButtonAttrs :on-click $ fn (e d!)
    fn-type $ Fn Event DispatchFn (-> Unit)
    , &unit

defn weaker-on-click ()
  fn-type $ Fn (-> ButtonAttrs) (:features :io :state)
  ButtonAttrs :on-click $ fn (e d!)
    fn-type $ Fn Event DispatchFn (-> Unit) (:features :io)
    d! (:kind e) &unit

defn extra-feature-on-click ()
  fn-type $ Fn (-> ButtonAttrs) (:features :io :state)
  ButtonAttrs :on-click $ fn (e d!)
    fn-type $ Fn Event DispatchFn (-> Unit) (:features :io :state :js-ffi)
    d! (:kind e) &unit

defn matching-async ()
  fn-type $ Fn (-> Unit)
  run-async $ fn (n)
    fn-type $ Fn Number (-> Number) (:async)
    , n

defn non-matching-async ()
  fn-type $ Fn (-> Unit)
  run-async-io $ fn (n)
    fn-type $ Fn Number (-> Number) (:async)
    , n

defn if-branch-on-click (flag)
  fn-type $ Fn Bool (-> ButtonAttrs) (:features :io :state)
  ButtonAttrs :on-click $ if flag
    fn (e d!)
      fn-type $ Fn Event DispatchFn (-> Unit) (:features :io :state)
      d! (:kind e) &unit
    fn (e d!)
      fn-type $ Fn Event DispatchFn (-> Unit) (:features :io :state)
      d! (:kind e) &unit
"#,
    )
    .expect("app component parses"),
  );
  set_project_namespaces(&HashSet::from([respo_ns.to_owned(), app_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear caches");

  let prep_warnings = RefCell::new(vec![]);
  for def in ["Event", "DispatchFn", "ButtonAttrs"] {
    ensure_ns_def_compiled(respo_ns, def, &prep_warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("{def} failed to compile: {err:?}"));
  }
  for def in ["run-async", "run-async-io"] {
    ensure_ns_def_compiled(app_ns, def, &prep_warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("{def} failed to compile: {err:?}"));
  }

  let warnings = RefCell::new(vec![]);
  for def in [
    "as-prompt-task",
    "matching-on-click",
    "pure-on-click",
    "weaker-on-click",
    "extra-feature-on-click",
    "matching-async",
    "non-matching-async",
    "if-branch-on-click",
  ] {
    ensure_ns_def_compiled(app_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("{def} failed to compile: {err:?}"));
  }
  assert!(
    warnings.borrow().is_empty(),
    "expected 0 preprocess warnings, got: {:?}",
    warnings.borrow()
  );

  let sites = redundant_hint_sites();
  let mut defs: Vec<String> = sites.iter().map(|site| format!("{}/{}", site.ns, site.def)).collect();
  defs.sort();
  assert_eq!(
    defs,
    vec![
      format!("{app_ns}/as-prompt-task"),
      format!("{app_ns}/if-branch-on-click"),
      format!("{app_ns}/if-branch-on-click"),
      format!("{app_ns}/matching-on-click"),
    ],
    "callbacks duplicating expected signature and propagated :io/:state effects should be redundant, while weaker/pure/extra-feature/async hints are kept, got: {sites:?}"
  );
  clear_redundant_hint_sites();
}

#[test]
fn redundant_hint_skips_return_context_dependent_empty_containers_and_self_specialized_folds() {
  let _guard = lock_preprocess_test_state();
  clear_redundant_hint_sites();
  let app_ns = "tests.redundant_hint_containers";
  let mut snap = crate::load_core_snapshot().expect("embedded core");
  snap.files.insert(
    app_ns.to_owned(),
    crate::snapshot::create_file_from_snippet(
      r#"ns tests.redundant_hint_containers

defstruct Box (:item Dynamic)

defn wrap-open (f)
  fn-type $ Fn (Fn Number (-> R)) (-> (Option R)) (:generics R)
  Some $ f 1

defn fold-empty-result-map (entries)
  fn-type $ Fn (List String) (-> (Result (Map String Number) String))
  let
      init $ Result :ok ({})
    foldl entries init $ fn (acc item)
      fn-type $ Fn (Result (Map String Number) String) String (-> (Result (Map String Number) String))
      match acc
        (:err e) (Result :err e)
        (:ok m) (Result :ok $ &map:assoc m item 1)

defn open-return-empty-map ()
  fn-type $ Fn (-> (Option (Result (Map String Number) String)))
  wrap-open $ fn (n)
    fn-type $ Fn Number (-> (Result (Map String Number) String))
    Result :ok ({})

defn map-indexed-empty-result (xs)
  fn-type $ Fn (List String) (-> (List (Result (Map String Number) String)))
  let
      mapped $ map-indexed xs $ fn (idx item)
        fn-type $ Fn Number String (-> (Result (Map String Number) String))
        Result :ok ({})
    , mapped

defn pure-redundant-map (xs)
  fn-type $ Fn (List Number) (-> (List Number))
  .map xs $ fn (n)
    fn-type $ Fn Number (-> Number)
    &+ n 1
"#,
    )
    .expect("container test snippet parses"),
  );
  set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear caches");

  let prep_warnings = RefCell::new(vec![]);
  for def in ["Box", "wrap-open"] {
    ensure_ns_def_compiled(app_ns, def, &prep_warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("{def} failed to compile: {err:?}"));
  }
  let warnings = RefCell::new(vec![]);
  for def in [
    "fold-empty-result-map",
    "open-return-empty-map",
    "map-indexed-empty-result",
    "pure-redundant-map",
  ] {
    ensure_ns_def_compiled(app_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|err| panic!("{def} failed to compile: {err:?}"));
  }
  assert!(
    warnings.borrow().is_empty(),
    "expected 0 preprocess warnings, got: {:?}",
    warnings.borrow()
  );

  let sites = redundant_hint_sites();
  let defs: Vec<String> = sites.iter().map(|site| format!("{}/{}", site.ns, site.def)).collect();
  assert_eq!(
    defs,
    vec![format!("{app_ns}/pure-redundant-map")],
    "empty-container return-context and fold hints must NOT be marked redundant: {sites:?}"
  );
  clear_redundant_hint_sites();
}

#[test]
fn non_negative_int_literal_rejects_negative_fractional_and_non_finite() {
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(0.0)), Some(0));
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(2.0)), Some(2));
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(-1.0)), None);
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(1.5)), None);
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(f64::NAN)), None);
  assert_eq!(type_inference::non_negative_int_literal(&Calcit::Number(f64::INFINITY)), None);
}

#[test]
fn retired_runtime_eval_emits_e_removed_syntax_and_preserves_local_shadowing() {
  let _guard = program::lock_program_test_state();
  let compile_def = |ns: &str, defs_block: &str, check_def: &str| -> Result<(), CalcitErr> {
    let snapshot_text = format!(
      r#"{{}} (:about |) (:package |eval-retired)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{check_def}) (:mode :native) (:reload-fn '{ns}/{check_def})
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
{defs_block}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns}
"#
    );
    let edn = cirru_edn::parse(&snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(ns, check_def, &warnings, &CallStackList::default())
  };

  let bare_err = compile_def(
    "eval-retired.bare",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            eval $ quote 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    "main!",
  )
  .expect_err("bare runtime eval must fail");
  assert_eq!(bare_err.code(), Some("E_REMOVED_SYNTAX"), "err: {bare_err}");

  let qualified_err = compile_def(
    "eval-retired.qualified",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            calcit.core/eval $ quote 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    "main!",
  )
  .expect_err("qualified calcit.core/eval must fail");
  assert_eq!(qualified_err.code(), Some("E_REMOVED_SYNTAX"), "err: {qualified_err}");

  compile_def(
    "eval-retired.shadow",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((eval 42))
              , eval
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    "main!",
  )
  .expect("local variable named eval must remain valid");

  compile_def(
    "eval-retired.quoted",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _sym 'eval
                _form $ quote (eval 1)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
    "main!",
  )
  .expect("quoted eval symbol/form must remain valid");
}

#[test]
fn retired_hint_fn_alias_fails_with_e_removed_syntax_while_preserving_locals_and_quotes() {
  let _guard = program::lock_program_test_state();

  let compile_def = |ns: &str, defs_edn: &str, check_def: &str| {
    let raw = format!(
      r#"{{}} (:package |hint-fn-retired-test)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{check_def}) (:mode :native) (:reload-fn '{ns}/{check_def}) (:target :native)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
{defs_edn}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns}
"#
    );
    let mut snap = crate::load_core_snapshot().expect("embedded core");
    let parsed = cirru_edn::parse(&raw).expect("parse snapshot");
    let app = crate::snapshot::load_snapshot_data(&parsed, "hint-fn-retired.cirru").expect("load snapshot");
    for (k, v) in app.files {
      snap.files.insert(k, v);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(ns, check_def, &warnings, &CallStackList::default())
  };

  let bare_err = compile_def(
    "hint-fn-retired.bare",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! (x)
            hint-fn $ Fn Number (-> Number)
            , x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)"#,
    "main!",
  )
  .expect_err("bare hint-fn must fail");
  assert_eq!(bare_err.code(), Some("E_REMOVED_SYNTAX"), "err: {bare_err}");
  assert!(
    bare_err.msg.contains("0.69.0") && bare_err.msg.contains("fn-type") && bare_err.msg.contains("calcit edit format"),
    "err: {bare_err}"
  );

  let qualified_err = compile_def(
    "hint-fn-retired.qualified",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            calcit.core/hint-fn Async
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
    "main!",
  )
  .expect_err("qualified calcit.core/hint-fn must fail");
  assert_eq!(qualified_err.code(), Some("E_REMOVED_SYNTAX"), "err: {qualified_err}");

  compile_def(
    "hint-fn-retired.shadow",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let ((hint-fn 42))
              , hint-fn
          :examples $ []
          :schema $ quote $ Fn (-> Number)"#,
    "main!",
  )
  .expect("local variable named hint-fn must remain valid");

  compile_def(
    "hint-fn-retired.quoted",
    r#"        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _sym 'hint-fn
                _form $ quote (hint-fn $ Fn Number (-> Number))
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)"#,
    "main!",
  )
  .expect("quoted hint-fn symbol/form must remain valid");
}

#[test]
fn retired_hint_fn_in_dependency_module_suggests_refreshing_deps() {
  let _guard = program::lock_program_test_state();

  let raw = r#"{} (:package |hint-fn-dep-test)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            dep.legacy/helper 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'local-legacy $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn local-legacy (x)
            hint-fn $ Fn Number (-> Number)
            , x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require
            dep.legacy :as dep.legacy
    'dep.legacy $ %{} 'FileEntry
      :defs $ {}
        'helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn helper (x)
            hint-fn $ Fn Number (-> Number)
            , x
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns dep.legacy
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let parsed = cirru_edn::parse(raw).expect("parse snapshot");
  let app = crate::snapshot::load_snapshot_data(&parsed, "hint-fn-dep.cirru").expect("load snapshot");
  for (k, v) in app.files {
    snap.files.insert(k, v);
  }
  // Only `app.main` belongs to the project; `dep.legacy` simulates a dependency in `.calcit/modules`.
  set_project_namespaces(&HashSet::from(["app.main".to_owned()]));
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }

  let dep_warnings = RefCell::new(vec![]);
  let dep_err =
    ensure_ns_def_compiled("app.main", "main!", &dep_warnings, &CallStackList::default()).expect_err("dependency hint-fn must fail");
  assert_eq!(dep_err.code(), Some("E_REMOVED_SYNTAX"), "err: {dep_err}");
  assert!(
    dep_err.msg.contains("dep.legacy")
      && dep_err.msg.contains("caps")
      && dep_err.msg.contains("deps.cirru")
      && dep_err.msg.contains(".calcit/modules"),
    "dependency E_REMOVED_SYNTAX should suggest refreshing deps, got: {}",
    dep_err.msg
  );
  assert!(
    !dep_err.msg.contains("calcit edit format"),
    "dependency E_REMOVED_SYNTAX should not suggest running calcit edit format on project Snapshot, got: {}",
    dep_err.msg
  );

  let local_warnings = RefCell::new(vec![]);
  let local_err = ensure_ns_def_compiled("app.main", "local-legacy", &local_warnings, &CallStackList::default())
    .expect_err("project hint-fn must fail");
  assert_eq!(local_err.code(), Some("E_REMOVED_SYNTAX"), "err: {local_err}");
  assert!(
    local_err.msg.contains("fn-type") && local_err.msg.contains("calcit edit format"),
    "project E_REMOVED_SYNTAX should suggest fn-type and calcit edit format, got: {}",
    local_err.msg
  );
  assert!(
    !local_err.msg.contains(".calcit/modules"),
    "project E_REMOVED_SYNTAX must not mention .calcit/modules, got: {}",
    local_err.msg
  );
}

#[test]
fn cond_exhaustiveness_rejects_missing_true_and_else_aliases_while_allowing_true_fallbacks() {
  let _guard = lock_preprocess_test_state();

  let compile_def = |ns: &str, defs_edn: &str, check_def: &str| {
    let raw = format!(
      r#"{{}} (:package |cond-exhaustiveness-test)
  :entries $ {{}}
    :default $ {{}} (:description |) (:init-fn '{ns}/{check_def}) (:mode :native) (:reload-fn '{ns}/{check_def}) (:target :native)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}}
    '{ns} $ %{{}} 'FileEntry
      :defs $ {{}}
{defs_edn}
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns {ns}
"#
    );
    let mut snap = crate::load_core_snapshot().expect("embedded core");
    let parsed = cirru_edn::parse(&raw).expect("parse snapshot");
    let app = crate::snapshot::load_snapshot_data(&parsed, "cond-test.cirru").expect("load snapshot");
    for (k, v) in app.files {
      snap.files.insert(k, v);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(ns, check_def, &warnings, &CallStackList::default())
  };

  let missing_true = compile_def(
    "cond-trap.missing",
    r#"        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (flag)
            cond
              flag 1
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)"#,
    "pick",
  )
  .expect_err("cond without final true must fail");
  assert_eq!(missing_true.code(), Some("E_MATCH_NOT_EXHAUSTIVE"), "err: {missing_true}");
  assert!(missing_true.msg.contains("final `true` branch"), "err: {missing_true}");

  let keyword_else = compile_def(
    "cond-trap.tag-else",
    r#"        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (flag)
            cond
              flag 1
              :else 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)"#,
    "pick",
  )
  .expect_err("cond with :else instead of true must fail");
  assert_eq!(keyword_else.code(), Some("E_MATCH_NOT_EXHAUSTIVE"), "err: {keyword_else}");
  assert!(
    keyword_else.msg.contains("not `:else`"),
    "expected explicit :else guidance: {keyword_else}"
  );
  assert!(
    keyword_else
      .hint
      .as_deref()
      .unwrap_or_default()
      .contains("Replace `:else` with `true`"),
    "expected explicit :else hint: {:?}",
    keyword_else.hint
  );

  let sym_else = compile_def(
    "cond-trap.sym-else",
    r#"        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (flag)
            cond
              flag 1
              else 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)"#,
    "pick",
  )
  .expect_err("cond with symbol else instead of true must fail");
  assert_eq!(sym_else.code(), Some("E_MATCH_NOT_EXHAUSTIVE"), "err: {sym_else}");
  assert!(sym_else.msg.contains("not `else`"), "expected explicit else guidance: {sym_else}");

  compile_def(
    "cond-trap.valid-value",
    r#"        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (flag)
            cond
              flag 1
              true 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)"#,
    "pick",
  )
  .expect("cond with final true fallback in value position must pass");

  compile_def(
    "cond-trap.valid-unit",
    r#"        'log-flag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn log-flag (flag)
            cond
              flag (println |yes)
              true &unit
          :examples $ []
          :schema $ quote $ Fn Bool (-> Unit)"#,
    "log-flag",
  )
  .expect("cond with final true &unit in Unit position must pass");
}

#[test]
fn bare_js_object_type_alias_still_triggers_untyped_access_and_nullable_deref_gates() {
  let _guard = lock_preprocess_test_state();
  let _strict = StrictTypesGuard::new(true);

  let raw = r#"{} (:package |js-alias-test)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'js-alias.app/read-raw) (:mode :js) (:reload-fn 'js-alias.app/read-raw) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'js-alias.app $ %{} 'FileEntry
      :defs $ {}
        'RawHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype RawHost JsObject
          :examples $ []
        'MaybeRaw $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype MaybeRaw (JsNullish JsObject)
          :examples $ []
        'read-raw $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-raw (x)
            .-value x
          :examples $ []
          :schema $ quote $ Fn RawHost (-> Dynamic) (:features :js-ffi) (:open :host)
        'deref-maybe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn deref-maybe (x)
            .-value x
          :examples $ []
          :schema $ quote $ Fn MaybeRaw (-> Dynamic) (:features :js-ffi) (:open :host)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-alias.app
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let parsed = cirru_edn::parse(raw).expect("parse snapshot");
  let app = crate::snapshot::load_snapshot_data(&parsed, "js-alias.cirru").expect("load snapshot");
  for (k, v) in app.files {
    snap.files.insert(k, v);
  }
  let project_ns: HashSet<String> = HashSet::from(["js-alias.app".to_owned()]);
  set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }

  let warnings = RefCell::new(vec![]);
  let raw_err = ensure_ns_def_compiled("js-alias.app", "read-raw", &warnings, &CallStackList::default())
    .expect_err("type alias to bare JsObject must still fail untyped static field access");
  assert_eq!(raw_err.code(), Some("E_JS_FFI_CONTRACT"), "err: {raw_err}");
  assert!(raw_err.msg.contains(".-value"), "err: {raw_err}");

  let warnings = RefCell::new(vec![]);
  let nullable_err = ensure_ns_def_compiled("js-alias.app", "deref-maybe", &warnings, &CallStackList::default())
    .expect_err("type alias to JsNullish JsObject must still fail raw dereference");
  assert_eq!(nullable_err.code(), Some("E_JS_FFI_CONTRACT"), "err: {nullable_err}");
  assert!(nullable_err.msg.contains("JsNullish"), "err: {nullable_err}");
}

#[test]
fn runtime_type_predicate_boundary_policy_enforces_open_reason_and_deny_flag() {
  let _guard = lock_preprocess_test_state();
  let _deny = DenyMigrationWarningsGuard::new(false);

  let raw = r#"{} (:package |runtime-pred-policy)
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'pred.app/plain) (:mode :native) (:reload-fn 'pred.app/plain) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'pred.app $ %{} 'FileEntry
      :defs $ {}
        'plain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn plain (x)
            number? x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool)
        'open-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-host (x)
            tag? x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :host)
        'open-decode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-decode (x)
            tag? x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :decode)
        'open-reflect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-reflect (x)
            number? x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns pred.app
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let parsed = cirru_edn::parse(raw).expect("parse snapshot");
  let app = crate::snapshot::load_snapshot_data(&parsed, "pred-policy.cirru").expect("load snapshot");
  for (k, v) in app.files {
    snap.files.insert(k, v);
  }
  let project_ns: HashSet<String> = HashSet::from(["pred.app".to_owned()]);
  set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }

  // Plain function: E_RUNTIME_TYPE_PREDICATE (blocking advisory).
  take_advisories();
  let warnings = RefCell::new(vec![]);
  let _ = ensure_ns_def_compiled("pred.app", "plain", &warnings, &CallStackList::default());
  let (blocking, notes) = split_blocking_advisories(take_advisories());
  assert!(
    blocking
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR)),
    "plain function must emit blocking E_RUNTIME_TYPE_PREDICATE: blocking={blocking:?}, notes={notes:?}"
  );

  // (:open :host) is NOT :reflect/:decode, so it must still emit blocking E_RUNTIME_TYPE_PREDICATE.
  take_advisories();
  let warnings = RefCell::new(vec![]);
  let _ = ensure_ns_def_compiled("pred.app", "open-host", &warnings, &CallStackList::default());
  let (blocking, notes) = split_blocking_advisories(take_advisories());
  assert!(
    blocking
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_ERROR)),
    "(:open :host) must still emit blocking E_RUNTIME_TYPE_PREDICATE: blocking={blocking:?}, notes={notes:?}"
  );

  // (:open :decode) downgrades to W_RUNTIME_TYPE_PREDICATE (note by default, blocking when denied).
  take_advisories();
  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled("pred.app", "open-decode", &warnings, &CallStackList::default()).expect("open-decode compiles");
  let decode_advisories = take_advisories();
  let (blocking, notes) = split_blocking_advisories(decode_advisories.clone());
  assert!(blocking.is_empty(), "open-decode should not block by default: {blocking:?}");
  assert!(
    notes
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING)),
    "open-decode should emit W_RUNTIME_TYPE_PREDICATE note: {notes:?}"
  );
  set_deny_migration_warnings(true);
  let (blocking_denied, notes_denied) = split_blocking_advisories(decode_advisories);
  assert!(
    blocking_denied
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING)),
    "open-decode W_RUNTIME_TYPE_PREDICATE must block when --deny-migration-warnings is enabled: blocking={blocking_denied:?}, notes={notes_denied:?}"
  );

  // (:open :reflect) also downgrades to W_RUNTIME_TYPE_PREDICATE and blocks when denied.
  set_deny_migration_warnings(false);
  take_advisories();
  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled("pred.app", "open-reflect", &warnings, &CallStackList::default()).expect("open-reflect compiles");
  let reflect_advisories = take_advisories();
  let (blocking, notes) = split_blocking_advisories(reflect_advisories.clone());
  assert!(blocking.is_empty(), "open-reflect should not block by default: {blocking:?}");
  assert!(
    notes
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING)),
    "open-reflect should emit W_RUNTIME_TYPE_PREDICATE note: {notes:?}"
  );
  set_deny_migration_warnings(true);
  let (blocking_denied, _) = split_blocking_advisories(reflect_advisories);
  assert!(
    blocking_denied
      .iter()
      .any(|w| w.code() == Some(crate::snapshot::RUNTIME_TYPE_PREDICATE_WARNING)),
    "open-reflect W_RUNTIME_TYPE_PREDICATE must block when denied"
  );
}

#[test]
fn macro_provenance_promotes_caller_call_site_over_template_and_synthetic_locations_while_preserving_deeper_caller_coords() {
  let call_site = NodeLocation::new(Arc::from("app.main"), Arc::from("comp-home"), Arc::from(vec![3, 2]));
  let deeper_caller = NodeLocation::new(Arc::from("app.main"), Arc::from("comp-home"), Arc::from(vec![3, 2, 1]));
  let template_loc = NodeLocation::new(Arc::from("respo.core"), Arc::from("div"), Arc::from(vec![4, 1]));
  let same_ns_macro_loc = NodeLocation::new(Arc::from("app.main"), Arc::from("bad-add"), Arc::from(vec![3, 1]));
  let generated_loc = NodeLocation::new(Arc::from("app.main"), Arc::from(GENERATED_DEF), Arc::from(vec![]));
  let empty_coord_loc = NodeLocation::new(Arc::from("app.main"), Arc::from("comp-home"), Arc::from(vec![]));

  // 1. Template warning promotes to caller `call_site` and preserves template origin in note.
  let mut template_warning = LocatedWarning::new("[Error] template mismatch".to_owned(), template_loc.clone());
  attach_macro_provenance_to_warning(&mut template_warning, "respo.core/div", Some(&call_site));
  assert_eq!(template_warning.location(), &call_site);
  assert!(
    template_warning
      .message()
      .contains("expanded from macro `respo.core/div` at app.main/comp-home @3.2"),
    "expected call-site provenance note, got: {}",
    template_warning.message()
  );
  assert!(
    template_warning.message().contains("template respo.core/div @4.1"),
    "expected template origin in provenance note, got: {}",
    template_warning.message()
  );

  // 2. Same-namespace macro template location also promotes to caller `call_site`.
  let mut same_ns_warning = LocatedWarning::new("[Error] same-ns macro mismatch".to_owned(), same_ns_macro_loc);
  attach_macro_provenance_to_warning(&mut same_ns_warning, "app.main/bad-add", Some(&call_site));
  assert_eq!(same_ns_warning.location(), &call_site);

  // 3. Synthetic `gen%` and empty-coord caller locations promote to caller `call_site`.
  for loc in [generated_loc.clone(), empty_coord_loc] {
    let mut synthetic_warning = LocatedWarning::new("[Error] synthetic mismatch".to_owned(), loc);
    attach_macro_provenance_to_warning(&mut synthetic_warning, "app.main/wrap", Some(&call_site));
    assert_eq!(synthetic_warning.location(), &call_site);
  }

  // 4. An already-more-specific caller coordinate (`@3.2.1` inside `@3.2`) is preserved untouched,
  // including across nested macro expansions where the inner macro's call site is inside an outer template.
  let mut specific_warning = LocatedWarning::new("[Error] specific arg mismatch".to_owned(), deeper_caller.clone());
  builtins::meta::with_compiling_def("app.main", "comp-home", || {
    attach_macro_provenance_to_warning(&mut specific_warning, "respo.core/create-element-macro", Some(&template_loc));
    attach_macro_provenance_to_warning(&mut specific_warning, "respo.core/div", Some(&call_site));
    Ok::<(), ()>(())
  })
  .expect("nested provenance attachment");
  assert_eq!(specific_warning.location(), &deeper_caller);

  // 5. Errors mirror the exact same primary location promotion and specific-caller preservation.
  let mut template_err = CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    "template type failure",
    &CallStackList::default(),
    Some(template_loc.clone()),
  );
  attach_macro_provenance_to_error(&mut template_err, "respo.core/div", Some(&call_site), true);
  assert_eq!(template_err.location.as_deref(), Some(&call_site));
  assert!(template_err.msg.contains("template respo.core/div @4.1"), "{}", template_err.msg);

  let mut generated_err = CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    "synthetic type failure",
    &CallStackList::default(),
    Some(generated_loc),
  );
  attach_macro_provenance_to_error(&mut generated_err, "calcit.core/let?", Some(&call_site), false);
  assert_eq!(generated_err.location.as_deref(), Some(&call_site));

  let mut specific_err = CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    "specific arg failure",
    &CallStackList::default(),
    Some(deeper_caller.clone()),
  );
  builtins::meta::with_compiling_def("app.main", "comp-home", || {
    attach_macro_provenance_to_error(&mut specific_err, "respo.core/inner", Some(&template_loc), true);
    attach_macro_provenance_to_error(&mut specific_err, "respo.core/div", Some(&call_site), true);
    Ok::<(), ()>(())
  })
  .expect("nested error provenance attachment");
  assert_eq!(specific_err.location.as_deref(), Some(&deeper_caller));
}

#[test]
fn user_macro_expansion_recovers_deepest_caller_argument_or_call_site_location() {
  let _guard = lock_preprocess_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let ui_ns = "tests.ui-macros";
  let app_ns = "tests.ui-caller";

  let make_entry = |ns: &str, def_name: &str, snippet: &str, schema: CalcitTypeAnnotation| {
    let parsed = cirru_parser::parse(snippet).expect("parse test def");
    let code = code_to_calcit(&parsed[0], ns, def_name, vec![]).expect("code_to_calcit test def");
    (
      Arc::from(def_name),
      program::ProgramDefEntry {
        tags: Default::default(),
        code,
        schema: Arc::new(schema),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    )
  };

  let map_tag_string = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::String),
  ));

  let nullary_macro_schema =
    CalcitTypeAnnotation::Macro(Arc::new(strict_macro_signature(vec![], vec![], None, MacroExpansionType::Dynamic)));
  let unary_macro_schema = CalcitTypeAnnotation::Macro(Arc::new(strict_macro_signature(
    vec![MacroSyntaxType::Syntax],
    vec![],
    None,
    MacroExpansionType::Dynamic,
  )));

  let mut ui_defs = HashMap::new();
  ui_defs.extend([
    make_entry(
      ui_ns,
      "create-box",
      "defn create-box (tag attrs)\n  , &unit",
      CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Tag), map_tag_string],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
    ),
    make_entry(
      ui_ns,
      "div-box",
      "defmacro div-box (attrs)\n  quasiquote $ create-box :div ~attrs",
      unary_macro_schema.clone(),
    ),
    make_entry(
      ui_ns,
      "bad-template-add",
      "defmacro bad-template-add (x)\n  quasiquote $ &+ ~x |oops",
      unary_macro_schema,
    ),
    make_entry(
      ui_ns,
      "bad-box",
      "defmacro bad-box ()\n  quasiquote $ create-box :div 999",
      nullary_macro_schema,
    ),
  ]);

  let app_imports = HashMap::from([
    (
      Arc::from("div-box"),
      Arc::new(program::ImportRule::NsReferDef(Arc::from(ui_ns), Arc::from("div-box"))),
    ),
    (
      Arc::from("bad-template-add"),
      Arc::new(program::ImportRule::NsReferDef(Arc::from(ui_ns), Arc::from("bad-template-add"))),
    ),
    (
      Arc::from("bad-box"),
      Arc::new(program::ImportRule::NsReferDef(Arc::from(ui_ns), Arc::from("bad-box"))),
    ),
  ]);

  let mut app_defs = HashMap::new();
  app_defs.extend([
    // Compound argument `({} (:color bad-color))` passed into cross-namespace macro `div-box`:
    // `bad-color` is at `[3, 1, 1, 1]` inside `(div-box ({} (:color bad-color)))` (`[3]`).
    make_entry(
      app_ns,
      "comp-card",
      "defn comp-card (bad-color)\n  div-box\n    {} $ :color bad-color",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit)),
    ),
    // Proc mismatch inside macro template (`(&+ ~x |oops)`) keeps its caller-owned macro symbol coordinate `[3, 1, 0]`.
    make_entry(
      app_ns,
      "use-bad-template",
      "defn use-bad-template (n)\n  do\n    bad-template-add n\n    , &unit",
      CalcitTypeAnnotation::from_function_parts(vec![Arc::new(CalcitTypeAnnotation::Number)], Arc::new(CalcitTypeAnnotation::Unit)),
    ),
    // Function call mismatch inside macro template with no caller symbols (`(create-box :div 999)`)
    // would otherwise fall back to `gen%` / template def; macro boundary recovery promotes caller call site `[3, 1]`.
    make_entry(
      app_ns,
      "use-bad-box",
      "defn use-bad-box ()\n  do\n    bad-box\n    , &unit",
      CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Unit)),
    ),
  ]);

  {
    let mut program_code = program::PROGRAM_CODE_DATA.write().expect("open program code");
    program_code.extend(program::extract_program_data(&core).expect("core source"));
    program_code.insert(
      Arc::from(ui_ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: ui_defs,
      },
    );
    program_code.insert(
      Arc::from(app_ns),
      program::ProgramFileData {
        import_map: app_imports,
        defs: app_defs,
      },
    );
  }

  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");

  let card_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(app_ns, "comp-card", &card_warnings, &CallStackList::default()).expect("compile comp-card");
  let card_list = card_warnings.borrow();
  let card_mismatch = card_list
    .iter()
    .find(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
    .unwrap_or_else(|| panic!("expected E_FN_ARG_TYPE_MISMATCH for comp-card, got: {card_list:?}"));
  assert_eq!(card_mismatch.location().ns.as_ref(), app_ns);
  assert_eq!(card_mismatch.location().def.as_ref(), "comp-card");
  assert_eq!(
    card_mismatch.location().coord.as_slice(),
    &[3, 1, 1, 1],
    "expected deepest caller argument coordinate inside compound map arg, got: {:?}",
    card_mismatch.location()
  );

  let template_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(app_ns, "use-bad-template", &template_warnings, &CallStackList::default()).expect("compile use-bad-template");
  let template_list = template_warnings.borrow();
  let template_mismatch = template_list
    .iter()
    .find(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
    .unwrap_or_else(|| panic!("expected E_FN_ARG_TYPE_MISMATCH for use-bad-template, got: {template_list:?}"));
  assert_eq!(template_mismatch.location().ns.as_ref(), app_ns);
  assert_eq!(template_mismatch.location().def.as_ref(), "use-bad-template");
  assert_eq!(
    template_mismatch.location().coord.as_slice(),
    &[3, 1, 0],
    "expected caller macro head coordinate in caller def rather than macro template def, got: {:?}",
    template_mismatch.location()
  );

  let box_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(app_ns, "use-bad-box", &box_warnings, &CallStackList::default()).expect("compile use-bad-box");
  let box_list = box_warnings.borrow();
  let box_mismatch = box_list
    .iter()
    .find(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH"))
    .unwrap_or_else(|| panic!("expected E_FN_ARG_TYPE_MISMATCH for use-bad-box, got: {box_list:?}"));
  assert_eq!(box_mismatch.location().ns.as_ref(), app_ns);
  assert_eq!(box_mismatch.location().def.as_ref(), "use-bad-box");
  assert_eq!(
    box_mismatch.location().coord.as_slice(),
    &[3, 1],
    "expected macro call-site coordinate `[3, 1]` promoted over `gen%` / template def, got: {:?}",
    box_mismatch.location()
  );
}

#[test]
fn assert_type_propagates_expected_type_bidirectionally_to_literals_constructors_and_fns() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.assert_type_bidir";
  let snapshot_text = r#"
{} (:package |tests)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |tests.assert_type_bidir/main) (:reload-fn |tests.assert_type_bidir/main) (:version |0.0.1)
      :modules $ []
  :files $ {}
    'tests.assert_type_bidir $ %{} 'FileEntry
      :ns $ %{} 'CodeEntry (:doc "|")
        :code $ quote
          ns tests.assert_type_bidir
      :defs $ {}
        'Status $ %{} 'CodeEntry (:doc "|")
          :code $ quote
            defenum Status
              :idle
              :busy Number
        'empty-list-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (List Number)
          :code $ quote
            defn empty-list-typed ()
              assert-type ([]) (List Number)
        'list-of-fns-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (List (Fn Number (-> Number)))
          :code $ quote
            defn list-of-fns-typed ()
              assert-type
                [] $ fn (x) (+ x 1)
                List $ Fn Number (-> Number)
        'empty-map-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Map Tag Number)
          :code $ quote
            defn empty-map-typed ()
              assert-type ({}) (Map Tag Number)
        'map-of-fns-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Map Tag (Fn Number (-> Number)))
          :code $ quote
            defn map-of-fns-typed ()
              assert-type
                {} $ :inc (fn (x) (+ x 1))
                Map Tag $ Fn Number (-> Number)
        'empty-set-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Set String)
          :code $ quote
            defn empty-set-typed ()
              assert-type (#{}) (Set String)
        'none-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Option Number)
          :code $ quote
            defn none-typed ()
              assert-type None (Option Number)
        'some-fn-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Option (Fn Number (-> Number)))
          :code $ quote
            defn some-fn-typed ()
              assert-type
                Some $ fn (x) (+ x 1)
                Option $ Fn Number (-> Number)
        'result-ok-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Result Number String)
          :code $ quote
            defn result-ok-typed ()
              assert-type (Result :ok 42) (Result Number String)
        'result-err-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Result Number String)
          :code $ quote
            defn result-err-typed ()
              assert-type (Result :err |boom) (Result Number String)
        'enum-tag-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> Status
          :code $ quote
            defn enum-tag-typed ()
              assert-type :idle Status
        'inline-fn-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Fn Number (-> Number))
          :code $ quote
            defn inline-fn-typed ()
              assert-type
                fn (x) (+ x 1)
                Fn Number (-> Number)
        'emit-io $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn String (-> Unit) (:features :io)
          :code $ quote
            defn emit-io (msg)
              do msg &unit
        'inline-io-fn-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Fn String (-> Unit) (:features :io))
          :code $ quote
            defn inline-io-fn-typed ()
              assert-type
                fn (msg) (emit-io msg)
                Fn String (-> Unit) (:features :io)
        'inline-async-fn-typed $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> (Fn Number (-> Number) (:async))
          :code $ quote
            defn inline-async-fn-typed ()
              assert-type
                fn (x) (+ x 1)
                Fn Number (-> Number) (:async)
        'main $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> Unit
          :code $ quote
            defn main () &unit
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([file_ns.to_owned()]);
  set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");

  let defs = [
    "Status",
    "empty-list-typed",
    "list-of-fns-typed",
    "empty-map-typed",
    "map-of-fns-typed",
    "empty-set-typed",
    "none-typed",
    "some-fn-typed",
    "result-ok-typed",
    "result-err-typed",
    "enum-tag-typed",
    "inline-fn-typed",
    "inline-io-fn-typed",
    "inline-async-fn-typed",
  ];
  let warnings = RefCell::new(vec![]);
  for def in defs {
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {file_ns}/{def} failed: {e}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == file_ns)
    .cloned()
    .collect();
  assert!(
    project_warnings.is_empty(),
    "expected zero warnings for bidirectional assert-type forms, got: {project_warnings:?}"
  );
}

#[test]
fn closed_exact_numeric_refinement_arithmetic_preserves_refinement_and_degrades_unsound_mixes() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.closed_numeric_arith";
  let snapshot_text = r#"
{} (:package |tests)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |tests.closed_numeric_arith/main) (:reload-fn |tests.closed_numeric_arith/main) (:version |0.0.1)
      :modules $ []
  :files $ {}
    'tests.closed_numeric_arith $ %{} 'FileEntry
      :ns $ %{} 'CodeEntry (:doc "|")
        :code $ quote
          ns tests.closed_numeric_arith
      :defs $ {}
        'inc-i64 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Int64 (-> Int64)
          :code $ quote
            defn inc-i64 (i)
              + i 1
        'add-lit-left-i64 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Int64 (-> Int64)
          :code $ quote
            defn add-lit-left-i64 (i)
              &+ 1 i
        'sub-i64 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Int64 Int64 (-> Int64)
          :code $ quote
            defn sub-i64 (a b)
              &- a b
        'mul-i32 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Int32 Int32 (-> Int32)
          :code $ quote
            defn mul-i32 (a b)
              * a b
        'inc-u32 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn UInt32 (-> UInt32)
          :code $ quote
            defn inc-u32 (u)
              inc u
        'scale-f32 $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn Float32 (-> Float32)
          :code $ quote
            defn scale-f32 (x)
              &* x 0.5
        'main $ %{} 'CodeEntry (:doc "|")
          :schema $ quote
            Fn $ -> Unit
          :code $ quote
            defn main () &unit
"#;

  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([file_ns.to_owned()]);
  set_project_namespaces(&project_ns);
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
    *data = program::extract_program_data(&snap).expect("extract program data");
  }
  let core_warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(
    calcit::CORE_NS,
    calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");

  let warnings = RefCell::new(vec![]);
  for def in ["inc-i64", "add-lit-left-i64", "sub-i64", "mul-i32", "inc-u32", "scale-f32"] {
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {file_ns}/{def} failed: {e}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == file_ns)
    .cloned()
    .collect();
  assert!(
    project_warnings.is_empty(),
    "expected zero warnings for closed numeric refinement arithmetic, got: {project_warnings:?}"
  );

  // Direct type-inference checks for both preservation and degradation cases.
  let mut scope = ScopeTypes::new();
  let i64_ty = Arc::new(CalcitTypeAnnotation::Numeric(calcit::CalcitNumericRefinement::Int64));
  let i32_ty = Arc::new(CalcitTypeAnnotation::Numeric(calcit::CalcitNumericRefinement::Int32));
  let u32_ty = Arc::new(CalcitTypeAnnotation::Numeric(calcit::CalcitNumericRefinement::UInt32));
  let i8_ty = Arc::new(CalcitTypeAnnotation::Numeric(calcit::CalcitNumericRefinement::Int8));
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  scope.insert(Arc::from("i64_a"), i64_ty.clone());
  scope.insert(Arc::from("i32_a"), i32_ty.clone());
  scope.insert(Arc::from("i32_b"), i32_ty.clone());
  scope.insert(Arc::from("u32_a"), u32_ty);
  scope.insert(Arc::from("i8_a"), i8_ty);
  scope.insert(Arc::from("num_a"), num_ty.clone());

  let sym = |name: &str| {
    Calcit::Local(calcit::CalcitLocal {
      idx: 0,
      sym: Arc::from(name),
      info: Arc::new(calcit::CalcitSymbolInfo {
        at_ns: Arc::from(file_ns),
        at_def: Arc::from("test"),
      }),
      location: None,
      type_info: scope.get(name).unwrap().clone(),
    })
  };
  let core_import = |name: &str| {
    Calcit::Import(calcit::CalcitImport {
      ns: Arc::from(calcit::CORE_NS),
      def: Arc::from(name),
      info: Arc::new(calcit::ImportInfo::Core { at_ns: Arc::from(file_ns) }),
      def_id: None,
    })
  };

  // Preserves Int64 for (+ i64_a 1) and (&+ i64_a 1).
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("+"), sym("i64_a"), Calcit::Number(1.0)]), &scope),
    Some(i64_ty.clone())
  );
  assert_eq!(
    type_inference::infer_type_from_expr(
      &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), sym("i64_a"), Calcit::Number(1.0)]),
      &scope
    ),
    Some(i64_ty)
  );
  // Preserves Int32 for (* i32_a i32_b) and (&* i32_a i32_b).
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("*"), sym("i32_a"), sym("i32_b")]), &scope),
    Some(i32_ty.clone())
  );
  assert_eq!(
    type_inference::infer_type_from_expr(
      &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeMultiply), sym("i32_a"), sym("i32_b")]),
      &scope
    ),
    Some(i32_ty)
  );
  // Degrades to Number when literal is out of refinement range: (+ i64_a 1.5), (+ u32_a -1).
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("+"), sym("i64_a"), Calcit::Number(1.5)]), &scope),
    Some(num_ty.clone())
  );
  assert_eq!(
    type_inference::infer_type_from_expr(
      &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), sym("u32_a"), Calcit::Number(-1.0)]),
      &scope
    ),
    Some(num_ty.clone())
  );
  // Degrades to Number for unary negation on unsigned integer: (- u32_a).
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("-"), sym("u32_a")]), &scope),
    Some(num_ty.clone())
  );
  // Degrades to Number for mismatched refinements (+ i32_a i64_a), non-closed Int8 (+ i8_a 1), and plain Number (+ i64_a num_a).
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("+"), sym("i32_a"), sym("i64_a")]), &scope),
    Some(num_ty.clone())
  );
  assert_eq!(
    type_inference::infer_type_from_expr(
      &Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), sym("i8_a"), Calcit::Number(1.0)]),
      &scope
    ),
    Some(num_ty.clone())
  );
  assert_eq!(
    type_inference::infer_type_from_expr(&Calcit::from(vec![core_import("+"), sym("i64_a"), sym("num_a")]), &scope),
    Some(num_ty)
  );
}

#[test]
fn the_fn_with_generics_unification_binds_lexical_generics_and_metadata() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.the_fn_generics";
  let app_code = r#"
ns tests.the_fn_generics

defn outer-with-acc (init)
  fn-type $ Fn Acc (-> Acc) (:generics Acc)
  let
      f $ the (Fn Acc K V (-> Acc) (:generics K V)) $ fn (acc k v)
        let
            k2 $ the K k
            v2 $ the V v
          , acc
    f init 1 |a

defn standalone-generics ()
  fn-type $ Fn (-> Number)
  let
      f $ the (Fn Acc K V (-> Acc) (:generics Acc K V)) $ fn (acc k v)
        let
            k2 $ the K k
            v2 $ the V v
          , acc
    f 42 |k true

defn async-lambda ()
  fn-type $ Fn (-> (Fn Number (-> Number) (:async)))
  the (Fn Number (-> Number) (:async)) $ fn (x)
    &+ x 1

defn open-lambda ()
  fn-type $ Fn (-> (Fn Dynamic (-> Number) (:open :reflect)))
  the (Fn Dynamic (-> Number) (:open :reflect)) $ fn (x)
    , 1

defn log-io (x)
  fn-type $ Fn Number (-> Unit) (:features :io)
  , &unit

defn io-lambda ()
  fn-type $ Fn (-> (Fn Number (-> Number) (:features :io)))
  the (Fn Number (-> Number) (:features :io)) $ fn (x)
    log-io x
    , x

defn bad-return-type ()
  fn-type $ Fn (-> Number)
  let
      f $ the (Fn Acc K V (-> Acc) (:generics Acc K V)) $ fn (acc k v)
        , k
    f 1 |k true

defn bad-body-return-concrete ()
  fn-type $ Fn (-> Number)
  let
      f $ the (Fn Acc K V (-> Acc) (:generics Acc K V)) $ fn (acc k v)
        , 123
    f 1 |k true

defn bad-mismatch-arg ()
  fn-type $ Fn (-> Number)
  let
      f $ the (Fn Number (-> Number)) $ fn (x)
        count x
    f 1
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  for def in ["outer-with-acc", "standalone-generics", "async-lambda", "open-lambda", "io-lambda"] {
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("{file_ns}/{def} should compile cleanly: {e}"));
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == file_ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "expected 0 warnings for {file_ns}/{def}, got: {project_warnings:?}"
    );
  }

  // Runtime check on standalone-generics and outer-with-acc.
  let standalone_fn =
    runner::evaluate_symbol_from_program("standalone-generics", file_ns, None, &CallStackList::default()).expect("eval standalone");
  let Calcit::Fn { info: standalone_info, .. } = standalone_fn else {
    panic!("expected Fn for standalone-generics");
  };
  assert_eq!(
    runner::run_fn(&[], &standalone_info, &CallStackList::default()).expect("run standalone-generics"),
    Calcit::Number(42.0)
  );

  let outer_fn =
    runner::evaluate_symbol_from_program("outer-with-acc", file_ns, None, &CallStackList::default()).expect("eval outer-with-acc");
  let Calcit::Fn { info: outer_info, .. } = outer_fn else {
    panic!("expected Fn for outer-with-acc");
  };
  assert_eq!(
    runner::run_fn(&[Calcit::Number(99.0)], &outer_info, &CallStackList::default()).expect("run outer-with-acc"),
    Calcit::Number(99.0)
  );

  // Mismatched return types (K vs Acc, Number vs Acc) and mismatched param usage must fail.
  for bad_def in ["bad-return-type", "bad-body-return-concrete", "bad-mismatch-arg"] {
    let warnings = RefCell::new(vec![]);
    let res = ensure_ns_def_compiled(file_ns, bad_def, &warnings, &CallStackList::default());
    assert!(
      res.is_err() || !warnings.borrow().is_empty(),
      "expected type rejection for {file_ns}/{bad_def}, got Ok with 0 warnings"
    );
  }
}

#[test]
fn nested_match_enum_tuple_struct_literals_guards_and_exhaustiveness() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.nested_match";
  let app_code = r#"
ns tests.nested_match

defstruct User (:name String) (:age Number)

defn match-nested-enum (r)
  fn-type $ Fn (Result (Option Number) String) (-> Number)
  match r
    (:ok (:some x)) (&+ x 1)
    (:ok (:none)) 0
    (:err e) (count e)

defn match-tuple-top (p)
  fn-type $ Fn (Tuple Number Number) (-> Number)
  match p
    (&tuple a b) (&+ a b)

defn match-tuple-nested (r)
  fn-type $ Fn (Result (Tuple Number Number) String) (-> Number)
  match r
    (:ok (&tuple a b)) (&+ a b)
    (:err _) 0

defn match-struct-top (u)
  fn-type $ Fn User (-> Number)
  match u
    (User :name n :age a) (&+ (count n) a)

defn match-struct-nested (r)
  fn-type $ Fn (Result User String) (-> Number)
  match r
    (:ok (User :name |Ada :age a)) a
    (:ok (User :name _ :age _)) 0
    (:err _) -1

defn match-literal-subpatterns (r)
  fn-type $ Fn (Result Number String) (-> String)
  match r
    (:ok 200) |ok
    (:ok 404) |not-found
    (:ok _) |other
    (:err _) |err

defn match-bool-exhaustive (r)
  fn-type $ Fn (Result Bool String) (-> Number)
  match r
    (:ok true) 1
    (:ok false) 0
    (:err _) -1

defn match-tag-subpattern (r)
  fn-type $ Fn (Result Tag String) (-> Number)
  match r
    (:ok :admin) 10
    (:ok _) 1
    (:err _) 0

defn match-when-guards (r)
  fn-type $ Fn (Result Number String) (-> String)
  match r
    (:ok x) (:when (> x 10)) |big
    (:ok x) (:when (> x 0)) |pos
    (:ok _) |non-pos
    (:err _) |err

defn match-nested-when-fallthrough (r)
  fn-type $ Fn (Result (Option Number) String) (-> Number)
  match r
    (:ok (:some x)) (:when (> x 0)) x
    (:ok _) -1
    (:err _) -2

defn eval-once-test ()
  fn-type $ Fn (-> Number) (:features :state)
  let
      counter $ ref 0
      make-val $ fn ()
        fn-type $ Fn (-> (Result Number String)) (:features :state)
        swap! counter $ fn (n) (&+ n 1)
        Result :ok -5
      matched $ match (make-val)
        (:ok x) (:when (> x 10)) 100
        (:ok x) (:when (> x 0)) 50
        (:ok _) 1
        (:err _) 0
    &+ (&* (deref counter) 10) matched

defn run-all-ok ()
  fn-type $ Fn (-> (List Number))
  []
    match-nested-enum (Result :ok (Option :some 41))
    match-nested-enum (Result :ok (Option :none))
    match-nested-enum (Result :err |hi)
    match-tuple-top ([] 3 4)
    match-tuple-nested (Result :ok ([] 10 20))
    match-struct-top (User :name |Ada :age 30)
    match-struct-nested (Result :ok (User :name |Ada :age 36))
    match-struct-nested (Result :ok (User :name |Bob :age 20))
    match-bool-exhaustive (Result :ok true)
    match-bool-exhaustive (Result :ok false)
    match-tag-subpattern (Result :ok :admin)
    match-tag-subpattern (Result :ok :guest)
    match-nested-when-fallthrough (Result :ok (Option :some 7))
    match-nested-when-fallthrough (Result :ok (Option :some -5))
    match-nested-when-fallthrough (Result :ok (Option :none))
    match-nested-when-fallthrough (Result :err |boom)

defn run-guard-strings ()
  fn-type $ Fn (-> (List String))
  []
    match-literal-subpatterns (Result :ok 200)
    match-literal-subpatterns (Result :ok 404)
    match-literal-subpatterns (Result :ok 500)
    match-when-guards (Result :ok 20)
    match-when-guards (Result :ok 5)
    match-when-guards (Result :ok -3)
    match-when-guards (Result :err |x)

defn bad-missing-nested-variant (r)
  fn-type $ Fn (Result (Option Number) String) (-> Number)
  match r
    (:ok (:some x)) x
    (:err _) 0

defn bad-guarded-only (r)
  fn-type $ Fn (Result Number String) (-> Number)
  match r
    (:ok x) (:when (> x 0)) x
    (:err _) 0
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  for def in [
    "User",
    "match-nested-enum",
    "match-tuple-top",
    "match-tuple-nested",
    "match-struct-top",
    "match-struct-nested",
    "match-literal-subpatterns",
    "match-bool-exhaustive",
    "match-tag-subpattern",
    "match-when-guards",
    "match-nested-when-fallthrough",
    "eval-once-test",
    "run-all-ok",
    "run-guard-strings",
  ] {
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("{file_ns}/{def} should compile cleanly: {e}"));
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == file_ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "expected 0 warnings for {file_ns}/{def}, got: {project_warnings:?}"
    );
  }

  // Runtime verification of all positive cases.
  let run_ok = runner::evaluate_symbol_from_program("run-all-ok", file_ns, None, &CallStackList::default()).expect("eval run-all-ok");
  let Calcit::Fn { info: run_ok_info, .. } = run_ok else {
    panic!("expected Fn for run-all-ok");
  };
  let nums = runner::run_fn(&[], &run_ok_info, &CallStackList::default()).expect("run run-all-ok");
  let expected_nums = Calcit::from(CalcitList::from(&[
    Calcit::Number(42.0),
    Calcit::Number(0.0),
    Calcit::Number(2.0),
    Calcit::Number(7.0),
    Calcit::Number(30.0),
    Calcit::Number(33.0),
    Calcit::Number(36.0),
    Calcit::Number(0.0),
    Calcit::Number(1.0),
    Calcit::Number(0.0),
    Calcit::Number(10.0),
    Calcit::Number(1.0),
    Calcit::Number(7.0),
    Calcit::Number(-1.0),
    Calcit::Number(-1.0),
    Calcit::Number(-2.0),
  ] as &[Calcit]));
  assert_eq!(nums, expected_nums);

  let run_strs = runner::evaluate_symbol_from_program("run-guard-strings", file_ns, None, &CallStackList::default())
    .expect("eval run-guard-strings");
  let Calcit::Fn { info: run_strs_info, .. } = run_strs else {
    panic!("expected Fn for run-guard-strings");
  };
  let strs = runner::run_fn(&[], &run_strs_info, &CallStackList::default()).expect("run run-guard-strings");
  let expected_strs = Calcit::from(CalcitList::from(&[
    Calcit::Str(Arc::from("ok")),
    Calcit::Str(Arc::from("not-found")),
    Calcit::Str(Arc::from("other")),
    Calcit::Str(Arc::from("big")),
    Calcit::Str(Arc::from("pos")),
    Calcit::Str(Arc::from("non-pos")),
    Calcit::Str(Arc::from("err")),
  ] as &[Calcit]));
  assert_eq!(strs, expected_strs);

  // Single scrutinee evaluation: counter == 1, matched == 1 -> 1*10 + 1 == 11.
  let eval_once =
    runner::evaluate_symbol_from_program("eval-once-test", file_ns, None, &CallStackList::default()).expect("eval eval-once-test");
  let Calcit::Fn { info: eval_once_info, .. } = eval_once else {
    panic!("expected Fn for eval-once-test");
  };
  assert_eq!(
    runner::run_fn(&[], &eval_once_info, &CallStackList::default()).expect("run eval-once-test"),
    Calcit::Number(11.0)
  );

  // Non-exhaustive rejection: missing nested variant and guarded-only arms.
  for bad_def in ["bad-missing-nested-variant", "bad-guarded-only"] {
    let warnings = RefCell::new(vec![]);
    let _ = ensure_ns_def_compiled(file_ns, bad_def, &warnings, &CallStackList::default());
    assert!(
      warnings.borrow().iter().any(|w| w.code() == Some("E_MATCH_NOT_EXHAUSTIVE")),
      "expected E_MATCH_NOT_EXHAUSTIVE for {file_ns}/{bad_def}, got: {:?}",
      warnings.borrow()
    );
  }
}

#[test]
fn defn_parameter_destructuring_list_and_struct_with_schema() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.defn_destructuring";
  let app_code = r#"
ns tests.defn_destructuring

defstruct Point (:x Number) (:y Number)

defn add-pair (([] a b))
  fn-type $ Fn (List Number) (-> Number)
  &+ a b

defn head-plus-rest-len (([] h & tail))
  fn-type $ Fn (List Number) (-> Number)
  &+ h (.len tail)

defn point-sum (({} x y) bias)
  fn-type $ Fn Point Number (-> Number)
  &+ (&+ x y) bias

defn run-all ()
  fn-type $ Fn (-> (List Number))
  []
    add-pair $ [] 3 4
    head-plus-rest-len $ [] 10 1 2 3
    point-sum (Point :x 2 :y 5) 10

defn bad-param ((foo a))
  fn-type $ Fn (List Number) (-> Number)
  , a
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  for def in ["Point", "add-pair", "head-plus-rest-len", "point-sum", "run-all"] {
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("{file_ns}/{def} should compile cleanly: {e}"));
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == file_ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "expected 0 warnings for {file_ns}/{def}, got: {project_warnings:?}"
    );
  }

  let run_all = runner::evaluate_symbol_from_program("run-all", file_ns, None, &CallStackList::default()).expect("eval run-all");
  let Calcit::Fn { info, .. } = run_all else {
    panic!("expected Fn for run-all");
  };
  let result = runner::run_fn(&[], &info, &CallStackList::default()).expect("run run-all");
  assert_eq!(
    result,
    Calcit::from(CalcitList::from(
      &[Calcit::Number(7.0), Calcit::Number(13.0), Calcit::Number(17.0),] as &[Calcit]
    ))
  );

  let warnings = RefCell::new(vec![]);
  let bad_err = ensure_ns_def_compiled(file_ns, "bad-param", &warnings, &CallStackList::default())
    .expect_err("invalid destructuring param head must fail");
  assert_eq!(bad_err.code(), Some("E_SYNTAX"), "err: {bad_err}");
}

#[test]
fn literal_match_exhaustive_bool_and_catchall_variable() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.literal_match_symmetry";
  let app_code = r#"
ns tests.literal_match_symmetry

defn bool-to-num (flag)
  fn-type $ Fn Bool (-> Number)
  match flag
    true 1
    false 2

defn num-with-catchall (n)
  fn-type $ Fn Number (-> Number)
  match n
    0 100
    other (&+ other 1)

defn run-all ()
  fn-type $ Fn (-> (List Number))
  []
    bool-to-num true
    bool-to-num false
    num-with-catchall 0
    num-with-catchall 41

defn bad-non-trailing-catchall (n)
  fn-type $ Fn Number (-> Number)
  match n
    other other
    0 100
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  for def in ["bool-to-num", "num-with-catchall", "run-all"] {
    let warnings = RefCell::new(vec![]);
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("{file_ns}/{def} should compile cleanly: {e}"));
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == file_ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "expected 0 warnings for {file_ns}/{def}, got: {project_warnings:?}"
    );
  }

  // Verify exhaustive Bool literal match emits no dead `raise` fallback in the lowered body.
  fn contains_raise(node: &Calcit) -> bool {
    match node {
      Calcit::Proc(CalcitProc::Raise) => true,
      Calcit::List(items) => items.iter().any(contains_raise),
      _ => false,
    }
  }
  let bool_fn =
    runner::evaluate_symbol_from_program("bool-to-num", file_ns, None, &CallStackList::default()).expect("eval bool-to-num");
  let Calcit::Fn { info: bool_info, .. } = bool_fn else {
    panic!("expected Fn for bool-to-num");
  };
  assert!(
    !bool_info.body.iter().any(contains_raise),
    "exhaustive bool match must not emit a dead raise fallback: {:?}",
    bool_info.body
  );

  let run_all = runner::evaluate_symbol_from_program("run-all", file_ns, None, &CallStackList::default()).expect("eval run-all");
  let Calcit::Fn { info, .. } = run_all else {
    panic!("expected Fn for run-all");
  };
  assert_eq!(
    runner::run_fn(&[], &info, &CallStackList::default()).expect("run run-all"),
    Calcit::from(CalcitList::from(&[
      Calcit::Number(1.0),
      Calcit::Number(2.0),
      Calcit::Number(100.0),
      Calcit::Number(42.0),
    ] as &[Calcit]))
  );

  let warnings = RefCell::new(vec![]);
  let bad_err = ensure_ns_def_compiled(file_ns, "bad-non-trailing-catchall", &warnings, &CallStackList::default())
    .expect_err("non-trailing catch-all variable must fail");
  assert_eq!(bad_err.code(), Some("E_MATCH_SHAPE"), "err: {bad_err}");
}

#[test]
fn map_mappable_projects_tuple_return_to_typed_map() {
  let _guard = lock_preprocess_test_state();
  let snap = crate::load_core_snapshot().expect("embedded core");
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(calcit::CORE_NS.into(), calcit::CORE_NS.into(), true).expect("clear caches");
  crate::runner::evaluate_symbol_from_program("&core-map-impls", calcit::CORE_NS, None, &CallStackList::default())
    .expect("evaluate &core-map-impls");

  let map_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let tuple_arg = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::String),
    Arc::new(CalcitTypeAnnotation::Bool),
  ])));
  let projected = CalcitTypeAnnotation::project_associated_type_for_trait_with_args(
    map_ty,
    cirru_edn::EdnTag::new("Mapped"),
    Arc::new(vec![tuple_arg]),
    Some("calcit.core/Mappable"),
  );
  assert_eq!(
    projected,
    Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Bool),
    ))
  );
}

#[test]
fn literal_match_bool_shortcut_requires_proven_bool_scrutinee() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.literal_match_bool_scrutinee";
  let app_code = r#"
ns tests.literal_match_bool_scrutinee

defn match-nil ()
  fn-type $ Fn (-> Number) (:open :host)
  match nil
    true 1
    false 2

defn match-dyn (x)
  fn-type $ Fn Dynamic (-> Number)
  match x
    true 1
    false 2

defn match-bool (b)
  fn-type $ Fn Bool (-> Number)
  match b
    true 1
    false 2
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  let eval_call = |def_name: &str, args: &[Calcit]| {
    let f = crate::runner::evaluate_symbol_from_program(def_name, file_ns, None, &CallStackList::default()).expect("evaluate function");
    let Calcit::Fn { info, .. } = f else {
      panic!("expected fn for {def_name}");
    };
    crate::runner::run_fn(args, &info, &CallStackList::default())
  };

  let nil_err = eval_call("match-nil", &[]).expect_err("match nil against true/false must raise");
  assert!(
    nil_err.msg.contains("no matching branch"),
    "expected no matching branch error for nil, got: {nil_err}"
  );

  let dyn_err = eval_call("match-dyn", &[Calcit::Number(42.0)]).expect_err("match Dynamic(42) against true/false must raise");
  assert!(
    dyn_err.msg.contains("no matching branch"),
    "expected no matching branch error for Dynamic(42), got: {dyn_err}"
  );

  assert_eq!(eval_call("match-bool", &[Calcit::Bool(true)]).unwrap(), Calcit::Number(1.0));
  assert_eq!(eval_call("match-bool", &[Calcit::Bool(false)]).unwrap(), Calcit::Number(2.0));
}

#[test]
fn redundant_hint_records_the_fn_wrapper_in_callback_position() {
  let _guard = lock_preprocess_test_state();
  clear_redundant_hint_sites();
  let file_ns = "tests.redundant_the_fn";
  let app_code = r#"
ns tests.redundant_the_fn

defn apply-num (f x)
  fn-type $ Fn (Fn Number (-> Number)) Number (-> Number)
  f x

defn redundant-caller ()
  fn-type $ Fn (-> Number)
  apply-num
    the (Fn Number (-> Number)) $ fn (x) (&+ x 1)
    , 5
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  let warnings = RefCell::new(vec![]);
  ensure_ns_def_compiled(file_ns, "redundant-caller", &warnings, &CallStackList::default()).expect("compile redundant-caller");
  let sites = redundant_hint_sites();
  let matched = sites
    .iter()
    .find(|s| s.ns == file_ns && s.def == "redundant-caller")
    .unwrap_or_else(|| panic!("expected redundant `the (Fn ...)` site to be recorded, got: {sites:?}"));
  assert_eq!(
    matched.coord,
    vec![4, 1],
    "redundant `the (Fn ...)` site must point to enclosing `(the ...)` list, not inner `the` leaf"
  );
  clear_redundant_hint_sites();
}

#[test]
fn nested_match_hoists_duplicated_nontrivial_bodies_without_allocating_on_hot_paths() {
  let _guard = lock_preprocess_test_state();
  let file_ns = "tests.nested_match_dedup";
  let app_code = r#"
ns tests.nested_match_dedup

defn guarded-matrix (t flag)
  fn-type $ Fn (Tuple Number Number Number) Bool (-> Number)
  match t
    (&tuple 1 _ _) (:when flag) (&+ 10 (&+ 1 (&+ 2 3)))
    (&tuple _ 2 _) (:when flag) (&+ 20 (&+ 4 (&+ 5 6)))
    (&tuple _ _ 3) (:when flag) (&+ 30 (&+ 7 (&+ 8 9)))
    _ (&+ 100 (&+ 200 (&+ 300 400)))

defn simple-no-dup (t)
  fn-type $ Fn (Tuple Number Number) (-> Number)
  match t
    (&tuple 1 2) (&+ 10 (&+ 20 (&+ 30 40)))
    _ 0

defn guarded-with-recur (n flag)
  fn-type $ Fn Number Bool (-> Number)
  match ([] n flag)
    (&tuple 0 _) 99
    (&tuple _ true) (:when (> n 0)) (recur (&- n 1) false)
    _ (recur (&- n 1) true)

defn run-all ()
  fn-type $ Fn (-> (List Number))
  []
    guarded-matrix ([] 1 2 3) true
    guarded-matrix ([] 0 2 3) true
    guarded-matrix ([] 0 0 3) true
    guarded-matrix ([] 1 2 3) false
    guarded-matrix ([] 9 9 9) true
    simple-no-dup ([] 1 2)
    simple-no-dup ([] 9 9)
    guarded-with-recur 3 true
"#;

  let mut snap = crate::load_core_snapshot().expect("embedded core");
  let app_file = crate::snapshot::create_file_from_snippet(app_code).expect("snippet parses");
  snap.files.insert(file_ns.to_owned(), app_file);
  set_project_namespaces(&HashSet::from([file_ns.to_owned()]));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
    *prgm = program::extract_program_data(&snap).expect("extract program");
  }
  program::clear_runtime_caches_for_reload(file_ns.into(), file_ns.into(), true).expect("clear caches");

  let warnings = RefCell::new(vec![]);
  for def in ["guarded-matrix", "simple-no-dup", "guarded-with-recur", "run-all"] {
    ensure_ns_def_compiled(file_ns, def, &warnings, &CallStackList::default()).unwrap_or_else(|e| panic!("compile {def} failed: {e}"));
  }
  let project_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == file_ns)
    .cloned()
    .collect();
  assert!(project_warnings.is_empty(), "unexpected warnings: {project_warnings:?}");

  fn count_number_literal(expr: &Calcit, target: f64) -> usize {
    match expr {
      Calcit::Number(n) if (*n - target).abs() < f64::EPSILON => 1,
      Calcit::List(items) => items.iter().map(|i| count_number_literal(i, target)).sum(),
      Calcit::Fn { info, .. } => info.body.iter().map(|i| count_number_literal(i, target)).sum(),
      _ => 0,
    }
  }

  fn count_nested_fns(expr: &Calcit) -> usize {
    match expr {
      Calcit::Fn { info, .. } => 1 + info.body.iter().map(count_nested_fns).sum::<usize>(),
      Calcit::List(items) => {
        let self_is_defn = usize::from(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))));
        self_is_defn + items.iter().map(count_nested_fns).sum::<usize>()
      }
      _ => 0,
    }
  }

  // 1. Multi-column guarded matrix: non-trivial fallback body (marker 400) and duplicated
  //    guarded arm bodies (markers 6 and 9) must be hoisted once instead of duplicated.
  let compiled_matrix =
    runner::evaluate_symbol_from_program("guarded-matrix", file_ns, None, &CallStackList::default()).expect("eval guarded-matrix");
  let Calcit::Fn { info: matrix_info, .. } = &compiled_matrix else {
    panic!("expected Fn for guarded-matrix");
  };
  let fallback_occurrences: usize = matrix_info.body.iter().map(|e| count_number_literal(e, 400.0)).sum();
  let arm3_occurrences: usize = matrix_info.body.iter().map(|e| count_number_literal(e, 9.0)).sum();
  assert_eq!(
    fallback_occurrences, 1,
    "duplicated non-trivial fallback body should be hoisted once, found {fallback_occurrences} copies"
  );
  assert_eq!(
    arm3_occurrences, 1,
    "duplicated non-trivial guarded arm body should be hoisted once, found {arm3_occurrences} copies"
  );

  // 2. Simple/non-duplicated match with trivial fallback: zero nested thunk closures allocated.
  let compiled_simple =
    runner::evaluate_symbol_from_program("simple-no-dup", file_ns, None, &CallStackList::default()).expect("eval simple-no-dup");
  let Calcit::Fn { info: simple_info, .. } = &compiled_simple else {
    panic!("expected Fn for simple-no-dup");
  };
  let nested_fn_count: usize = simple_info.body.iter().map(count_nested_fns).sum();
  assert_eq!(
    nested_fn_count, 0,
    "simple/non-duplicated nested match must not allocate any thunk closures, found {nested_fn_count}"
  );

  // 3. `recur` arm must NOT be hoisted into a nested thunk.
  let compiled_recur = runner::evaluate_symbol_from_program("guarded-with-recur", file_ns, None, &CallStackList::default())
    .expect("eval guarded-with-recur");
  let Calcit::Fn { info: recur_info, .. } = &compiled_recur else {
    panic!("expected Fn for guarded-with-recur");
  };
  let recur_nested_fns: usize = recur_info.body.iter().map(count_nested_fns).sum();
  assert_eq!(
    recur_nested_fns, 0,
    "match arm containing `recur` must not be hoisted into a thunk, found {recur_nested_fns}"
  );

  // 4. Runtime evaluation verifies exact semantics across all branches.
  let run_all = runner::evaluate_symbol_from_program("run-all", file_ns, None, &CallStackList::default()).expect("eval run-all");
  let Calcit::Fn { info, .. } = run_all else {
    panic!("expected Fn for run-all");
  };
  assert_eq!(
    runner::run_fn(&[], &info, &CallStackList::default()).expect("run run-all"),
    Calcit::from(CalcitList::from(&[
      Calcit::Number(16.0),
      Calcit::Number(35.0),
      Calcit::Number(54.0),
      Calcit::Number(1000.0),
      Calcit::Number(1000.0),
      Calcit::Number(100.0),
      Calcit::Number(0.0),
      Calcit::Number(99.0),
    ] as &[Calcit]))
  );
}
