use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitStructDef, CalcitTrait,
  CalcitTraitMemberKind, CalcitTypeAnnotation, SchemaKind, canonical_type_hash, canonical_type_key,
};
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchArm, TypedMatchPattern,
  TypedProgram, TypedTypeValue,
};

use super::defs::{LintCtx, Linter, LocalScope};
use super::env::CoreLintEnv;
use super::narrowing::find_union_member_by_kind;
use super::stdlib::{CORE_STDLIB_INDEX, MethodTargetMap, collect_core_method_targets};

fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::core_option_type(inner)
}
use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

fn test_ctx<'a, 'b>(
  env: &'b CoreLintEnv<'a>,
  ns: &'b str,
  owner: &'b str,
  js_target_mode: bool,
  allow_decode_dyn: bool,
) -> LintCtx<'a, 'b> {
  LintCtx {
    allow_decode_dyn,
    ..LintCtx::new_root(env, ns, owner, js_target_mode)
  }
}

fn verify_expr(
  ctx: &LintCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  Linter { ctx: *ctx, report, errors }.verify_expr(expr, scope)
}

#[allow(clippy::too_many_arguments)]
fn check_fn_signature_call(
  ctx: &LintCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut report = CoreLintReport::default();
  Linter {
    ctx: *ctx,
    report: &mut report,
    errors,
  }
  .check_fn_signature_call(fn_sig, override_arity, allow_stdlib_open_params, arg_tys, expected_ret_hint, label)
}

fn verify_call_spread_direct_call(
  ctx: &LintCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut report = CoreLintReport::default();
  Linter {
    ctx: *ctx,
    report: &mut report,
    errors,
  }
  .verify_call_spread_direct_call(arg_tys, expected_ret_hint, label)
}

fn narrow_scopes_for_if(ctx: &LintCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  super::narrowing::narrow_scopes_for_if(*ctx, cond, scope)
}

use crate::calcit::{DYNAMIC_TYPE, EnumVariant};
use crate::call_stack::CallStackList;
use crate::program;
use crate::runner::preprocess;
use crate::typed_ir::{TypedEffects, TypedModule, TypedParam, TypedStructFieldUpdate, lower_compiled_program};

fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
  let _guard = program::lock_program_test_state();
  let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  let extracted = program::extract_program_data(&snap).expect("extract program data");
  *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in defs {
    preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
  }
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  // Wipe `PROGRAM_CODE_DATA` before returning to prove `verify_typed_program` never reads frontend caches!
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
    *data = Default::default();
  }
  lowered
}

fn num_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Number)
}

fn str_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::String)
}

fn bool_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Bool)
}

fn num_lit(n: f64) -> TypedExpr {
  TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::Literal(TypedLiteral::Number(n)),
    location: None,
  }
}

fn str_lit(s: &str) -> TypedExpr {
  TypedExpr {
    ty: str_ty(),
    kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(s))),
    location: None,
  }
}

fn bool_lit(b: bool) -> TypedExpr {
  TypedExpr {
    ty: bool_ty(),
    kind: TypedExprKind::Literal(TypedLiteral::Bool(b)),
    location: None,
  }
}

fn single_fn_program(
  ns: &str,
  name: &str,
  params: Vec<TypedParam>,
  return_ty: Arc<CalcitTypeAnnotation>,
  body: Vec<TypedExpr>,
) -> TypedProgram {
  let func = TypedFn {
    params,
    rest_param: None,
    return_ty,
    body,
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let schema = func.to_fn_type();
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from(name),
    TypedDef {
      ns: Arc::from(ns),
      name: Arc::from(name),
      schema,
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(func),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from(ns),
    TypedModule {
      namespace: Arc::from(ns),
      defs,
    },
  );
  TypedProgram {
    modules,
    ..Default::default()
  }
}

fn make_point_struct_def() -> Arc<CalcitStructDef> {
  Arc::new(CalcitStructDef {
    definition_ref: Some(Arc::from("test.lint/Point")),
    name: EdnTag::from("Point"),
    fields: Arc::new(vec![EdnTag::from("x"), EdnTag::from("y")]),
    declaration_fields: None,
    field_types: Arc::new(vec![num_ty(), num_ty()]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
  })
}

fn make_shape_enum_def() -> Arc<CalcitEnumDef> {
  let mut fields = vec![EdnTag::from("circle"), EdnTag::from("rect")];
  fields.sort_by(|a, b| a.ref_str().cmp(b.ref_str()));
  let values = vec![
    Calcit::from(vec![num_ty().to_calcit()]),
    Calcit::from(vec![num_ty().to_calcit(), num_ty().to_calcit()]),
  ];
  let mut s = CalcitStructDef::from_fields(EdnTag::from("Shape"), fields);
  s.definition_ref = Some(Arc::from("test.lint/Shape"));
  let sv = crate::calcit::CalcitStructValue::from_values(Arc::new(s), values);
  let enum_def = CalcitEnumDef::from_struct(sv).expect("build Shape enum");
  assert_eq!(
    enum_def.variants(),
    &[
      EnumVariant {
        tag: EdnTag::from("circle"),
        payload_types: Arc::new(vec![num_ty()]),
      },
      EnumVariant {
        tag: EdnTag::from("rect"),
        payload_types: Arc::new(vec![num_ty(), num_ty()]),
      },
    ]
  );
  Arc::new(enum_def)
}

#[test]
fn verifies_clean_static_core_structs_enums_traits_dyn_box_and_any_without_preprocess_cache() {
  let snapshot_text = r#"{} (:package |lint-clean-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.clean/main!) (:mode :native) (:reload-fn 'demo.clean/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.clean
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number) (:impls Describable)
          :examples $ []
          :schema nil
        'Point:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Point Describable
            .describe $ fn (self)
              fn-type $ Fn Point (-> String)
              , |point
          :examples $ []
          :schema nil
        'Outcome $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Outcome (:ok Point) (:err String)
          :examples $ []
          :schema nil
        'step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step (p dx)
            let
                moved $ &struct:assoc p :x (&+ (:x p) dx)
              if (&> (:x moved) 0)
                Outcome :ok moved
                Outcome :err |non-positive
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Outcome)
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (i acc)
            if (&> i 5) acc $ recur (&+ i 1) (&+ acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'roundtrip-any $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn roundtrip-any (n)
            let
                boxed $ any:box n
              match (any:downcast boxed Number)
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 2 :y 3
                dyn-p $ dyn:box p Describable
                label $ .describe dyn-p
                res $ step p 4
                base $ match res
                  (:ok p2) (:x p2)
                  (:err _msg) 0
              &+ base $ &+ (&str:count label) $ &+ (sum-to 1 0) (roundtrip-any 9)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.clean
"#;
  let ir = compile_and_lower_snapshot(
    snapshot_text,
    "demo.clean",
    &[
      "Describable",
      "Point",
      "Point:Describable",
      "Outcome",
      "step",
      "sum-to",
      "roundtrip-any",
      "main!",
    ],
  );
  let report = verify_typed_ir(&ir).expect("clean static-core TypedProgram must pass Core Lint");
  assert_eq!(report.definitions_checked, 8);
  assert!(report.functions_checked >= 5);
  assert!(report.expressions_checked >= 20);
}

#[test]
fn catches_mismatched_if_branch_types_and_non_bool_condition() {
  let bad_if = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::If {
      cond: Box::new(num_lit(1.0)),
      then_branch: Box::new(num_lit(10.0)),
      else_branch: Box::new(str_lit("not-a-number")),
    },
    location: None,
  };
  let program = single_fn_program("test.lint", "bad-if", vec![], num_ty(), vec![bad_if]);
  let errs = verify_typed_program(&program).expect_err("must reject non-Bool condition and mismatched if branches");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`if` condition")),
    "expected non-Bool condition error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
    "expected incompatible branch error, got: {errs:?}"
  );
}

#[test]
fn catches_mismatched_match_arms_non_exhaustive_patterns_and_bad_binding_types() {
  let shape_def = make_shape_enum_def();
  let shape_ty = Arc::new(CalcitTypeAnnotation::enum_type(shape_def.clone()));

  // Non-exhaustive (missing `:rect`), wrong payload binding type (`String` for `:circle Number`),
  // plus a second arm with mismatched return type (`String` vs `Number`).
  let match_expr = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::Match {
      scrutinee: Box::new(TypedExpr {
        ty: shape_ty.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("s"),
          idx: 1,
        },
        location: None,
      }),
      enum_def: Some(shape_def.clone()),
      arms: vec![TypedMatchArm {
        pattern: TypedMatchPattern::Variant {
          tag: EdnTag::from("circle"),
          variant_index: Some(0),
          bindings: vec![TypedParam {
            sym: Arc::from("r"),
            idx: 2,
            ty: str_ty(),
          }],
        },
        body: num_lit(1.0),
      }],
    },
    location: None,
  };
  let program = single_fn_program(
    "test.lint",
    "bad-match",
    vec![TypedParam {
      sym: Arc::from("s"),
      idx: 1,
      ty: shape_ty.clone(),
    }],
    num_ty(),
    vec![match_expr],
  );
  let errs = verify_typed_program(&program).expect_err("must reject non-exhaustive match and wrong binding type");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("non-exhaustive")),
    "expected non-exhaustive match error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("binding `r`")),
    "expected mismatched pattern binding error, got: {errs:?}"
  );

  // Exhaustive match where `:circle` returns `Number` and `:rect` returns `String`.
  let match_arm_mismatch = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::Match {
      scrutinee: Box::new(TypedExpr {
        ty: shape_ty.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("s"),
          idx: 1,
        },
        location: None,
      }),
      enum_def: Some(shape_def),
      arms: vec![
        TypedMatchArm {
          pattern: TypedMatchPattern::Variant {
            tag: EdnTag::from("circle"),
            variant_index: Some(0),
            bindings: vec![TypedParam {
              sym: Arc::from("r"),
              idx: 2,
              ty: num_ty(),
            }],
          },
          body: num_lit(1.0),
        },
        TypedMatchArm {
          pattern: TypedMatchPattern::Variant {
            tag: EdnTag::from("rect"),
            variant_index: Some(1),
            bindings: vec![
              TypedParam {
                sym: Arc::from("w"),
                idx: 3,
                ty: num_ty(),
              },
              TypedParam {
                sym: Arc::from("h"),
                idx: 4,
                ty: num_ty(),
              },
            ],
          },
          body: str_lit("bad-arm"),
        },
      ],
    },
    location: None,
  };
  let program2 = single_fn_program(
    "test.lint",
    "bad-match-arms",
    vec![TypedParam {
      sym: Arc::from("s"),
      idx: 1,
      ty: shape_ty,
    }],
    num_ty(),
    vec![match_arm_mismatch],
  );
  let errs2 = verify_typed_program(&program2).expect_err("must reject incompatible match arm types");
  assert!(
    errs2
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `match` arm types")),
    "expected incompatible match arm error, got: {errs2:?}"
  );
}

#[test]
fn catches_wrong_call_direct_arg_types_and_arity() {
  let callee_fn = TypedFn {
    params: vec![
      TypedParam {
        sym: Arc::from("a"),
        idx: 1,
        ty: num_ty(),
      },
      TypedParam {
        sym: Arc::from("b"),
        idx: 2,
        ty: bool_ty(),
      },
    ],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![num_lit(0.0)],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let caller_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![
      TypedExpr {
        ty: num_ty(),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from("test.lint"),
          callee_def: Arc::from("target"),
          args: vec![num_lit(1.0)],
        },
        location: None,
      },
      TypedExpr {
        ty: num_ty(),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from("test.lint"),
          callee_def: Arc::from("target"),
          args: vec![str_lit("wrong-type"), bool_lit(true)],
        },
        location: None,
      },
    ],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };

  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("target"),
    TypedDef {
      ns: Arc::from("test.lint"),
      name: Arc::from("target"),
      schema: callee_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(callee_fn),
    },
  );
  defs.insert(
    Arc::from("caller"),
    TypedDef {
      ns: Arc::from("test.lint"),
      name: Arc::from("caller"),
      schema: caller_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(caller_fn),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("test.lint"),
    TypedModule {
      namespace: Arc::from("test.lint"),
      defs,
    },
  );
  let errs = verify_typed_program(&TypedProgram {
    modules,
    ..Default::default()
  })
  .expect_err("must reject wrong CallDirect arity and arg types");
  assert!(
    errs.iter().any(|e| e.kind == CoreLintErrorKind::ArityMismatch),
    "expected ArityMismatch, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("argument #0")),
    "expected TypeMismatch on argument #0, got: {errs:?}"
  );
}

#[test]
fn catches_invalid_struct_and_enum_construction_and_updates() {
  let point_def = make_point_struct_def();
  let shape_def = make_shape_enum_def();
  let point_ty = Arc::new(CalcitTypeAnnotation::struct_type(point_def.clone()));
  let shape_ty = Arc::new(CalcitTypeAnnotation::enum_type(shape_def.clone()));

  // Bad StructConstruct: `:x` gets `String` instead of `Number`, and `:y` is missing!
  let bad_struct = TypedExpr {
    ty: point_ty.clone(),
    kind: TypedExprKind::StructConstruct {
      struct_def: Some(point_def),
      fields: vec![(EdnTag::from("x"), str_lit("bad-x"))],
    },
    location: None,
  };
  // Bad StructFieldUpdate: updating `:y` with `Bool`.
  let bad_update = TypedExpr {
    ty: point_ty,
    kind: TypedExprKind::StructFieldUpdate {
      target: Box::new(bad_struct),
      updates: vec![TypedStructFieldUpdate {
        field: EdnTag::from("y"),
        field_index: Some(1),
        value: bool_lit(false),
      }],
    },
    location: None,
  };
  // Bad EnumConstruct: `:circle` expects 1 `Number` payload, given `String`.
  let bad_enum = TypedExpr {
    ty: shape_ty.clone(),
    kind: TypedExprKind::EnumConstruct {
      enum_def: Some(shape_def),
      variant: EdnTag::from("circle"),
      variant_index: Some(0),
      payloads: vec![str_lit("not-a-radius")],
    },
    location: None,
  };

  let program = single_fn_program("test.lint", "bad-nominal", vec![], shape_ty, vec![bad_update, bad_enum]);
  let errs = verify_typed_program(&program).expect_err("must reject invalid struct and enum constructions");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("field `x` expects")),
    "expected struct field `x` type error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("missing required field `y`")),
    "expected missing field `y` error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("update expects")),
    "expected struct field update type error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidEnumOp && e.message.contains("variant `:circle` payload #0")),
    "expected enum payload type error, got: {errs:?}"
  );
}

#[test]
fn catches_unbound_local_dynamic_leakage_opaque_and_non_option_any_downcast() {
  let unbound_local = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::Local {
      sym: Arc::from("ghost"),
      idx: 99,
    },
    location: None,
  };
  let dynamic_let = TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Let {
      binding: TypedParam {
        sym: Arc::from("d"),
        idx: 5,
        ty: DYNAMIC_TYPE.clone(),
      },
      init: Box::new(num_lit(1.0)),
      body: vec![TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Opaque(Calcit::Nil),
        location: None,
      }],
    },
    location: None,
  };
  let num_key = canonical_type_key(&CalcitTypeAnnotation::Number, None).expect("number key");
  let num_hash = canonical_type_hash(&num_key);
  let bad_downcast = TypedExpr {
    // Illegally claims bare `Number` instead of `Option<Number>`!
    ty: num_ty(),
    kind: TypedExprKind::AnyDowncast {
      boxed: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Any),
        kind: TypedExprKind::AnyBox {
          value: Box::new(num_lit(42.0)),
          type_key: Arc::from(num_key.as_str()),
          type_hash: num_hash,
        },
        location: None,
      }),
      target_ty: num_ty(),
      type_key: Arc::from(num_key.as_str()),
      type_hash: num_hash,
    },
    location: None,
  };

  let program = single_fn_program(
    "test.lint",
    "bad-axioms",
    vec![],
    num_ty(),
    vec![unbound_local, dynamic_let, bad_downcast],
  );
  let errs = verify_typed_program(&program).expect_err("must catch unbound local, Dynamic, Opaque, and non-Option AnyDowncast");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::UnboundLocal && e.message.contains("ghost")),
    "expected UnboundLocal for `ghost`, got: {errs:?}"
  );
  assert!(
    errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
    "expected DynamicLeakage, got: {errs:?}"
  );
  assert!(
    errs.iter().any(|e| e.kind == CoreLintErrorKind::OpaqueNode),
    "expected OpaqueNode, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidAnyOp && e.message.contains("non-Option")),
    "expected InvalidAnyOp for non-Option `any:downcast`, got: {errs:?}"
  );
}

#[test]
fn catches_invalid_dyn_box_unimplemented_trait_and_non_object_safe_trait() {
  let point_def = make_point_struct_def();
  let point_ty = Arc::new(CalcitTypeAnnotation::struct_type(point_def.clone()));

  // Binary `Self` in second parameter violates object safety.
  let binary_trait = Arc::new(CalcitTrait {
    runtime_id: None,
    definition_ref: Some(Arc::from("test.lint/BinaryEq")),
    name: EdnTag::from("BinaryEq"),
    associated_types: Arc::new(vec![]),
    methods: Arc::new(vec![EdnTag::from("same")]),
    defaults: Arc::new(vec![None]),
    method_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
      ],
      return_type: bool_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })))]),
    member_kinds: Arc::new(vec![CalcitTraitMemberKind::Method]),
    requires: Arc::new(vec![]),
  });

  let dyn_ty = Arc::new(CalcitTypeAnnotation::DynTrait(binary_trait.clone()));
  let bad_dyn_box = TypedExpr {
    ty: dyn_ty.clone(),
    kind: TypedExprKind::DynBox {
      value: Box::new(TypedExpr {
        ty: point_ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(point_def),
          fields: vec![(EdnTag::from("x"), num_lit(1.0)), (EdnTag::from("y"), num_lit(2.0))],
        },
        location: None,
      }),
      trait_def: binary_trait,
    },
    location: None,
  };

  let program = single_fn_program("test.lint", "bad-dyn-box", vec![], dyn_ty, vec![bad_dyn_box]);
  let errs = verify_typed_program(&program).expect_err("must reject non-object-safe and unimplemented DynBox");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidTraitOp && e.message.contains("object-safe")),
    "expected object-safety error, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidTraitOp && e.message.contains("does not implement trait")),
    "expected missing trait implementation error, got: {errs:?}"
  );
}

