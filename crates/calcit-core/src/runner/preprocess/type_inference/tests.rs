use std::collections::HashSet;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  self, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitStructDef,
  CalcitStructValue, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, ImportInfo, SchemaKind,
};

use super::super::{ScopeTypes, checked_call_contract::resolve_checked_call_contract, tag_annotation};
use super::branches::*;
use super::calls::*;
use super::expr::*;
use super::generics::*;
use super::nominal::*;
use super::procs::*;
use super::traits::*;
use super::*;
use crate::calcit::{CalcitFn, CalcitFnArgs, CalcitFnUsageMeta, CalcitLocal, CalcitScope, CalcitSymbolInfo};

#[test]
fn callable_return_inference_restores_recursion_guard_on_success_failure_and_unwind() {
  for outcome in 0..3 {
    let result = std::panic::catch_unwind(|| {
      with_callable_return_inference("tests.return-guard", "root", || {
        assert_eq!(with_callable_return_inference("tests.return-guard", "root", || Some(9)), None);
        assert_eq!(with_callable_return_inference("tests.return-guard", "other", || Some(7)), Some(7));
        match outcome {
          0 => Some(3),
          1 => None,
          _ => panic!("return inference cleanup probe"),
        }
      })
    });
    assert_eq!(result.is_err(), outcome == 2);
    if let Ok(value) = result {
      assert_eq!(value, if outcome == 0 { Some(3) } else { None });
    }
    assert_eq!(with_callable_return_inference("tests.return-guard", "root", || Some(5)), Some(5));
  }
}

#[test]
fn directory_read_with_opaque_definitions_does_not_invent_a_result_type() {
  let call = proc_call(
    CalcitProc::NativeFsReadDir,
    vec![
      typed_local("result", Arc::new(CalcitTypeAnnotation::from_tag_name("enum-def"))),
      typed_local("child", Arc::new(CalcitTypeAnnotation::from_tag_name("struct-def"))),
      Calcit::Str(Arc::from("directory")),
      Calcit::Str(Arc::from("read failed")),
    ],
  );
  let Calcit::List(items) = call else {
    panic!("expected a proc call")
  };
  let inferred = infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &items, &ScopeTypes::new());
  assert_eq!(inferred.as_deref(), Some(&CalcitTypeAnnotation::Dynamic));
}

#[test]
fn directory_read_with_optional_recursive_flag_preserves_result_type() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let e = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")));
  let mut result_schema = CalcitStructDef::from_fields(EdnTag::from("Result"), vec![EdnTag::from("ok"), EdnTag::from("err")]);
  result_schema.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
  let result_def = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(result_schema),
      values: Arc::from([Calcit::from(vec![t.to_calcit()]), Calcit::from(vec![e.to_calcit()])]),
    })
    .expect("valid Result enum fixture"),
  );

  let mut path_schema = CalcitStructDef::from_fields(EdnTag::from("FsPath"), vec![EdnTag::from("value")]);
  path_schema.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let path_def = Arc::new(path_schema);

  let expected = CalcitTypeAnnotation::Enum(
    result_def.clone(),
    Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Struct(
        path_def.clone(),
        Arc::new(vec![]),
      )))),
      Arc::new(CalcitTypeAnnotation::String),
    ]),
  );

  for args in [
    vec![
      Calcit::EnumDef(result_def.clone()),
      Calcit::StructDef(path_def.clone()),
      Calcit::Str(Arc::from("directory")),
      Calcit::Str(Arc::from("read failed")),
    ],
    vec![
      Calcit::EnumDef(result_def.clone()),
      Calcit::StructDef(path_def.clone()),
      Calcit::Str(Arc::from("directory")),
      Calcit::Str(Arc::from("read failed")),
      Calcit::Bool(true),
    ],
  ] {
    let Calcit::List(items) = proc_call(CalcitProc::NativeFsReadDir, args) else {
      panic!("expected a proc call");
    };
    assert_eq!(
      infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &items, &ScopeTypes::new()).as_deref(),
      Some(&expected)
    );
  }

  let Calcit::List(too_many_args) = proc_call(
    CalcitProc::NativeFsReadDir,
    vec![
      Calcit::EnumDef(result_def),
      Calcit::StructDef(path_def),
      Calcit::Str(Arc::from("directory")),
      Calcit::Str(Arc::from("read failed")),
      Calcit::Bool(true),
      Calcit::Bool(false),
    ],
  ) else {
    panic!("expected a proc call");
  };
  assert_eq!(
    infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &too_many_args, &ScopeTypes::new()).as_deref(),
    Some(&CalcitTypeAnnotation::Dynamic)
  );
}

fn option_import(ns: &str) -> Calcit {
  Calcit::Import(CalcitImport {
    ns: Arc::from(ns),
    def: Arc::from("Option"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("tests.option"),
    }),
    def_id: None,
  })
}

fn option_none_construction(ns: &str) -> Calcit {
  Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    option_import(ns),
    Calcit::tag("none"),
  ])
}

fn proc_call(proc: CalcitProc, args: Vec<Calcit>) -> Calcit {
  let mut items = Vec::with_capacity(args.len() + 1);
  items.push(Calcit::Proc(proc));
  items.extend(args);
  Calcit::from(items)
}

fn typed_local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  let sym: Arc<str> = Arc::from(name);
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.async"),
      at_def: Arc::from("main!"),
    }),
    location: None,
    type_info,
  })
}

#[test]
fn lowered_trait_contract_requires_unique_nominal_origin_and_proven_arguments() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let signature = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![generic, Arc::new(CalcitTypeAnnotation::String)],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let origin = Arc::new(CalcitTrait::new_runtime(
    EdnTag::from("Render"),
    vec![EdnTag::from("render")],
    vec![signature.clone()],
  ));
  let foreign = CalcitTrait::new_runtime(EdnTag::from("Render"), vec![EdnTag::from("render")], vec![signature]);
  let receiver = |traits| typed_local("receiver", Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(traits))));
  let call = |receiver, argument| {
    proc_call(
      CalcitProc::NativeTraitCall,
      vec![
        Calcit::Trait(origin.clone()),
        Calcit::Tag(EdnTag::from("render")),
        receiver,
        argument,
      ],
    )
  };
  let matching = receiver(vec![origin.clone()]);
  assert_eq!(
    infer_type_from_expr(&call(matching.clone(), Calcit::Str(Arc::from("prefix"))), &ScopeTypes::new()),
    Some(Arc::new(CalcitTypeAnnotation::Number))
  );
  for invalid in [
    call(receiver(vec![Arc::new(foreign)]), Calcit::Str(Arc::from("prefix"))),
    call(receiver(vec![origin.clone(), origin.clone()]), Calcit::Str(Arc::from("prefix"))),
    call(matching.clone(), Calcit::Number(1.0)),
    call(matching, typed_local("open", calcit::DYNAMIC_TYPE.clone())),
  ] {
    assert_eq!(
      infer_type_from_expr(&invalid, &ScopeTypes::new()),
      Some(calcit::DYNAMIC_TYPE.clone())
    );
  }
}

#[test]
fn method_generic_freshening_does_not_capture_same_named_caller_variables() {
  let variable = |name| Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(name)));
  let caller = variable("U");
  let receiver = typed_local("items", Arc::new(CalcitTypeAnnotation::List(caller.clone())));
  let mut signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T"), Arc::from("U")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::List(variable("T")))],
    return_type: variable("U"),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let scope = ScopeTypes::new();
  assert_eq!(
    infer_typed_method_result(&signature, [&receiver].into_iter(), &scope),
    calcit::DYNAMIC_TYPE.clone()
  );
  signature.return_type = variable("T");
  assert_eq!(infer_typed_method_result(&signature, [&receiver].into_iter(), &scope), caller);
  signature.return_type = variable("U");
  signature.arg_types.push(variable("U"));
  let argument = Calcit::Number(7.0);
  assert_eq!(
    infer_typed_method_result(&signature, [&receiver, &argument].into_iter(), &scope),
    Arc::new(CalcitTypeAnnotation::Number)
  );
}

#[test]
fn async_callable_alias_requires_await_for_its_logical_value() {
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
  let async_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
  let invocation = Calcit::from(vec![typed_local("load-text", async_fn)]);

  let pending = infer_type_from_expr(&invocation, &ScopeTypes::new()).expect("async invocation type");
  assert!(is_pending_async_value(pending.as_ref()));
  assert!(!pending.is_compatible_with(&CalcitTypeAnnotation::String));

  let awaited = Calcit::from(vec![symbol("js-await"), invocation]);
  assert!(matches!(
    infer_type_from_expr(&awaited, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::String)
  ));
}

#[test]
fn sync_callable_control_keeps_its_logical_return() {
  let sync_fn = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![],
    Arc::new(CalcitTypeAnnotation::String),
  ));
  let invocation = Calcit::from(vec![typed_local("read-text", sync_fn)]);

  assert!(matches!(
    infer_type_from_expr(&invocation, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::String)
  ));
}

fn symbol(name: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.js-ffi"),
      at_def: Arc::from("demo"),
    }),
    location: None,
  }
}

fn local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  let sym: Arc<str> = Arc::from(name);
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&sym),
    sym,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.js-ffi"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info,
  })
}

