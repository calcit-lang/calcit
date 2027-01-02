use super::data_shape::{build_fallback_enum_def, eval_encode_map_as_intrinsic};
use super::evaluator::eval_tag_accessor;
use super::*;
use crate::builtins;
use crate::calcit::{CORE_NS, Calcit, CalcitErrKind, CalcitLocal, CalcitScope, CalcitStructDef, CalcitTypeAnnotation};
use crate::call_stack::CallStackList;
use crate::program;
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedProgram,
};
use cirru_edn::EdnTag;
use std::collections::HashSet;
use std::sync::Arc;

fn test_param(sym: &str, idx: u16, ty: Arc<CalcitTypeAnnotation>) -> crate::typed_ir::TypedParam {
  crate::typed_ir::TypedParam {
    sym: Arc::from(sym),
    idx,
    ty,
  }
}

use crate::calcit::CalcitProc;
use crate::typed_ir::{TypedEffects, TypedMatchArm, TypedModule, TypedStructFieldUpdate};
use std::collections::BTreeMap;

fn num_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Number)
}

fn bool_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Bool)
}

fn str_ty() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::String)
}

fn num_lit(n: f64) -> TypedExpr {
  TypedExpr::new(num_ty(), TypedExprKind::Literal(TypedLiteral::Number(n)))
}

#[test]
fn eval_literals_let_if_and_loop_recur() {
  let idx_n = CalcitLocal::track_sym(&Arc::from("n"));
  let idx_acc = CalcitLocal::track_sym(&Arc::from("acc"));
  let idx_x = CalcitLocal::track_sym(&Arc::from("x"));

  // (let ((x 5)) ((fn (n acc) (if (&= n 0) acc (recur (&- n 1) (&+ acc n)))) x 0))
  let loop_fn = TypedFn {
    params: vec![test_param("n", idx_n, num_ty()), test_param("acc", idx_acc, num_ty())],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          bool_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeEquals,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("n"),
                  idx: idx_n,
                },
              ),
              num_lit(0.0),
            ],
          },
        )),
        then_branch: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::Local {
            sym: Arc::from("acc"),
            idx: idx_acc,
          },
        )),
        else_branch: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::Recur(vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeMinus,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("n"),
                      idx: idx_n,
                    },
                  ),
                  num_lit(1.0),
                ],
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeAdd,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("acc"),
                      idx: idx_acc,
                    },
                  ),
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("n"),
                      idx: idx_n,
                    },
                  ),
                ],
              },
            ),
          ]),
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };

  let body_expr = TypedExpr::new(
    num_ty(),
    TypedExprKind::Let {
      binding: test_param("x", idx_x, num_ty()),
      init: Box::new(num_lit(5.0)),
      body: vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDynamic {
          callee: Box::new(TypedExpr::new(num_ty(), TypedExprKind::Lambda(loop_fn))),
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: idx_x,
              },
            ),
            num_lit(0.0),
          ],
        },
      )],
    },
  );

  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);
  let result = eval
    .eval_expr(
      &body_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate loop/recur");
  assert_eq!(result, Calcit::Number(15.0));
}

#[test]
fn eval_struct_construct_field_get_and_update() {
  let struct_def = Arc::new(CalcitStructDef {
    definition_ref: None,
    name: EdnTag::new("Point"),
    fields: Arc::new(vec![EdnTag::new("x"), EdnTag::new("y")]),
    declaration_fields: None,
    field_types: Arc::new(vec![num_ty(), num_ty()]),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    field_defaults: Arc::new(vec![]),
    impls: vec![],
  });
  let struct_ty = Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(vec![])));
  let construct = TypedExpr::new(
    struct_ty.clone(),
    TypedExprKind::StructConstruct {
      struct_def: Some(struct_def),
      fields: vec![(EdnTag::new("y"), num_lit(20.0)), (EdnTag::new("x"), num_lit(10.0))],
    },
  );
  let updated = TypedExpr::new(
    struct_ty,
    TypedExprKind::StructFieldUpdate {
      target: Box::new(construct),
      updates: vec![TypedStructFieldUpdate {
        field: EdnTag::new("x"),
        field_index: Some(0),
        value: num_lit(42.0),
      }],
    },
  );
  let read_x = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructFieldGet {
      target: Box::new(updated),
      field: EdnTag::new("x"),
      field_index: Some(0),
    },
  );

  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);
  let result = eval
    .eval_expr(&read_x, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect("evaluate struct ops");
  assert_eq!(result, Calcit::Number(42.0));
}

#[test]
fn eval_enum_construct_match_and_collections() {
  let idx_v = CalcitLocal::track_sym(&Arc::from("v"));
  let scrutinee = TypedExpr::new(
    num_ty(),
    TypedExprKind::EnumConstruct {
      enum_def: None,
      variant: EdnTag::new("ok"),
      variant_index: Some(0),
      payloads: vec![num_lit(99.0)],
    },
  );
  let match_expr = TypedExpr::new(
    num_ty(),
    TypedExprKind::Match {
      scrutinee: Box::new(scrutinee),
      enum_def: None,
      arms: vec![
        TypedMatchArm {
          pattern: TypedMatchPattern::Variant {
            tag: EdnTag::new("ok"),
            variant_index: Some(0),
            bindings: vec![test_param("v", idx_v, num_ty())],
          },
          body: TypedExpr::new(
            num_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeAdd,
              args: vec![
                TypedExpr::new(
                  num_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("v"),
                    idx: idx_v,
                  },
                ),
                num_lit(1.0),
              ],
            },
          ),
        },
        TypedMatchArm {
          pattern: TypedMatchPattern::Wildcard,
          body: num_lit(0.0),
        },
      ],
    },
  );

  let tuple_expr = TypedExpr::new(
    num_ty(),
    TypedExprKind::TupleNth {
      tuple: Box::new(TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
        TypedExprKind::TupleLiteral {
          elements: vec![
            match_expr,
            TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi")))),
          ],
        },
      )),
      index: 0,
    },
  );

  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);
  let result = eval
    .eval_expr(
      &tuple_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate enum match & tuple");
  assert_eq!(result, Calcit::Number(100.0));
}

#[test]
fn eval_any_box_and_downcast_and_rejects_opaque() {
  let _program_guard = program::lock_program_test_state();
  let core = crate::core_snapshot().expect("load core snapshot");
  let program_data = program::extract_program_data(core).expect("extract core program data");
  *program::PROGRAM_CODE_DATA.write().expect("write core program data") = program_data;

  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let key = Arc::from("Number");
  let hash = crate::calcit::canonical_type_hash("Number");
  let boxed = TypedExpr::new(
    any_ty,
    TypedExprKind::AnyBox {
      value: Box::new(num_lit(7.0)),
      type_key: Arc::clone(&key),
      type_hash: hash,
    },
  );
  let hit = TypedExpr::new(
    num_ty(),
    TypedExprKind::AnyDowncast {
      boxed: Box::new(boxed.clone()),
      target_ty: num_ty(),
      type_key: key,
      type_hash: hash,
    },
  );
  let miss = TypedExpr::new(
    str_ty(),
    TypedExprKind::AnyDowncast {
      boxed: Box::new(boxed),
      target_ty: str_ty(),
      type_key: Arc::from("String"),
      type_hash: crate::calcit::canonical_type_hash("String"),
    },
  );

  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);
  let hit_val = eval
    .eval_expr(&hit, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect("downcast hit");
  assert_eq!(
    hit_val,
    builtins::core_enum_value("Option", "some", vec![Calcit::Number(7.0)]).unwrap()
  );

  let miss_val = eval
    .eval_expr(&miss, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect("downcast miss");
  assert_eq!(miss_val, builtins::core_enum_value("Option", "none", vec![]).unwrap());

  let opaque = TypedExpr::new(num_ty(), TypedExprKind::Opaque(Calcit::Nil));
  let err = eval
    .eval_expr(&opaque, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect_err("opaque must be rejected");
  assert_eq!(err.code.as_deref(), Some(NATIVE_TYPED_IR_UNSUPPORTED_CODE));
}

#[test]
fn eval_entry_calls_direct_typed_functions() {
  let ns: Arc<str> = Arc::from("app.main");
  let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("double"),
    TypedDef {
      ns: ns.clone(),
      name: Arc::from("double"),
      schema: num_ty(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![test_param("a", idx_a, num_ty())],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeMultiply,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("a"),
                  idx: idx_a,
                },
              ),
              num_lit(2.0),
            ],
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    },
  );
  defs.insert(
    Arc::from("main!"),
    TypedDef {
      ns: ns.clone(),
      name: Arc::from("main!"),
      schema: num_ty(),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallDirect {
            callee_ns: ns.clone(),
            callee_def: Arc::from("double"),
            args: vec![num_lit(21.0)],
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    },
  );

  let mut modules = BTreeMap::new();
  modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
  let program = TypedProgram {
    modules,
    external_schemas: BTreeMap::new(),
  };

  let mut eval = TypedIrEvaluator::new(&program);
  let result = eval
    .eval_entry("app.main", "main!", &[], &CallStackList::default())
    .expect("eval_entry");
  assert_eq!(result, Calcit::Number(42.0));
}