#[test]
fn unified_object_safety_rejects_self_in_return_type_in_core_lint() {
  let clone_trait = Arc::new(CalcitTrait {
    runtime_id: None,
    definition_ref: Some(Arc::from("test.lint/CloneLike")),
    name: EdnTag::from("CloneLike"),
    associated_types: Arc::new(vec![]),
    methods: Arc::new(vec![EdnTag::from("clone")]),
    defaults: Arc::new(vec![None]),
    method_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
      vec![],
      vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self")))],
      None,
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
      HashSet::new(),
    ))))]),
    member_kinds: Arc::new(vec![CalcitTraitMemberKind::Method]),
    requires: Arc::new(vec![]),
  });
  assert!(!clone_trait.is_object_safe());
  let point_def = make_point_struct_def();
  let dyn_ty = Arc::new(CalcitTypeAnnotation::DynTrait(clone_trait.clone()));
  let bad_box = TypedExpr {
    ty: dyn_ty.clone(),
    kind: TypedExprKind::DynBox {
      value: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::struct_type(point_def.clone())),
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(point_def),
          fields: vec![(EdnTag::from("x"), num_lit(1.0)), (EdnTag::from("y"), num_lit(2.0))],
        },
        location: None,
      }),
      trait_def: clone_trait,
    },
    location: None,
  };
  let program = single_fn_program("test.lint", "bad-ret-self", vec![], dyn_ty, vec![bad_box]);
  let errs = verify_typed_program(&program).expect_err("must reject Self-returning trait in DynBox");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidTraitOp && e.message.contains("object-safe")),
    "expected object-safety error, got: {errs:?}"
  );
}

#[test]
fn catches_forged_static_annotation_hiding_synthesized_dynamic_type() {
  let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
  let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
  let forged_call = TypedExpr {
    // Forged static `Unit` annotation on an open `Dynamic`-returning call!
    ty: unit_ty.clone(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from("calcit.core"),
      callee_def: Arc::from("&get-raw"),
      args: vec![
        TypedExpr {
          ty: dyn_ty,
          kind: TypedExprKind::Local {
            sym: Arc::from("open-base"),
            idx: 0,
          },
          location: None,
        },
        num_lit(0.0),
      ],
    },
    location: None,
  };
  let static_call_forged = TypedExpr {
    // A static String `&get-raw` projects `:string`, catching forged `:unit` as TypeMismatch.
    ty: unit_ty.clone(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from("calcit.core"),
      callee_def: Arc::from("&get-raw"),
      args: vec![str_lit("|a"), num_lit(0.0)],
    },
    location: None,
  };
  let forged_global = TypedExpr {
    // Forged static `Unit` annotation on a `Dynamic`-carrying global ref!
    ty: unit_ty,
    kind: TypedExprKind::GlobalRef {
      ns: Arc::from("calcit.core"),
      def: Arc::from("&impl:get"),
      def_id: None,
    },
    location: None,
  };
  let do_block = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::Do(vec![forged_call, static_call_forged, forged_global, num_lit(0.0)]),
    location: None,
  };

  let program = single_fn_program(
    "test.lint",
    "forged-dyn-in-do",
    vec![TypedParam {
      sym: Arc::from("open-base"),
      idx: 0,
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
    }],
    num_ty(),
    vec![do_block],
  );
  let errs = verify_typed_program(&program).expect_err("must reject forged static annotation hiding synthesized Dynamic");
  let dyn_errs: Vec<_> = errs.iter().filter(|e| e.kind == CoreLintErrorKind::DynamicLeakage).collect();
  assert!(
    dyn_errs.len() >= 2,
    "expected DynamicLeakage for both forged CallDirect and forged GlobalRef, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("synthesizes `:string`")),
    "expected static &get-raw on String to synthesize `:string`, got: {errs:?}"
  );
}

#[test]
fn rejects_js_host_boundary_expr_and_js_ffi_export_in_portable_static_core() {
  use crate::js_ffi_source::JsFfiSource;
  use crate::typed_ir::{TypedDef, TypedDefKind, TypedEffects, TypedJsHostOp, TypedModule};
  use std::collections::BTreeMap;

  let js_expr = TypedExpr {
    ty: str_ty(),
    kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Typeof(Box::new(str_lit("hi")))),
    location: None,
  };
  let probe_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: str_ty(),
    body: vec![js_expr],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let host_now_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![],
    export_kind: TypedExportKind::JsFfi {
      source: JsFfiSource::Inline("() => Date.now()".to_owned()),
      modules: vec![],
      target: None,
    },
    is_async: false,
  };
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("probe-typeof"),
    TypedDef {
      ns: Arc::from("test.js_lint"),
      name: Arc::from("probe-typeof"),
      schema: probe_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(probe_fn),
    },
  );
  defs.insert(
    Arc::from("host-now"),
    TypedDef {
      ns: Arc::from("test.js_lint"),
      name: Arc::from("host-now"),
      schema: host_now_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(host_now_fn),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(
    Arc::from("test.js_lint"),
    TypedModule {
      namespace: Arc::from("test.js_lint"),
      defs,
    },
  );
  let program = TypedProgram {
    modules,
    ..Default::default()
  };
  let errs = verify_typed_program(&program).expect_err("portable Core Lint must reject :js-ffi boundaries");
  assert!(
    errs
      .iter()
      .any(|e| e.owner == "test.js_lint/probe-typeof" && e.kind == CoreLintErrorKind::JsHostBoundary),
    "expected JsHostBoundary on probe-typeof, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.owner == "test.js_lint/host-now" && e.kind == CoreLintErrorKind::JsHostBoundary),
    "expected JsHostBoundary on host-now, got: {errs:?}"
  );

  let try_js_expr = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![str_ty(), str_ty()]),
    )),
    kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs {
      body: Box::new(str_lit("ok")),
      is_async: false,
    }),
    location: None,
  };
  let try_js_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: try_js_expr.ty.clone(),
    body: vec![try_js_expr],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let mut try_js_program = program;
  try_js_program.modules.get_mut("test.js_lint").expect("module").defs.insert(
    Arc::from("probe-try-js"),
    TypedDef {
      ns: Arc::from("test.js_lint"),
      name: Arc::from("probe-try-js"),
      schema: try_js_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(try_js_fn),
    },
  );
  let try_js_errs = verify_typed_program(&try_js_program).expect_err("portable Core Lint must reject TryJs");
  assert!(
    try_js_errs
      .iter()
      .any(|e| e.owner == "test.js_lint/probe-try-js" && e.kind == CoreLintErrorKind::JsHostBoundary),
    "expected JsHostBoundary on probe-try-js, got: {try_js_errs:?}"
  );
}

#[test]
fn rejects_distinct_nominal_if_branches_and_bad_enum_assoc_update_and_forged_nth() {
  let point_def = make_point_struct_def();
  let mut user_def = (*point_def).clone();
  user_def.definition_ref = Some(Arc::from("test.lint/User"));
  user_def.name = EdnTag::from("User");
  let user_def = Arc::new(user_def);
  let point_ty = Arc::new(CalcitTypeAnnotation::struct_type(point_def.clone()));
  let user_ty = Arc::new(CalcitTypeAnnotation::struct_type(user_def.clone()));

  let mismatch_struct_if = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct)),
    kind: TypedExprKind::If {
      cond: Box::new(bool_lit(true)),
      then_branch: Box::new(TypedExpr {
        ty: user_ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(user_def),
          fields: vec![(EdnTag::from("x"), num_lit(1.0)), (EdnTag::from("y"), num_lit(2.0))],
        },
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: point_ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(point_def),
          fields: vec![(EdnTag::from("x"), num_lit(3.0)), (EdnTag::from("y"), num_lit(4.0))],
        },
        location: None,
      }),
    },
    location: None,
  };

  let opt_num_ty = core_option_type(num_ty());
  let res_str_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![str_ty(), str_ty()]),
  ));
  let mismatch_enum_if = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
    kind: TypedExprKind::If {
      cond: Box::new(bool_lit(false)),
      then_branch: Box::new(TypedExpr {
        ty: opt_num_ty.clone(),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("Some"),
          args: vec![num_lit(1.0)],
        },
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: res_str_ty,
        kind: TypedExprKind::EnumConstruct {
          enum_def: CORE_STDLIB_INDEX.enums.get("calcit.core/Result").cloned(),
          variant: EdnTag::from("ok"),
          variant_index: Some(1),
          payloads: vec![str_lit("hi")],
        },
        location: None,
      }),
    },
    location: None,
  };

  // `(&enum:assoc (Some 1) 1 |bad)` must fail payload slot type check!
  let bad_enum_assoc = TypedExpr {
    ty: opt_num_ty.clone(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnumAssoc,
      args: vec![
        TypedExpr {
          ty: opt_num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("Some"),
            args: vec![num_lit(1.0)],
          },
          location: None,
        },
        num_lit(1.0),
        str_lit("bad"),
      ],
    },
    location: None,
  };

  // Forged `String` annotation on `(&enum:nth (Some 1) 1)` (whose slot is `Number`) must fail!
  let forged_enum_nth = TypedExpr {
    ty: str_ty(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnumNth,
      args: vec![
        TypedExpr {
          ty: opt_num_ty,
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("Some"),
            args: vec![num_lit(1.0)],
          },
          location: None,
        },
        num_lit(1.0),
      ],
    },
    location: None,
  };

  let program1 = single_fn_program(
    "test.lint",
    "bad-struct-if",
    vec![],
    Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct)),
    vec![mismatch_struct_if],
  );
  let errs1 = verify_typed_program(&program1).expect_err("must reject User vs Point if branches");
  assert!(
    errs1
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
    "expected incompatible struct branch error, got: {errs1:?}"
  );

  let program2 = single_fn_program(
    "test.lint",
    "bad-enum-if",
    vec![],
    Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
    vec![mismatch_enum_if],
  );
  let errs2 = verify_typed_program(&program2).expect_err("must reject Option vs Result if branches");
  assert!(
    errs2
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
    "expected incompatible enum branch error, got: {errs2:?}"
  );

  let program3 = single_fn_program(
    "test.lint",
    "bad-enum-ops",
    vec![],
    num_ty(),
    vec![bad_enum_assoc, forged_enum_nth, num_lit(0.0)],
  );
  let errs3 = verify_typed_program(&program3).expect_err("must reject bad &enum:assoc payload and forged &enum:nth");
  assert!(
    errs3
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`&enum:assoc` payload")),
    "expected &enum:assoc payload TypeMismatch, got: {errs3:?}"
  );
  assert!(
    errs3
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("&enum:nth")),
    "expected forged &enum:nth TypeMismatch, got: {errs3:?}"
  );
}

#[test]
fn verify_spread_intrinsics_reject_malformed_and_forged_calls() {
  let num_list_ty = Arc::new(CalcitTypeAnnotation::List(num_ty()));
  let num_list_lit = TypedExpr {
    ty: num_list_ty,
    kind: TypedExprKind::ListLiteral {
      elem_ty: num_ty(),
      elements: vec![num_lit(1.0), num_lit(2.0)],
    },
    location: None,
  };

  // Valid `(&apply-proc "|&+" ([] 1 2))` synthesizing `Number`.
  let valid_apply = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&apply-proc"),
      args: vec![str_lit("&+"), num_list_lit.clone()],
    },
    location: None,
  };
  let ok_program = single_fn_program("test.lint", "ok-apply-proc", vec![], num_ty(), vec![valid_apply]);
  assert!(verify_typed_program(&ok_program).is_ok(), "expected valid &apply-proc to pass lint");

  // Arity < 2, non-String target, non-List/Tuple tail, Dynamic return leakage, and forged `&+` -> `String` return.
  let too_few_args = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&apply-proc"),
      args: vec![str_lit("&+")],
    },
    location: None,
  };
  let bad_name_ty = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&method-spread"),
      args: vec![num_lit(1.0), num_list_lit.clone()],
    },
    location: None,
  };
  let bad_tail_ty = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&method-spread"),
      args: vec![str_lit("count"), num_lit(1.0)],
    },
    location: None,
  };
  let dyn_leak = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Dynamic),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&method-spread"),
      args: vec![str_lit("count"), num_list_lit.clone()],
    },
    location: None,
  };
  let forged_proc_ret = TypedExpr {
    ty: str_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&apply-proc"),
      args: vec![str_lit("&+"), num_list_lit],
    },
    location: None,
  };
  let tup_num_str = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
    kind: TypedExprKind::TupleLiteral {
      elements: vec![num_lit(7.0), str_lit("ok")],
    },
    location: None,
  };
  let spread_tup_args = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tup_num_str.ty.clone(), num_ty()]))),
    kind: TypedExprKind::TupleLiteral {
      elements: vec![tup_num_str, num_lit(1.0)],
    },
    location: None,
  };
  let forged_tuple_nth = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&apply-proc"),
      args: vec![str_lit("&list:nth"), spread_tup_args],
    },
    location: None,
  };

  let bad_program = single_fn_program(
    "test.lint",
    "bad-spread-intrinsics",
    vec![],
    num_ty(),
    vec![
      too_few_args,
      bad_name_ty,
      bad_tail_ty,
      dyn_leak,
      forged_proc_ret,
      forged_tuple_nth,
      num_lit(0.0),
    ],
  );
  let errs = verify_typed_program(&bad_program).expect_err("must reject malformed/forged spread intrinsics");
  assert!(
    errs.iter().any(|e| e.kind == CoreLintErrorKind::ArityMismatch),
    "expected ArityMismatch, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("target name must synthesize `String`")),
    "expected target name TypeMismatch, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("spread tail must be `List<T>` or `Tuple`")),
    "expected spread tail TypeMismatch, got: {errs:?}"
  );
  assert!(
    errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
    "expected DynamicLeakage, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("synthesizes `:number`, expected `:string`")),
    "expected forged &apply-proc return TypeMismatch, got: {errs:?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("synthesizes `:string`, expected `:number`")),
    "expected forged tuple &list:nth return TypeMismatch, got: {errs:?}"
  );
}

#[test]
fn strips_defmacro_and_deftype_and_verifies_unions_aliases_slots_never_impls_and_fn_keys() {
  let snapshot_text = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'demo.lib/Op
  :files $ {}
    'demo.lib $ %{} 'FileEntry
      :defs $ {}
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Op
            :ping Number
            :pong
          :examples $ []
          :schema nil
        'remote-double $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn remote-double (x) (&+ x x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.lib
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'm-inc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro m-inc (x)
            quasiquote $ &+ (~ x) 1
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Pair (:generics T) $ Tuple T T
          :examples $ []
          :schema nil
        'MapAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype MapAlias (:generics K V) $ Map K V
          :examples $ []
          :schema nil
        'Payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Payload Number Op
          :examples $ []
          :schema nil
        'Summable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Summable
            .sum-extra $ Fn Self (& Number) (-> Number)
          :examples $ []
          :schema nil
        'Box:Summable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box Summable
            .sum-extra $ fn (self & xs)
              foldl xs (:base self) &+
          :examples $ []
          :schema nil
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:base Number) (:impls Summable)
          :examples $ []
          :schema nil
        'accept-payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-payload (p)
            match p
              (Number n) n
              (Op _op) 0
          :examples $ []
          :schema $ quote $ Fn Payload (-> Number)
        'handle-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle-slot (op)
            match op
              (:ping n) n
              (:pong) 0
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Number)
        'poly-id-t $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-id-t (t) t
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
        'poly-id-v $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-id-v (v) v
          :examples $ []
          :schema $ quote $ Fn V (-> V) (:generics V)
        'tuple-double $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn tuple-double (p)
            map p remote-double
          :examples $ []
          :schema $ quote $ Fn (Pair Number) (-> (Pair Number))
        'dissoc-fn-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dissoc-fn-key (m k) (&map:dissoc m k)
          :examples $ []
          :schema $ quote $ Fn (MapAlias Fn Number) Fn (-> (MapAlias Fn Number))
        'empty-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-collections (opt flag)
            let
                r $ ref ([])
                xs $ option:unwrap-or opt ([])
                ys $ if flag xs ([])
                ms $ if flag ({} (:a 1)) ({})
                ss $ if flag (#{} 1) (#{})
              reset! r ([])
              &+ (count ys) (&+ (count ms) (count ss))
          :examples $ []
          :schema $ quote $ Fn (Option (List Number)) Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b $ Box :base (m-inc 4)
                s1 $ .sum-extra b 1 2 3
                s2 $ accept-payload 10
                s3 $ accept-payload (Op :ping 7)
                s4 $ handle-slot (Op :ping 9)
                s5 $ (if true poly-id-t poly-id-v) 5
                tp $ tuple-double ([] 3 4)
                _m $ dissoc-fn-key ({}) remote-double
                s6 $ empty-collections (Option :none) true
              &+ s1 (&+ s2 (&+ s3 (&+ s4 (&+ s5 (&+ (&list:nth tp 0) s6)))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            demo.lib :refer $ Op remote-double
"#;

  let lowered = {
    let _guard = program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let all_project_ns: HashSet<String> = HashSet::from(["demo.lib".to_owned(), "demo.main".to_owned()]);
    preprocess::set_project_namespaces(&all_project_ns);
    let extracted = program::extract_program_data(&snap).expect("extract program data");
    *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for (ns, def) in [
      ("demo.lib", "Op"),
      ("demo.lib", "remote-double"),
      ("demo.main", "m-inc"),
      ("demo.main", "Pair"),
      ("demo.main", "MapAlias"),
      ("demo.main", "Payload"),
      ("demo.main", "Summable"),
      ("demo.main", "Box"),
      ("demo.main", "Box:Summable"),
      ("demo.main", "accept-payload"),
      ("demo.main", "handle-slot"),
      ("demo.main", "poly-id-t"),
      ("demo.main", "poly-id-v"),
      ("demo.main", "tuple-double"),
      ("demo.main", "dissoc-fn-key"),
      ("demo.main", "empty-collections"),
      ("demo.main", "main!"),
    ] {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    // Lower ONLY `demo.main` as a subset namespace so `demo.lib/*` and `calcit.core/println`
    // must come exclusively from `TypedProgram.external_schemas`.
    let subset_ns: HashSet<String> = HashSet::from(["demo.main".to_owned()]);
    let lowered = lower_compiled_program(&compiled, Some(&subset_ns)).expect("lower subset to Typed Core IR");
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
      *data = Default::default();
    }
    crate::calcit::clear_type_slots();
    lowered
  };

  let main_mod = lowered.modules.get("demo.main").expect("demo.main module");
  assert!(
    !main_mod.defs.contains_key("m-inc"),
    "defmacro must be stripped from lowered TypedModule"
  );
  assert!(
    !main_mod.defs.contains_key("Pair") && !main_mod.defs.contains_key("MapAlias"),
    "deftype aliases must be stripped from lowered TypedModule"
  );
  assert!(
    main_mod.defs.contains_key("Payload"),
    "defunion remains lowered cleanly without Opaque or :union-def mismatch"
  );

  for builtin_io in ["println", "eprintln", "echo"] {
    assert!(
      lowered.external_schemas.contains_key(&(Arc::from(CORE_NS), Arc::from(builtin_io))),
      "expected `(calcit.core, {builtin_io})` in TypedProgram.external_schemas"
    );
  }

  let audit = crate::typed_ir::audit_static_core_ir(&lowered);
  assert!(
    audit.opaque_expressions.is_empty(),
    "expected zero Opaque expressions after stripping defmacro/deftype, got: {:?}",
    audit.opaque_expressions
  );
  assert!(
    audit.dynamic_expressions.is_empty(),
    "expected zero Dynamic expressions, got: {:?}",
    audit.dynamic_expressions
  );

  verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("expected subset TypedProgram to pass CoreLint cleanly, got errors: {errs:#?}");
  });
  crate::typed_ir::validate_reachable_typed_js_target(&lowered, &[("demo.main", "main!")])
    .expect("validate_reachable_typed_js_target should accept verified static program");
}