fn assert_js_nullish_host_value(value: Option<Arc<CalcitTypeAnnotation>>) {
  assert!(matches!(
    value.as_deref(),
    Some(CalcitTypeAnnotation::Nullable(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::JsObject)
  ));
}

#[test]
fn function_exit_evidence_keeps_tail_transfers_out_of_expression_types() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let recur = |arguments: Vec<Calcit>| {
    let mut call = vec![Calcit::Proc(CalcitProc::Recur)];
    call.extend(arguments);
    Calcit::from(call)
  };
  let branch = |left, right| {
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, "tests.exits".into()),
      Calcit::Bool(true),
      left,
      right,
    ])
  };
  let parameters = [number.clone()];
  let mut scope = ScopeTypes::new();
  scope.insert(Arc::from("open"), calcit::DYNAMIC_TYPE.clone());
  let transfer = recur(vec![Calcit::Number(2.0)]);
  let live = branch(Calcit::Number(1.0), transfer.clone());
  assert_eq!(infer_function_exit_type(&live, &scope, &parameters), Some(number.clone()));
  assert!(
    resolve_type_value(&live, &scope).is_none(),
    "ordinary expressions do not acquire recur authority"
  );
  assert!(
    infer_function_exit_type(&transfer, &scope, &parameters).is_none(),
    "a cycle is not independent return evidence"
  );
  for invalid in [
    recur(vec![]),
    recur(vec![Calcit::Str("bad".into())]),
    recur(vec![local("open", calcit::DYNAMIC_TYPE.clone())]),
  ] {
    assert!(infer_function_exit_type(&branch(Calcit::Number(1.0), invalid), &scope, &parameters).is_none());
  }
  let open = local("open", calcit::DYNAMIC_TYPE.clone());
  assert_eq!(
    infer_function_exit_type(&branch(open, transfer), &scope, &parameters),
    Some(calcit::DYNAMIC_TYPE.clone())
  );
  assert!(infer_function_exit_type(&branch(Calcit::Number(1.0), Calcit::Str("bad".into())), &scope, &parameters).is_none());
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  scope.insert(Arc::from("item"), generic.clone());
  let generic_parameters = [generic.clone()];
  let same_instantiation = branch(Calcit::Number(1.0), recur(vec![local("item", generic)]));
  assert_eq!(
    infer_function_exit_type(&same_instantiation, &scope, &generic_parameters),
    Some(number)
  );
  let changed_instantiation = branch(Calcit::Number(1.0), recur(vec![Calcit::Number(2.0)]));
  assert!(infer_function_exit_type(&changed_instantiation, &scope, &generic_parameters).is_none());
}

#[test]
fn foldl_returns_the_initial_accumulator_type() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let expression = proc_call(
    CalcitProc::Foldl,
    vec![
      local("items", Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)))),
      Calcit::Number(0.0),
      local(
        "reducer",
        Arc::new(CalcitTypeAnnotation::from_function_parts(
          vec![number.clone(), Arc::new(CalcitTypeAnnotation::String)],
          number,
        )),
      ),
    ],
  );

  assert!(matches!(
    infer_type_from_expr(&expression, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::Number)
  ));

  let dynamic_reducer = proc_call(
    CalcitProc::Foldl,
    vec![
      local("items", Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)))),
      Calcit::Number(0.0),
      local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
    ],
  );
  assert!(matches!(
    infer_type_from_expr(&dynamic_reducer, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::Dynamic)
  ));
}

#[test]
fn dynamic_if_branch_does_not_authorize_a_concrete_merge() {
  assert!(matches!(
    merge_if_branch_types(Arc::new(CalcitTypeAnnotation::Number), calcit::DYNAMIC_TYPE.clone()).as_deref(),
    Some(CalcitTypeAnnotation::Dynamic)
  ));
  assert!(matches!(
    merge_if_branch_types(calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::Number)).as_deref(),
    Some(CalcitTypeAnnotation::Dynamic)
  ));
  let open_map = Arc::new(CalcitTypeAnnotation::Map(
    calcit::DYNAMIC_TYPE.clone(),
    calcit::DYNAMIC_TYPE.clone(),
  ));
  for (left, right) in [
    (open_map.clone(), calcit::DYNAMIC_TYPE.clone()),
    (calcit::DYNAMIC_TYPE.clone(), open_map),
  ] {
    assert!(matches!(
      merge_if_branch_types(left, right).as_deref(),
      Some(CalcitTypeAnnotation::Dynamic)
    ));
  }
}

#[test]
fn direct_raise_if_branch_preserves_the_live_type() {
  let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let live = local("value", option_number.clone());
  let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
  let if_expr = |true_branch: Calcit, false_branch: Calcit| {
    CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.raise")),
      Calcit::Bool(true),
      true_branch,
      false_branch,
    ] as &[Calcit])
  };

  assert_eq!(
    infer_if_return_type(&if_expr(live.clone(), raise.clone()), &ScopeTypes::new()),
    Some(option_number.clone())
  );
  assert_eq!(
    infer_if_return_type(&if_expr(raise.clone(), live.clone()), &ScopeTypes::new()),
    Some(option_number.clone())
  );
  let wrapped = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.raise")),
    Calcit::from(Vec::<Calcit>::new()),
    Calcit::Nil,
    raise.clone(),
  ]);
  assert_eq!(
    infer_function_exit_type(
      &Calcit::List(if_expr(wrapped.clone(), live.clone()).into()),
      &ScopeTypes::new(),
      &[]
    ),
    Some(option_number.clone())
  );
  assert!(expression_definitely_diverges(&Calcit::List(
    if_expr(wrapped.clone(), raise).into()
  )));
  assert!(!expression_definitely_diverges(&Calcit::List(
    if_expr(wrapped, live.clone()).into()
  )));
  assert!(!expression_definitely_diverges(&proc_call(CalcitProc::Recur, vec![])));
  let local_raise = Calcit::from(vec![
    local("raise", calcit::DYNAMIC_TYPE.clone()),
    Calcit::Str(Arc::from("returns")),
  ]);
  assert!(!expression_definitely_diverges(&local_raise));
  assert_ne!(
    infer_if_return_type(&if_expr(live, local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
    Some(option_number)
  );
}

#[test]
fn generalized_nominal_branch_joins_refine_never_and_reject_unsound_option_coercion() {
  let never = crate::calcit::type_annotation::NEVER_TYPE.clone();
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let dynamic = calcit::DYNAMIC_TYPE.clone();

  let option = |payload| {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![payload]),
    ))
  };
  assert_eq!(
    merge_if_branch_types(option(never.clone()), option(number.clone())),
    Some(option(number.clone()))
  );
  assert_eq!(
    merge_if_branch_types(option(number.clone()), option(never.clone())),
    Some(option(number.clone()))
  );
  assert_eq!(
    merge_if_branch_types(option(number.clone()), option(dynamic.clone())),
    Some(option(dynamic.clone()))
  );
  assert!(merge_if_branch_types(option(number.clone()), option(string.clone())).is_none());

  let result = |ok: Arc<CalcitTypeAnnotation>, err: Arc<CalcitTypeAnnotation>| {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![ok, err]),
    ))
  };
  assert_eq!(
    merge_if_branch_types(result(number.clone(), never.clone()), result(never.clone(), string.clone())),
    Some(result(number.clone(), string.clone()))
  );
  assert!(
    merge_if_branch_types(
      result(number.clone(), string.clone()),
      result(number.clone(), Arc::new(CalcitTypeAnnotation::Tag))
    )
    .is_none()
  );

  // Raw payload joined with nominal Option<T> must be rejected (unlike internal Nullable(T, Inferred)).
  assert!(merge_if_branch_types(number.clone(), option(number.clone())).is_none());
  let optional_number = Arc::new(CalcitTypeAnnotation::Nullable(number.clone()));
  assert_eq!(
    merge_if_branch_types(number.clone(), optional_number.clone()),
    Some(optional_number)
  );

  // Custom generic enum (including nested List<Never> containers) joins uniformly.
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let e = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")));
  let mut choice_schema = CalcitStructDef::from_fields(
    EdnTag::from("Choice"),
    vec![EdnTag::from("left"), EdnTag::from("right"), EdnTag::from("empty")],
  );
  choice_schema.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
  let choice_def = CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(choice_schema),
    values: Arc::from([
      Calcit::from(vec![t.to_calcit()]),
      Calcit::from(vec![e.to_calcit()]),
      Calcit::from(Vec::<Calcit>::new()),
    ]),
  })
  .unwrap();
  let choice = |left, right| {
    Arc::new(CalcitTypeAnnotation::Enum(
      Arc::new(choice_def.clone()),
      Arc::new(vec![left, right]),
    ))
  };
  let fold_join = join_return_types(
    choice(never.clone(), never.clone()),
    join_return_types(choice(number.clone(), never.clone()), choice(never.clone(), string.clone())).unwrap(),
  );
  assert_eq!(fold_join, Some(choice(number.clone(), string.clone())));
  assert_eq!(
    merge_if_branch_types(choice(dynamic.clone(), never.clone()), choice(never.clone(), string.clone())),
    Some(choice(dynamic, string.clone()))
  );
  let list = |item| Arc::new(CalcitTypeAnnotation::List(item));
  assert_eq!(
    merge_if_branch_types(
      choice(list(never.clone()), string.clone()),
      choice(list(number.clone()), never.clone())
    ),
    Some(choice(list(number.clone()), string))
  );

  // Generic struct slot joins refine nested Never too.
  let mut box_schema = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("items")]);
  box_schema.generics = Arc::new(vec![Arc::from("T")]);
  box_schema.field_types = Arc::new(vec![list(t)]);
  let box_def = Arc::new(box_schema);
  let box_of = |slot| Arc::new(CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![slot])));
  assert_eq!(
    merge_if_branch_types(box_of(list(never)), box_of(list(number.clone()))),
    Some(box_of(list(number)))
  );
}