#[test]
fn eval_try_catch_handles_success_lazily_and_catches_errors() {
  let idx_err = CalcitLocal::track_sym(&Arc::from("err"));
  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);

  // Success path: handler expression raises if evaluated, proving lazy handler semantics.
  let ok_thunk = TypedExpr::new(
    num_ty(),
    TypedExprKind::Lambda(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![num_lit(99.0)],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  );
  let poison_handler = TypedExpr::new(
    num_ty(),
    TypedExprKind::CallProc {
      proc: CalcitProc::Raise,
      args: vec![TypedExpr::new(
        str_ty(),
        TypedExprKind::Literal(TypedLiteral::Str(Arc::from("handler should not be evaluated"))),
      )],
    },
  );
  let ok_try = TypedExpr::new(
    num_ty(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&try-catch"),
      args: vec![ok_thunk, poison_handler],
    },
  );
  let ok_val = eval
    .eval_expr(&ok_try, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect("try-catch success");
  assert_eq!(ok_val, Calcit::Number(99.0));

  // Error path: body raises and handler receives the error message string.
  let err_thunk = TypedExpr::new(
    str_ty(),
    TypedExprKind::Lambda(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: str_ty(),
      body: vec![TypedExpr::new(
        str_ty(),
        TypedExprKind::CallProc {
          proc: CalcitProc::Raise,
          args: vec![TypedExpr::new(
            str_ty(),
            TypedExprKind::Literal(TypedLiteral::Str(Arc::from("boom"))),
          )],
        },
      )],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  );
  let catch_handler = TypedExpr::new(
    str_ty(),
    TypedExprKind::Lambda(TypedFn {
      params: vec![test_param("err", idx_err, str_ty())],
      rest_param: None,
      return_ty: str_ty(),
      body: vec![TypedExpr::new(
        str_ty(),
        TypedExprKind::Local {
          sym: Arc::from("err"),
          idx: idx_err,
        },
      )],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    }),
  );
  let err_try = TypedExpr::new(
    str_ty(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&try-catch"),
      args: vec![err_thunk, catch_handler],
    },
  );
  let caught = eval
    .eval_expr(&err_try, &CalcitScope::default(), &Arc::from("test.ns"), &CallStackList::default())
    .expect("try-catch recovery");
  assert_eq!(caught, Calcit::Str(Arc::from("boom")));
}

#[test]
fn eval_apply_proc_and_anonymous_struct_enum_semantics() {
  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);

  // `&apply-proc` with fixed prefix + spread list: `(&apply-proc "&list:concat" ([] 1) ([] ([] 2 3) ([] 4)))`
  let spread_concat = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::List(num_ty())),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&apply-proc"),
      args: vec![
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&list:concat")))),
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::List(num_ty())),
          TypedExprKind::ListLiteral {
            elem_ty: num_ty(),
            elements: vec![num_lit(1.0)],
          },
        ),
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::List(num_ty())))),
          TypedExprKind::ListLiteral {
            elem_ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
            elements: vec![
              TypedExpr::new(
                Arc::new(CalcitTypeAnnotation::List(num_ty())),
                TypedExprKind::ListLiteral {
                  elem_ty: num_ty(),
                  elements: vec![num_lit(2.0), num_lit(3.0)],
                },
              ),
              TypedExpr::new(
                Arc::new(CalcitTypeAnnotation::List(num_ty())),
                TypedExprKind::ListLiteral {
                  elem_ty: num_ty(),
                  elements: vec![num_lit(4.0)],
                },
              ),
            ],
          },
        ),
      ],
    },
  );
  let concat_val = eval
    .eval_expr(
      &spread_concat,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate &apply-proc");
  assert_eq!(
    concat_val,
    Calcit::from(vec![
      Calcit::Number(1.0),
      Calcit::Number(2.0),
      Calcit::Number(3.0),
      Calcit::Number(4.0)
    ])
  );

  // Anonymous struct with unsorted fields must sort fields so `.get` / binary search works.
  let anon_struct = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::StructConstruct {
      struct_def: None,
      fields: vec![
        (EdnTag::new("z"), num_lit(3.0)),
        (EdnTag::new("a"), num_lit(1.0)),
        (EdnTag::new("m"), num_lit(2.0)),
      ],
    },
  );
  let struct_val = eval
    .eval_expr(
      &anon_struct,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate anonymous struct");
  let Calcit::Struct(sv) = struct_val else {
    panic!("expected Struct, got {struct_val}");
  };
  assert_eq!(sv.get("a"), Some(&Calcit::Number(1.0)));
  assert_eq!(sv.get("m"), Some(&Calcit::Number(2.0)));
  assert_eq!(sv.get("z"), Some(&Calcit::Number(3.0)));

  // `calcit.core/AnonymousEnum` must produce an anonymous runtime enum (`sum_type: None`).
  let anon_enum_def =
    Arc::new(build_fallback_enum_def("AnonymousEnum", Some((CORE_NS, "AnonymousEnum")), &[("pair", 1)]).expect("build AnonymousEnum"));
  let anon_enum_expr = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::enum_type(anon_enum_def.clone())),
    TypedExprKind::EnumConstruct {
      enum_def: Some(anon_enum_def),
      variant: EdnTag::new("pair"),
      variant_index: Some(0),
      payloads: vec![num_lit(7.0)],
    },
  );
  let enum_val = eval
    .eval_expr(
      &anon_enum_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate AnonymousEnum");
  let Calcit::Enum(ev) = enum_val else {
    panic!("expected Enum, got {enum_val}");
  };
  assert!(ev.sum_type.is_none(), "AnonymousEnum must have sum_type == None");
}

#[test]
fn eval_data_shape_codecs_roundtrip() {
  let program = TypedProgram::default();
  let mut eval = TypedIrEvaluator::new(&program);

  // Shape for `List Number`: root = 1, nodes = [Number, List(0)]
  let shape_json = r#"{"root":1,"nodes":[{"k":"number"},{"k":"list","inner":0}]}"#;
  let parse_expr = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::List(num_ty())),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("parse-cirru-edn-as"),
      args: vec![
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("[] 1 2 3")))),
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json)))),
      ],
    },
  );
  let parsed = eval
    .eval_expr(
      &parse_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("parse-cirru-edn-as");
  assert_eq!(
    parsed,
    Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)])
  );

  // `parse-cirru-edn-as` on invalid input returns a type error.
  let bad_parse = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::List(num_ty())),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("parse-cirru-edn-as"),
      args: vec![
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("[] |oops")))),
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json)))),
      ],
    },
  );
  let err = eval
    .eval_expr(
      &bad_parse,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect_err("invalid EDN must fail parse-cirru-edn-as");
  assert_eq!(err.kind, CalcitErrKind::Type);

  // `encode-map-as` / `decode-map-as` roundtrip on a struct shape.
  let struct_shape_json = r#"{"root":1,"nodes":[{"k":"number"},{"k":"struct","id":"test.ns/Box","name":"Box","fields":[["v",0]]}]}"#;
  let map_input = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty())),
    TypedExprKind::MapLiteral {
      key_ty: Arc::new(CalcitTypeAnnotation::Tag),
      val_ty: num_ty(),
      entries: vec![(
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Tag),
          TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("v"))),
        ),
        num_lit(42.0),
      )],
    },
  );
  let decode_expr = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("decode-map-as"),
      args: vec![
        map_input,
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(struct_shape_json)))),
      ],
    },
  );
  let decoded = eval
    .eval_expr(
      &decode_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("decode-map-as");
  let Calcit::Struct(ref sv) = decoded else {
    panic!("expected decoded Struct, got {decoded}");
  };
  assert_eq!(sv.get("v"), Some(&Calcit::Number(42.0)));

  let encoded = eval_encode_map_as_intrinsic(&[decoded, Calcit::Str(Arc::from(struct_shape_json))], &CallStackList::default())
    .expect("encode-map-as");
  let Calcit::Map(m) = encoded else {
    panic!("expected encoded Map, got {encoded}");
  };
  assert_eq!(m.get(&Calcit::Tag(EdnTag::new("v"))), Some(&Calcit::Number(42.0)));
}

#[test]
fn eval_call_spread_map_tag_method_enum_identity_and_try_recur() {
  let program = TypedProgram {
    modules: BTreeMap::new(),
    external_schemas: BTreeMap::new(),
  };
  let mut eval = TypedIrEvaluator::new(&program);

  // 1. `&call-spread` with fixed prefix + trailing spread list calling a typed lambda.
  let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
  let idx_b = CalcitLocal::track_sym(&Arc::from("b"));
  let idx_c = CalcitLocal::track_sym(&Arc::from("c"));
  let sum3 = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::Lambda(TypedFn {
      params: vec![
        test_param("a", idx_a, num_ty()),
        test_param("b", idx_b, num_ty()),
        test_param("c", idx_c, num_ty()),
      ],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeAdd,
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeAdd,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("a"),
                      idx: idx_a,
                    },
                  ),
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("b"),
                      idx: idx_b,
                    },
                  ),
                ],
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("c"),
                idx: idx_c,
              },
            ),
          ],
        },
      )],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
  );
  let call_spread = TypedExpr::new(
    num_ty(),
    TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&call-spread"),
      args: vec![
        sum3,
        num_lit(10.0),
        TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::List(num_ty())),
          TypedExprKind::ListLiteral {
            elem_ty: num_ty(),
            elements: vec![num_lit(20.0), num_lit(12.0)],
          },
        ),
      ],
    },
  );
  let spread_res = eval
    .eval_expr(
      &call_spread,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate &call-spread");
  assert_eq!(spread_res, Calcit::Number(42.0));

  // 2. Map tag-access fallback helper (`dict.:alpha` and missing key -> `nil`).
  let map_val = eval
    .eval_expr(
      &TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), num_ty())),
        TypedExprKind::MapLiteral {
          key_ty: Arc::new(CalcitTypeAnnotation::Tag),
          val_ty: num_ty(),
          entries: vec![(
            TypedExpr::new(
              Arc::new(CalcitTypeAnnotation::Tag),
              TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("alpha"))),
            ),
            num_lit(99.0),
          )],
        },
      ),
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate map literal");
  let tag_val = eval_tag_accessor(&EdnTag::new("alpha"), std::slice::from_ref(&map_val), &CallStackList::default())
    .expect("map tag-access fallback");
  assert_eq!(tag_val, Calcit::Number(99.0));
  let missing_val =
    eval_tag_accessor(&EdnTag::new("missing"), &[map_val], &CallStackList::default()).expect("missing map tag-access returns nil");
  assert_eq!(missing_val, Calcit::Nil);

  // 3. Separate 0-payload `EnumConstruct` evaluations have distinct reference identities (`identical?`).
  let none_expr = TypedExpr::new(
    Arc::new(CalcitTypeAnnotation::Dynamic),
    TypedExprKind::EnumConstruct {
      enum_def: None,
      variant: EdnTag::new("none"),
      variant_index: Some(0),
      payloads: vec![],
    },
  );
  let e1 = eval
    .eval_expr(
      &none_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("construct first none");
  let e2 = eval
    .eval_expr(
      &none_expr,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("construct second none");
  assert_eq!(e1, e2);
  assert!(builtins::is_identical(&e1, &e1));
  assert!(!builtins::is_identical(&e1, &e2));

  // 4. Tail `recur` propagates through `&try-catch`'s 0-arg thunk to enclosing loop.
  let idx_i = CalcitLocal::track_sym(&Arc::from("i"));
  let idx_err = CalcitLocal::track_sym(&Arc::from("e"));
  let loop_with_try = TypedFn {
    params: vec![test_param("i", idx_i, num_ty())],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&try-catch"),
        args: vec![
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Dynamic),
            TypedExprKind::Lambda(TypedFn {
              params: vec![],
              rest_param: None,
              return_ty: num_ty(),
              body: vec![TypedExpr::new(
                num_ty(),
                TypedExprKind::If {
                  cond: Box::new(TypedExpr::new(
                    bool_ty(),
                    TypedExprKind::CallProc {
                      proc: CalcitProc::NativeGreaterThan,
                      args: vec![
                        TypedExpr::new(
                          num_ty(),
                          TypedExprKind::Local {
                            sym: Arc::from("i"),
                            idx: idx_i,
                          },
                        ),
                        num_lit(3.0),
                      ],
                    },
                  )),
                  then_branch: Box::new(TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("i"),
                      idx: idx_i,
                    },
                  )),
                  else_branch: Box::new(TypedExpr::new(
                    Arc::new(CalcitTypeAnnotation::Never),
                    TypedExprKind::Recur(vec![TypedExpr::new(
                      num_ty(),
                      TypedExprKind::CallProc {
                        proc: CalcitProc::NativeAdd,
                        args: vec![
                          TypedExpr::new(
                            num_ty(),
                            TypedExprKind::Local {
                              sym: Arc::from("i"),
                              idx: idx_i,
                            },
                          ),
                          num_lit(1.0),
                        ],
                      },
                    )]),
                  )),
                },
              )],
              is_async: false,
              export_kind: TypedExportKind::Normal,
            }),
          ),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Dynamic),
            TypedExprKind::Lambda(TypedFn {
              params: vec![test_param("e", idx_err, str_ty())],
              rest_param: None,
              return_ty: num_ty(),
              body: vec![num_lit(0.0)],
              is_async: false,
              export_kind: TypedExportKind::Normal,
            }),
          ),
        ],
      },
    )],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };
  let loop_call = TypedExpr::new(
    num_ty(),
    TypedExprKind::CallDynamic {
      callee: Box::new(TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Dynamic),
        TypedExprKind::Lambda(loop_with_try),
      )),
      args: vec![num_lit(1.0)],
    },
  );
  let recur_val = eval
    .eval_expr(
      &loop_call,
      &CalcitScope::default(),
      &Arc::from("test.ns"),
      &CallStackList::default(),
    )
    .expect("evaluate tail recur inside &try-catch");
  assert_eq!(recur_val, Calcit::Number(4.0));
}