#[test]
fn validate_reachable_typed_js_target_enforces_core_lint_while_allowing_js_ffi() {
  let ok_snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :modules $ []
  :files $ {}
    'demo.ffi $ %{} 'FileEntry
      :defs $ {}
        'node-arch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn node-arch () |arm64
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => process.arch")
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (node-arch)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;
  let ok_program = compile_and_lower_snapshot(ok_snapshot, "demo.ffi", &["node-arch", "main!"]);
  crate::typed_ir::validate_reachable_typed_js_target(&ok_program, &[("demo.ffi", "main!")])
    .expect("authorized :js-ffi JsHostBoundary must pass JS target validation");

  // Forged static-typed program: zero `Dynamic` and zero `Opaque`, so `audit_typed_js_target_ir`
  // is clean, yet CoreLint detects `TypeMismatch` and `ArityMismatch` and blocks `calcit js`.
  let callee_fn = TypedFn {
    params: vec![
      TypedParam {
        sym: Arc::from("a"),
        idx: 1,
        ty: num_ty(),
      },
      TypedParam {
        sym: Arc::from("b"),
        idx: 2,
        ty: num_ty(),
      },
    ],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![num_lit(0.0)],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let forged_bad_arg = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from("demo.bad"),
      callee_def: Arc::from("add2"),
      args: vec![num_lit(1.0), str_lit("forged")],
    },
    location: None,
  };
  let forged_bad_arity = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from("demo.bad"),
      callee_def: Arc::from("add2"),
      args: vec![num_lit(1.0)],
    },
    location: None,
  };
  let main_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![forged_bad_arg, forged_bad_arity],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let mut bad_defs = BTreeMap::new();
  bad_defs.insert(
    Arc::from("add2"),
    TypedDef {
      ns: Arc::from("demo.bad"),
      name: Arc::from("add2"),
      schema: callee_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(callee_fn),
    },
  );
  bad_defs.insert(
    Arc::from("main!"),
    TypedDef {
      ns: Arc::from("demo.bad"),
      name: Arc::from("main!"),
      schema: main_fn.to_fn_type(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(main_fn),
    },
  );
  let mut bad_modules = BTreeMap::new();
  bad_modules.insert(
    Arc::from("demo.bad"),
    TypedModule {
      namespace: Arc::from("demo.bad"),
      defs: bad_defs,
    },
  );
  let bad_program = TypedProgram {
    modules: bad_modules,
    ..Default::default()
  };
  let static_audit = crate::typed_ir::audit_typed_js_target_ir(&bad_program);
  assert!(
    static_audit.is_clean_static_core(),
    "precondition: forged program must pass static-core Dynamic/Opaque audit alone"
  );
  let errs = crate::typed_ir::validate_reachable_typed_js_target(&bad_program, &[("demo.bad", "main!")])
    .expect_err("validate_reachable_typed_js_target must enforce CoreLint and reject forged program");
  assert!(
    errs.iter().any(|e| e.contains("[type-mismatch]")) && errs.iter().any(|e| e.contains("[arity-mismatch]")),
    "expected CoreLint [type-mismatch] and [arity-mismatch] in JS target validation errors, got: {errs:#?}"
  );
}

fn generic_fn_ty(var: &str, bounds: Vec<Arc<CalcitTrait>>) -> CalcitTypeAnnotation {
  let tv = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(var)));
  let where_bounds = if bounds.is_empty() {
    vec![]
  } else {
    vec![CalcitGenericBound {
      name: Arc::from(var),
      traits: Arc::new(bounds),
    }]
  };
  CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from(var)]),
    where_bounds: Arc::new(where_bounds),
    arg_types: vec![tv],
    return_type: num_ty(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }))
}

#[test]
fn field_projection_resolves_declaration_and_caller_types_independently() {
  let program = TypedProgram::default();
  let mut env = CoreLintEnv::build(&program);
  for ns in ["decl", "caller"] {
    let mut item = make_point_struct_def().as_ref().clone();
    let path = format!("{ns}/Item");
    item.definition_ref = Some(Arc::from(path.as_str()));
    item.name = EdnTag::new("Item");
    env.structs.insert(path, Arc::new(item));
  }
  let type_ref = |name: &str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name), Arc::new(vec![])));
  let mut wrapper = make_point_struct_def().as_ref().clone();
  wrapper.definition_ref = Some(Arc::from("decl/Box"));
  wrapper.name = EdnTag::new("Box");
  wrapper.generics = Arc::new(vec![Arc::from("T")]);
  wrapper.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))), type_ref("Item")]);
  let receiver_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(wrapper), Arc::new(vec![type_ref("Item")])));
  let receiver = TypedExpr {
    ty: receiver_ty.clone(),
    kind: TypedExprKind::Local {
      sym: Arc::from("receiver"),
      idx: 1,
    },
    location: None,
  };
  let scope = LocalScope::from([((Arc::from("receiver"), 1), receiver_ty)]);
  let ctx = test_ctx(&env, "caller", "caller/project", false, false);
  for (index, field, annotation) in [(0, "x", "Item"), (1, "y", "decl/Item")] {
    let projection = TypedExpr {
      ty: type_ref(annotation),
      kind: TypedExprKind::StructFieldGet {
        target: Box::new(receiver.clone()),
        field: EdnTag::new(field),
        field_index: Some(index),
      },
      location: None,
    };
    let mut report = CoreLintReport::default();
    let mut errors = Vec::new();
    assert!(verify_expr(&ctx, &projection, &scope, &mut report, &mut errors).is_some());
    assert!(errors.is_empty(), "{errors:?}");
  }
}

#[test]
fn generic_fn_alpha_equivalence_respects_where_bounds() {
  let program = TypedProgram::default();
  let env = CoreLintEnv::build(&program);
  let eq_trait = CORE_STDLIB_INDEX
    .traits
    .get(&format!("{CORE_NS}/Eq"))
    .cloned()
    .expect("core Eq trait");
  let wide_tuple = |last| {
    let mut slots = vec![num_ty(); 7_000];
    slots.push(Arc::new(last));
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots)))
  };
  assert_ne!(
    CoreLintEnv::syntactic_type_digest_128(&wide_tuple(CalcitTypeAnnotation::trait_bound(eq_trait.clone())), "test.lint"),
    CoreLintEnv::syntactic_type_digest_128(&wide_tuple(CalcitTypeAnnotation::DynTrait(eq_trait.clone())), "test.lint"),
  );

  let constrained = generic_fn_ty("T", vec![eq_trait.clone()]);
  let unconstrained = generic_fn_ty("V", vec![]);
  let same_bound = generic_fn_ty("V", vec![eq_trait]);
  assert!(
    !env.is_subtype(&constrained, &unconstrained, "test.lint"),
    "`Fn T (:where (T Eq))` must not coerce to an unconstrained `Fn V`"
  );
  assert!(env.is_subtype(&unconstrained, &constrained, "test.lint"));
  assert!(env.is_subtype(&constrained, &same_bound, "test.lint"));

  let ctx = test_ctx(&env, "test.lint", "test.lint/make-callback", false, false);
  let mut make = constrained.resolve_to_fn().unwrap().as_ref().clone();
  let mut inner = make.clone();
  inner.generics = Arc::new(vec![]);
  inner.where_bounds = Arc::new(vec![]);
  make.arg_types.clear();
  make.return_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inner)));
  let mut errors = Vec::new();
  let returned = check_fn_signature_call(&ctx, &make, None, false, &[], &DYNAMIC_TYPE, "make-callback", &mut errors)
    .expect("bounded polymorphic callback");
  assert!(errors.is_empty(), "{errors:?}");
  assert!(!env.is_subtype(&returned, &unconstrained, "test.lint"));
  assert!(env.is_subtype(&returned, &same_bound, "test.lint"));
}

#[test]
fn union_narrowing_requires_unique_member_and_matching_guard_operands() {
  let lists_union = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::List(num_ty())),
    Arc::new(CalcitTypeAnnotation::List(str_ty())),
  ])));
  let mixed_union = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::List(num_ty())),
    str_ty(),
  ])));
  let mut program = TypedProgram::default();
  program
    .external_schemas
    .insert((Arc::from("#union-members"), Arc::from("test.lint/Lists")), lists_union);
  program
    .external_schemas
    .insert((Arc::from("#union-members"), Arc::from("test.lint/Mixed")), mixed_union);
  let env = CoreLintEnv::build(&program);
  let is_list = |t: &CalcitTypeAnnotation| matches!(t, CalcitTypeAnnotation::List(_));
  let lists_ref = CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Lists"), Arc::new(vec![]));
  let mixed_ref = CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Mixed"), Arc::new(vec![]));
  assert!(
    find_union_member_by_kind(&env, &lists_ref, "test.lint", is_list).is_none(),
    "`list?` must not pick the first of two `List` members"
  );
  assert_eq!(
    find_union_member_by_kind(&env, &mixed_ref, "test.lint", is_list).as_deref(),
    Some(&CalcitTypeAnnotation::List(num_ty()))
  );

  // A forged `&struct:matches?` guard that tests a different local must not narrow `v`.
  let ctx = test_ctx(&env, "test.lint", "test.lint/forged-guard", false, false);
  let local = |sym: &str, idx: u16| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Mixed"), Arc::new(vec![]))),
    kind: TypedExprKind::Local { sym: Arc::from(sym), idx },
    location: None,
  };
  let forged = TypedExpr {
    ty: bool_ty(),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: bool_ty(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::StructQuestion,
          args: vec![local("v", 1)],
        },
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: bool_ty(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeStructMatches,
          args: vec![
            local("w", 2),
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::StructDef(make_point_struct_def())),
              kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(make_point_struct_def())),
              location: None,
            },
          ],
        },
        location: None,
      }),
      else_branch: Box::new(bool_lit(false)),
    },
    location: None,
  };
  let mut scope: LocalScope = HashMap::new();
  scope.insert((Arc::from("v"), 1), local("v", 1).ty);
  scope.insert((Arc::from("w"), 2), local("w", 2).ty);
  let (then_scope, _) = narrow_scopes_for_if(&ctx, &forged, &scope);
  assert!(
    !then_scope.contains_key(&(Arc::from("#narrowed:v"), 1)),
    "guard on `w` must not narrow `v`"
  );
}

#[test]
fn open_dynamic_callee_synthesizes_dynamic_instead_of_trusting_annotation() {
  let program = TypedProgram::default();
  let env = CoreLintEnv::build(&program);
  let ctx = test_ctx(&env, "test.lint", "test.lint/decode", true, true);
  let call = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        kind: TypedExprKind::Local {
          sym: Arc::from("f"),
          idx: 1,
        },
        location: None,
      }),
      args: vec![num_lit(1.0)],
    },
    location: None,
  };
  let mut scope: LocalScope = HashMap::new();
  scope.insert((Arc::from("f"), 1), Arc::new(CalcitTypeAnnotation::Dynamic));
  let mut report = CoreLintReport::default();
  let mut errors = Vec::new();
  let synth = verify_expr(&ctx, &call, &scope, &mut report, &mut errors);
  assert_eq!(synth.as_deref(), Some(&CalcitTypeAnnotation::Dynamic));
}