#[test]
fn sort_preserves_the_concrete_list_type() {
  let string_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
  for proc in [CalcitProc::Sort, CalcitProc::NativeListSort] {
    let expression = proc_call(proc, vec![local("items", string_list.clone())]);
    assert_eq!(infer_type_from_expr(&expression, &ScopeTypes::new()), Some(string_list.clone()));
  }
}

#[test]
fn unhinted_callback_retains_a_concrete_literal_return_type() {
  let callback = CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.callback")),
      symbol("callback"),
      Calcit::from(Vec::<Calcit>::new()),
      Calcit::Str(Arc::from("fallback")),
    ][..],
  );

  let inferred = infer_preprocessed_function_type(&callback);
  let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
    panic!("an unhinted callback with a literal body should retain a function signature: {inferred:?}");
  };
  assert!(matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::String));
}

#[test]
fn unhinted_zero_arg_macro_retains_macro_kind() {
  let macro_form = CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::Defmacro, Arc::from("tests.callback")),
      symbol("callback"),
      Calcit::from(Vec::<Calcit>::new()),
      Calcit::Str(Arc::from("fallback")),
    ][..],
  );

  let inferred = infer_preprocessed_function_type(&macro_form);
  let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
    panic!("an unhinted zero-argument macro should retain a macro signature: {inferred:?}");
  };
  assert_eq!(signature.fn_kind, SchemaKind::Macro);
}

#[test]
fn unhinted_empty_function_remains_dynamic() {
  let empty_callback = CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.callback")),
      symbol("callback"),
      Calcit::from(Vec::<Calcit>::new()),
    ][..],
  );

  assert!(matches!(
    infer_preprocessed_function_type(&empty_callback).as_ref(),
    CalcitTypeAnnotation::DynFn
  ));
}

#[test]
fn unresolved_generic_payload_does_not_authorize_a_static_return() {
  let type_var: Arc<CalcitTypeAnnotation> = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let fn_info = CalcitFn {
    name: Arc::from("find"),
    def_ns: Arc::from(calcit::CORE_NS),
    def_ref: None,
    usage: CalcitFnUsageMeta::default(),
    scope: Arc::new(CalcitScope::default()),
    args: Arc::new(CalcitFnArgs::Args(vec![0])),
    call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
    body: vec![],
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    return_type: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![type_var.clone()]),
    )),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::List(type_var))],
    rest_type: None,
  };
  let unknown_list = local("xs", calcit::DYNAMIC_TYPE.clone());
  assert!(resolve_generic_return_type(&fn_info, std::iter::once(&unknown_list), &ScopeTypes::new()).is_none());
}

#[test]
fn direct_generic_argument_preserves_a_dynamic_local_boundary() {
  let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let return_type = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![payload.clone(), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")))]),
  ));
  let dynamic_value = local("value", calcit::DYNAMIC_TYPE.clone());
  let resolved = resolve_generic_return_type_parts(
    &[Arc::from("T"), Arc::from("E")],
    &[payload],
    None,
    &return_type,
    std::iter::once(&dynamic_value),
    &ScopeTypes::new(),
  )
  .expect("a direct generic argument should retain its Dynamic boundary");
  assert!(matches!(resolved.as_ref(),
    CalcitTypeAnnotation::TypeRef(name, args)
      if name.as_ref() == "calcit.core/Result"
        && matches!(args.as_slice(), [ok, err]
          if matches!(ok.as_ref(), CalcitTypeAnnotation::Dynamic)
            && matches!(err.as_ref(), CalcitTypeAnnotation::Dynamic))));
}

#[test]
fn empty_literal_does_not_erase_a_generic_return_anchor() {
  let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let concrete = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
  let anchor = local("anchor", concrete.clone());
  let empty = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
  let inferred = resolve_generic_return_type_parts(
    &[Arc::from("U")],
    &[payload.clone(), payload.clone()],
    None,
    &payload,
    [&empty, &anchor].into_iter(),
    &ScopeTypes::new(),
  )
  .expect("an empty literal has no member evidence to bind U");
  assert_eq!(inferred, concrete);
  let open = local("open", calcit::DYNAMIC_TYPE.clone());
  let inferred = resolve_generic_return_type_parts(
    &[Arc::from("U")],
    &[payload.clone(), payload.clone()],
    None,
    &payload,
    [&open, &anchor].into_iter(),
    &ScopeTypes::new(),
  )
  .expect("an explicit Dynamic is evidence, unlike an empty literal");
  assert_eq!(inferred, calcit::DYNAMIC_TYPE.clone());
}

#[test]
fn later_dynamic_argument_widens_an_existing_generic_binding() {
  let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let concrete = Calcit::Number(7.0);
  let dynamic_value = local("value", calcit::DYNAMIC_TYPE.clone());
  for arguments in [vec![&concrete, &dynamic_value], vec![&dynamic_value, &concrete]] {
    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("T")],
      &[payload.clone(), payload.clone()],
      None,
      &payload,
      arguments.into_iter(),
      &ScopeTypes::new(),
    )
    .expect("a Dynamic argument must not retain a concrete generic binding");
    assert!(matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic));
  }
}

#[test]
fn variadic_generic_schema_preserves_collection_payloads() {
  let key_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K")));
  let value_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V")));
  let generic_map = Arc::new(CalcitTypeAnnotation::Map(key_var, value_var));
  let concrete_map = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::String),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let first = local("first", concrete_map.clone());
  let second = local("second", concrete_map);

  let inferred = resolve_generic_return_type_parts(
    &[Arc::from("K"), Arc::from("V")],
    std::slice::from_ref(&generic_map),
    Some(&generic_map),
    &generic_map,
    [&first, &second].into_iter(),
    &ScopeTypes::new(),
  )
  .expect("generic map payloads should survive fixed and rest arguments");

  assert!(matches!(
    inferred.as_ref(),
    CalcitTypeAnnotation::Map(key, value)
      if matches!(key.as_ref(), CalcitTypeAnnotation::String)
        && matches!(value.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn generic_return_preserves_a_callers_symbolic_payload() {
  let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let generic_list = Arc::new(CalcitTypeAnnotation::List(type_var));
  let items = local("items", generic_list.clone());

  let inferred = resolve_generic_return_type_parts(
    &[Arc::from("T")],
    std::slice::from_ref(&generic_list),
    None,
    &generic_list,
    std::iter::once(&items),
    &ScopeTypes::new(),
  )
  .expect("a generic helper should preserve the caller's symbolic payload");

  assert!(matches!(
    inferred.as_ref(),
    CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
  ));
}

#[test]
fn generic_return_preserves_zero_arg_callback_output_and_ordinary_precedence() {
  let value_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Value")));
  let callback_param = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], value_var.clone()));
  let concrete_map = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let build = local(
    "build",
    Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], concrete_map.clone())),
  );

  // 1. Sole zero-arg callback evidence resolves the return generic cleanly.
  let inferred = resolve_generic_return_type_parts(
    &[Arc::from("Value")],
    std::slice::from_ref(&callback_param),
    None,
    &value_var,
    std::iter::once(&build),
    &ScopeTypes::new(),
  )
  .expect("zero-arg callback without competing ordinary parameter should instantiate Value");
  assert_eq!(inferred, concrete_map);

  // 2. Ordinary argument takes precedence over a deferred callback return.
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let deferred_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], t_var.clone()));
  let bad_cb = local(
    "bad",
    Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![],
      Arc::new(CalcitTypeAnnotation::String),
    )),
  );
  let num_arg = Calcit::Number(17.0);
  let conflict = resolve_generic_return_type_parts(
    &[Arc::from("T")],
    &[deferred_cb.clone(), t_var.clone()],
    None,
    &t_var,
    [&bad_cb, &num_arg].into_iter(),
    &ScopeTypes::new(),
  );
  assert!(conflict.is_none(), "conflicting callback vs ordinary arg must not resolve");

  // 3. Empty ordinary container has no primary evidence, so deferred callback binds T.
  let list_t = Arc::new(CalcitTypeAnnotation::List(t_var.clone()));
  let list_cb_param = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], list_t.clone()));
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let list_number = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let num_list_cb = local(
    "build_list",
    Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], list_number.clone())),
  );
  let empty_list = proc_call(CalcitProc::List, vec![]);
  let fallback = resolve_generic_return_type_parts(
    &[Arc::from("T")],
    &[list_cb_param, list_t.clone()],
    None,
    &list_t,
    [&num_list_cb, &empty_list].into_iter(),
    &ScopeTypes::new(),
  )
  .expect("empty list ordinary arg should fall back to deferred callback return");
  assert_eq!(fallback, list_number);

  // 4. Payloadless `Option :none` (inferred as `Option Never`) falls back to deferred callback return.
  let option_t = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![t_var.clone()]),
  ));
  let option_never = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![crate::calcit::type_annotation::NEVER_TYPE.clone()]),
  ));
  let good_num_cb_ty = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], number.clone()));
  let none_expr = option_none_construction("calcit.core");
  let params = [deferred_cb.clone(), option_t.clone()];
  let mut proof = ScopeTypes::new().call_type_proof(&[Arc::from("T")], &params, &[good_num_cb_ty.clone(), option_never.clone()]);
  prepare_generic_call_inputs(
    &mut proof,
    &[Arc::from("T")],
    &params,
    None,
    [
      (&build, good_num_cb_ty.as_ref(), deferred_cb.as_ref()),
      (&none_expr, option_never.as_ref(), option_t.as_ref()),
    ],
  );
  assert_eq!(proof.result(&t_var), Some(number));
}