#[test]
fn fallback_lowering_preserves_data_shape_codec_callbacks_for_list_sort_by() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.sort/main!) (:reload-fn |demo.sort/main!)
  :files $ {}
    |demo.sort $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.sort
      :defs $ {}
        |Item $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:rank Number) (:name String)
        |rank-of $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Map Tag Dynamic) (-> Number) (:open :decode)
          :code $ quote $ defn rank-of (raw)
            let
                item $ decode-map-as raw Item
              :rank item
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number)) (:open :decode)
          :code $ quote $ defn main! ()
            let
                a $ {} (:rank 3) (:name |c)
                b $ {} (:rank 1) (:name |a)
                c $ {} (:rank 2) (:name |b)
                sorted $ &list:sort-by ([] a b c) rank-of
              map sorted rank-of
"#;
  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<sort-by-decode-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  crate::runner::preprocess::ensure_ns_def_compiled("demo.sort", "main!", &warnings, &stack).expect("preprocess main!");

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.sort".to_owned()]);
  let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let mut evaluator = TypedIrEvaluator::new(&typed);
  let result = evaluator
    .eval_entry("demo.sort", "main!", &[], &stack)
    .expect("TypedIrEvaluator should run &list:sort-by with decode-map-as callback");

  assert_eq!(
    result,
    Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0), Calcit::Number(3.0)])
  );
}

#[test]
fn nested_recur_in_argument_and_fast_method_error_stack_preserve_semantics() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.nested/main!) (:reload-fn |demo.nested/main!)
  :files $ {}
    |demo.nested $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.nested
      :defs $ {}
        |nested-sum $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Number (-> Number)
          :code $ quote $ defn nested-sum (n)
            loop
                i 0
                total 0
              if (>= i n) total $ recur (+ i 1)
                + total $ loop
                    j 0
                    sub 0
                  if (>= j i) sub $ recur (+ j 1) (+ sub j 1)
        |fail-pipeline $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn fail-pipeline ()
            .map ([] 4 2 0) $ fn (d) (.rem 10 d)
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn main! () (nested-sum 6)
"#;
  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<nested-recur-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  crate::runner::preprocess::ensure_ns_def_compiled("demo.nested", "main!", &warnings, &stack).expect("preprocess main!");
  crate::runner::preprocess::ensure_ns_def_compiled("demo.nested", "fail-pipeline", &warnings, &stack)
    .expect("preprocess fail-pipeline");

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.nested".to_owned()]);
  let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let mut evaluator = TypedIrEvaluator::new(&typed);

  // i=0: +0, i=1: +1, i=2: +3, i=3: +6, i=4: +10, i=5: +15 => 35
  let sum = evaluator
    .eval_entry("demo.nested", "main!", &[], &stack)
    .expect("nested recur inside recur argument must remain reentrant");
  assert_eq!(sum, Calcit::Number(35.0));

  let err = evaluator
    .eval_entry("demo.nested", "fail-pipeline", &[], &stack)
    .expect_err("zero divisor inside .map callback must fail with full stack");
  assert!(err.msg.contains("divisor must not be zero"), "{}", err.msg);
  let frame_defs: Vec<String> = err.stack.as_list().iter().map(|f| format!("{}/{}", f.ns, f.def)).collect();
  assert!(
    frame_defs.iter().any(|d| d == "demo.nested/fail-pipeline"),
    "expected fail-pipeline on materialized call stack, got {frame_defs:?}"
  );
  assert!(
    frame_defs.iter().any(|d| d == "demo.nested/map"),
    "expected .map method frame on materialized call stack, got {frame_defs:?}"
  );
}

#[test]
fn fast_paths_for_each_get_or_foldl_ensure_option_result_and_fused_pipeline() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.fast/main!) (:reload-fn |demo.fast/main!)
  :files $ {}
    |demo.fast $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.fast
      :defs $ {}
        |acc-ref $ %{} :CodeEntry (:doc |)
          :code $ quote $ defref acc-ref 0
        |test-each $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number) (:features :state)
          :code $ quote $ defn test-each ()
            let
                _r0 $ reset! acc-ref 0
                u1 $ .each ([] 10 20 30) $ fn (x) (reset! acc-ref (+ (deref acc-ref) x))
                u2 $ .each (#{} 1 2 3) $ fn (x) (reset! acc-ref (+ (deref acc-ref) x))
              if (and (= u1 &unit) (= u2 &unit))
                deref acc-ref
                , -1
        |test-get-or $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-get-or ()
            let
                xs $ [] 10 20 30
                buf $ &buffer 7 42 255
                m $ {} (:a 100) (:b 200)
              []
                .get-or xs 1 -1
                .get-or xs -1 -1
                .get-or xs 5 -1
                list:get-or xs 2 -1
                list:get-or xs 99 -9
                .get-or buf 1 -1
                .get-or buf -1 -1
                .get-or buf 9 -1
                .get-or buf 0.5 -2
                buffer:get-or buf 2 -1
                buffer:get-or buf 1.5 -3
                .get-or m :a 0
                .get-or m :missing 77
                map:get-or m :b 0
                map:get-or m :nope 88
        |test-list-get-or-fractional-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-list-get-or-fractional-err ()
            .get-or ([] 10 20) 0.5 -1
        |test-foldl-collections-and-option $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-foldl-collections-and-option ()
            let
                s-sum $ .foldl (#{} 2 4 6) 0 $ fn (acc x) (+ acc x)
                m-sum $ .foldl ({} (:a 3) (:b 7)) 1 $ fn (acc pair) (+ acc (nth pair 1))
                opt-some-sum $ .foldl (Some 5) 10 $ fn (acc x) (+ acc x)
                opt-none-val $ assert-type None (Option Number)
                opt-none-sum $ .foldl opt-none-val 10 $ fn (acc x) (+ acc x)
                direct-some $ option:foldl (Some 8) 2 $ fn (acc x) (+ acc x)
                direct-none $ option:foldl opt-none-val 2 $ fn (acc x) (+ acc x)
              [] s-sum m-sum opt-some-sum opt-none-sum direct-some direct-none
        |test-ensure-option-result-direct $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Bool))
          :code $ quote $ defn test-ensure-option-result-direct ()
            let
                r-ok $ ensure true |bad
                r-err $ ensure false |bad
                o-some $ Some 42
                o-none $ assert-type None (Option Number)
              []
                result:ok? r-ok
                result:err? r-ok
                result:ok? r-err
                result:err? r-err
                = (result:unwrap-or (Result :ok 9) 0) 9
                = (result:unwrap-or (Result :err |x) 7) 7
                option:some? o-some
                option:none? o-some
                option:some? o-none
                option:none? o-none
                = (option:unwrap-or o-some 0) 42
                = (option:unwrap-or o-none 99) 99
        |test-fused-pipeline $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-fused-pipeline ()
            let
                xs $ [] 1 2 3 4 5 6 7 8
              .foldl
                .map
                  .filter xs $ fn (x) (= (&number:rem x 2) 0)
                  fn (y) (+ (* y 3) 1)
                , 0
                fn (acc v) (+ acc v)
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn main! () (test-fused-pipeline)
"#;
  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<fast-paths-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  for def in [
    "acc-ref",
    "test-each",
    "test-get-or",
    "test-list-get-or-fractional-err",
    "test-foldl-collections-and-option",
    "test-ensure-option-result-direct",
    "test-fused-pipeline",
    "main!",
  ] {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.fast", def, &warnings, &stack)
      .unwrap_or_else(|e| panic!("preprocess demo.fast/{def} failed: {e}"));
  }

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.fast".to_owned()]);
  let mut typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let opt_stats = crate::typed_ir_opt::optimize_typed_program(&mut typed);
  assert!(
    opt_stats.fused_pipelines >= 2,
    "expected fused filter->map->foldl pipeline, got {opt_stats:?}"
  );
  let (_report, lint_errs) = crate::typed_ir_lint::lint_typed_program(&typed);
  assert!(lint_errs.is_empty(), "CoreLint failed after optimization: {lint_errs:?}");

  let mut evaluator = TypedIrEvaluator::new(&typed);

  // 1. `.each` on List and Set
  assert_eq!(
    evaluator.eval_entry("demo.fast", "test-each", &[], &stack).expect("test-each"),
    Calcit::Number(66.0)
  );

  // 2. `.get-or` and direct `list:get-or`, `buffer:get-or`, `map:get-or`
  assert_eq!(
    evaluator.eval_entry("demo.fast", "test-get-or", &[], &stack).expect("test-get-or"),
    Calcit::from(vec![
      Calcit::Number(20.0),
      Calcit::Number(-1.0),
      Calcit::Number(-1.0),
      Calcit::Number(30.0),
      Calcit::Number(-9.0),
      Calcit::Number(42.0),
      Calcit::Number(-1.0),
      Calcit::Number(-1.0),
      Calcit::Number(-2.0),
      Calcit::Number(255.0),
      Calcit::Number(-3.0),
      Calcit::Number(100.0),
      Calcit::Number(77.0),
      Calcit::Number(200.0),
      Calcit::Number(88.0),
    ])
  );

  // 3. Fractional in-range index on List `.get-or` preserves `list:get-or` error
  let frac_err = evaluator
    .eval_entry("demo.fast", "test-list-get-or-fractional-err", &[], &stack)
    .expect_err("fractional in-range list index must error");
  assert_eq!(frac_err.kind, CalcitErrKind::Type);

  // 4. `.foldl` on Set, Map, and Option + direct `option:foldl`
  assert_eq!(
    evaluator
      .eval_entry("demo.fast", "test-foldl-collections-and-option", &[], &stack)
      .expect("test-foldl"),
    Calcit::from(vec![
      Calcit::Number(12.0),
      Calcit::Number(11.0),
      Calcit::Number(15.0),
      Calcit::Number(10.0),
      Calcit::Number(10.0),
      Calcit::Number(2.0),
    ])
  );

  // 5. Direct `ensure`, `option:*`, `result:*`
  assert_eq!(
    evaluator
      .eval_entry("demo.fast", "test-ensure-option-result-direct", &[], &stack)
      .expect("test-ensure-option-result-direct"),
    Calcit::from(vec![
      Calcit::Bool(true),
      Calcit::Bool(false),
      Calcit::Bool(false),
      Calcit::Bool(true),
      Calcit::Bool(true),
      Calcit::Bool(true),
      Calcit::Bool(true),
      Calcit::Bool(false),
      Calcit::Bool(false),
      Calcit::Bool(true),
      Calcit::Bool(true),
      Calcit::Bool(true),
    ])
  );

  // 6. Fused 3-stage `filter -> map -> foldl`: evens [2,4,6,8] -> [7,13,19,25] -> 64
  assert_eq!(
    evaluator
      .eval_entry("demo.fast", "test-fused-pipeline", &[], &stack)
      .expect("test-fused-pipeline"),
    Calcit::Number(64.0)
  );
}