#[test]
fn coderabbit_pr3289_soundness_regressions() {
  // 1. Recursive union subtyping rolls back assumptions on return so a failed outer check
  //    cannot poison sibling union alternatives.
  let u_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/U"), Arc::new(vec![])));
  let v_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/V"), Arc::new(vec![])));
  let a_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/A"), Arc::new(vec![])));
  let b_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/B"), Arc::new(vec![])));
  let w_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/W"), Arc::new(vec![])));
  let mut program = TypedProgram::default();
  program.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.lint/U")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::List(a_ref.clone())),
      Arc::new(CalcitTypeAnnotation::Tag),
    ]))),
  );
  program.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.lint/V")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::List(b_ref.clone())),
      str_ty(),
    ]))),
  );
  program.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.lint/A")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(
      u_ref.clone(),
    ))]))),
  );
  program.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.lint/B")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(
      v_ref.clone(),
    ))]))),
  );
  program.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.lint/W")),
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![v_ref.clone(), b_ref]))),
  );
  let env = CoreLintEnv::build(&program);
  assert!(
    !env.is_subtype(&u_ref, &v_ref, "test.lint"),
    "U = List<A> | Tag must not be a subtype of V = List<B> | String"
  );
  assert!(
    !env.is_subtype(&a_ref, &w_ref, "test.lint"),
    "failed U <: V check must not leave A <: B active for sibling union alternative B"
  );

  // 2. Finite-arity function must be rejected for an unbounded variadic callback signature.
  let fixed_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![num_ty()],
    return_type: num_ty(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }));
  let variadic_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![num_ty()],
    return_type: num_ty(),
    fn_kind: SchemaKind::Fn,
    rest_type: Some(num_ty()),
    features: Arc::new(HashSet::new()),
  }));
  assert!(
    !env.is_subtype(&fixed_fn, &variadic_fn, "test.lint"),
    "finite-arity Fn(Number) -> Number must not satisfy variadic Fn(Number, & Number) -> Number"
  );

  // 3. `nil?` / `&nil?` must not narrow `JsNullish<String>`, `list?` on `TypeVar` must not infer `List<Never>`,
  //    and `&struct?` must preserve a known nominal struct `Point`.
  let ctx = test_ctx(&env, "test.lint", "test.lint/narrowing", true, false);
  let mut scope: LocalScope = HashMap::new();
  let js_nullish_str = Arc::new(CalcitTypeAnnotation::Nullable(str_ty()));
  let tvar_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let point_ty = Arc::new(CalcitTypeAnnotation::struct_type(make_point_struct_def()));
  scope.insert((Arc::from("s"), 1), js_nullish_str.clone());
  scope.insert((Arc::from("t"), 2), tvar_t.clone());
  scope.insert((Arc::from("p"), 3), point_ty.clone());

  let nil_check = TypedExpr {
    ty: bool_ty(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NilQuestion,
      args: vec![TypedExpr {
        ty: js_nullish_str.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("s"),
          idx: 1,
        },
        location: None,
      }],
    },
    location: None,
  };
  let (_, else_scope) = narrow_scopes_for_if(&ctx, &nil_check, &scope);
  assert_eq!(
    else_scope.get(&(Arc::from("s"), 1)),
    Some(&js_nullish_str),
    "`&nil?` must not narrow `JsNullish<String>` to `String`"
  );

  let list_check = TypedExpr {
    ty: bool_ty(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::ListQuestion,
      args: vec![TypedExpr {
        ty: tvar_t.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("t"),
          idx: 2,
        },
        location: None,
      }],
    },
    location: None,
  };
  let (then_scope, _) = narrow_scopes_for_if(&ctx, &list_check, &scope);
  let expected_skolem_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
    "#list_elem_t_2",
  )))));
  assert_eq!(
    then_scope.get(&(Arc::from("t"), 2)),
    Some(&expected_skolem_list),
    "`&list?` on `TypeVar` must narrow to an existential `List<#list_elem_...>`, never `List<Never>`"
  );
  assert!(
    !env.is_subtype(&expected_skolem_list, &Arc::new(CalcitTypeAnnotation::List(num_ty())), "test.lint"),
    "`&list?` existential element skolem must not be assignable to `List<Number>`"
  );

  let struct_check = TypedExpr {
    ty: bool_ty(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::StructQuestion,
      args: vec![TypedExpr {
        ty: point_ty.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("p"),
          idx: 3,
        },
        location: None,
      }],
    },
    location: None,
  };
  let (then_scope, _) = narrow_scopes_for_if(&ctx, &struct_check, &scope);
  assert_eq!(
    then_scope.get(&(Arc::from("p"), 3)),
    Some(&point_ty),
    "`&struct?` must preserve known nominal `Point` type"
  );

  // 4. `:cases` function whose body returns `String` while advertising `Fn(Number) -> Number` must be rejected.
  let lying_case = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![num_ty()],
    return_type: num_ty(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  });
  let lying_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Arc::new(vec![lying_case]),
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
  let lying_def = TypedDef {
    ns: Arc::from("test.lint"),
    name: Arc::from("lying-case"),
    schema: lying_schema,
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("x"),
        idx: 1,
        ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      }],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      body: vec![TypedExpr {
        ty: str_ty(),
        kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("oops"))),
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  };
  let mut bad_prog = TypedProgram::default();
  let mut m = TypedModule {
    namespace: Arc::from("test.lint"),
    defs: BTreeMap::new(),
  };
  m.defs.insert(Arc::from("lying-case"), lying_def);
  bad_prog.modules.insert(Arc::from("test.lint"), m);
  let (_, errs) = lint_typed_program_for_js(&bad_prog);
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains(":cases")),
    "expected `:cases` body mismatch error, got: {errs:?}"
  );

  // 5. Bare generic value parameter `keep<T>(T, Number) -> Number` binds `T` to a whole polymorphic `Fn`.
  let keep_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![tvar_t, num_ty()],
    return_type: num_ty(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let poly_id = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("A")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let mut keep_errs = Vec::new();
  let keep_ret = check_fn_signature_call(
    &ctx,
    &keep_sig,
    None,
    false,
    &[poly_id, num_ty()],
    &num_ty(),
    "direct call `keep`",
    &mut keep_errs,
  );
  assert!(keep_errs.is_empty(), "bare `T` should bind to polymorphic fn, got: {keep_errs:?}");
  assert_eq!(keep_ret, Some(num_ty()));

  // 6. Round-2 CodeRabbit regressions (#3290):
  // 6a. `BranchJoin(a/Point, String)` vs `BranchJoin(b/Point, String)` must NOT collide via display strings.
  let make_owned_point = |owner: &str| {
    let mut base = (*make_point_struct_def()).clone();
    base.definition_ref = Some(Arc::from(owner));
    Arc::new(base)
  };
  let make_branch_join = |s_def: Arc<CalcitStructDef>| {
    let u = crate::calcit::CalcitUnionDef::new(
      EdnTag::new("BranchJoin"),
      vec![Calcit::StructDef(s_def), Calcit::Tag(EdnTag::new("string"))],
    );
    Arc::new(CalcitTypeAnnotation::Union(Arc::new(u)))
  };
  let join_a = make_branch_join(make_owned_point("a/Point"));
  let join_b = make_branch_join(make_owned_point("b/Point"));
  assert!(
    !env.is_subtype(&join_a, &join_b, "test.lint"),
    "BranchJoin(a/Point, String) must not be a subtype of BranchJoin(b/Point, String)"
  );
  assert!(
    env.join_types(&join_a, &join_b, "test.lint").is_none(),
    "join_types must keep a/Point and b/Point distinct"
  );

  // 6b. `&list:foldl-shortcut` must reject each incompatible reducer param independently AND unproven shortcut payload types.
  let mut dummy_report = CoreLintReport::default();
  for (p0, p1, expected_substr) in [(str_ty(), num_ty(), "parameter #0"), (num_ty(), str_ty(), "parameter #1")] {
    let bad_reducer_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![p0, p1],
      return_type: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let bad_fold_expr = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldlShortcut,
        args: vec![
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
            kind: TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![],
            },
            location: None,
          },
          num_lit(0.0),
          num_lit(99.0),
          TypedExpr {
            ty: bad_reducer_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("bad_cb"),
              idx: 77,
            },
            location: None,
          },
        ],
      },
      location: None,
    };
    let mut bad_fold_scope = LocalScope::new();
    bad_fold_scope.insert((Arc::from("bad_cb"), 77), bad_reducer_ty);
    let mut bad_fold_errs = Vec::new();
    let _ = verify_expr(&ctx, &bad_fold_expr, &bad_fold_scope, &mut dummy_report, &mut bad_fold_errs);
    assert!(
      bad_fold_errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains(expected_substr)),
      "expected {expected_substr} TypeMismatch, got: {bad_fold_errs:?}"
    );
  }

  let str_payload_reducer = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty(), num_ty()],
      return_type: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
    kind: TypedExprKind::Lambda(TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("acc"),
          idx: 1,
          ty: num_ty(),
        },
        TypedParam {
          sym: Arc::from("x"),
          idx: 2,
          ty: num_ty(),
        },
      ],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
      body: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeEnum,
          args: vec![
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Bool),
              kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
              location: None,
            },
            str_lit("stop"),
          ],
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
    location: None,
  };
  let wrong_payload_fold = TypedExpr {
    ty: num_ty(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldlShortcut,
      args: vec![
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
          kind: TypedExprKind::ListLiteral {
            elem_ty: num_ty(),
            elements: vec![],
          },
          location: None,
        },
        num_lit(0.0),
        num_lit(99.0),
        str_payload_reducer,
      ],
    },
    location: None,
  };
  let mut wrong_pay_errs = Vec::new();
  let _ = verify_expr(
    &ctx,
    &wrong_payload_fold,
    &LocalScope::new(),
    &mut dummy_report,
    &mut wrong_pay_errs,
  );
  assert!(
    wrong_pay_errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
    "expected DynamicLeakage when shortcut reducer returns `:: true |stop` for Number acc, got: {wrong_pay_errs:?}"
  );

  // 6c. Rigid enclosing type parameter `A` must NOT be generalized when callee also names its generic `A`.
  let make_fn_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("A")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty()],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })))],
    return_type: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let captured_cb_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("B")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let mut rigid_errs = Vec::new();
  let dyn_hint = Arc::new(CalcitTypeAnnotation::Dynamic);
  let rigid_ret = check_fn_signature_call(
    &ctx,
    &make_fn_sig,
    None,
    false,
    &[captured_cb_ty],
    &dyn_hint,
    "direct call `make`",
    &mut rigid_errs,
  )
  .expect("make call should synthesize return fn");
  assert!(rigid_errs.is_empty(), "unexpected errors in `make`: {rigid_errs:?}");
  let CalcitTypeAnnotation::Fn(ret_fn_sig) = rigid_ret.as_ref() else {
    panic!("expected Fn return, got {rigid_ret:?}");
  };
  assert!(
    ret_fn_sig.generics.is_empty(),
    "rigid enclosing `A` must NOT be quantified on returned Fn, got: {:?}",
    ret_fn_sig.generics
  );

  // 7. Round-3 CodeRabbit regressions (#3290):
  // 7a. Self-referential `deftype` alias `test.lint/Chain = List<test.lint/Chain>` inside `BranchJoin` must terminate.
  let empty_prog = TypedProgram::default();
  let mut rec_env = CoreLintEnv::build(&empty_prog);
  let chain_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Chain"), Arc::new(vec![])));
  rec_env.type_aliases.insert(
    "test.lint/Chain".to_owned(),
    (vec![], Arc::new(CalcitTypeAnnotation::List(chain_ref))),
  );
  let chain_join = Arc::new(CalcitTypeAnnotation::Union(Arc::new(crate::calcit::CalcitUnionDef::new(
    EdnTag::new("BranchJoin"),
    vec![Calcit::Symbol {
      sym: Arc::from("test.lint/Chain"),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("test.lint"),
        at_def: Arc::from("Chain"),
      }),
      location: None,
    }],
  ))));
  let chain_key = rec_env.structural_type_identity_key(&chain_join, "test.lint");
  assert!(
    chain_key.contains("rec<alias:test.lint/Chain<>>"),
    "expected recursive alias cycle base case in key, got: {chain_key}"
  );
  assert!(rec_env.is_subtype(&chain_join, &chain_join, "test.lint"));

  // Wide tuple members exhaust structural key generation. A recursive list
  // edge must still terminate and leave the distinct tuple members to check.
  let mut wide_types = Vec::new();
  for (prefix, member) in [("A", num_ty()), ("B", str_ty())] {
    let name = format!("test.lint/{prefix}");
    let list_name = format!("{name}List");
    let tuple_name = format!("{name}Tuple");
    let type_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name.as_str()), Arc::new(vec![])));
    let type_symbol = |sym: &str| Calcit::Symbol {
      sym: Arc::from(sym),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("test.lint"),
        at_def: Arc::from(prefix),
      }),
      location: None,
    };
    let union = crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), vec![type_symbol(&list_name), type_symbol(&tuple_name)]);
    rec_env
      .type_aliases
      .insert(name, (vec![], Arc::new(CalcitTypeAnnotation::Union(Arc::new(union)))));
    rec_env
      .type_aliases
      .insert(list_name, (vec![], Arc::new(CalcitTypeAnnotation::List(type_ref.clone()))));
    rec_env.type_aliases.insert(
      tuple_name,
      (vec![], Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![member; 7_000])))),
    );
    wide_types.push(type_ref);
  }
  assert!(!rec_env.is_subtype(&wide_types[0], &wide_types[1], "test.lint"));

  // 7c. `&impl::new` with a `Number` head must be rejected by CoreLint.
  let bad_impl_new = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::ImplDef)),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeImplNew,
      args: vec![num_lit(42.0)],
    },
    location: None,
  };
  let mut bad_impl_errs = Vec::new();
  let _ = verify_expr(&ctx, &bad_impl_new, &LocalScope::new(), &mut dummy_report, &mut bad_impl_errs);
  assert!(
    bad_impl_errs.iter().any(|e| e.kind == CoreLintErrorKind::TypeMismatch),
    "expected TypeMismatch for `&impl::new 42`, got: {bad_impl_errs:?}"
  );

  // 7d. `keep<T>(T) -> Fn() -> T` with a generic return hint `Fn<A>() -> A` must NOT generalize rigid `A`.
  let keep_ret_fn_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let poly_ret_hint = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("A")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let mut keep_hint_errs = Vec::new();
  let keep_hint_ret = check_fn_signature_call(
    &ctx,
    &keep_ret_fn_sig,
    None,
    false,
    &[Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")))],
    &poly_ret_hint,
    "direct call `keep-fn`",
    &mut keep_hint_errs,
  )
  .expect("keep-fn should synthesize return");
  let CalcitTypeAnnotation::Fn(keep_ret_inner) = keep_hint_ret.as_ref() else {
    panic!("expected Fn return");
  };
  assert!(
    keep_ret_inner.generics.is_empty(),
    "argument-fixed rigid `A` must stay monomorphic despite `Fn<A>() -> A` hint, got: {:?}",
    keep_ret_inner.generics
  );

  // 8. Round-4 CodeRabbit regressions (#3290):
  // 8a. Growing non-regular recursive alias `Grow<T> = List<Grow<List<T>>>` must terminate without colliding.
  let grow_inner = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.lint/Grow"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(
      Arc::from("T"),
    ))))]),
  ));
  rec_env.type_aliases.insert(
    "test.lint/Grow".to_owned(),
    (vec![Arc::from("T")], Arc::new(CalcitTypeAnnotation::List(grow_inner))),
  );
  let grow_num = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Grow"), Arc::new(vec![num_ty()])));
  let grow_str = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.lint/Grow"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let k_grow_num = rec_env.structural_type_identity_key(&grow_num, "test.lint");
  let k_grow_str = rec_env.structural_type_identity_key(&grow_str, "test.lint");
  assert_ne!(k_grow_num, k_grow_str, "truncated growing recursive alias keys must never collide");

  // 8a-exp. Exponentially growing recursive alias `ExpGrow<T> = List<ExpGrow<Tuple<T, T>>>` must hit byte budget in O(budget).
  let exp_grow_inner = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.lint/ExpGrow"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    ])))]),
  ));
  rec_env.type_aliases.insert(
    "test.lint/ExpGrow".to_owned(),
    (vec![Arc::from("T")], Arc::new(CalcitTypeAnnotation::List(exp_grow_inner))),
  );
  let exp_grow_num = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.lint/ExpGrow"),
    Arc::new(vec![num_ty()]),
  ));
  let exp_start = std::time::Instant::now();
  let k_exp = rec_env.structural_type_identity_key(&exp_grow_num, "test.lint");
  assert!(
    exp_start.elapsed() < std::time::Duration::from_millis(500),
    "ExpGrow<Number> took {:?}",
    exp_start.elapsed()
  );
  assert!(k_exp.contains("budget_limit#"), "expected budget_limit sentinel, got: {k_exp}");

  // 8b. 3-callback `chain<A,B,C,D>(Fn(A)->B, Fn(B)->C, Fn(C)->D) -> D` with `Number` return hint converges.
  let mk_fn1 = |p: &str, r: &str| {
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(p)))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(r))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })))
  };
  let chain3_sig = CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("A"), Arc::from("B"), Arc::from("C"), Arc::from("D")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![mk_fn1("A", "B"), mk_fn1("B", "C"), mk_fn1("C", "D")],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("D"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  };
  let poly_id_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let mut chain3_errs = Vec::new();
  let chain3_ret = check_fn_signature_call(
    &ctx,
    &chain3_sig,
    None,
    false,
    &[poly_id_ty.clone(), poly_id_ty.clone(), poly_id_ty],
    &num_ty(),
    "direct call `chain3`",
    &mut chain3_errs,
  );
  assert!(
    chain3_errs.is_empty(),
    "expected 3-callback chain to converge, got: {chain3_errs:?}"
  );
  assert_eq!(chain3_ret, Some(num_ty()));

  // 8c. `foldl-shortcut` with `init: nil`, `default: 0`, and polymorphic `Fn<T>(Nullable<T>, Number) -> AnonymousEnum` returning `:: false x`.
  let nullable_t = Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
    "T",
  )))));
  let poly_nullable_reducer_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![nullable_t.clone(), num_ty()],
    return_type: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let poly_nullable_reducer = TypedExpr {
    ty: poly_nullable_reducer_ty,
    kind: TypedExprKind::Lambda(TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("acc"),
          idx: 1,
          ty: nullable_t,
        },
        TypedParam {
          sym: Arc::from("x"),
          idx: 2,
          ty: num_ty(),
        },
      ],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
      body: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeEnum,
          args: vec![
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Bool),
              kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
              location: None,
            },
            TypedExpr {
              ty: num_ty(),
              kind: TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 2,
              },
              location: None,
            },
          ],
        },
        location: None,
      }],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
    location: None,
  };
  let nil_init_fold = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Nullable(num_ty())),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldlShortcut,
      args: vec![
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
          kind: TypedExprKind::ListLiteral {
            elem_ty: num_ty(),
            elements: vec![],
          },
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Nil),
          kind: TypedExprKind::Literal(TypedLiteral::Nil),
          location: None,
        },
        num_lit(0.0),
        poly_nullable_reducer,
      ],
    },
    location: None,
  };
  let mut nil_fold_errs = Vec::new();
  let _ = verify_expr(&ctx, &nil_init_fold, &LocalScope::new(), &mut dummy_report, &mut nil_fold_errs);
  assert!(
    nil_fold_errs.is_empty(),
    "expected `foldl-shortcut` with `nil` init and `:: false x` continuation to infer `T = Number`, got: {nil_fold_errs:?}"
  );

  // 8d. `foldl-shortcut` with nominal `&fold-step<A, R>` preserves distinct A (`Number`) and R (`String`)
  // and rejects wrong `:continue` / `:stop` branch payloads with TypeMismatch.
  let fold_step_ok_ty = CalcitTypeAnnotation::core_fold_step_type(num_ty(), str_ty());
  let fold_step_bad_cont_ty = CalcitTypeAnnotation::core_fold_step_type(str_ty(), str_ty());
  let fold_step_bad_stop_ty = CalcitTypeAnnotation::core_fold_step_type(num_ty(), num_ty());
  for (step_ty, expect_ok, expected_substr) in [
    (fold_step_ok_ty, true, ""),
    (fold_step_bad_cont_ty, false, ":continue"),
    (fold_step_bad_stop_ty, false, ":stop"),
  ] {
    let cb_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty(), num_ty()],
      return_type: step_ty,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let expr = TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldlShortcut,
        args: vec![
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
            kind: TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![],
            },
            location: None,
          },
          num_lit(0.0),
          str_lit("default"),
          TypedExpr {
            ty: cb_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("step_cb"),
              idx: 88,
            },
            location: None,
          },
        ],
      },
      location: None,
    };
    let mut sc = LocalScope::new();
    sc.insert((Arc::from("step_cb"), 88), cb_ty);
    let mut errs = Vec::new();
    let inferred = verify_expr(&ctx, &expr, &sc, &mut dummy_report, &mut errs);
    if expect_ok {
      assert!(errs.is_empty(), "expected valid &fold-step<Number, String>, got: {errs:?}");
      assert_eq!(inferred, Some(str_ty()), "expected foldl-shortcut to return R=String");
    } else {
      assert!(
        errs
          .iter()
          .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains(expected_substr)),
        "expected TypeMismatch mentioning {expected_substr}, got: {errs:?}"
      );
    }
  }
}

