use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;

use super::component::component_type_owns_memory;
use super::{
  CompiledFn, ComponentAbiInvocation, ComponentAbiType, ComponentAsyncCanonicalImports, ComponentEnumType, ComponentEnumVariant,
  ComponentExportAdapter, ComponentExportRuntime, ComponentImportAdapter, ComponentStructField, ComponentStructType,
  ComponentValueCodecs, HEAP_BASE, HostImport, InlineClosure, ModuleFunctionLayout, StaticFnDef, WasiComponentReadImports, WasiWorld,
  WasmBoundary, WasmCompileEnv, WasmGenCtx, WasmGlobalLayout, WasmMemoryLayout, WasmTarget, WasmTypeEvidence, build_cabi_free_fn,
  build_cabi_realloc_fn, build_component_export_adapter, build_component_import_adapter, build_component_struct_lift_fn,
  build_string_pool, build_wasi_component_open_at_fn, build_wasi_component_read_bytes_fn, build_wasi_component_route_path_fn,
  build_wasi_component_select_preopen_fn, build_wasm_module, component_abi_type, component_export_needs_post_return,
  component_export_uses_indirect_parameters, component_flat_parameter_count, component_flat_types, component_import_signature,
  component_import_uses_indirect_parameters, component_memory_layout, component_task_return_signature, emit_call_expr,
  emit_call_spread, emit_call_spread_args_as_regular, emit_inline_closure_call, emit_proc_call, emit_recur_loop, expr_uses_wasi_clocks,
  expr_uses_wasi_env, expr_uses_wasi_file, expr_uses_wasi_read_dir, expr_uses_wasi_wait, host_imports_for_target, index_host_imports,
  must_reject_extraction_failure, reject_non_tail_recur, reject_reachable_wasi_command_dependencies, validate_component_export_symbols,
  validate_component_import_symbols, validate_recur_evidence, wasi_component_file_imports, wasi_component_read_dir_imports,
  wasm_non_nil_value_is_nonzero,
};
use calcit_core::calcit::{
  Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImpl, CalcitImport, CalcitList, CalcitLocal, CalcitNumericRefinement,
  CalcitProc, CalcitStructDef, CalcitStructValue, CalcitSymbolInfo, CalcitSyntax, CalcitTypeAnnotation, ImportInfo, MethodKind,
  SchemaKind,
};
use cirru_edn::EdnTag;
use wasm_encoder::{Instruction, ValType};
use wasmtime::{Caller, Engine, Extern, Func, Instance, Module, Store};

/// Branch lowering must reject invalid back edges and restore enclosing loop state.
#[test]
fn recur_lowering_preserves_tail_and_loop_evidence_boundaries() {
  let recur = || Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0)]);
  let tail = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::Bool(true),
    Calcit::Number(0.0),
    recur(),
  ])];
  assert!(reject_non_tail_recur(&tail, "tests.wasm/f").is_ok());

  let escaping = [Calcit::from(vec![Calcit::Proc(CalcitProc::List), recur()])];
  let error = reject_non_tail_recur(&escaping, "tests.wasm/f").expect_err("non-tail recur");
  assert!(error.contains("tail position"), "{error}");

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(1, env.clone());
  let numeric = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number));
  ctx.recur_evidence = Some(vec![numeric.clone()]);
  validate_recur_evidence(&mut ctx, &[Calcit::Number(1.0)]).expect("same scalar contract");
  let error = validate_recur_evidence(&mut ctx, &[Calcit::Bool(false)]).expect_err("erased false is not Number zero");
  assert!(error.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{error}");

  let mut left = CalcitStructDef::from_fields(EdnTag::new("LoopProbe"), vec![]);
  left.impls.push(Arc::new(CalcitImpl {
    name: EdnTag::new("LoopProbeImpl"),
    origin: None,
    fields: Arc::new(vec![EdnTag::new("flag?")]),
    values: Arc::new(vec![Calcit::Proc(CalcitProc::BoolQuestion)]),
  }));
  let mut right = left.clone();
  right.impls[0] = Arc::new(CalcitImpl {
    values: Arc::new(vec![Calcit::Proc(CalcitProc::StructQuestion)]),
    ..(*left.impls[0]).clone()
  });
  let expected = WasmTypeEvidence {
    exact_impls: true,
    ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(left))))
  };
  let changed = WasmTypeEvidence {
    exact_impls: true,
    ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(right))))
  };
  assert!(
    changed.annotation.is_proven_for(&expected.annotation),
    "data shape alone accepts both values"
  );
  let receiver = Calcit::Symbol {
    sym: Arc::from("receiver"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.wasm"),
      at_def: Arc::from("caller"),
    }),
    location: None,
  };
  ctx.locals.insert("receiver".to_owned(), 0);
  ctx.recur_evidence = Some(vec![expected.clone()]);
  ctx.local_types.insert("receiver".to_owned(), changed);
  let error = validate_recur_evidence(&mut ctx, std::slice::from_ref(&receiver)).expect_err("same data, different impl");
  assert!(
    error.starts_with(super::RECUR_IMPL_RETRY) && error.contains("implementation identity"),
    "{error}"
  );
  assert_eq!(ctx.recur_missing.len(), 1, "the changed identity is kept for a selected retry");
  ctx.local_types.insert("receiver".to_owned(), expected);
  validate_recur_evidence(&mut ctx, &[receiver]).expect("the original actual implementation");

  ctx.arg_indices = vec![0];
  ctx.recur_shape = Some((1, false));
  ctx.recur_evidence = Some(vec![numeric.clone()]);
  ctx.block_depth = 3;
  let inner = ctx.alloc_local();
  let error = emit_recur_loop(
    &mut ctx,
    vec![inner],
    None,
    Some(vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool))]),
    &[recur()],
  )
  .expect_err("a nested loop changes its Bool argument to Number");
  assert!(error.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{error}");
  assert_eq!(ctx.arg_indices, [0]);
  assert_eq!(ctx.recur_shape, Some((1, false)));
  assert_eq!(ctx.recur_evidence.as_ref().unwrap().len(), 1);
  assert!(ctx.recur_evidence.as_ref().unwrap()[0] == numeric);
  assert_eq!(ctx.block_depth, 3);

  // The IIFE fallback must not erase a selected loop's resource-limit error.
  let count = super::MAX_IMPL_ALTERNATIVES + 1;
  let mut limit_ctx = WasmGenCtx::new((count * 2 - 1) as u32, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("impl-limit"),
  });
  let local = |name: &str, type_info: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info,
    })
  };
  let base_probe = CalcitStructDef::from_fields(EdnTag::new("LimitProbe"), vec![]);
  let choices = (0..count)
    .map(|index| {
      if index > 0 {
        let condition = format!("choose{index}");
        limit_ctx.locals.insert(condition.clone(), (count + index - 1) as u32);
        limit_ctx
          .local_types
          .insert(condition, WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool)));
      }
      let name = format!("choice{index}");
      let mut prototype = base_probe.clone();
      prototype.impls.push(Arc::new(CalcitImpl {
        name: EdnTag::new(format!("LimitProbeImpl{index}")),
        origin: None,
        fields: Arc::new(vec![EdnTag::new("flag?")]),
        values: Arc::new(vec![Calcit::Proc(CalcitProc::BoolQuestion)]),
      }));
      let annotation = Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(prototype)));
      limit_ctx.locals.insert(name.clone(), index as u32);
      limit_ctx.local_types.insert(
        name.clone(),
        WasmTypeEvidence {
          exact_impls: true,
          ..WasmTypeEvidence::contract(annotation.clone())
        },
      );
      local(&name, annotation)
    })
    .collect::<Vec<_>>();
  let body = |choices: &[Calcit]| {
    choices
      .iter()
      .enumerate()
      .skip(1)
      .rev()
      .fold(Calcit::Number(0.0), |tail, (index, choice)| {
        Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
          local(&format!("choose{index}"), Arc::new(CalcitTypeAnnotation::Bool)),
          Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), choice.clone()]),
          tail,
        ])
      })
  };
  super::emit_inline_iife(
    &mut limit_ctx,
    &["receiver".to_owned()],
    &[body(&choices[..super::MAX_IMPL_ALTERNATIVES])],
    &choices[..1],
    None,
    &[],
  )
  .expect("eight implementation identities still compile");
  let error = super::emit_inline_iife(
    &mut limit_ctx,
    &["receiver".to_owned()],
    &[body(&choices)],
    &choices[..1],
    None,
    &[],
  )
  .expect_err("the ninth implementation identity must retain its limit diagnostic");
  assert_eq!(
    error,
    format!(
      "E_WASM_CALL_SPECIALIZATION: recur argument 1 carries more than {} implementation identities",
      super::MAX_IMPL_ALTERNATIVES
    )
  );
}

#[test]
fn coherent_nominal_recur_bypasses_impl_selector_and_variant_cap() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let count = super::MAX_IMPL_ALTERNATIVES + 3;
  let mut ctx = WasmGenCtx::new((count * 2 - 1) as u32, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("coherent-limit"),
  });
  let local = |name: &str, type_info: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info,
    })
  };
  let choices = (0..count)
    .map(|index| {
      if index > 0 {
        let condition = format!("choose{index}");
        ctx.locals.insert(condition.clone(), (count + index - 1) as u32);
        ctx
          .local_types
          .insert(condition, WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool)));
      }
      let name = format!("choice{index}");
      let mut prototype = CalcitStructDef::from_fields(EdnTag::new("CoherentProbe"), vec![]);
      prototype.definition_ref = Some(Arc::from("tests.wasm/CoherentProbe"));
      prototype.impls.push(Arc::new(CalcitImpl {
        name: EdnTag::new(format!("CoherentProbeImpl{index}")),
        origin: None,
        fields: Arc::new(vec![EdnTag::new("flag?")]),
        values: Arc::new(vec![Calcit::Proc(CalcitProc::BoolQuestion)]),
      }));
      let annotation = Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(prototype)));
      ctx.locals.insert(name.clone(), index as u32);
      ctx.local_types.insert(
        name.clone(),
        WasmTypeEvidence {
          exact_impls: true,
          ..WasmTypeEvidence::contract(annotation.clone())
        },
      );
      local(&name, annotation)
    })
    .collect::<Vec<_>>();

  let body = choices
    .iter()
    .enumerate()
    .skip(1)
    .rev()
    .fold(choices[0].clone(), |tail, (index, choice)| {
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
        local(&format!("choose{index}"), Arc::new(CalcitTypeAnnotation::Bool)),
        Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), choice.clone()]),
        tail,
      ])
    });

  assert!(
    super::impl_alternatives(&ctx, &choices[0]).is_none() && super::impl_alternatives(&ctx, &body).is_none(),
    "statically coherent nominal types must not synthesize ImplSelector alternatives"
  );

  let locals_before = ctx.next_local;
  super::emit_inline_iife(&mut ctx, &["receiver".to_owned()], &[body], &choices[..1], None, &[])
    .expect("coherent nominal recur loop must bypass MAX_IMPL_ALTERNATIVES cap");
  assert_eq!(
    ctx.next_local,
    locals_before + count as u32,
    "only the receiver param and recur arg temps should be allocated, with zero ImplSelector locals"
  );
  assert!(
    !ctx.instructions.iter().any(|ins| matches!(ins, Instruction::BrTable(..))),
    "coherent nominal loop must not emit an ImplSelector br_table dispatch"
  );
}

#[test]
fn callee_identity_preserves_namespaces_and_specialized_arguments() {
  let mut fn_index = HashMap::from([
    ("tests.alpha/helper".to_string(), 4),
    ("tests.beta/helper".to_string(), 5),
    ("helper".to_string(), 5),
  ]);
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: fn_index.clone(),
    fn_arity: HashMap::from([("tests.alpha/helper".to_string(), 0), ("helper".to_string(), 0)]),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(0, env);
  ctx.static_fn_defs.insert(
    "helper".to_string(),
    Arc::new(StaticFnDef {
      recursive_name: None,
      params: vec!["x".to_string()],
      body: vec![],
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      callback_arities: HashMap::new(),
      fixed_arity: true,
      rest_arity: None,
      nil_sensitive: true,
      trait_sensitive: false,
      method_sensitive: false,
      open_dynamic_cycle: false,
    }),
  );
  let call = Calcit::from(vec![Calcit::Symbol {
    sym: Arc::from("helper"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.alpha"),
      at_def: Arc::from("caller"),
    }),
    location: None,
  }]);
  let Calcit::List(items) = call else {
    panic!("constructed call must be a list");
  };
  emit_call_expr(&mut ctx, &items).expect("qualified symbol call");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(4))));

  let other_call = Calcit::from(vec![Calcit::Symbol {
    sym: Arc::from("helper"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.beta"),
      at_def: Arc::from("caller"),
    }),
    location: None,
  }]);
  ctx.instructions.clear();
  emit_proc_call(&mut ctx, &CalcitProc::NativeNumberRem, &[Calcit::List(items.clone()), other_call])
    .expect("remainder with callable arguments");
  let calls = ctx
    .instructions
    .iter()
    .filter_map(|instruction| match instruction {
      Instruction::Call(idx) => Some(*idx),
      _ => None,
    })
    .collect::<Vec<_>>();
  assert_eq!(calls, [4, 5], "remainder must evaluate each operand once, in source order");

  ctx.static_fn_defs.remove("helper");
  fn_index.remove("tests.alpha/helper");
  ctx.fn_index = fn_index;
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &items).expect("legacy bare symbol fallback");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(5))));

  // A signature proves call shape, not the target or its host capabilities.
  let callable = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Number),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(Default::default()),
    runtime_arity: None,
  })));
  let local = |name: &str| {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from(name)),
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.alpha"),
        at_def: Arc::from("caller"),
      }),
      location: None,
      type_info: callable.clone(),
    })
  };
  let reference = |name: &str| CalcitImport {
    ns: Arc::from("tests.beta"),
    def: Arc::from(name),
    info: Arc::new(ImportInfo::SameFile {
      at_def: Arc::from("caller"),
    }),
    def_id: None,
  };
  ctx.static_fn_defs.insert(
    "tests.beta/apply".into(),
    Arc::new(StaticFnDef {
      recursive_name: None,
      params: vec!["callback".into()],
      body: vec![Calcit::from(vec![local("callback")])],
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      callback_arities: HashMap::new(),
      fixed_arity: true,
      rest_arity: None,
      nil_sensitive: true,
      trait_sensitive: false,
      method_sensitive: false,
      open_dynamic_cycle: false,
    }),
  );
  let source = ctx.alloc_local();
  ctx.locals.insert("source".into(), source);
  ctx.local_function_values.insert(source, reference("helper"));
  let Calcit::List(apply) = Calcit::from(vec![Calcit::Import(reference("apply")), local("source")]) else {
    unreachable!()
  };
  let emitted = |instructions| CompiledFn {
    export_name: None,
    params: vec![],
    results: vec![ValType::F64],
    locals: vec![],
    instructions,
  };
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &apply).expect("known actual callback target");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(5))));
  let unsupported = HashMap::from([(
    5,
    (
      "tests.beta/helper".into(),
      "E_WASI_COMMAND_CAPABILITY: native-only host probe".into(),
    ),
  )]);
  let host = reject_reachable_wasi_command_dependencies(&[emitted(ctx.instructions.clone())], 0, 0, &unsupported)
    .expect_err("a known target must not bypass host validation");
  assert!(host.starts_with("E_WASI_COMMAND_CAPABILITY:"), "{host}");

  // Callback identity must select specialization even without a scalar or
  // trait-sensitive body. An otherwise identical unknown value must not.
  let mut ordinary = ctx.static_fn_defs["tests.beta/apply"].as_ref().clone();
  ordinary.arg_types = vec![callable.clone()];
  ordinary.callback_arities.insert(0, 0);
  ordinary.nil_sensitive = false;
  ctx.static_fn_defs.insert("tests.beta/apply-ordinary".into(), Arc::new(ordinary));
  ctx.fn_index.insert("tests.beta/apply-ordinary".into(), 6);
  ctx.fn_arity.insert("tests.beta/apply-ordinary".into(), 1);
  let Calcit::List(ordinary_call) = Calcit::from(vec![Calcit::Import(reference("apply-ordinary")), local("source")]) else {
    unreachable!()
  };
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &ordinary_call).expect("known callback alone selects specialization");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(5))));
  let host = reject_reachable_wasi_command_dependencies(&[emitted(ctx.instructions.clone())], 0, 0, &unsupported)
    .expect_err("ordinary callback specialization still checks host capabilities");
  assert!(host.starts_with("E_WASI_COMMAND_CAPABILITY:"), "{host}");

  ctx.specialization_stack.push("tests.beta/apply-ordinary".into());
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &ordinary_call).expect("an active expansion is not recursively specialized");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(6))));
  ctx.specialization_stack.pop();

  ctx.local_function_values.remove(&source);
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &ordinary_call).expect("an unknown callback keeps the ordinary compiled body");
  assert!(matches!(ctx.instructions.last(), Some(Instruction::Call(6))));
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &apply).expect("the same signature without target evidence");
  assert!(
    !ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::CallIndirect { .. })),
    "dynamic call must dispatch via BrTable closure trampoline instead of CallIndirect"
  );
  assert!(
    ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::Call(0))),
    "dynamic call must invoke allocated __closure_call_0 trampoline"
  );
  reject_reachable_wasi_command_dependencies(&[emitted(ctx.instructions.clone()), emitted(vec![])], 0, 0, &HashMap::new())
    .expect("BrTable closure trampoline without unsupported arms passes WASI dependency validation");

  // Loop parameters are mutable slots, unlike the immutable bindings above.
  // Do not retain an initial function target without a back-edge proof.
  let mut recursive = ctx.static_fn_defs["tests.beta/apply"].as_ref().clone();
  recursive.body = vec![Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.beta")),
    Calcit::Bool(false),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), local("callback")]),
    Calcit::from(vec![local("callback")]),
  ])];
  ctx.static_fn_defs.insert("tests.beta/apply-recur".into(), Arc::new(recursive));
  ctx.local_function_values.insert(source, reference("helper"));
  let Calcit::List(recursive_call) = Calcit::from(vec![Calcit::Import(reference("apply-recur")), local("source")]) else {
    unreachable!()
  };
  ctx.instructions.clear();
  emit_call_expr(&mut ctx, &recursive_call).expect("loop-carried function value uses closure trampoline");
  assert!(
    !ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::CallIndirect { .. }))
  );
  assert!(
    ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::Call(0)))
  );
  assert!(
    !ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::Call(5)))
  );
}

/// A runtime spread has no static length, so WASM must reject it for a
/// fixed-arity proc instead of dropping the list. Native accepts the same
/// call, which is why this stays a codegen test rather than a core `:tests` entry.
#[test]
fn proc_spread_inlines_literals_and_rejects_runtime_lists() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(0, env);
  let spread = || Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("tests.wasm"));
  let literal = |items: &[f64]| {
    let mut xs = vec![Calcit::Proc(CalcitProc::List)];
    xs.extend(items.iter().map(|n| Calcit::Number(*n)));
    Calcit::from(xs)
  };
  let adds = |ctx: &WasmGenCtx| {
    ctx
      .instructions
      .iter()
      .filter(|instruction| matches!(instruction, Instruction::F64Add))
      .count()
  };

  // `&+ 1 & ([] 3)` inlines the literal as the second argument.
  emit_call_spread_args_as_regular(&mut ctx, &CalcitProc::NativeAdd, &[Calcit::Number(1.0), spread(), literal(&[3.0])])
    .expect("literal spread after an explicit argument");
  assert_eq!(adds(&ctx), 1);

  // `&+ & ([] 1) & ([] 3)` accepts several literal spreads.
  ctx.instructions.clear();
  emit_call_spread_args_as_regular(
    &mut ctx,
    &CalcitProc::NativeAdd,
    &[spread(), literal(&[1.0]), spread(), literal(&[3.0])],
  )
  .expect("two literal spreads");
  assert_eq!(adds(&ctx), 1);

  // `&+ & ([]) 1 3` keeps arguments after a spread.
  ctx.instructions.clear();
  emit_call_spread_args_as_regular(
    &mut ctx,
    &CalcitProc::NativeAdd,
    &[spread(), literal(&[]), Calcit::Number(1.0), Calcit::Number(3.0)],
  )
  .expect("arguments after an empty literal spread");
  assert_eq!(adds(&ctx), 1);

  // `&+ 1 & xs` with a runtime list has no fixed arity.
  let runtime = Calcit::Symbol {
    sym: Arc::from("xs"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.wasm"),
      at_def: Arc::from("caller"),
    }),
    location: None,
  };
  for proc in [CalcitProc::NativeAdd, CalcitProc::NativeListConcat] {
    // `&list:concat` lowers a trailing runtime spread, but not one followed by more arguments.
    let args = if proc == CalcitProc::NativeListConcat {
      vec![spread(), runtime.clone(), literal(&[1.0])]
    } else {
      vec![Calcit::Number(1.0), spread(), runtime.clone()]
    };
    let error = emit_call_spread_args_as_regular(&mut ctx, &proc, &args).expect_err("runtime spread into a fixed-arity proc");
    assert!(error.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{error}");
    assert!(
      error.contains(&format!("cannot spread a runtime list into proc `{proc}`")),
      "{error}"
    );
  }

  let error = emit_call_spread_args_as_regular(&mut ctx, &CalcitProc::NativeAdd, &[Calcit::Number(1.0), spread()])
    .expect_err("missing spread list");
  assert!(error.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{error}");
  assert!(error.contains("expects a list after `&`"), "{error}");

  // `&+ & ([] 2 & ([] 3))`: preprocessing turns the inner literal into
  // `(&call-spread [] 2 & ([] 3))`, which is still a literal spread.
  ctx.instructions.clear();
  let nested = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from("tests.wasm")),
    Calcit::Proc(CalcitProc::List),
    Calcit::Number(2.0),
    spread(),
    literal(&[3.0]),
  ]);
  emit_call_spread_args_as_regular(&mut ctx, &CalcitProc::NativeAdd, &[spread(), nested]).expect("nested literal spread");
  assert_eq!(adds(&ctx), 1);
}

/// Guard compiler-side body expansion, not finite nested argument evaluation.
#[test]
fn anonymous_method_expansion_guard_is_scoped_to_the_body() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(0, env);
  let closure = InlineClosure {
    params: vec!["argument".to_owned()],
    required: 1,
    rest: false,
    option_types: vec![],
    body: vec![Calcit::Number(7.0)],
    captured_locals: HashMap::new(),
    captured_local_types: HashMap::new(),
    captured_closures: HashMap::new(),
    ..InlineClosure::default()
  };
  ctx.specialization_stack.push("method:test".to_owned());
  let error = emit_inline_closure_call(&mut ctx, &closure, &[Calcit::Number(42.0)], Some("method:test"))
    .expect_err("recursive body expansion must be rejected");
  assert!(error.starts_with("E_WASM_CALL_SPECIALIZATION: recursive specialization"));
  assert_eq!(ctx.specialization_stack, ["method:test"]);
  assert!(matches!(ctx.instructions.first(), Some(Instruction::F64Const(value)) if f64::from(*value) == 42.0));
  assert!(
    !ctx
      .instructions
      .iter()
      .any(|op| matches!(op, Instruction::F64Const(value) if f64::from(*value) == 7.0))
  );
  ctx.specialization_stack.clear();
  emit_inline_closure_call(&mut ctx, &closure, &[Calcit::Number(42.0)], Some("method:test"))
    .expect("a nonrecursive body must still compile");
  assert!(ctx.specialization_stack.is_empty());
}

/// A literal spread into a local function lowers to a plain call only for an
/// inline lambda accepting the expanded argument count; the plain call binds
/// `?` / `&` parameters like native (#1964). A function-table-backed local
/// traps: a declared Fn type is not proof, since a rest-parameter function is
/// accepted where a fixed Fn type is declared.
#[test]
fn local_spread_call_requires_inline_lambda() {
  let fn_type = |arg_types: Vec<Arc<CalcitTypeAnnotation>>, rest: bool| {
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: Arc::new(CalcitTypeAnnotation::Dynamic),
      fn_kind: SchemaKind::Fn,
      rest_type: rest.then(|| Arc::new(CalcitTypeAnnotation::Dynamic)),
      features: Arc::new(Default::default()),
      runtime_arity: None,
    })))
  };
  let local = |type_info: Arc<CalcitTypeAnnotation>| CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("f")),
    sym: Arc::from("f"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.wasm"),
      at_def: Arc::from("caller"),
    }),
    location: None,
    type_info,
  };
  let dynamic_type = || Arc::new(CalcitTypeAnnotation::Dynamic);
  let fixed_type = || fn_type(vec![dynamic_type(), dynamic_type()], false);

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::from([("list".to_string(), 1)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(0, env);
  let list_literal = |items: &[f64]| {
    let mut nodes = vec![Calcit::Proc(CalcitProc::List)];
    nodes.extend(items.iter().map(|item| Calcit::Number(*item)));
    Calcit::from(nodes)
  };
  let literal = list_literal(&[1.0, 2.0]);
  let spread_call = |ctx: &mut WasmGenCtx, callee: CalcitLocal, spread: &Calcit| {
    ctx.instructions.clear();
    let call = [
      Calcit::Local(callee),
      Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("tests.wasm")),
      spread.clone(),
    ];
    emit_call_spread(ctx, &call).expect("spread call to a local");
  };
  let assert_traps = |ctx: &mut WasmGenCtx, callee: CalcitLocal| {
    spread_call(ctx, callee, &literal);
    assert!(matches!(ctx.instructions.as_slice(), [Instruction::Unreachable]));
  };

  // Function-table-backed locals trap whatever their declared type says,
  // including a fixed two-argument Fn type.
  for type_info in [
    fixed_type(),
    fn_type(vec![dynamic_type()], true),
    fn_type(
      vec![
        dynamic_type(),
        Arc::new(CalcitTypeAnnotation::Nullable(
          dynamic_type(),
          calcit_core::calcit::NullableOrigin::Inferred,
        )),
      ],
      false,
    ),
    dynamic_type(),
  ] {
    assert_traps(&mut ctx, local(type_info));
  }

  // An inline lambda declared as `fn (a & xs)` lowers to an inline call that
  // packs the two trailing arguments into a rest list.
  ctx.lambda_locals.insert(
    "f".to_string(),
    Arc::new(InlineClosure {
      params: vec!["a".to_string(), "xs".to_string()],
      required: 1,
      rest: true,
      option_types: vec![],
      body: vec![Calcit::Number(0.0)],
      captured_locals: HashMap::new(),
      captured_local_types: HashMap::new(),
      captured_closures: HashMap::new(),
      ..InlineClosure::default()
    }),
  );
  spread_call(&mut ctx, local(fixed_type()), &list_literal(&[5.0, 6.0, 7.0]));
  assert!(
    ctx
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, Instruction::I32Const(2))),
    "rest list stores its item count"
  );
  assert!(!matches!(ctx.instructions.as_slice(), [Instruction::Unreachable]));
  // Without the required argument the spread call still traps.
  spread_call(&mut ctx, local(fixed_type()), &list_literal(&[]));
  assert!(matches!(ctx.instructions.as_slice(), [Instruction::Unreachable]));
}

fn declaration(head: CalcitSyntax) -> Calcit {
  let items = [Calcit::Syntax(head, Arc::from("dependency.ns"))];
  Calcit::List(Arc::new(CalcitList::from(&items[..])))
}

fn component_export_runtime<'a>(
  list_codecs: &'a BTreeMap<ComponentAbiType, super::ComponentListCodec>,
  struct_codecs: &'a BTreeMap<ComponentAbiType, super::ComponentStructCodec>,
  variant_codecs: &'a BTreeMap<ComponentAbiType, super::ComponentVariantCodec>,
  drop_indices: &'a BTreeMap<ComponentAbiType, u32>,
) -> ComponentExportRuntime<'a> {
  ComponentExportRuntime {
    codecs: ComponentValueCodecs {
      str_new_index: 10,
      buffer_new_index: 11,
      arena_alloc_index: 40,
      cabi_realloc_index: 30,
      enum_load_payload_index: 44,
      option_from_niche_ptr_index: 45,
      option_to_niche_ptr_index: 46,
      box_scalar_by_tag_index: None,
      boxed_extract_scalar_by_tag_index: None,
      enum_layouts: Box::leak(Box::new(super::EnumLayouts::default())),
      list_codecs,
      struct_codecs,
      tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
      variant_codecs,
    },
    cabi_free_index: 29,
    drop_indices,
    turn_enter_index: 41,
    turn_exit_index: 42,
    rewind_to_mark_index: 43,
    comp_globals: super::WasmGlobalLayout::compute(0, true)
      .component
      .expect("component layout must include component globals"),
    active_turns_global: super::WasmGlobalLayout::compute(0, true).active_turns,
    pers_needs_compact_global: None,
  }
}

fn enum_definition(name: &str, generics: Vec<Arc<str>>, variants: Vec<(&str, Vec<CalcitTypeAnnotation>)>) -> Arc<CalcitEnumDef> {
  let fields = variants.iter().map(|(tag, _)| EdnTag::new(*tag)).collect::<Vec<_>>();
  let values = variants
    .iter()
    .map(|(_, payload)| {
      Calcit::List(Arc::new(CalcitList::Vector(
        payload.iter().map(CalcitTypeAnnotation::to_calcit).collect(),
      )))
    })
    .collect::<Vec<_>>();
  let prototype = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from(format!("app.main/{name}"))),
      name: EdnTag::new(name),
      fields: Arc::new(fields),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit_core::calcit::DYNAMIC_TYPE.clone(); values.len()]),
      generics: Arc::new(generics),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    values,
  );
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("valid test Enum declaration"))
}

#[test]
fn builtin_scalar_and_component_tags_are_available_without_source_literals() {
  let tags = super::collect_all_tags_from(&[], None, None, &[]);
  for tag in ["none", "some", "ok", "err", "number", "bool", "nil", "unit"] {
    assert!(tags.contains_key(tag), "missing built-in runtime tag {tag}");
  }
}

#[test]
fn typed_edn_shape_registers_nominal_struct_tags() {
  let nominal = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.main/Job")),
    name: EdnTag::new("Job"),
    fields: Arc::new(vec![EdnTag::new("count")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Int32))]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let shape =
    calcit_core::calcit::data_shape::DataShapeGraph::build(&CalcitTypeAnnotation::Struct(nominal, Arc::new(vec![])), "app.main")
      .expect("derive Struct shape")
      .into_calcit_handle();
  let mut tags = vec![];
  super::collect_tags_from_expr(&shape, &mut tags);
  assert!(tags.iter().any(|tag| tag == "Job"));
  assert!(tags.iter().any(|tag| tag == "count"));
}

#[test]
fn typed_edn_parser_literals_include_inlined_top_level_values() {
  let value_imports = HashMap::from([(String::from("app.main/parsed"), declaration(CalcitSyntax::TryParseCirruEdnAs))]);
  let tag_index = HashMap::from([(String::from("string"), 1)]);
  let (pool, _, _) = build_string_pool(&[], &value_imports, &tag_index, WasmTarget::Wasi);
  for literal in ["nil", "true", "false", "E_WASM_EDN_SYNTAX: invalid Cirru EDN scalar"] {
    assert!(pool.contains_key(literal), "missing typed parser literal {literal}");
  }
}

#[test]
fn extraction_failure_rejects_target_and_explicit_dependency_export() {
  let ordinary_dependency = declaration(CalcitSyntax::Defn);
  let explicit_dependency_export = declaration(CalcitSyntax::DefWasmExport);

  assert!(must_reject_extraction_failure("target.ns", "target.ns", &ordinary_dependency));
  assert!(must_reject_extraction_failure(
    "target.ns",
    "dependency.ns",
    &explicit_dependency_export
  ));
  assert!(!must_reject_extraction_failure("target.ns", "dependency.ns", &ordinary_dependency));
}

#[test]
fn wasm_target_parser_is_explicit_and_stable() {
  assert_eq!(WasmTarget::from_str("core"), Ok(WasmTarget::Core));
  assert_eq!(WasmTarget::from_str("wasi"), Ok(WasmTarget::Wasi));
  assert!(WasmTarget::from_str("browser").unwrap_err().starts_with("E_WASM_TARGET:"));
}

#[test]
fn wasm_boundary_parser_is_explicit_and_stable() {
  assert_eq!(WasmBoundary::from_str("native"), Ok(WasmBoundary::Native));
  assert_eq!(WasmBoundary::from_str("component"), Ok(WasmBoundary::Component));
  assert!(WasmBoundary::from_str("wit").unwrap_err().starts_with("E_WASM_BOUNDARY:"));
}

#[test]
fn wasi_file_effects_require_stackful_command_for_read_write_and_directory_calls() {
  let fs_path = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(vec![])));
  let read = Calcit::Method(Arc::from("read-text"), MethodKind::Invoke(fs_path.clone()));
  let retired_write = Calcit::Method(Arc::from("write-text"), MethodKind::Invoke(fs_path.clone()));
  let write_effect = Calcit::Method(Arc::from("write-text!"), MethodKind::Invoke(fs_path.clone()));
  let directory = Calcit::Method(Arc::from("read-dir"), MethodKind::Invoke(fs_path));
  assert!(expr_uses_wasi_file(&Calcit::from(vec![read])));
  assert!(expr_uses_wasi_file(&Calcit::from(vec![Calcit::from(vec![write_effect.clone()])])));
  assert!(expr_uses_wasi_file(&write_effect));
  assert!(
    !expr_uses_wasi_file(&retired_write),
    "the retired `.write-text` alias no longer reaches the filesystem effect"
  );
  assert!(expr_uses_wasi_file(&Calcit::Proc(CalcitProc::NativeFsReadText)));
  assert!(expr_uses_wasi_file(&Calcit::Proc(CalcitProc::NativeFsWriteText)));
  assert!(!expr_uses_wasi_file(&Calcit::Proc(CalcitProc::NativeFsReadDir)));
  assert!(!expr_uses_wasi_file(&directory));
  assert!(expr_uses_wasi_read_dir(&Calcit::Proc(CalcitProc::NativeFsReadDir)));
  assert!(expr_uses_wasi_read_dir(&directory));
  assert!(!expr_uses_wasi_clocks(&Calcit::Proc(CalcitProc::NativeWaitMs)));
  assert!(expr_uses_wasi_wait(&Calcit::Proc(CalcitProc::NativeWaitMs)));
  assert!(expr_uses_wasi_clocks(&Calcit::Proc(CalcitProc::UnixTimeMs)));
  assert!(expr_uses_wasi_clocks(&Calcit::Proc(CalcitProc::MonotonicTimeMs)));
}

#[test]
fn wasi_http_env_reachability_and_imports_are_selective() {
  let core_get_env = Calcit::Import(CalcitImport {
    ns: Arc::from("calcit.core"),
    def: Arc::from("get-env"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("app.main"),
    }),
    def_id: None,
  });
  let core_get_args = Calcit::Import(CalcitImport {
    ns: Arc::from("calcit.core"),
    def: Arc::from("get-args"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("app.main"),
    }),
    def_id: None,
  });
  assert!(expr_uses_wasi_env(&Calcit::Proc(CalcitProc::GetEnv)));
  assert!(expr_uses_wasi_env(&core_get_env));
  assert!(expr_uses_wasi_env(&Calcit::from(vec![core_get_env, Calcit::new_str("APP_MODE")])));
  assert!(!expr_uses_wasi_env(&Calcit::Proc(CalcitProc::GetArgs)));
  assert!(!expr_uses_wasi_env(&core_get_args));

  let without_env = super::http_proxy::wasi_http_proxy_imports(false, false, false, false);
  assert!(
    !without_env
      .iter()
      .any(|imp| imp.module == "wasi:cli/environment@0.2.12" && imp.name == "get-environment"),
    "imports without env must omit wasi:cli/environment@0.2.12"
  );

  let with_env = super::http_proxy::wasi_http_proxy_imports(false, false, false, true);
  assert!(
    with_env.iter().any(|imp| {
      imp.module == "wasi:cli/environment@0.2.12"
        && imp.name == "get-environment"
        && imp.params == vec![ValType::I32]
        && imp.results.is_empty()
    }),
    "imports with env must register wasi:cli/environment@0.2.12 get-environment"
  );
}