#[test]
fn eval_struct_construct_positional_hint_in_order_out_of_order_and_wide() {
  let make_struct_def = |name: &str, field_names: &[&str]| {
    let fields: Vec<EdnTag> = field_names.iter().map(|s| EdnTag::new(*s)).collect();
    let field_types: Vec<Arc<CalcitTypeAnnotation>> = field_names.iter().map(|_| num_ty()).collect();
    Arc::new(CalcitStructDef {
      name: EdnTag::new(name),
      definition_ref: None,
      fields: Arc::new(fields),
      declaration_fields: None,
      field_types: Arc::new(field_types),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  };

  let program = TypedProgram::default();
  let mut evaluator = TypedIrEvaluator::new(&program);
  let ns: Arc<str> = Arc::from("demo.struct");
  let stack = CallStackList::default();

  // Small struct (<= 8 fields): in-order and out-of-order produce identical values
  let small_def = make_struct_def("Point3", &["x", "y", "z"]);
  let small_in_order = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructConstruct {
      struct_def: Some(small_def.clone()),
      fields: vec![
        (EdnTag::new("x"), num_lit(1.0)),
        (EdnTag::new("y"), num_lit(2.0)),
        (EdnTag::new("z"), num_lit(3.0)),
      ],
    },
  );
  let small_out_of_order = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructConstruct {
      struct_def: Some(small_def),
      fields: vec![
        (EdnTag::new("z"), num_lit(3.0)),
        (EdnTag::new("x"), num_lit(1.0)),
        (EdnTag::new("y"), num_lit(2.0)),
      ],
    },
  );
  let v1 = evaluator.eval_expr(&small_in_order, &CalcitScope::default(), &ns, &stack).unwrap();
  let v2 = evaluator
    .eval_expr(&small_out_of_order, &CalcitScope::default(), &ns, &stack)
    .unwrap();
  assert_eq!(v1, v2);

  // Medium struct (9..=16 fields): 10 fields in-order and reversed
  let wide_names = ["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9"];
  let wide_def = make_struct_def("Wide10", &wide_names);
  let wide_in_order = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructConstruct {
      struct_def: Some(wide_def.clone()),
      fields: wide_names
        .iter()
        .enumerate()
        .map(|(i, n)| (EdnTag::new(*n), num_lit(i as f64)))
        .collect(),
    },
  );
  let wide_reversed = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructConstruct {
      struct_def: Some(wide_def.clone()),
      fields: wide_names
        .iter()
        .enumerate()
        .rev()
        .map(|(i, n)| (EdnTag::new(*n), num_lit(i as f64)))
        .collect(),
    },
  );
  let w1 = evaluator.eval_expr(&wide_in_order, &CalcitScope::default(), &ns, &stack).unwrap();
  let w2 = evaluator.eval_expr(&wide_reversed, &CalcitScope::default(), &ns, &stack).unwrap();
  assert_eq!(w1, w2);

  // Missing field on 10-field struct still returns a Type error naming the missing field
  let wide_missing = TypedExpr::new(
    num_ty(),
    TypedExprKind::StructConstruct {
      struct_def: Some(wide_def),
      fields: wide_names
        .iter()
        .enumerate()
        .map(|(i, n)| {
          let tag = if i == 9 { EdnTag::new("f0") } else { EdnTag::new(*n) };
          (tag, num_lit(i as f64))
        })
        .collect(),
    },
  );
  let err = evaluator
    .eval_expr(&wide_missing, &CalcitScope::default(), &ns, &stack)
    .expect_err("duplicate field leaving f9 missing should error");
  assert_eq!(err.kind, CalcitErrKind::Type);
  assert!(err.msg.contains(":f9"), "unexpected error msg: {}", err.msg);
}

#[test]
fn eval_operand_nested_scalar_arithmetic_rem_and_equals_edge_cases() {
  let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
  let idx_b = CalcitLocal::track_sym(&Arc::from("b"));

  let local = |name: &str, idx: u16| TypedExpr::new(num_ty(), TypedExprKind::Local { sym: Arc::from(name), idx });
  let bin_proc = |proc: CalcitProc, ty: Arc<CalcitTypeAnnotation>, lhs: TypedExpr, rhs: TypedExpr| {
    TypedExpr::new(
      ty,
      TypedExprKind::CallProc {
        proc,
        args: vec![lhs, rhs],
      },
    )
  };

  let program = TypedProgram::default();
  let mut evaluator = TypedIrEvaluator::new(&program);
  let ns: Arc<str> = Arc::from("demo.scalar");
  let stack = CallStackList::default();

  // Nested: (if (&= (&number:rem (&+ (* a 3) b) 4) 0) 100 200)
  // Using `If` forces `cond` through `eval_operand_in_frame`.
  let cond_expr = bin_proc(
    CalcitProc::NativeEquals,
    bool_ty(),
    bin_proc(
      CalcitProc::NativeNumberRem,
      num_ty(),
      bin_proc(
        CalcitProc::NativeAdd,
        num_ty(),
        bin_proc(CalcitProc::NativeMultiply, num_ty(), local("a", idx_a), num_lit(3.0)),
        local("b", idx_b),
      ),
      num_lit(4.0),
    ),
    num_lit(0.0),
  );
  let if_expr = TypedExpr::new(
    num_ty(),
    TypedExprKind::If {
      cond: Box::new(cond_expr),
      then_branch: Box::new(num_lit(100.0)),
      else_branch: Box::new(num_lit(200.0)),
    },
  );

  // a = 2, b = 2 => (2*3 + 2) % 4 = 8 % 4 = 0 => 100
  let mut scope = CalcitScope::default();
  scope.insert_mut(idx_a, Calcit::Number(2.0));
  scope.insert_mut(idx_b, Calcit::Number(2.0));
  assert_eq!(evaluator.eval_expr(&if_expr, &scope, &ns, &stack).unwrap(), Calcit::Number(100.0));

  // a = 2, b = 3 => (2*3 + 3) % 4 = 9 % 4 = 1 => 200
  scope.insert_mut(idx_b, Calcit::Number(3.0));
  assert_eq!(evaluator.eval_expr(&if_expr, &scope, &ns, &stack).unwrap(), Calcit::Number(200.0));

  // NaN == NaN must be true in Calcit (`number_value_eq`)
  let nan_eq_if = TypedExpr::new(
    num_ty(),
    TypedExprKind::If {
      cond: Box::new(bin_proc(
        CalcitProc::NativeEquals,
        bool_ty(),
        bin_proc(CalcitProc::NativeDivide, num_ty(), num_lit(0.0), num_lit(0.0)),
        bin_proc(CalcitProc::NativeDivide, num_ty(), num_lit(0.0), num_lit(0.0)),
      )),
      then_branch: Box::new(num_lit(1.0)),
      else_branch: Box::new(num_lit(0.0)),
    },
  );
  assert_eq!(
    evaluator.eval_expr(&nan_eq_if, &CalcitScope::default(), &ns, &stack).unwrap(),
    Calcit::Number(1.0)
  );

  // rem by zero inside `eval_operand_in_frame` must fall back and return a Type error
  let rem_zero_if = TypedExpr::new(
    num_ty(),
    TypedExprKind::If {
      cond: Box::new(bin_proc(
        CalcitProc::NativeEquals,
        bool_ty(),
        bin_proc(CalcitProc::NativeNumberRem, num_ty(), num_lit(10.0), num_lit(0.0)),
        num_lit(0.0),
      )),
      then_branch: Box::new(num_lit(1.0)),
      else_branch: Box::new(num_lit(0.0)),
    },
  );
  let err = evaluator
    .eval_expr(&rem_zero_if, &CalcitScope::default(), &ns, &stack)
    .expect_err("rem by zero must fail");
  assert_eq!(err.kind, CalcitErrKind::Type);

  // non-integer rem inside `eval_operand_in_frame` must fall back and return a Type error
  let rem_frac_if = TypedExpr::new(
    num_ty(),
    TypedExprKind::If {
      cond: Box::new(bin_proc(
        CalcitProc::NativeEquals,
        bool_ty(),
        bin_proc(CalcitProc::NativeNumberRem, num_ty(), num_lit(8.5), num_lit(3.0)),
        num_lit(0.0),
      )),
      then_branch: Box::new(num_lit(1.0)),
      else_branch: Box::new(num_lit(0.0)),
    },
  );
  let err = evaluator
    .eval_expr(&rem_frac_if, &CalcitScope::default(), &ns, &stack)
    .expect_err("fractional rem must fail");
  assert_eq!(err.kind, CalcitErrKind::Type);

  // Non-Number NativeEquals in `eval_operand_in_frame` falls back cleanly
  let str_eq_if = TypedExpr::new(
    num_ty(),
    TypedExprKind::If {
      cond: Box::new(bin_proc(
        CalcitProc::NativeEquals,
        bool_ty(),
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("ok")))),
        TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from("ok")))),
      )),
      then_branch: Box::new(num_lit(42.0)),
      else_branch: Box::new(num_lit(0.0)),
    },
  );
  assert_eq!(
    evaluator.eval_expr(&str_eq_if, &CalcitScope::default(), &ns, &stack).unwrap(),
    Calcit::Number(42.0)
  );
}