#[test]
fn decode_boundary_rejects_non_dynamic_match_mismatch_bad_spread_and_explicit_dyn_fn_while_allowing_fn_guard() {
  let prog = TypedProgram::default();
  let env = CoreLintEnv::build(&prog);
  let ctx = test_ctx(&env, "demo", "demo/decode", true, true);
  let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);

  // 1. `(if (fn? f) (f 42) nil)` on `f: Dynamic` inside `allow_decode_dyn` passes.
  let scope_dyn = LocalScope::from([((Arc::from("f"), 0), dyn_ty.clone())]);
  let guarded_expr = TypedExpr {
    ty: dyn_ty.clone(),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::FnQuestion,
          args: vec![TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("f"),
              idx: 0,
            },
            location: None,
          }],
        },
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::CallDynamic {
          callee: Box::new(TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("f"),
              idx: 0,
            },
            location: None,
          }),
          args: vec![TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Number),
            kind: TypedExprKind::Literal(TypedLiteral::Number(42.0)),
            location: None,
          }],
        },
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Nil),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      }),
    },
    location: None,
  };
  let mut report = CoreLintReport::default();
  let mut errs1 = Vec::new();
  let res1 = verify_expr(&ctx, &guarded_expr, &scope_dyn, &mut report, &mut errs1);
  assert!(errs1.is_empty(), "fn?-guarded Dynamic callee should pass: {errs1:?}");
  assert_eq!(res1, Some(dyn_ty.clone()));

  // 2. Explicit `f: DynFn` inside `allow_decode_dyn` (even after `fn?` guard) must still be rejected by `CallDynamic`.
  let scope_dyn_fn = LocalScope::from([((Arc::from("f"), 0), Arc::new(CalcitTypeAnnotation::DynFn))]);
  let mut errs2 = Vec::new();
  let _ = verify_expr(&ctx, &guarded_expr, &scope_dyn_fn, &mut report, &mut errs2);
  assert!(
    errs2.iter().any(|e| e.message.contains("closed `Fn` type")),
    "explicit DynFn callee must still be rejected: {errs2:?}"
  );

  // 3. `verify_call_spread_direct_call` on `f: Dynamic` with non-list spread tail `Number` must fail.
  let mut errs3 = Vec::new();
  let res3 = verify_call_spread_direct_call(
    &ctx,
    &[dyn_ty.clone(), Arc::new(CalcitTypeAnnotation::Number)],
    &dyn_ty,
    "direct call `calcit.core/&call-spread`",
    &mut errs3,
  );
  assert!(res3.is_none());
  assert!(
    errs3.iter().any(|e| e.message.contains("spread tail")),
    "non-list spread tail must be rejected: {errs3:?}"
  );

  // 3b. Diverging `Never` spread tail (`apply f (raise ...)`) on open callee must propagate `Never`.
  let mut errs_never = Vec::new();
  let res_never = verify_call_spread_direct_call(
    &ctx,
    &[dyn_ty.clone(), Arc::new(CalcitTypeAnnotation::Never)],
    &dyn_ty,
    "direct call `calcit.core/&call-spread`",
    &mut errs_never,
  );
  assert!(errs_never.is_empty(), "diverging spread tail should pass: {errs_never:?}");
  assert_eq!(res_never, Some(Arc::new(CalcitTypeAnnotation::Never)));

  // 3c. Shadowed `let ((f explicit_dyn_fn))` inside `(if (fn? f) ...)` must clear `#narrowed_open_fn:f`.
  let shadowed_expr = TypedExpr {
    ty: dyn_ty.clone(),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::FnQuestion,
          args: vec![TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("f"),
              idx: 0,
            },
            location: None,
          }],
        },
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: dyn_ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("f"),
            idx: 0,
            ty: Arc::new(CalcitTypeAnnotation::DynFn),
          },
          init: Box::new(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::DynFn),
            kind: TypedExprKind::Local {
              sym: Arc::from("explicit_fn"),
              idx: 1,
            },
            location: None,
          }),
          body: vec![TypedExpr {
            ty: dyn_ty.clone(),
            kind: TypedExprKind::CallDynamic {
              callee: Box::new(TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::DynFn),
                kind: TypedExprKind::Local {
                  sym: Arc::from("f"),
                  idx: 0,
                },
                location: None,
              }),
              args: vec![],
            },
            location: None,
          }],
        },
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Nil),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      }),
    },
    location: None,
  };
  let scope_shadow = LocalScope::from([
    ((Arc::from("f"), 0), dyn_ty.clone()),
    ((Arc::from("explicit_fn"), 1), Arc::new(CalcitTypeAnnotation::DynFn)),
  ]);
  let mut errs_shadow = Vec::new();
  let _ = verify_expr(&ctx, &shadowed_expr, &scope_shadow, &mut report, &mut errs_shadow);
  assert!(
    errs_shadow.iter().any(|e| e.message.contains("closed `Fn` type")),
    "shadowed explicit DynFn binding must not inherit #narrowed_open_fn: {errs_shadow:?}"
  );

  // 3d. Alias of `JsObject` (`deftype Host JsObject`) on JS target decode boundary must be accepted by `CallDynamic`.
  let mut env_js = CoreLintEnv::build(&prog);
  env_js
    .type_aliases
    .insert("demo/Host".to_owned(), (vec![], Arc::new(CalcitTypeAnnotation::JsObject)));
  let ctx_js = test_ctx(&env_js, "demo", "demo/decode-host", true, true);
  let host_alias_ty = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Host"), Arc::new(vec![])));
  let scope_host = LocalScope::from([((Arc::from("h"), 0), host_alias_ty.clone())]);
  let call_host_expr = TypedExpr {
    ty: dyn_ty.clone(),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr {
        ty: host_alias_ty,
        kind: TypedExprKind::Local {
          sym: Arc::from("h"),
          idx: 0,
        },
        location: None,
      }),
      args: vec![],
    },
    location: None,
  };
  let mut errs_host = Vec::new();
  let res_host = verify_expr(&ctx_js, &call_host_expr, &scope_host, &mut report, &mut errs_host);
  assert!(
    errs_host.is_empty(),
    "JsObject alias callee should pass in js_target_mode: {errs_host:?}"
  );
  assert_eq!(res_host, Some(dyn_ty.clone()));

  let never_ty = Arc::new(CalcitTypeAnnotation::Never);
  let diverging_host_call = TypedExpr {
    ty: never_ty.clone(),
    kind: TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Host"), Arc::new(vec![]))),
        kind: TypedExprKind::Local {
          sym: Arc::from("h"),
          idx: 0,
        },
        location: None,
      }),
      args: vec![TypedExpr {
        ty: never_ty.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("never_arg"),
          idx: 1,
        },
        location: None,
      }],
    },
    location: None,
  };
  let mut scope_host_div = scope_host.clone();
  scope_host_div.insert((Arc::from("never_arg"), 1), never_ty.clone());
  let mut errs_host_div = Vec::new();
  let res_host_div = verify_expr(&ctx_js, &diverging_host_call, &scope_host_div, &mut report, &mut errs_host_div);
  assert!(errs_host_div.is_empty(), "diverging open host call should pass: {errs_host_div:?}");
  assert_eq!(res_host_div, Some(never_ty));

  // 3e. Compound Option enum guard on `Option<Number>` must preserve `Option<Number>` (not erase to `Option<Dynamic>`).
  let opt_num_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
  ));
  let scope_opt = LocalScope::from([((Arc::from("v"), 0), opt_num_ty.clone())]);
  let compound_opt_cond = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Bool),
    kind: TypedExprKind::If {
      cond: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::EnumQuestion,
          args: vec![TypedExpr {
            ty: opt_num_ty.clone(),
            kind: TypedExprKind::Local {
              sym: Arc::from("v"),
              idx: 0,
            },
            location: None,
          }],
        },
        location: None,
      }),
      then_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeEquals,
          args: vec![
            TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::CallProc {
                proc: CalcitProc::NativeEnumDefinition,
                args: vec![TypedExpr {
                  ty: opt_num_ty.clone(),
                  kind: TypedExprKind::Local {
                    sym: Arc::from("v"),
                    idx: 0,
                  },
                  location: None,
                }],
              },
              location: None,
            },
            TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::EnumConstruct {
                enum_def: None,
                variant: EdnTag::new("some"),
                variant_index: Some(0),
                payloads: vec![TypedExpr {
                  ty: dyn_ty.clone(),
                  kind: TypedExprKind::GlobalRef {
                    ns: Arc::from("calcit.core"),
                    def: Arc::from("Option"),
                    def_id: None,
                  },
                  location: None,
                }],
              },
              location: None,
            },
          ],
        },
        location: None,
      }),
      else_branch: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
        location: None,
      }),
    },
    location: None,
  };
  let (then_opt_scope, _) = narrow_scopes_for_if(&ctx, &compound_opt_cond, &scope_opt);
  assert_eq!(
    then_opt_scope.get(&(Arc::from("v"), 0)),
    Some(&opt_num_ty),
    "Option<Number> must not be overwritten with Option<Dynamic>"
  );

  // 3f. `enum?` on a generic TypeVar narrows inside `allow_decode_dyn`, but stays strict outside it.
  let tv_ty = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V")));
  let scope_tv = LocalScope::from([((Arc::from("v"), 0), tv_ty.clone())]);
  let enum_q_cond = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Bool),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::EnumQuestion,
      args: vec![TypedExpr {
        ty: tv_ty.clone(),
        kind: TypedExprKind::Local {
          sym: Arc::from("v"),
          idx: 0,
        },
        location: None,
      }],
    },
    location: None,
  };
  let (then_tv_decode, _) = narrow_scopes_for_if(&ctx, &enum_q_cond, &scope_tv);
  assert_eq!(
    then_tv_decode.get(&(Arc::from("v"), 0)),
    Some(&Arc::new(CalcitTypeAnnotation::enum_type(
      crate::calcit::internal_anonymous_enum_def()
    ))),
    "enum? on TypeVar must narrow to anonymous enum inside allow_decode_dyn"
  );
  let ctx_strict = LintCtx {
    allow_decode_dyn: false,
    ..ctx
  };
  let (then_tv_strict, _) = narrow_scopes_for_if(&ctx_strict, &enum_q_cond, &scope_tv);
  assert_eq!(
    then_tv_strict.get(&(Arc::from("v"), 0)),
    Some(&tv_ty),
    "enum? on TypeVar must not narrow outside allow_decode_dyn"
  );

  // 4. `match` on open enum with concrete mismatch (`Number` vs `String`) inside `allow_decode_dyn` must fail.
  let scope_enum = LocalScope::from([(
    (Arc::from("e"), 0),
    Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
  )]);
  let bad_match_expr = TypedExpr {
    ty: dyn_ty,
    kind: TypedExprKind::Match {
      scrutinee: Box::new(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::enum_type(crate::calcit::internal_anonymous_enum_def())),
        kind: TypedExprKind::Local {
          sym: Arc::from("e"),
          idx: 0,
        },
        location: None,
      }),
      enum_def: None,
      arms: vec![
        TypedMatchArm {
          pattern: TypedMatchPattern::Variant {
            tag: EdnTag::new("a"),
            variant_index: None,
            bindings: vec![],
          },
          body: TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Number),
            kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
            location: None,
          },
        },
        TypedMatchArm {
          pattern: TypedMatchPattern::Wildcard,
          body: TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("oops"))),
            location: None,
          },
        },
      ],
    },
    location: None,
  };
  let mut errs4 = Vec::new();
  let _ = verify_expr(&ctx, &bad_match_expr, &scope_enum, &mut report, &mut errs4);
  assert!(
    errs4.iter().any(|e| e.message.contains("incompatible `match` arm types")),
    "non-Dynamic match arm mismatch must be rejected: {errs4:?}"
  );
}

#[test]
fn registered_owner_type_wins_over_program_code_data_qualification() {
  let snapshot = r#"{} (:package |shadow-opt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'Option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Option (:v Number)
          :examples $ []
          :schema $ quote StructDef
        'Holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:opt demo.main/Option)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                h $ Holder :opt (demo.main/Option :v 7)
                o $ :opt h
              :v o
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.main", &["Option", "Holder", "main!"]);
  // Re-wrap Holder's `:opt` field with unqualified `TypeRef("Option")` directly inside the lowered TypedProgram,
  // while `PROGRAM_CODE_DATA` still contains `calcit.core/Option`. CoreLint must prefer registered `demo.main/Option`.
  let ctx = CoreLintEnv::build(&lowered);
  let resolved = ctx.qualify_type_refs_in_ns(
    &Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(Vec::new()))),
    "demo.main",
  );
  assert_eq!(
    resolved,
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo.main/Option"), Arc::new(Vec::new()))),
    "registered local `demo.main/Option` must win over `calcit.core/Option`"
  );
  let report = verify_typed_program(&lowered).expect("verify shadowed Option field projection");
  assert!(report.definitions_checked >= 3);
}

#[test]
fn core_lint_distinguishes_direct_inherited_and_absent_locations() {
  let empty_fn_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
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
    features: Default::default(),
  })));
  let make_single_fn_program = |name: &str, body_expr: TypedExpr| -> TypedProgram {
    TypedProgram {
      modules: BTreeMap::from([(
        Arc::from("demo.loc"),
        TypedModule {
          namespace: Arc::from("demo.loc"),
          defs: BTreeMap::from([(
            Arc::from(name),
            TypedDef {
              ns: Arc::from("demo.loc"),
              name: Arc::from(name),
              effects: TypedEffects::default(),
              schema: empty_fn_schema.clone(),
              kind: TypedDefKind::Function(TypedFn {
                params: vec![],
                rest_param: None,
                return_ty: Arc::new(CalcitTypeAnnotation::Number),
                is_async: false,
                export_kind: TypedExportKind::Normal,
                body: vec![body_expr],
              }),
            },
          )]),
        },
      )]),
      external_schemas: BTreeMap::new(),
    }
  };

  // 1. Direct error on a located expression renders `@coord` (`location_inherited == false`).
  let direct_prog = make_single_fn_program(
    "direct",
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      location: Some(Arc::new(crate::calcit::NodeLocation::new(
        Arc::from("demo.loc"),
        Arc::from("direct"),
        Arc::from(vec![2, 1]),
      ))),
    },
  );
  let direct_errs = verify_typed_program(&direct_prog).expect_err("direct dynamic error expected");
  let direct_dyn = direct_errs
    .iter()
    .find(|e| e.kind == CoreLintErrorKind::DynamicLeakage)
    .expect("direct dynamic error");
  assert!(!direct_dyn.location_inherited);
  assert!(direct_dyn.to_string().contains("demo.loc/direct @2.1 [dynamic-leakage]"));

  // 2. Error on an unlocated child inside a located parent renders `(near @coord)` (`location_inherited == true`).
  let inherited_prog = make_single_fn_program(
    "inherited",
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Do(vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      }]),
      location: Some(Arc::new(crate::calcit::NodeLocation::new(
        Arc::from("demo.loc"),
        Arc::from("inherited"),
        Arc::from(vec![4, 0]),
      ))),
    },
  );
  let inherited_errs = verify_typed_program(&inherited_prog).expect_err("inherited dynamic error expected");
  let inherited_dyn = inherited_errs
    .iter()
    .find(|e| e.kind == CoreLintErrorKind::DynamicLeakage)
    .expect("inherited dynamic error");
  assert!(inherited_dyn.location_inherited);
  assert!(
    inherited_dyn
      .to_string()
      .contains("demo.loc/inherited (near @4.0) [dynamic-leakage]"),
    "expected `(near @4.0)` in inherited diagnostic, got: {inherited_dyn}"
  );
  assert!(!inherited_dyn.to_string().contains("~@"));

  // 3. Error with no location anywhere has `location == None` and `location_inherited == false`.
  let unlocated_prog = make_single_fn_program(
    "unlocated",
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      location: None,
    },
  );
  let unlocated_errs = verify_typed_program(&unlocated_prog).expect_err("unlocated dynamic error expected");
  for err in &unlocated_errs {
    assert!(err.location.is_none());
    assert!(!err.location_inherited, "unlocated error must never set location_inherited");
  }
}

#[test]
fn normalize_core_lint_owner_preserves_operator_names_while_stripping_lambda_suffixes() {
  assert_eq!(normalize_core_lint_owner("demo.ops/<="), "demo.ops/<=");
  assert_eq!(normalize_core_lint_owner("demo.ops/<"), "demo.ops/<");
  assert_eq!(normalize_core_lint_owner("demo.ops/<=/<lambda>"), "demo.ops/<=");
  assert_eq!(normalize_core_lint_owner("demo.app/f/<lambda>/<lambda>"), "demo.app/f");
}