#[test]
fn wasi_03_filesystem_preopen_imports_match_pinned_command_wit() {
  let mut imports = wasi_component_file_imports();
  imports.extend(wasi_component_read_dir_imports());
  let fns = vec![
    CompiledFn {
      export_name: Some("cabi_realloc".into()),
      params: vec![ValType::I32; 4],
      results: vec![ValType::I32],
      locals: vec![],
      instructions: vec![Instruction::I32Const(32)],
    },
    CompiledFn {
      export_name: Some("cabi_free".into()),
      params: vec![ValType::I32; 2],
      results: vec![],
      locals: vec![],
      instructions: vec![],
    },
    CompiledFn {
      export_name: Some("wasi:cli/run@0.3.1#run".into()),
      params: vec![],
      results: vec![ValType::I32],
      locals: vec![],
      instructions: vec![Instruction::I32Const(0)],
    },
  ];
  let core = build_wasm_module(
    &fns,
    &imports,
    16,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(16, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid core module");
  calcit_bindgen::package_wasi_command(&core).expect("pinned WASI 0.3.1 WIT accepts filesystem imports");
}

#[test]
fn wasi_03_route_path_enforces_guest_preopen_boundaries() {
  let mut route_fn = build_wasi_component_route_path_fn();
  route_fn.export_name = Some("route".into());
  let bytes = build_wasm_module(
    &[route_fn],
    &[],
    16384,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(16384, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid route helper module");
  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid route helper");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate route helper");
  let memory = instance.get_memory(&mut store, "memory").expect("module memory");
  let route = instance
    .get_typed_func::<(i32, i32, i32), i32>(&mut store, "route")
    .expect("route function");
  for (path, name, expected) in [
    ("workspace/input.cirru", "/workspace", 10),
    ("workspace/input.cirru", ".", 0),
    ("workspace/input.cirru", "/", 0),
    ("workspace2/input.cirru", "/workspace", -1),
    ("workspace", "/workspace", -1),
    ("/workspace/input.cirru", "/workspace", -1),
    ("workspace/../input.cirru", "/workspace", -1),
    ("workspace/a..b", "/workspace", 10),
    ("workspace/\0file", "/workspace", -1),
    ("项目/input.cirru", "/项目", 7),
    ("workspace/input.cirru", "", -1),
  ] {
    memory
      .write(&mut store, 64, &(path.len() as f64).to_le_bytes())
      .expect("path length");
    memory.write(&mut store, 72, path.as_bytes()).expect("path bytes");
    memory.write(&mut store, 8192, name.as_bytes()).expect("preopen name");
    assert_eq!(
      route.call(&mut store, (64, 8192, name.len() as i32)).expect("route call"),
      expected,
      "path={path:?}, preopen={name:?}"
    );
  }
}

#[test]
fn wasi_03_select_preopen_releases_unselected_resources() {
  #[derive(Default)]
  struct HostState {
    directories: Vec<(i32, String)>,
    dropped: Vec<i32>,
    freed: Vec<(i32, i32)>,
  }
  let imports = vec![
    HostImport {
      module: "test".into(),
      name: "get-directories".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "test".into(),
      name: "drop-descriptor".into(),
      params: vec![ValType::I32],
      results: vec![],
    },
    HostImport {
      module: "test".into(),
      name: "free".into(),
      params: vec![ValType::I32; 2],
      results: vec![],
    },
  ];
  let route = build_wasi_component_route_path_fn();
  let mut select = build_wasi_component_select_preopen_fn(0, 1, 2, 3);
  select.export_name = Some("select".into());
  let bytes = build_wasm_module(
    &[route, select],
    &imports,
    16384,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(16384, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid preopen selector module");
  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid preopen selector");
  let mut store = Store::new(&engine, HostState::default());
  let get_directories = Func::wrap(&mut store, |mut caller: Caller<'_, HostState>, retptr: i32| {
    let directories = caller.data().directories.clone();
    let memory = caller.get_export("memory").expect("memory export").into_memory().expect("memory");
    let mut name_ptr = 8192usize;
    for (index, (handle, name)) in directories.iter().enumerate() {
      let entry = 4096 + index * 12;
      memory.write(&mut caller, entry, &handle.to_le_bytes()).expect("descriptor handle");
      memory
        .write(&mut caller, entry + 4, &(name_ptr as i32).to_le_bytes())
        .expect("name pointer");
      memory
        .write(&mut caller, entry + 8, &(name.len() as i32).to_le_bytes())
        .expect("name length");
      memory.write(&mut caller, name_ptr, name.as_bytes()).expect("name bytes");
      name_ptr += name.len().max(1);
    }
    let result = retptr as usize;
    let list_ptr: i32 = if directories.is_empty() { 0 } else { 4096 };
    memory.write(&mut caller, result, &list_ptr.to_le_bytes()).expect("list pointer");
    memory
      .write(&mut caller, result + 4, &(directories.len() as i32).to_le_bytes())
      .expect("list length");
  });
  let drop_descriptor = Func::wrap(&mut store, |mut caller: Caller<'_, HostState>, descriptor: i32| {
    caller.data_mut().dropped.push(descriptor);
  });
  let free = Func::wrap(&mut store, |mut caller: Caller<'_, HostState>, ptr: i32, len: i32| {
    caller.data_mut().freed.push((ptr, len));
  });
  let instance = Instance::new(
    &mut store,
    &module,
    &[Extern::Func(get_directories), Extern::Func(drop_descriptor), Extern::Func(free)],
  )
  .expect("instantiate selector");
  let memory = instance.get_memory(&mut store, "memory").expect("module memory");
  let select = instance
    .get_typed_func::<(i32, i32), i32>(&mut store, "select")
    .expect("select function");

  store.data_mut().directories = vec![(11, ".".into()), (22, "/workspace".into()), (33, "/workspace2".into())];
  let path = "workspace/input.cirru";
  memory
    .write(&mut store, 64, &(path.len() as f64).to_le_bytes())
    .expect("path length");
  memory.write(&mut store, 72, path.as_bytes()).expect("path bytes");
  assert_eq!(select.call(&mut store, (64, 2048)).expect("select preopen"), 1);
  let output = &memory.data(&store)[2048..2060];
  assert_eq!(i32::from_le_bytes(output[0..4].try_into().unwrap()), 22);
  assert_eq!(i32::from_le_bytes(output[4..8].try_into().unwrap()), 82);
  assert_eq!(i32::from_le_bytes(output[8..12].try_into().unwrap()), 11);
  assert_eq!(store.data().dropped, [11, 33]);
  assert_eq!(store.data().freed.len(), 4, "all names and the list must be freed");

  store.data_mut().dropped.clear();
  store.data_mut().freed.clear();
  let invalid = "workspace/../secret";
  memory
    .write(&mut store, 64, &(invalid.len() as f64).to_le_bytes())
    .expect("path length");
  memory.write(&mut store, 72, invalid.as_bytes()).expect("path bytes");
  assert_eq!(select.call(&mut store, (64, 2048)).expect("reject invalid path"), 0);
  assert_eq!(store.data().dropped, [11, 22, 33]);
  assert_eq!(store.data().freed.len(), 4);
  assert_eq!(&memory.data(&store)[2048..2060], &[0; 12]);

  store.data_mut().dropped.clear();
  store.data_mut().freed.clear();
  store.data_mut().directories = (0..65).map(|index| (index, ".".into())).collect();
  assert_eq!(select.call(&mut store, (64, 2048)).expect("reject oversized table"), 0);
  assert_eq!(store.data().dropped.len(), 65);
  assert_eq!(store.data().freed.len(), 66);

  store.data_mut().dropped.clear();
  store.data_mut().freed.clear();
  store.data_mut().directories.clear();
  assert_eq!(select.call(&mut store, (64, 2048)).expect("reject empty preopens"), 0);
  assert!(store.data().dropped.is_empty());
  assert_eq!(store.data().freed, [(0, 0)]);
  assert_eq!(&memory.data(&store)[2048..2060], &[0; 12]);
}

#[test]
fn wasi_03_select_preopen_runs_with_real_wasmtime_host() {
  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let host = tempfile::tempdir().expect("host directory");
  let output = tempfile::tempdir().expect("Component output directory");
  for (path, should_succeed) in [("workspace/input.cirru", true), ("other/input.cirru", false)] {
    let imports = vec![
      HostImport {
        module: "wasi:filesystem/preopens@0.3.1".into(),
        name: "get-directories".into(),
        params: vec![ValType::I32],
        results: vec![],
      },
      HostImport {
        module: "wasi:filesystem/types@0.3.1".into(),
        name: "[resource-drop]descriptor".into(),
        params: vec![ValType::I32],
        results: vec![],
      },
    ];
    let global_layout = WasmGlobalLayout::compute(0, true);
    let comp = global_layout.component.expect("component layout must exist");
    let mut free = build_cabi_free_fn(comp);
    free.export_name = Some("cabi_free".into());
    let mut realloc = build_cabi_realloc_fn(2, comp);
    realloc.export_name = Some("cabi_realloc".into());
    let run = CompiledFn {
      export_name: Some("wasi:cli/run@0.3.1#run".into()),
      params: vec![],
      results: vec![ValType::I32],
      locals: vec![],
      instructions: vec![
        Instruction::I32Const(HEAP_BASE),
        Instruction::I32Const(2048),
        Instruction::Call(5),
        Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
        Instruction::I32Const(2048),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::Call(1),
        Instruction::I32Const(0),
        Instruction::Else,
        Instruction::I32Const(1),
        Instruction::End,
      ],
    };
    let mut string_data = (path.len() as f64).to_le_bytes().to_vec();
    string_data.extend_from_slice(path.as_bytes());
    let heap_start = HEAP_BASE + ((string_data.len() + 7) & !7) as i32;
    let core = build_wasm_module(
      &[
        free,
        realloc,
        build_wasi_component_route_path_fn(),
        build_wasi_component_select_preopen_fn(0, 1, 2, 4),
        run,
      ],
      &imports,
      heap_start,
      &string_data,
      &[],
      1,
      ModuleFunctionLayout {
        number_format_fn_count: 0,
        math_ops_fn_count: 0,
        memory_layout: WasmMemoryLayout::compute(heap_start, 0),
        global_layout,
        function_names: vec![],
        prune_unused_imports: false,
      },
    )
    .expect("valid core command");
    let component = calcit_bindgen::package_wasi_command(&core).expect("package real preopen command");
    let module = output.path().join("program.wasm");
    fs::write(&module, component).expect("write test Component");
    let result = Command::new(&cli)
      .args(["run", "-S", "p3", "--dir"])
      .arg(format!("{}::/workspace", host.path().display()))
      .arg(&module)
      .output()
      .expect("run WASI 0.3 preopen command");
    assert_eq!(
      result.status.success(),
      should_succeed,
      "path {path:?}: {}",
      String::from_utf8_lossy(&result.stderr)
    );
  }
}

#[test]
fn wasi_03_async_open_at_runs_with_real_wasmtime_host() {
  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let host = tempfile::tempdir().expect("host directory");
  fs::write(host.path().join("input.cirru"), "hello").expect("host input file");
  let output = tempfile::tempdir().expect("Component output directory");
  for (path, should_succeed) in [
    ("workspace/input.cirru", true),
    ("workspace/missing.cirru", false),
    ("other/input.cirru", false),
    ("workspace/../input.cirru", false),
  ] {
    let mut imports = vec![
      HostImport {
        module: "wasi:filesystem/preopens@0.3.1".into(),
        name: "get-directories".into(),
        params: vec![ValType::I32],
        results: vec![],
      },
      HostImport {
        module: "wasi:filesystem/types@0.3.1".into(),
        name: "[resource-drop]descriptor".into(),
        params: vec![ValType::I32],
        results: vec![],
      },
      HostImport {
        module: "wasi:filesystem/types@0.3.1".into(),
        name: "[async-lower][method]descriptor.open-at".into(),
        params: vec![ValType::I32; 2],
        results: vec![ValType::I32],
      },
    ];
    let canonical = super::register_component_async_canonical_imports(&mut imports);
    let task_return = imports.len() as u32;
    imports.push(HostImport {
      module: "[export]wasi:cli/run@0.3.1".into(),
      name: "[task-return]run".into(),
      params: vec![ValType::I32],
      results: vec![],
    });
    let free_index = imports.len() as u32;
    let global_layout = WasmGlobalLayout::compute(0, true);
    let comp = global_layout.component.expect("component layout must exist");
    let mut free = build_cabi_free_fn(comp);
    free.export_name = Some("cabi_free".into());
    let mut realloc = build_cabi_realloc_fn(free_index, comp);
    realloc.export_name = Some("cabi_realloc".into());
    let open_index = free_index + 4;
    let instructions = vec![
      Instruction::I32Const(HEAP_BASE),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::I32Const(2048),
      Instruction::Call(open_index),
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::I32Const(2048),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::Call(1),
      Instruction::I32Const(0),
      Instruction::Call(task_return),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::Call(task_return),
      Instruction::End,
    ];
    let run = CompiledFn {
      export_name: Some("[async-lift-stackful]wasi:cli/run@0.3.1#run".into()),
      params: vec![],
      results: vec![],
      locals: vec![],
      instructions,
    };
    let mut string_data = (path.len() as f64).to_le_bytes().to_vec();
    string_data.extend_from_slice(path.as_bytes());
    let heap_start = HEAP_BASE + ((string_data.len() + 7) & !7) as i32;
    let core = build_wasm_module(
      &[
        free,
        realloc,
        build_wasi_component_route_path_fn(),
        build_wasi_component_select_preopen_fn(0, 1, free_index, free_index + 2),
        build_wasi_component_open_at_fn(free_index + 3, 2, 1, free_index, free_index + 1, &canonical),
        run,
      ],
      &imports,
      heap_start,
      &string_data,
      &[],
      1,
      ModuleFunctionLayout {
        number_format_fn_count: 0,
        math_ops_fn_count: 0,
        memory_layout: WasmMemoryLayout::compute(heap_start, 0),
        global_layout,
        function_names: vec![],
        prune_unused_imports: false,
      },
    )
    .expect("valid async open-at core command");
    let component = calcit_bindgen::package_wasi_command(&core).expect("package async open-at command");
    let module = output.path().join("open-at.wasm");
    fs::write(&module, component).expect("write async open-at Component");
    let result = Command::new(&cli)
      .args(["run", "-S", "p3", "-W", "component-model-async-stackful=y", "--dir"])
      .arg(format!("{}::/workspace", host.path().display()))
      .arg(&module)
      .output()
      .expect("run WASI 0.3 open-at command");
    assert!(
      result.stderr.is_empty(),
      "unexpected host trap for {path:?}: {}",
      String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
      result.status.success(),
      should_succeed,
      "path {path:?}: {}",
      String::from_utf8_lossy(&result.stderr)
    );
  }
}

#[test]
fn wasi_03_read_stream_runs_with_real_wasmtime_host() {
  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let host = tempfile::tempdir().expect("host directory");
  fs::write(host.path().join("input.cirru"), "hello").expect("host input file");
  let output = tempfile::tempdir().expect("Component output directory");
  let mut imports = wasi_component_file_imports();
  let canonical = super::register_component_async_canonical_imports(&mut imports);
  let task_return = imports.len() as u32;
  imports.push(HostImport {
    module: "[export]wasi:cli/run@0.3.1".into(),
    name: "[task-return]run".into(),
    params: vec![ValType::I32],
    results: vec![],
  });
  let import_indices = index_host_imports(&imports);
  let descriptor_module = "wasi:filesystem/types@0.3.1";
  let import = |name: &str| {
    *import_indices
      .get(&(descriptor_module.into(), name.into()))
      .expect("filesystem import")
  };
  let free_index = imports.len() as u32;
  let global_layout = WasmGlobalLayout::compute(0, true);
  let comp = global_layout.component.expect("component layout must exist");
  let mut free = build_cabi_free_fn(comp);
  free.export_name = Some("cabi_free".into());
  let mut realloc = build_cabi_realloc_fn(free_index, comp);
  realloc.export_name = Some("cabi_realloc".into());
  let open_index = free_index + 4;
  let run = CompiledFn {
    export_name: Some("[async-lift-stackful]wasi:cli/run@0.3.1#run".into()),
    params: vec![],
    results: vec![],
    locals: vec![ValType::I32; 5],
    instructions: vec![
      Instruction::I32Const(HEAP_BASE),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::I32Const(2048),
      Instruction::Call(open_index),
      Instruction::I32Eqz,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::Call(task_return),
      Instruction::Return,
      Instruction::End,
      Instruction::I32Const(2048),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::I64Const(0),
      Instruction::I32Const(1024),
      Instruction::Call(import("[method]descriptor.read-via-stream")),
      Instruction::I32Const(1024),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::LocalSet(0),
      Instruction::I32Const(1028),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::LocalSet(1),
      Instruction::LocalGet(0),
      Instruction::I32Const(4096),
      Instruction::I32Const(16),
      Instruction::Call(import("[async-lower][stream-read-0][method]descriptor.read-via-stream")),
      Instruction::LocalSet(2),
      Instruction::LocalGet(0),
      Instruction::I32Const(4104),
      Instruction::I32Const(16),
      Instruction::Call(import("[async-lower][stream-read-0][method]descriptor.read-via-stream")),
      Instruction::LocalSet(3),
      Instruction::LocalGet(0),
      Instruction::Call(import("[stream-drop-readable-0][method]descriptor.read-via-stream")),
      Instruction::LocalGet(1),
      Instruction::I32Const(3072),
      Instruction::Call(import("[future-read-1][method]descriptor.read-via-stream")),
      Instruction::LocalSet(4),
      Instruction::LocalGet(1),
      Instruction::Call(import("[future-drop-readable-1][method]descriptor.read-via-stream")),
      Instruction::I32Const(2048),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::Call(import("[resource-drop]descriptor")),
      Instruction::LocalGet(2),
      Instruction::I32Const(80),
      Instruction::I32Eq,
      Instruction::LocalGet(3),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalGet(4),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Const(3072),
      Instruction::I32Load8U(super::mem_arg_byte(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Const(4096),
      Instruction::I32Load(super::mem_arg_i32(0)),
      Instruction::I32Const(0x6c6c6568),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::I32Const(4100),
      Instruction::I32Load8U(super::mem_arg_byte(0)),
      Instruction::I32Const(b'o' as i32),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(wasm_encoder::BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::Call(task_return),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::Call(task_return),
      Instruction::End,
    ],
  };
  let mut string_data = ("workspace/input.cirru".len() as f64).to_le_bytes().to_vec();
  string_data.extend_from_slice(b"workspace/input.cirru");
  let heap_start = HEAP_BASE + ((string_data.len() + 7) & !7) as i32;
  let core = build_wasm_module(
    &[
      free,
      realloc,
      build_wasi_component_route_path_fn(),
      build_wasi_component_select_preopen_fn(
        *import_indices
          .get(&("wasi:filesystem/preopens@0.3.1".into(), "get-directories".into()))
          .expect("preopen import"),
        import("[resource-drop]descriptor"),
        free_index,
        free_index + 2,
      ),
      build_wasi_component_open_at_fn(
        free_index + 3,
        import("[async-lower][method]descriptor.open-at"),
        import("[resource-drop]descriptor"),
        free_index,
        free_index + 1,
        &canonical,
      ),
      run,
    ],
    &imports,
    heap_start,
    &string_data,
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(heap_start, 0),
      global_layout,
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid file stream core command");
  let component = calcit_bindgen::package_wasi_command(&core).expect("package file stream command");
  let module = output.path().join("read-stream.wasm");
  fs::write(&module, component).expect("write file stream Component");
  let result = Command::new(&cli)
    .args([
      "run",
      "-S",
      "p3",
      "-W",
      "component-model-async-stackful=y",
      "-W",
      "component-model-more-async-builtins=y",
      "--dir",
    ])
    .arg(format!("{}::/workspace", host.path().display()))
    .arg(&module)
    .output()
    .expect("run WASI 0.3 file stream command");
  assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
}

#[test]
fn wasi_03_bounded_read_bytes_runs_with_real_wasmtime_host() {
  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let host = tempfile::tempdir().expect("host directory");
  fs::write(host.path().join("short.cirru"), "hello").expect("short input");
  fs::write(host.path().join("large.cirru"), vec![b'a'; 128 * 1024]).expect("multi-chunk input");
  fs::write(host.path().join("empty.cirru"), []).expect("empty input");
  fs::write(host.path().join("limit.cirru"), vec![b'e'; 4 * 1024 * 1024]).expect("boundary input");
  fs::write(host.path().join("oversized.cirru"), vec![b'x'; 4 * 1024 * 1024 + 1]).expect("oversized input");
  let output = tempfile::tempdir().expect("Component output directory");
  for (path, expected_len, expected_first) in [
    ("workspace/short.cirru", Some(5), Some(b'h')),
    ("workspace/large.cirru", Some(128 * 1024), Some(b'a')),
    ("workspace/empty.cirru", Some(0), None),
    ("workspace/limit.cirru", Some(4 * 1024 * 1024), Some(b'e')),
    ("workspace/oversized.cirru", None, None),
    ("workspace/missing.cirru", None, None),
  ] {
    let mut imports = wasi_component_file_imports();
    let canonical = super::register_component_async_canonical_imports(&mut imports);
    let task_return = imports.len() as u32;
    imports.push(HostImport {
      module: "[export]wasi:cli/run@0.3.1".into(),
      name: "[task-return]run".into(),
      params: vec![ValType::I32],
      results: vec![],
    });
    let import_indices = index_host_imports(&imports);
    let import = |name: &str| {
      *import_indices
        .get(&("wasi:filesystem/types@0.3.1".into(), name.into()))
        .expect("filesystem import")
    };
    let free_index = imports.len() as u32;
    let global_layout = WasmGlobalLayout::compute(0, true);
    let comp = global_layout.component.expect("component layout must exist");
    let mut free = build_cabi_free_fn(comp);
    free.export_name = Some("cabi_free".into());
    let mut realloc = build_cabi_realloc_fn(free_index, comp);
    realloc.export_name = Some("cabi_realloc".into());
    let mut instructions = vec![
      Instruction::I32Const(HEAP_BASE),
      Instruction::I32Const(2048),
      Instruction::Call(free_index + 5),
      Instruction::LocalSet(0),
    ];
    if let Some(expected_len) = expected_len {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::If(wasm_encoder::BlockType::Empty),
        Instruction::I32Const(2052),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::I32Const(expected_len),
        Instruction::I32Eq,
        Instruction::LocalSet(1),
      ]);
      if let Some(expected_first) = expected_first {
        instructions.extend([
          Instruction::LocalGet(1),
          Instruction::I32Const(2048),
          Instruction::I32Load(super::mem_arg_i32(0)),
          Instruction::I32Load8U(super::mem_arg_byte(0)),
          Instruction::I32Const(expected_first as i32),
          Instruction::I32Eq,
          Instruction::I32And,
          Instruction::LocalSet(1),
        ]);
      }
      instructions.extend([
        Instruction::I32Const(2048),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::I32Const(4 * 1024 * 1024 + 1),
        Instruction::Call(free_index),
        Instruction::End,
      ]);
    } else {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::I32Eqz,
        Instruction::LocalSet(1),
        Instruction::LocalGet(0),
        Instruction::If(wasm_encoder::BlockType::Empty),
        Instruction::I32Const(2048),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::I32Const(4 * 1024 * 1024 + 1),
        Instruction::Call(free_index),
        Instruction::End,
      ]);
    }
    instructions.extend([
      Instruction::LocalGet(1),
      Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
      Instruction::I32Const(0),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::End,
      Instruction::Call(task_return),
    ]);
    let run = CompiledFn {
      export_name: Some("[async-lift-stackful]wasi:cli/run@0.3.1#run".into()),
      params: vec![],
      results: vec![],
      locals: vec![ValType::I32; 2],
      instructions,
    };
    let mut string_data = (path.len() as f64).to_le_bytes().to_vec();
    string_data.extend_from_slice(path.as_bytes());
    let heap_start = HEAP_BASE + ((string_data.len() + 7) & !7) as i32;
    let core = build_wasm_module(
      &[
        free,
        realloc,
        build_wasi_component_route_path_fn(),
        build_wasi_component_select_preopen_fn(
          *import_indices
            .get(&("wasi:filesystem/preopens@0.3.1".into(), "get-directories".into()))
            .expect("preopen import"),
          import("[resource-drop]descriptor"),
          free_index,
          free_index + 2,
        ),
        build_wasi_component_open_at_fn(
          free_index + 3,
          import("[async-lower][method]descriptor.open-at"),
          import("[resource-drop]descriptor"),
          free_index,
          free_index + 1,
          &canonical,
        ),
        build_wasi_component_read_bytes_fn(
          WasiComponentReadImports {
            source: super::runtime::WasiComponentReadSource::File {
              open: free_index + 4,
              descriptor_drop: import("[resource-drop]descriptor"),
            },
            read_via_stream: import("[method]descriptor.read-via-stream"),
            stream_read: import("[async-lower][stream-read-0][method]descriptor.read-via-stream"),
            stream_drop: import("[stream-drop-readable-0][method]descriptor.read-via-stream"),
            future_read: import("[future-read-1][method]descriptor.read-via-stream"),
            future_drop: import("[future-drop-readable-1][method]descriptor.read-via-stream"),
            free: free_index,
            realloc: free_index + 1,
          },
          &canonical,
        ),
        run,
      ],
      &imports,
      heap_start,
      &string_data,
      &[],
      1,
      ModuleFunctionLayout {
        number_format_fn_count: 0,
        math_ops_fn_count: 0,
        memory_layout: WasmMemoryLayout::compute(heap_start, 0),
        global_layout,
        function_names: vec![],
        prune_unused_imports: false,
      },
    )
    .expect("valid bounded file reader core command");
    let component = calcit_bindgen::package_wasi_command(&core).expect("package bounded file reader");
    let module = output.path().join("bounded-read.wasm");
    fs::write(&module, component).expect("write bounded file reader Component");
    let result = Command::new(&cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-async-stackful=y",
        "-W",
        "component-model-more-async-builtins=y",
        "--dir",
      ])
      .arg(format!("{}::/workspace", host.path().display()))
      .arg(&module)
      .output()
      .expect("run bounded file reader");
    assert!(
      result.status.success(),
      "path {path:?}: {}",
      String::from_utf8_lossy(&result.stderr)
    );
  }
}

#[test]
fn wasi_03_bounded_stdin_runs_with_real_wasmtime_host() {
  use std::io::Write;
  use std::process::Stdio;

  let Some(cli) = std::env::var_os("WASMTIME_CLI") else {
    return;
  };
  let output = tempfile::tempdir().expect("Component output directory");
  let mut imports = super::wasi_component_stdin_imports();
  let canonical = super::register_component_async_canonical_imports(&mut imports);
  let task_return = imports.len() as u32;
  imports.push(HostImport {
    module: "[export]wasi:cli/run@0.3.1".into(),
    name: "[task-return]run".into(),
    params: vec![ValType::I32],
    results: vec![],
  });
  let free_index = imports.len() as u32;
  for (name, data, expected_len) in [
    ("empty", vec![], Some(0)),
    ("unicode", "a😀中".as_bytes().to_vec(), Some(8)),
    ("chunks", vec![b'x'; 128 * 1024], Some(128 * 1024)),
    ("limit", vec![b'x'; 4 * 1024 * 1024], Some(4 * 1024 * 1024)),
    ("oversized", vec![b'x'; 4 * 1024 * 1024 + 1], None),
    ("host-error", vec![], None),
  ] {
    if name == "host-error" && !cfg!(unix) {
      continue;
    }
    let global_layout = WasmGlobalLayout::compute(0, true);
    let comp = global_layout.component.expect("component layout must exist");
    let mut free = build_cabi_free_fn(comp);
    free.export_name = Some("cabi_free".into());
    let mut realloc = build_cabi_realloc_fn(free_index, comp);
    realloc.export_name = Some("cabi_realloc".into());
    let mut instructions = vec![
      Instruction::I32Const(2048),
      Instruction::Call(free_index + 2),
      Instruction::LocalSet(0),
    ];
    if let Some(length) = expected_len {
      instructions.extend([
        Instruction::LocalGet(0),
        Instruction::If(wasm_encoder::BlockType::Empty),
        Instruction::I32Const(2052),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::I32Const(length),
        Instruction::I32Eq,
        Instruction::LocalSet(1),
      ]);
      if data.len() <= 32 {
        for (offset, byte) in data.iter().enumerate() {
          instructions.extend([
            Instruction::LocalGet(1),
            Instruction::I32Const(2048),
            Instruction::I32Load(super::mem_arg_i32(0)),
            Instruction::I32Load8U(super::mem_arg_byte(offset as u64)),
            Instruction::I32Const(*byte as i32),
            Instruction::I32Eq,
            Instruction::I32And,
            Instruction::LocalSet(1),
          ]);
        }
      }
      instructions.extend([
        Instruction::I32Const(2048),
        Instruction::I32Load(super::mem_arg_i32(0)),
        Instruction::I32Const(4 * 1024 * 1024 + 1),
        Instruction::Call(free_index),
        Instruction::End,
      ]);
    } else {
      instructions.extend([Instruction::LocalGet(0), Instruction::I32Eqz, Instruction::LocalSet(1)]);
    }
    instructions.extend([Instruction::LocalGet(1), Instruction::I32Eqz, Instruction::Call(task_return)]);
    let run = CompiledFn {
      export_name: Some("[async-lift-stackful]wasi:cli/run@0.3.1#run".into()),
      params: vec![],
      results: vec![],
      locals: vec![ValType::I32; 2],
      instructions,
    };
    let core = build_wasm_module(
      &[
        free,
        realloc,
        build_wasi_component_read_bytes_fn(
          WasiComponentReadImports {
            source: super::runtime::WasiComponentReadSource::Stdin,
            read_via_stream: 0,
            stream_read: 1,
            stream_drop: 2,
            future_read: 3,
            future_drop: 4,
            free: free_index,
            realloc: free_index + 1,
          },
          &canonical,
        ),
        run,
      ],
      &imports,
      16384,
      &[],
      &[],
      1,
      ModuleFunctionLayout {
        number_format_fn_count: 0,
        math_ops_fn_count: 0,
        memory_layout: WasmMemoryLayout::compute(16384, 0),
        global_layout,
        function_names: vec![],
        prune_unused_imports: false,
      },
    )
    .expect("valid bounded stdin core command");
    let component = calcit_bindgen::package_wasi_command(&core).expect("package stdin reader");
    let module = output.path().join(format!("stdin-{name}.wasm"));
    fs::write(&module, component).expect("write stdin reader Component");
    let mut child = Command::new(&cli)
      .args([
        "run",
        "-S",
        "p3",
        "-W",
        "component-model-async-stackful=y",
        "-W",
        "component-model-more-async-builtins=y",
      ])
      .arg(&module)
      .stdin(if name == "host-error" {
        // Reading a directory as stdin fails with EISDIR on the Unix hosts
        // used by this suite. EOF alone must not turn that failure into ok.
        Stdio::from(fs::File::open(output.path()).expect("directory input descriptor"))
      } else {
        Stdio::piped()
      })
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .expect("run stdin reader");
    let writer = child.stdin.take().map(|mut stdin| {
      std::thread::spawn(move || {
        for chunk in data.chunks(8191) {
          stdin.write_all(chunk).expect("write bounded pipe input");
        }
      })
    });
    let result = child.wait_with_output().expect("wait for stdin reader");
    if let Some(writer) = writer {
      writer.join().expect("stdin writer");
    }
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
  }
}

#[test]
fn wasi_command_rejects_reachable_failed_dependency_but_not_unrelated_core_code() {
  let function = |instructions| CompiledFn {
    export_name: None,
    params: vec![],
    results: vec![],
    locals: vec![],
    instructions,
  };
  let functions = [
    function(vec![Instruction::Call(3)]),
    function(vec![Instruction::Call(4)]),
    function(vec![Instruction::Unreachable]),
    function(vec![]),
  ];
  let unsupported = HashMap::from([(
    4,
    (
      "calcit.core/fs-path:read-text".into(),
      "E_WASI_COMMAND_CAPABILITY: `&fs-read-text` needs WASI 0.3 filesystem lowering".into(),
    ),
  )]);
  let error = reject_reachable_wasi_command_dependencies(&functions, 2, 2, &unsupported).unwrap_err();
  assert!(error.starts_with("E_WASI_COMMAND_CAPABILITY:"), "{error}");
  assert!(error.contains("calcit.core/fs-path:read-text"), "{error}");
  assert!(reject_reachable_wasi_command_dependencies(&functions, 2, 5, &unsupported).is_ok());
}

#[test]
fn component_export_adapters_use_canonical_value_and_byte_shapes() {
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let drop_indices = BTreeMap::new();
  let runtime = component_export_runtime(&list_codecs, &struct_codecs, &variant_codecs, &drop_indices);
  let comp = WasmGlobalLayout::compute(0, true).component.expect("component layout must exist");
  let allocator = build_cabi_realloc_fn(9, comp);
  assert_eq!(allocator.export_name.as_deref(), Some("cabi_realloc"));
  assert_eq!(allocator.params, vec![ValType::I32; 4]);
  assert_eq!(allocator.results, vec![ValType::I32]);

  let number = build_component_export_adapter(
    &ComponentExportAdapter {
      definition: "app.main/add-one".into(),
      interface: None,
      symbol: "add-one".into(),
      target_index: 20,
      invocation: ComponentAbiInvocation::Sync,
      stackless_tail_import: None,
      stream_consumer: None,
      task_return_index: None,
      parameters: vec![ComponentAbiType::Number],
      result: ComponentAbiType::Number,
    },
    &runtime,
  );
  assert_eq!(number.params, vec![ValType::F64]);
  assert_eq!(number.results, vec![ValType::F64]);

  let string = build_component_export_adapter(
    &ComponentExportAdapter {
      definition: "app.main/echo".into(),
      interface: None,
      symbol: "echo".into(),
      target_index: 21,
      invocation: ComponentAbiInvocation::Sync,
      stackless_tail_import: None,
      stream_consumer: None,
      task_return_index: None,
      parameters: vec![ComponentAbiType::String],
      result: ComponentAbiType::String,
    },
    &runtime,
  );
  assert_eq!(string.params, vec![ValType::I32, ValType::I32]);
  assert_eq!(string.results, vec![ValType::I32]);

  let buffer = build_component_export_adapter(
    &ComponentExportAdapter {
      definition: "app.main/echo-buffer".into(),
      interface: None,
      symbol: "echo-buffer".into(),
      target_index: 22,
      invocation: ComponentAbiInvocation::Sync,
      stackless_tail_import: None,
      stream_consumer: None,
      task_return_index: None,
      parameters: vec![ComponentAbiType::Buffer],
      result: ComponentAbiType::Buffer,
    },
    &runtime,
  );
  assert_eq!(buffer.params, vec![ValType::I32, ValType::I32]);
  assert_eq!(buffer.results, vec![ValType::I32]);
}

#[test]
fn component_async_export_uses_task_return_and_has_no_core_result() {
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let drop_indices = BTreeMap::new();
  let runtime = component_export_runtime(&list_codecs, &struct_codecs, &variant_codecs, &drop_indices);
  let adapter = ComponentExportAdapter {
    definition: "app.main/load-text".into(),
    interface: None,
    symbol: "load-text".into(),
    target_index: 20,
    invocation: ComponentAbiInvocation::Async,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: Some(31),
    parameters: vec![ComponentAbiType::String],
    result: ComponentAbiType::String,
  };
  let compiled = build_component_export_adapter(&adapter, &runtime);

  assert_eq!(compiled.params, vec![ValType::I32, ValType::I32]);
  assert!(compiled.results.is_empty());
  assert_eq!(component_task_return_signature(&adapter.result), vec![ValType::I32, ValType::I32]);
  assert_eq!(
    compiled
      .instructions
      .iter()
      .filter(|instruction| matches!(instruction, Instruction::Call(31)))
      .count(),
    1
  );
}

#[test]
fn component_import_adapters_use_canonical_value_and_byte_shapes() {
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let drop_indices = BTreeMap::new();
  let enum_layouts = super::EnumLayouts::default();
  let codecs = ComponentValueCodecs {
    str_new_index: 10,
    buffer_new_index: 11,
    arena_alloc_index: 40,
    cabi_realloc_index: 30,
    enum_load_payload_index: 44,
    option_from_niche_ptr_index: 45,
    option_to_niche_ptr_index: 46,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: &enum_layouts,
    list_codecs: &list_codecs,
    struct_codecs: &struct_codecs,
    tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
    variant_codecs: &variant_codecs,
  };
  let number = ComponentImportAdapter {
    definition: "app.main/host-add-one".into(),
    module: "host".into(),
    symbol: "add-one".into(),
    raw_index: 2,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Sync,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  assert_eq!(component_import_signature(&number), (vec![ValType::F64], vec![ValType::F64]));
  let number_adapter = build_component_import_adapter(&number, None, &drop_indices, &codecs);
  assert_eq!(number_adapter.params, vec![ValType::F64]);
  assert_eq!(number_adapter.results, vec![ValType::F64]);

  let string = ComponentImportAdapter {
    definition: "app.main/host-echo".into(),
    module: "host".into(),
    symbol: "echo".into(),
    raw_index: 3,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Sync,
    parameters: vec![ComponentAbiType::String],
    result: ComponentAbiType::String,
  };
  assert_eq!(
    component_import_signature(&string),
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![])
  );
  let string_adapter = build_component_import_adapter(&string, None, &drop_indices, &codecs);
  assert_eq!(string_adapter.params, vec![ValType::F64]);
  assert_eq!(string_adapter.results, vec![ValType::F64]);

  let buffer = ComponentImportAdapter {
    definition: "app.main/host-buffer".into(),
    module: "host".into(),
    symbol: "buffer".into(),
    raw_index: 4,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Sync,
    parameters: vec![ComponentAbiType::Buffer],
    result: ComponentAbiType::Buffer,
  };
  assert_eq!(
    component_import_signature(&buffer),
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![])
  );
  let buffer_adapter = build_component_import_adapter(&buffer, None, &drop_indices, &codecs);
  assert_eq!(buffer_adapter.params, vec![ValType::F64]);
  assert_eq!(buffer_adapter.results, vec![ValType::F64]);
}