#[test]
fn optional_callable_heads_keep_their_absence_in_return_inference() {
  let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    Arc::new(CalcitTypeAnnotation::String),
  ));
  let optional_callable = Arc::new(CalcitTypeAnnotation::Nullable(signature));
  let direct_call = Calcit::from(vec![local("maybe-format", optional_callable.clone()), Calcit::Number(1.0)]);
  assert_eq!(
    infer_type_from_expr(&direct_call, &ScopeTypes::new()),
    Some(optional_callable.clone())
  );

  let provider = local(
    "provider",
    Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], optional_callable.clone())),
  );
  let nested_call = Calcit::from(vec![Calcit::from(vec![provider]), Calcit::Number(1.0)]);
  assert_eq!(
    infer_type_from_expr(&nested_call, &ScopeTypes::new()),
    Some(optional_callable.clone())
  );

  let slot_name: Arc<str> = Arc::from("optional-callable-regression");
  calcit::install_entry_type_slots(std::collections::HashMap::from([(slot_name.clone(), optional_callable)]));
  let alias = Arc::new(CalcitTypeAnnotation::TypeSlot(slot_name));
  let alias_call = Calcit::from(vec![local("maybe-aliased", alias.clone()), Calcit::Number(1.0)]);
  assert_eq!(infer_type_from_expr(&alias_call, &ScopeTypes::new()), Some(alias));
  calcit::clear_type_slots();
}

#[test]
fn infers_homogeneous_collection_literal_types() {
  let list = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
  let set = proc_call(CalcitProc::Set, vec![Calcit::Str(Arc::from("a")), Calcit::Str(Arc::from("b"))]);
  let map = proc_call(
    CalcitProc::NativeMap,
    vec![
      Calcit::Tag(cirru_edn::EdnTag::new("a")),
      Calcit::Number(1.0),
      Calcit::Tag(cirru_edn::EdnTag::new("b")),
      Calcit::Number(2.0),
    ],
  );

  assert!(matches!(
    infer_static_type_from_expr(&list).as_deref(),
    Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));
  assert!(matches!(
    infer_static_type_from_expr(&set).as_deref(),
    Some(CalcitTypeAnnotation::Set(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::String)
  ));
  assert!(matches!(
    infer_static_type_from_expr(&map).as_deref(),
    Some(CalcitTypeAnnotation::Map(key, value))
      if matches!(key.as_ref(), CalcitTypeAnnotation::Tag) && matches!(value.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn list_first_inference_preserves_option_result() {
  let list = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
  let first = proc_call(CalcitProc::NativeListFirst, vec![list]);

  assert!(matches!(
    infer_static_type_from_expr(&first).and_then(|t| t.option_payload()).as_deref(),
    Some(CalcitTypeAnnotation::Number)
  ));
  let last = proc_call(
    CalcitProc::NativeListLast,
    vec![proc_call(CalcitProc::List, vec![Calcit::Number(1.0)])],
  );
  assert!(matches!(
    infer_static_type_from_expr(&last).and_then(|t| t.option_payload()).as_deref(),
    Some(CalcitTypeAnnotation::Number)
  ));

  let empty_list = proc_call(CalcitProc::List, vec![]);
  let first_empty = proc_call(CalcitProc::NativeListFirst, vec![empty_list]);
  assert!(matches!(
    infer_static_type_from_expr(&first_empty)
      .and_then(|t| t.option_payload())
      .as_deref(),
    Some(CalcitTypeAnnotation::Never)
  ));
}

#[test]
fn typed_decode_expression_has_declared_target_type() {
  let target = Calcit::Enum(calcit::CalcitEnumValue {
    tag: Arc::new(Calcit::tag("list")),
    extra: vec![Calcit::tag("number")].into(),
    sum_type: None,
  });
  for syntax in [CalcitSyntax::ParseCirruEdnAs, CalcitSyntax::DecodeMapAs] {
    let expression = Calcit::from(vec![
      Calcit::Syntax(syntax, Arc::from(calcit::CORE_NS)),
      Calcit::Str(Arc::from("[] 1 2")),
      target.clone(),
    ]);

    assert!(matches!(
      infer_static_type_from_expr(&expression).as_deref(),
      Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }
}

#[test]
fn safe_typed_decode_expression_has_result_target_type() {
  let target = Calcit::Enum(calcit::CalcitEnumValue {
    tag: Arc::new(Calcit::tag("list")),
    extra: vec![Calcit::tag("number")].into(),
    sum_type: None,
  });
  for syntax in [CalcitSyntax::TryParseCirruEdnAs, CalcitSyntax::TryDecodeMapAs] {
    let expression = Calcit::from(vec![
      Calcit::Syntax(syntax, Arc::from(calcit::CORE_NS)),
      Calcit::Str(Arc::from("[] 1 2")),
      target.clone(),
    ]);

    let inferred = infer_static_type_from_expr(&expression).expect("safe decoder type");
    assert!(matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if name.as_ref() == "calcit.core/Result"
          && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number))
          && matches!(args.get(1).map(AsRef::as_ref), Some(CalcitTypeAnnotation::String))
    ));
  }
}

#[test]
fn encode_map_as_infers_concrete_wire_type_from_lowered_shape_handle() {
  let list_num_ty = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
  let graph =
    crate::calcit::data_shape::DataShapeGraph::build_for_encode(&list_num_ty, calcit::CORE_NS).expect("list number encode shape");
  let expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::EncodeMapAs, Arc::from(calcit::CORE_NS)),
    Calcit::from(vec![Calcit::Number(1.0)]),
    Calcit::tag("list"),
    graph.into_calcit_handle(),
  ]);
  assert!(matches!(
    infer_static_type_from_expr(&expr).as_deref(),
    Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));

  // Homogeneous struct encodes to `Map<Tag, Tag>` without Dynamic.
  let mut wire_meta_def =
    crate::calcit::CalcitStructDef::from_fields(cirru_edn::EdnTag::new("WireMeta"), vec![cirru_edn::EdnTag::new("kind")]);
  wire_meta_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tag)]);
  let tag_field_struct = CalcitTypeAnnotation::Struct(Arc::new(wire_meta_def), Arc::new(vec![]));
  let struct_graph = crate::calcit::data_shape::DataShapeGraph::build_for_encode(&tag_field_struct, calcit::CORE_NS)
    .expect("homogeneous struct encode shape");
  let struct_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::EncodeMapAs, Arc::from(calcit::CORE_NS)),
    Calcit::Nil,
    Calcit::tag("struct"),
    struct_graph.into_calcit_handle(),
  ]);
  assert!(matches!(
    infer_static_type_from_expr(&struct_expr).as_deref(),
    Some(CalcitTypeAnnotation::Map(k, v))
      if matches!(k.as_ref(), CalcitTypeAnnotation::Tag) && matches!(v.as_ref(), CalcitTypeAnnotation::Tag)
  ));

  // Heterogeneous struct encodes to `Map<Tag, Dynamic>` in surface preprocess
  // (erasing internal `OpenTypeFamily::EncodedData`).
  let mut wire_mixed_def = crate::calcit::CalcitStructDef::from_fields(
    cirru_edn::EdnTag::new("WireMixed"),
    vec![cirru_edn::EdnTag::new("code"), cirru_edn::EdnTag::new("label")],
  );
  wire_mixed_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]);
  let mixed_struct = CalcitTypeAnnotation::Struct(Arc::new(wire_mixed_def), Arc::new(vec![]));
  let mixed_graph =
    crate::calcit::data_shape::DataShapeGraph::build_for_encode(&mixed_struct, calcit::CORE_NS).expect("mixed struct encode shape");
  let mixed_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::EncodeMapAs, Arc::from(calcit::CORE_NS)),
    Calcit::Nil,
    Calcit::tag("struct"),
    mixed_graph.into_calcit_handle(),
  ]);
  assert!(matches!(
    infer_static_type_from_expr(&mixed_expr).as_deref(),
    Some(CalcitTypeAnnotation::Map(k, v))
      if matches!(k.as_ref(), CalcitTypeAnnotation::Tag) && matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic)
  ));
}