#[test]
fn eval_direct_fixed_arity_fast_path_without_stack_and_with_stack() {
  struct UsingStackGuard(bool);
  impl Drop for UsingStackGuard {
    fn drop(&mut self) {
      crate::call_stack::set_using_stack(self.0);
    }
  }

  let _program_guard = program::lock_program_test_state();
  let _stack_guard = UsingStackGuard(crate::call_stack::using_stack());

  let ns: Arc<str> = Arc::from("demo.direct");
  let idx_a = CalcitLocal::track_sym(&Arc::from("a"));
  let idx_b = CalcitLocal::track_sym(&Arc::from("b"));
  let idx_c = CalcitLocal::track_sym(&Arc::from("c"));
  let idx_d = CalcitLocal::track_sym(&Arc::from("d"));
  let idx_n = CalcitLocal::track_sym(&Arc::from("n"));

  let local = |name: &str, idx: u16| TypedExpr::new(num_ty(), TypedExprKind::Local { sym: Arc::from(name), idx });
  let add = |lhs: TypedExpr, rhs: TypedExpr| {
    TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![lhs, rhs],
      },
    )
  };

  // f0() -> 7
  let f0 = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![num_lit(7.0)],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  // f4(a, b, c, d) -> a + b + c + d
  let f4 = TypedFn {
    params: vec![
      test_param("a", idx_a, num_ty()),
      test_param("b", idx_b, num_ty()),
      test_param("c", idx_c, num_ty()),
      test_param("d", idx_d, num_ty()),
    ],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![add(
      add(local("a", idx_a), local("b", idx_b)),
      add(local("c", idx_c), local("d", idx_d)),
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  // sum_down(n) -> if n <= 0 { f0() } else { n + sum_down(n - 1) }
  let sum_down = TypedFn {
    params: vec![test_param("n", idx_n, num_ty())],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          bool_ty(),
          TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("<="),
            args: vec![local("n", idx_n), num_lit(0.0)],
          },
        )),
        then_branch: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::CallDirect {
            callee_ns: ns.clone(),
            callee_def: Arc::from("f0"),
            args: vec![],
          },
        )),
        else_branch: Box::new(add(
          local("n", idx_n),
          TypedExpr::new(
            num_ty(),
            TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("sum-down"),
              args: vec![TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeMinus,
                  args: vec![local("n", idx_n), num_lit(1.0)],
                },
              )],
            },
          ),
        )),
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  // main() -> f4(sum-down(10), 1, 2, 3) = (55 + 7) + 1 + 2 + 3 = 68
  let main_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("f4"),
        args: vec![
          TypedExpr::new(
            num_ty(),
            TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("sum-down"),
              args: vec![num_lit(10.0)],
            },
          ),
          num_lit(1.0),
          num_lit(2.0),
          num_lit(3.0),
        ],
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  // boom(n) -> rem(n, 0) to verify stack capture when `using_stack()` is true
  let boom = TypedFn {
    params: vec![test_param("n", idx_n, num_ty())],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeNumberRem,
        args: vec![local("n", idx_n), num_lit(0.0)],
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let call_boom = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: num_ty(),
    body: vec![TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: ns.clone(),
        callee_def: Arc::from("boom"),
        args: vec![num_lit(5.0)],
      },
    )],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };

  let mut defs = BTreeMap::new();
  for (name, func) in [
    ("f0", f0),
    ("f4", f4),
    ("sum-down", sum_down),
    ("main", main_fn),
    ("boom", boom),
    ("call-boom", call_boom),
  ] {
    defs.insert(
      Arc::from(name),
      TypedDef {
        ns: ns.clone(),
        name: Arc::from(name),
        schema: num_ty(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(func),
      },
    );
  }
  let mut modules = BTreeMap::new();
  modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
  let program = TypedProgram {
    modules,
    ..TypedProgram::default()
  };
  let stack = CallStackList::default();
  let mut evaluator = TypedIrEvaluator::new(&program);

  // Fast path with `using_stack() == false`
  crate::call_stack::set_using_stack(false);
  assert_eq!(
    evaluator.eval_entry("demo.direct", "main", &[], &stack).unwrap(),
    Calcit::Number(68.0)
  );
  let err_no_stack = evaluator
    .eval_entry("demo.direct", "call-boom", &[], &stack)
    .expect_err("boom should fail without stack");
  assert_eq!(err_no_stack.kind, CalcitErrKind::Type);
  assert!(err_no_stack.stack.is_empty());

  // Full stack-trace path with `using_stack() == true`
  crate::call_stack::set_using_stack(true);
  assert_eq!(
    evaluator.eval_entry("demo.direct", "main", &[], &stack).unwrap(),
    Calcit::Number(68.0)
  );
  let err_with_stack = evaluator
    .eval_entry("demo.direct", "call-boom", &[], &stack)
    .expect_err("boom should fail with stack");
  assert_eq!(err_with_stack.kind, CalcitErrKind::Type);
  assert!(
    !err_with_stack.stack.is_empty(),
    "expected captured stack frames when using_stack() is true"
  );
}

#[test]
fn fast_paths_for_list_assoc_append_trait_call_and_number_expr_struct_list_get_or() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.hot/main!) (:reload-fn |demo.hot/main!)
  :files $ {}
    |demo.hot $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.hot
      :defs $ {}
        |Point $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
        |test-list-assoc-append $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-list-assoc-append ()
            let
                base $ [] 10 20 30
                updated $ .assoc base 1 99
                appended $ .append (.append ([] ) 1) 2
              .append updated (.get-or appended 1 0)
        |test-list-assoc-oob-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-list-assoc-oob-err ()
            .assoc ([] 10 20) 5 99
        |test-list-assoc-frac-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-list-assoc-frac-err ()
            .assoc ([] 10 20) 0.5 99
        |test-trait-call-get-nth $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-trait-call-get-nth ()
            let
                m $ {} (:a 11) (:b 22)
                xs $ [] 33 44 55
                buf $ &buffer 7 88 250
              []
                .unwrap-or (&trait-call Lookup :get m :a) -1
                .unwrap-or (&trait-call Lookup :get m :missing) -2
                .unwrap-or (&trait-call Lookup :get xs 2) -3
                .unwrap-or (&trait-call Lookup :get xs -1) -4
                .unwrap-or (&trait-call Lookup :get xs 9) -5
                .unwrap-or (&trait-call Sequence :nth xs 1) -6
                .unwrap-or (&trait-call Sequence :nth xs 9) -7
                .unwrap-or (&trait-call Lookup :get buf 1) -8
                .unwrap-or (&trait-call Lookup :get buf 9) -9
                .unwrap-or (&trait-call Lookup :get buf 0.5) -10
        |test-trait-call-list-frac-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (Option Number))
          :code $ quote $ defn test-trait-call-list-frac-err ()
            &trait-call Lookup :get ([] 10 20) 0.5
        |test-number-expr-struct-and-list-get-or $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-number-expr-struct-and-list-get-or ()
            let
                p $ Point :x 12 :y 30
                xs $ [] 5 15 25
                sum-struct $ + (:x p) (:y p)
                diff-struct $ - (:y p) (:x p)
                sum-get-or $ + (.get-or xs 1 0) (.get-or xs 99 7)
                neg-oob $ + (.get-or xs -1 100) (.get-or xs 0 0)
                cmp-flag $ if (< (:x p) (.get-or xs 2 0)) 1 0
              [] sum-struct diff-struct sum-get-or neg-oob cmp-flag
        |test-number-expr-list-get-or-frac-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-number-expr-list-get-or-frac-err ()
            let
                xs $ [] 10 20
              + (.get-or xs 0.5 9) 1
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn main! () (test-number-expr-struct-and-list-get-or)
"#;
  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<hot-paths-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  for def in [
    "Point",
    "test-list-assoc-append",
    "test-list-assoc-oob-err",
    "test-list-assoc-frac-err",
    "test-trait-call-get-nth",
    "test-trait-call-list-frac-err",
    "test-number-expr-struct-and-list-get-or",
    "test-number-expr-list-get-or-frac-err",
    "main!",
  ] {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.hot", def, &warnings, &stack)
      .unwrap_or_else(|e| panic!("preprocess demo.hot/{def} failed: {e}"));
  }

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.hot".to_owned()]);
  let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let (_report, lint_errs) = crate::typed_ir_lint::lint_typed_program(&typed);
  assert!(lint_errs.is_empty(), "CoreLint failed: {lint_errs:?}");

  let mut evaluator = TypedIrEvaluator::new(&typed);

  // 1. List `.assoc` and `.append` fast paths
  assert_eq!(
    evaluator
      .eval_entry("demo.hot", "test-list-assoc-append", &[], &stack)
      .expect("test-list-assoc-append"),
    Calcit::from(vec![
      Calcit::Number(10.0),
      Calcit::Number(99.0),
      Calcit::Number(30.0),
      Calcit::Number(2.0),
    ])
  );
  let oob_err = evaluator
    .eval_entry("demo.hot", "test-list-assoc-oob-err", &[], &stack)
    .expect_err("out-of-bounds list .assoc must error");
  assert_eq!(oob_err.kind, CalcitErrKind::Unexpected);
  let frac_assoc_err = evaluator
    .eval_entry("demo.hot", "test-list-assoc-frac-err", &[], &stack)
    .expect_err("fractional list .assoc must error");
  assert_eq!(frac_assoc_err.kind, CalcitErrKind::Type);

  // 2. TraitCall `Lookup :get` and `Sequence :nth` fast paths
  assert_eq!(
    evaluator
      .eval_entry("demo.hot", "test-trait-call-get-nth", &[], &stack)
      .expect("test-trait-call-get-nth"),
    Calcit::from(vec![
      Calcit::Number(11.0),
      Calcit::Number(-2.0),
      Calcit::Number(55.0),
      Calcit::Number(-4.0),
      Calcit::Number(-5.0),
      Calcit::Number(44.0),
      Calcit::Number(-7.0),
      Calcit::Number(88.0),
      Calcit::Number(-9.0),
      Calcit::Number(-10.0),
    ])
  );
  let frac_trait_err = evaluator
    .eval_entry("demo.hot", "test-trait-call-list-frac-err", &[], &stack)
    .expect_err("fractional in-range list Lookup :get must error");
  assert_eq!(frac_trait_err.kind, CalcitErrKind::Type);

  // 3. `try_eval_number_expr` for `StructFieldGet` and List `.get-or`
  assert_eq!(
    evaluator
      .eval_entry("demo.hot", "test-number-expr-struct-and-list-get-or", &[], &stack)
      .expect("test-number-expr-struct-and-list-get-or"),
    Calcit::from(vec![
      Calcit::Number(42.0),
      Calcit::Number(18.0),
      Calcit::Number(22.0),
      Calcit::Number(105.0),
      Calcit::Number(1.0),
    ])
  );
  let frac_num_err = evaluator
    .eval_entry("demo.hot", "test-number-expr-list-get-or-frac-err", &[], &stack)
    .expect_err("fractional in-range list .get-or inside arithmetic must error");
  assert_eq!(frac_num_err.kind, CalcitErrKind::Type);
}