#[test]
fn component_async_import_uses_status_waitable_and_drop_shape() {
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let drop_indices = BTreeMap::new();
  let enum_layouts = super::EnumLayouts::default();
  let codecs = ComponentValueCodecs {
    str_new_index: 10,
    buffer_new_index: 11,
    arena_alloc_index: 40,
    cabi_realloc_index: 30,
    enum_load_payload_index: 44,
    option_from_niche_ptr_index: 45,
    option_to_niche_ptr_index: 46,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: &enum_layouts,
    list_codecs: &list_codecs,
    struct_codecs: &struct_codecs,
    tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
    variant_codecs: &variant_codecs,
  };
  let canonical = ComponentAsyncCanonicalImports {
    waitable_set_new: 30,
    waitable_set_wait: 31,
    waitable_set_drop: 32,
    waitable_join: 33,
    subtask_drop: 34,
  };
  let adapter = ComponentImportAdapter {
    definition: "app.main/host-load".into(),
    module: "host".into(),
    symbol: "load".into(),
    raw_index: 2,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Async,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  assert_eq!(
    component_import_signature(&adapter),
    (vec![ValType::F64, ValType::I32], vec![ValType::I32])
  );
  let compiled = build_component_import_adapter(&adapter, Some(&canonical), &drop_indices, &codecs);
  assert_eq!(compiled.params, vec![ValType::F64]);
  assert_eq!(compiled.results, vec![ValType::F64]);
  for index in [
    adapter.raw_index,
    canonical.waitable_set_wait,
    canonical.subtask_drop,
    canonical.waitable_set_drop,
  ] {
    assert!(
      compiled
        .instructions
        .iter()
        .any(|instruction| matches!(instruction, Instruction::Call(actual) if *actual == index)),
      "missing async import lifecycle call {index}"
    );
  }
}

#[test]
fn component_async_import_uses_a_record_pointer_for_wide_parameters() {
  let adapter = ComponentImportAdapter {
    definition: "app.main/host-load".into(),
    module: "host".into(),
    symbol: "load".into(),
    raw_index: 1,
    source_arity: 3,
    invocation: ComponentAbiInvocation::Async,
    parameters: vec![ComponentAbiType::String, ComponentAbiType::String, ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  assert_eq!(
    component_import_signature(&adapter),
    (vec![ValType::I32, ValType::I32], vec![ValType::I32])
  );
}

#[test]
fn component_numeric_refinements_use_canonical_flat_shapes_and_memory_layouts() {
  let cases = [
    (CalcitNumericRefinement::Int8, ValType::I32, 1, 1),
    (CalcitNumericRefinement::UInt8, ValType::I32, 1, 1),
    (CalcitNumericRefinement::Int16, ValType::I32, 2, 2),
    (CalcitNumericRefinement::UInt16, ValType::I32, 2, 2),
    (CalcitNumericRefinement::Int32, ValType::I32, 4, 4),
    (CalcitNumericRefinement::UInt32, ValType::I32, 4, 4),
    (CalcitNumericRefinement::Int64, ValType::I64, 8, 8),
    (CalcitNumericRefinement::UInt64, ValType::I64, 8, 8),
    (CalcitNumericRefinement::Float32, ValType::F32, 4, 4),
    (CalcitNumericRefinement::Float64, ValType::F64, 8, 8),
  ];
  for (kind, flat, size, alignment) in cases {
    let annotation = CalcitTypeAnnotation::Numeric(kind);
    let value_type = component_abi_type(&annotation, "app.main/numeric", "logical_schema.result")
      .expect("numeric refinement should cross the Component boundary");
    assert_eq!(value_type, ComponentAbiType::Numeric(kind));
    assert_eq!(component_flat_types(&value_type), vec![flat]);
    let layout = component_memory_layout(&value_type);
    assert_eq!((layout.size, layout.alignment), (size, alignment));
  }

  let joined = ComponentAbiType::Result(
    Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::Float32)),
    Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::Int32)),
  );
  assert_eq!(component_flat_types(&joined), vec![ValType::I32, ValType::I32]);

  let nested = ComponentAbiType::Result(
    Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::UInt64)),
    Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::Float32)),
  );
  assert_eq!(component_flat_types(&nested), vec![ValType::I32, ValType::I64]);
  let nested_layout = component_memory_layout(&nested);
  assert_eq!((nested_layout.size, nested_layout.alignment), (16, 8));

  let option = ComponentAbiType::Option(Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::Int16)));
  assert_eq!(component_flat_types(&option), vec![ValType::I32, ValType::I32]);
  let option_layout = component_memory_layout(&option);
  assert_eq!((option_layout.size, option_layout.alignment), (4, 2));

  let list = ComponentAbiType::List(Box::new(ComponentAbiType::Numeric(CalcitNumericRefinement::UInt64)));
  assert_eq!(component_flat_types(&list), vec![ValType::I32, ValType::I32]);
  let list_layout = component_memory_layout(&list);
  assert_eq!((list_layout.size, list_layout.alignment), (8, 4));
}

#[test]
fn component_struct_shape_uses_normalized_fields_and_monomorphized_types() {
  let stats = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.main/ProfileStats")),
    name: cirru_edn::EdnTag::new("ProfileStats"),
    fields: Arc::new(vec![cirru_edn::EdnTag::new("score")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let profile = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.main/Profile")),
    name: cirru_edn::EdnTag::new("Profile"),
    fields: Arc::new(vec![
      cirru_edn::EdnTag::new("active"),
      cirru_edn::EdnTag::new("name"),
      cirru_edn::EdnTag::new("stats"),
    ]),
    declaration_fields: None,
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Bool),
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Struct(stats, Arc::new(vec![]))),
    ]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let profile_type = component_abi_type(
    &CalcitTypeAnnotation::Struct(profile, Arc::new(vec![])),
    "app.main/echo-profile",
    "logical_schema.result",
  )
  .expect("derive Struct Component shape");
  assert_eq!(
    component_flat_types(&profile_type),
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::F64]
  );
  assert_eq!(component_memory_layout(&profile_type).size, 24);
  assert_eq!(component_memory_layout(&profile_type).alignment, 8);

  let generic_box = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.main/Box")),
    name: cirru_edn::EdnTag::new("Box"),
    fields: Arc::new(vec![cirru_edn::EdnTag::new("value")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let concrete_box = component_abi_type(
    &CalcitTypeAnnotation::Struct(generic_box, Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
    "app.main/echo-box",
    "logical_schema.result",
  )
  .expect("monomorphize Struct Component shape");
  assert_eq!(component_flat_types(&concrete_box), vec![ValType::F64]);

  let wide_record = ComponentAbiType::Struct(ComponentStructType {
    id: "app.main/Wide".into(),
    tag: "Wide".into(),
    fields: (0..17)
      .map(|index| ComponentStructField {
        name: format!("field-{index}"),
        value_type: ComponentAbiType::Number,
        internal_index: index,
      })
      .collect(),
  });
  assert_eq!(component_flat_parameter_count(std::slice::from_ref(&wide_record)), 17);
  let wide_import = ComponentImportAdapter {
    definition: "app.main/import-wide".into(),
    module: "test:wide/host@0.1.0".into(),
    symbol: "accept-wide".into(),
    raw_index: 5,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Sync,
    parameters: vec![wide_record],
    result: ComponentAbiType::Number,
  };
  assert!(component_import_uses_indirect_parameters(&wide_import));
  assert_eq!(component_import_signature(&wide_import), (vec![ValType::I32], vec![ValType::F64]));

  let wide_import_with_retptr = ComponentImportAdapter {
    result: ComponentAbiType::String,
    ..wide_import
  };
  assert_eq!(
    component_import_signature(&wide_import_with_retptr),
    (vec![ValType::I32, ValType::I32], vec![])
  );
}

#[test]
fn component_wide_params_use_indirect_memory_record_for_sync_export_and_import() {
  let exact_16_params = vec![ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32); 16];
  let wide_17_params = {
    let mut params = vec![ComponentAbiType::Numeric(CalcitNumericRefinement::UInt8); 15];
    // String flattens to 2 i32s -> total 17 flat params (> 16).
    params.push(ComponentAbiType::String);
    params
  };
  let exact_16_export = ComponentExportAdapter {
    definition: "app.main/exact-16".into(),
    interface: None,
    symbol: "exact-16".into(),
    target_index: 10,
    invocation: ComponentAbiInvocation::Sync,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: exact_16_params,
    result: ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32),
  };
  assert!(!component_export_uses_indirect_parameters(&exact_16_export));

  let wide_17_export = ComponentExportAdapter {
    definition: "app.main/wide-17".into(),
    interface: None,
    symbol: "wide-17".into(),
    target_index: 11,
    invocation: ComponentAbiInvocation::Sync,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: wide_17_params.clone(),
    result: ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32),
  };
  assert!(component_export_uses_indirect_parameters(&wide_17_export));

  let empty_enum_layouts = super::EnumLayouts::default();
  let empty_list_codecs = BTreeMap::new();
  let empty_struct_codecs = BTreeMap::new();
  let empty_tuple_codecs = BTreeMap::new();
  let empty_variant_codecs = BTreeMap::new();
  let mut drop_indices = BTreeMap::new();
  drop_indices.insert(ComponentAbiType::String, 60);
  let codecs = ComponentValueCodecs {
    str_new_index: 20,
    buffer_new_index: 21,
    arena_alloc_index: 40,
    cabi_realloc_index: 30,
    enum_load_payload_index: 22,
    option_from_niche_ptr_index: 23,
    option_to_niche_ptr_index: 24,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: &empty_enum_layouts,
    list_codecs: &empty_list_codecs,
    struct_codecs: &empty_struct_codecs,
    tuple_codecs: &empty_tuple_codecs,
    variant_codecs: &empty_variant_codecs,
  };
  let runtime = ComponentExportRuntime {
    codecs,
    cabi_free_index: 29,
    drop_indices: &drop_indices,
    turn_enter_index: 50,
    turn_exit_index: 51,
    rewind_to_mark_index: 52,
    comp_globals: super::ComponentMemoryGlobals {
      free_head: 10,
      turn_mark: 11,
      total_live: 12,
      live_above_mark: 13,
    },
    active_turns_global: 15,
    pers_needs_compact_global: None,
  };

  let compiled_export = build_component_export_adapter(&wide_17_export, &runtime);
  assert_eq!(compiled_export.params, vec![ValType::I32]);
  assert_eq!(compiled_export.results, vec![ValType::I32]);
  assert!(
    compiled_export.instructions.iter().any(|i| matches!(i, Instruction::Call(60))),
    "wide export must drop owned String field from parameter record"
  );
  assert!(
    compiled_export.instructions.iter().any(|i| matches!(i, Instruction::Call(29))),
    "wide export must free parameter record itself via cabi_free"
  );
  assert!(
    compiled_export.instructions.iter().any(|i| matches!(i, Instruction::Call(11))),
    "wide export must call compiled target function"
  );

  let wide_17_import = ComponentImportAdapter {
    definition: "app.main/import-wide-17".into(),
    module: "test:wide/host@0.1.0".into(),
    symbol: "accept-17".into(),
    raw_index: 7,
    source_arity: wide_17_params.len() as u32,
    invocation: ComponentAbiInvocation::Sync,
    parameters: wide_17_params,
    result: ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32),
  };
  assert!(component_import_uses_indirect_parameters(&wide_17_import));
  assert_eq!(
    component_import_signature(&wide_17_import),
    (vec![ValType::I32], vec![ValType::I32])
  );
  let compiled_import = build_component_import_adapter(&wide_17_import, None, &drop_indices, &runtime.codecs);
  assert_eq!(compiled_import.params, vec![ValType::F64; 16]);
  assert_eq!(compiled_import.results, vec![ValType::F64]);
  assert!(
    compiled_import.instructions.iter().any(|i| matches!(i, Instruction::Call(40))),
    "wide import must allocate parameter record on scratch arena"
  );
  assert!(
    compiled_import.instructions.iter().any(|i| matches!(i, Instruction::Call(7))),
    "wide import must invoke raw host import with indirect record pointer"
  );
}

#[test]
fn component_enum_shape_joins_payloads_and_rejects_open_shapes() {
  let event = enum_definition(
    "Event",
    vec![],
    vec![
      ("idle", vec![]),
      ("moved", vec![CalcitTypeAnnotation::Number, CalcitTypeAnnotation::Number]),
      ("named", vec![CalcitTypeAnnotation::String]),
    ],
  );
  let event_type = component_abi_type(
    &CalcitTypeAnnotation::Enum(event, Arc::new(vec![])),
    "app.main/echo-event",
    "logical_schema.result",
  )
  .expect("derive Enum Component shape");
  assert_eq!(component_flat_types(&event_type), vec![ValType::I32, ValType::I64, ValType::I64]);
  assert_eq!(component_memory_layout(&event_type).size, 24);
  assert_eq!(component_memory_layout(&event_type).alignment, 8);

  let generic = enum_definition(
    "Boxed",
    vec![Arc::from("T")],
    vec![("value", vec![CalcitTypeAnnotation::TypeVar(Arc::from("T"))])],
  );
  let generic_error = component_abi_type(
    &CalcitTypeAnnotation::Enum(generic, Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
    "app.main/echo-boxed",
    "logical_schema.result",
  )
  .expect_err("generic Enum must remain outside the Component boundary");
  assert!(generic_error.contains("E_COMPONENT_ABI_UNSUPPORTED_GENERIC"));

  let explicit_unit = enum_definition("Bad", vec![], vec![("unit", vec![CalcitTypeAnnotation::Unit])]);
  let unit_error = component_abi_type(
    &CalcitTypeAnnotation::Enum(explicit_unit, Arc::new(vec![])),
    "app.main/echo-bad",
    "logical_schema.result",
  )
  .expect_err("explicit Unit payload must be omitted");
  assert!(unit_error.contains("E_COMPONENT_ABI_UNIT_ENUM_PAYLOAD"));
  assert!(unit_error.contains("variants[0].payload[0]"));

  let open_error = component_abi_type(&CalcitTypeAnnotation::AnonymousEnum, "app.main/echo-open", "logical_schema.result")
    .expect_err("anonymous Enum must remain outside the Component boundary");
  assert!(open_error.contains("E_COMPONENT_ABI_UNSUPPORTED_TYPE"));
  assert!(open_error.contains("logical_schema.result"));

  let enum_with_cases = |count| {
    ComponentAbiType::Enum(ComponentEnumType {
      id: format!("app.main/Wide{count}"),
      variants: (0..count)
        .map(|index| ComponentEnumVariant {
          tag: format!("case-{index}"),
          payload: vec![],
          internal_index: index,
        })
        .collect(),
    })
  };
  let u16_layout = component_memory_layout(&enum_with_cases(257));
  assert_eq!((u16_layout.size, u16_layout.alignment), (2, 2));
  let u32_layout = component_memory_layout(&enum_with_cases(65_537));
  assert_eq!((u32_layout.size, u32_layout.alignment), (4, 4));
}

#[test]
fn component_bool_adapters_use_canonical_i32_and_strict_conversion() {
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let drop_indices = BTreeMap::new();
  let runtime = component_export_runtime(&list_codecs, &struct_codecs, &variant_codecs, &drop_indices);
  assert_eq!(
    component_abi_type(&CalcitTypeAnnotation::Bool, "app.main/check", "logical_schema.result"),
    Ok(ComponentAbiType::Bool)
  );
  let export = build_component_export_adapter(
    &ComponentExportAdapter {
      definition: "app.main/not".into(),
      interface: None,
      symbol: "not".into(),
      target_index: 20,
      invocation: ComponentAbiInvocation::Sync,
      stackless_tail_import: None,
      stream_consumer: None,
      task_return_index: None,
      parameters: vec![ComponentAbiType::Bool],
      result: ComponentAbiType::Bool,
    },
    &runtime,
  );
  assert_eq!(export.params, vec![ValType::I32]);
  assert_eq!(export.results, vec![ValType::I32]);
  assert!(
    export
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, wasm_encoder::Instruction::Unreachable))
  );

  let import = ComponentImportAdapter {
    definition: "app.main/host-not".into(),
    module: "host".into(),
    symbol: "not".into(),
    raw_index: 2,
    source_arity: 1,
    invocation: ComponentAbiInvocation::Sync,
    parameters: vec![ComponentAbiType::Bool],
    result: ComponentAbiType::Bool,
  };
  assert_eq!(component_import_signature(&import), (vec![ValType::I32], vec![ValType::I32]));
  let enum_layouts = super::EnumLayouts::default();
  let codecs = ComponentValueCodecs {
    str_new_index: 10,
    buffer_new_index: 11,
    arena_alloc_index: 40,
    cabi_realloc_index: 12,
    enum_load_payload_index: 44,
    option_from_niche_ptr_index: 45,
    option_to_niche_ptr_index: 46,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: &enum_layouts,
    list_codecs: &list_codecs,
    struct_codecs: &struct_codecs,
    tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
    variant_codecs: &variant_codecs,
  };
  let import_adapter = build_component_import_adapter(&import, None, &drop_indices, &codecs);
  assert_eq!(import_adapter.params, vec![ValType::F64]);
  assert_eq!(import_adapter.results, vec![ValType::F64]);
  assert!(
    import_adapter
      .instructions
      .iter()
      .any(|instruction| matches!(instruction, wasm_encoder::Instruction::Unreachable))
  );
}

#[test]
fn component_adapter_accepts_buffer_and_unit() {
  assert_eq!(
    component_abi_type(&CalcitTypeAnnotation::Buffer, "app.main/read", "logical_schema.result"),
    Ok(ComponentAbiType::Buffer)
  );
  assert_eq!(
    component_abi_type(&CalcitTypeAnnotation::Unit, "app.main/read", "logical_schema.result"),
    Ok(ComponentAbiType::Unit)
  );
}

#[test]
fn component_adapter_derives_recursive_list_types_and_precise_item_paths() {
  let nested = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))));
  assert_eq!(
    component_abi_type(&nested, "app.main/echo", "logical_schema.parameters[0]"),
    Ok(ComponentAbiType::List(Box::new(ComponentAbiType::List(Box::new(
      ComponentAbiType::Number
    )))))
  );

  let unsupported = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::String),
    Arc::new(CalcitTypeAnnotation::Number),
  )))));
  let error = component_abi_type(&unsupported, "app.main/echo", "logical_schema.parameters[0]")
    .expect_err("unsupported nested item types must not degrade to Dynamic");
  assert!(error.contains("logical_schema.parameters[0].item.item"));
}

#[test]
fn component_post_return_tracks_nested_ownership_and_indirect_areas() {
  let scalar = ComponentAbiType::Struct(ComponentStructType {
    id: "app.main/Scalar".into(),
    tag: "Scalar".into(),
    fields: vec![ComponentStructField {
      name: "value".into(),
      value_type: ComponentAbiType::Number,
      internal_index: 0,
    }],
  });
  let nested = ComponentAbiType::Struct(ComponentStructType {
    id: "app.main/Nested".into(),
    tag: "Nested".into(),
    fields: vec![ComponentStructField {
      name: "value".into(),
      value_type: ComponentAbiType::Option(Box::new(ComponentAbiType::List(Box::new(ComponentAbiType::String)))),
      internal_index: 0,
    }],
  });
  assert!(!component_type_owns_memory(&scalar));
  assert!(component_type_owns_memory(&nested));

  let adapter = |invocation, result| ComponentExportAdapter {
    definition: "app.main/run".into(),
    interface: None,
    symbol: "run".into(),
    target_index: 20,
    invocation,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: vec![],
    result,
  };
  assert!(!component_export_needs_post_return(&adapter(ComponentAbiInvocation::Sync, scalar)));
  assert!(component_export_needs_post_return(&adapter(
    ComponentAbiInvocation::Sync,
    ComponentAbiType::Struct(ComponentStructType {
      id: "app.main/Wide".into(),
      tag: "Wide".into(),
      fields: vec![
        ComponentStructField {
          name: "left".into(),
          value_type: ComponentAbiType::Number,
          internal_index: 0,
        },
        ComponentStructField {
          name: "right".into(),
          value_type: ComponentAbiType::Number,
          internal_index: 1,
        },
      ],
    })
  )));
  assert!(!component_export_needs_post_return(&adapter(
    ComponentAbiInvocation::Async,
    ComponentAbiType::Bool
  )));
}

#[test]
fn component_stackless_tail_cancellation_drops_returned_result_and_frees_unreturned_area() {
  let adapter = ComponentExportAdapter {
    definition: "app.main/fetch".into(),
    interface: None,
    symbol: "fetch".into(),
    target_index: 20,
    invocation: ComponentAbiInvocation::Async,
    stackless_tail_import: Some("host/fetch".into()),
    stream_consumer: None,
    task_return_index: Some(15),
    parameters: vec![],
    result: ComponentAbiType::String,
  };
  let imported = ComponentImportAdapter {
    definition: "host/fetch".into(),
    module: "host".into(),
    symbol: "fetch".into(),
    raw_index: 3,
    source_arity: 0,
    invocation: ComponentAbiInvocation::Async,
    parameters: vec![],
    result: ComponentAbiType::String,
  };
  let canonical = ComponentAsyncCanonicalImports {
    waitable_set_new: 10,
    waitable_set_wait: 11,
    waitable_set_drop: 12,
    waitable_join: 13,
    subtask_drop: 14,
  };
  let stackless = super::ComponentStacklessCanonicalImports {
    context_get: 16,
    context_set: 17,
    subtask_cancel: 18,
    task_cancel: 19,
  };
  let drop_indices = BTreeMap::from([(ComponentAbiType::String, 77u32)]);
  let [entry, callback] =
    super::build_component_stackless_tail_export(&adapter, &imported, &canonical, &stackless, 29, 30, &drop_indices, 41, 42);

  assert!(entry.instructions.iter().any(|insn| matches!(insn, Instruction::Call(41))));
  assert!(entry.instructions.iter().any(|insn| matches!(insn, Instruction::Call(42))));
  assert!(entry.instructions.iter().any(|insn| matches!(insn, Instruction::Call(77))));

  // Cancellation paths inside the stackless callback must call the type drop helper when the subtask RETURNED (2)
  // and fall back to freeing only the uninitialized result buffer via cabi_free (29) otherwise.
  let callback_drop_calls = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(77)))
    .count();
  let callback_free_calls = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(29)))
    .count();
  let callback_turn_enter_calls = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(41)))
    .count();
  let callback_turn_exit_calls = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(42)))
    .count();
  assert_eq!(
    callback_drop_calls, 3,
    "callback drops result on immediate cancel, delayed cancel, and normal completion"
  );
  assert!(
    callback_free_calls >= 5,
    "callback frees result areas and state on cancel/completion"
  );
  assert_eq!(callback_turn_enter_calls, 1, "callback re-acquires active_turns once at entry");
  assert!(
    callback_turn_exit_calls >= 2,
    "callback releases active_turns on both WAIT paths and cancellation"
  );
}

#[test]
fn component_stackless_tail_wide_params_tracks_record_with_cabi_realloc_until_started_or_terminal() {
  let adapter = ComponentExportAdapter {
    definition: "app.main/wide".into(),
    interface: None,
    symbol: "wide".into(),
    target_index: 20,
    invocation: ComponentAbiInvocation::Async,
    stackless_tail_import: Some("host/wide".into()),
    stream_consumer: None,
    task_return_index: Some(15),
    parameters: vec![ComponentAbiType::Number; 5],
    result: ComponentAbiType::String,
  };
  let imported = ComponentImportAdapter {
    definition: "host/wide".into(),
    module: "host".into(),
    symbol: "wide".into(),
    raw_index: 3,
    source_arity: 5,
    invocation: ComponentAbiInvocation::Async,
    parameters: vec![ComponentAbiType::Number; 5],
    result: ComponentAbiType::String,
  };
  let canonical = ComponentAsyncCanonicalImports {
    waitable_set_new: 10,
    waitable_set_wait: 11,
    waitable_set_drop: 12,
    waitable_join: 13,
    subtask_drop: 14,
  };
  let stackless = super::ComponentStacklessCanonicalImports {
    context_get: 16,
    context_set: 17,
    subtask_cancel: 18,
    task_cancel: 19,
  };
  let drop_indices = BTreeMap::from([(ComponentAbiType::String, 77u32)]);
  let [entry, callback] =
    super::build_component_stackless_tail_export(&adapter, &imported, &canonical, &stackless, 29, 30, &drop_indices, 41, 42);

  let entry_realloc_calls = entry
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(30)))
    .count();
  let entry_free_calls = entry
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(29)))
    .count();
  let entry_stores_param_record = entry
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::I32Store(mem) if mem.offset == 16))
    .count();
  assert_eq!(
    entry_realloc_calls, 3,
    "entry allocates ret_ptr, indirect param record, and callback state via cabi_realloc (30)"
  );
  assert_eq!(
    entry_free_calls, 3,
    "entry frees ret_ptr + record on RETURNED and frees record immediately on STARTED"
  );
  assert_eq!(
    entry_stores_param_record, 2,
    "entry zeroes STATE_PARAM_RECORD (offset 16) then persists record_ptr across STARTING WAIT"
  );

  let callback_loads_param_record = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::I32Load(mem) if mem.offset == 16))
    .count();
  let callback_clears_param_record = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::I32Store(mem) if mem.offset == 16))
    .count();
  let callback_free_calls = callback
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::Call(29)))
    .count();
  assert_eq!(callback_loads_param_record, 1);
  assert_eq!(
    callback_clears_param_record, 3,
    "callback clears STATE_PARAM_RECORD on cancel cleanup, STARTED event, and terminal subtask"
  );
  assert!(
    callback_free_calls >= 8,
    "callback frees param record on STARTED, non-blocked cancel, and completion"
  );
}

#[test]
fn component_adapter_derives_nominal_option_result_and_shared_variant_shapes() {
  let number = Arc::new(CalcitTypeAnnotation::Number);
  let string = Arc::new(CalcitTypeAnnotation::String);
  let option = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![number.clone()]));
  let result = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Result"), Arc::new(vec![number, string]));
  assert_eq!(
    component_abi_type(&option, "app.main/option", "logical_schema.result"),
    Ok(ComponentAbiType::Option(Box::new(ComponentAbiType::Number)))
  );
  let result_type = component_abi_type(&result, "app.main/result", "logical_schema.result").expect("core Result must resolve");
  assert_eq!(
    result_type,
    ComponentAbiType::Result(Box::new(ComponentAbiType::Number), Box::new(ComponentAbiType::String))
  );
  assert_eq!(component_flat_types(&result_type), vec![ValType::I32, ValType::I64, ValType::I32]);
  let layout = component_memory_layout(&result_type);
  assert_eq!((layout.size, layout.alignment), (16, 8));
  let nested = ComponentAbiType::Result(Box::new(result_type), Box::new(ComponentAbiType::String));
  assert_eq!(
    component_flat_types(&nested),
    vec![ValType::I32, ValType::I32, ValType::I64, ValType::I32]
  );

  let nil_join = CalcitTypeAnnotation::Nullable(
    Arc::new(CalcitTypeAnnotation::Number),
    calcit_core::calcit::NullableOrigin::Inferred,
  );
  let error = component_abi_type(&nil_join, "app.main/nil-join", "logical_schema.result")
    .expect_err("an inferred nil join must not degrade into nominal Option");
  assert!(error.contains("E_COMPONENT_ABI_UNSUPPORTED_TYPE"));
}

#[test]
fn nullable_wasm_payloads_require_a_nonzero_representation() {
  assert!(wasm_non_nil_value_is_nonzero(&CalcitTypeAnnotation::String));
  assert!(wasm_non_nil_value_is_nonzero(&CalcitTypeAnnotation::List(Arc::new(
    CalcitTypeAnnotation::Number
  ))));
  assert!(!wasm_non_nil_value_is_nonzero(&CalcitTypeAnnotation::Number));
  assert!(!wasm_non_nil_value_is_nonzero(&CalcitTypeAnnotation::Bool));
  assert!(!wasm_non_nil_value_is_nonzero(&CalcitTypeAnnotation::Dynamic));
}

#[test]
fn component_adapter_rejects_duplicate_export_symbols_deterministically() {
  let adapter = |definition: &str, symbol: &str, invocation: ComponentAbiInvocation| ComponentExportAdapter {
    definition: definition.into(),
    interface: None,
    symbol: symbol.into(),
    target_index: 20,
    invocation,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  let error = validate_component_export_symbols(&[
    adapter("a.main/run", "run", ComponentAbiInvocation::Sync),
    adapter("b.main/run", "run", ComponentAbiInvocation::Sync),
  ])
  .expect_err("duplicate export symbols must fail before WASM encoding");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: export symbol `run` is declared by a.main/run, b.main/run"
  );
}

#[test]
fn component_adapter_rejects_export_symbols_that_collide_after_async_mangling() {
  let adapter = |definition: &str, symbol: &str, invocation: ComponentAbiInvocation| ComponentExportAdapter {
    definition: definition.into(),
    interface: None,
    symbol: symbol.into(),
    target_index: 20,
    invocation,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  let error = validate_component_export_symbols(&[
    adapter("a.main/reserved", "[async-lift-stackful]run", ComponentAbiInvocation::Sync),
    adapter("b.main/run", "run", ComponentAbiInvocation::Async),
  ])
  .expect_err("emitted export names must be unique after async mangling");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: export symbol `[async-lift-stackful]run` is declared by a.main/reserved, b.main/run"
  );
}

#[test]
fn component_adapter_rejects_symbols_that_collide_with_stackless_callback() {
  let adapter = |definition: &str, symbol: &str, invocation: ComponentAbiInvocation| ComponentExportAdapter {
    definition: definition.into(),
    interface: None,
    symbol: symbol.into(),
    target_index: 20,
    invocation,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  let mut stackless = adapter("b.main/run", "run", ComponentAbiInvocation::Async);
  stackless.stackless_tail_import = Some("host/run".into());
  let error = validate_component_export_symbols(&[
    adapter("a.main/reserved", "[callback][async-lift]run", ComponentAbiInvocation::Sync),
    stackless,
  ])
  .expect_err("stackless callback export names must be reserved");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: export symbol `[callback][async-lift]run` is declared by a.main/reserved, b.main/run"
  );
}

#[test]
fn component_adapter_rejects_symbols_that_collide_with_post_return() {
  let adapter = |definition: &str, symbol: &str, result: ComponentAbiType| ComponentExportAdapter {
    definition: definition.into(),
    interface: None,
    symbol: symbol.into(),
    target_index: 20,
    invocation: ComponentAbiInvocation::Sync,
    stackless_tail_import: None,
    stream_consumer: None,
    task_return_index: None,
    parameters: vec![],
    result,
  };
  let error = validate_component_export_symbols(&[
    adapter("a.main/reserved", "cabi_post_run", ComponentAbiType::Number),
    adapter("b.main/run", "run", ComponentAbiType::String),
  ])
  .expect_err("post-return export names must be reserved");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: export symbol `cabi_post_run` is declared by a.main/reserved, b.main/run"
  );
}

#[test]
fn component_adapter_formats_named_interface_export_symbols_and_scopes_conflicts() {
  use super::{
    component_async_callback_symbol, component_async_export_symbol, component_export_emitted_symbol,
    component_export_task_return_module, component_post_return_symbol,
  };
  let make_adapter =
    |definition: &str, interface: Option<&str>, symbol: &str, invocation: ComponentAbiInvocation| ComponentExportAdapter {
      definition: definition.into(),
      interface: interface.map(str::to_owned),
      symbol: symbol.into(),
      target_index: 20,
      invocation,
      stackless_tail_import: None,
      stream_consumer: None,
      task_return_index: None,
      parameters: vec![ComponentAbiType::String],
      result: ComponentAbiType::String,
    };

  let sync_iface = make_adapter(
    "app.main/handle-a",
    Some("demo:messaging/handler@0.1.0"),
    "handle",
    ComponentAbiInvocation::Sync,
  );
  assert_eq!(component_export_emitted_symbol(&sync_iface), "demo:messaging/handler@0.1.0#handle");
  assert_eq!(
    component_post_return_symbol(&sync_iface),
    "cabi_post_demo:messaging/handler@0.1.0#handle"
  );

  let async_iface = make_adapter(
    "app.main/handle-async",
    Some("demo:messaging/handler@0.1.0"),
    "handle",
    ComponentAbiInvocation::Async,
  );
  assert_eq!(
    component_async_export_symbol(&async_iface),
    "[async-lift-stackful]demo:messaging/handler@0.1.0#handle"
  );
  assert_eq!(
    component_async_callback_symbol(&async_iface),
    "[callback][async-lift]demo:messaging/handler@0.1.0#handle"
  );
  assert_eq!(
    component_export_task_return_module(&async_iface),
    "[export]demo:messaging/handler@0.1.0"
  );

  // Same WIT function name across two different interfaces must not collide.
  let other_iface = make_adapter(
    "app.main/handle-b",
    Some("demo:admin/handler@0.1.0"),
    "handle",
    ComponentAbiInvocation::Sync,
  );
  validate_component_export_symbols(&[sync_iface.clone(), other_iface])
    .expect("same symbol name on distinct WIT interfaces must not collide");

  // Same WIT function name on the same interface must still fail with E_COMPONENT_ABI_SYMBOL_CONFLICT.
  let duplicate = make_adapter(
    "app.main/handle-dup",
    Some("demo:messaging/handler@0.1.0"),
    "handle",
    ComponentAbiInvocation::Sync,
  );
  let err =
    validate_component_export_symbols(&[sync_iface, duplicate]).expect_err("duplicate symbol on same WIT interface must be rejected");
  assert!(
    err.contains("E_COMPONENT_ABI_SYMBOL_CONFLICT") && err.contains("demo:messaging/handler@0.1.0#handle"),
    "unexpected conflict error: {err}"
  );

  // Stream canonical imports on a named interface export must use `[export]<interface>`.
  let mut stream_imports = Vec::new();
  let mut consumer = super::ComponentStreamConsumer {
    parameter_index: 0,
    max_total_bytes: 1024,
    max_chunk_bytes: 256,
    handler_definition: "app.main/on-chunk".into(),
    handler_index: 10,
    total_limit_variant: 0,
    stream_read_index: 0,
    stream_cancel_read_index: 0,
    stream_drop_readable_index: 0,
  };
  let module = component_export_task_return_module(&async_iface);
  super::register_component_stream_canonical_imports(&mut stream_imports, &module, &async_iface.symbol, &mut consumer);
  assert_eq!(stream_imports.len(), 3);
  assert!(
    stream_imports
      .iter()
      .all(|imp| imp.module == "[export]demo:messaging/handler@0.1.0"),
    "stream canonical imports must target the named export module: {stream_imports:?}"
  );

  // Malformed WIT interface components must be rejected.
  for bad in [":/", "a:/b", "a/b:c", "a:b/", "a:b/c@", "a:b/c/d", "a:b:c/d"] {
    let ffi = cirru_edn::Edn::map_from_iter([(
      cirru_edn::Edn::tag("wasm"),
      cirru_edn::Edn::map_from_iter([(cirru_edn::Edn::tag("interface"), cirru_edn::Edn::str(bad))]),
    )]);
    assert!(
      calcit_core::snapshot::parse_wasm_export_binding(&ffi, "app.main/f").is_err(),
      "malformed WIT interface `{bad}` must be rejected"
    );
  }
}