#[test]
fn assert_type_expression_has_declared_target_type() {
  let target = Calcit::Enum(calcit::CalcitEnumValue {
    tag: Arc::new(Calcit::tag("list")),
    extra: vec![Calcit::tag("number")].into(),
    sum_type: None,
  });
  let expression = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::AssertType, Arc::from(calcit::CORE_NS)),
    Calcit::Nil,
    target,
  ]);

  assert!(matches!(
    infer_static_type_from_expr(&expression).as_deref(),
    Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn heterogeneous_collection_and_atom_inference_keep_safe_boundaries() {
  let mixed = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Str(Arc::from("x"))]);
  let atom = proc_call(CalcitProc::Ref, vec![Calcit::Number(1.0)]);

  assert!(matches!(
    infer_static_type_from_expr(&mixed).as_deref(),
    Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
  ));
  assert!(matches!(
    infer_static_type_from_expr(&atom).as_deref(),
    Some(CalcitTypeAnnotation::Ref(inner, _)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn defref_expression_preserves_initializer_type() {
  let expression = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defref, Arc::from(calcit::CORE_NS)),
    symbol("*counter"),
    Calcit::Number(0.0),
  ]);

  assert!(matches!(
    infer_static_type_from_expr(&expression).as_deref(),
    Some(CalcitTypeAnnotation::Ref(inner, _)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
  ));
}

#[test]
fn js_ffi_reads_and_native_calls_keep_js_nullish_opaque_types() {
  let receiver = local("host", Arc::new(CalcitTypeAnnotation::JsObject));
  let access = Calcit::from(vec![
    Calcit::Method(Arc::from("value"), calcit::MethodKind::Access),
    receiver.clone(),
  ]);
  let optional_access = Calcit::from(vec![
    Calcit::Method(Arc::from("value"), calcit::MethodKind::AccessOptional),
    receiver.clone(),
  ]);
  let native_call = Calcit::from(vec![
    Calcit::Method(Arc::from("read"), calcit::MethodKind::InvokeNative),
    receiver.clone(),
  ]);
  let indexed_read = Calcit::from(vec![symbol("aget"), receiver, Calcit::Str(Arc::from("value"))]);
  let global_call = Calcit::from(vec![symbol("js/Date.now")]);
  let raw_global = Calcit::RawCode(calcit::RawCodeType::Js, Arc::from("Date.now"));
  let raw_global_call = Calcit::from(vec![raw_global.clone()]);

  for expression in [
    access,
    optional_access,
    native_call,
    indexed_read,
    global_call,
    raw_global,
    raw_global_call,
  ] {
    assert_js_nullish_host_value(infer_static_type_from_expr(&expression));
  }

  let opaque = CalcitTypeAnnotation::JsObject;
  assert!(opaque.is_compatible_with(&CalcitTypeAnnotation::JsObject));
  assert!(!opaque.is_compatible_with(&CalcitTypeAnnotation::String));
  assert!(!opaque.is_compatible_with(&CalcitTypeAnnotation::Number));
}

#[test]
fn js_typeof_has_a_concrete_string_result() {
  let value = local("host", js_nullish_host_value_type());
  let typeof_call = Calcit::from(vec![symbol("js/typeof"), value]);
  let processed_typeof_call = Calcit::from(vec![
    Calcit::RawCode(calcit::RawCodeType::Js, Arc::from("typeof")),
    local("host", js_nullish_host_value_type()),
  ]);

  for expression in [typeof_call, processed_typeof_call] {
    assert!(matches!(
      infer_static_type_from_expr(&expression).as_deref(),
      Some(CalcitTypeAnnotation::String)
    ));
  }
}

#[test]
fn common_get_does_not_specialize_struct_fields() {
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("User"), vec![EdnTag::from("name")]);
  struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let user_type = CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(vec![]));
  let key = Calcit::Tag(EdnTag::from("name"));

  let user_args = CalcitList::from(&[local("user", Arc::new(user_type.clone())), key.clone()] as &[Calcit]);
  assert!(resolve_checked_call_contract(calcit::CORE_NS, "get", &user_args, &ScopeTypes::new()).is_none());
  let optional_args = CalcitList::from(&[
    local("maybe-user", Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(user_type)))),
    key,
  ] as &[Calcit]);
  assert!(
    resolve_checked_call_contract(calcit::CORE_NS, "get", &optional_args, &ScopeTypes::new()).is_none(),
    "nil-joined receivers must be narrowed or converted before nominal lookup"
  );
}

#[test]
fn typed_collection_calls_infer_from_the_checked_contract() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
  let mapper_type = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![number.clone(), number],
    string.clone(),
  ));
  let map_call = CalcitList::from(&[symbol("map-indexed"), local("items", list_type), local("render", mapper_type)] as &[Calcit]);
  assert_eq!(
    infer_return_type_from_compiled_callable(calcit::CORE_NS, "map-indexed", &map_call, &ScopeTypes::new()),
    Some(Arc::new(CalcitTypeAnnotation::List(string)))
  );

  // A provisional mapper output is not the same binder as a caller with
  // the same spelling; equality of the resulting shapes is insufficient.
  let caller_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
    "MapIndexedOutput",
  )))));
  let unknown_map = CalcitList::from(&[
    symbol("map-indexed"),
    local("items", caller_list.clone()),
    local("unknown-mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
  ] as &[Calcit]);
  assert_ne!(
    infer_return_type_from_compiled_callable(calcit::CORE_NS, "map-indexed", &unknown_map, &ScopeTypes::new()),
    Some(caller_list),
    "unknown mapper output cannot borrow a same-named caller variable"
  );
}

#[test]
fn core_let_tail_uses_initializer_evidence_in_lexical_scope() {
  // This constructs the internal lowered representation: a source let usually
  // annotates its local before this inference entrypoint sees it.
  let mut outer = ScopeTypes::new();
  outer.insert(Arc::from("x"), Arc::new(CalcitTypeAnnotation::Number));
  for (initializer, expected) in [
    (Calcit::Number(1.0), Arc::new(CalcitTypeAnnotation::Number)),
    (Calcit::Str(Arc::from("text")), Arc::new(CalcitTypeAnnotation::String)),
    (local("unknown", calcit::DYNAMIC_TYPE.clone()), calcit::DYNAMIC_TYPE.clone()),
  ] {
    let binder = local("x", calcit::DYNAMIC_TYPE.clone());
    let expression = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-scope")),
      Calcit::from(vec![binder.clone(), initializer]),
      binder,
    ]);
    assert_eq!(infer_type_from_expr(&expression, &outer), Some(expected));
  }
}

#[test]
fn preprocessed_match_preserves_merged_branch_type() {
  let option_number = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  let branch_value = |name: &str| local(name, option_number.clone());
  let match_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-type")),
    Calcit::Tag(EdnTag::from("some")),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("some")), branch_value("some-result")]),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("none")), branch_value("none-result")]),
  ]);

  assert_eq!(infer_type_from_expr(&match_expr, &ScopeTypes::new()), Some(option_number));
}

#[test]
fn preprocessed_match_skips_only_proven_raise_branches() {
  let option_number = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  let live = local("value", option_number.clone());
  let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
  let match_expr = |first: Calcit, second: Calcit| {
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-raise")),
      Calcit::Tag(EdnTag::from("some")),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("some")), first]),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("none")), second]),
    ])
  };

  assert_eq!(
    infer_type_from_expr(&match_expr(live.clone(), raise.clone()), &ScopeTypes::new()),
    Some(option_number.clone())
  );
  assert_eq!(
    infer_type_from_expr(&match_expr(raise, live.clone()), &ScopeTypes::new()),
    Some(option_number.clone())
  );
  assert_ne!(
    infer_type_from_expr(&match_expr(live, local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
    Some(option_number)
  );
}

#[test]
fn indexed_match_preserves_live_type_without_narrowing_dynamic() {
  let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      EdnTag::from("Status"),
      vec![EdnTag::from("ok"), EdnTag::from("err")],
    )),
    values: Arc::from([Calcit::from(vec![]), Calcit::from(vec![])]),
  })
  .expect("valid enum");
  let option_number = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  let live = local("value", option_number.clone());
  let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
  let branch = |tag: &str, value: Calcit| Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from(tag))]), value]);
  let indexed = |other: Calcit| {
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-raise")),
      Calcit::Tag(EdnTag::from("ok")),
      Calcit::EnumDef(Arc::new(enum_def.clone())),
      Calcit::from(vec![branch("ok", live.clone()), branch("err", other), Calcit::Nil]),
    ])
  };

  assert_eq!(
    infer_type_from_expr(&indexed(raise), &ScopeTypes::new()),
    Some(option_number.clone())
  );
  assert_ne!(
    infer_type_from_expr(&indexed(local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
    Some(option_number)
  );
}

#[test]
fn struct_preserving_operations_keep_nominal_type_for_required_field_access() {
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("User"), vec![EdnTag::from("name")]);
  struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let struct_def = Arc::new(struct_def);
  let user_type = Arc::new(CalcitTypeAnnotation::struct_type(struct_def.clone()));
  let user = local("user", user_type.clone());
  let updater = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("updater")),
    sym: Arc::from("updater"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::String),
    )),
  });
  let update_call = CalcitList::from(&[symbol("update"), user, Calcit::Tag(EdnTag::from("name")), updater] as &[Calcit]);

  assert_eq!(
    infer_return_type_from_compiled_callable(calcit::CORE_NS, "update", &update_call, &ScopeTypes::new()),
    Some(user_type.clone())
  );

  let from_map_call = proc_call(
    CalcitProc::NativeStructFromMap,
    vec![Calcit::StructDef(struct_def), Calcit::Map(Default::default())],
  );
  assert_eq!(infer_type_from_expr(&from_map_call, &ScopeTypes::new()), Some(user_type));
}

#[test]
fn typed_struct_updates_preserve_the_receiver_type() {
  let generic: Arc<str> = Arc::from("T");
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
  struct_def.generics = Arc::new(vec![generic.clone()]);
  struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic))]);
  let receiver_type = Arc::new(CalcitTypeAnnotation::Struct(
    Arc::new(struct_def),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let receiver = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("box")),
    sym: Arc::from("box"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.struct"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: receiver_type.clone(),
  });

  for call in [
    proc_call(
      CalcitProc::NativeStructAssoc,
      vec![receiver.clone(), Calcit::Tag(EdnTag::from("value")), Calcit::Str(Arc::from("next"))],
    ),
    proc_call(
      CalcitProc::NativeStructAssocAt,
      vec![
        receiver.clone(),
        Calcit::Number(0.0),
        Calcit::Tag(EdnTag::from("value")),
        Calcit::Str(Arc::from("next")),
      ],
    ),
    proc_call(
      CalcitProc::NativeStructWith,
      vec![receiver.clone(), Calcit::Tag(EdnTag::from("value")), Calcit::Str(Arc::from("next"))],
    ),
    proc_call(
      CalcitProc::NativeStructWithAt,
      vec![
        receiver,
        Calcit::Number(0.0),
        Calcit::Tag(EdnTag::from("value")),
        Calcit::Str(Arc::from("next")),
      ],
    ),
  ] {
    assert_eq!(infer_static_type_from_expr(&call).as_deref(), Some(receiver_type.as_ref()));
  }
}