#[test]
fn fast_paths_for_trait_calls_and_fused_lookup_unwrap_or() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("embedded core");
  let app_cirru = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.opt5/main!) (:reload-fn |demo.opt5/main!)
  :files $ {}
    |demo.opt5 $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.opt5
      :defs $ {}
        |CustomCount $ %{} :CodeEntry (:doc |)
          :code $ quote $ deftrait CustomCount
            .count $ Fn Self $ -> Number
        |BoxedNum $ %{} :CodeEntry (:doc |)
          :code $ quote $ defstruct BoxedNum (:v Number) (:impls CustomCount)
        |BoxedNumCustomCount $ %{} :CodeEntry (:doc |)
          :code $ quote $ defimpl BoxedNum CustomCount
            .count $ fn (self) (+ (:v self) 100)
        |test-trait-call-zero-arg $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-trait-call-zero-arg ()
            let
                xs $ [] 10 20 30
                empty-xs $ []
                m $ {} (:a 1) (:b 2)
                empty-m $ {}
                s $ #{} :x :y
                empty-s $ #{}
                txt |你好😀
                empty-txt |
                buf $ &buffer 1 2 3 4
                empty-buf $ &buffer
                b $ BoxedNum :v 7
              []
                &trait-call Countable :count xs
                &trait-call Len :len xs
                if (&trait-call EmptyCheck :empty? xs) 1 0
                if (&trait-call EmptyCheck :empty? empty-xs) 1 0
                &trait-call Countable :count m
                &trait-call Len :len m
                if (&trait-call EmptyCheck :empty? empty-m) 1 0
                &trait-call Countable :count s
                &trait-call Len :len s
                if (&trait-call EmptyCheck :empty? empty-s) 1 0
                &trait-call Countable :count txt
                &trait-call Len :len txt
                if (&trait-call EmptyCheck :empty? txt) 1 0
                if (&trait-call EmptyCheck :empty? empty-txt) 1 0
                &trait-call Countable :count buf
                &trait-call Len :len buf
                if (&trait-call EmptyCheck :empty? buf) 1 0
                if (&trait-call EmptyCheck :empty? empty-buf) 1 0
                &trait-call CustomCount :count b
        |test-trait-call-one-and-two-arg $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-trait-call-one-and-two-arg ()
            let
                xs $ [] 10 20 30
                xs-assoc $ &trait-call Associable :assoc xs 1 99
                xs-dissoc $ &trait-call Dissociable :dissoc xs-assoc 0
                m $ {} (:a 1) (:b 2)
                m-assoc $ &trait-call Associable :assoc m :c 3
                m-dissoc $ &trait-call Dissociable :dissoc m-assoc :a
                s $ #{} 5 6
                s2 $ .exclude (.include s 7) 5
              []
                .unwrap-or (.get xs-assoc 1) -1
                .len xs-dissoc
                .unwrap-or (.get xs-dissoc 0) -1
                .unwrap-or (.get m-assoc :c) -1
                if (&trait-call ContainsKey :contains? m-dissoc :a) 1 0
                if (&trait-call ContainsKey :contains? m-dissoc :b) 1 0
                if (&trait-call ContainsKey :contains? s2 7) 1 0
                if (&trait-call Searchable :includes? s2 5) 1 0
                if (&trait-call Searchable :includes? s2 6) 1 0
                if (&trait-call Searchable :includes? xs 20) 1 0
                if (&trait-call Searchable :includes? xs 404) 1 0
                .len (.dissoc m-assoc :b)
        |test-trait-call-list-assoc-oob $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-trait-call-list-assoc-oob ()
            &trait-call Associable :assoc ([] 1 2) 5 99
        |test-trait-call-list-assoc-frac $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-trait-call-list-assoc-frac ()
            &trait-call Associable :assoc ([] 1 2) 0.5 99
        |test-fused-unwrap-or-collections $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-fused-unwrap-or-collections ()
            let
                xs $ [] 10 20 30
                m $ {} (:a 11) (:b 22)
                buf $ &buffer 7 88 250
              []
                + (.unwrap-or (.get xs 1) 0) (.unwrap-or (.get xs 99) 5)
                + (.unwrap-or (.get xs -1) 3) (.unwrap-or (nth xs 2) 0)
                + (.unwrap-or (get xs 0) 0) (.unwrap-or (nth xs 9) 4)
                + (option:unwrap-or (.get xs 1) 0) (option:unwrap-or (.get buf 2) 0)
                + (.unwrap-or (&buffer:get buf 1) 0) (.unwrap-or (buffer:get buf 9) 6)
                + (.unwrap-or (&buffer:get buf -1) 8) (.unwrap-or (&buffer:get buf 0.5) 9)
                .unwrap-or (.get m :a) -1
                .unwrap-or (.get m :missing) -2
                .unwrap-or (&map:get m :b) -3
                option:unwrap-or (&map:get m :none) -4
                .unwrap-or (&trait-call Lookup :get xs 2) -5
                .unwrap-or (&trait-call Sequence :nth xs -2) -6
                .unwrap-or (&trait-call Lookup :get buf 0) -7
        |test-fused-unwrap-or-list-frac-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-fused-unwrap-or-list-frac-err ()
            let
                xs $ [] 10 20
              .unwrap-or (.get xs 0.5) 9
        |test-fused-unwrap-or-arith-list-frac-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-fused-unwrap-or-arith-list-frac-err ()
            let
                xs $ [] 10 20
              + (.unwrap-or (.get xs 0.5) 9) 1
        |test-fused-unwrap-or-eager-fallback $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-fused-unwrap-or-eager-fallback ()
            let
                xs $ [] 10 20
                m $ {} (:k 30)
                buf $ &buffer 40
                hits $ ref 0
                bump $ fn ()
                  reset! hits (+ @hits 1)
                  , 999
                v1 $ .unwrap-or (.get xs 1) (bump)
                v2 $ .unwrap-or (.get m :k) (bump)
                v3 $ .unwrap-or (&buffer:get buf 0) (bump)
                v4 $ option:unwrap-or (.get xs 9) (bump)
              [] v1 v2 v3 v4 @hits
        |test-native-list-nth-option-not-falsely-fused $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-native-list-nth-option-not-falsely-fused ()
            let
                opts $ [] (Some 42) None
              []
                .unwrap-or (&list:nth opts 0) -1
                .unwrap-or (&list:nth opts 1) -2
        |test-native-list-nth-oob-still-traps $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-native-list-nth-oob-still-traps ()
            let
                opts $ [] (Some 42)
              .unwrap-or (&list:nth opts 5) -1
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn main! () (test-fused-unwrap-or-collections)
"#;
  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<opt5-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  for def in [
    "CustomCount",
    "BoxedNum",
    "BoxedNumCustomCount",
    "test-trait-call-zero-arg",
    "test-trait-call-one-and-two-arg",
    "test-trait-call-list-assoc-oob",
    "test-trait-call-list-assoc-frac",
    "test-fused-unwrap-or-collections",
    "test-fused-unwrap-or-list-frac-err",
    "test-fused-unwrap-or-arith-list-frac-err",
    "test-fused-unwrap-or-eager-fallback",
    "test-native-list-nth-option-not-falsely-fused",
    "test-native-list-nth-oob-still-traps",
    "main!",
  ] {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.opt5", def, &warnings, &stack)
      .unwrap_or_else(|e| panic!("preprocess demo.opt5/{def} failed: {e}"));
  }

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.opt5".to_owned()]);
  let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let (_report, lint_errs) = crate::typed_ir_lint::lint_typed_program(&typed);
  assert!(lint_errs.is_empty(), "CoreLint failed: {lint_errs:?}");

  let mut evaluator = TypedIrEvaluator::new(&typed);

  // 1. 0-arg TraitCall fast paths (Countable / Len / EmptyCheck + custom trait not hijacked)
  assert_eq!(
    evaluator
      .eval_entry("demo.opt5", "test-trait-call-zero-arg", &[], &stack)
      .expect("test-trait-call-zero-arg"),
    Calcit::from(vec![
      Calcit::Number(3.0),
      Calcit::Number(3.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(2.0),
      Calcit::Number(2.0),
      Calcit::Number(1.0),
      Calcit::Number(2.0),
      Calcit::Number(2.0),
      Calcit::Number(1.0),
      Calcit::Number(3.0), // Unicode scalar count for "你好😀"
      Calcit::Number(3.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(4.0),
      Calcit::Number(4.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(107.0), // CustomCount :count not hijacked
    ])
  );

  // 2. 1-arg & 2-arg TraitCall fast paths (Associable / Dissociable / ContainsKey / Searchable)
  assert_eq!(
    evaluator
      .eval_entry("demo.opt5", "test-trait-call-one-and-two-arg", &[], &stack)
      .expect("test-trait-call-one-and-two-arg"),
    Calcit::from(vec![
      Calcit::Number(99.0),
      Calcit::Number(2.0),
      Calcit::Number(99.0),
      Calcit::Number(3.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(1.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(1.0),
      Calcit::Number(0.0),
      Calcit::Number(2.0),
    ])
  );
  let assoc_oob_err = evaluator
    .eval_entry("demo.opt5", "test-trait-call-list-assoc-oob", &[], &stack)
    .expect_err("OOB Associable :assoc on List must error");
  assert_eq!(assoc_oob_err.kind, CalcitErrKind::Unexpected);
  let assoc_frac_err = evaluator
    .eval_entry("demo.opt5", "test-trait-call-list-assoc-frac", &[], &stack)
    .expect_err("fractional Associable :assoc on List must error");
  assert_eq!(assoc_frac_err.kind, CalcitErrKind::Type);

  // 3. Fused `.unwrap-or` / `option:unwrap-or` on List, Map, and Buffer (both arithmetic & general)
  assert_eq!(
    evaluator
      .eval_entry("demo.opt5", "test-fused-unwrap-or-collections", &[], &stack)
      .expect("test-fused-unwrap-or-collections"),
    Calcit::from(vec![
      Calcit::Number(25.0),
      Calcit::Number(33.0),
      Calcit::Number(14.0),
      Calcit::Number(270.0),
      Calcit::Number(94.0),
      Calcit::Number(17.0),
      Calcit::Number(11.0),
      Calcit::Number(-2.0),
      Calcit::Number(22.0),
      Calcit::Number(-4.0),
      Calcit::Number(30.0),
      Calcit::Number(-6.0),
      Calcit::Number(7.0),
    ])
  );

  // 4. Fractional in-bounds List index error preservation (standalone & inside arithmetic)
  let frac_standalone = evaluator
    .eval_entry("demo.opt5", "test-fused-unwrap-or-list-frac-err", &[], &stack)
    .expect_err("fractional List .get inside .unwrap-or must error");
  assert_eq!(frac_standalone.kind, CalcitErrKind::Type);
  let frac_arith = evaluator
    .eval_entry("demo.opt5", "test-fused-unwrap-or-arith-list-frac-err", &[], &stack)
    .expect_err("fractional List .get inside arithmetic .unwrap-or must error");
  assert_eq!(frac_arith.kind, CalcitErrKind::Type);

  // 5. Eager fallback side-effect preservation
  assert_eq!(
    evaluator
      .eval_entry("demo.opt5", "test-fused-unwrap-or-eager-fallback", &[], &stack)
      .expect("test-fused-unwrap-or-eager-fallback"),
    Calcit::from(vec![
      Calcit::Number(20.0),
      Calcit::Number(30.0),
      Calcit::Number(40.0),
      Calcit::Number(999.0),
      Calcit::Number(4.0), // all 4 fallback calls executed eagerly
    ])
  );

  // 6. `&list:nth` (`NativeListNth`) returns element directly and traps OOB; must not be fused
  assert_eq!(
    evaluator
      .eval_entry("demo.opt5", "test-native-list-nth-option-not-falsely-fused", &[], &stack)
      .expect("test-native-list-nth-option-not-falsely-fused"),
    Calcit::from(vec![Calcit::Number(42.0), Calcit::Number(-2.0)])
  );
  let nth_oob = evaluator
    .eval_entry("demo.opt5", "test-native-list-nth-oob-still-traps", &[], &stack)
    .expect_err("OOB &list:nth inside .unwrap-or must still trap");
  assert_eq!(nth_oob.kind, CalcitErrKind::Type);
}

#[test]
fn last_use_move_immutability_and_fused_map_list_unwrap_or() {
  let _guard = program::lock_program_test_state();
  let core = crate::load_core_snapshot().expect("core snapshot");
  let app_cirru = r#"
{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.p4hot/main!) (:reload-fn |demo.p4hot/main!)
  :files $ {}
    |demo.p4hot $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.p4hot
      :defs $ {}
        |Point $ %{} :CodeEntry (:doc |)
          :schema $ quote StructDef
          :code $ quote $ defstruct Point (:x Number) (:y Number)
        |grow-list $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) Number (-> (List Number))
          :code $ quote $ defn grow-list (base n)
            loop
                i 0
                acc base
              if (>= i n) acc
                recur (+ i 1) (.append acc (+ i 100))
        |update-map $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (Map Number Number) Number (-> (Map Number Number))
          :code $ quote $ defn update-map (base n)
            loop
                i 0
                acc base
              if (>= i n) acc
                recur (+ i 1) (.assoc acc i (* i 10))
        |step-point $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Point Number (-> Point)
          :code $ quote $ defn step-point (p n)
            loop
                i 0
                cur p
              if (>= i n) cur
                recur (+ i 1)
                  assoc (assoc cur :x (+ (:x cur) 1)) :y (+ (:y cur) 2)
        |test-zero-iter-recur $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-zero-iter-recur ()
            let
                orig-xs $ [] 10 20
                same-xs $ grow-list orig-xs 0
                grown-xs $ grow-list orig-xs 3
                orig-m $ {} (0 99)
                same-m $ update-map orig-m 0
                updated-m $ update-map orig-m 3
                orig-p $ Point :x 1 :y 2
                same-p $ step-point orig-p 0
                moved-p $ step-point orig-p 4
              []
                .len orig-xs
                .len same-xs
                .len grown-xs
                .unwrap-or (.get grown-xs 4) -1
                .unwrap-or (.get orig-m 0) -1
                .unwrap-or (.get same-m 0) -1
                .unwrap-or (.get updated-m 0) -1
                .unwrap-or (.get updated-m 2) -1
                :x orig-p
                :x same-p
                :x moved-p
                :y moved-p
        |test-shared-pair-aliasing $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-shared-pair-aliasing ()
            let
                b0 $ [] 1 2 3
                pair $ [] b0 b0
                first-list $ .unwrap-or (.get pair 0) ([] 0)
                second-list $ .unwrap-or (.get pair 1) ([] 0)
                mutated $ .assoc (.append first-list 4) 0 99
              []
                .unwrap-or (.get b0 0) -1
                .len b0
                .unwrap-or (.get second-list 0) -1
                .len second-list
                .unwrap-or (.get mutated 0) -1
                .unwrap-or (.get mutated 3) -1
                .len mutated
        |test-if-branch-aliasing $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn Bool (-> (List Number))
          :code $ quote $ defn test-if-branch-aliasing (flag)
            let
                xs $ [] 5 6 7
                branch-res $ if (and flag (> (.len xs) 2))
                  .assoc xs 0 50
                  .append xs 8
              []
                .unwrap-or (.get xs 0) -1
                .len xs
                .unwrap-or (.get branch-res 0) -1
                .len branch-res
        |test-closure-capture-immutability $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-closure-capture-immutability ()
            let
                xs $ [] 10 20
                snap $ fn ()
                  + (.len xs) (.unwrap-or (.get xs 0) -1)
                grown $ loop
                    i 0
                    acc xs
                  if (>= i 3) acc
                    recur (+ i 1) (.assoc (.append acc i) 0 (+ 100 i))
              []
                snap
                .len grown
                .unwrap-or (.get grown 0) -1
                .unwrap-or (.get grown 4) -1
        |test-try-catch-preserves-outer-local $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-try-catch-preserves-outer-local ()
            let
                xs $ [] 7 8 9
                recovered $ try
                  do
                    let
                        bad $ .assoc xs 99 0
                      .len bad
                  fn (err)
                    + (.len xs) (.unwrap-or (.get xs 1) -1)
              [] recovered (.len xs) (.unwrap-or (.get xs 0) -1)
        |test-lexical-shadowing-slots $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-lexical-shadowing-slots ()
            let
                x $ [] 1 2
                inner $ let
                    x $ .append x 3
                  .len x
              [] inner (.len x) (.unwrap-or (.get x 1) -1)
        |test-fused-unwrap-or-full-parity $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-fused-unwrap-or-full-parity ()
            let
                xs $ [] 10 20 30
                m $ {} (:a 100) (:b 200)
                m-num $ {} (7 700)
                k-hit :a
                k-miss :z
                k-num 7
              []
                .unwrap-or (.get xs 0) -1
                .unwrap-or (.get xs 2) -1
                .unwrap-or (.get xs 3) -2
                .unwrap-or (.get xs -1) -3
                .unwrap-or (.get xs -0.5) -4
                .unwrap-or (.get xs 9.5) -5
                + (.unwrap-or (.get xs 1) 0) (.unwrap-or (.get xs 99) 5)
                + (.unwrap-or (.get m k-hit) 0) (.unwrap-or (.get m k-miss) 9)
                + (.unwrap-or (.get m :b) 0) (.unwrap-or (.get m-num k-num) 0)
                .unwrap-or (.get m :missing) -6
                .unwrap-or (&map:get m :b) -7
                .unwrap-or (&map:get m :nope) -8
        |test-fused-unwrap-or-frac-inbounds-err $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn test-fused-unwrap-or-frac-inbounds-err ()
            let
                xs $ [] 10 20 30
              .unwrap-or (.get xs 1.5) -1
        |test-native-collection-procs-fast-paths $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn test-native-collection-procs-fast-paths ()
            let
                xs $ loop
                    i 0
                    acc $ []
                  if (>= i 4) acc
                    recur (+ i 1) (&list:append acc (* i 10))
                xs2 $ &list:dissoc (&list:assoc xs 1 99) 3
                m $ loop
                    i 0
                    acc $ {}
                  if (>= i 3) acc
                    recur (+ i 1) (&map:assoc acc i (+ i 10))
                m2 $ &map:dissoc m 1
                s $ #{} 1 2 3
              []
                &list:count xs2
                &list:nth xs2 1
                if (&list:empty? xs2) 1 0
                &map:count m2
                if (&map:contains? m2 1) 1 0
                if (&map:contains? m2 2) 1 0
                .unwrap-or (&map:get m2 2) -1
                if (&map:empty? m2) 1 0
                &set:count s
                if (&set:includes? s 2) 1 0
                if (&set:empty? s) 1 0
        |main! $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> (List Number))
          :code $ quote $ defn main! () (test-zero-iter-recur)
"#;

  let edn = cirru_edn::parse(app_cirru).expect("parse snapshot");
  let snap = crate::snapshot::load_snapshot_data(&edn, "<p4hot-test>").expect("load snapshot");
  let mut data = program::extract_program_data(&core).expect("core program");
  data.extend(program::extract_program_data(&snap).expect("app program"));
  *program::PROGRAM_CODE_DATA.write().expect("program lock") = data;

  let warnings = std::cell::RefCell::new(Vec::new());
  let stack = CallStackList::default();
  for def in [
    "Point",
    "grow-list",
    "update-map",
    "step-point",
    "test-zero-iter-recur",
    "test-shared-pair-aliasing",
    "test-if-branch-aliasing",
    "test-closure-capture-immutability",
    "test-try-catch-preserves-outer-local",
    "test-lexical-shadowing-slots",
    "test-fused-unwrap-or-full-parity",
    "test-fused-unwrap-or-frac-inbounds-err",
    "test-native-collection-procs-fast-paths",
    "main!",
  ] {
    crate::runner::preprocess::ensure_ns_def_compiled("demo.p4hot", def, &warnings, &stack)
      .unwrap_or_else(|e| panic!("preprocess demo.p4hot/{def} failed: {e}"));
  }

  let compiled = program::clone_reachable_compiled_program_snapshot().expect("compiled program");
  let target_ns = HashSet::from(["demo.p4hot".to_owned()]);
  let typed = crate::typed_ir::lower_compiled_program(&compiled, Some(&target_ns)).expect("lower typed program");
  let (_report, lint_errs) = crate::typed_ir_lint::lint_typed_program(&typed);
  assert!(lint_errs.is_empty(), "CoreLint failed: {lint_errs:?}");

  let mut evaluator = TypedIrEvaluator::new(&typed);

  // 1. 0-iteration and multi-iteration recur caller immutability (List, Map, Struct)
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-zero-iter-recur", &[], &stack)
      .expect("test-zero-iter-recur"),
    Calcit::from(vec![
      Calcit::Number(2.0),
      Calcit::Number(2.0),
      Calcit::Number(5.0),
      Calcit::Number(102.0),
      Calcit::Number(99.0),
      Calcit::Number(99.0),
      Calcit::Number(0.0),
      Calcit::Number(20.0),
      Calcit::Number(1.0),
      Calcit::Number(1.0),
      Calcit::Number(5.0),
      Calcit::Number(10.0),
    ])
  );

  // 2. Shared [b0, b0] aliasing
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-shared-pair-aliasing", &[], &stack)
      .expect("test-shared-pair-aliasing"),
    Calcit::from(vec![
      Calcit::Number(1.0),
      Calcit::Number(3.0),
      Calcit::Number(1.0),
      Calcit::Number(3.0),
      Calcit::Number(99.0),
      Calcit::Number(4.0),
      Calcit::Number(4.0),
    ])
  );

  // 3. If-branch aliasing (both true and false branches)
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-if-branch-aliasing", &[Calcit::Bool(true)], &stack)
      .expect("test-if-branch-aliasing true"),
    Calcit::from(vec![
      Calcit::Number(5.0),
      Calcit::Number(3.0),
      Calcit::Number(50.0),
      Calcit::Number(3.0),
    ])
  );
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-if-branch-aliasing", &[Calcit::Bool(false)], &stack)
      .expect("test-if-branch-aliasing false"),
    Calcit::from(vec![
      Calcit::Number(5.0),
      Calcit::Number(3.0),
      Calcit::Number(5.0),
      Calcit::Number(4.0),
    ])
  );

  // 4. Escaping closure capture immutability across subsequent recur mutation
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-closure-capture-immutability", &[], &stack)
      .expect("test-closure-capture-immutability"),
    Calcit::from(vec![
      Calcit::Number(12.0), // captured xs had len=2, xs[0]=10
      Calcit::Number(5.0),
      Calcit::Number(102.0),
      Calcit::Number(2.0),
    ])
  );

  // 5. Try-catch preserves outer local when try body errors
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-try-catch-preserves-outer-local", &[], &stack)
      .expect("test-try-catch-preserves-outer-local"),
    Calcit::from(vec![Calcit::Number(11.0), Calcit::Number(3.0), Calcit::Number(7.0)])
  );

  // 6. Lexical shadowing save/restore with O(1) slots
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-lexical-shadowing-slots", &[], &stack)
      .expect("test-lexical-shadowing-slots"),
    Calcit::from(vec![Calcit::Number(3.0), Calcit::Number(2.0), Calcit::Number(2.0)])
  );

  // 7. Fused .unwrap-or (.get xs i) fallback parity on List (in-bounds, OOB, negative, fractional) and Map (hit/miss)
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-fused-unwrap-or-full-parity", &[], &stack)
      .expect("test-fused-unwrap-or-full-parity"),
    Calcit::from(vec![
      Calcit::Number(10.0),
      Calcit::Number(30.0),
      Calcit::Number(-2.0),
      Calcit::Number(-3.0),
      Calcit::Number(-4.0),
      Calcit::Number(-5.0),
      Calcit::Number(25.0),
      Calcit::Number(109.0),
      Calcit::Number(900.0),
      Calcit::Number(-6.0),
      Calcit::Number(200.0),
      Calcit::Number(-8.0),
    ])
  );
  let frac_err = evaluator
    .eval_entry("demo.p4hot", "test-fused-unwrap-or-frac-inbounds-err", &[], &stack)
    .expect_err("fractional in-bounds index must still error");
  assert_eq!(frac_err.kind, CalcitErrKind::Type);

  // 8. Native collection proc fast paths
  assert_eq!(
    evaluator
      .eval_entry("demo.p4hot", "test-native-collection-procs-fast-paths", &[], &stack)
      .expect("test-native-collection-procs-fast-paths"),
    Calcit::from(vec![
      Calcit::Number(3.0),
      Calcit::Number(99.0),
      Calcit::Number(0.0),
      Calcit::Number(2.0),
      Calcit::Number(0.0),
      Calcit::Number(1.0),
      Calcit::Number(12.0),
      Calcit::Number(0.0),
      Calcit::Number(3.0),
      Calcit::Number(1.0),
      Calcit::Number(0.0),
    ])
  );
}