#[test]
fn component_adapter_rejects_duplicate_import_symbols_deterministically() {
  let adapter = |definition: &str, symbol: &str, invocation: ComponentAbiInvocation| ComponentImportAdapter {
    definition: definition.into(),
    module: "host".into(),
    symbol: symbol.into(),
    raw_index: 0,
    source_arity: 1,
    invocation,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  let error = validate_component_import_symbols(&[
    adapter("a.main/run", "run", ComponentAbiInvocation::Sync),
    adapter("b.main/run", "run", ComponentAbiInvocation::Sync),
  ])
  .expect_err("duplicate import symbols must fail before WASM encoding");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: import symbol `host/run` is declared by a.main/run, b.main/run"
  );
}

#[test]
fn component_adapter_rejects_import_symbols_that_collide_after_async_mangling() {
  let adapter = |definition: &str, symbol: &str, invocation: ComponentAbiInvocation| ComponentImportAdapter {
    definition: definition.into(),
    module: "host".into(),
    symbol: symbol.into(),
    raw_index: 0,
    source_arity: 1,
    invocation,
    parameters: vec![ComponentAbiType::Number],
    result: ComponentAbiType::Number,
  };
  let error = validate_component_import_symbols(&[
    adapter("a.main/reserved", "[async-lower]run", ComponentAbiInvocation::Sync),
    adapter("b.main/run", "run", ComponentAbiInvocation::Async),
  ])
  .expect_err("emitted import names must be unique after async mangling");
  assert_eq!(
    error,
    "E_COMPONENT_ABI_SYMBOL_CONFLICT: import symbol `host/[async-lower]run` is declared by a.main/reserved, b.main/run"
  );
}

#[test]
fn host_import_index_keeps_the_registered_capability() {
  let imports = [
    HostImport {
      module: "io".into(),
      name: "log_value".into(),
      params: vec![ValType::F64],
      results: vec![ValType::F64],
    },
    HostImport {
      module: "io".into(),
      name: "log_value".into(),
      params: vec![ValType::F64; 2],
      results: vec![ValType::F64],
    },
  ];
  assert_eq!(index_host_imports(&imports).get(&("io".into(), "log_value".into())), Some(&0));
}

#[test]
fn core_log_line_import_carries_channel_and_string_without_status_result() {
  let import = host_imports_for_target(WasmTarget::Core)
    .into_iter()
    .find(|import| import.module == "io" && import.name == "log_line")
    .expect("core target registers the line logger");
  assert_eq!(import.params, vec![ValType::F64; 2]);
  assert!(import.results.is_empty());
}

#[test]
fn wasi_target_registers_the_preview1_command_abi() {
  let imports = host_imports_for_target(WasmTarget::Wasi);
  let signatures = imports
    .iter()
    .map(|import| (import.name.as_str(), import.params.clone(), import.results.clone()))
    .collect::<Vec<_>>();
  assert_eq!(
    signatures,
    vec![
      ("fd_write", vec![ValType::I32; 4], vec![ValType::I32]),
      ("args_sizes_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("args_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("environ_sizes_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("environ_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("proc_exit", vec![ValType::I32], vec![]),
      ("clock_time_get", vec![ValType::I32, ValType::I64, ValType::I32], vec![ValType::I32],),
      ("poll_oneoff", vec![ValType::I32; 4], vec![ValType::I32]),
      ("random_get", vec![ValType::I32, ValType::I32], vec![ValType::I32]),
      ("fd_prestat_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("fd_prestat_dir_name", vec![ValType::I32; 3], vec![ValType::I32]),
      (
        "path_open",
        vec![
          ValType::I32,
          ValType::I32,
          ValType::I32,
          ValType::I32,
          ValType::I32,
          ValType::I64,
          ValType::I64,
          ValType::I32,
          ValType::I32,
        ],
        vec![ValType::I32],
      ),
      ("fd_filestat_get", vec![ValType::I32; 2], vec![ValType::I32]),
      ("fd_read", vec![ValType::I32; 4], vec![ValType::I32]),
      (
        "fd_readdir",
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I64, ValType::I32],
        vec![ValType::I32],
      ),
      ("fd_close", vec![ValType::I32], vec![ValType::I32]),
    ]
  );
  assert!(imports.iter().all(|import| import.module == "wasi_snapshot_preview1"));
}

#[test]
fn enum_identity_and_collection_helper_guards_preserve_type_evidence() {
  let make_enum = |payloads: Vec<Calcit>| {
    CalcitEnumDef::from_struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::from("Entry"), vec![EdnTag::from("item")])),
      vec![Calcit::from(payloads)],
    ))
    .expect("valid enum def")
  };
  let original = make_enum(vec![Calcit::Tag(EdnTag::from("string"))]);
  let equivalent = make_enum(vec![Calcit::Tag(EdnTag::from("string"))]);
  let different = make_enum(vec![Calcit::Tag(EdnTag::from("number"))]);
  let arity = make_enum(vec![Calcit::Tag(EdnTag::from("string")), Calcit::Tag(EdnTag::from("string"))]);

  assert_eq!(super::enum_identity_tag(&original), super::enum_identity_tag(&equivalent));
  assert_ne!(super::enum_identity_tag(&original), super::enum_identity_tag(&different));
  assert_ne!(super::enum_identity_tag(&original), super::enum_identity_tag(&arity));
  assert!(super::enum_identity_tag(&original) > super::enum_identity_tag(&different));
  assert!(super::enum_identity_tag(&original) < super::enum_identity_tag(&arity));

  let list_number_enum = make_enum(vec![Calcit::from(vec![
    Calcit::Symbol {
      sym: Arc::from("::"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.enum"),
        at_def: Arc::from("test"),
      }),
      location: None,
    },
    Calcit::Tag(EdnTag::from("list")),
    Calcit::Tag(EdnTag::from("number")),
  ])]);
  let list_string_enum = make_enum(vec![Calcit::from(vec![
    Calcit::Symbol {
      sym: Arc::from("::"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.enum"),
        at_def: Arc::from("test"),
      }),
      location: None,
    },
    Calcit::Tag(EdnTag::from("list")),
    Calcit::Tag(EdnTag::from("string")),
  ])]);
  assert_ne!(
    super::enum_identity_tag(&list_number_enum),
    super::enum_identity_tag(&list_string_enum)
  );

  let list_bool = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Bool)));
  let list_dyn = Arc::new(CalcitTypeAnnotation::List(calcit_core::calcit::DYNAMIC_TYPE.clone()));
  let mut ctx = WasmGenCtx::new(
    0,
    WasmCompileEnv {
      instances: Default::default(),
      function_value_dependencies: Default::default(),
      dyn_traits: Default::default(),
      fn_index: HashMap::new(),
      fn_arity: HashMap::new(),
      fn_has_rest: HashMap::new(),
      fn_signatures: HashMap::new(),
      has_boxed_json_scalars: true,
      runtime_fn_index: HashMap::from([("__rt_copy_f64_slots".into(), 0)]),
      tag_index: HashMap::from([("list".into(), 1)]),
      struct_layouts: Default::default(),
      enum_layouts: Default::default(),
      string_pool: HashMap::new(),
      atom_globals: HashMap::new(),
      atom_is_scalar: HashMap::new(),
      value_imports: HashMap::new(),
      static_fn_defs: HashMap::from([(
        "tests.spec/check-list".into(),
        Arc::new(StaticFnDef {
          recursive_name: None,
          params: vec!["xs".into(), "tag".into()],
          arg_types: vec![list_dyn, calcit_core::calcit::DYNAMIC_TYPE.clone()],
          callback_arities: HashMap::new(),
          fixed_arity: true,
          rest_arity: None,
          body: vec![Calcit::from(vec![
            Calcit::Symbol {
              sym: Arc::from("map"),
              info: Arc::new(CalcitSymbolInfo {
                at_ns: Arc::from(calcit_core::calcit::CORE_NS),
                at_def: Arc::from("check-list"),
              }),
              location: None,
            },
            Calcit::Local(CalcitLocal {
              idx: 0,
              sym: Arc::from("xs"),
              info: Arc::new(CalcitSymbolInfo {
                at_ns: Arc::from("tests.spec"),
                at_def: Arc::from("check-list"),
              }),
              location: None,
              type_info: calcit_core::calcit::DYNAMIC_TYPE.clone(),
            }),
            Calcit::Proc(CalcitProc::NilQuestion),
          ])],
          nil_sensitive: true,
          trait_sensitive: false,
          method_sensitive: false,
          open_dynamic_cycle: false,
        }),
      )]),
      closures: Default::default(),
      host_imports: HashMap::new(),
      target: WasmTarget::Core,
      boundary: WasmBoundary::Native,
      world: WasiWorld::Command,
      wasi_http_stream: None,
      any_type_table: Default::default(),
    },
  );
  ctx.locals.insert("arg".into(), 0);
  ctx.local_types.insert("arg".into(), WasmTypeEvidence::contract(list_bool.clone()));
  let arg_expr = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("arg"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.spec"),
      at_def: Arc::from("caller"),
    }),
    location: None,
    type_info: list_bool,
  });
  assert!(
    super::emit_specialized_static_call(&mut ctx, "tests.spec/check-list", &[arg_expr, Calcit::Number(1.0)])
      .expect("List<Bool> passed to List<Dynamic> parameter must preserve closed element evidence for nil?")
  );
}

#[test]
fn closure_inference_and_static_predicate_respect_lexical_let_and_parameter_shadowing() {
  let mut ctx = WasmGenCtx::new(
    0,
    WasmCompileEnv {
      instances: Default::default(),
      function_value_dependencies: Default::default(),
      dyn_traits: Default::default(),
      fn_index: HashMap::new(),
      fn_arity: HashMap::new(),
      fn_has_rest: HashMap::new(),
      fn_signatures: HashMap::new(),
      has_boxed_json_scalars: true,
      runtime_fn_index: HashMap::new(),
      tag_index: HashMap::new(),
      struct_layouts: Default::default(),
      enum_layouts: Default::default(),
      string_pool: HashMap::new(),
      atom_globals: HashMap::new(),
      atom_is_scalar: HashMap::new(),
      value_imports: HashMap::new(),
      static_fn_defs: HashMap::new(),
      closures: Default::default(),
      host_imports: HashMap::new(),
      target: WasmTarget::Core,
      boundary: WasmBoundary::Native,
      world: WasiWorld::Command,
      wasi_http_stream: None,
      any_type_table: Default::default(),
    },
  );
  let local_node = |name: &str| {
    Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.shadow"),
        at_def: Arc::from("main"),
      }),
      location: None,
      type_info: calcit_core::calcit::DYNAMIC_TYPE.clone(),
    })
  };
  let make_closure = |params: &[&str], body: Calcit, captured: HashMap<String, Arc<InlineClosure>>| {
    Arc::new(InlineClosure {
      params: params.iter().map(|s| (*s).to_owned()).collect(),
      required: params.len(),
      rest: false,
      option_types: vec![],
      body: vec![body],
      captured_locals: HashMap::new(),
      captured_local_types: HashMap::new(),
      captured_closures: captured,
      ..InlineClosure::default()
    })
  };
  let outer_f = make_closure(&["x"], Calcit::Number(1.0), HashMap::new());
  ctx.lambda_locals.insert("f".into(), outer_f.clone());
  let inner_fn_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::Symbol {
      sym: Arc::from("inner"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.shadow"),
        at_def: Arc::from("main"),
      }),
      location: None,
    },
    Calcit::from(vec![local_node("x")]),
    Calcit::Bool(false),
  ]);
  let shadowed_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![local_node("f"), inner_fn_form]),
    Calcit::from(vec![local_node("f"), Calcit::Number(0.0)]),
  ]);
  assert_eq!(
    super::infer_wasm_static_type(&ctx, &shadowed_let).as_deref(),
    Some(&CalcitTypeAnnotation::Bool)
  );

  let bool_closure = make_closure(&["x"], Calcit::Bool(false), HashMap::new());
  ctx.lambda_locals.insert("g".into(), bool_closure);
  let h_closure = make_closure(
    &["f"],
    Calcit::from(vec![local_node("f"), Calcit::Number(0.0)]),
    HashMap::from([("f".into(), outer_f)]),
  );
  ctx.lambda_locals.insert("h".into(), h_closure);
  let param_shadowed_call = Calcit::from(vec![local_node("h"), local_node("g")]);
  assert_eq!(
    super::infer_wasm_static_type(&ctx, &param_shadowed_call).as_deref(),
    Some(&CalcitTypeAnnotation::Bool)
  );

  let nil_check = Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), Calcit::Nil]);
  let non_forwarding_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![local_node("x"), nil_check.clone()]),
    Calcit::Bool(false),
  ]);
  assert_eq!(super::static_predicate_condition_outcome(&ctx, &non_forwarding_let, false), None);

  let and_expanded_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![local_node("v"), nil_check]),
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      local_node("v"),
      local_node("v"),
      Calcit::Bool(false),
    ]),
  ]);
  assert_eq!(
    super::static_predicate_condition_outcome(&ctx, &and_expanded_let, false),
    Some(true)
  );

  ctx
    .local_types
    .insert("v".into(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil)));
  let shadowed_or_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![
      local_node("v"),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), Calcit::Number(1.0)]),
    ]),
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      local_node("v"),
      local_node("v"),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), local_node("v")]),
    ]),
  ]);
  assert_eq!(
    super::static_predicate_condition_outcome(&ctx, &shadowed_or_let, false),
    Some(false)
  );

  let self_apply = make_closure(&["f"], Calcit::from(vec![local_node("f"), local_node("f")]), HashMap::new());
  ctx.lambda_locals.insert("self_apply".into(), self_apply);
  let recursive_call = Calcit::from(vec![local_node("self_apply"), local_node("self_apply")]);
  assert_eq!(
    super::infer_wasm_static_type(&ctx, &recursive_call).as_deref(),
    Some(&CalcitTypeAnnotation::Dynamic)
  );

  let guarded_self_apply = make_closure(
    &["f"],
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      Calcit::from(vec![Calcit::Proc(CalcitProc::NumberQuestion), Calcit::Number(1.0)]),
      Calcit::Number(1.0),
      Calcit::from(vec![local_node("f"), local_node("f")]),
    ]),
    HashMap::new(),
  );
  ctx.lambda_locals.insert("guarded_self_apply".into(), guarded_self_apply);
  let guarded_call = Calcit::from(vec![local_node("guarded_self_apply"), local_node("guarded_self_apply")]);
  assert_eq!(
    super::infer_wasm_static_type(&ctx, &guarded_call).as_deref(),
    Some(&CalcitTypeAnnotation::Number)
  );
}

#[test]
fn parse_float_matches_native_f64_rounding_on_long_and_halfway_inputs() {
  use super::runtime::{build_rt_bigint_mul_add, build_rt_parse_float, build_rt_parse_float_exact_midpoint};

  let decimal_mul_small = |digits: &mut Vec<u8>, mul: u32| {
    let mut carry = 0u32;
    for d in digits.iter_mut() {
      let v = (*d as u32) * mul + carry;
      *d = (v % 10) as u8;
      carry = v / 10;
    }
    while carry > 0 {
      digits.push((carry % 10) as u8);
      carry /= 10;
    }
  };
  let pow5_fraction = |coeff: u32, exp: usize| -> String {
    let mut digits = vec![(coeff % 10) as u8];
    let mut c = coeff / 10;
    while c > 0 {
      digits.push((c % 10) as u8);
      c /= 10;
    }
    for _ in 0..exp {
      decimal_mul_small(&mut digits, 5);
    }
    let frac_digits: String = digits.iter().rev().map(|d| (b'0' + d) as char).collect();
    let zeros = "0".repeat(exp - digits.len());
    format!("0.{zeros}{frac_digits}")
  };
  let overflow_midpoint = || -> String {
    let mut m = (1u64 << 54) - 1;
    let mut digits = Vec::new();
    while m > 0 {
      digits.push((m % 10) as u8);
      m /= 10;
    }
    for _ in 0..970 {
      decimal_mul_small(&mut digits, 2);
    }
    digits.iter().rev().map(|d| (b'0' + d) as char).collect()
  };

  let exact_sub_mid = pow5_fraction(1, 1075);
  let above_sub_mid = format!("{exact_sub_mid}0000000000000000000001");
  let exact_sub_mid_3 = pow5_fraction(3, 1075);
  let exact_over_mid = overflow_midpoint();
  let mut below_over_bytes = exact_over_mid.clone().into_bytes();
  let last = below_over_bytes.last_mut().expect("nonempty midpoint");
  assert_ne!(*last, b'0');
  *last -= 1;
  let below_over_mid = String::from_utf8(below_over_bytes).expect("ascii");
  let many_zeros = format!("1{}e-309", "0".repeat(309));

  let samples: Vec<String> = vec![
    "0.3".into(),
    "1.00000000000000033306690738754696212708950042724609375".into(),
    "-1.00000000000000033306690738754696212708950042724609375".into(),
    "1.00000000000000033306690738754696212708950042724609374999999999999999999999999".into(),
    "1.00000000000000011102230246251565404236316680908203125".into(),
    "1.00000000000000011102230246251565404236316680908203125000000000000000000000001".into(),
    "1.1955648945602832e-75".into(),
    "1.7976931348623157e308".into(),
    "1e75".into(),
    "5e-324".into(),
    "-5e-324".into(),
    "9007199254740993.0".into(),
    "0.000000000000000000000000012345678901234567".into(),
    many_zeros,
    exact_sub_mid,
    above_sub_mid,
    exact_sub_mid_3,
    exact_over_mid,
    below_over_mid,
  ];

  let mut parse_float = build_rt_parse_float(1);
  parse_float.export_name = Some("parse_float".into());
  let bytes = build_wasm_module(
    &[build_rt_bigint_mul_add(), build_rt_parse_float_exact_midpoint(0), parse_float],
    &[],
    HEAP_BASE,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(HEAP_BASE, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid parse_float module");

  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let memory = instance.get_memory(&mut store, "memory").expect("memory export");
  let parse_fn = instance
    .get_typed_func::<f64, f64>(&mut store, "parse_float")
    .expect("parse_float export");

  for input in samples {
    memory
      .write(&mut store, 64, &(input.len() as f64).to_le_bytes())
      .expect("write length");
    memory.write(&mut store, 72, input.as_bytes()).expect("write bytes");
    let got = parse_fn.call(&mut store, 64.0).expect("call parse_float");
    let expected = input.parse::<f64>().expect("native parse::<f64>");
    assert_eq!(
      got.to_bits(),
      expected.to_bits(),
      "input={input:?}: wasm={got:?} ({:#018x}) != native={expected:?} ({:#018x})",
      got.to_bits(),
      expected.to_bits()
    );
  }
}

#[test]
fn closed_json_value_parse_does_not_enable_boxed_json_scalars() {
  use super::{CalcitFnArgs, program_has_boxed_json_scalars};

  let closed_body = vec![Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeTryParseJsonValue),
    Calcit::Nil,
    Calcit::Nil,
    Calcit::new_str("{}"),
  ])];
  let closed_fn_defs = vec![("app.main".to_owned(), "parse".to_owned(), CalcitFnArgs::Args(vec![]), closed_body)];
  assert!(
    !program_has_boxed_json_scalars(&closed_fn_defs, &HashMap::new()),
    "closed JsonValue parsing must not trigger boxed dynamic JSON scalar checks"
  );

  let open_body = vec![Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeTryParseJson),
    Calcit::Nil,
    Calcit::new_str("{}"),
  ])];
  let open_fn_defs = vec![("app.main".to_owned(), "parse".to_owned(), CalcitFnArgs::Args(vec![]), open_body)];
  assert!(program_has_boxed_json_scalars(&open_fn_defs, &HashMap::new()));
}

#[test]
fn program_has_boxed_json_scalars_recurses_into_fn_thunk_map_and_set() {
  use super::{CalcitFnArgs, program_has_boxed_json_scalars};
  use calcit_core::calcit::{CalcitFn, CalcitFnCallShape, CalcitFnUsageMeta, CalcitThunk, CalcitThunkInfo};

  let parse_call = Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeTryParseJson),
    Calcit::Nil,
    Calcit::new_str("{}"),
  ]);
  let fn_expr = Calcit::Fn {
    id: Arc::from("nested"),
    info: Arc::new(CalcitFn {
      name: Arc::from("nested"),
      def_ns: Arc::from("app.main"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Default::default(),
      args: Arc::new(CalcitFnArgs::Args(vec![])),
      call_shape: CalcitFnCallShape::fixed(0),
      body: vec![parse_call.clone()],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: calcit_core::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![],
      rest_type: None,
    }),
  };
  let thunk_expr = Calcit::Thunk(CalcitThunk::Code {
    code: Arc::new(parse_call.clone()),
    info: Arc::new(CalcitThunkInfo {
      ns: Arc::from("app.main"),
      def: Arc::from("thunk-fn"),
    }),
  });
  let map_key_expr = Calcit::Map(rpds::HashTrieMap::new_sync().insert(parse_call.clone(), Calcit::Number(1.0)));
  let map_val_expr = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("k"), parse_call.clone()));
  let set_expr = Calcit::Set(rpds::HashTrieSet::new_sync().insert(parse_call));

  for expr in [fn_expr, thunk_expr, map_key_expr, map_val_expr, set_expr] {
    let fn_defs = vec![("app.main".to_owned(), "check".to_owned(), CalcitFnArgs::Args(vec![]), vec![expr])];
    assert!(
      program_has_boxed_json_scalars(&fn_defs, &HashMap::new()),
      "program_has_boxed_json_scalars must recurse into nested Fn/Thunk/Map/Set expressions"
    );
  }
}

#[test]
fn component_struct_lift_option_niche_rejects_invalid_discriminant() {
  let struct_type = ComponentAbiType::Struct(ComponentStructType {
    id: "app.main/OptRecord".into(),
    tag: "OptRecord".into(),
    fields: vec![ComponentStructField {
      name: "label".into(),
      value_type: ComponentAbiType::Option(Box::new(ComponentAbiType::String)),
      internal_index: 0,
    }],
  });
  let struct_layout = super::StructLayout::compute(&[super::StructFieldKind::OptionHeapPtrI32]).expect("struct layout");
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let codecs = ComponentValueCodecs {
    str_new_index: 1,
    buffer_new_index: 0,
    arena_alloc_index: 0,
    cabi_realloc_index: 0,
    enum_load_payload_index: 0,
    option_from_niche_ptr_index: 0,
    option_to_niche_ptr_index: 0,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: Box::leak(Box::new(super::EnumLayouts::default())),
    list_codecs: &list_codecs,
    struct_codecs: &struct_codecs,
    tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
    variant_codecs: &variant_codecs,
  };
  let mut lift_fn = build_component_struct_lift_fn(&struct_type, 10, 2, &struct_layout, &codecs);
  lift_fn.export_name = Some("lift".into());
  let alloc_fn = CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::I32],
    locals: vec![],
    instructions: vec![Instruction::I32Const(HEAP_BASE + 1024)],
  };
  let str_new_fn = CompiledFn {
    export_name: None,
    params: vec![ValType::I32, ValType::I32],
    results: vec![ValType::F64],
    locals: vec![],
    instructions: vec![super::f64_const(f64::from(HEAP_BASE + 2048))],
  };
  let bytes = build_wasm_module(
    &[alloc_fn, str_new_fn, lift_fn],
    &[],
    HEAP_BASE,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(HEAP_BASE, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid component struct lift module");
  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("compile lift module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate lift module");
  let memory = instance.get_memory(&mut store, "memory").expect("memory");
  let lift = instance.get_typed_func::<i32, f64>(&mut store, "lift").expect("lift fn");

  let src_addr = HEAP_BASE + 64;
  let field_offset = struct_layout.fields[0].offset as usize;
  let read_i32 = |store: &Store<()>, addr: usize| -> i32 {
    let mut buf = [0u8; 4];
    memory.read(store, addr, &mut buf).expect("read i32");
    i32::from_le_bytes(buf)
  };

  // Discriminant 0 => None (niche 0)
  memory.write(&mut store, src_addr as usize, &[0u8; 12]).expect("write none");
  let none_ptr = lift.call(&mut store, src_addr).expect("lift none") as usize;
  assert_eq!(read_i32(&store, none_ptr + field_offset), 0);

  // Discriminant 1 => Some(str) (non-zero ptr from str_new_fn)
  let mut some_bytes = [0u8; 12];
  some_bytes[0] = 1;
  some_bytes[4..8].copy_from_slice(&(HEAP_BASE + 256).to_le_bytes());
  some_bytes[8..12].copy_from_slice(&2i32.to_le_bytes());
  memory.write(&mut store, src_addr as usize, &some_bytes).expect("write some");
  let some_ptr = lift.call(&mut store, src_addr).expect("lift some") as usize;
  assert_eq!(read_i32(&store, some_ptr + field_offset), HEAP_BASE + 2048);

  // Discriminant > 1 => trap unreachable
  for bad_disc in [2u8, 255u8] {
    some_bytes[0] = bad_disc;
    memory.write(&mut store, src_addr as usize, &some_bytes).expect("write invalid");
    let err = lift.call(&mut store, src_addr).expect_err("invalid discriminant must trap");
    assert_eq!(
      err.downcast_ref::<wasmtime::Trap>(),
      Some(&wasmtime::Trap::UnreachableCodeReached),
      "discriminant={bad_disc}: {err:?}"
    );
  }
}

#[test]
fn not_if_and_nil_handle_boxed_json_bool_and_nil_under_assert_type() {
  use super::HEAP_MAGIC;
  use super::emit_expr;
  use calcit_core::calcit::NullableOrigin;

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::from([("nil".into(), 10), ("bool".into(), 11), ("string".into(), 12)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let local_x = |type_info: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from("x"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.truthy"),
        at_def: Arc::from("check"),
      }),
      location: None,
      type_info,
    })
  };
  let compile_fn = |export: &str, expr: Calcit, local_ty: Arc<CalcitTypeAnnotation>| -> CompiledFn {
    let mut ctx = WasmGenCtx::new(1, env.clone());
    ctx.locals.insert("x".into(), 0);
    ctx.local_types.insert("x".into(), WasmTypeEvidence::contract(local_ty));
    emit_expr(&mut ctx, &expr).expect("emit expr");
    CompiledFn {
      export_name: Some(export.into()),
      params: vec![ValType::F64],
      results: vec![ValType::F64],
      locals: ctx.extra_locals,
      instructions: ctx.instructions,
    }
  };

  let nullable_str_ty = Arc::new(CalcitTypeAnnotation::Nullable(
    Arc::new(CalcitTypeAnnotation::String),
    NullableOrigin::Inferred,
  ));
  let sym_bool = Calcit::Symbol {
    sym: Arc::from("Bool"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.truthy"),
      at_def: Arc::from("check"),
    }),
    location: None,
  };
  let sym_nil = Calcit::Symbol {
    sym: Arc::from("Nil"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.truthy"),
      at_def: Arc::from("check"),
    }),
    location: None,
  };
  let assert_bool = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::AssertType, Arc::from(calcit_core::calcit::CORE_NS)),
    local_x(calcit_core::calcit::DYNAMIC_TYPE.clone()),
    sym_bool,
  ]);
  let assert_nil = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::AssertType, Arc::from(calcit_core::calcit::CORE_NS)),
    local_x(calcit_core::calcit::DYNAMIC_TYPE.clone()),
    sym_nil,
  ]);

  let fns = vec![
    compile_fn(
      "not_assert_bool",
      Calcit::from(vec![Calcit::Proc(CalcitProc::Not), assert_bool.clone()]),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ),
    compile_fn(
      "if_assert_bool",
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
        assert_bool,
        Calcit::Number(1.0),
        Calcit::Number(2.0),
      ]),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ),
    compile_fn(
      "nil_q_nullable",
      Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), local_x(nullable_str_ty.clone())]),
      nullable_str_ty.clone(),
    ),
  ];

  // Strict Bool enforcement rejects `not` and `if` on Nil, Nullable, and Dynamic inputs (#2881).
  for (label, expr, local_ty) in [
    (
      "not on assert-type Nil",
      Calcit::from(vec![Calcit::Proc(CalcitProc::Not), assert_nil.clone()]),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ),
    (
      "if on assert-type Nil",
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
        assert_nil,
        Calcit::Number(1.0),
        Calcit::Number(2.0),
      ]),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ),
    (
      "if on Nullable(String)",
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
        local_x(nullable_str_ty.clone()),
        Calcit::Number(1.0),
        Calcit::Number(2.0),
      ]),
      nullable_str_ty.clone(),
    ),
    (
      "if on Dynamic",
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
        local_x(calcit_core::calcit::DYNAMIC_TYPE.clone()),
        Calcit::Number(1.0),
        Calcit::Number(2.0),
      ]),
      calcit_core::calcit::DYNAMIC_TYPE.clone(),
    ),
  ] {
    let mut bad_ctx = WasmGenCtx::new(1, env.clone());
    bad_ctx.locals.insert("x".into(), 0);
    bad_ctx.local_types.insert("x".into(), WasmTypeEvidence::contract(local_ty));
    let err = emit_expr(&mut bad_ctx, &expr).expect_err(label);
    assert!(err.contains("E_NON_BOOL_CONDITION"), "{label}: {err}");
  }

  // String concatenation and conversion also reject Nullable inputs and evaluate non-literal 1-arg Nil.
  let mut nullable_ctx = WasmGenCtx::new(1, env.clone());
  nullable_ctx.locals.insert("x".into(), 0);
  nullable_ctx
    .local_types
    .insert("x".into(), WasmTypeEvidence::contract(nullable_str_ty.clone()));
  let concat_err = super::strings::emit_str_concat(&mut nullable_ctx, &[Calcit::new_str("a"), local_x(nullable_str_ty.clone())])
    .expect_err("WASM &str:concat must reject Nullable(String)");
  assert!(concat_err.contains("&str:concat does not accept nil") && concat_err.contains(".unwrap-or"));
  let str_err = super::strings::emit_str_variadic(&mut nullable_ctx, &[Calcit::new_str("a"), local_x(nullable_str_ty.clone())])
    .expect_err("WASM multi-arg str must reject Nullable(String)");
  assert!(str_err.contains("&str:concat does not accept nil") && str_err.contains(".unwrap-or"));
  let turn_err = super::strings::emit_turn_string(&mut nullable_ctx, &[local_x(nullable_str_ty)])
    .expect_err("WASM &turn-string must reject Nullable(String)");
  assert!(turn_err.contains("turn-string cannot convert nil to string"));

  let nil_ty = Arc::new(CalcitTypeAnnotation::Nil);
  let mut single_nil_ctx = WasmGenCtx::new(1, env.clone());
  single_nil_ctx.locals.insert("x".into(), 0);
  single_nil_ctx
    .local_types
    .insert("x".into(), WasmTypeEvidence::contract(nil_ty.clone()));
  super::strings::emit_str_variadic(&mut single_nil_ctx, &[local_x(nil_ty)]).expect("single-arg str on Nil local succeeds");
  assert!(
    single_nil_ctx
      .instructions
      .windows(2)
      .any(|pair| matches!(pair, [Instruction::LocalGet(0), Instruction::Drop])),
    "non-literal 1-arg str expression inferring Nil must evaluate and drop before returning empty string"
  );

  let bytes = build_wasm_module(
    &fns,
    &[],
    HEAP_BASE + 96,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(HEAP_BASE + 96, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid strict bool module");

  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("valid wasm");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
  let memory = instance.get_memory(&mut store, "memory").expect("memory");

  let write_boxed = |store: &mut Store<()>, offset: usize, tag: u32, payload: f64| {
    let base = HEAP_BASE as usize + offset;
    memory.write(&mut *store, base, &HEAP_MAGIC.to_le_bytes()).expect("magic");
    memory.write(&mut *store, base + 4, &tag.to_le_bytes()).expect("tag");
    memory.write(&mut *store, base + 8, &payload.to_le_bytes()).expect("payload");
    (base + 8) as f64
  };
  let boxed_nil = write_boxed(&mut store, 0, 10, 0.0);
  let boxed_false = write_boxed(&mut store, 24, 11, 0.0);
  let boxed_true = write_boxed(&mut store, 48, 11, 1.0);

  let not_bool = instance
    .get_typed_func::<f64, f64>(&mut store, "not_assert_bool")
    .expect("not_assert_bool");
  let if_bool = instance
    .get_typed_func::<f64, f64>(&mut store, "if_assert_bool")
    .expect("if_assert_bool");
  let nil_q = instance
    .get_typed_func::<f64, f64>(&mut store, "nil_q_nullable")
    .expect("nil_q_nullable");

  assert_eq!(not_bool.call(&mut store, boxed_false).unwrap(), 1.0);
  assert_eq!(not_bool.call(&mut store, boxed_true).unwrap(), 0.0);
  assert_eq!(not_bool.call(&mut store, 0.0).unwrap(), 1.0);
  assert_eq!(not_bool.call(&mut store, 1.0).unwrap(), 0.0);

  assert_eq!(if_bool.call(&mut store, boxed_false).unwrap(), 2.0);
  assert_eq!(if_bool.call(&mut store, boxed_true).unwrap(), 1.0);
  assert_eq!(if_bool.call(&mut store, 0.0).unwrap(), 2.0);
  assert_eq!(if_bool.call(&mut store, 1.0).unwrap(), 1.0);

  assert_eq!(nil_q.call(&mut store, boxed_nil).unwrap(), 1.0);
  assert_eq!(nil_q.call(&mut store, 0.0).unwrap(), 1.0);
  assert_eq!(nil_q.call(&mut store, 1.0).unwrap(), 0.0);
}

#[test]
fn nullable_number_equality_allows_safe_nonzero_literal_and_rejects_zero_or_heap_range() {
  use super::validate_wasm_equality_operands;
  use calcit_core::calcit::NullableOrigin;

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(0, env);
  let nullable_num_ty = Arc::new(CalcitTypeAnnotation::Nullable(
    Arc::new(CalcitTypeAnnotation::Number),
    NullableOrigin::Inferred,
  ));
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.eq"),
    at_def: Arc::from("check"),
  });
  let x_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("x")),
    sym: Arc::from("x"),
    info: info.clone(),
    location: None,
    type_info: nullable_num_ty.clone(),
  });
  let y_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("y")),
    sym: Arc::from("y"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let va_idx = ctx.alloc_local();
  ctx.locals.insert("va".to_owned(), va_idx);
  ctx.local_number_literals.insert(va_idx, 1.0);
  let va_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("va")),
    sym: Arc::from("va"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let vz_idx = ctx.alloc_local();
  ctx.locals.insert("vz".to_owned(), vz_idx);
  ctx.local_number_literals.insert(vz_idx, 0.0);
  let vz_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("vz")),
    sym: Arc::from("vz"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let dyn_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.eq")),
    Calcit::Symbol {
      sym: Arc::from("Dynamic"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.eq"),
        at_def: Arc::from("check"),
      }),
      location: None,
    },
  ]);
  let unsafe_wrap = |inner: Calcit| {
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::UnsafeCoerce, Arc::from("tests.eq")),
      inner,
      dyn_form.clone(),
    ])
  };
  ctx.local_types.insert("x".to_owned(), WasmTypeEvidence::contract(nullable_num_ty));
  ctx
    .local_types
    .insert("y".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)));
  ctx
    .local_types
    .insert("va".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)));
  ctx
    .local_types
    .insert("vz".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)));

  assert_eq!(
    validate_wasm_equality_operands(&mut ctx, &Calcit::Number(1.0), &x_local, "="),
    Ok(None)
  );
  assert_eq!(
    validate_wasm_equality_operands(&mut ctx, &x_local, &Calcit::Number(-2.5), "="),
    Ok(None)
  );
  assert_eq!(
    validate_wasm_equality_operands(&mut ctx, &unsafe_wrap(va_local), &unsafe_wrap(x_local.clone()), "="),
    Ok(None)
  );

  for unsafe_rhs in [
    Calcit::Number(0.0),
    Calcit::Number(-0.0),
    Calcit::Number((HEAP_BASE + 8) as f64),
    y_local,
    unsafe_wrap(vz_local),
  ] {
    let err = validate_wasm_equality_operands(&mut ctx, &x_local, &unsafe_rhs, "=").expect_err("ambiguous equality must be rejected");
    assert!(err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "unexpected error: {err}");
  }
}