#[test]
fn aliased_defenum_preserves_canonical_definition_ref_in_match() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.geo/main!) (:mode :native) (:reload-fn 'demo.geo/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.geo
    %{} 'FileEntry
      :defs $ {}
        'Ga3Base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Ga3Base $ defenum Ga3
            :s Number
            :v Number Number
          :examples $ []
          :schema $ quote EnumDef
        'Ga3 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Ga3 Ga3Base
          :examples $ []
          :schema $ quote EnumDef
        'extract $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn extract (x)
            match x
              (:s n) n
              (:v a b) (+ a b)
          :examples $ []
          :schema $ quote $ Fn Ga3 (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            extract $ Ga3 :s 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.geo
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.geo", &["Ga3Base", "Ga3", "extract", "main!"]);
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("aliased defenum match must pass Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 4);
}

#[test]
fn union_match_returning_smaller_union_of_two_structs_passes_core_lint() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ui/render-content) (:mode :native) (:reload-fn 'demo.ui/render-content) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ui
    %{} 'FileEntry
      :defs $ {}
        'Elem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Elem
            :text String
          :examples $ []
          :schema $ quote StructDef
        'Comp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Comp
            :label String
          :examples $ []
          :schema $ quote StructDef
        'Content $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Content String Elem Comp
          :examples $ []
          :schema $ quote UnionDef
        'ContentNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ContentNode Elem Comp
          :examples $ []
          :schema $ quote UnionDef
        'render-content $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn render-content (content)
            match content
              (String s) (Elem :text s)
              (Elem e) e
              (Comp c) c
          :examples $ []
          :schema $ quote $ Fn Content (-> ContentNode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ui
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.ui", &["Elem", "Comp", "Content", "ContentNode", "render-content"]);
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("union match returning smaller union of structs must pass Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 3);
}

#[test]
fn match_with_option_none_arm_coerced_to_union_updates_match_annotation() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.style/style-map) (:mode :native) (:reload-fn 'demo.style/style-map) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.style
    %{} 'FileEntry
      :defs $ {}
        'InlineStyleValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion InlineStyleValue String (Option String)
          :examples $ []
          :schema $ quote UnionDef
        'Opts $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Opts
            :width $ Option String
          :examples $ []
          :schema $ quote StructDef
        'style-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn style-map (options)
            assert-type
              {}
                :width $ match options
                  (:some o) (:width o)
                  (:none) (Option :none)
              Map Tag InlineStyleValue
          :examples $ []
          :schema $ quote $ Fn (Option Opts) (-> (Map Tag InlineStyleValue))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.style
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.style", &["InlineStyleValue", "Opts", "style-map"]);
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("match with Option :none coerced into union must pass Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 2);
}

#[test]
fn heterogeneous_list_literal_with_generic_type_var_lowers_to_tuple_not_list() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.gen/make-pair) (:mode :native) (:reload-fn 'demo.gen/make-pair) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.gen
    %{} 'FileEntry
      :defs $ {}
        'make-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-pair (control)
            [] 1 control
          :examples $ []
          :schema $ quote $ Fn Control (-> (Tuple Number Control)) (:generics Control)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.gen
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.gen", &["make-pair"]);
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("heterogeneous list literal [1, control] must lower to Tuple and pass Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 1);
}

#[test]
fn polymorphic_concat_with_two_struct_tuples_recovers_via_return_hint() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cat/combine) (:mode :native) (:reload-fn 'demo.cat/combine) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cat
    %{} 'FileEntry
      :defs $ {}
        'Elem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Elem
            :text String
          :examples $ []
          :schema $ quote StructDef
        'Comp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Comp
            :label String
          :examples $ []
          :schema $ quote StructDef
        'combine $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn combine ()
            count $ concat
              [] $ [] 0 $ Comp :label |a
              [] $ [] 1 $ Elem :text |b
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cat
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.cat", &["Elem", "Comp", "combine"]);
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("concat with two struct-tuple lists must recover via return hint in Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 3);
}

#[test]
fn deftype_parameterized_enum_and_struct_alias_equivalence_in_preprocess_and_core_lint() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.alias/run) (:mode :native) (:reload-fn 'demo.alias/run) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.alias
    %{} 'FileEntry
      :defs $ {}
        'NumResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumResult (Result Number String)
          :examples $ []
          :schema $ quote TypeAlias
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (T)
            :value T
          :examples $ []
          :schema $ quote StructDef
        'NumBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumBox (Box Number)
          :examples $ []
          :schema $ quote TypeAlias
        'accept-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn NumResult (-> Number)
        'return-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-num-result (ok?)
            if ok? (Result :ok 42) (Result :err |bad)
          :examples $ []
          :schema $ quote $ Fn Bool (-> NumResult)
        'accept-raw-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-raw-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn (Result Number String) (-> Number)
        'return-raw-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-raw-result (r)
            , r
          :examples $ []
          :schema $ quote $ Fn NumResult (-> (Result Number String))
        'accept-num-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-box (b)
            accept-raw-box b
          :examples $ []
          :schema $ quote $ Fn NumBox (-> Number)
        'return-num-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-num-box (n)
            Box :value n
          :examples $ []
          :schema $ quote $ Fn Number (-> NumBox)
        'accept-raw-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-raw-box (b)
            :value b
          :examples $ []
          :schema $ quote $ Fn (Box Number) (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run ()
            let
                raw-res $ if true (Result :ok 10) (Result :err |err)
                aliased-res $ return-num-result true
                a $ accept-num-result raw-res
                b $ accept-raw-result aliased-res
                c $ accept-raw-result (return-raw-result aliased-res)
                d $ accept-num-box (Box :value 5)
                e $ accept-raw-box (return-num-box 7)
              &+ a (&+ b (&+ c (&+ d e)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.alias
"#;
  let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.alias".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  let extracted = program::extract_program_data(&snap).expect("extract program data");
  *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in [
    "Box",
    "accept-num-result",
    "return-num-result",
    "accept-raw-result",
    "return-raw-result",
    "accept-num-box",
    "return-num-box",
    "accept-raw-box",
    "run",
  ] {
    preprocess::ensure_ns_def_compiled("demo.alias", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess demo.alias/{def} failed: {e}"));
  }
  let user_warnings: Vec<_> = warnings
    .borrow()
    .iter()
    .filter(|w| w.location().ns.as_ref() == "demo.alias")
    .cloned()
    .collect();
  assert!(
    user_warnings.is_empty(),
    "deftype alias equivalence must not produce preprocess warnings, got: {user_warnings:#?}"
  );
  let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
  let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
  {
    let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
    *data = Default::default();
  }
  let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
    panic!("deftype alias equivalence must pass Core Lint, got errors: {errs:#?}");
  });
  assert!(report.definitions_checked >= 8);
}

#[test]
fn deftype_parameterized_enum_alias_rejects_mismatched_type_args_in_preprocess() {
  let _guard = program::lock_program_test_state();
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.alias_bad/bad-call) (:mode :native) (:reload-fn 'demo.alias_bad/bad-call) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.alias_bad
    %{} 'FileEntry
      :defs $ {}
        'NumResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumResult (Result Number String)
          :examples $ []
          :schema $ quote TypeAlias
        'accept-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn NumResult (-> Number)
        'bad-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-call (r)
            accept-num-result r
          :examples $ []
          :schema $ quote $ Fn (Result String Number) (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.alias_bad
"#;
  let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
  let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
  let core = crate::load_core_snapshot().expect("load core snapshot");
  for (core_ns, file) in core.files {
    snap.files.entry(core_ns).or_insert(file);
  }
  let project_ns: HashSet<String> = HashSet::from(["demo.alias_bad".to_owned()]);
  preprocess::set_project_namespaces(&project_ns);
  let extracted = program::extract_program_data(&snap).expect("extract program data");
  *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
  let core_warnings = RefCell::new(vec![]);
  preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &core_warnings,
    &CallStackList::default(),
  )
  .expect("bootstrap core impls");
  let warnings = RefCell::new(vec![]);
  for def in ["accept-num-result", "bad-call"] {
    preprocess::ensure_ns_def_compiled("demo.alias_bad", def, &warnings, &CallStackList::default())
      .unwrap_or_else(|e| panic!("preprocess demo.alias_bad/{def} failed: {e}"));
  }
  let has_mismatch = warnings.borrow().iter().any(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH"));
  assert!(
    has_mismatch,
    "Result<String, Number> passed to NumResult (Result<Number, String>) must emit E_FN_ARG_TYPE_MISMATCH, got: {:#?}",
    warnings.borrow()
  );
}

#[test]
fn anonymous_enum_multi_arity_dyn_arms_pass_core_lint() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anon/anon-multi) (:mode :native) (:reload-fn 'demo.anon/anon-multi) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anon
    %{} 'FileEntry
      :defs $ {}
        'anon-multi $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn anon-multi (flag)
            let
                x $ if flag (:: :a) (:: :b 1)
              match x
                (:dyn) 1
                (:dyn _a) 2
                (:dyn _a _b) 3
                _ 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anon
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.anon", &["anon-multi"]);
  let (js_report, js_errs) = lint_typed_program_for_js(&lowered);
  assert!(
    js_errs.is_empty(),
    "multi-arity AnonymousEnum :dyn arms with (:open :decode) must pass JS-target Core Lint, got errors: {js_errs:#?}"
  );
  assert!(js_report.definitions_checked >= 1);
  let (_, portable_errs) = lint_typed_program(&lowered);
  assert!(
    !portable_errs.iter().any(|e| e.kind == CoreLintErrorKind::InvalidMatch),
    "multi-arity AnonymousEnum :dyn arms must not report InvalidMatch in portable Core Lint, got: {portable_errs:#?}"
  );
}

#[test]
fn anonymous_enum_duplicate_same_arity_arm_rejected_by_core_lint() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anon_dup/anon-dup) (:mode :native) (:reload-fn 'demo.anon_dup/anon-dup) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anon_dup
    %{} 'FileEntry
      :defs $ {}
        'anon-dup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn anon-dup (flag)
            let
                x $ if flag (:: :a 1) (:: :b 2)
              match x
                (:dyn _a) 1
                (:dyn _b) 2
                _ 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anon_dup
"#;
  let lowered = compile_and_lower_snapshot(snapshot, "demo.anon_dup", &["anon-dup"]);
  let errs = verify_typed_program(&lowered).expect_err("duplicate same-arity :dyn arm must be rejected");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("duplicate `match` arm")),
    "expected duplicate match arm InvalidMatch error, got: {errs:#?}"
  );
}

#[test]
fn core_method_targets_resolve_aliases_from_import_map() {
  assert_eq!(
    CORE_STDLIB_INDEX
      .method_targets
      .get(&("&core-list-methods".to_owned(), "slice".to_owned())),
    Some(&(Arc::from("calcit.internal"), Arc::from("&slice-list")))
  );
  assert_eq!(
    CORE_STDLIB_INDEX
      .method_targets
      .get(&("&core-string-methods".to_owned(), "slice".to_owned())),
    Some(&(Arc::from("calcit.internal"), Arc::from("&slice-string")))
  );

  let ns_code = cirru_parser::parse("ns demo.core (:require (demo.helpers :as h) (demo.extra :refer (ext-fn)))")
    .expect("ns parses")
    .into_iter()
    .next()
    .expect("ns node");
  let imports = crate::program::extract_import_map(&ns_code, "demo.core").expect("import map");
  let method_code = cirru_parser::parse("&impl::new :&core-demo-methods (:: :aliased h/foo) (:: :referred ext-fn) (:: :local bar)")
    .expect("method table parses")
    .into_iter()
    .next()
    .expect("method node");
  let mut out = MethodTargetMap::new();
  collect_core_method_targets("&core-demo-methods", &method_code, &imports, &mut out);
  assert_eq!(
    out.get(&("&core-demo-methods".to_owned(), "aliased".to_owned())),
    Some(&(Arc::from("demo.helpers"), Arc::from("foo")))
  );
  assert_eq!(
    out.get(&("&core-demo-methods".to_owned(), "referred".to_owned())),
    Some(&(Arc::from("demo.extra"), Arc::from("ext-fn")))
  );
  assert_eq!(
    out.get(&("&core-demo-methods".to_owned(), "local".to_owned())),
    Some(&(Arc::from(CORE_NS), Arc::from("bar")))
  );
}

#[test]
fn recursive_union_subtype_of_nullable_recursive_union_terminates() {
  let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rec_union/pass-valid) (:mode :js) (:reload-fn 'demo.rec_union/pass-valid) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rec_union
    %{} 'FileEntry
      :defs $ {}
        'StateKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateKey Tag String Number
          :examples $ []
          :schema $ quote UnionDef
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateValue Bool Number String Tag (List (JsNullish StateValue)) (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote UnionDef
        'StateMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype StateMap (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote (Map StateKey (JsNullish StateValue))
        'SceneStateAtom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion SceneStateAtom Tag Number
          :examples $ []
          :schema $ quote UnionDef
        'SceneStateNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion SceneStateNode Tag Number Bool (List SceneStateAtom) (Map Tag SceneStateNode)
          :examples $ []
          :schema $ quote UnionDef
        'BadSceneNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadSceneNode Tag Number Buffer (Map Tag BadSceneNode)
          :examples $ []
          :schema $ quote UnionDef
        'accept-state-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-state-map (m) (.len m)
          :examples $ []
          :schema $ quote $ Fn StateMap (-> Number)
        'pass-valid $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pass-valid (m) (accept-state-map m)
          :examples $ []
          :schema $ quote $ Fn (Map Tag SceneStateNode) (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rec_union
"#;
  let lowered = compile_and_lower_snapshot(
    snapshot,
    "demo.rec_union",
    &[
      "StateKey",
      "StateValue",
      "StateMap",
      "SceneStateAtom",
      "SceneStateNode",
      "BadSceneNode",
      "accept-state-map",
      "pass-valid",
    ],
  );
  let (_report, js_errs) = lint_typed_program_for_js(&lowered);
  assert!(
    js_errs.is_empty(),
    "recursive union subtype of JsNullish<OtherRecursiveUnion> must pass JS Core Lint without stack overflow, got: {js_errs:#?}"
  );

  let env = CoreLintEnv::build(&lowered);
  let scene_node = CalcitTypeAnnotation::TypeRef(Arc::from("demo.rec_union/SceneStateNode"), Arc::new(vec![]));
  let bad_node = CalcitTypeAnnotation::TypeRef(Arc::from("demo.rec_union/BadSceneNode"), Arc::new(vec![]));
  let nullable_state_value = CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("demo.rec_union/StateValue"),
    Arc::new(vec![]),
  )));
  assert!(
    env.is_subtype(&scene_node, &nullable_state_value, "demo.rec_union"),
    "SceneStateNode should be a subtype of JsNullish<StateValue>"
  );
  assert!(
    !env.is_subtype(&bad_node, &nullable_state_value, "demo.rec_union"),
    "BadSceneNode (with Buffer member) must be rejected as a subtype of JsNullish<StateValue>"
  );
}

#[test]
fn unified_phase2_shared_type_helpers_stay_consistent() {
  use crate::calcit::type_annotation::{build_type_var_subst, insert_type_var_binding, lookup_type_var_binding, mentions_any_type_var};

  assert_eq!(CalcitTypeAnnotation::predicate_target_kind("list?"), Some("list"));
  assert_eq!(CalcitTypeAnnotation::predicate_target_kind("cirru-quote?"), Some("cirru-quote"));
  assert_eq!(CalcitTypeAnnotation::predicate_target_kind("unknown?"), None);
  assert_eq!(
    CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)).runtime_type_kind(),
    Some("list")
  );
  assert_eq!(
    CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])).runtime_type_kind(),
    Some("list")
  );
  assert_eq!(CalcitTypeAnnotation::String.runtime_type_kind(), Some("string"));
  assert_eq!(CalcitTypeAnnotation::Dynamic.runtime_type_kind(), None);

  let homo_tuple = CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Number),
    Arc::new(CalcitTypeAnnotation::Number),
  ]));
  let hetero_tuple = CalcitTypeAnnotation::Tuple(Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::Number),
    Arc::new(CalcitTypeAnnotation::String),
  ]));
  assert_eq!(homo_tuple.homogeneous_tuple_len(), Some(2));
  assert_eq!(hetero_tuple.homogeneous_tuple_len(), None);

  let mut subst = build_type_var_subst(&[Arc::from("'T")], &[Arc::new(CalcitTypeAnnotation::String)]);
  assert_eq!(
    lookup_type_var_binding(&subst, "T").map(Arc::as_ref),
    Some(&CalcitTypeAnnotation::String)
  );
  assert_eq!(
    lookup_type_var_binding(&subst, "'T").map(Arc::as_ref),
    Some(&CalcitTypeAnnotation::String)
  );
  insert_type_var_binding(&mut subst, &Arc::from("U"), Arc::new(CalcitTypeAnnotation::Bool));
  assert_eq!(
    lookup_type_var_binding(&subst, "'U").map(Arc::as_ref),
    Some(&CalcitTypeAnnotation::Bool)
  );
  let targets = HashSet::from(["T".to_owned()]);
  assert!(mentions_any_type_var(
    &CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("'T")))),
    &targets
  ));
  assert!(!mentions_any_type_var(
    &CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)),
    &targets
  ));

  let poly = CalcitFnTypeAnnotation::simple(
    vec![Arc::from("'T")],
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("'T")))],
    None,
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    HashSet::new(),
  );
  let (freshened, names) = poly.freshen_generics("#p_", true, false);
  assert_eq!(names, vec![Arc::from("#p_0_T")]);
  assert_eq!(freshened.arg_types[0].as_ref(), &CalcitTypeAnnotation::TypeVar(Arc::from("#p_0_T")));
  assert_eq!(freshened.return_type.as_ref(), &CalcitTypeAnnotation::TypeVar(Arc::from("#p_0_T")));

  let res_ty = CalcitTypeAnnotation::core_result_type(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String));
  assert!(
    matches!(res_ty.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == "calcit.core/Result" && args.len() == 2)
  );
  let io_sig = CalcitTypeAnnotation::core_io_print_schema()
    .resolve_to_fn()
    .expect("io print schema is Fn");
  assert!(io_sig.features.iter().any(|f| f.ref_str() == "io"));
  assert_eq!(io_sig.return_type.as_ref(), &CalcitTypeAnnotation::Unit);

  let ok_idx = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Number),
    TypedExprKind::Literal(TypedLiteral::Number(3.0)),
  );
  let neg_idx = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Number),
    TypedExprKind::Literal(TypedLiteral::Number(-1.0)),
  );
  let frac_idx = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Number),
    TypedExprKind::Literal(TypedLiteral::Number(1.5)),
  );
  assert_eq!(ok_idx.as_non_negative_int_literal(), Some(3));
  assert_eq!(neg_idx.as_non_negative_int_literal(), None);
  assert_eq!(frac_idx.as_non_negative_int_literal(), None);
}