#[test]
fn enum_constructor_keeps_nominal_type_without_payload_evidence() {
  let generic: Arc<str> = Arc::from("T");
  let struct_def = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::from("MaybeX"),
    fields: Arc::new(vec![EdnTag::from("none"), EdnTag::from("some")]),
    declaration_fields: None,
    field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![generic.clone()]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(struct_def),
    values: Arc::from([
      Calcit::from(CalcitList::default()),
      Calcit::from(vec![CalcitTypeAnnotation::TypeVar(generic).to_calcit()]),
    ]),
  })
  .expect("valid generic enum fixture");

  let nominal = Arc::new(CalcitTypeAnnotation::Enum(
    Arc::new(enum_def.clone()),
    Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]),
  ));
  let expression = proc_call(CalcitProc::NativeEnumDefinition, vec![local("value", nominal.clone())]);
  assert!(matches!(
    infer_type_from_expr(&expression, &ScopeTypes::new()).and_then(|t| t.option_payload()).as_deref(),
    Some(CalcitTypeAnnotation::EnumDef(definition)) if definition.name() == enum_def.name()
  ));
  for open in [Arc::new(CalcitTypeAnnotation::Nullable(nominal)), calcit::DYNAMIC_TYPE.clone()] {
    let expression = proc_call(CalcitProc::NativeEnumDefinition, vec![local("value", open)]);
    assert!(
      infer_type_from_expr(&expression, &ScopeTypes::new()).is_some_and(|t| t.is_option_type())
        && !matches!(
          infer_type_from_expr(&expression, &ScopeTypes::new())
            .and_then(|t| t.option_payload())
            .as_deref(),
          Some(CalcitTypeAnnotation::EnumDef(_))
        ),
      "nullable or anonymous evidence must not prove a nominal definition"
    );
  }

  let none_call = CalcitList::from(&[
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    Calcit::EnumDef(Arc::new(enum_def.clone())),
    Calcit::Tag(EdnTag::from("none")),
  ] as &[Calcit]);
  assert!(matches!(
    infer_enum_annotation(&none_call, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::Enum(inferred, args))
      if inferred.name() == enum_def.name()
        && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Never))
  ));

  let some_call = CalcitList::from(&[
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    Calcit::EnumDef(Arc::new(enum_def.clone())),
    Calcit::Tag(EdnTag::from("some")),
    Calcit::Number(1.0),
  ] as &[Calcit]);
  assert!(matches!(
    infer_enum_annotation(&some_call, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::Enum(inferred, args))
      if inferred.name() == enum_def.name()
        && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Number))
  ));

  let some_list_call = CalcitList::from(&[
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    Calcit::EnumDef(Arc::new(enum_def.clone())),
    Calcit::Tag(EdnTag::from("some")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(1.0), Calcit::Number(2.0)]),
  ] as &[Calcit]);
  assert!(matches!(
    infer_enum_annotation(&some_list_call, &ScopeTypes::new()).as_deref(),
    Some(CalcitTypeAnnotation::Enum(inferred, args))
      if inferred.name() == enum_def.name()
        && matches!(
          args.first().map(AsRef::as_ref),
          Some(CalcitTypeAnnotation::List(item)) if matches!(item.as_ref(), CalcitTypeAnnotation::Number)
        )
  ));
}

#[test]
fn inferred_contract_returns_require_actual_free_input_binders() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let annotation = CalcitTypeAnnotation::from_function_parts(vec![generic.clone()], generic.clone());
  let mut signature = annotation.as_function().unwrap().clone();
  signature.generics = Arc::new(vec![Arc::from("T")]);
  let caller = signature.with_lexical_binders();
  let other = signature.with_lexical_binders();
  let scope = ScopeTypes::new();
  let arguments = [typed_local("input", caller.return_type.clone())];
  let returned = Arc::new(CalcitTypeAnnotation::List(caller.return_type.clone()));
  assert!(contract_return_captures_only_inputs(&returned, arguments.iter(), &scope));
  assert!(!contract_return_captures_only_inputs(
    &Arc::new(CalcitTypeAnnotation::List(other.return_type)),
    arguments.iter(),
    &scope
  ));
  let owned = [typed_local("polymorphic", Arc::new(CalcitTypeAnnotation::Fn(Arc::new(caller))))];
  assert!(!contract_return_captures_only_inputs(&returned, owned.iter(), &scope));
  let unresolved = [typed_local("unresolved", generic.clone())];
  assert!(!contract_return_captures_only_inputs(&generic, unresolved.iter(), &scope));
  assert!(!contract_return_captures_only_inputs(&returned, std::iter::empty(), &scope));
}

#[test]
fn shortcut_payload_preserves_rigid_caller_binders() {
  let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let signature = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![generic.clone()],
    return_type: generic,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
    runtime_arity: None,
  };
  let caller = signature.with_lexical_binders();
  let other = signature.with_lexical_binders();
  let mut scope = ScopeTypes::new();
  scope.bind_generics(&caller.generics);
  let accumulator = Arc::new(CalcitTypeAnnotation::List(caller.return_type.clone()));
  for (member, proven) in [
    (caller.return_type, true),
    (other.return_type, false),
    (Arc::new(CalcitTypeAnnotation::Number), false),
    (calcit::DYNAMIC_TYPE.clone(), false),
  ] {
    let expression = proc_call(
      CalcitProc::NativeEnum,
      vec![
        Calcit::Bool(true),
        typed_local("payload", Arc::new(CalcitTypeAnnotation::List(member))),
      ],
    );
    let (mut continues, mut stops) = (Vec::new(), Vec::new());
    let collected = collect_shortcut_branch_payloads(&expression, &scope, &mut continues, &mut stops);
    let actual_proven = collected
      && continues.is_empty()
      && stops.iter().all(|payload| {
        scope
          .call_type_proof(&[], std::slice::from_ref(&accumulator), std::slice::from_ref(payload))
          .prove(payload, &accumulator)
          .is_proven()
      });
    assert_eq!(actual_proven, proven);
  }
  // Distinct A (`false` continue) vs R (`true` stop) vs dynamic Bool (pushed to both).
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let dyn_scope = ScopeTypes::new();
  {
    let (mut continues, mut stops) = (Vec::new(), Vec::new());
    let cont_expr = proc_call(CalcitProc::NativeEnum, vec![Calcit::Bool(false), typed_local("a", num_ty.clone())]);
    let stop_expr = proc_call(CalcitProc::NativeEnum, vec![Calcit::Bool(true), typed_local("r", str_ty.clone())]);
    assert!(collect_shortcut_branch_payloads(&cont_expr, &dyn_scope, &mut continues, &mut stops));
    assert!(collect_shortcut_branch_payloads(&stop_expr, &dyn_scope, &mut continues, &mut stops));
    assert_eq!(continues, vec![num_ty.clone()]);
    assert_eq!(stops, vec![str_ty]);
  }
  {
    let (mut continues, mut stops) = (Vec::new(), Vec::new());
    let dyn_expr = proc_call(
      CalcitProc::NativeEnum,
      vec![
        typed_local("flag", Arc::new(CalcitTypeAnnotation::Bool)),
        typed_local("p", num_ty.clone()),
      ],
    );
    assert!(collect_shortcut_branch_payloads(&dyn_expr, &dyn_scope, &mut continues, &mut stops));
    assert_eq!(continues, vec![num_ty.clone()]);
    assert_eq!(stops, vec![num_ty]);
  }
}

#[test]
fn enum_constructor_resolves_local_generic_struct_payloads() {
  let generic: Arc<str> = Arc::from("T");
  let mut box_def = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
  box_def.generics = Arc::new(vec![generic.clone()]);
  box_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic.clone()))]);
  let box_def = Arc::new(box_def);

  let enum_struct = CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: None,
    name: EdnTag::from("MaybeBox"),
    fields: Arc::new(vec![EdnTag::from("empty"), EdnTag::from("box")]),
    declaration_fields: None,
    field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
    generics: Arc::new(vec![generic.clone()]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
    struct_ref: Arc::new(enum_struct),
    values: Arc::from([
      Calcit::from(CalcitList::default()),
      Calcit::from(vec![
        CalcitTypeAnnotation::TypeRef(Arc::from("Box"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic))])).to_calcit(),
      ]),
    ]),
  })
  .expect("valid generic enum fixture");

  let number = Arc::new(CalcitTypeAnnotation::Number);
  let boxed_number = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("boxed")),
    sym: Arc::from("boxed"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.enum"),
      at_def: Arc::from("demo"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![number.clone()]))),
  });
  let payloads = [boxed_number];
  let mut scope_types = ScopeTypes::new();
  scope_types.insert(Arc::from("Box"), Arc::new(CalcitTypeAnnotation::StructDef(box_def)));

  assert_eq!(
    infer_enum_applied_args(&enum_def, Some(&Calcit::Tag(EdnTag::from("box"))), payloads.iter(), &scope_types,),
    Some(vec![number.clone()]),
    "a local Box<T> payload should preserve T for the enclosing enum"
  );

  let variable = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let caller = CalcitFnTypeAnnotation {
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
  }
  .with_lexical_binders();
  scope_types.bind_generics(&caller.generics);
  assert_eq!(
    infer_enum_applied_args(&enum_def, Some(&Calcit::Tag(EdnTag::from("box"))), payloads.iter(), &scope_types),
    Some(vec![number]),
    "a same-spelled caller binder must not capture the enum's own parameter"
  );
  let Calcit::Local(boxed) = &payloads[0] else { unreachable!() };
  let CalcitTypeAnnotation::Struct(box_def, _) = boxed.type_info.as_ref() else {
    unreachable!()
  };
  let mut generic_box = boxed.clone();
  generic_box.type_info = Arc::new(CalcitTypeAnnotation::Struct(
    box_def.clone(),
    Arc::new(vec![caller.return_type.clone()]),
  ));
  assert_eq!(
    infer_enum_applied_args(
      &enum_def,
      Some(&Calcit::Tag(EdnTag::from("box"))),
      [Calcit::Local(generic_box)].iter(),
      &scope_types
    ),
    Some(vec![caller.return_type]),
    "constructor instantiation transports the caller's rigid identity without rebinding it"
  );
}