/// Specialized `recur` back edges must preserve or drop `scalar_origin` consistently.
#[test]
fn recur_back_edge_validates_and_invalidates_scalar_origin() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([
      ("__rt_str_compare".to_owned(), 0),
      ("__rt_set_find_elem".to_owned(), 1),
      ("__rt_map_equal".to_owned(), 2),
      ("__rt_value_equal".to_owned(), 3),
      ("__rt_f64_value_eq".to_owned(), 4),
    ]),
    tag_index: HashMap::from([
      ("nil".to_owned(), 0),
      ("bool".to_owned(), 1),
      ("number".to_owned(), 2),
      ("string".to_owned(), 3),
      ("keyword".to_owned(), 4),
      ("list".to_owned(), 5),
      ("map".to_owned(), 6),
      ("set".to_owned(), 7),
      ("enum".to_owned(), 8),
      ("struct".to_owned(), 9),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("recur-scalar-origin"),
  });
  let dyn_num = WasmTypeEvidence {
    scalar_origin: Some(Arc::new(CalcitTypeAnnotation::Number)),
    ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
  };
  let dyn_bool = WasmTypeEvidence {
    scalar_origin: Some(Arc::new(CalcitTypeAnnotation::Bool)),
    ..dyn_num.clone()
  };

  let mut ctx = WasmGenCtx::new(2, env.clone());
  ctx.locals.insert("x".to_owned(), 0);
  ctx.locals.insert("b".to_owned(), 1);
  ctx.local_types.insert("x".to_owned(), dyn_num.clone());
  ctx.local_types.insert("b".to_owned(), dyn_bool.clone());
  ctx.recur_evidence = Some(vec![dyn_num.clone()]);

  validate_recur_evidence(&mut ctx, &[Calcit::Number(2.0)]).expect("literal Number preserves Number scalar_origin");
  let b_ref = Calcit::Symbol {
    sym: Arc::from("b"),
    info: info.clone(),
    location: None,
  };
  let err = validate_recur_evidence(&mut ctx, std::slice::from_ref(&b_ref))
    .expect_err("Bool scalar_origin back edge must reject outside selected recur loop");
  assert!(err.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{err}");
  ctx.in_selected_recur_loop = true;
  let retry = validate_recur_evidence(&mut ctx, &[b_ref])
    .expect_err("Bool scalar_origin back edge must request retry inside selected recur loop");
  assert!(retry.starts_with(super::RECUR_EVIDENCE_RETRY), "{retry}");
  assert_eq!(ctx.recur_lost_evidence.len(), 1);

  // Loop with Bool scalar_origin back edge drops `scalar_origin`, so `(&= x 1)` rejects open Dynamic.
  let c_sym = Calcit::Local(CalcitLocal {
    idx: 10,
    sym: Arc::from("c"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let x_sym = Calcit::Local(CalcitLocal {
    idx: 11,
    sym: Arc::from("x"),
    info: info.clone(),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let b_sym = Calcit::Local(CalcitLocal {
    idx: 12,
    sym: Arc::from("b"),
    info,
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let bad_body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym.clone(), Calcit::Number(0.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0), b_sym]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), x_sym.clone(), Calcit::Number(1.0)]),
  ])];
  let mut bad_ctx = WasmGenCtx::new(3, env.clone());
  bad_ctx.locals.insert("b".to_owned(), 2);
  bad_ctx.local_types.insert("b".to_owned(), dyn_bool);
  let c_param = bad_ctx.alloc_local();
  let x_param = bad_ctx.alloc_local();
  bad_ctx.locals.insert("c".to_owned(), c_param);
  bad_ctx.locals.insert("x".to_owned(), x_param);
  let err = super::emit_selected_recur_loop(
    &mut bad_ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), dyn_num.clone()],
    &bad_body,
    &[],
  )
  .expect_err("retry with dropped scalar_origin must reject open Dynamic equality");
  assert!(err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "{err}");

  // Loop whose back edge preserves Number scalar_origin compiles cleanly.
  let good_body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym, Calcit::Number(0.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0), Calcit::Number(42.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), x_sym, Calcit::Number(1.0)]),
  ])];
  let mut good_ctx = WasmGenCtx::new(2, env);
  let c_param = good_ctx.alloc_local();
  let x_param = good_ctx.alloc_local();
  good_ctx.locals.insert("c".to_owned(), c_param);
  good_ctx.locals.insert("x".to_owned(), x_param);
  super::emit_selected_recur_loop(
    &mut good_ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), dyn_num],
    &good_body,
    &[],
  )
  .expect("matching Number back edge must retain scalar_origin");
}

#[test]
fn recur_dynamic_boxed_widening_rejects_map_and_raw_scalar_misuse() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([
      ("__rt_str_compare".to_owned(), 0),
      ("__rt_set_find_elem".to_owned(), 1),
      ("__rt_map_equal".to_owned(), 2),
      ("__rt_value_equal".to_owned(), 3),
      ("__rt_f64_value_eq".to_owned(), 4),
      ("__rt_map_contains_key".to_owned(), 5),
      ("__rt_map_get_value".to_owned(), 6),
      ("__rt_map_linearize".to_owned(), 7),
      ("__rt_map_from_flat".to_owned(), 8),
    ]),
    tag_index: HashMap::from([
      ("nil".to_owned(), 0),
      ("bool".to_owned(), 1),
      ("number".to_owned(), 2),
      ("string".to_owned(), 3),
      ("tag".to_owned(), 4),
      ("list".to_owned(), 5),
      ("map".to_owned(), 6),
      ("set".to_owned(), 7),
      ("enum".to_owned(), 8),
      ("struct".to_owned(), 9),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::from([("done".to_owned(), 0)]),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("recur-boxed-widening"),
  });
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let map_ev = WasmTypeEvidence::contract(map_ty);
  let dyn_list = vec![Arc::new(CalcitTypeAnnotation::Number), super::DYNAMIC_TYPE.clone()];
  let c_sym = Calcit::Local(CalcitLocal {
    idx: 10,
    sym: Arc::from("c"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let x_sym = Calcit::Local(CalcitLocal {
    idx: 11,
    sym: Arc::from("x"),
    info: info.clone(),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let dyn_open_sym = Calcit::Local(CalcitLocal {
    idx: 12,
    sym: Arc::from("open"),
    info,
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });

  // Back edge replaces initial Map with String -> widened to Dynamic + Boxed.
  // Downstream code still assuming `x` is a Map must be rejected with E_WASM_SET_ELEMENT_KIND.
  let map_get_body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym.clone(), Calcit::Number(0.0)]),
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::Recur),
      Calcit::Number(1.0),
      Calcit::Str(Arc::from("done")),
    ]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeMapGet), x_sym.clone(), Calcit::tag("a")]),
  ])];
  let mut map_ctx = WasmGenCtx::new(2, env.clone());
  let c_param = map_ctx.alloc_local();
  let x_param = map_ctx.alloc_local();
  map_ctx.locals.insert("c".to_owned(), c_param);
  map_ctx.locals.insert("x".to_owned(), x_param);
  let err = super::emit_selected_recur_loop(
    &mut map_ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), map_ev.clone()],
    &map_get_body,
    &dyn_list,
  )
  .expect_err("loop replacing Map with String must reject downstream &map:get on widened Dynamic");
  assert!(err.starts_with("E_WASM_SET_ELEMENT_KIND:"), "{err}");

  // Back edge replaces initial Map with Number -> widened to Dynamic + Boxed.
  // Downstream code assuming raw numeric comparison `&<` must be rejected with E_WASM_NIL_TYPE_EVIDENCE.
  let num_cmp_body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym.clone(), Calcit::Number(0.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0), Calcit::Number(42.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeLessThan), x_sym.clone(), Calcit::Number(10.0)]),
  ])];
  let mut num_ctx = WasmGenCtx::new(2, env.clone());
  let c_param = num_ctx.alloc_local();
  let x_param = num_ctx.alloc_local();
  num_ctx.locals.insert("c".to_owned(), c_param);
  num_ctx.locals.insert("x".to_owned(), x_param);
  let err = super::emit_selected_recur_loop(
    &mut num_ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), map_ev.clone()],
    &num_cmp_body,
    &dyn_list,
  )
  .expect_err("loop replacing Map with Number must reject downstream raw numeric comparison");
  assert!(err.starts_with("E_WASM_NIL_TYPE_EVIDENCE:"), "{err}");

  // Back edge supplying unboxed unproven Dynamic into Boxed loop must reject with E_WASM_NIL_TYPE_EVIDENCE.
  let open_back_edge_body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym, Calcit::Number(0.0)]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::Number(1.0), dyn_open_sym]),
    x_sym,
  ])];
  let mut open_ctx = WasmGenCtx::new(3, env);
  open_ctx.locals.insert("open".to_owned(), 2);
  open_ctx
    .local_types
    .insert("open".to_owned(), WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone()));
  let c_param = open_ctx.alloc_local();
  let x_param = open_ctx.alloc_local();
  open_ctx.locals.insert("c".to_owned(), c_param);
  open_ctx.locals.insert("x".to_owned(), x_param);
  let err = super::emit_selected_recur_loop(
    &mut open_ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), map_ev],
    &open_back_edge_body,
    &dyn_list,
  )
  .expect_err("unproven unboxed Dynamic back edge must fail boxing into Dynamic+Boxed loop");
  assert!(
    err.starts_with("E_WASM_NIL_TYPE_EVIDENCE:") && err.contains("cannot box a scalar of unproven type"),
    "{err}"
  );
}

#[test]
fn recur_dynamic_scalar_origin_change_widens_to_boxed_for_nil_check() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([
      ("__rt_alloc".to_owned(), 0),
      ("__rt_is_heap_ptr".to_owned(), 1),
      ("__rt_f64_value_eq".to_owned(), 2),
      ("__rt_value_equal".to_owned(), 3),
    ]),
    tag_index: HashMap::from([
      ("nil".to_owned(), 0),
      ("unit".to_owned(), 1),
      ("bool".to_owned(), 2),
      ("number".to_owned(), 3),
      ("string".to_owned(), 4),
      ("tag".to_owned(), 5),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("recur-origin-to-nil"),
  });
  let dyn_num = WasmTypeEvidence {
    scalar_origin: Some(Arc::new(CalcitTypeAnnotation::Number)),
    ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
  };
  let c_sym = Calcit::Local(CalcitLocal {
    idx: 10,
    sym: Arc::from("c"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let x_sym = Calcit::Local(CalcitLocal {
    idx: 11,
    sym: Arc::from("x"),
    info,
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let body = [Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), c_sym, Calcit::Number(0.0)]),
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::Recur),
      Calcit::Number(1.0),
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::AssertType, Arc::from("tests.wasm")),
        Calcit::Nil,
        Calcit::Tag(EdnTag::new("dynamic")),
      ]),
    ]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEquals), x_sym, Calcit::Nil]),
  ])];
  let mut ctx = WasmGenCtx::new(2, env);
  let c_param = ctx.alloc_local();
  let x_param = ctx.alloc_local();
  ctx.locals.insert("c".to_owned(), c_param);
  ctx.locals.insert("x".to_owned(), x_param);
  super::emit_selected_recur_loop(
    &mut ctx,
    &["c".to_owned(), "x".to_owned()],
    vec![c_param, x_param],
    vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)), dyn_num],
    &body,
    &[Arc::new(CalcitTypeAnnotation::Number), super::DYNAMIC_TYPE.clone()],
  )
  .expect("Dynamic loop widening scalar_origin from Number to Nil should support nil?");
}

#[test]
fn dynamic_map_includes_method_preserves_target_slot_descriptor() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([
      ("__rt_type_of".to_owned(), 0),
      ("__rt_map_contains_value".to_owned(), 1),
      ("__rt_set_find_elem_typed".to_owned(), 2),
      ("__rt_str_find_index".to_owned(), 3),
    ]),
    tag_index: HashMap::from([
      ("nil".to_owned(), 0),
      ("unit".to_owned(), 1),
      ("bool".to_owned(), 2),
      ("number".to_owned(), 3),
      ("tag".to_owned(), 4),
      ("list".to_owned(), 5),
      ("map".to_owned(), 6),
      ("set".to_owned(), 7),
      ("string".to_owned(), 8),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let mut ctx = WasmGenCtx::new(1, env);
  ctx.locals.insert("dyn_val".to_owned(), 0);
  ctx
    .local_types
    .insert("dyn_val".to_owned(), WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone()));
  let dyn_sym = Calcit::Local(CalcitLocal {
    idx: 0,
    sym: Arc::from("dyn_val"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.wasm"),
      at_def: Arc::from("dyn-includes"),
    }),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  super::methods::emit_method_invoke(&mut ctx, "includes?", &[dyn_sym, Calcit::Bool(false)]).expect("dynamic .includes? should emit");

  let expected_desc =
    super::heap::pack_slot_desc(super::heap::ContainerSlotKind::PureScalar, false, super::heap::ScalarKindTag::Bool) as i32;
  let call_pos = ctx
    .instructions
    .iter()
    .position(|instr| matches!(instr, Instruction::Call(1)))
    .expect("expected __rt_map_contains_value call");
  assert!(call_pos >= 1);
  assert!(
    matches!(ctx.instructions[call_pos - 1], Instruction::I32Const(val) if val == expected_desc),
    "expected Bool slot descriptor {expected_desc} before __rt_map_contains_value, got {:?}",
    ctx.instructions[call_pos - 1]
  );
}

/// Map equality must reject open or colliding scalar value contracts while allowing disjoint/safe shapes.
#[test]
fn map_equality_checks_value_scalar_collision() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("map-eq"),
  });
  let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
  let num_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), Arc::new(CalcitTypeAnnotation::Number)));
  let bool_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), Arc::new(CalcitTypeAnnotation::Bool)));
  let nil_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), Arc::new(CalcitTypeAnnotation::Nil)));
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let dyn_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), super::DYNAMIC_TYPE.clone()));
  let tag_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), tag_ty.clone()));
  let str_map = Arc::new(CalcitTypeAnnotation::Map(str_ty.clone(), str_ty.clone()));
  let list_num = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));
  let list_dyn = Arc::new(CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone()));
  let list_str = Arc::new(CalcitTypeAnnotation::List(str_ty.clone()));
  let option_enum = super::tests_option_enum_def_for_codec();
  let opt_str = Arc::new(CalcitTypeAnnotation::Enum(option_enum.clone(), Arc::new(vec![str_ty])));
  let opt_num = Arc::new(CalcitTypeAnnotation::Enum(option_enum.clone(), Arc::new(vec![num_ty])));
  let opt_bool = Arc::new(CalcitTypeAnnotation::Enum(
    option_enum.clone(),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Bool)]),
  ));
  let opt_never = Arc::new(CalcitTypeAnnotation::Enum(
    option_enum,
    Arc::new(vec![calcit_core::calcit::type_annotation::NEVER_TYPE.clone()]),
  ));
  let list_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), list_num.clone()));
  let list_str_map = Arc::new(CalcitTypeAnnotation::Map(tag_ty, list_str.clone()));

  assert!(super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(num_map.clone()),
    &WasmTypeEvidence::contract(bool_map.clone()),
  ));
  assert!(super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(num_map.clone()),
    &WasmTypeEvidence::contract(nil_map.clone()),
  ));
  assert!(super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(dyn_map.clone()),
    &WasmTypeEvidence::contract(num_map.clone()),
  ));
  assert!(super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(dyn_map.clone()),
    &WasmTypeEvidence::contract(tag_map.clone()),
  ));
  assert!(!super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(dyn_map.clone()),
    &WasmTypeEvidence::contract(list_str_map),
  ));
  assert!(!super::map_value_types_have_scalar_collision(
    &WasmTypeEvidence::contract(list_map.clone()),
    &WasmTypeEvidence::contract(num_map.clone()),
  ));

  let mut ctx = WasmGenCtx::new(9, env);
  let mk_local = |idx, name, ty| {
    Calcit::Local(CalcitLocal {
      idx,
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info: ty,
    })
  };
  let m_num = mk_local(0, "m-num", num_map);
  let m_bool = mk_local(1, "m-bool", bool_map);
  let m_nil = mk_local(2, "m-nil", nil_map);
  let m_list = mk_local(3, "m-list", list_map);
  let m_dyn = mk_local(4, "m-dyn", dyn_map);
  let dyn_val = mk_local(5, "dyn-val", super::DYNAMIC_TYPE.clone());
  let l_num = mk_local(6, "l-num", list_num);
  let l_dyn = mk_local(7, "l-dyn", list_dyn);
  let l_str = mk_local(8, "l-str", list_str);
  let s_str = mk_local(9, "s-str", Arc::new(CalcitTypeAnnotation::String));
  let m_tag = mk_local(10, "m-tag", tag_map);
  let m_str = mk_local(11, "m-str", str_map);
  let o_str = mk_local(12, "o-str", opt_str);
  let o_num = mk_local(13, "o-num", opt_num);
  let o_bool = mk_local(14, "o-bool", opt_bool);
  let o_never = mk_local(15, "o-never", opt_never);

  for (lhs, rhs) in [
    (&m_num, &m_bool),
    (&m_num, &m_nil),
    (&m_dyn, &m_num),
    (&l_dyn, &l_num),
    (&dyn_val, &l_num),
    (&dyn_val, &m_tag),
    (&dyn_val, &o_num),
    (&o_bool, &o_num),
  ] {
    let err = super::validate_wasm_equality_operands(&mut ctx, lhs, rhs, "=").expect_err("colliding container values must be rejected");
    assert!(err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "{err}");
  }
  super::validate_wasm_equality_operands(&mut ctx, &m_num, &m_num, "=").expect("homogeneous Number maps are safe");
  super::validate_wasm_equality_operands(&mut ctx, &m_list, &m_num, "=").expect("heap List values do not collide with Number values");
  super::validate_wasm_equality_operands(&mut ctx, &dyn_val, &s_str, "=").expect("Dynamic vs String is safe");
  super::validate_wasm_equality_operands(&mut ctx, &dyn_val, &l_str, "=").expect("Dynamic vs List<String> is safe");
  super::validate_wasm_equality_operands(&mut ctx, &dyn_val, &m_str, "=").expect("Dynamic vs Map<String,String> is safe");
  super::validate_wasm_equality_operands(&mut ctx, &dyn_val, &o_str, "=").expect("Dynamic vs Option<String> is safe");
  super::validate_wasm_equality_operands(&mut ctx, &o_num, &o_num, "=").expect("Option<Number> vs Option<Number> is safe");
  super::validate_wasm_equality_operands(&mut ctx, &o_never, &o_num, "=").expect("Option<Never> vs Option<Number> is safe");
}

#[test]
fn list_concat_equality_checks_closed_element_types() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("list-concat-eq"),
  });
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
  let list_dyn_ty = Arc::new(CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone()));
  let tuple_num_str = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty.clone(), str_ty.clone()])));
  let tuple_num_bool = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty.clone(), bool_ty.clone()])));
  let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty.clone()));

  let mut ctx = WasmGenCtx::new(5, env);
  let mk_local = |idx, name, ty| {
    Calcit::Local(CalcitLocal {
      idx,
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info: ty,
    })
  };

  let concat_num_str = mk_local(0, "concat-num-str", list_dyn_ty.clone());
  ctx.local_types.insert(
    "concat-num-str".to_owned(),
    WasmTypeEvidence {
      list_element_types: Some(vec![num_ty.clone(), str_ty]),
      ..WasmTypeEvidence::contract(list_dyn_ty.clone())
    },
  );
  let concat_num_bool = mk_local(1, "concat-num-bool", list_dyn_ty.clone());
  ctx.local_types.insert(
    "concat-num-bool".to_owned(),
    WasmTypeEvidence {
      list_element_types: Some(vec![num_ty, bool_ty]),
      ..WasmTypeEvidence::contract(list_dyn_ty.clone())
    },
  );
  let t_num_str = mk_local(2, "t-num-str", tuple_num_str);
  let t_num_bool = mk_local(3, "t-num-bool", tuple_num_bool);
  let l_num = mk_local(4, "l-num", list_num_ty);
  let l_open_dyn = mk_local(5, "l-open-dyn", list_dyn_ty);

  super::validate_wasm_equality_operands(&mut ctx, &concat_num_str, &t_num_str, "=")
    .expect("closed heterogeneous Number+String concat list vs Tuple<Number, String> is safe");
  super::validate_wasm_equality_operands(&mut ctx, &t_num_str, &concat_num_str, "=")
    .expect("Tuple<Number, String> vs closed heterogeneous Number+String concat list is safe");

  for (lhs, rhs) in [
    (&concat_num_bool, &t_num_bool),
    (&concat_num_bool, &l_num),
    (&concat_num_str, &l_open_dyn),
  ] {
    let err =
      super::validate_wasm_equality_operands(&mut ctx, lhs, rhs, "=").expect_err("colliding or open list equality must be rejected");
    assert!(err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "{err}");
  }
}

#[test]
fn lower_nil_to_option_target_preserves_effects_and_nested_nullable_if() {
  std::thread::Builder::new()
    .stack_size(64 * 1024 * 1024)
    .spawn(|| {
      let _guard = calcit_core::program::lock_program_test_state();
      let core = calcit_core::load_core_snapshot().expect("embedded core");
      calcit_core::program::PROGRAM_CODE_DATA
        .write()
        .unwrap()
        .extend(calcit_core::program::extract_program_data(&core).expect("core source"));

      let env = WasmCompileEnv {
        instances: Default::default(),
        function_value_dependencies: Default::default(),
        dyn_traits: Default::default(),
        fn_index: HashMap::new(),
        fn_arity: HashMap::new(),
        fn_has_rest: HashMap::new(),
        fn_signatures: HashMap::new(),
        has_boxed_json_scalars: true,
        runtime_fn_index: HashMap::new(),
        tag_index: HashMap::new(),
        struct_layouts: Default::default(),
        enum_layouts: Default::default(),
        string_pool: HashMap::new(),
        atom_globals: HashMap::new(),
        atom_is_scalar: HashMap::new(),
        value_imports: HashMap::new(),
        static_fn_defs: HashMap::new(),
        closures: Default::default(),
        host_imports: HashMap::new(),
        target: WasmTarget::Core,
        boundary: WasmBoundary::Native,
        world: WasiWorld::Command,
        wasi_http_stream: None,
        any_type_table: Default::default(),
      };
      let info = Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.wasm"),
        at_def: Arc::from("lower-nil-option"),
      });
      let mk_local = |idx, name, ty| {
        Calcit::Local(CalcitLocal {
          idx,
          sym: Arc::from(name),
          info: info.clone(),
          location: None,
          type_info: ty,
        })
      };

      let ctx = WasmGenCtx::new(2, env);
      let flag = mk_local(0, "flag", Arc::new(CalcitTypeAnnotation::Bool));
      let other = mk_local(1, "other", Arc::new(CalcitTypeAnnotation::Bool));
      let maybe_num = mk_local(
        2,
        "maybe-num",
        Arc::new(CalcitTypeAnnotation::Nullable(
          Arc::new(CalcitTypeAnnotation::Number),
          calcit_core::calcit::NullableOrigin::Inferred,
        )),
      );

      // 1. Literal nil lowers directly to (Option :none).
      let lowered_lit = super::lower_nil_to_option_target(&ctx, &Calcit::Nil)
        .expect("literal nil lowering should not error")
        .expect("literal nil should lower");
      assert_eq!(lowered_lit, super::nominal_option_none_expression().unwrap());

      // 2. Non-literal definitely-nil expression keeps its evaluation inside (&let () expr (Option :none)).
      let println_call = Calcit::from(vec![
        Calcit::Symbol {
          sym: Arc::from("println"),
          info: info.clone(),
          location: None,
        },
        Calcit::Str(Arc::from("seen")),
      ]);
      let effectful_nil = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.wasm")),
        Calcit::from(Vec::<Calcit>::new()),
        println_call,
        Calcit::Nil,
      ]);
      let lowered_effect = super::lower_nil_to_option_target(&ctx, &effectful_nil)
        .expect("effectful nil lowering should not error")
        .expect("effectful definitely-nil expression should lower");
      let Calcit::List(items) = lowered_effect else {
        panic!("expected CoreLet wrapper around effectful nil");
      };
      assert!(matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))));
      assert_eq!(items.get(2), Some(&effectful_nil));
      assert_eq!(items.get(3), Some(&super::nominal_option_none_expression().unwrap()));

      // 3. Nested nullable `if` lowers recursively rather than wrapping the inner `if` in Some.
      let nested_if = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
        flag.clone(),
        Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
          other,
          Calcit::Number(1.0),
          Calcit::Nil,
        ]),
        Calcit::Nil,
      ]);
      let lowered_nested = super::lower_nil_to_option_target(&ctx, &nested_if)
        .expect("nested nullable if lowering should not error")
        .expect("nested nullable if should lower recursively");
      let Calcit::List(outer_items) = lowered_nested else {
        panic!("expected outer if");
      };
      assert!(matches!(outer_items.first(), Some(Calcit::Syntax(CalcitSyntax::If, _))));
      let Calcit::List(inner_items) = outer_items.get(2).expect("lowered then branch") else {
        panic!("expected recursive inner if rather than Option :some wrapper");
      };
      assert!(matches!(inner_items.first(), Some(Calcit::Syntax(CalcitSyntax::If, _))));
      assert_eq!(
        inner_items.get(2),
        Some(&super::nominal_option_some_expression(Calcit::Number(1.0)).unwrap())
      );
      assert_eq!(inner_items.get(3), Some(&super::nominal_option_none_expression().unwrap()));
      assert_eq!(outer_items.get(3), Some(&super::nominal_option_none_expression().unwrap()));

      // 4. An `if` whose branch is a non-lowerable Nullable local refuses partial lowering.
      let unlowerable_if = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
        flag,
        maybe_num,
        Calcit::Nil,
      ]);
      assert!(
        super::lower_nil_to_option_target(&ctx, &unlowerable_if)
          .expect("nullable branch check should not error")
          .is_none()
      );
    })
    .expect("spawn test thread")
    .join()
    .expect("test thread panicked");
}

#[test]
fn wasm_rejects_native_ffi_resource_explicitly() {
  let direct = CalcitTypeAnnotation::FfiResource;
  assert!(super::annotation_contains_ffi_resource(
    &direct,
    &mut std::collections::HashSet::new()
  ));
  let list_of_res = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::FfiResource));
  assert!(super::annotation_contains_ffi_resource(
    &list_of_res,
    &mut std::collections::HashSet::new()
  ));
  let string_only = CalcitTypeAnnotation::String;
  assert!(!super::annotation_contains_ffi_resource(
    &string_only,
    &mut std::collections::HashSet::new()
  ));

  let err = component_abi_type(&direct, "regex.core/use-handle", "logical_schema.parameters[0]")
    .expect_err("Component ABI must reject native FfiResource");
  assert!(err.contains("E_COMPONENT_ABI_UNSUPPORTED_TYPE"), "err: {err}");
}

#[test]
fn dyn_box_respects_impl_selector_and_assigns_distinct_vtable_ids() {
  let trait_def = Arc::new(
    calcit_core::calcit::CalcitTrait::new(
      EdnTag::new("ProbeShow"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self")))],
        Arc::new(CalcitTypeAnnotation::String),
      ))],
    )
    .with_definition_ref("tests.wasm", "ProbeShow"),
  );

  let mut left_def = CalcitStructDef::from_fields(EdnTag::new("ProbeBox"), vec![]);
  left_def.impls.push(Arc::new(CalcitImpl {
    name: EdnTag::new("ProbeShow"),
    origin: Some(trait_def.clone()),
    fields: Arc::new(vec![EdnTag::new("render")]),
    values: Arc::new(vec![Calcit::Nil]),
  }));

  let mut right_def = left_def.clone();
  right_def.impls[0] = Arc::new(CalcitImpl {
    values: Arc::new(vec![Calcit::Bool(true)]),
    ..(*left_def.impls[0]).clone()
  });

  let left_ty = Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(left_def)));
  let right_ty = Arc::new(CalcitTypeAnnotation::StructValue(Arc::new(right_def)));

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: false,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::from([(String::from("dyn-trait"), 10)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(3, env.clone());
  let sym_info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("box-selector"),
  });
  let make_local = |name: &str, ty: Arc<CalcitTypeAnnotation>, slot: u32| -> Calcit {
    Calcit::Local(CalcitLocal {
      idx: slot as u16,
      sym: Arc::from(name),
      info: sym_info.clone(),
      location: None,
      type_info: ty,
    })
  };
  ctx.locals.insert(String::from("flag"), 0);
  ctx.local_types.insert(
    String::from("flag"),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool)),
  );
  ctx.locals.insert(String::from("left"), 1);
  ctx.local_types.insert(
    String::from("left"),
    WasmTypeEvidence {
      exact_impls: true,
      ..WasmTypeEvidence::contract(left_ty.clone())
    },
  );
  ctx.locals.insert(String::from("right"), 2);
  ctx.local_types.insert(
    String::from("right"),
    WasmTypeEvidence {
      exact_impls: true,
      ..WasmTypeEvidence::contract(right_ty.clone())
    },
  );

  let chosen_sym = Calcit::Symbol {
    sym: Arc::from("chosen"),
    info: sym_info.clone(),
    location: None,
  };
  let joined = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.wasm")),
    make_local("flag", Arc::new(CalcitTypeAnnotation::Bool), 0),
    make_local("left", left_ty, 1),
    make_local("right", right_ty, 2),
  ]);
  let box_call = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::DynBox, Arc::from("tests.wasm")),
    make_local("chosen", super::DYNAMIC_TYPE.clone(), 0),
    Calcit::Trait(trait_def),
  ]);
  let let_expr = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.wasm")),
    Calcit::from(vec![chosen_sym, joined]),
    box_call,
  ]);
  let Calcit::List(let_list) = &let_expr else {
    unreachable!("let expression must be a list");
  };
  emit_call_expr(&mut ctx, let_list).expect("dyn:box over ImplSelector must emit cleanly");

  let reg = env.dyn_traits.borrow();
  assert_eq!(reg.trait_count_for_test(), 1);
  assert_eq!(
    reg.vtable_count_for_test(0),
    2,
    "both ImplSelector branches must register distinct vtable entries"
  );
}

#[test]
fn validate_wasm_target_rejects_reachable_native_only_constructs_and_allows_static_forms() {
  use super::{WasiWorld, WasmTarget, program, validate_wasm_target_in_program};

  let make_fn_entry = |ns: &str, name: &str, body: Vec<Calcit>, deps: Vec<program::DefId>, def_id: u32| -> program::CompiledDef {
    let fn_form = {
      let mut nodes = vec![
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from(ns)),
        Calcit::Symbol {
          sym: Arc::from(name),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from(ns),
            at_def: Arc::from(name),
          }),
          location: None,
        },
        Calcit::from(CalcitList::default()),
      ];
      nodes.extend(body);
      Calcit::from(nodes)
    };
    program::CompiledDef {
      def_id: program::DefId(def_id),
      version_id: 1,
      kind: program::CompiledDefKind::Fn,
      preprocessed_code: fn_form.clone(),
      codegen_form: fn_form,
      deps,
      type_summary: None,
      source_code: None,
      schema: super::DYNAMIC_TYPE.clone(),
      proven_guard: None,
      doc: Arc::from(""),
      examples: vec![],
    }
  };

  let build_program = |entry_body: Vec<Calcit>, helper_body: Option<(Vec<Calcit>, bool)>| -> program::CompiledProgram {
    let mut defs = HashMap::new();
    let mut entry_deps = Vec::new();
    if let Some((body, reachable)) = helper_body {
      defs.insert(
        Arc::from("helper"),
        make_fn_entry("tests.wasm_target", "helper", body, Vec::new(), 2),
      );
      if reachable {
        entry_deps.push(program::DefId(2));
      }
    }
    defs.insert(
      Arc::from("main!"),
      make_fn_entry("tests.wasm_target", "main!", entry_body, entry_deps, 1),
    );
    HashMap::from([(Arc::from("tests.wasm_target"), program::CompiledFileData { defs })])
  };

  let try_prog = build_program(
    vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Try, Arc::from("tests.wasm_target")),
      Calcit::Number(1.0),
      Calcit::Nil,
    ])],
    None,
  );
  let err = validate_wasm_target_in_program(&try_prog, "tests.wasm_target", "main!", WasmTarget::Core, WasiWorld::Command)
    .expect_err("reachable try must fail target validation");
  assert!(err.contains("E_WASM_UNSUPPORTED_TRY"), "got: {err}");

  let eval_prog = build_program(
    vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Eval, Arc::from("tests.wasm_target")),
      Calcit::Nil,
    ])],
    None,
  );
  let err = validate_wasm_target_in_program(&eval_prog, "tests.wasm_target", "main!", WasmTarget::Core, WasiWorld::Command)
    .expect_err("reachable eval must fail target validation");
  assert!(err.contains("E_WASM_TARGET"), "got: {err}");

  let quote_prog = build_program(
    vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.wasm_target")),
      Calcit::Number(1.0),
    ])],
    None,
  );
  let err = validate_wasm_target_in_program(&quote_prog, "tests.wasm_target", "main!", WasmTarget::Core, WasiWorld::Command)
    .expect_err("reachable runtime quote must fail target validation");
  assert!(err.contains("unsupported runtime quote value in WASM"), "got: {err}");

  let helper_prog = build_program(vec![Calcit::Number(1.0)], Some((vec![Calcit::Proc(CalcitProc::FormatCirru)], true)));
  let err = validate_wasm_target_in_program(&helper_prog, "tests.wasm_target", "main!", WasmTarget::Core, WasiWorld::Command)
    .expect_err("reachable native-only proc in helper must fail target validation");
  assert!(
    err.contains("reachable `tests.wasm_target/helper` cannot compile") && err.contains("unsupported proc in WASM: format-cirru"),
    "got: {err}"
  );

  // Static quoted format-to-lisp, compile-time AnyDowncast type quote, non-tail quoted metadata leaf, and unreachable native helper pass target validation.
  let ok_prog = build_program(
    vec![
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.wasm_target")),
        Calcit::Symbol {
          sym: Arc::from("Number"),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("tests.wasm_target"),
            at_def: Arc::from("main!"),
          }),
          location: None,
        },
      ]),
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::AnyDowncast, Arc::from("tests.wasm_target")),
        Calcit::Number(1.0),
        Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.wasm_target")),
          Calcit::Symbol {
            sym: Arc::from("Number"),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: Arc::from("tests.wasm_target"),
              at_def: Arc::from("main!"),
            }),
            location: None,
          },
        ]),
      ]),
      Calcit::from(vec![
        Calcit::Proc(CalcitProc::FormatToLisp),
        Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::Quote, Arc::from("tests.wasm_target")),
          Calcit::Number(42.0),
        ]),
      ]),
    ],
    Some((vec![Calcit::Proc(CalcitProc::NativeGetDefDoc)], false)),
  );
  validate_wasm_target_in_program(&ok_prog, "tests.wasm_target", "main!", WasmTarget::Core, WasiWorld::Command)
    .expect("static format-to-lisp, AnyDowncast type quote, non-tail quote metadata leaf, and unreachable helpers must pass");
}