#[test]
fn lazy_closure_fallback_defers_lowering_until_legacy_escape_and_proc_eta_uses_prefix() {
  use crate::calcit::CalcitProc;
  use crate::typed_ir::{
    TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedModule, TypedParam,
    TypedProgram,
  };
  use std::collections::BTreeMap;

  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let ns: Arc<str> = Arc::from("demo.lazy");

  // 1. Verify unwrap_proc_eta_lambda recognizes compiler `PROC_ETA_ARG_PREFIX` with arbitrary FreshLocalAlloc indices (not just 60_000+i).
  let proc_eta = TypedFn {
    params: vec![
      TypedParam {
        sym: Arc::from(format!("{}0", crate::typed_ir::PROC_ETA_ARG_PREFIX)),
        idx: 7,
        ty: num_ty.clone(),
      },
      TypedParam {
        sym: Arc::from(format!("{}1", crate::typed_ir::PROC_ETA_ARG_PREFIX)),
        idx: 8,
        ty: num_ty.clone(),
      },
    ],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from(format!("{}0", crate::typed_ir::PROC_ETA_ARG_PREFIX)),
              idx: 7,
            },
          ),
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from(format!("{}1", crate::typed_ir::PROC_ETA_ARG_PREFIX)),
              idx: 8,
            },
          ),
        ],
      },
    )],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };
  assert_eq!(super::evaluator::unwrap_proc_eta_lambda(&proc_eta), Some(CalcitProc::NativeAdd));

  // 2. Build a closure-producing function `make-adder(base) -> fn(x) { base + x }` and verify:
  //    - Calling it and invoking the returned closure inside `TypedIrEvaluator` works;
  //    - Returning the closure from `eval_entry` materializes its fallback body lazily so
  //      legacy `runner::run_fn` executes it accurately.
  let inner_lambda = TypedFn {
    params: vec![TypedParam {
      sym: Arc::from("x"),
      idx: 1,
      ty: num_ty.clone(),
    }],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from("base"),
              idx: 0,
            },
          ),
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from("x"),
              idx: 1,
            },
          ),
        ],
      },
    )],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };
  let make_adder_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("make-adder"),
    schema: Arc::new(CalcitTypeAnnotation::Dynamic),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![TypedParam {
        sym: Arc::from("base"),
        idx: 0,
        ty: num_ty.clone(),
      }],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      body: vec![TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Dynamic),
        TypedExprKind::Lambda(inner_lambda),
      )],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
  };
  let call_inside_def = TypedDef {
    ns: ns.clone(),
    name: Arc::from("call-inside"),
    schema: num_ty.clone(),
    effects: TypedEffects::default(),
    kind: TypedDefKind::Function(TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![TypedExpr::new(
        num_ty.clone(),
        TypedExprKind::CallDynamic {
          callee: Box::new(TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Dynamic),
            TypedExprKind::CallDirect {
              callee_ns: ns.clone(),
              callee_def: Arc::from("make-adder"),
              args: vec![TypedExpr::new(num_ty.clone(), TypedExprKind::Literal(TypedLiteral::Number(10.0)))],
            },
          )),
          args: vec![TypedExpr::new(num_ty, TypedExprKind::Literal(TypedLiteral::Number(32.0)))],
        },
      )],
      is_async: false,
      export_kind: TypedExportKind::Normal,
    }),
  };

  let mut defs = BTreeMap::new();
  defs.insert(Arc::from("make-adder"), make_adder_def);
  defs.insert(Arc::from("call-inside"), call_inside_def);
  let mut modules = BTreeMap::new();
  modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
  let program = TypedProgram {
    modules,
    ..Default::default()
  };

  let stack = CallStackList::default();
  let mut evaluator = TypedIrEvaluator::new(&program);

  // Purely internal invocation succeeds without escaping.
  let inside_res = evaluator.eval_entry("demo.lazy", "call-inside", &[], &stack).expect("call-inside");
  assert_eq!(inside_res, Calcit::Number(42.0));

  // Escaped closure keeps `body` empty (lazy) until invoked via `runner::run_fn`,
  // preserving `Arc<CalcitFn>` pointer identity (`identical?`).
  let escaped = evaluator
    .eval_entry("demo.lazy", "make-adder", &[Calcit::Number(100.0)], &stack)
    .expect("make-adder");
  let Calcit::Fn { info, .. } = escaped else {
    panic!("expected Calcit::Fn from make-adder, got: {escaped}");
  };
  assert!(
    info.body.is_empty(),
    "lazy closure must keep eager CalcitFn.body empty until legacy execution"
  );
  assert!(
    info.usage.lazy_body.is_some(),
    "lazy closure must attach LazyTypedFnBody on CalcitFnUsageMeta"
  );
  let legacy_res = crate::runner::run_fn(&[Calcit::Number(23.0)], &info, &stack).expect("runner::run_fn");
  assert_eq!(legacy_res, Calcit::Number(123.0));
  assert!(
    !info.runtime_body().is_empty(),
    "runtime_body() must populate and cache fallback body on legacy execution"
  );
}