#[test]
fn unified_phase3_shared_contract_and_generic_helpers_stay_consistent() {
  use crate::calcit::ProcArity;
  use crate::calcit::type_annotation::{
    build_type_var_subst, collect_bare_type_var_names, collect_raw_type_var_names, collect_template_type_var_names,
    unsolved_generic_names,
  };

  // 1. ProcArity::accepts and ProcArity::subsumes
  let fixed_two = ProcArity { min: 2, max: Some(2) };
  let opt_one_to_two = ProcArity { min: 1, max: Some(2) };
  let var_from_one = ProcArity { min: 1, max: None };
  assert!(!fixed_two.accepts(1));
  assert!(fixed_two.accepts(2));
  assert!(!fixed_two.accepts(3));
  assert!(opt_one_to_two.accepts(1));
  assert!(opt_one_to_two.accepts(2));
  assert!(var_from_one.accepts(5));
  assert!(opt_one_to_two.subsumes(&fixed_two));
  assert!(!fixed_two.subsumes(&opt_one_to_two));
  assert!(var_from_one.subsumes(&opt_one_to_two));
  assert!(!opt_one_to_two.subsumes(&var_from_one));

  // 2. CalcitProc::struct_update_arity_ok
  assert_eq!(CalcitProc::NativeStructAssoc.struct_update_arity_ok(3), Some(true));
  assert_eq!(CalcitProc::NativeStructAssoc.struct_update_arity_ok(5), Some(false));
  assert_eq!(CalcitProc::NativeStructAssocAt.struct_update_arity_ok(4), Some(true));
  assert_eq!(CalcitProc::NativeStructWith.struct_update_arity_ok(5), Some(true));
  assert_eq!(CalcitProc::NativeStructWith.struct_update_arity_ok(4), Some(false));
  assert_eq!(CalcitProc::NativeStructWithAt.struct_update_arity_ok(4), Some(true));
  assert_eq!(CalcitProc::NativeStructWithAt.struct_update_arity_ok(5), Some(false));
  assert_eq!(CalcitProc::NativeStructTryWith.struct_update_arity_ok(1), Some(false));
  assert_eq!(CalcitProc::NativeStructTryWith.struct_update_arity_ok(3), Some(true));
  assert_eq!(CalcitProc::NativeAdd.struct_update_arity_ok(2), None);

  // 3. Option/Result canonical payload extraction
  let opt_num = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  let res_num_str =
    CalcitTypeAnnotation::core_result_type(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String));
  assert!(CalcitTypeAnnotation::is_core_result_ref_name("calcit.core/Result"));
  assert!(CalcitTypeAnnotation::is_core_result_ref_name("'Result"));
  assert!(!CalcitTypeAnnotation::is_core_result_ref_name("demo/Result"));
  assert_eq!(opt_num.extract_option_inner().as_deref(), Some(&CalcitTypeAnnotation::Number));
  assert_eq!(
    res_num_str.core_result_payloads().map(|(ok, err)| (ok.as_ref(), err.as_ref())),
    Some((&CalcitTypeAnnotation::Number, &CalcitTypeAnnotation::String))
  );
  assert_eq!(
    res_num_str.extract_result_inners(),
    Some((Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)))
  );
  assert_eq!(CalcitTypeAnnotation::Number.core_result_payloads(), None);

  // 4. Collection fold item type and narrowable runtime tag helpers
  assert_eq!(
    CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)).collection_fold_item_type(),
    Some(Arc::new(CalcitTypeAnnotation::String))
  );
  assert_eq!(
    CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number)).collection_fold_item_type(),
    Some(Arc::new(CalcitTypeAnnotation::Number))
  );
  assert_eq!(
    CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::Bool)).collection_fold_item_type(),
    Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Bool),
    ]))))
  );
  assert_eq!(CalcitTypeAnnotation::Number.collection_fold_item_type(), None);
  assert!(CalcitTypeAnnotation::RUNTIME_TYPE_KIND_TAGS.contains(&"cirru-quote"));
  assert_eq!(
    CalcitTypeAnnotation::builtin_narrowable_primitive_from_tag("string"),
    Some(CalcitTypeAnnotation::String)
  );
  assert_eq!(CalcitTypeAnnotation::builtin_narrowable_primitive_from_tag("list"), None);

  // 5. Fn expected_arg_type and type-variable collection / unsolved_generic_names
  let var_fn = CalcitFnTypeAnnotation::simple(
    vec![Arc::from("'T"), Arc::from("U")],
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("'T")))],
    Some(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")))),
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    HashSet::new(),
  );
  assert_eq!(
    var_fn.expected_arg_type(0).map(Arc::as_ref),
    Some(&CalcitTypeAnnotation::TypeVar(Arc::from("'T")))
  );
  assert_eq!(
    var_fn.expected_arg_type(3).map(Arc::as_ref),
    Some(&CalcitTypeAnnotation::TypeVar(Arc::from("U")))
  );
  let fn_ty = CalcitTypeAnnotation::Fn(Arc::new(var_fn));
  let (mut bare, mut raw, mut tmpl) = (HashSet::new(), HashSet::new(), HashSet::new());
  collect_bare_type_var_names(&fn_ty, &mut bare);
  collect_raw_type_var_names(&fn_ty, &mut raw);
  collect_template_type_var_names(&fn_ty, &mut tmpl);
  assert!(bare.contains("T") && bare.contains("U") && !bare.contains("'T"));
  assert!(raw.contains("'T") && raw.contains("T") && raw.contains("U"));
  assert!(tmpl.contains("'T") && tmpl.contains("T") && tmpl.contains("U"));

  let subst = build_type_var_subst(&[Arc::from("T")], &[Arc::new(CalcitTypeAnnotation::Number)]);
  assert_eq!(
    unsolved_generic_names(&[Arc::from("'T"), Arc::from("U")], &subst),
    HashSet::from(["U".to_owned()])
  );

  // 6. StructDef/EnumDef matches_type_ref and payload_types_at_slot
  let mut sd = CalcitStructDef::from_fields(EdnTag::new("Point"), vec![EdnTag::new("x")]);
  sd = sd.with_definition_ref("demo.geo", "Point");
  assert!(sd.matches_type_ref("demo.geo/Point"));
  assert!(sd.matches_type_ref("'Point"));
  assert!(!sd.matches_type_ref("other.ns/Point"));

  let opt_enum = CORE_STDLIB_INDEX.enums.get("calcit.core/Option").expect("core Option enum");
  assert!(opt_enum.matches_type_ref("calcit.core/Option"));
  assert!(opt_enum.matches_type_ref("Option"));
  assert!(!opt_enum.matches_type_ref("demo/Option"));
  let opt_subst = build_type_var_subst(opt_enum.generics(), &[Arc::new(CalcitTypeAnnotation::String)]);
  assert_eq!(
    opt_enum.payload_types_at_slot(Some(0), &opt_subst),
    vec![Arc::new(CalcitTypeAnnotation::String)]
  );

  // 7. TypedFn::proc_forwarder_arity
  let forwarder = TypedFn {
    params: vec![
      TypedParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: Arc::new(CalcitTypeAnnotation::Number),
      },
      TypedParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: Arc::new(CalcitTypeAnnotation::Number),
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Number),
    body: vec![TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::CallProc {
        proc: CalcitProc::Range,
        args: vec![
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Number),
            TypedExprKind::Local {
              sym: Arc::from("a"),
              idx: 0,
            },
          ),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Number),
            TypedExprKind::Local {
              sym: Arc::from("b"),
              idx: 1,
            },
          ),
        ],
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  assert_eq!(forwarder.proc_forwarder_arity(), Some(ProcArity { min: 1, max: Some(2) }));

  // 8. Shared bind_generic_vars_with via CoreLintEnv (strict conflict rejection)
  let empty_prog = TypedProgram::default();
  let env = CoreLintEnv::build(&empty_prog);
  let mut bindings = HashMap::new();
  let t_var = CalcitTypeAnnotation::TypeVar(Arc::from("T"));
  assert!(super::generics::bind_generic_vars(
    &env,
    &t_var,
    &Arc::new(CalcitTypeAnnotation::Number),
    &[Arc::from("T")],
    &mut bindings,
    "demo",
  ));
  assert!(!super::generics::bind_generic_vars(
    &env,
    &t_var,
    &Arc::new(CalcitTypeAnnotation::String),
    &[Arc::from("T")],
    &mut bindings,
    "demo",
  ));
}

#[test]
fn shared_phase4_structural_join_fn_poly_fs_and_nominal_helpers_cover_cross_pass_contracts() {
  use crate::calcit::type_annotation::{
    TupleLiteralIndexError, def_ref_ns, instantiate_poly_fn_with, synthesize_fs_read_dir_type_from_prototypes,
  };
  use crate::calcit::{Calcit, CalcitGenericBound, CalcitList, CalcitProc, CalcitSymbolInfo};

  // 1. def_ref_ns, declaring_ns, applied_nominal_args, and CalcitStructDef::instantiated_field_type
  assert_eq!(def_ref_ns(Some("demo.geo/Point")), Some("demo.geo"));
  assert_eq!(def_ref_ns(Some("Point")), None);
  assert_eq!(def_ref_ns(Some("/Point")), None);
  assert_eq!(def_ref_ns(None), None);

  let mut box_def = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![EdnTag::new("val"), EdnTag::new("peer")]);
  box_def = box_def.with_definition_ref("demo.box", "Box");
  box_def.generics = Arc::new(vec![Arc::from("T")]);
  box_def.field_types = Arc::new(vec![
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Peer"), Arc::new(vec![]))),
  ]);
  assert_eq!(box_def.declaring_ns(), Some("demo.box"));
  let box_arc = Arc::new(box_def);
  let applied_box = CalcitTypeAnnotation::Struct(box_arc.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
  assert_eq!(applied_box.applied_nominal_args(), &[Arc::new(CalcitTypeAnnotation::Number)]);
  assert_eq!(CalcitTypeAnnotation::Number.applied_nominal_args(), &[]);
  let field0 = box_arc.instantiated_field_type(0, applied_box.applied_nominal_args(), |ty, _| ty.clone());
  assert_eq!(field0, Some(Arc::new(CalcitTypeAnnotation::Number)));
  let field1 = box_arc.instantiated_field_type(1, applied_box.applied_nominal_args(), |ty, ns| match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(n, a) => Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{n}")), a.clone())),
    _ => ty.clone(),
  });
  assert_eq!(
    field1,
    Some(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("demo.box/Peer"),
      Arc::new(vec![])
    )))
  );

  // 2. CalcitTrait source declaration unwrapping & name parsing
  let sym = |name: &str| Calcit::Symbol {
    sym: Arc::from(name),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from("demo"),
      at_def: Arc::from("T"),
    }),
    location: None,
  };
  let deftrait_form = Calcit::List(Arc::new(CalcitList::from(&[sym("deftrait"), sym(":Show")][..])));
  let wrapped_def = Calcit::List(Arc::new(CalcitList::from(
    &[
      sym("def"),
      sym("Show"),
      Calcit::List(Arc::new(CalcitList::from(&[sym("quote"), deftrait_form][..]))),
    ][..],
  )));
  let (is_deftrait, items) = CalcitTrait::unwrap_source_decl(&wrapped_def).expect("unwrap def/quote/deftrait");
  assert!(is_deftrait);
  assert_eq!(
    CalcitTrait::parse_source_name(items.get(1).unwrap(), true),
    Some(EdnTag::new("Show"))
  );
  assert_eq!(
    CalcitTrait::parse_source_name(items.get(1).unwrap(), false),
    Some(EdnTag::new(":Show"))
  );
  let trait_new_form = Calcit::List(Arc::new(CalcitList::from(
    &[Calcit::Proc(CalcitProc::NativeTraitNew), sym("Eq")][..],
  )));
  let (is_deftrait2, _) = CalcitTrait::unwrap_source_decl(&trait_new_form).expect("unwrap &trait::new");
  assert!(!is_deftrait2);
  assert_eq!(
    CalcitTrait::parse_source_member_name(&sym(".show"), true),
    Some(EdnTag::new("show"))
  );
  assert_eq!(
    CalcitTrait::parse_source_member_name(&sym(".show"), false),
    Some(EdnTag::new(".show"))
  );

  // 3. Tuple index validation, homogeneous tuple map/zip-with, and narrowable predicates
  assert_eq!(CalcitTypeAnnotation::validate_tuple_literal_index(0.0, 2), Ok(0));
  assert_eq!(CalcitTypeAnnotation::validate_tuple_literal_index(1.0, 2), Ok(1));
  assert_eq!(
    CalcitTypeAnnotation::validate_tuple_literal_index(2.0, 2),
    Err(TupleLiteralIndexError::OutOfBounds)
  );
  assert_eq!(
    CalcitTypeAnnotation::validate_tuple_literal_index(-1.0, 2),
    Err(TupleLiteralIndexError::NotNonNegativeInt)
  );
  assert_eq!(
    CalcitTypeAnnotation::validate_tuple_literal_index(0.5, 2),
    Err(TupleLiteralIndexError::NotNonNegativeInt)
  );
  assert_eq!(
    CalcitTypeAnnotation::validate_tuple_literal_index(f64::NAN, 2),
    Err(TupleLiteralIndexError::NotNonNegativeInt)
  );

  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  assert_eq!(
    CalcitTypeAnnotation::homogeneous_tuple_map_return("map", &[Some(2)], &str_ty, true),
    Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      str_ty.clone(),
      str_ty.clone()
    ]))))
  );
  assert_eq!(
    CalcitTypeAnnotation::homogeneous_tuple_map_return("zip-with", &[Some(2), Some(3)], &str_ty, true),
    None
  );
  assert_eq!(
    CalcitTypeAnnotation::homogeneous_tuple_map_return("zip-with", &[Some(2), Some(3)], &str_ty, false),
    Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      str_ty.clone(),
      str_ty.clone()
    ]))))
  );
  assert_eq!(CalcitTypeAnnotation::narrowable_type_predicate("list?", false), Some("list?"));
  assert_eq!(CalcitTypeAnnotation::narrowable_type_predicate("struct?", false), None);
  assert_eq!(CalcitTypeAnnotation::narrowable_type_predicate("struct?", true), Some("struct?"));
  assert_eq!(CalcitTypeAnnotation::narrowable_type_predicate("macro?", true), None);

  // 4. CalcitFnTypeAnnotation::skolemize_generics, generalize_returned_fn, specialize_for_impl_method_check
  let eq_trait = Arc::new(CalcitTrait::new_reference("calcit.core/Eq"));
  let mut poly_fn = CalcitFnTypeAnnotation::simple(
    vec![Arc::from("T")],
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
    None,
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    HashSet::new(),
  );
  poly_fn.where_bounds = Arc::new(vec![CalcitGenericBound {
    name: Arc::from("T"),
    traits: Arc::new(vec![eq_trait.clone()]),
  }]);
  let (skolemized, skolem_bounds) = poly_fn.skolemize_generics("#sk_", false);
  assert!(skolemized.generics.is_empty());
  assert!(skolemized.where_bounds.is_empty());
  assert_eq!(skolem_bounds.len(), 1);
  assert!(skolem_bounds.contains_key("#sk_0_T"));

  let inner_ret = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("#callee_gen_0_T")))],
    None,
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("#callee_gen_0_T"))),
    HashSet::new(),
  ))));
  let mut outer_sig =
    CalcitFnTypeAnnotation::simple(vec![Arc::from("#callee_gen_0_T")], vec![], None, inner_ret.clone(), HashSet::new());
  outer_sig.where_bounds = Arc::new(vec![CalcitGenericBound {
    name: Arc::from("#callee_gen_0_T"),
    traits: Arc::new(vec![eq_trait]),
  }]);
  let generalized = outer_sig.generalize_returned_fn(inner_ret, &HashMap::new(), &HashSet::from(["#callee_gen_0_T".to_owned()]));
  let CalcitTypeAnnotation::Fn(gen_fn) = generalized.as_ref() else {
    panic!("expected generalized Fn");
  };
  assert_eq!(gen_fn.generics.as_slice(), &[Arc::from("T")]);
  assert_eq!(gen_fn.where_bounds.len(), 1);
  assert_eq!(gen_fn.where_bounds[0].name.as_ref(), "T");

  let trait_method = CalcitFnTypeAnnotation::simple(
    vec![Arc::from("Self"), Arc::from("U")],
    vec![
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
    ],
    None,
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
    HashSet::new(),
  );
  let impl_method = Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    vec![
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
    ],
    None,
    Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U"))),
    HashSet::new(),
  ));
  let (synth_impl, exp_trait) = trait_method
    .specialize_for_impl_method_check(&impl_method)
    .expect("specialize_for_impl_method_check");
  let (CalcitTypeAnnotation::Fn(sf), CalcitTypeAnnotation::Fn(ef)) = (synth_impl, exp_trait) else {
    panic!("expected Fn pair");
  };
  assert_eq!(sf.generics.as_slice(), &[Arc::from("U")]);
  assert_eq!(ef.generics.as_slice(), &[Arc::from("U")]);
  assert_eq!(ef.arg_types[0].as_ref(), &CalcitTypeAnnotation::Number);

  // 5. synthesize_fs_read_dir_type_from_prototypes (valid & invalid prototypes)
  let res_enum = CORE_STDLIB_INDEX.enums.get("calcit.core/Result").expect("core Result").clone();
  let mut fs_path = CalcitStructDef::from_fields(EdnTag::new("FsPath"), vec![EdnTag::new("raw")]);
  fs_path = fs_path.with_definition_ref("calcit.core", "FsPath");
  fs_path.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
  let fs_path_arc = Arc::new(fs_path);
  let synth_dir = synthesize_fs_read_dir_type_from_prototypes(
    &Arc::new(CalcitTypeAnnotation::EnumDef(res_enum.clone())),
    &Arc::new(CalcitTypeAnnotation::StructDef(fs_path_arc.clone())),
    |ty, _| ty.clone(),
  );
  assert_eq!(
    synth_dir,
    Some(Arc::new(CalcitTypeAnnotation::Enum(
      res_enum.clone(),
      Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::struct_type(fs_path_arc)))),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
    )))
  );
  // Multi-field path struct is rejected.
  let bad_path = Arc::new(CalcitStructDef::from_fields(
    EdnTag::new("BadPath"),
    vec![EdnTag::new("a"), EdnTag::new("b")],
  ));
  assert!(
    synthesize_fs_read_dir_type_from_prototypes(
      &Arc::new(CalcitTypeAnnotation::EnumDef(res_enum)),
      &Arc::new(CalcitTypeAnnotation::StructDef(bad_path)),
      |ty, _| ty.clone(),
    )
    .is_none()
  );

  // 6. Shared structural join (CoreLintEnv::join_types & join_never_types) and instantiate_poly_fn_with
  let empty_prog = TypedProgram::default();
  let env = CoreLintEnv::build(&empty_prog);
  let opt_never = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Never));
  let opt_num = CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Number));
  assert_eq!(CalcitTypeAnnotation::join_never_types(&opt_never, &opt_num), Some(opt_num.clone()));
  assert_eq!(
    env.join_types(
      &Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number))),
      &Arc::new(CalcitTypeAnnotation::Number),
      "demo",
    ),
    Some(Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Number))))
  );

  let exp_cb = CalcitFnTypeAnnotation::simple(
    vec![],
    vec![Arc::new(CalcitTypeAnnotation::Number)],
    None,
    Arc::new(CalcitTypeAnnotation::Number),
    HashSet::new(),
  );
  let inst_ok = instantiate_poly_fn_with(
    &poly_fn,
    &exp_cb,
    &HashSet::new(),
    0,
    false,
    false,
    |tmpl, actual, gens, b| super::generics::bind_generic_vars(&env, tmpl, actual, gens, b, "demo"),
    |_, _| true,
  );
  assert_eq!(inst_ok.map(|f| f.return_type), Some(Arc::new(CalcitTypeAnnotation::Number)));
  let inst_fail_bound = instantiate_poly_fn_with(
    &poly_fn,
    &exp_cb,
    &HashSet::new(),
    0,
    false,
    false,
    |tmpl, actual, gens, b| super::generics::bind_generic_vars(&env, tmpl, actual, gens, b, "demo"),
    |_, _| false,
  );
  assert!(inst_fail_bound.is_none());
}