#[test]
fn union_equality_checks_non_colliding_members_and_cycles() {
  use calcit_core::calcit::CalcitUnionDef;
  use cirru_edn::EdnTag;

  std::thread::Builder::new()
    .stack_size(64 * 1024 * 1024)
    .spawn(|| {
      let _guard = calcit_core::program::lock_program_test_state();
      let ns = "tests.wasm_union_eq";
      let info = Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ns),
        at_def: Arc::from("eq-check"),
      });
      let sym = |name: &str| Calcit::Symbol {
        sym: Arc::from(name),
        info: info.clone(),
        location: None,
      };
      let list = |items: Vec<Calcit>| Calcit::from(items);
      let mk_union = |name: &str, member_forms: Vec<Calcit>| {
        let union_def = CalcitUnionDef::new(EdnTag::new(name), member_forms).with_definition_ref(ns, name);
        calcit_core::program::ProgramDefEntry {
          code: Calcit::UnionDef(Arc::new(union_def)),
          schema: super::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
          tags: Default::default(),
        }
      };

      let mut defs = HashMap::new();
      defs.insert(
        Arc::from("Shape"),
        mk_union(
          "Shape",
          vec![
            list(vec![sym("Map"), sym("Tag"), sym("Number")]),
            list(vec![sym("List"), sym("Number")]),
            list(vec![sym("Set"), sym("Tag")]),
          ],
        ),
      );
      defs.insert(Arc::from("TagOrStr"), mk_union("TagOrStr", vec![sym("Tag"), sym("String")]));
      defs.insert(
        Arc::from("StrOrList"),
        mk_union("StrOrList", vec![sym("String"), list(vec![sym("List"), sym("String")])]),
      );
      defs.insert(
        Arc::from("Tree"),
        mk_union(
          "Tree",
          vec![
            list(vec![sym("Map"), sym("Tag"), sym("Tree")]),
            list(vec![sym("List"), sym("Tree")]),
            list(vec![sym("Set"), sym("Tag")]),
            sym("String"),
          ],
        ),
      );
      defs.insert(
        Arc::from("NumOrMap"),
        mk_union("NumOrMap", vec![sym("Number"), list(vec![sym("Map"), sym("Tag"), sym("Number")])]),
      );
      defs.insert(Arc::from("BoolOrNum"), mk_union("BoolOrNum", vec![sym("Bool"), sym("Number")]));
      defs.insert(Arc::from("BoolOrTag"), mk_union("BoolOrTag", vec![sym("Bool"), sym("Tag")]));
      defs.insert(
        Arc::from("BadTree"),
        mk_union("BadTree", vec![list(vec![sym("Map"), sym("Tag"), sym("BadTree")]), sym("Number")]),
      );

      let core = calcit_core::load_core_snapshot().expect("embedded core");
      {
        let mut program_data = calcit_core::program::PROGRAM_CODE_DATA.write().unwrap();
        program_data.extend(calcit_core::program::extract_program_data(&core).expect("core source"));
        program_data.insert(
          Arc::from(ns),
          calcit_core::program::ProgramFileData {
            import_map: HashMap::new(),
            defs,
          },
        );
      }

      let tref = |name: &str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])));
      let shape_ty = tref("Shape");
      let tag_or_str_ty = tref("TagOrStr");
      let str_or_list_ty = tref("StrOrList");
      let tree_ty = tref("Tree");
      let num_or_map_ty = tref("NumOrMap");
      let bool_or_num_ty = tref("BoolOrNum");
      let bool_or_tag_ty = tref("BoolOrTag");
      let bad_tree_ty = tref("BadTree");

      let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
      let num_ty = Arc::new(CalcitTypeAnnotation::Number);
      let str_ty = Arc::new(CalcitTypeAnnotation::String);
      let map_tag_num_ty = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), num_ty.clone()));
      let list_shape_ty = Arc::new(CalcitTypeAnnotation::List(shape_ty.clone()));
      let map_shape_ty = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), shape_ty.clone()));
      let option_enum = super::tests_option_enum_def_for_codec();
      let opt_shape_ty = Arc::new(CalcitTypeAnnotation::Enum(option_enum.clone(), Arc::new(vec![shape_ty.clone()])));
      let list_bad_ty = Arc::new(CalcitTypeAnnotation::List(num_or_map_ty.clone()));
      let map_bad_ty = Arc::new(CalcitTypeAnnotation::Map(tag_ty, num_or_map_ty.clone()));
      let opt_bad_ty = Arc::new(CalcitTypeAnnotation::Enum(option_enum, Arc::new(vec![num_or_map_ty.clone()])));

      let env = WasmCompileEnv {
        instances: Default::default(),
        function_value_dependencies: Default::default(),
        dyn_traits: Default::default(),
        fn_index: HashMap::new(),
        fn_arity: HashMap::new(),
        fn_has_rest: HashMap::new(),
        fn_signatures: HashMap::new(),
        has_boxed_json_scalars: true,
        runtime_fn_index: HashMap::new(),
        tag_index: HashMap::new(),
        struct_layouts: Default::default(),
        enum_layouts: Default::default(),
        string_pool: HashMap::new(),
        atom_globals: HashMap::new(),
        atom_is_scalar: HashMap::new(),
        value_imports: HashMap::new(),
        static_fn_defs: HashMap::new(),
        closures: Default::default(),
        host_imports: HashMap::new(),
        target: WasmTarget::Core,
        boundary: WasmBoundary::Native,
        world: WasiWorld::Command,
        wasi_http_stream: None,
        any_type_table: Default::default(),
      };
      let mut ctx = WasmGenCtx::new(20, env);
      let mk_local = |idx, name, ty| {
        Calcit::Local(CalcitLocal {
          idx,
          sym: Arc::from(name),
          info: info.clone(),
          location: None,
          type_info: ty,
        })
      };

      let shape_v = mk_local(0, "shape-v", shape_ty);
      let tag_or_str_v = mk_local(1, "tag-or-str-v", tag_or_str_ty);
      let str_or_list_v = mk_local(2, "str-or-list-v", str_or_list_ty);
      let tree_v = mk_local(3, "tree-v", tree_ty);
      let num_or_map_v = mk_local(4, "num-or-map-v", num_or_map_ty);
      let bool_or_num_v = mk_local(5, "bool-or-num-v", bool_or_num_ty);
      let bool_or_tag_v = mk_local(6, "bool-or-tag-v", bool_or_tag_ty);
      let bad_tree_v = mk_local(7, "bad-tree-v", bad_tree_ty);
      let map_tag_num_v = mk_local(8, "map-tag-num-v", map_tag_num_ty);
      let str_v = mk_local(9, "str-v", str_ty);
      let num_v = mk_local(10, "num-v", num_ty);
      let dyn_v = mk_local(11, "dyn-v", super::DYNAMIC_TYPE.clone());
      let list_shape_v = mk_local(12, "list-shape-v", list_shape_ty);
      let map_shape_v = mk_local(13, "map-shape-v", map_shape_ty);
      let opt_shape_v = mk_local(14, "opt-shape-v", opt_shape_ty);
      let list_bad_v = mk_local(15, "list-bad-v", list_bad_ty);
      let map_bad_v = mk_local(16, "map-bad-v", map_bad_ty);
      let opt_bad_v = mk_local(17, "opt-bad-v", opt_bad_ty);

      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &shape_v, &shape_v, "=").expect("Shape vs Shape is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &shape_v, &map_tag_num_v, "=")
          .expect("Shape vs Map Tag Number is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &shape_v, &str_v, "=").expect("Shape vs String is statically disjoint"),
        Some(false)
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &shape_v, &num_v, "=").expect("Shape vs Number is statically disjoint"),
        Some(false)
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &tag_or_str_v, &tag_or_str_v, "=")
          .expect("TagOrStr vs TagOrStr is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &list_shape_v, &list_shape_v, "=")
          .expect("List<Shape> vs List<Shape> is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &map_shape_v, &map_shape_v, "=")
          .expect("Map<Tag, Shape> vs Map<Tag, Shape> is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &opt_shape_v, &opt_shape_v, "=")
          .expect("Option<Shape> vs Option<Shape> is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &tree_v, &tree_v, "=").expect("recursive Tree vs Tree is non-colliding"),
        None
      );
      assert_eq!(
        super::validate_wasm_equality_operands(&mut ctx, &str_or_list_v, &dyn_v, "=").expect("heap-only union vs Dynamic is safe"),
        None
      );

      for (label, lhs, rhs) in [
        ("NumOrMap", &num_or_map_v, &num_or_map_v),
        ("BoolOrNum", &bool_or_num_v, &bool_or_num_v),
        ("BoolOrTag", &bool_or_tag_v, &bool_or_tag_v),
        ("List<NumOrMap>", &list_bad_v, &list_bad_v),
        ("Map<Tag, NumOrMap>", &map_bad_v, &map_bad_v),
        ("Option<NumOrMap>", &opt_bad_v, &opt_bad_v),
        ("BadTree", &bad_tree_v, &bad_tree_v),
        ("Shape vs Dynamic", &shape_v, &dyn_v),
      ] {
        let err = super::validate_wasm_equality_operands(&mut ctx, lhs, rhs, "=")
          .expect_err(&format!("{label} must be rejected in scalar ABI"));
        assert!(err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "{label}: {err}");
      }

      calcit_core::program::PROGRAM_CODE_DATA.write().unwrap().remove(ns);
    })
    .expect("spawn union equality test thread")
    .join()
    .expect("union equality test thread panicked");
}

#[test]
fn turn_string_from_local_propagates_errors_and_compare_rejects_compounds() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: false,
    runtime_fn_index: HashMap::from([("__rt_str_compare".into(), 0)]),
    tag_index: HashMap::from([("string".into(), 12)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let mut turn_err_ctx = WasmGenCtx::new(1, env.clone());
  turn_err_ctx.locals.insert("x".into(), 0);
  let nil_err = super::strings::emit_turn_string_from_local_with_type(&mut turn_err_ctx, 0, Arc::new(CalcitTypeAnnotation::Nil))
    .expect_err("emit_turn_string_from_local_with_type must return Err for Nil instead of emitting Unreachable");
  assert!(nil_err.contains("turn-string cannot convert nil"), "got: {nil_err}");

  let mut list_cmp_ctx = WasmGenCtx::new(2, env.clone());
  list_cmp_ctx.locals.insert("xs".into(), 0);
  list_cmp_ctx.locals.insert("ys".into(), 1);
  let list_ty = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
  list_cmp_ctx
    .local_types
    .insert("xs".into(), WasmTypeEvidence::contract(list_ty.clone()));
  list_cmp_ctx.local_types.insert("ys".into(), WasmTypeEvidence::contract(list_ty));
  let mk_local = |idx: u16, sym: &str| {
    Calcit::Local(CalcitLocal {
      idx,
      sym: Arc::from(sym),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.compare"),
        at_def: Arc::from("cmp"),
      }),
      location: None,
      type_info: calcit_core::calcit::DYNAMIC_TYPE.clone(),
    })
  };
  let cmp_err = super::emit_proc_call(
    &mut list_cmp_ctx,
    &CalcitProc::NativeCompare,
    &[mk_local(0, "xs"), mk_local(1, "ys")],
  )
  .expect_err("WASM &compare must statically reject List operands");
  assert!(cmp_err.contains("E_WASM_COMPARE_UNSUPPORTED"), "got: {cmp_err}");

  let struct_def = Arc::new(CalcitStructDef {
    name: cirru_edn::EdnTag::from("Point"),
    definition_ref: Some(Arc::from("tests.compare/Point")),
    fields: Arc::new(vec![cirru_edn::EdnTag::from("x")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    field_defaults: Arc::new(vec![None]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let struct_ty = Arc::new(CalcitTypeAnnotation::Struct(struct_def, Arc::new(vec![])));
  let mut struct_cmp_ctx = WasmGenCtx::new(2, env.clone());
  struct_cmp_ctx.locals.insert("a".into(), 0);
  struct_cmp_ctx.locals.insert("b".into(), 1);
  struct_cmp_ctx
    .local_types
    .insert("a".into(), WasmTypeEvidence::contract(struct_ty.clone()));
  struct_cmp_ctx.local_types.insert("b".into(), WasmTypeEvidence::contract(struct_ty));
  let struct_cmp_err = super::emit_proc_call(
    &mut struct_cmp_ctx,
    &CalcitProc::NativeCompare,
    &[mk_local(0, "a"), mk_local(1, "b")],
  )
  .expect_err("WASM &compare must statically reject Struct operands");
  assert!(struct_cmp_err.contains("E_WASM_COMPARE_UNSUPPORTED"), "got: {struct_cmp_err}");

  let mut dyn_cmp_ctx = WasmGenCtx::new(2, env);
  dyn_cmp_ctx.locals.insert("a".into(), 0);
  dyn_cmp_ctx.locals.insert("b".into(), 1);
  super::emit_proc_call(&mut dyn_cmp_ctx, &CalcitProc::NativeCompare, &[mk_local(0, "a"), mk_local(1, "b")])
    .expect("Dynamic &compare emits runtime string/heap checks");
  assert!(
    dyn_cmp_ctx
      .instructions
      .iter()
      .any(|instr| matches!(instr, Instruction::Unreachable)),
    "Dynamic &compare must trap when encountering a non-string heap pointer at runtime"
  );
}

#[test]
fn assert_type_erased_dynamic_and_colliding_closed_containers_stay_rejected() {
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([
      ("__rt_value_equal".to_owned(), 0),
      ("__rt_f64_value_eq".to_owned(), 1),
      ("__rt_set_include".to_owned(), 2),
      ("__rt_set_find_elem".to_owned(), 3),
      ("__rt_map_assoc".to_owned(), 4),
      ("__rt_arena_alloc".to_owned(), 5),
      ("__rt_box_scalar_by_tag".to_owned(), 6),
    ]),
    tag_index: HashMap::from([
      ("nil".to_owned(), 0),
      ("bool".to_owned(), 1),
      ("number".to_owned(), 2),
      ("string".to_owned(), 3),
      ("tag".to_owned(), 4),
      ("list".to_owned(), 5),
      ("map".to_owned(), 6),
      ("set".to_owned(), 7),
      ("enum".to_owned(), 8),
      ("struct".to_owned(), 9),
      ("any-box".to_owned(), 10),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("neg"),
  });
  let dyn_local_id = CalcitLocal::track_sym(&Arc::from("dyn_v"));
  let dyn_local = Calcit::Local(CalcitLocal {
    idx: dyn_local_id,
    sym: Arc::from("dyn_v"),
    info: info.clone(),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let erased_dyn = Calcit::List(Arc::new(CalcitList::from(&[
    Calcit::Syntax(CalcitSyntax::AssertType, Arc::from("assert-type")),
    dyn_local,
    Calcit::Symbol {
      sym: Arc::from("Dynamic"),
      info: info.clone(),
      location: None,
    },
  ])));

  let mut eq_ctx = WasmGenCtx::new(1, env.clone());
  eq_ctx.locals.insert("dyn_v".into(), 0);
  let eq_err = super::validate_wasm_equality_operands(&mut eq_ctx, &erased_dyn, &Calcit::Number(1.0), "&=")
    .expect_err("assert-type-erased Dynamic must remain rejected in scalar equality");
  assert!(eq_err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "unexpected equality error: {eq_err}");

  let mut box_ctx = WasmGenCtx::new(1, env.clone());
  box_ctx.locals.insert("dyn_v".into(), 0);
  box_ctx
    .local_types
    .insert("dyn_v".into(), super::WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone()));
  let box_err = super::emit_storage_value(&mut box_ctx, &erased_dyn, super::NativeValRepr::F64, &super::OpenStorage::Boxed)
    .expect_err("assert-type-erased Dynamic must not silently box as a proven scalar");
  assert!(box_err.contains("E_WASM_NIL_TYPE_EVIDENCE"), "unexpected boxing error: {box_err}");

  // Closed colliding Set and Map mutations must still fail with E_WASM_SET_ELEMENT_KIND.
  let set_num_local_id = CalcitLocal::track_sym(&Arc::from("s_num"));
  let set_num_ty = Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number)));
  let set_num_local = Calcit::Local(CalcitLocal {
    idx: set_num_local_id,
    sym: Arc::from("s_num"),
    info: info.clone(),
    location: None,
    type_info: set_num_ty.clone(),
  });
  let mut set_ctx = WasmGenCtx::new(1, env.clone());
  set_ctx.locals.insert("s_num".into(), 0);
  set_ctx
    .local_types
    .insert("s_num".into(), super::WasmTypeEvidence::contract(set_num_ty));
  let set_err = super::emit_proc_call(&mut set_ctx, &CalcitProc::NativeInclude, &[set_num_local, Calcit::Bool(true)])
    .expect_err("closed Set<Number> include Bool must stay rejected");
  assert!(set_err.contains("E_WASM_SET_ELEMENT_KIND"), "unexpected set error: {set_err}");

  let map_num_local_id = CalcitLocal::track_sym(&Arc::from("m_num"));
  let map_num_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Number),
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  let map_num_local = Calcit::Local(CalcitLocal {
    idx: map_num_local_id,
    sym: Arc::from("m_num"),
    info,
    location: None,
    type_info: map_num_ty.clone(),
  });
  let mut map_ctx = WasmGenCtx::new(1, env);
  map_ctx.locals.insert("m_num".into(), 0);
  map_ctx
    .local_types
    .insert("m_num".into(), super::WasmTypeEvidence::contract(map_num_ty));
  let map_err = super::emit_proc_call(
    &mut map_ctx,
    &CalcitProc::NativeMapAssoc,
    &[map_num_local, Calcit::Bool(true), Calcit::Number(2.0)],
  )
  .expect_err("closed Map<Number, Number> assoc Bool key must stay rejected");
  assert!(map_err.contains("E_WASM_SET_ELEMENT_KIND"), "unexpected map error: {map_err}");

  let _ = dyn_local;
}

#[test]
fn reachable_recur_and_callable_inference_prune_folded_nil_and_empty_destruct_list() {
  use super::type_evidence::{has_reachable_recur, infer_wasm_callable_result};
  use super::{CalcitFnArgs, OpenStorage};
  use calcit_core::calcit::{CalcitFn, CalcitFnCallShape, CalcitFnUsageMeta};
  use std::collections::HashSet;

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let ctx = WasmGenCtx::new(1, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("apply-many"),
  });
  let local = |name: &str, ty: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from(name)),
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info: ty,
    })
  };
  let list_destruct_proto = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/ListDestruct")),
      name: EdnTag::new("ListDestruct"),
      fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit_core::calcit::DYNAMIC_TYPE.clone(); 2]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        CalcitTypeAnnotation::TypeVar(Arc::from("T")).to_calcit(),
        CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))).to_calcit(),
      ]))),
    ],
  );
  let list_destruct = Arc::new(CalcitEnumDef::from_struct(list_destruct_proto).expect("valid ListDestruct enum"));

  let base_local = local("base", super::DYNAMIC_TYPE.clone());
  let texts_type = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
  let texts_local = local("texts", texts_type.clone());
  let text_local = local("text", Arc::new(CalcitTypeAnnotation::String));
  let rest_local = local("rest", texts_type.clone());
  let destruct_call = Calcit::from(vec![
    Calcit::Import(CalcitImport {
      ns: Arc::from(calcit_core::calcit::CORE_NS),
      def: Arc::from("destruct-list"),
      info: Arc::new(ImportInfo::SameFile {
        at_def: Arc::from("apply-many"),
      }),
      def_id: None,
    }),
    texts_local,
  ]);
  let match_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Match, Arc::from(calcit_core::calcit::CORE_NS)),
    destruct_call,
    Calcit::EnumDef(list_destruct),
    Calcit::from(vec![
      Calcit::from(vec![Calcit::from(vec![Calcit::tag("none")]), base_local.clone()]),
      Calcit::from(vec![
        Calcit::from(vec![Calcit::tag("some"), text_local, rest_local.clone()]),
        Calcit::from(vec![
          Calcit::Proc(CalcitProc::Recur),
          local("text", Arc::new(CalcitTypeAnnotation::String)),
          rest_local,
        ]),
      ]),
      Calcit::Nil,
    ]),
  ]);
  let body_form = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), base_local.clone()]),
    base_local,
    match_form,
  ]);
  let body = vec![body_form];

  let empty_list = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
  let nonempty_list = Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::new_str("hi")]);
  let empty_ev = super::infer_wasm_evidence(&ctx, &empty_list);
  let runtime_list_ev = WasmTypeEvidence::contract(texts_type.clone());

  // Folded `(if (nil? base) base ...)` and folded empty `destruct-list` keep `has_reachable_recur` false.
  let scope_num_empty = HashMap::from([
    (
      "base".to_owned(),
      WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
    ),
    ("texts".to_owned(), empty_ev),
  ]);
  assert!(!has_reachable_recur(
    &ctx,
    &body,
    &scope_num_empty,
    &HashMap::new(),
    &mut HashSet::new()
  ));

  let scope_nil_runtime = HashMap::from([
    ("base".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil))),
    ("texts".to_owned(), runtime_list_ev),
  ]);
  assert!(!has_reachable_recur(
    &ctx,
    &body,
    &scope_nil_runtime,
    &HashMap::new(),
    &mut HashSet::new()
  ));

  let apply_many_fn = Calcit::Fn {
    id: Arc::from("apply-many"),
    info: Arc::new(CalcitFn {
      name: Arc::from("apply-many"),
      def_ns: Arc::from("app.main"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Default::default(),
      args: Arc::new(CalcitFnArgs::Args(vec![
        CalcitLocal::track_sym(&Arc::from("base")),
        CalcitLocal::track_sym(&Arc::from("texts")),
      ])),
      call_shape: CalcitFnCallShape::fixed(2),
      body,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: super::DYNAMIC_TYPE.clone(),
      arg_types: vec![super::DYNAMIC_TYPE.clone(), texts_type.clone()],
      rest_type: None,
    }),
  };

  let mut caller_locals = HashMap::new();
  caller_locals.insert("xs".to_owned(), WasmTypeEvidence::contract(texts_type));
  let runtime_texts_arg = local("xs", Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))));

  let call_num_empty = Calcit::from(vec![apply_many_fn.clone(), Calcit::Number(1.0), empty_list.clone()]);
  let ev_num_empty = infer_wasm_callable_result(
    &ctx,
    &call_num_empty,
    &[Calcit::Number(1.0), empty_list.clone()],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Number and empty list");
  assert_eq!(ev_num_empty.annotation.as_ref(), &CalcitTypeAnnotation::Number);
  assert_eq!(ev_num_empty.storage, OpenStorage::Unspecified);

  let call_false_empty = Calcit::from(vec![apply_many_fn.clone(), Calcit::Bool(false), empty_list.clone()]);
  let ev_false_empty = infer_wasm_callable_result(
    &ctx,
    &call_false_empty,
    &[Calcit::Bool(false), empty_list],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Bool and empty list");
  assert_eq!(ev_false_empty.annotation.as_ref(), &CalcitTypeAnnotation::Bool);
  assert_eq!(ev_false_empty.storage, OpenStorage::Unspecified);

  let call_nil_nonempty = Calcit::from(vec![apply_many_fn.clone(), Calcit::Nil, nonempty_list.clone()]);
  let ev_nil_nonempty = infer_wasm_callable_result(
    &ctx,
    &call_nil_nonempty,
    &[Calcit::Nil, nonempty_list.clone()],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Nil and non-empty list");
  assert_eq!(ev_nil_nonempty.annotation.as_ref(), &CalcitTypeAnnotation::Nil);
  assert_eq!(ev_nil_nonempty.storage, OpenStorage::Unspecified);

  let call_nil_runtime = Calcit::from(vec![apply_many_fn.clone(), Calcit::Nil, runtime_texts_arg.clone()]);
  let ev_nil_runtime = infer_wasm_callable_result(
    &ctx,
    &call_nil_runtime,
    &[Calcit::Nil, runtime_texts_arg.clone()],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Nil and runtime list");
  assert_eq!(ev_nil_runtime.annotation.as_ref(), &CalcitTypeAnnotation::Nil);
  assert_eq!(ev_nil_runtime.storage, OpenStorage::Unspecified);

  let call_num_nonempty = Calcit::from(vec![apply_many_fn.clone(), Calcit::Number(1.0), nonempty_list.clone()]);
  let ev_num_nonempty = infer_wasm_callable_result(
    &ctx,
    &call_num_nonempty,
    &[Calcit::Number(1.0), nonempty_list],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Number and non-empty list");
  assert_eq!(ev_num_nonempty.annotation.as_ref(), &CalcitTypeAnnotation::Dynamic);
  assert_eq!(ev_num_nonempty.storage, OpenStorage::Boxed);

  let call_zero_runtime = Calcit::from(vec![apply_many_fn, Calcit::Number(0.0), runtime_texts_arg.clone()]);
  let ev_zero_runtime = infer_wasm_callable_result(
    &ctx,
    &call_zero_runtime,
    &[Calcit::Number(0.0), runtime_texts_arg],
    &caller_locals,
    &HashMap::new(),
    &mut HashSet::new(),
  )
  .expect("apply-many on Number 0 and runtime list");
  assert_eq!(ev_zero_runtime.annotation.as_ref(), &CalcitTypeAnnotation::Dynamic);
  assert_eq!(ev_zero_runtime.storage, OpenStorage::Boxed);
}

#[test]
fn generic_mutual_recursion_with_nil_predicate_specializes_scalars_and_bounds_growth() {
  let type_var_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("walk"),
  });
  let local = |name: &str, ty: Arc<CalcitTypeAnnotation>| {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from(name)),
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
      type_info: ty,
    })
  };
  let hop_ref = CalcitImport {
    ns: Arc::from("app.main"),
    def: Arc::from("hop"),
    info: Arc::new(ImportInfo::SameFile { at_def: Arc::from("walk") }),
    def_id: None,
  };
  let walk_ref = CalcitImport {
    ns: Arc::from("app.main"),
    def: Arc::from("walk"),
    info: Arc::new(ImportInfo::SameFile { at_def: Arc::from("hop") }),
    def_id: None,
  };
  let walk_body = vec![Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NilQuestion), local("x", type_var_t.clone())]),
    Calcit::Number(10.0),
    Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeLessThan),
        local("n", num_ty.clone()),
        Calcit::Number(1.0),
      ]),
      Calcit::Number(20.0),
      Calcit::from(vec![
        Calcit::Import(hop_ref),
        local("x", type_var_t.clone()),
        Calcit::from(vec![
          Calcit::Proc(CalcitProc::NativeMinus),
          local("n", num_ty.clone()),
          Calcit::Number(1.0),
        ]),
      ]),
    ]),
  ])];
  let hop_body = vec![Calcit::from(vec![
    Calcit::Import(walk_ref),
    local("x", type_var_t.clone()),
    local("n", num_ty.clone()),
  ])];
  let static_fn_defs = HashMap::from([
    (
      "app.main/walk".to_owned(),
      Arc::new(StaticFnDef {
        recursive_name: Some("app.main/walk".to_owned()),
        params: vec!["x".to_owned(), "n".to_owned()],
        body: walk_body,
        arg_types: vec![type_var_t.clone(), num_ty.clone()],
        callback_arities: HashMap::new(),
        fixed_arity: true,
        rest_arity: None,
        nil_sensitive: true,
        trait_sensitive: false,
        method_sensitive: false,
        open_dynamic_cycle: false,
      }),
    ),
    (
      "app.main/hop".to_owned(),
      Arc::new(StaticFnDef {
        recursive_name: Some("app.main/hop".to_owned()),
        params: vec!["x".to_owned(), "n".to_owned()],
        body: hop_body,
        arg_types: vec![type_var_t.clone(), num_ty.clone()],
        callback_arities: HashMap::new(),
        fixed_arity: true,
        rest_arity: None,
        nil_sensitive: true,
        trait_sensitive: false,
        method_sensitive: false,
        open_dynamic_cycle: false,
      }),
    ),
  ]);
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::from([("app.main/walk".to_owned(), 0), ("app.main/hop".to_owned(), 1)]),
    fn_arity: HashMap::from([("app.main/walk".to_owned(), 2), ("app.main/hop".to_owned(), 2)]),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::from([("nil".to_owned(), 0), ("bool".to_owned(), 1), ("number".to_owned(), 2)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs,
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let mut caller = WasmGenCtx::new(0, env.clone());
  for scalar in [Calcit::Number(0.0), Calcit::Bool(false), Calcit::Nil] {
    assert!(
      super::emit_specialized_static_call(&mut caller, "app.main/walk", &[scalar, Calcit::Number(2.0)])
        .expect("walk specializes scalar argument cleanly")
    );
  }
  let initial_count = env.instances.borrow().entries.len();
  assert_eq!(initial_count, 3, "0, false, and nil must reserve 3 distinct instances");
  let mut cursor = 0;
  while cursor < env.instances.borrow().entries.len() {
    let instance = env.instances.borrow().entries[cursor].clone();
    cursor += 1;
    let compiled = super::specialization::compile_instance(&instance, &env)
      .expect("generic mutual recursion walk/hop must reuse its own instance without E_WASM_CALL_SPECIALIZATION");
    if instance.qualified == "app.main/walk" {
      let expected_const = if matches!(instance.types[0].annotation.as_ref(), CalcitTypeAnnotation::Nil) {
        10.0
      } else {
        20.0
      };
      assert!(
        compiled
          .instructions
          .iter()
          .any(|instr| matches!(instr, Instruction::F64Const(v) if f64::from(*v) == expected_const)),
        "expected {expected_const} in walk instance for {}",
        instance.types[0].annotation.to_brief_string()
      );
    } else {
      assert!(
        compiled.instructions.iter().any(|instr| matches!(instr, Instruction::Call(_))),
        "hop instance must call specialized walk"
      );
    }
  }
  assert_eq!(
    env.instances.borrow().entries.len(),
    5,
    "walk reserves 3 instances (0, false, nil) and folded nil elides hop(nil)"
  );

  // Growing generic type across the mutual cycle must still fail with E_WASM_CALL_SPECIALIZATION.
  let mut growing_env = env;
  growing_env.instances = Default::default();
  growing_env.static_fn_defs.insert(
    "app.main/hop".to_owned(),
    Arc::new(StaticFnDef {
      recursive_name: Some("app.main/hop".to_owned()),
      params: vec!["x".to_owned(), "n".to_owned()],
      body: vec![Calcit::from(vec![
        Calcit::Import(CalcitImport {
          ns: Arc::from("app.main"),
          def: Arc::from("walk"),
          info: Arc::new(ImportInfo::SameFile { at_def: Arc::from("hop") }),
          def_id: None,
        }),
        Calcit::from(vec![Calcit::Proc(CalcitProc::List), local("x", type_var_t.clone())]),
        local("n", num_ty.clone()),
      ])],
      arg_types: vec![type_var_t, num_ty],
      callback_arities: HashMap::new(),
      fixed_arity: true,
      rest_arity: None,
      nil_sensitive: true,
      trait_sensitive: false,
      method_sensitive: false,
      open_dynamic_cycle: false,
    }),
  );
  let mut growing_caller = WasmGenCtx::new(0, growing_env.clone());
  super::emit_specialized_static_call(&mut growing_caller, "app.main/walk", &[Calcit::Number(0.0), Calcit::Number(2.0)])
    .expect("initial walk call reserves instance");
  let mut g_cursor = 0;
  let mut rejected = None;
  while g_cursor < growing_env.instances.borrow().entries.len() {
    let instance = growing_env.instances.borrow().entries[g_cursor].clone();
    g_cursor += 1;
    if let Err(err) = super::specialization::compile_instance(&instance, &growing_env) {
      rejected = Some(err);
      break;
    }
  }
  let err = rejected.expect("growing generic mutual recursion must remain rejected");
  assert!(err.starts_with("E_WASM_CALL_SPECIALIZATION:"), "{err}");
}

#[test]
fn validate_wasm_target_rejects_js_string_primitives() {
  for proc in [
    CalcitProc::NativeJsStrCheck,
    CalcitProc::NativeJsStrToUpperCase,
    CalcitProc::NativeJsStrToLowerCase,
    CalcitProc::NativeJsStrReplace,
    CalcitProc::NativeJsStrReplaceRegex,
    CalcitProc::NativeJsStrCharCodeAt,
  ] {
    let expr = Calcit::from(vec![Calcit::Proc(proc), Calcit::new_str("abc")]);
    let err = super::validation::find_unsupported_wasm_runtime_construct(&expr, "app.main/demo")
      .expect("WASM validation must reject JS string primitive");
    assert!(
      err.starts_with("E_WASM_UNSUPPORTED_JS_FFI:"),
      "expected E_WASM_UNSUPPORTED_JS_FFI, got: {err}"
    );
  }
}

#[test]
fn validate_wasm_target_rejects_js_callable_primitive() {
  let expr = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeJsCallableCheck), Calcit::Nil]);
  let err = super::validation::find_unsupported_wasm_runtime_construct(&expr, "app.main/demo")
    .expect("WASM validation must reject JS callable primitive");
  assert!(
    err.starts_with("E_WASM_UNSUPPORTED_JS_FFI:"),
    "expected E_WASM_UNSUPPORTED_JS_FFI, got: {err}"
  );
}

#[test]
fn inline_closure_metadata_hint_filtering_and_callable_return_inference() {
  use super::specialization::is_closure_metadata_hint;
  use super::type_evidence::infer_inline_closure_result;
  use std::collections::HashSet;

  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("inline-hint"),
  });
  let hint_fn = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::HintFn, Arc::from("hint-fn")),
    Calcit::from(vec![Calcit::Symbol {
      sym: Arc::from("return-type"),
      info: info.clone(),
      location: None,
    }]),
  ]);
  assert!(is_closure_metadata_hint(&hint_fn));
  assert!(!is_closure_metadata_hint(&Calcit::Number(1.0)));

  let x_id = CalcitLocal::track_sym(&Arc::from("x"));
  let x_local = Calcit::Local(CalcitLocal {
    idx: x_id,
    sym: Arc::from("x"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let closure = Arc::new(InlineClosure {
    params: vec!["x".to_owned()],
    required: 1,
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    return_type: Some(Arc::new(CalcitTypeAnnotation::Number)),
    body: vec![
      Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), x_local, Calcit::Number(1.0)]),
      hint_fn,
    ],
    ..InlineClosure::default()
  });

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let ctx = WasmGenCtx::new(1, env);
  let mut visiting = HashSet::new();
  let result = infer_inline_closure_result(
    &ctx,
    &closure,
    &[Calcit::Number(41.0)],
    &HashMap::new(),
    &HashMap::new(),
    &mut visiting,
  )
  .expect("trailing HintFn metadata must be skipped to infer closure body");
  assert_eq!(*result.annotation, CalcitTypeAnnotation::Number);
}

#[test]
fn literal_fields_boxable_nested_map_allows_boxed_assert_type_and_rejects_unproven_dynamic() {
  use super::{LiteralField, OpenStorage, assert_type_target_open_storage_from_flags, literal_fields_are_boxable};

  let inner_fields = BTreeMap::from([(
    "b".to_owned(),
    LiteralField {
      ty: Arc::new(CalcitTypeAnnotation::String),
      fields: None,
      boxed_storage: false,
    },
  )]);
  let outer_fields = Arc::new(BTreeMap::from([
    (
      "a".to_owned(),
      LiteralField {
        ty: Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          super::DYNAMIC_TYPE.clone(),
        )),
        fields: Some(Arc::new(inner_fields)),
        boxed_storage: false,
      },
    ),
    (
      "c".to_owned(),
      LiteralField {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        fields: None,
        boxed_storage: false,
      },
    ),
  ]));
  assert!(literal_fields_are_boxable(Some(&outer_fields)));

  let target_ty = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), super::DYNAMIC_TYPE.clone());
  assert_eq!(
    assert_type_target_open_storage_from_flags(
      &OpenStorage::Unspecified,
      &target_ty,
      || false,
      || literal_fields_are_boxable(Some(&outer_fields)),
    ),
    Some(OpenStorage::MapValues(Box::new(OpenStorage::Boxed)))
  );
  assert_eq!(
    assert_type_target_open_storage_from_flags(&OpenStorage::Unspecified, &target_ty, || false, || false),
    None
  );
}