#[test]
fn impl_attachment_procs_preserve_nominal_data_types() {
  let method_impl = Arc::new(CalcitImpl {
    name: EdnTag::from("BirdMethods"),
    origin: None,
    fields: Arc::new(vec![EdnTag::from("show")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let struct_def = Arc::new(CalcitStructDef::from_fields(
    cirru_edn::EdnTag::from("Bird"),
    vec![cirru_edn::EdnTag::from("name")],
  ));
  let struct_call = proc_call(
    CalcitProc::NativeStructImplTraits,
    vec![Calcit::StructDef(struct_def.clone()), Calcit::Impl(method_impl.clone())],
  );
  assert!(matches!(
    infer_static_type_from_expr(&struct_call).as_deref(),
    Some(CalcitTypeAnnotation::StructDef(inferred))
      if inferred.name == struct_def.name && inferred.impls.iter().any(|item| item.get("show").is_some())
  ));

  let enum_struct = CalcitStructValue {
    struct_ref: Arc::new(CalcitStructDef::from_fields(
      cirru_edn::EdnTag::from("Outcome"),
      vec![cirru_edn::EdnTag::from("ok")],
    )),
    values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
  };
  let enum_def = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid enum fixture"));
  let enum_call = proc_call(
    CalcitProc::NativeEnumImplTraits,
    vec![Calcit::EnumDef(enum_def.clone()), Calcit::Impl(method_impl)],
  );
  assert!(matches!(
    infer_static_type_from_expr(&enum_call).as_deref(),
    Some(CalcitTypeAnnotation::EnumDef(inferred))
      if inferred.name() == enum_def.name() && inferred.impls().iter().any(|item| item.get("show").is_some())
  ));
}

#[test]
fn declared_struct_return_keeps_impl_evidence_from_compiled_body() {
  let method_impl = Arc::new(CalcitImpl {
    name: EdnTag::from("DateImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::from("format")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let mut declared_struct = CalcitStructDef::from_fields(EdnTag::from("Date0"), vec![EdnTag::from("date")]);
  declared_struct.field_types = Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]);
  let mut attached_struct = declared_struct.clone();
  attached_struct.impls = vec![method_impl];
  let constructed = Calcit::Struct(CalcitStructValue {
    struct_ref: Arc::new(attached_struct),
    values: Arc::from([Calcit::Number(0.0)]),
  });
  let compiled_defn = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.date")),
    symbol("from-ywd"),
    Calcit::from(CalcitList::default()),
    constructed.clone(),
  ]);

  let inferred_body = infer_compiled_callable_body_return("tests.date", "from-ywd", &compiled_defn).expect("compiled body return type");
  let declared = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(declared_struct.clone()), Arc::new(vec![])));
  let enriched = enrich_declared_struct_return_with_impls(&declared, &inferred_body).expect("matching nominal impl evidence");
  assert!(matches!(
    enriched.as_ref(),
    CalcitTypeAnnotation::Struct(struct_def, args)
      if args.is_empty()
        && struct_def.fields == declared_struct.fields
        && struct_def.impls.iter().any(|item| item.get("format").is_some())
  ));

  let other = Arc::new(CalcitTypeAnnotation::Struct(
    Arc::new(CalcitStructDef::from_fields(EdnTag::from("Other"), vec![EdnTag::from("date")])),
    Arc::new(vec![]),
  ));
  assert!(
    enrich_declared_struct_return_with_impls(&other, &inferred_body).is_none(),
    "impl evidence must not cross nominal types"
  );

  let diverging_match = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.date")),
    Calcit::Tag(EdnTag::from("single")),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("single")), constructed.clone()]),
    Calcit::from(vec![
      Calcit::Tag(EdnTag::from("none")),
      proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("cannot construct"))]),
    ]),
  ]);
  assert_eq!(infer_guaranteed_nominal_impl_return(&diverging_match), Some(inferred_body));

  let mut incompatible_struct = declared_struct;
  incompatible_struct.impls = vec![Arc::new(CalcitImpl {
    name: EdnTag::from("OtherImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::from("other")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  })];
  let incompatible = Calcit::Struct(CalcitStructValue {
    struct_ref: Arc::new(incompatible_struct),
    values: Arc::from([Calcit::Number(0.0)]),
  });
  let ambiguous_match = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.date")),
    Calcit::Tag(EdnTag::from("single")),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("left")), constructed]),
    Calcit::from(vec![Calcit::Tag(EdnTag::from("right")), incompatible]),
  ]);
  assert!(
    infer_guaranteed_nominal_impl_return(&ambiguous_match).is_none(),
    "different alias attachments across live branches are not guaranteed"
  );
}

#[test]
fn core_let_nested_initializer_chain_stays_linear() {
  let build_chain = |depth: usize, leaf: Calcit| {
    let mut current = leaf;
    for level in (0..depth).rev() {
      let name: Arc<str> = Arc::from(format!("x{level}"));
      let idx = CalcitLocal::track_sym(&name);
      let local = Calcit::Local(CalcitLocal {
        idx,
        sym: name,
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.let-chain"),
          at_def: Arc::from("chain"),
        }),
        location: None,
        type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
      });
      current = Calcit::from(CalcitList::from(&[
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-chain")),
        Calcit::from(CalcitList::from(&[local.clone(), current])),
        local,
      ]));
    }
    current
  };

  let number_chain = build_chain(30, Calcit::Number(1.0));
  let (number_ty, number_complete) = resolve_type_and_impl_completeness(&number_chain, &ScopeTypes::new());
  assert_eq!(number_ty.as_deref(), Some(&CalcitTypeAnnotation::Number));
  assert!(!number_complete);

  let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Widget"), vec![EdnTag::from("n")]));
  let widget = Calcit::Struct(CalcitStructValue {
    struct_ref: widget_def.clone(),
    values: Arc::from([Calcit::Number(1.0)]),
  });
  let struct_chain = build_chain(30, widget.clone());
  let (struct_ty, struct_complete) = resolve_type_and_impl_completeness(&struct_chain, &ScopeTypes::new());
  assert!(matches!(struct_ty.as_deref(), Some(CalcitTypeAnnotation::Struct(def, _)) if def.name == widget_def.name));
  assert!(struct_complete);

  let mut mixed_chain = widget;
  for level in (0..25).rev() {
    let name: Arc<str> = Arc::from(format!("ignored{level}"));
    let idx = CalcitLocal::track_sym(&name);
    let ignored = Calcit::Local(CalcitLocal {
      idx,
      sym: name,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.let-chain"),
        at_def: Arc::from("mixed"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
    });
    let let_proto = Calcit::from(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-chain")),
      Calcit::from(CalcitList::from(&[ignored, mixed_chain])),
      Calcit::StructDef(widget_def.clone()),
    ]));
    mixed_chain = Calcit::from(CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeStructFromMap),
      let_proto,
      Calcit::Map(Default::default()),
    ]));
  }
  let (mixed_ty, mixed_complete) = resolve_type_and_impl_completeness(&mixed_chain, &ScopeTypes::new());
  assert!(matches!(mixed_ty.as_deref(), Some(CalcitTypeAnnotation::Struct(def, _)) if def.name == widget_def.name));
  assert!(mixed_complete);
}

#[test]
fn pending_imported_nominal_definition_is_not_marked_complete() {
  let _program_state = crate::program::lock_program_test_state();
  let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("PendingWidget"), vec![EdnTag::from("n")]));
  let import_expr = Calcit::Import(CalcitImport {
    ns: Arc::from("tests.pending-nominal"),
    def: Arc::from("PendingWidget"),
    info: Arc::new(ImportInfo::NsAs {
      alias: Arc::from("pending"),
      at_ns: Arc::from("tests.pending-nominal"),
      at_def: Arc::from("PendingWidget"),
    }),
    def_id: None,
  });
  let (_, complete_without_guard) = resolve_named_nominal_completeness(
    "tests.pending-nominal",
    "PendingWidget",
    None,
    &Calcit::StructDef(widget_def.clone()),
    &ScopeTypes::new(),
  );
  assert!(complete_without_guard);

  struct GuardReset;
  impl Drop for GuardReset {
    fn drop(&mut self) {
      crate::runner::preprocess::session::with_session(|s| {
        s.flags
          .preprocess_compile_guard
          .borrow_mut()
          .retain(|(ns, def)| !(ns.as_ref() == "tests.pending-nominal" && def.as_ref() == "PendingWidget"));
      });
    }
  }
  crate::runner::preprocess::session::with_session(|s| {
    s.flags
      .preprocess_compile_guard
      .borrow_mut()
      .insert((Arc::from("tests.pending-nominal"), Arc::from("PendingWidget")));
  });
  let _reset = GuardReset;
  assert!(definition_has_pending_impl_compilation("tests.pending-nominal", "PendingWidget"));
  let (_, complete_while_pending) = resolve_named_nominal_completeness(
    "tests.pending-nominal",
    "PendingWidget",
    None,
    &Calcit::StructDef(widget_def),
    &ScopeTypes::new(),
  );
  assert!(!complete_while_pending);
  assert!(!expr_has_complete_impls(
    &import_expr,
    &CalcitTypeAnnotation::TypeRef(Arc::from("tests.pending-nominal/PendingWidget"), Arc::new(vec![])),
    &ScopeTypes::new()
  ));
}