#[test]
fn lazy_closure_preserves_display_and_extract_code_into_edn() {
  use crate::calcit::{CalcitProc, CalcitTypeAnnotation};
  use crate::typed_ir::{
    TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedModule, TypedParam, TypedProgram,
  };
  use std::collections::BTreeMap;

  let num_ty = Arc::new(CalcitTypeAnnotation::Number);
  let ns: Arc<str> = Arc::from("demo.lazy_display");

  let inner_lambda = TypedFn {
    params: vec![TypedParam {
      sym: Arc::from("x"),
      idx: 1,
      ty: num_ty.clone(),
    }],
    rest_param: None,
    return_ty: num_ty.clone(),
    body: vec![TypedExpr::new(
      num_ty.clone(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from("base"),
              idx: 0,
            },
          ),
          TypedExpr::new(
            num_ty.clone(),
            TypedExprKind::Local {
              sym: Arc::from("x"),
              idx: 1,
            },
          ),
        ],
      },
    )],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };

  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("make-adder"),
    TypedDef {
      ns: ns.clone(),
      name: Arc::from("make-adder"),
      schema: Arc::new(CalcitTypeAnnotation::Dynamic),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("base"),
          idx: 0,
          ty: num_ty,
        }],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        body: vec![TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Dynamic),
          TypedExprKind::Lambda(inner_lambda),
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
  let program = TypedProgram {
    modules,
    ..Default::default()
  };

  let stack = CallStackList::default();
  let mut evaluator = TypedIrEvaluator::new(&program);
  let escaped = evaluator
    .eval_entry("demo.lazy_display", "make-adder", &[Calcit::Number(5.0)], &stack)
    .expect("make-adder");
  let Calcit::Fn { ref info, .. } = escaped else {
    panic!("expected Calcit::Fn, got: {escaped}");
  };
  assert!(info.body.is_empty(), "body should still be lazy before display/dump");

  let displayed = format!("{escaped}");
  assert!(
    displayed.contains("&+") && displayed.contains("base") && displayed.contains('x'),
    "Display for lazy closure must format synthesized body, got: {displayed}"
  );

  let edn = crate::codegen::gen_ir::dump_code(&escaped);
  let cirru_edn::Edn::Map(map) = edn else {
    panic!("expected Edn::Map from dump_code");
  };
  let Some(cirru_edn::Edn::List(code_list)) = map.get(&cirru_edn::Edn::tag("code")) else {
    panic!("expected :code list in dump_code output");
  };
  assert!(!code_list.is_empty(), "dump_code (:code) for lazy closure must not be empty");
}

#[test]
fn user_lambda_named_proc_arg_is_not_collapsed_into_proc() {
  use crate::calcit::{CalcitProc, CalcitTypeAnnotation};
  use crate::typed_ir::{
    TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedModule, TypedParam, TypedProgram,
  };
  use std::collections::BTreeMap;

  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
  let ns: Arc<str> = Arc::from("demo.user_proc_arg");

  // User-written lambda: `fn (__proc_arg_0) (not __proc_arg_0)`
  let user_lambda = TypedFn {
    params: vec![TypedParam {
      sym: Arc::from("__proc_arg_0"),
      idx: 0,
      ty: bool_ty.clone(),
    }],
    rest_param: None,
    return_ty: bool_ty.clone(),
    body: vec![TypedExpr::new(
      bool_ty.clone(),
      TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args: vec![TypedExpr::new(
          bool_ty,
          TypedExprKind::Local {
            sym: Arc::from("__proc_arg_0"),
            idx: 0,
          },
        )],
      },
    )],
    is_async: false,
    export_kind: TypedExportKind::Normal,
  };
  assert_eq!(
    super::evaluator::unwrap_proc_eta_lambda(&user_lambda),
    None,
    "user lambda with parameter named __proc_arg_0 must not be unwrapped as Calcit::Proc"
  );

  let mut defs = BTreeMap::new();
  defs.insert(
    Arc::from("make-not"),
    TypedDef {
      ns: ns.clone(),
      name: Arc::from("make-not"),
      schema: Arc::new(CalcitTypeAnnotation::Dynamic),
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        body: vec![TypedExpr::new(
          Arc::new(CalcitTypeAnnotation::Dynamic),
          TypedExprKind::Lambda(user_lambda),
        )],
        is_async: false,
        export_kind: TypedExportKind::Normal,
      }),
    },
  );
  let mut modules = BTreeMap::new();
  modules.insert(ns.clone(), TypedModule { namespace: ns, defs });
  let program = TypedProgram {
    modules,
    ..Default::default()
  };

  let stack = CallStackList::default();
  let mut evaluator = TypedIrEvaluator::new(&program);
  let f1 = evaluator.eval_entry("demo.user_proc_arg", "make-not", &[], &stack).expect("f1");
  let f2 = evaluator.eval_entry("demo.user_proc_arg", "make-not", &[], &stack).expect("f2");
  let (Calcit::Fn { info: info1, .. }, Calcit::Fn { info: info2, .. }) = (&f1, &f2) else {
    panic!("expected two distinct Calcit::Fn values, got {f1} and {f2}");
  };
  assert!(
    !Arc::ptr_eq(info1, info2),
    "two factory calls returning user `fn (__proc_arg_0) (not __proc_arg_0)` must NOT be identical?"
  );
}