fn empty_test_wasm_env() -> WasmCompileEnv {
  WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: false,
    runtime_fn_index: HashMap::from([
      ("__rt_alloc".to_owned(), 1),
      ("__rt_box_scalar".to_owned(), 2),
      ("__rt_box_scalar_by_tag".to_owned(), 3),
      ("__rt_map_linearize".to_owned(), 4),
      ("__rt_map_from_flat".to_owned(), 5),
      ("__rt_value_equal".to_owned(), 6),
    ]),
    tag_index: HashMap::from([
      ("number".to_owned(), 1),
      ("bool".to_owned(), 2),
      ("tag".to_owned(), 3),
      ("nil".to_owned(), 4),
      ("unit".to_owned(), 5),
      ("string".to_owned(), 6),
      ("list".to_owned(), 7),
      ("map".to_owned(), 8),
      ("set".to_owned(), 9),
      ("fn".to_owned(), 10),
    ]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  }
}

#[test]
fn boxed_equality_map_keys_tuple_slots_and_ref_reset_preserve_heap_and_non_tag_keys() {
  use super::{OpenStorage, WasmTypeEvidence, emit_box_f64_by_type_with_hint, emit_box_map_entries, emit_ref_reset};
  use wasm_encoder::Instruction;

  let env = empty_test_wasm_env();
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("regressions"),
  });

  // 1. Variadic equality coerces all numbers when any operand is boxed Dynamic.
  let boxed_dyn_id = CalcitLocal::track_sym(&Arc::from("boxed_dyn"));
  let boxed_dyn = Calcit::Local(CalcitLocal {
    idx: boxed_dyn_id,
    sym: Arc::from("boxed_dyn"),
    info: info.clone(),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  for args in [
    [Calcit::Number(0.0), Calcit::Number(0.0), boxed_dyn.clone()],
    [boxed_dyn, Calcit::Number(0.0), Calcit::Number(0.0)],
  ] {
    let mut eq_ctx = WasmGenCtx::new(1, env.clone());
    eq_ctx.locals.insert("boxed_dyn".into(), 0);
    eq_ctx.local_types.insert(
      "boxed_dyn".into(),
      WasmTypeEvidence {
        storage: OpenStorage::Boxed,
        ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
      },
    );
    super::equality::emit_variadic_equals(&mut eq_ctx, &args).expect("variadic equals with boxed dynamic compiles");
    assert!(
      !eq_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::F64Eq)),
      "variadic equality with a boxed operand must not compare raw f64 vs boxed pointer"
    );
    assert_eq!(
      eq_ctx
        .instructions
        .iter()
        .filter(|ins| matches!(ins, Instruction::I32Const(v) if *v == super::HEAP_MAGIC))
        .count(),
      2,
      "variadic equality with a boxed operand must bump-box both unboxed number operands"
    );
    assert_eq!(
      eq_ctx.instructions.iter().filter(|ins| matches!(ins, Instruction::Call(6))).count(),
      2,
      "variadic equality with a boxed operand must compare both pairs via __rt_value_equal"
    );
  }

  // 2. emit_box_map_entries loads map keys as f64 without truncating non-Tag keys with I32TruncF64U.
  let mut map_ctx = WasmGenCtx::new(1, env.clone());
  let src_map_local = map_ctx.alloc_local();
  emit_box_map_entries(&mut map_ctx, src_map_local, |ctx, _key_raw, val_raw, _was_strict_boxed| {
    ctx.emit(Instruction::LocalGet(val_raw));
    Ok(())
  })
  .expect("emit_box_map_entries succeeds");
  assert_eq!(
    map_ctx
      .instructions
      .iter()
      .filter(|ins| matches!(ins, Instruction::I32TruncF64U))
      .count(),
    1,
    "only the map container pointer itself should truncate via I32TruncF64U, not flat map keys"
  );

  // 3. emit_box_f64_by_type_with_hint does not double-box an already-boxed Tuple slot.
  let mut tuple_ctx = WasmGenCtx::new(1, env.clone());
  let tuple_local = tuple_ctx.alloc_local();
  let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Number),
    Arc::new(CalcitTypeAnnotation::String),
  ])));
  let tuple_storage = OpenStorage::List(vec![OpenStorage::Boxed, OpenStorage::Unspecified].into());
  emit_box_f64_by_type_with_hint(&mut tuple_ctx, tuple_local, &tuple_ty, &tuple_storage, None)
    .expect("tuple with pre-boxed slot succeeds");
  assert_eq!(
    tuple_ctx
      .instructions
      .iter()
      .filter(|ins| matches!(ins, Instruction::I32Const(v) if *v == super::HEAP_MAGIC))
      .count(),
    1,
    "only the outer typed list container should allocate, without re-boxing already-boxed slots"
  );

  // 4. emit_ref_reset into an OpenStorage::Boxed ref atom records is_heap = 1.
  let ref_id = CalcitLocal::track_sym(&Arc::from("boxed_ref"));
  let ref_local = Calcit::Local(CalcitLocal {
    idx: ref_id,
    sym: Arc::from("boxed_ref"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Ref(super::DYNAMIC_TYPE.clone(), Default::default())),
  });
  let mut ref_ctx = WasmGenCtx::new(1, env.clone());
  ref_ctx.locals.insert("boxed_ref".into(), 0);
  ref_ctx.local_types.insert(
    "boxed_ref".into(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Ref(super::DYNAMIC_TYPE.clone(), Default::default())))
    },
  );
  emit_ref_reset(&mut ref_ctx, &ref_local, &Calcit::Number(42.0)).expect("emit_ref_reset on boxed atom succeeds");
  assert!(
    ref_ctx
      .instructions
      .windows(2)
      .any(|w| matches!(w, [Instruction::I32Const(1), Instruction::I32Store(_)])),
    "boxed atom reset with scalar payload must store is_heap = 1"
  );

  // 5. Synthetic StructValue codec_hint boxing guards scalars against double-boxing when the map already has MAP_VAL_STRICT_BOXED_FLAG.
  let mut synth_env = env;
  synth_env.tag_index.insert("false".into(), 14);
  synth_env.tag_index.insert("bool".into(), 15);
  let mut synth_ctx = WasmGenCtx::new(1, synth_env);
  let synth_local = synth_ctx.alloc_local();
  let synth_def = Arc::new(calcit_core::calcit::CalcitStructDef {
    definition_ref: None,
    name: cirru_edn::EdnTag::from("__wasm_literal_map__"),
    fields: Arc::new(vec![cirru_edn::EdnTag::from("false")]),
    declaration_fields: None,
    field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Bool)]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
  });
  let synth_hint = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::StructValue(synth_def.clone())),
    Arc::new(CalcitTypeAnnotation::Struct(synth_def, Arc::new(vec![]))),
  ));
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Tag),
    super::DYNAMIC_TYPE.clone(),
  ));
  emit_box_f64_by_type_with_hint(&mut synth_ctx, synth_local, &map_ty, &OpenStorage::Unspecified, Some(&synth_hint))
    .expect("synthetic map boxing with Bool field succeeds");
  assert!(
    synth_ctx
      .instructions
      .iter()
      .any(|ins| matches!(ins, Instruction::I32Const(v) if *v == super::heap::MAP_VAL_STRICT_BOXED_FLAG as i32)),
    "synthetic map boxing must inspect MAP_VAL_STRICT_BOXED_FLAG before boxing nested scalar entries"
  );
}

#[test]
fn closure_return_specialization_avoids_capture_preserves_lexical_locals_and_rejects_impure_let_predicates() {
  use super::specialization::{resolve_inline_closure_in_scope, static_type_predicate_in_scope};
  use super::{InlineClosure, WasmTypeEvidence};

  let env = empty_test_wasm_env();
  let ctx = WasmGenCtx::new(1, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.wasm"),
    at_def: Arc::from("closure-regressions"),
  });

  // 1. static_type_predicate_in_scope refuses CoreLet forms that have effects or non-hint leading body items.
  let side_effect = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Reset, Arc::from("reset!")),
    Calcit::Symbol {
      sym: Arc::from("*cell"),
      info: info.clone(),
      location: None,
    },
    Calcit::Number(1.0),
  ]);
  let impure_empty_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("let")),
    Calcit::from(vec![]),
    side_effect.clone(),
    Calcit::Bool(true),
  ]);
  assert_eq!(
    static_type_predicate_in_scope(&ctx, &impure_empty_let, &HashMap::new(), &HashMap::new()),
    None
  );
  let unused_sym = Calcit::Symbol {
    sym: Arc::from("_"),
    info: info.clone(),
    location: None,
  };
  let impure_bound_let = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("let")),
    Calcit::from(vec![unused_sym, side_effect]),
    Calcit::Bool(true),
  ]);
  assert_eq!(
    static_type_predicate_in_scope(&ctx, &impure_bound_let, &HashMap::new(), &HashMap::new()),
    None
  );

  // 2. resolve_inline_closure_in_scope prevents variable capture when substituting caller variable `y` into `(fn (y) ...)`.
  let x_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("x")),
    sym: Arc::from("x"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let y_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("y")),
    sym: Arc::from("y"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let z_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("z")),
    sym: Arc::from("z"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let inner_fn = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::Defn, Arc::from("defn")),
    Calcit::Symbol {
      sym: Arc::from("fn%inner"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.wasm"),
        at_def: Arc::from("closure-regressions"),
      }),
      location: None,
    },
    Calcit::from(vec![y_local.clone()]),
    Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAdd), x_local, y_local.clone(), z_local]),
  ]);
  let maker = Arc::new(InlineClosure {
    params: vec!["x".to_owned()],
    required: 1,
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
    body: vec![inner_fn],
    captured_locals: HashMap::from([("z".to_owned(), 10)]),
    captured_local_types: HashMap::from([("z".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)))]),
    ..InlineClosure::default()
  });
  let mut caller_ctx = ctx;
  caller_ctx.locals.insert("y".to_owned(), 20);
  caller_ctx.locals.insert("z".to_owned(), 99);
  let caller_types = HashMap::from([
    ("y".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))),
    ("z".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))),
  ]);
  let caller_closures = HashMap::from([("maker".to_owned(), maker)]);
  let maker_ref = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("maker")),
    sym: Arc::from("maker"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.wasm"),
      at_def: Arc::from("closure-regressions"),
    }),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let capturing_call = Calcit::from(vec![maker_ref.clone(), y_local]);
  assert!(
    resolve_inline_closure_in_scope(&caller_ctx, &capturing_call, &caller_types, &caller_closures).is_none(),
    "substituting `y` under `(fn (y) ...)` must bail out instead of capturing parameter `y`"
  );

  // 3. Resolving `(maker 1)` preserves callee lexical capture `z = 10`, ignoring caller `z = 99`.
  let safe_call = Calcit::from(vec![maker_ref, Calcit::Number(1.0)]);
  let resolved = resolve_inline_closure_in_scope(&caller_ctx, &safe_call, &caller_types, &caller_closures)
    .expect("non-capturing maker call resolves returned inline closure");
  assert_eq!(resolved.captured_locals.get("z").copied(), Some(10));
}

#[test]
fn list_concat_spread_evidence_joins_prefix_and_spread_element_types() {
  let env = empty_test_wasm_env();
  let ctx = WasmGenCtx::new(1, env);
  let str_prefix = Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::new_str("x")]);
  let num_prefix = Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(2.0)]);
  let num_spread = Calcit::from(vec![
    Calcit::Proc(CalcitProc::List),
    Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(1.0)]),
  ]);

  let mixed_concat = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from("call-spread")),
    Calcit::Proc(CalcitProc::NativeListConcat),
    str_prefix,
    Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("arg-spread")),
    num_spread.clone(),
  ]);
  let mixed_ev = super::infer_wasm_value_evidence(&ctx, &mixed_concat).expect("mixed concat produces evidence");
  assert_eq!(*mixed_ev.annotation, CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone()));

  let num_concat = Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CallSpread, Arc::from("call-spread")),
    Calcit::Proc(CalcitProc::NativeListConcat),
    num_prefix,
    Calcit::Syntax(CalcitSyntax::ArgSpread, Arc::from("arg-spread")),
    num_spread,
  ]);
  let num_ev = super::infer_wasm_value_evidence(&ctx, &num_concat).expect("homogeneous concat produces evidence");
  assert_eq!(
    *num_ev.annotation,
    CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))
  );
}

#[test]
fn heterogeneous_literal_map_with_scalars_boxes_values_while_homogeneous_stays_raw() {
  use super::OpenStorage;
  let mixed = vec![
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil)),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool)),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::String)),
  ];
  assert_eq!(OpenStorage::map_value_storage(&mixed, false, true), Some(OpenStorage::Boxed));

  let homogeneous_numbers = vec![
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
  ];
  assert_eq!(
    OpenStorage::map_value_storage(&homogeneous_numbers, true, true),
    Some(OpenStorage::RawScalar)
  );

  let all_strings = vec![
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::String)),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::String)),
  ];
  assert_eq!(
    OpenStorage::map_value_storage(&all_strings, false, true),
    Some(OpenStorage::Unspecified)
  );
}

#[test]
fn boxed_nth_and_boxed_f64_fallback_preserve_storage_and_numbers() {
  use super::structs::BoxedF64Fallback;
  use super::{NullableOrigin, OpenStorage};

  assert_eq!(
    BoxedF64Fallback::from_type_annotation(&Arc::new(CalcitTypeAnnotation::Nil)),
    BoxedF64Fallback::NilOnly
  );
  assert_eq!(
    BoxedF64Fallback::from_type_annotation(&Arc::new(CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::String),
      NullableOrigin::Inferred,
    ))),
    BoxedF64Fallback::NilOnly
  );
  assert_eq!(
    BoxedF64Fallback::from_type_annotation(&Arc::new(CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::Tag),
      NullableOrigin::Inferred,
    ))),
    BoxedF64Fallback::NilOrTag
  );
  assert_eq!(
    BoxedF64Fallback::from_type_annotation(&Arc::new(CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::Number),
      NullableOrigin::Inferred,
    ))),
    BoxedF64Fallback::NullableNumber
  );
  assert_eq!(
    BoxedF64Fallback::from_type_annotation(&Arc::new(CalcitTypeAnnotation::Dynamic)),
    BoxedF64Fallback::None
  );

  let empty_env = || WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };

  let mut ctx = WasmGenCtx::new(0, empty_env());
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("probe"),
  });
  let local_xs = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("xs")),
    sym: Arc::from("xs"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
  });
  let local_en = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("en")),
    sym: Arc::from("en"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::AnonymousEnum),
  });
  ctx.local_types.insert(
    "xs".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))))
    },
  );
  ctx.local_types.insert(
    "en".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::AnonymousEnum))
    },
  );
  let list_nth = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeListNth), local_xs, Calcit::Number(0.0)]);
  let enum_nth = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeEnumNth), local_en, Calcit::Number(0.0)]);
  assert_eq!(super::infer_wasm_evidence(&ctx, &list_nth).storage, OpenStorage::Boxed);
  assert_eq!(super::infer_wasm_evidence(&ctx, &enum_nth).storage, OpenStorage::Boxed);
}

#[test]
fn resolve_static_specialization_types_binds_value_args_before_inline_closures() {
  use calcit_core::calcit::{CalcitFn, CalcitFnCallShape, CalcitFnUsageMeta};
  let type_var_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let type_var_r = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("R")));
  let cb_sig = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![type_var_t.clone()],
    rest_type: None,
    return_type: type_var_r,
    fn_kind: SchemaKind::Fn,
    features: Arc::new(Default::default()),
    runtime_arity: None,
  })));
  let def = StaticFnDef {
    recursive_name: None,
    params: vec!["f".to_owned(), "x".to_owned()],
    body: vec![],
    arg_types: vec![cb_sig, type_var_t],
    callback_arities: HashMap::new(),
    fixed_arity: true,
    rest_arity: None,
    nil_sensitive: true,
    trait_sensitive: false,
    method_sensitive: false,
    open_dynamic_cycle: false,
  };
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("apply-to"),
  });
  let closure_param = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("n")),
    sym: Arc::from("n"),
    info,
    location: None,
    type_info: calcit_core::calcit::DYNAMIC_TYPE.clone(),
  });
  let identity_lambda = Calcit::Fn {
    id: Arc::from("cb"),
    info: Arc::new(CalcitFn {
      name: Arc::from("cb"),
      def_ns: Arc::from("app.main"),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::default(),
      args: Arc::new(calcit_core::calcit::CalcitFnArgs::Args(vec![CalcitLocal::track_sym(&Arc::from(
        "n",
      ))])),
      call_shape: CalcitFnCallShape::fixed(1),
      body: vec![closure_param],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: calcit_core::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![calcit_core::calcit::DYNAMIC_TYPE.clone()],
      rest_type: None,
    }),
  };
  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::new(),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let ctx = WasmGenCtx::new(0, env);
  let resolved = super::specialization::resolve_static_specialization_types(&ctx, &def, &[identity_lambda, Calcit::Number(5.0)])
    .expect("two-pass callback specialization should resolve");
  let resolved_fn = resolved[0].annotation.resolve_to_fn().expect("Fn annotation");
  assert_eq!(resolved_fn.arg_types[0].as_ref(), &CalcitTypeAnnotation::Number);
  assert_eq!(resolved_fn.return_type.as_ref(), &CalcitTypeAnnotation::Number);
}

#[test]
fn emit_variadic_equals_preserves_shared_middle_boxed_operand() {
  use super::OpenStorage;
  use wasm_encoder::Instruction;

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::from([("__rt_f64_value_eq".to_owned(), 0), ("__rt_value_equal".to_owned(), 1)]),
    tag_index: HashMap::from([("number".to_owned(), 2)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(1, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("eq3"),
  });
  let local_x = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("x")),
    sym: Arc::from("x"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  ctx.locals.insert("x".to_owned(), 0);
  ctx.local_types.insert(
    "x".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
    },
  );
  super::equality::emit_variadic_equals(&mut ctx, &[local_x.clone(), local_x.clone(), local_x])
    .expect("variadic equals with boxed numbers emits cleanly");
  // Parameter is local 0; the three evaluated operands occupy locals 1..=3.
  // Pair normalization must never overwrite shared middle operand local 2 after its initial set.
  let middle_writes = ctx
    .instructions
    .iter()
    .filter(|insn| matches!(insn, Instruction::LocalSet(2)))
    .count();
  assert_eq!(
    middle_writes, 1,
    "shared middle operand local must not be mutated during pair normalization"
  );
}

#[test]
fn raw_number_equality_and_unknown_dynamic_callable_preserve_unboxed_storage() {
  use super::OpenStorage;
  use super::type_evidence::infer_local_call_result;
  use calcit_core::calcit::CalcitList;

  let env = WasmCompileEnv {
    instances: Default::default(),
    function_value_dependencies: Default::default(),
    dyn_traits: Default::default(),
    fn_index: HashMap::new(),
    fn_arity: HashMap::new(),
    fn_has_rest: HashMap::new(),
    fn_signatures: HashMap::new(),
    has_boxed_json_scalars: true,
    runtime_fn_index: HashMap::new(),
    tag_index: HashMap::from([("number".to_owned(), 2)]),
    struct_layouts: Default::default(),
    enum_layouts: Default::default(),
    string_pool: HashMap::new(),
    atom_globals: HashMap::new(),
    atom_is_scalar: HashMap::new(),
    value_imports: HashMap::new(),
    static_fn_defs: HashMap::new(),
    closures: Default::default(),
    host_imports: HashMap::new(),
    target: WasmTarget::Core,
    boundary: WasmBoundary::Native,
    world: WasiWorld::Command,
    wasi_http_stream: None,
    any_type_table: Default::default(),
  };
  let mut ctx = WasmGenCtx::new(2, env);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("probe"),
  });
  let raw_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("raw_n")),
    sym: Arc::from("raw_n"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let boxed_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("boxed_n")),
    sym: Arc::from("boxed_n"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  ctx.locals.insert("raw_n".to_owned(), 0);
  ctx.local_types.insert(
    "raw_n".to_owned(),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
  );
  ctx.locals.insert("boxed_n".to_owned(), 1);
  ctx.local_types.insert(
    "boxed_n".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
    },
  );

  // Unboxed Number locals/calls must not run the heap-tag probe during numeric normalization.
  super::equality::emit_normalize_proven_number_pair(&mut ctx, &raw_local, &Calcit::Number(5.0), 0, 2);
  assert!(
    ctx.instructions.is_empty(),
    "raw Number operand should not emit heap unboxing probe"
  );

  super::equality::emit_normalize_proven_number_pair(&mut ctx, &boxed_local, &Calcit::Number(5.0), 1, 2);
  assert!(
    !ctx.instructions.is_empty(),
    "Boxed Number operand must still emit heap unboxing probe"
  );

  let dyn_fn_sig = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    rest_type: None,
    return_type: calcit_core::calcit::DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Fn,
    features: Arc::new(Default::default()),
    runtime_arity: None,
  })));
  ctx.local_types.insert("cb".to_owned(), WasmTypeEvidence::contract(dyn_fn_sig));
  let cb_call = CalcitList::from(&[Calcit::new_str("cb")][..]);
  let result_ev = infer_local_call_result(
    &ctx,
    "cb",
    &cb_call,
    &ctx.local_types,
    &ctx.lambda_locals,
    &mut std::collections::HashSet::new(),
  )
  .expect("local fn call returns Dynamic evidence");
  assert_eq!(result_ev.storage, OpenStorage::Unspecified);
}

#[test]
fn review_fixes_rest_recur_enum_assoc_lifted_number_and_closed_map_merge() {
  use super::closure::{CaptureSpec, ClosureParamShape, LiftedClosureSpec};
  use super::{OpenStorage, infer_wasm_evidence};

  let mut env = empty_test_wasm_env();
  env.runtime_fn_index.insert("__rt_enum_assoc".to_owned(), 7);
  env.runtime_fn_index.insert("__rt_map_pair_key_equal".to_owned(), 8);
  env.runtime_fn_index.insert("__rt_map_root_from_flat".to_owned(), 9);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("review_probe"),
  });

  // 1. validate_recur_evidence accepts 0 and 2+ trailing args for rest recur shapes.
  let mut rest_ctx = WasmGenCtx::new(2, env.clone());
  rest_ctx.recur_shape = Some((1, true));
  rest_ctx.recur_evidence = Some(vec![
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
    WasmTypeEvidence {
      storage: OpenStorage::ListOf(Box::new(OpenStorage::Boxed)),
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone())))
    },
  ]);
  assert!(
    validate_recur_evidence(&mut rest_ctx, &[]).is_err(),
    "rest recur rejects missing required positional argument"
  );
  validate_recur_evidence(&mut rest_ctx, &[Calcit::Number(1.0)]).expect("rest recur accepts 0 trailing args");
  validate_recur_evidence(&mut rest_ctx, &[Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)])
    .expect("rest recur accepts 2+ trailing args");

  // 2. emit_enum_assoc emits fractional check (F64Trunc + F64Eq) before I32TruncF64U.
  let mut enum_ctx = WasmGenCtx::new(1, env.clone());
  let enum_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("ev")),
    sym: Arc::from("ev"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::AnonymousEnum),
  });
  enum_ctx.locals.insert("ev".to_owned(), 0);
  enum_ctx.local_types.insert(
    "ev".to_owned(),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::AnonymousEnum)),
  );
  super::structs::emit_enum_assoc(&mut enum_ctx, &[enum_local, Calcit::Number(1.5), Calcit::Number(2.0)])
    .expect("emit_enum_assoc emits validation");
  let trunc_cmp_pos = enum_ctx
    .instructions
    .windows(3)
    .position(|w| matches!(w, [Instruction::F64Trunc, Instruction::F64Eq, Instruction::I32And]))
    .expect("enum_assoc emits F64Trunc -> F64Eq -> I32And comparison");
  let trap_guard_pos = enum_ctx.instructions[trunc_cmp_pos + 3..]
    .windows(5)
    .position(|w| {
      matches!(
        w,
        [
          Instruction::I32And,
          Instruction::I32Eqz,
          Instruction::If(wasm_encoder::BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End
        ]
      )
    })
    .map(|offset| trunc_cmp_pos + 3 + offset)
    .expect("fractional index comparison must gate an Unreachable trap block");
  let conv_pos = enum_ctx
    .instructions
    .iter()
    .rposition(|ins| matches!(ins, Instruction::I32TruncF64U))
    .expect("enum_assoc emits I32TruncF64U");
  assert!(
    trap_guard_pos + 5 <= conv_pos,
    "fractional index trap guard must precede I32TruncF64U"
  );

  // 3. compile_closure_body unboxes a Number-declared lifted callback returning a Boxed(Number) tail.
  let boxed_cap = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("cap_n")),
    sym: Arc::from("cap_n"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let spec = LiftedClosureSpec {
    id: 0,
    body_fn_idx: 1,
    enclosing_instance: None,
    name: "app.main/ret_num".to_owned(),
    shape: ClosureParamShape {
      params: vec![],
      required: 0,
      rest: false,
      option_types: vec![],
    },
    arg_types: vec![],
    return_type: Some(Arc::new(CalcitTypeAnnotation::Number)),
    body: vec![boxed_cap],
    captures: vec![CaptureSpec {
      name: "cap_n".to_owned(),
      is_heap: true,
      evidence: Some(WasmTypeEvidence {
        storage: OpenStorage::Boxed,
        ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
      }),
    }],
    self_name: None,
    source_ns: "app.main".to_owned(),
  };
  let mut body_env = env.clone();
  body_env.tag_index.insert("number".to_owned(), 2);
  let compiled = super::closure::compile_closure_body(&spec, &body_env).expect("compile_closure_body succeeds");
  assert!(
    compiled
      .instructions
      .iter()
      .filter(|ins| matches!(ins, Instruction::F64Load(_)))
      .count()
      >= 2,
    "Number-declared lifted callback must unbox Boxed(Number) tail after loading capture"
  );

  // 4. Merging a closed Map<Tag, Number> (Unspecified storage) with an OpenStorage::Boxed map compiles and guards STRICT_BOXED.
  let mut merge_ctx = WasmGenCtx::new(2, env.clone());
  let closed_map = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("closed_m")),
    sym: Arc::from("closed_m"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    )),
  });
  let boxed_map = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("boxed_m")),
    sym: Arc::from("boxed_m"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      super::DYNAMIC_TYPE.clone(),
    )),
  });
  merge_ctx.locals.insert("closed_m".to_owned(), 0);
  merge_ctx.local_types.insert(
    "closed_m".to_owned(),
    WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ))),
  );
  merge_ctx.locals.insert("boxed_m".to_owned(), 1);
  merge_ctx.local_types.insert(
    "boxed_m".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        super::DYNAMIC_TYPE.clone(),
      )))
    },
  );
  super::maps::emit_map_merge(&mut merge_ctx, &[closed_map, boxed_map]).expect("merging closed scalar map with boxed map compiles");

  // 5. assoc with a non-boxable Dynamic replacement does not inherit receiver Boxed storage.
  let mut assoc_ctx = WasmGenCtx::new(2, env);
  let xs_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("xs_boxed")),
    sym: Arc::from("xs_boxed"),
    info: info.clone(),
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone())),
  });
  let dyn_val = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("dyn_raw")),
    sym: Arc::from("dyn_raw"),
    info,
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  assoc_ctx.locals.insert("xs_boxed".to_owned(), 0);
  assoc_ctx.local_types.insert(
    "xs_boxed".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::ListOf(Box::new(OpenStorage::Boxed)),
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(super::DYNAMIC_TYPE.clone())))
    },
  );
  assoc_ctx.locals.insert("dyn_raw".to_owned(), 1);
  assoc_ctx
    .local_types
    .insert("dyn_raw".to_owned(), WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone()));
  let assoc_import = Calcit::Import(CalcitImport {
    ns: Arc::from("calcit.core"),
    def: Arc::from("assoc"),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from("app.main"),
    }),
    def_id: None,
  });
  let assoc_expr = Calcit::from(CalcitList::from(&[assoc_import, xs_local, Calcit::Number(0.0), dyn_val][..]));
  let assoc_ev = infer_wasm_evidence(&assoc_ctx, &assoc_expr);
  assert_eq!(
    assoc_ev.storage,
    OpenStorage::Unspecified,
    "assoc with non-boxable Dynamic replacement must not inherit boxed receiver storage"
  );
}

#[test]
fn followup_3133_optional_recur_mixed_number_map_and_self_closure_unbox() {
  use super::closure::ClosureParamShape;
  use super::heap::{
    ContainerSlotKind, ELEM_SCALAR_TAG_SHIFT, ELEM_STRICT_BOXED_FLAG, SLOT_KIND_MASK, ScalarKindTag, pack_map_kv_header, pack_slot_desc,
  };
  use super::{OpenStorage, emit_expr};

  let mut env = empty_test_wasm_env();
  env.runtime_fn_index.insert("__rt_map_root_from_flat".to_owned(), 7);
  env.tag_index.insert("a".to_owned(), 100);
  env.tag_index.insert("b".to_owned(), 101);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("app.main"),
    at_def: Arc::from("followup_3133"),
  });

  // 1. Omitted optional positional `recur` normalizes `nil` identically to explicit `nil`.
  let mk_opt_recur_ctx = || {
    let mut ctx = WasmGenCtx::new(2, env.clone());
    ctx.arg_indices = vec![0, 1];
    ctx.block_depth = 0;
    ctx.recur_shape = Some((1, false));
    ctx.recur_evidence = Some(vec![
      WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number)),
      WasmTypeEvidence {
        storage: OpenStorage::Boxed,
        ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
      },
    ]);
    ctx
  };
  let mut omitted_ctx = mk_opt_recur_ctx();
  emit_proc_call(&mut omitted_ctx, &CalcitProc::Recur, &[Calcit::Number(0.0)]).expect("omitted optional recur emits");
  let mut explicit_ctx = mk_opt_recur_ctx();
  emit_proc_call(&mut explicit_ctx, &CalcitProc::Recur, &[Calcit::Number(0.0), Calcit::Nil])
    .expect("explicit nil optional recur emits");
  let nil_tag = *env.tag_index.get("nil").unwrap() as i32;
  assert!(
    omitted_ctx
      .instructions
      .iter()
      .any(|ins| matches!(ins, Instruction::I32Const(tag) if *tag == nil_tag))
      && omitted_ctx
        .instructions
        .iter()
        .any(|ins| matches!(ins, Instruction::I32Const(magic) if *magic == super::HEAP_MAGIC)),
    "omitted optional recur must allocate boxed nil into Boxed recur slot"
  );
  assert_eq!(
    format!("{:?}", omitted_ctx.instructions),
    format!("{:?}", explicit_ctx.instructions),
    "omitted optional recur must lower identically to explicit nil"
  );

  // 2. Mixed `{:a boxed_num, :b 7}` unboxes boxed scalar and keeps PureScalar(Number) header.
  let boxed_num = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("boxed_num")),
    sym: Arc::from("boxed_num"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Number),
  });
  let mut map_ctx = WasmGenCtx::new(1, env.clone());
  map_ctx.locals.insert("boxed_num".to_owned(), 0);
  map_ctx.local_types.insert(
    "boxed_num".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
    },
  );
  super::maps::emit_map_new(
    &mut map_ctx,
    &[Calcit::tag("a"), boxed_num.clone(), Calcit::tag("b"), Calcit::Number(7.0)],
  )
  .expect("mixed boxed/raw closed Number map emits");
  assert!(
    map_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::F64Load(_))),
    "mixed closed Number map must unbox Boxed scalar entry"
  );
  let expected_kv_header = pack_map_kv_header(
    pack_slot_desc(ContainerSlotKind::PureScalar, false, ScalarKindTag::Tag),
    pack_slot_desc(ContainerSlotKind::PureScalar, false, ScalarKindTag::Number),
  ) as i32;
  assert!(
    map_ctx
      .instructions
      .iter()
      .any(|ins| matches!(ins, Instruction::I32Const(c) if *c == expected_kv_header)),
    "mixed closed Number map header must mark values as PureScalar(Number), not unstrict DynamicBoxed"
  );
  let wrong_unstrict_header = pack_map_kv_header(
    pack_slot_desc(ContainerSlotKind::PureScalar, false, ScalarKindTag::Tag),
    ContainerSlotKind::DynamicBoxed as u32,
  ) as i32;
  assert!(
    !map_ctx
      .instructions
      .iter()
      .any(|ins| matches!(ins, Instruction::I32Const(c) if *c == wrong_unstrict_header)),
    "mixed closed Number map must never emit DynamicBoxed with cleared ELEM_STRICT_BOXED_FLAG"
  );
  let _ = (ELEM_SCALAR_TAG_SHIFT, ELEM_STRICT_BOXED_FLAG, SLOT_KIND_MASK);

  // 3. emit_self_closure_call unboxes Boxed(Number) argument when target param expects closed Number.
  let mut self_ctx = WasmGenCtx::new(2, env);
  self_ctx.locals.insert("boxed_num".to_owned(), 1);
  self_ctx.local_types.insert(
    "boxed_num".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
    },
  );
  let shape = ClosureParamShape {
    params: vec!["x".to_owned()],
    required: 1,
    rest: false,
    option_types: vec![],
  };
  let arg_types = vec![Arc::new(CalcitTypeAnnotation::Number)];
  super::closure::emit_self_closure_call(&mut self_ctx, 99, &shape, &arg_types, std::slice::from_ref(&boxed_num))
    .expect("emit_self_closure_call succeeds");
  assert!(
    self_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::F64Load(_))),
    "emit_self_closure_call must unbox Boxed(Number) arg for closed Number parameter"
  );
  // Sanity: confirm plain emit_expr of boxed_num without unboxing would NOT load F64Load.
  let mut plain_ctx = WasmGenCtx::new(2, empty_test_wasm_env());
  plain_ctx.locals.insert("boxed_num".to_owned(), 1);
  plain_ctx.local_types.insert(
    "boxed_num".to_owned(),
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))
    },
  );
  emit_expr(&mut plain_ctx, &boxed_num).expect("plain emit_expr");
  assert!(!plain_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::F64Load(_))));
}