#[test]
fn core_let_preserves_incompleteness_for_divergent_struct_def_if_join() {
  let _program_state = crate::program::lock_program_test_state();
  let parent_trait = Arc::new(
    CalcitTrait::new(
      EdnTag::from("Parent"),
      vec![EdnTag::from("label")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    )
    .with_definition_ref("tests.let-join", "Parent"),
  );
  let parent_impl = Arc::new(CalcitImpl {
    name: EdnTag::from("ParentImpl"),
    origin: Some(parent_trait),
    fields: Arc::new(vec![EdnTag::from("label")]),
    values: Arc::new(vec![Calcit::Nil]),
    associated_types: Arc::new(vec![]),
  });
  let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Widget0"), vec![EdnTag::from("n")]));
  let decorated_def = Calcit::from(CalcitList::from(&[
    Calcit::Proc(CalcitProc::NativeStructImplTraits),
    Calcit::StructDef(widget_def.clone()),
    Calcit::Impl(parent_impl),
  ]));
  let d_name: Arc<str> = Arc::from("d");
  let d_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&d_name),
    sym: d_name,
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.let-join"),
      at_def: Arc::from("check"),
    }),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
  });

  let divergent_if = Calcit::from(CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.let-join")),
      Calcit::Bool(true),
      decorated_def,
      Calcit::StructDef(widget_def.clone()),
    ][..],
  ));
  let divergent_let = Calcit::from(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-join")),
    Calcit::from(CalcitList::from(&[d_local.clone(), divergent_if])),
    d_local.clone(),
  ]));
  let (divergent_ty, divergent_complete) = resolve_type_and_impl_completeness(&divergent_let, &ScopeTypes::new());
  match divergent_ty.as_deref() {
    Some(CalcitTypeAnnotation::StructDef(resolved_def)) => {
      assert_eq!(resolved_def.name, widget_def.name);
      assert!(resolved_def.impls.is_empty());
    }
    other => panic!("expected intersected StructDef, got {other:?}"),
  }
  assert!(!divergent_complete);

  let matching_if = Calcit::from(CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.let-join")),
      Calcit::Bool(true),
      Calcit::StructDef(widget_def.clone()),
      Calcit::StructDef(widget_def.clone()),
    ][..],
  ));
  let matching_let = Calcit::from(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-join")),
    Calcit::from(CalcitList::from(&[d_local.clone(), matching_if])),
    d_local,
  ]));
  let (matching_ty, matching_complete) = resolve_type_and_impl_completeness(&matching_let, &ScopeTypes::new());
  match matching_ty.as_deref() {
    Some(CalcitTypeAnnotation::StructDef(resolved_def)) => {
      assert_eq!(resolved_def.name, widget_def.name);
      assert!(resolved_def.impls.is_empty());
    }
    other => panic!("expected complete StructDef, got {other:?}"),
  }
  assert!(matching_complete);
}

#[test]
fn scoped_enum_def_symbol_resolves_struct_prototype_and_preserves_completeness() {
  let _program_state = crate::program::lock_program_test_state();
  let mut choice_schema = CalcitStructDef::from_fields(EdnTag::from("Choice"), vec![EdnTag::from("item")]);
  choice_schema.definition_ref = Some(Arc::from("tests.shadow-enum/Choice"));
  let scoped_enum = Arc::new(
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(choice_schema),
      values: Arc::from([Calcit::from(vec![CalcitTypeAnnotation::Number.to_calcit()])]),
    })
    .expect("valid EnumDef fixture"),
  );

  let sym = Calcit::Symbol {
    sym: Arc::from("Choice"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.outer"),
      at_def: Arc::from("use-choice"),
    }),
    location: None,
  };

  let mut complete_scope = ScopeTypes::new();
  complete_scope.insert(Arc::from("Choice"), Arc::new(CalcitTypeAnnotation::EnumDef(scoped_enum.clone())));
  let (resolved, is_complete) = resolve_struct_value_inner(&sym, &complete_scope, true);
  let proto = resolved.expect("scoped EnumDef binding must resolve to struct prototype");
  assert_eq!(&proto.struct_ref.name, scoped_enum.name());
  assert_eq!(proto.struct_ref.fields.len(), 1);
  assert!(is_complete);

  let mut incomplete_scope = complete_scope;
  incomplete_scope.mark_incomplete_impls(Arc::from("Choice"));
  let (resolved_incomplete, incomplete_flag) = resolve_struct_value_inner(&sym, &incomplete_scope, true);
  let proto_incomplete = resolved_incomplete.expect("incomplete scoped EnumDef must still resolve prototype");
  assert_eq!(&proto_incomplete.struct_ref.name, scoped_enum.name());
  assert!(!incomplete_flag);
}

#[test]
fn coherent_nominal_parameter_and_type_ref_preserve_impl_completeness() {
  let _program_state = crate::program::lock_program_test_state();
  let coherent_ref: Arc<str> = Arc::from("tests.coherent-unit/CoherentWidget");

  let mut coherent_struct = CalcitStructDef::from_fields(EdnTag::from("CoherentWidget"), vec![EdnTag::from("value")]);
  coherent_struct.definition_ref = Some(coherent_ref);
  let coherent_arc = Arc::new(coherent_struct);
  let coherent_ty = Arc::new(CalcitTypeAnnotation::StructDef(coherent_arc.clone()));

  assert!(is_statically_coherent_nominal_type(&coherent_ty));

  let coherent_val = Arc::new(CalcitTypeAnnotation::struct_type(coherent_arc));
  assert!(is_statically_coherent_nominal_type(&coherent_val));

  let mut scope = ScopeTypes::new();
  scope.bind_parameter(Arc::from("good"), coherent_ty.clone());

  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.coherent-unit"),
      at_def: Arc::from("check"),
    }),
    location: None,
  };

  assert!(
    expr_has_complete_impls(&sym("good"), &coherent_ty, &scope),
    "nominal parameter must retain complete static impls"
  );

  let mut value_scope = ScopeTypes::new();
  value_scope.insert(Arc::from("val-good"), coherent_val.clone());
  assert!(
    expr_has_complete_impls(&sym("val-good"), &coherent_val, &value_scope),
    "nominal StructValue binding must have complete static impls"
  );
}

/// #1939 / #1918: both `(value :field)` and `(:field value)` infer the field type
/// (never the whole struct), return `None` when a field is missing, and do not
/// intercept ordinary functions typed `Fn Tag (-> R)`.
#[test]
fn tag_field_access_forms_infer_field_types_without_struct_false_positive() {
  let mut scope = ScopeTypes::new();
  let mut struct_raw = CalcitStructDef::from_fields(EdnTag::new("Pair"), vec![EdnTag::new("left"), EdnTag::new("right")]);
  struct_raw.field_types = Arc::new(vec![tag_annotation("number"), tag_annotation("string")]);
  let struct_def = Arc::new(struct_raw);
  scope.insert(Arc::from("p"), Arc::new(CalcitTypeAnnotation::struct_type(struct_def)));

  let fn_sig = CalcitTypeAnnotation::from_function_parts(vec![tag_annotation("tag")], tag_annotation("bool"));
  scope.insert(Arc::from("f"), Arc::new(fn_sig));

  let p_local = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("p"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.field"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: scope.get("p").unwrap().clone(),
  });
  let f_local = Calcit::Local(CalcitLocal {
    idx: 1,
    sym: Arc::from("f"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.field"),
      at_def: Arc::from("main"),
    }),
    location: None,
    type_info: scope.get("f").unwrap().clone(),
  });

  let postfix_x = Calcit::from(CalcitList::from(&[p_local.clone(), Calcit::Tag(EdnTag::new("left"))]));
  let prefix_y = Calcit::from(CalcitList::from(&[Calcit::Tag(EdnTag::new("right")), p_local.clone()]));
  let missing_postfix = Calcit::from(CalcitList::from(&[p_local.clone(), Calcit::Tag(EdnTag::new("missing"))]));
  let missing_prefix = Calcit::from(CalcitList::from(&[Calcit::Tag(EdnTag::new("missing")), p_local]));
  let fn_call = Calcit::from(CalcitList::from(&[f_local, Calcit::Tag(EdnTag::new("left"))]));

  assert_eq!(infer_type_from_expr(&postfix_x, &scope), Some(tag_annotation("number")));
  assert_eq!(infer_type_from_expr(&prefix_y, &scope), Some(tag_annotation("string")));
  assert_eq!(infer_type_from_expr(&missing_postfix, &scope), None);
  assert_eq!(infer_type_from_expr(&missing_prefix, &scope), None);
  assert_eq!(infer_type_from_expr(&fn_call, &scope), Some(tag_annotation("bool")));
}