#[test]
fn shared_phase5_nominal_join_arity_and_slot_helpers_stay_consistent() {
  use crate::calcit::type_annotation::{
    OpenPeerJoinOptions, finalize_nominal_generic_args, instantiate_nominal_member_type, join_open_peer_supertype,
  };
  use crate::calcit::{CalcitProc, CalcitTrait, OpenTypeFamily, ProcArity};

  // 1. Nominal definition qualification preserves structure and qualifies fields/payloads/methods
  let raw_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Elem"), Arc::new(vec![])));
  let mut box_def = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![EdnTag::new("item")]);
  box_def.field_types = Arc::new(vec![raw_ref.clone()]);
  let qual_box = box_def.with_qualified_fields("demo.box", "Box", |t| {
    if matches!(t.as_ref(), CalcitTypeAnnotation::TypeRef(n, _) if n.as_ref() == "Elem") {
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo.box/Elem"), Arc::new(vec![])))
    } else {
      t.clone()
    }
  });
  assert_eq!(qual_box.definition_ref.as_deref(), Some("demo.box/Box"));
  assert_eq!(
    qual_box.field_types[0].as_ref(),
    &CalcitTypeAnnotation::TypeRef(Arc::from("demo.box/Elem"), Arc::new(vec![]))
  );

  let raw_trait = CalcitTrait::new(EdnTag::new("Show"), vec![EdnTag::new("show")], vec![raw_ref]);
  let qual_trait = raw_trait.with_qualified_methods("demo.show", "Show", |_| Arc::new(CalcitTypeAnnotation::String));
  assert_eq!(qual_trait.definition_ref.as_deref(), Some("demo.show/Show"));
  assert_eq!(qual_trait.method_types[0].as_ref(), &CalcitTypeAnnotation::String);

  // 2. Fn runtime_arity attachment only populates when unset
  let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    vec![num_ty()],
    None,
    num_ty(),
    HashSet::new(),
  ))));
  let arity = Some(ProcArity { min: 1, max: Some(2) });
  let updated_fn = CalcitTypeAnnotation::with_runtime_arity_if_unset(&fn_ty, arity).expect("updated arity");
  assert!(CalcitTypeAnnotation::with_runtime_arity_if_unset(&updated_fn, arity).is_none());

  // 3. Shared open-peer supertype join and cached anonymous enum type
  assert!(Arc::ptr_eq(
    &CalcitTypeAnnotation::anonymous_enum_type(),
    &CalcitTypeAnnotation::anonymous_enum_type()
  ));
  let s1 = Arc::new(CalcitStructDef::from_fields(EdnTag::new("A"), vec![]).with_definition_ref("demo", "A"));
  let s2 = Arc::new(CalcitStructDef::from_fields(EdnTag::new("B"), vec![]).with_definition_ref("demo", "B"));
  let t1 = Arc::new(CalcitTypeAnnotation::struct_type(s1));
  let t2 = Arc::new(CalcitTypeAnnotation::struct_type(s2));
  assert_eq!(
    join_open_peer_supertype(
      &t1,
      &t2,
      OpenPeerJoinOptions::default(),
      |t| t.resolve_to_struct().is_some(),
      |_| false,
      |_| false,
    ),
    None
  );
  assert_eq!(
    join_open_peer_supertype(
      &t1,
      &t2,
      OpenPeerJoinOptions {
        join_distinct_structs: true,
        ..Default::default()
      },
      |t| t.resolve_to_struct().is_some(),
      |_| false,
      |_| false,
    ),
    Some(Arc::new(CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::Struct)))
  );

  // 4. Shared nominal member instantiation, generic finalization, and enum slot resolution
  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("T"), str_ty());
  let inst = instantiate_nominal_member_type(
    Some("demo"),
    &Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
    &bindings,
    |t, _| t.clone(),
  );
  assert_eq!(inst.as_ref(), &CalcitTypeAnnotation::String);
  let args = finalize_nominal_generic_args(&[Arc::from("T"), Arc::from("U")], &bindings, |_, bare| bare == "U");
  assert_eq!(args, vec![str_ty(), Arc::new(CalcitTypeAnnotation::Dynamic)]);

  let shape_enum = make_shape_enum_def();
  assert_eq!(shape_enum.nth_payload_slot_types(&[], Some(1)), Some(vec![num_ty(), num_ty()]));
  assert_eq!(shape_enum.nth_payload_slot_types(&[], Some(5)), Some(vec![]));
  assert_eq!(shape_enum.nth_payload_slot_types(&[], None), None);

  let ctor_enum = TypedExpr {
    ty: CalcitTypeAnnotation::anonymous_enum_type(),
    location: None,
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args: vec![TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        location: None,
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("ok"))),
      }],
    },
  };
  assert_eq!(ctor_enum.enum_tag_slot_type().as_ref(), &CalcitTypeAnnotation::Tag);
}

#[test]
fn core_lint_diagnostics_sanitize_synthetic_local_names_and_inherited_coords() {
  let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let parent_loc = Arc::new(crate::calcit::NodeLocation::new(
    Arc::from("demo.san"),
    Arc::from("f"),
    Arc::from(vec![3, 1]),
  ));

  let body = TypedExpr {
    ty: num_ty.clone(),
    location: Some(parent_loc),
    kind: TypedExprKind::Let {
      binding: TypedParam {
        sym: Arc::from("vb__2"),
        idx: 1,
        ty: dyn_ty,
      },
      init: Box::new(TypedExpr {
        ty: num_ty.clone(),
        location: None,
        kind: TypedExprKind::Local {
          sym: Arc::from("ghost__7"),
          idx: 9,
        },
      }),
      body: vec![TypedExpr {
        ty: num_ty.clone(),
        location: None,
        kind: TypedExprKind::Recur(vec![TypedExpr {
          ty: str_ty,
          location: None,
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("oops"))),
        }]),
      }],
    },
  };

  let program = TypedProgram {
    modules: BTreeMap::from([(
      Arc::from("demo.san"),
      TypedModule {
        namespace: Arc::from("demo.san"),
        defs: BTreeMap::from([(
          Arc::from("f"),
          TypedDef {
            ns: Arc::from("demo.san"),
            name: Arc::from("f"),
            effects: TypedEffects::default(),
            schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
              open_reason: Default::default(),
              cases: Default::default(),
              guard: None,
              runtime_arity: None,
              generics: Arc::new(vec![]),
              where_bounds: Arc::new(vec![]),
              arg_types: vec![num_ty.clone()],
              return_type: num_ty.clone(),
              fn_kind: crate::calcit::SchemaKind::Fn,
              rest_type: None,
              features: Default::default(),
            }))),
            kind: TypedDefKind::Function(TypedFn {
              params: vec![TypedParam {
                sym: Arc::from("arg__0"),
                idx: 0,
                ty: num_ty.clone(),
              }],
              rest_param: None,
              return_ty: num_ty,
              is_async: false,
              export_kind: TypedExportKind::Normal,
              body: vec![body],
            }),
          },
        )]),
      },
    )]),
    external_schemas: BTreeMap::new(),
  };

  let errs = verify_typed_program(&program).expect_err("expected lint errors");
  let rendered: Vec<String> = errs.iter().map(ToString::to_string).collect();
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::DynamicLeakage && e.message.contains("`let` binding `vb`")),
    "expected sanitized `let` binding `vb`, got: {rendered:#?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::UnboundLocal && e.message.contains("`ghost`")),
    "expected sanitized unbound local `ghost`, got: {rendered:#?}"
  );
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("(`arg`)")),
    "expected sanitized recur parameter `arg`, got: {rendered:#?}"
  );
  assert!(
    rendered.iter().any(|s| s.contains("(near @3.1)")),
    "expected inherited `(near @3.1)` location, got: {rendered:#?}"
  );
  assert!(
    rendered
      .iter()
      .all(|s| !s.contains("vb__2") && !s.contains("ghost__7") && !s.contains("arg__0") && !s.contains("~@")),
    "rendered diagnostics must not leak synthetic names or ~@ prefixes: {rendered:#?}"
  );
}

#[test]
fn map_assoc_checks_every_pair_against_map_key_and_value() {
  let map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty()));
  let bad_map_assoc = TypedExpr {
    ty: map_ty.clone(),
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeMapAssoc,
      args: vec![
        TypedExpr {
          ty: map_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("m"),
            idx: 0,
          },
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("a"))),
          location: None,
        },
        num_lit(1.0),
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("b"))),
          location: None,
        },
        str_lit("bad"),
      ],
    },
    location: None,
  };
  let program = single_fn_program(
    "test.lint",
    "bad-map-assoc",
    vec![TypedParam {
      sym: Arc::from("m"),
      idx: 0,
      ty: map_ty,
    }],
    Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty())),
    vec![bad_map_assoc],
  );
  let errs = verify_typed_program(&program).expect_err("must reject mismatched trailing pair value in &map:assoc");
  assert!(
    errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`&map:assoc` arg 4 value")),
    "expected `&map:assoc` arg 4 value TypeMismatch, got: {errs:?}"
  );
}

#[test]
fn map_assoc_on_empty_never_map_allows_dynamic_only_in_open_boundary() {
  let empty_map_ty = Arc::new(CalcitTypeAnnotation::Map(
    Arc::new(CalcitTypeAnnotation::Never),
    Arc::new(CalcitTypeAnnotation::Never),
  ));
  let list_dyn_ty = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic)));
  let result_map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), list_dyn_ty.clone()));
  let assoc_expr = TypedExpr {
    ty: result_map_ty,
    kind: TypedExprKind::CallProc {
      proc: CalcitProc::NativeMapAssoc,
      args: vec![
        TypedExpr {
          ty: empty_map_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("m"),
            idx: 0,
          },
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("a"))),
          location: None,
        },
        TypedExpr {
          ty: list_dyn_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("xs"),
            idx: 1,
          },
          location: None,
        },
      ],
    },
    location: None,
  };
  let prog = TypedProgram::default();
  let env = CoreLintEnv::build(&prog);
  let scope = LocalScope::from([((Arc::from("m"), 0), empty_map_ty), ((Arc::from("xs"), 1), list_dyn_ty)]);

  // Outside an open boundary, dynamic value into empty Map<Never, Never> is rejected.
  let closed_ctx = test_ctx(&env, "test.lint", "test.lint/closed-map-assoc", true, false);
  let mut closed_report = CoreLintReport::default();
  let mut closed_errs = Vec::new();
  verify_expr(&closed_ctx, &assoc_expr, &scope, &mut closed_report, &mut closed_errs);
  assert!(
    closed_errs
      .iter()
      .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`&map:assoc` arg 2 value")),
    "closed function must reject dynamic value into empty Map<Never, Never>, got: {closed_errs:?}"
  );

  // Inside an explicit open boundary (`allow_decode_dyn`), empty Map<Never, Never> accepts dynamic values.
  let open_ctx = test_ctx(&env, "test.lint", "test.lint/open-map-assoc", true, true);
  let mut open_report = CoreLintReport::default();
  let mut open_errs = Vec::new();
  verify_expr(&open_ctx, &assoc_expr, &scope, &mut open_report, &mut open_errs);
  assert!(
    open_errs.is_empty(),
    "open boundary should allow &map:assoc of List<Dynamic> onto empty Map<Never, Never>, got: {open_errs:?}"
  );
}

#[test]
fn subtype_kernel_parity_with_type_annotation_relations() {
  use crate::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation as Ty, OpenTypeFamily};

  let mut prog = TypedProgram::default();
  // Register two closed unions (`Value = Number | String`, `WideValue = Number | String | Bool`)
  // in `CoreLintEnv` via `#union-members` external schemas.
  prog.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.parity/Value")),
    Arc::new(Ty::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
  );
  prog.external_schemas.insert(
    (Arc::from("#union-members"), Arc::from("test.parity/WideValue")),
    Arc::new(Ty::Tuple(Arc::new(vec![num_ty(), str_ty(), bool_ty()]))),
  );
  let env = CoreLintEnv::build(&prog);
  let ns = "test.parity";

  let int32 = Arc::new(Ty::Numeric(CalcitNumericRefinement::Int32));
  let num = num_ty();
  let str_t = str_ty();
  let bool_t = bool_ty();
  let never = Arc::new(Ty::Never);
  let dyn_t = Arc::new(Ty::Dynamic);
  let any_t = Arc::new(Ty::Any);

  let assert_parity = |label: &str, actual: &Ty, expected: &Ty, expected_ok: bool| {
    let proof_ok = actual.is_proven_for(expected);
    let lint_ok = env.is_subtype(actual, expected, ns);
    assert_eq!(
      proof_ok, expected_ok,
      "{label}: type_annotation::is_proven_for returned {proof_ok}, expected {expected_ok}"
    );
    assert_eq!(
      lint_ok, expected_ok,
      "{label}: CoreLintEnv::is_subtype returned {lint_ok}, expected {expected_ok}"
    );
  };

  // 1. `Ref<T>` and `BufList<T>` invariance (rejects covariance, contravariance, and even Never).
  let ref_int = Ty::Ref(int32.clone(), Default::default());
  let ref_num = Ty::Ref(num.clone(), Default::default());
  let ref_never = Ty::Ref(never.clone(), Default::default());
  assert_parity("Ref<Int32> == Ref<Int32>", &ref_int, &ref_int, true);
  assert_parity("Ref<Int32> </: Ref<Number>", &ref_int, &ref_num, false);
  assert_parity("Ref<Number> </: Ref<Int32>", &ref_num, &ref_int, false);
  assert_parity("Ref<Never> </: Ref<Number>", &ref_never, &ref_num, false);

  let buf_int = Ty::BufList(int32.clone());
  let buf_num = Ty::BufList(num.clone());
  let buf_never = Ty::BufList(never.clone());
  assert_parity("BufList<Int32> == BufList<Int32>", &buf_int, &buf_int, true);
  assert_parity("BufList<Int32> </: BufList<Number>", &buf_int, &buf_num, false);
  assert_parity("BufList<Number> </: BufList<Int32>", &buf_num, &buf_int, false);
  assert_parity("BufList<Never> </: BufList<Number>", &buf_never, &buf_num, false);

  // 2. `Never` bottom type & covariant containers / numeric refinement / nullable.
  assert_parity("Never <: Number", &never, &num, true);
  assert_parity("Never <: Never", &never, &never, true);
  assert_parity("Number </: Never", &num, &never, false);
  assert_parity("Int32 <: Number", &int32, &num, true);
  assert_parity("Number </: Int32", &num, &int32, false);
  assert_parity(
    "List<Never> <: List<Number>",
    &Ty::List(never.clone()),
    &Ty::List(num.clone()),
    true,
  );
  assert_parity("Set<Int32> <: Set<Number>", &Ty::Set(int32.clone()), &Ty::Set(num.clone()), true);
  assert_parity(
    "Map<Never, Never> <: Map<String, Number>",
    &Ty::Map(never.clone(), never.clone()),
    &Ty::Map(str_t.clone(), num.clone()),
    true,
  );
  assert_parity("Nil <: Nullable<Number>", &Ty::Nil, &Ty::Nullable(num.clone()), true);
  assert_parity("Number <: Nullable<Number>", &num, &Ty::Nullable(num.clone()), true);
  assert_parity("Nullable<Number> </: Number", &Ty::Nullable(num.clone()), &num, false);
  assert_parity("Any <: Any", &any_t, &any_t, true);
  assert_parity("Number </: Any", &num, &any_t, false);

  // 3. Function contravariant parameter / covariant return parity.
  let fn_num_to_int = Ty::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    vec![num.clone()],
    None,
    int32.clone(),
    HashSet::new(),
  )));
  let fn_int_to_num = Ty::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    vec![int32],
    None,
    num.clone(),
    HashSet::new(),
  )));
  assert_parity("(Number -> Int32) <: (Int32 -> Number)", &fn_num_to_int, &fn_int_to_num, true);
  assert_parity("(Int32 -> Number) </: (Number -> Int32)", &fn_int_to_num, &fn_num_to_int, false);

  // 4. Nominal struct & enum assignability parity.
  let point_def = make_point_struct_def();
  let point_ty = Ty::Struct(point_def, Arc::new(vec![]));
  let any_struct = Ty::OpenFamily(OpenTypeFamily::Struct);
  assert_parity("Point <: Point", &point_ty, &point_ty, true);
  assert_parity("Point <: AnyStruct", &point_ty, &any_struct, true);

  let shape_def = make_shape_enum_def();
  let shape_ty = Ty::Enum(shape_def, Arc::new(vec![]));
  assert_parity("Shape <: Shape", &shape_ty, &shape_ty, true);
  assert_parity("Shape <: AnyEnum", &shape_ty, &Ty::OpenFamily(OpenTypeFamily::Enum), true);

  let opt_never = core_option_type(never);
  let opt_num = core_option_type(num.clone());
  let opt_str = core_option_type(str_t.clone());
  assert_parity("Option<Never> <: Option<Number>", &opt_never, &opt_num, true);
  assert_parity("Option<Number> </: Option<String>", &opt_num, &opt_str, false);

  // 5. Closed union assignability via the shared SubtypeContext kernel.
  let value_u = Ty::TypeRef(Arc::from("test.parity/Value"), Arc::new(vec![]));
  let wide_u = Ty::TypeRef(Arc::from("test.parity/WideValue"), Arc::new(vec![]));
  assert!(env.is_subtype(&num, &value_u, ns));
  assert!(env.is_subtype(&str_t, &value_u, ns));
  assert!(!env.is_subtype(&bool_t, &value_u, ns));
  assert!(env.is_subtype(&value_u, &wide_u, ns));
  assert!(!env.is_subtype(&wide_u, &value_u, ns));

  // 6. Intentional static-core policy difference: `CoreLintEnv::is_subtype` rejects `Dynamic`
  // on both sides (open boundaries like `allow_decode_dyn` are handled by callers), whereas
  // frontend `is_proven_for` allows widening into `Dynamic` while refusing `Dynamic` into concrete.
  assert!(num.is_proven_for(&dyn_t));
  assert!(!dyn_t.is_proven_for(&num));
  assert!(!env.is_subtype(&num, &dyn_t, ns));
  assert!(!env.is_subtype(&dyn_t, &num, ns));
  assert!(env.is_subtype(&dyn_t, &dyn_t, ns)); // reflexivity (`actual == expected`) holds before Dynamic guard
}