#[test]
fn generic_nominal_type_var_replacement_and_branch_join_do_not_leak_unbound_vars() {
  use super::type_evidence::{join_collection_branch_evidences, replace_unbound_type_vars_with_never};

  let never = calcit_core::calcit::type_annotation::NEVER_TYPE.clone();
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let u_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
  let option_def = enum_definition(
    "Option",
    vec![Arc::from("T")],
    vec![("none", vec![]), ("some", vec![CalcitTypeAnnotation::TypeVar(Arc::from("T"))])],
  );

  let unbound_enum = Arc::new(CalcitTypeAnnotation::Enum(option_def.clone(), Arc::new(vec![t_var.clone()])));
  let replaced_enum = replace_unbound_type_vars_with_never(&unbound_enum);
  assert_eq!(
    replaced_enum,
    Arc::new(CalcitTypeAnnotation::Enum(option_def.clone(), Arc::new(vec![never.clone()])))
  );

  let unbound_ref = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![t_var.clone()]),
  ));
  assert_eq!(
    replace_unbound_type_vars_with_never(&unbound_ref),
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![never.clone()]),
    ))
  );

  let fn_with_inner_generic = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    generics: Arc::new(vec![Arc::from("U")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![u_var.clone()],
    return_type: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![u_var.clone(), t_var]))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(Default::default()),
    runtime_arity: None,
    open_reason: Default::default(),
    guard: None,
    cases: Arc::new(vec![]),
  })));
  let replaced_fn = replace_unbound_type_vars_with_never(&fn_with_inner_generic);
  let CalcitTypeAnnotation::Fn(sig) = replaced_fn.as_ref() else {
    panic!("expected Fn annotation");
  };
  assert_eq!(sig.arg_types, vec![u_var.clone()], "bound inner generic U must stay intact");
  assert_eq!(
    sig.return_type,
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![u_var, never.clone()]))),
    "free outer generic T inside Tuple must lower to Never"
  );

  // Joining `None` (`Option<'T>` with `codec_hint: Option<Never>`) with `Option<Dynamic>`
  // or `Option<Number>` must yield `Option<Dynamic>` / `Option<Number>`, never `Option<'T>`.
  let none_ev = WasmTypeEvidence {
    codec_hint: Some(Arc::new(CalcitTypeAnnotation::Enum(option_def.clone(), Arc::new(vec![never])))),
    ..WasmTypeEvidence::contract(unbound_enum)
  };
  let opt_dynamic = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Enum(
    option_def.clone(),
    Arc::new(vec![super::DYNAMIC_TYPE.clone()]),
  )));
  let joined_dynamic = join_collection_branch_evidences(&none_ev, &opt_dynamic).expect("Option<Never> joins with Option<Dynamic>");
  assert_eq!(joined_dynamic.annotation, opt_dynamic.annotation);
  assert!(!joined_dynamic.annotation.contains_type_var());

  let opt_number = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Enum(
    option_def,
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  )));
  let joined_number = join_collection_branch_evidences(&none_ev, &opt_number).expect("Option<Never> joins with Option<Number>");
  assert_eq!(joined_number.annotation, opt_number.annotation);
}

#[test]
fn identical_rejects_unboxed_colliding_open_nil_and_marks_direct_scalar_test() {
  use super::equality::emit_identical_as_i32;

  let mut env = empty_test_wasm_env();
  env.tag_index.insert("nil".to_owned(), 21);
  let mut ctx = WasmGenCtx::new(1, env);
  let open_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("x")),
    sym: Arc::from("x"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("tests.identical"),
      at_def: Arc::from("probe"),
    }),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  ctx.locals.insert("x".to_owned(), 0);
  ctx
    .local_types
    .insert("x".to_owned(), WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone()));

  let err = emit_identical_as_i32(&mut ctx, &[open_local.clone(), Calcit::Nil])
    .expect_err("unboxed Dynamic identical? nil must fail with E_WASM_NIL_TYPE_EVIDENCE");
  assert!(err.starts_with("E_WASM_NIL_TYPE_EVIDENCE:"), "{err}");

  let identical_expr = Calcit::from(CalcitList::from(
    &[Calcit::Proc(CalcitProc::Identical), open_local, Calcit::Nil][..],
  ));
  assert!(
    super::direct_scalar_type_test(&identical_expr),
    "identical? against open/generic operand must mark enclosing fn nil-sensitive"
  );
}

#[test]
fn identical_boxes_unspecified_scalar_against_boxed_dynamic_when_json_boxed() {
  use super::equality::emit_identical_as_i32;
  use wasm_encoder::Instruction;

  let mut env = empty_test_wasm_env();
  env.has_boxed_json_scalars = true;
  env.runtime_fn_index.insert("__rt_identical_boxed".to_owned(), 7);
  env.tag_index.insert("alpha".to_owned(), 20);
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: Arc::from("tests.identical"),
    at_def: Arc::from("probe"),
  });
  let boxed_dyn = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("boxed_dyn")),
    sym: Arc::from("boxed_dyn"),
    info: info.clone(),
    location: None,
    type_info: super::DYNAMIC_TYPE.clone(),
  });
  let flag_local = Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(&Arc::from("flag")),
    sym: Arc::from("flag"),
    info,
    location: None,
    type_info: Arc::new(CalcitTypeAnnotation::Bool),
  });
  let if_num = Calcit::from(CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      flag_local.clone(),
      Calcit::Number(1.0),
      Calcit::Number(2.0),
    ][..],
  ));
  let if_nullable_tag = Calcit::from(CalcitList::from(
    &[
      Calcit::Syntax(CalcitSyntax::If, Arc::from(calcit_core::calcit::CORE_NS)),
      flag_local,
      Calcit::Tag(EdnTag::new("alpha")),
      Calcit::Nil,
    ][..],
  ));

  for args in [
    [boxed_dyn.clone(), if_num.clone()],
    [if_num, boxed_dyn.clone()],
    [boxed_dyn.clone(), if_nullable_tag.clone()],
    [if_nullable_tag, boxed_dyn.clone()],
  ] {
    let mut ctx = WasmGenCtx::new(2, env.clone());
    ctx.locals.insert("boxed_dyn".to_owned(), 0);
    ctx.locals.insert("flag".to_owned(), 1);
    ctx.local_types.insert(
      "boxed_dyn".to_owned(),
      WasmTypeEvidence {
        storage: super::OpenStorage::Boxed,
        ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
      },
    );
    ctx
      .local_types
      .insert("flag".to_owned(), WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Bool)));
    emit_identical_as_i32(&mut ctx, &args).expect("boxed vs unspecified scalar identical? must compile");
    assert!(
      matches!(ctx.instructions.last(), Some(Instruction::Call(7))),
      "boxed vs unspecified scalar identical? must delegate to __rt_identical_boxed instead of trailing F64Eq"
    );
  }

  // Guaranteed-unboxed nil still uses the non-allocating tag check specialization.
  let mut nil_ctx = WasmGenCtx::new(1, env);
  nil_ctx.locals.insert("boxed_dyn".to_owned(), 0);
  nil_ctx.local_types.insert(
    "boxed_dyn".to_owned(),
    WasmTypeEvidence {
      storage: super::OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(super::DYNAMIC_TYPE.clone())
    },
  );
  emit_identical_as_i32(&mut nil_ctx, &[boxed_dyn, Calcit::Nil]).expect("boxed vs nil identical? must compile");
  assert!(
    !nil_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::Call(7))),
    "boxed vs nil identical? should keep inline tag check without boxing nil"
  );
}

#[test]
fn closed_defunion_recursive_boxing_handles_containers_scalars_cycles_and_ambiguity() {
  use super::{ContainerSlotKind, OpenStorage, elem_needs_recursive_boxing, emit_box_f64_by_type_with_hint, type_is_boxable_closed};
  use calcit_core::calcit::CalcitUnionDef;
  use cirru_edn::EdnTag;
  use wasm_encoder::Instruction;

  std::thread::Builder::new()
    .stack_size(64 * 1024 * 1024)
    .spawn(|| {
      let _guard = calcit_core::program::lock_program_test_state();
      let ns = "tests.wasm_union_box";
      let info = Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ns),
        at_def: Arc::from("box-check"),
      });
      let sym = |name: &str| Calcit::Symbol {
        sym: Arc::from(name),
        info: info.clone(),
        location: None,
      };
      let list = |items: Vec<Calcit>| Calcit::from(items);
      let mk_union = |name: &str, member_forms: Vec<Calcit>| {
        let union_def = CalcitUnionDef::new(EdnTag::new(name), member_forms).with_definition_ref(ns, name);
        calcit_core::program::ProgramDefEntry {
          code: Calcit::UnionDef(Arc::new(union_def)),
          schema: super::DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
          tags: Default::default(),
        }
      };

      let mut defs = HashMap::new();
      defs.insert(
        Arc::from("ApiSampleField"),
        mk_union(
          "ApiSampleField",
          vec![
            list(vec![sym("Map"), sym("Tag"), sym("Number")]),
            list(vec![sym("List"), sym("Number")]),
            list(vec![sym("Set"), sym("Tag")]),
          ],
        ),
      );
      defs.insert(
        Arc::from("NumOrMap"),
        mk_union("NumOrMap", vec![sym("Number"), list(vec![sym("Map"), sym("Tag"), sym("Number")])]),
      );
      defs.insert(
        Arc::from("BoolOrList"),
        mk_union("BoolOrList", vec![sym("Bool"), list(vec![sym("List"), sym("Bool")])]),
      );
      defs.insert(
        Arc::from("StrOrSet"),
        mk_union("StrOrSet", vec![sym("String"), list(vec![sym("Set"), sym("Tag")])]),
      );
      defs.insert(
        Arc::from("TreeHeapOnly"),
        mk_union(
          "TreeHeapOnly",
          vec![
            list(vec![sym("Map"), sym("Tag"), sym("TreeHeapOnly")]),
            list(vec![sym("List"), sym("TreeHeapOnly")]),
            list(vec![sym("Set"), sym("Tag")]),
            sym("String"),
          ],
        ),
      );
      defs.insert(
        Arc::from("BadTreeScalar"),
        mk_union("BadTreeScalar", vec![list(vec![sym("List"), sym("BadTreeScalar")]), sym("Number")]),
      );
      defs.insert(Arc::from("BoolOrNum"), mk_union("BoolOrNum", vec![sym("Bool"), sym("Number")]));
      defs.insert(Arc::from("NumOrTag"), mk_union("NumOrTag", vec![sym("Number"), sym("Tag")]));
      defs.insert(Arc::from("BoolOrTag"), mk_union("BoolOrTag", vec![sym("Bool"), sym("Tag")]));

      let core = calcit_core::load_core_snapshot().expect("embedded core");
      {
        let mut program_data = calcit_core::program::PROGRAM_CODE_DATA.write().unwrap();
        program_data.extend(calcit_core::program::extract_program_data(&core).expect("core source"));
        program_data.insert(
          Arc::from(ns),
          calcit_core::program::ProgramFileData {
            import_map: HashMap::new(),
            defs,
          },
        );
      }

      let tref = |name: &str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])));
      let api_field_ty = tref("ApiSampleField");
      let num_or_map_ty = tref("NumOrMap");
      let bool_or_list_ty = tref("BoolOrList");
      let str_or_set_ty = tref("StrOrSet");
      let tree_heap_ty = tref("TreeHeapOnly");
      let bad_tree_ty = tref("BadTreeScalar");
      let bool_or_num_ty = tref("BoolOrNum");
      let num_or_tag_ty = tref("NumOrTag");
      let bool_or_tag_ty = tref("BoolOrTag");

      let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
      let map_api_ty = Arc::new(CalcitTypeAnnotation::Map(tag_ty.clone(), api_field_ty.clone()));
      let map_dyn_ty = Arc::new(CalcitTypeAnnotation::Map(tag_ty, super::DYNAMIC_TYPE.clone()));

      assert!(type_is_boxable_closed(&api_field_ty));
      assert!(type_is_boxable_closed(&map_api_ty));
      assert!(type_is_boxable_closed(&num_or_map_ty));
      assert!(type_is_boxable_closed(&bool_or_list_ty));
      assert!(type_is_boxable_closed(&str_or_set_ty));
      assert!(type_is_boxable_closed(&tree_heap_ty));
      assert!(type_is_boxable_closed(&bad_tree_ty));

      assert!(!type_is_boxable_closed(&bool_or_num_ty));
      assert!(!type_is_boxable_closed(&num_or_tag_ty));
      assert!(!type_is_boxable_closed(&bool_or_tag_ty));
      assert!(!type_is_boxable_closed(&map_dyn_ty));

      assert!(elem_needs_recursive_boxing(&api_field_ty));
      assert!(elem_needs_recursive_boxing(&num_or_map_ty));
      assert!(elem_needs_recursive_boxing(&bool_or_list_ty));
      assert!(!elem_needs_recursive_boxing(&str_or_set_ty));
      assert!(!elem_needs_recursive_boxing(&tree_heap_ty));
      assert!(elem_needs_recursive_boxing(&bad_tree_ty));

      assert_eq!(
        ContainerSlotKind::from_type_annotation(&api_field_ty),
        ContainerSlotKind::ExactHeapPtr
      );
      assert_eq!(
        ContainerSlotKind::from_type_annotation(&str_or_set_ty),
        ContainerSlotKind::ExactHeapPtr
      );
      assert_eq!(
        ContainerSlotKind::from_type_annotation(&num_or_map_ty),
        ContainerSlotKind::DynamicBoxed
      );
      assert_eq!(
        ContainerSlotKind::from_type_annotation(&bool_or_list_ty),
        ContainerSlotKind::DynamicBoxed
      );

      let mut env = empty_test_wasm_env();
      env.tag_index.insert("map".to_owned(), 1);
      env.tag_index.insert("list".to_owned(), 2);
      env.tag_index.insert("set".to_owned(), 3);
      env.tag_index.insert("number".to_owned(), 4);
      env.tag_index.insert("bool".to_owned(), 5);
      env.tag_index.insert("string".to_owned(), 6);
      env.runtime_fn_index.insert("__rt_map_linearize".to_owned(), 10);
      env.runtime_fn_index.insert("__rt_map_from_flat".to_owned(), 11);

      // Map<Tag, ApiSampleField> emits recursive map/list runtime dispatch and upgrades map values.
      let mut api_ctx = WasmGenCtx::new(1, env.clone());
      let api_local = api_ctx.alloc_local();
      emit_box_f64_by_type_with_hint(&mut api_ctx, api_local, &map_api_ty, &OpenStorage::Unspecified, None)
        .expect("Map<Tag, ApiSampleField> boxing must succeed");
      assert!(
        api_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::Call(10))),
        "Map<Tag, ApiSampleField> boxing must linearize and upgrade nested maps"
      );
      assert!(
        api_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::I32Const(1)))
          && api_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::I32Const(2))),
        "ApiSampleField dispatch must check both map and list heap tags"
      );

      // NumOrMap emits map check and scalar number boxing fallback.
      let mut num_map_ctx = WasmGenCtx::new(1, env.clone());
      let num_map_local = num_map_ctx.alloc_local();
      emit_box_f64_by_type_with_hint(&mut num_map_ctx, num_map_local, &num_or_map_ty, &OpenStorage::Unspecified, None)
        .expect("NumOrMap boxing must succeed");
      assert!(
        num_map_ctx.instructions.iter().any(|ins| matches!(ins, Instruction::I32Const(4))),
        "NumOrMap dispatch must box fallback Number values with the number heap tag"
      );

      // Recursive heap-only union passes through cleanly without stack overflow.
      let mut tree_ctx = WasmGenCtx::new(1, env.clone());
      let tree_local = tree_ctx.alloc_local();
      emit_box_f64_by_type_with_hint(&mut tree_ctx, tree_local, &tree_heap_ty, &OpenStorage::Unspecified, None)
        .expect("recursive heap-only union must pass through");

      // Ambiguous unboxed-scalar union is rejected cleanly.
      let mut ambig_ctx = WasmGenCtx::new(1, env.clone());
      let ambig_local = ambig_ctx.alloc_local();
      let ambig_err = emit_box_f64_by_type_with_hint(&mut ambig_ctx, ambig_local, &bool_or_num_ty, &OpenStorage::Unspecified, None)
        .expect_err("ambiguous BoolOrNum union must be rejected");
      assert!(ambig_err.starts_with("E_WASM_NIL_TYPE_EVIDENCE:"), "{ambig_err}");

      // Recursive scalar union cycle is guarded instead of overflowing the stack.
      let mut cycle_ctx = WasmGenCtx::new(1, env);
      let cycle_local = cycle_ctx.alloc_local();
      let cycle_err = emit_box_f64_by_type_with_hint(&mut cycle_ctx, cycle_local, &bad_tree_ty, &OpenStorage::Unspecified, None)
        .expect_err("recursive scalar union cycle must be rejected cleanly");
      assert!(cycle_err.starts_with("E_WASM_NIL_TYPE_EVIDENCE:"), "{cycle_err}");
    })
    .expect("test thread spawn")
    .join()
    .expect("test thread join");
}

#[test]
fn component_struct_and_enum_preserve_declaration_order_and_map_internal_indices() {
  let datetime = Arc::new(CalcitStructDef {
    field_defaults: Default::default(),
    definition_ref: Some(Arc::from("app.main/Datetime")),
    name: EdnTag::new("Datetime"),
    fields: Arc::new(vec![EdnTag::new("nanoseconds"), EdnTag::new("seconds")]),
    declaration_fields: Some(Arc::new(vec![EdnTag::new("seconds"), EdnTag::new("nanoseconds")])),
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
    ]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let dt_type = component_abi_type(
    &CalcitTypeAnnotation::Struct(datetime, Arc::new(vec![])),
    "app.main/echo-dt",
    "logical_schema.result",
  )
  .expect("derive non-alphabetical Datetime component shape");

  let ComponentAbiType::Struct(ref dt_struct) = dt_type else {
    panic!("expected ComponentAbiType::Struct, got {dt_type:?}");
  };
  assert_eq!(dt_struct.fields.len(), 2);
  assert_eq!(dt_struct.fields[0].name, "seconds");
  assert_eq!(
    dt_struct.fields[0].value_type,
    ComponentAbiType::Numeric(CalcitNumericRefinement::UInt64)
  );
  assert_eq!(dt_struct.fields[0].internal_index, 1);
  assert_eq!(dt_struct.fields[1].name, "nanoseconds");
  assert_eq!(
    dt_struct.fields[1].value_type,
    ComponentAbiType::Numeric(CalcitNumericRefinement::UInt32)
  );
  assert_eq!(dt_struct.fields[1].internal_index, 0);

  // WIT flat order: [seconds: I64, nanoseconds: I32]
  assert_eq!(component_flat_types(&dt_type), vec![ValType::I64, ValType::I32]);
  // WIT memory layout: seconds @ 0 (align 8, size 8), nanoseconds @ 8 (align 4, size 4), total size 16, align 8
  let dt_layout = component_memory_layout(&dt_type);
  assert_eq!(dt_layout.size, 16);
  assert_eq!(dt_layout.alignment, 8);

  // Verify live lift & lower map WIT memory [seconds@0 (u64), nanoseconds@8 (u32)] <->
  // alphabetical Calcit StructLayout [nanoseconds (UInt32), seconds (UInt64)]
  let struct_layout =
    super::StructLayout::compute(&[super::StructFieldKind::UInt32, super::StructFieldKind::UInt64]).expect("struct layout");
  let list_codecs = BTreeMap::new();
  let struct_codecs = BTreeMap::new();
  let variant_codecs = BTreeMap::new();
  let codecs = ComponentValueCodecs {
    str_new_index: 0,
    buffer_new_index: 0,
    arena_alloc_index: 0,
    cabi_realloc_index: 0,
    enum_load_payload_index: 0,
    option_from_niche_ptr_index: 0,
    option_to_niche_ptr_index: 0,
    box_scalar_by_tag_index: None,
    boxed_extract_scalar_by_tag_index: None,
    enum_layouts: Box::leak(Box::new(super::EnumLayouts::default())),
    list_codecs: &list_codecs,
    struct_codecs: &struct_codecs,
    tuple_codecs: Box::leak(Box::new(BTreeMap::new())),
    variant_codecs: &variant_codecs,
  };
  let mut lift_fn = build_component_struct_lift_fn(&dt_type, 11, 1, &struct_layout, &codecs);
  lift_fn.export_name = Some("lift".into());
  let mut lower_fn = super::component::build_component_struct_lower_fn(&dt_type, 11, &struct_layout, &codecs);
  lower_fn.export_name = Some("lower".into());
  let alloc_fn = CompiledFn {
    export_name: None,
    params: vec![ValType::I32],
    results: vec![ValType::I32],
    locals: vec![],
    instructions: vec![Instruction::I32Const(HEAP_BASE + 1024)],
  };
  let bytes = build_wasm_module(
    &[alloc_fn, lift_fn, lower_fn],
    &[],
    HEAP_BASE,
    &[],
    &[],
    1,
    ModuleFunctionLayout {
      number_format_fn_count: 0,
      math_ops_fn_count: 0,
      memory_layout: WasmMemoryLayout::compute(HEAP_BASE, 0),
      global_layout: WasmGlobalLayout::compute(0, false),
      function_names: vec![],
      prune_unused_imports: false,
    },
  )
  .expect("valid component struct lift/lower module");
  let engine = Engine::default();
  let module = Module::new(&engine, &bytes).expect("compile lift/lower module");
  let mut store = Store::new(&engine, ());
  let instance = Instance::new(&mut store, &module, &[]).expect("instantiate module");
  let memory = instance.get_memory(&mut store, "memory").expect("memory export");

  let wit_src_ptr = HEAP_BASE + 256;
  let seconds_val: u64 = 1_700_000_000_123;
  let nanos_val: u32 = 987_654_321;
  memory
    .write(&mut store, wit_src_ptr as usize, &seconds_val.to_le_bytes())
    .expect("write seconds");
  memory
    .write(&mut store, (wit_src_ptr + 8) as usize, &nanos_val.to_le_bytes())
    .expect("write nanos");

  let lift = instance.get_typed_func::<i32, f64>(&mut store, "lift").expect("lift export");
  let heap_ptr = lift.call(&mut store, wit_src_ptr).expect("call lift") as i32;
  assert_eq!(heap_ptr, HEAP_BASE + 1024 + 8);

  // Calcit heap slot 0 is nanoseconds (UInt32), slot 1 is seconds (UInt64)
  let mut nano_bytes = [0u8; 4];
  let mut sec_bytes = [0u8; 8];
  memory
    .read(&store, (heap_ptr as u32 + struct_layout.fields[0].offset) as usize, &mut nano_bytes)
    .expect("read heap nanoseconds");
  memory
    .read(&store, (heap_ptr as u32 + struct_layout.fields[1].offset) as usize, &mut sec_bytes)
    .expect("read heap seconds");
  assert_eq!(u32::from_le_bytes(nano_bytes), nanos_val);
  assert_eq!(u64::from_le_bytes(sec_bytes), seconds_val);

  // Lower back into a different WIT buffer at HEAP_BASE + 512 and verify WIT field offsets
  let wit_dst_ptr = HEAP_BASE + 512;
  let lower = instance
    .get_typed_func::<(f64, i32), ()>(&mut store, "lower")
    .expect("lower export");
  lower.call(&mut store, (f64::from(heap_ptr), wit_dst_ptr)).expect("call lower");

  let mut out_sec_bytes = [0u8; 8];
  let mut out_nano_bytes = [0u8; 4];
  memory
    .read(&store, wit_dst_ptr as usize, &mut out_sec_bytes)
    .expect("read out seconds");
  memory
    .read(&store, (wit_dst_ptr + 8) as usize, &mut out_nano_bytes)
    .expect("read out nanos");
  assert_eq!(u64::from_le_bytes(out_sec_bytes), seconds_val);
  assert_eq!(u32::from_le_bytes(out_nano_bytes), nanos_val);

  // Non-alphabetical enum: zebra (String) -> 0, alpha (UInt32) -> 1, middle () -> 2
  let status_proto = CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("app.main/Status")),
      name: EdnTag::new("Status"),
      fields: Arc::new(vec![EdnTag::new("alpha"), EdnTag::new("middle"), EdnTag::new("zebra")]),
      declaration_fields: Some(Arc::new(vec![EdnTag::new("zebra"), EdnTag::new("alpha"), EdnTag::new("middle")])),
      field_types: Arc::new(vec![calcit_core::calcit::DYNAMIC_TYPE.clone(); 3]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32).to_calcit(),
      ]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![CalcitTypeAnnotation::String.to_calcit()]))),
    ],
  );
  let status_enum = Arc::new(CalcitEnumDef::from_struct(status_proto).expect("valid Status enum"));
  let status_type = component_abi_type(
    &CalcitTypeAnnotation::Enum(status_enum, Arc::new(vec![])),
    "app.main/echo-status",
    "logical_schema.result",
  )
  .expect("derive non-alphabetical Status enum shape");

  let ComponentAbiType::Enum(ref status_enum_ty) = status_type else {
    panic!("expected ComponentAbiType::Enum, got {status_type:?}");
  };
  assert_eq!(
    status_enum_ty
      .variants
      .iter()
      .map(|v| (v.tag.as_str(), v.internal_index))
      .collect::<Vec<_>>(),
    vec![("zebra", 2), ("alpha", 0), ("middle", 1)]
  );
  assert_eq!(component_flat_types(&status_type), vec![ValType::I32, ValType::I32, ValType::I32]);
  let status_layout = component_memory_layout(&status_type);
  assert_eq!(status_layout.size, 12);
  assert_eq!(status_layout.alignment, 4);
}

#[test]
fn component_abi_char_and_tuple_layouts_and_flat_shapes() {
  // Char: Unicode scalar value, flat i32, 4-byte size/alignment.
  let char_ann = CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char);
  let char_abi = component_abi_type(&char_ann, "app.main/echo-char", "logical_schema.result").expect("Char ABI type");
  assert_eq!(char_abi, ComponentAbiType::Char);
  assert_eq!(component_flat_types(&char_abi), vec![ValType::I32]);
  let char_layout = component_memory_layout(&char_abi);
  assert_eq!(char_layout.size, 4);
  assert_eq!(char_layout.alignment, 4);

  // CalcitNumericRefinement::Char accepts valid Unicode scalar values and rejects surrogates / out-of-range.
  assert!(CalcitNumericRefinement::Char.accepts(0.0));
  assert!(CalcitNumericRefinement::Char.accepts(65.0));
  assert!(CalcitNumericRefinement::Char.accepts(0xD7FF as f64));
  assert!(CalcitNumericRefinement::Char.accepts(0xE000 as f64));
  assert!(CalcitNumericRefinement::Char.accepts(0x10_FFFF as f64));
  assert!(!CalcitNumericRefinement::Char.accepts(-1.0));
  assert!(!CalcitNumericRefinement::Char.accepts(65.5));
  assert!(!CalcitNumericRefinement::Char.accepts(0xD800 as f64));
  assert!(!CalcitNumericRefinement::Char.accepts(0xDFFF as f64));
  assert!(!CalcitNumericRefinement::Char.accepts(0x11_0000 as f64));
  assert!(!CalcitNumericRefinement::Char.accepts(f64::NAN));
  assert!(!CalcitNumericRefinement::Char.accepts(f64::INFINITY));

  // Tuple<UInt8, UInt64, UInt16>: offsets 0, 8, 16 -> size 24, alignment 8.
  let padded_tuple = CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt8)),
    Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
    Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt16)),
  ]));
  let padded_abi = component_abi_type(&padded_tuple, "app.main/echo-padded", "logical_schema.result").expect("padded Tuple ABI type");
  assert_eq!(component_flat_types(&padded_abi), vec![ValType::I32, ValType::I64, ValType::I32]);
  let padded_layout = component_memory_layout(&padded_abi);
  assert_eq!(padded_layout.size, 24);
  assert_eq!(padded_layout.alignment, 8);

  // Tuple<Char, String>: offsets 0 (4 bytes), 4 (8 bytes) -> size 12, alignment 4, flat [I32, I32, I32].
  let mixed_tuple = CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char)),
    Arc::new(CalcitTypeAnnotation::String),
  ]));
  let mixed_abi = component_abi_type(&mixed_tuple, "app.main/echo-mixed", "logical_schema.result").expect("mixed Tuple ABI type");
  assert_eq!(component_flat_types(&mixed_abi), vec![ValType::I32, ValType::I32, ValType::I32]);
  let mixed_layout = component_memory_layout(&mixed_abi);
  assert_eq!(mixed_layout.size, 12);
  assert_eq!(mixed_layout.alignment, 4);

  // Nested Tuple<Tuple<UInt8, Char>, Option<Tuple<UInt32, String>>>.
  let nested_tuple = CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt8)),
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char)),
    ]))),
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
        Arc::new(CalcitTypeAnnotation::String),
      ])))]),
    )),
  ]));
  let nested_abi = component_abi_type(&nested_tuple, "app.main/echo-nested", "logical_schema.result").expect("nested Tuple ABI type");
  assert_eq!(
    component_flat_types(&nested_abi),
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32]
  );
  let nested_layout = component_memory_layout(&nested_abi);
  // Inner tuple<u8, char>: size 8, align 4.
  // Option<tuple<u32, string>>: tag(1) + pad(3) + payload(12, align 4) = size 16, align 4.
  // Outer tuple: 8 + 16 = 24, align 4.
  assert_eq!(nested_layout.size, 24);
  assert_eq!(nested_layout.alignment, 4);

  // Empty tuple and Unit tuple elements are rejected.
  let empty_err = component_abi_type(
    &CalcitTypeAnnotation::Tuple(Arc::new(vec![])),
    "app.main/bad-empty",
    "logical_schema.result",
  )
  .expect_err("empty Tuple must be rejected");
  assert!(empty_err.contains("E_COMPONENT_ABI_EMPTY_TUPLE"), "{empty_err}");

  let unit_err = component_abi_type(
    &CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
      Arc::new(CalcitTypeAnnotation::Unit),
    ])),
    "app.main/bad-unit",
    "logical_schema.result",
  )
  .expect_err("Unit inside Tuple must be rejected");
  assert!(unit_err.contains("E_COMPONENT_ABI_UNIT_TUPLE_ELEMENT"), "{unit_err}");
}

#[test]
fn ignored_payload_wildcard_in_option_and_result_match_preserves_outer_underscore_local_in_wasm() {
  std::thread::Builder::new()
    .stack_size(64 * 1024 * 1024)
    .spawn(|| {
      let _guard = calcit_core::program::lock_program_test_state();
      let ns = "tests.wasm.ignored-wildcard-local";
      let core = calcit_core::load_core_snapshot().expect("embedded core");

      let snippets = [
        (
          "run",
          r#"
defwasm-export run ()
  let
      _ 10
      s $ let-some?
          _ $ Some |hello
        Some _
      r $ let?
          _ $ Result :ok |world
        Result :ok _
      sv $ match s
        (:some n) n
        (:none) 0
      rv $ match r
        (:ok n) n
        (:err _) 0
    &+ (&+ sv rv) _
"#,
          CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Number)),
        ),
        (
          "main!",
          "defn main! ()\n  , &unit",
          CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Unit)),
        ),
      ];

      let mut defs = HashMap::new();
      for (name, src, schema) in snippets {
        let parsed = cirru_parser::parse(src).expect("parse wasm snippet");
        let code = calcit_core::data::cirru::code_to_calcit(&parsed[0], ns, name, vec![]).expect("code_to_calcit");
        defs.insert(
          Arc::from(name),
          calcit_core::program::ProgramDefEntry {
            tags: Default::default(),
            code,
            schema: Arc::new(schema),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        );
      }

      {
        let mut program_data = calcit_core::program::PROGRAM_CODE_DATA.write().unwrap();
        program_data.extend(calcit_core::program::extract_program_data(&core).expect("core source"));
        program_data.insert(
          Arc::from(ns),
          calcit_core::program::ProgramFileData {
            import_map: HashMap::new(),
            defs,
          },
        );
      }

      let warnings = std::cell::RefCell::new(vec![]);
      calcit_core::runner::preprocess::ensure_ns_def_compiled(
        calcit_core::calcit::CORE_NS,
        calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
        &warnings,
        &calcit_core::call_stack::CallStackList::default(),
      )
      .expect("bootstrap core impls");
      for def_name in ["run", "main!"] {
        calcit_core::runner::preprocess::ensure_ns_def_compiled(
          ns,
          def_name,
          &warnings,
          &calcit_core::call_stack::CallStackList::default(),
        )
        .expect("preprocess wasm test def");
      }

      let dir = tempfile::tempdir().expect("tempdir for wasm output");
      let wasm_path = dir.path().join("ignored_wildcard.wasm");
      super::emit_wasm_with_output(
        ns,
        "main!",
        dir.path().to_str().expect("dir path"),
        Some(wasm_path.to_str().expect("wasm path")),
        WasmTarget::Core,
        WasmBoundary::Native,
        WasiWorld::Command,
        false,
      )
      .expect("emit valid WASM module with outer `_` preserved across `(:some _)` and `(:ok _)`");

      let engine = Engine::default();
      let module = Module::from_file(&engine, &wasm_path).expect("validate WASM module in Wasmtime");
      let mut store = Store::new(&engine, ());
      let instance = Instance::new(&mut store, &module, &[]).expect("instantiate WASM module");
      let run_fn = instance
        .get_typed_func::<(), f64>(&mut store, "run")
        .expect("lookup exported `run`");
      assert_eq!(run_fn.call(&mut store, ()).expect("execute `run`"), 30.0);
    })
    .expect("spawn wasm test thread")
    .join()
    .expect("join wasm test thread");
}

#[test]
fn heterogeneous_enum_list_preserves_tuple_slot_evidence_in_wasm() {
  std::thread::Builder::new()
    .stack_size(64 * 1024 * 1024)
    .spawn(|| {
      let _guard = calcit_core::program::lock_program_test_state();
      let ns = "tests.wasm.heterogeneous-enum-list";
      let core = calcit_core::load_core_snapshot().expect("embedded core");

      let snippets = [
        (
          "make-declared",
          r#"
defn make-declared ()
  []
    Result :ok 42
    Result :ok |hello
"#,
          CalcitTypeAnnotation::from_function_parts(
            vec![],
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/Result"),
              Arc::new(vec![super::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::String)]),
            )))),
          ),
        ),
        (
          "make-inferred",
          r#"
defn make-inferred ()
  []
    try-parse-cirru-edn-as "|do 7" 'Int32
    try-parse-cirru-edn-as "|do |world" 'String
"#,
          CalcitTypeAnnotation::Dynamic,
        ),
        (
          "run",
          r#"
defwasm-export run ()
  let
      xs $ make-declared
      ys $ make-inferred
      a $ result:unwrap-or (&list:nth xs 0) 0
      b $ result:unwrap-or (&list:nth ys 0) 0
    &+ a b
"#,
          CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Number)),
        ),
        (
          "main!",
          "defn main! ()\n  , &unit",
          CalcitTypeAnnotation::from_function_parts(vec![], Arc::new(CalcitTypeAnnotation::Unit)),
        ),
      ];

      let mut defs = HashMap::new();
      for (name, src, schema) in snippets {
        let parsed = cirru_parser::parse(src).expect("parse wasm snippet");
        let code = calcit_core::data::cirru::code_to_calcit(&parsed[0], ns, name, vec![]).expect("code_to_calcit");
        defs.insert(
          Arc::from(name),
          calcit_core::program::ProgramDefEntry {
            tags: Default::default(),
            code,
            schema: Arc::new(schema),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        );
      }

      {
        let mut program_data = calcit_core::program::PROGRAM_CODE_DATA.write().unwrap();
        program_data.extend(calcit_core::program::extract_program_data(&core).expect("core source"));
        program_data.insert(
          Arc::from(ns),
          calcit_core::program::ProgramFileData {
            import_map: HashMap::new(),
            defs,
          },
        );
      }

      let warnings = std::cell::RefCell::new(vec![]);
      calcit_core::runner::preprocess::ensure_ns_def_compiled(
        calcit_core::calcit::CORE_NS,
        calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
        &warnings,
        &calcit_core::call_stack::CallStackList::default(),
      )
      .expect("bootstrap core impls");
      for def_name in ["make-declared", "make-inferred", "run", "main!"] {
        calcit_core::runner::preprocess::ensure_ns_def_compiled(
          ns,
          def_name,
          &warnings,
          &calcit_core::call_stack::CallStackList::default(),
        )
        .expect("preprocess wasm test def");
      }

      let dir = tempfile::tempdir().expect("tempdir for wasm output");
      let wasm_path = dir.path().join("heterogeneous_enum_list.wasm");
      super::emit_wasm_with_output(
        ns,
        "main!",
        dir.path().to_str().expect("dir path"),
        Some(wasm_path.to_str().expect("wasm path")),
        WasmTarget::Core,
        WasmBoundary::Native,
        WasiWorld::Command,
        false,
      )
      .expect("emit valid WASM module preserving heterogeneous enum list slot types");

      let engine = Engine::default();
      let module = Module::from_file(&engine, &wasm_path).expect("validate WASM module in Wasmtime");
      let mut store = Store::new(&engine, ());
      let instance = Instance::new(&mut store, &module, &[]).expect("instantiate WASM module");
      let run_fn = instance
        .get_typed_func::<(), f64>(&mut store, "run")
        .expect("lookup exported `run`");
      assert_eq!(run_fn.call(&mut store, ()).expect("execute `run`"), 49.0);
    })
    .expect("spawn wasm test thread")
    .join()
    .expect("join wasm test thread");
}
