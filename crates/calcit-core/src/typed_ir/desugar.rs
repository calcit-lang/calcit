//! Core IR desugaring pass (#3424).
//!
//! Normalizes surface-level `calcit.core` direct calls and alias `CalcitProc`s
//! into minimal, orthogonal Core IR nodes (`CallProc`, `ResetRef`, `CallDynamic`,
//! `TupleLiteral`, `ListLiteral`, `Literal`, and canonical `CallDirect` names)
//! once before `typed_ir_lint`, `typed_ir_opt`, `typed_ir_eval`, JS codegen, and
//! Perceus WASM codegen. This eliminates duplicate name-based special-case
//! dispatch across backends while keeping native, JS, and WASM semantics
//! identical.

use std::sync::Arc;

use crate::calcit::{CALCIT_INTERNAL_NS, CORE_NS, CalcitProc, CalcitTypeAnnotation};

use super::{TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedProgram};

/// Desugar all expressions in a lowered [`TypedProgram`] into thinner Core IR.
pub fn desugar_typed_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      desugar_typed_def(def);
    }
  }
}

/// Desugar all expressions inside a single [`TypedDef`].
pub fn desugar_typed_def(def: &mut TypedDef) {
  match &mut def.kind {
    TypedDefKind::Function(tf) => desugar_typed_fn(tf),
    TypedDefKind::GlobalRef { init, .. } => desugar_typed_expr(init),
    TypedDefKind::Const(expr) => desugar_typed_expr(expr),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, method_expr) in &mut impl_def.methods {
        desugar_typed_expr(method_expr);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

fn desugar_typed_fn(tf: &mut TypedFn) {
  for expr in &mut tf.body {
    desugar_typed_expr(expr);
  }
}

/// Returns `true` when `ty` statically resolves to a non-`List`/`Tuple` concrete
/// `Foldable` receiver (`Set`, `Map`, `Struct`, `Enum`, including symbolic
/// `TypeRef`s such as `'Option<:number>` and `deftype` aliases) or a generic
/// `TypeVar` (e.g. `(:where (C Foldable))`) that should lower `foldl` to
/// `CallMethod(..., "foldl", ...)` instead of `NativeListFoldl`.
fn is_static_non_list_foldable_receiver(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(ty);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::Enum(_, _)
    | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      matches!(stripped, "Option" | "calcit.core/Option" | "Result" | "calcit.core/Result")
        || expanded.resolve_to_struct_with_ref().is_some()
        || expanded.resolve_to_enum_with_ref().is_some()
    }
    _ => false,
  }
}

/// Bottom-up desugaring of a single [`TypedExpr`] into canonical Core IR.
pub fn desugar_typed_expr(expr: &mut TypedExpr) {
  // Recurse into children first so inner expressions are already desugared.
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      desugar_typed_expr(init);
      for item in body {
        desugar_typed_expr(item);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      desugar_typed_expr(cond);
      desugar_typed_expr(then_branch);
      desugar_typed_expr(else_branch);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        desugar_typed_expr(x);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      desugar_typed_expr(callee);
      for arg in args {
        desugar_typed_expr(arg);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      desugar_typed_expr(receiver);
      for arg in args {
        desugar_typed_expr(arg);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      desugar_typed_expr(trait_ref);
      desugar_typed_expr(receiver);
      for arg in args {
        desugar_typed_expr(arg);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, val) in fields {
        desugar_typed_expr(val);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      desugar_typed_expr(target);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      desugar_typed_expr(target);
      for u in updates {
        desugar_typed_expr(&mut u.value);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      desugar_typed_expr(scrutinee);
      for arm in arms {
        desugar_typed_expr(&mut arm.body);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        desugar_typed_expr(k);
        desugar_typed_expr(v);
      }
    }
    TypedExprKind::Lambda(f) => desugar_typed_fn(f),
    TypedExprKind::ResetRef { target, value } => {
      desugar_typed_expr(target);
      desugar_typed_expr(value);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(desugar_typed_expr);
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }

  // Lower 3-arg `foldl` on concrete non-`List` receivers (Option/Result/Enum, Set,
  // Map, Tuple, Struct, including symbolic `TypeRef`s such as `'Option<:number>`
  // and `deftype` aliases) to `CallMethod(..., "foldl", ...)` before
  // `canonicalize_proc` maps `CalcitProc::Foldl` to `NativeListFoldl`.
  if let TypedExprKind::CallProc {
    proc: CalcitProc::Foldl,
    args,
  } = &expr.kind
    && args.len() == 3
    && is_static_non_list_foldable_receiver(&args[0].ty)
  {
    let TypedExprKind::CallProc { mut args, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
      unreachable!();
    };
    let receiver = args.remove(0);
    expr.kind = TypedExprKind::CallMethod {
      receiver: Box::new(receiver),
      method: Arc::from("foldl"),
      args,
    };
    return;
  }

  // Canonicalize alias CalcitProcs into a single representative proc.
  if let TypedExprKind::CallProc { proc, .. } = &mut expr.kind {
    *proc = canonicalize_proc(*proc);
    return;
  }

  // Zero-cost identity lowering for `(.to-list xs)` on statically-typed `List<T>` (including
  // schema aliases that expand to `List<T>`): returns `*receiver` directly with zero runtime overhead.
  if let TypedExprKind::CallMethod { receiver, method, args } = &expr.kind
    && args.is_empty()
    && method.trim_start_matches('.').trim_start_matches(':') == "to-list"
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
      CalcitTypeAnnotation::List(_)
    )
  {
    let loc = expr.location.clone();
    let TypedExprKind::CallMethod { receiver, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };
    let mut inner = *receiver;
    if inner.location.is_none() {
      inner.location = loc;
    }
    *expr = inner;
    return;
  }

  if let TypedExprKind::TraitCall {
    receiver, method, args, ..
  } = &expr.kind
    && args.is_empty()
    && method.ref_str().trim_start_matches('.').trim_start_matches(':') == "to-list"
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
      CalcitTypeAnnotation::List(_)
    )
  {
    let loc = expr.location.clone();
    let TypedExprKind::TraitCall { receiver, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };
    let mut inner = *receiver;
    if inner.location.is_none() {
      inner.location = loc;
    }
    *expr = inner;
    return;
  }

  // Desugar statically-typed `List<T>` `.fold` / `.foldl` method and trait calls directly to `NativeListFoldl`.
  if let TypedExprKind::CallMethod { receiver, method, args } = &expr.kind
    && matches!(receiver.ty.as_ref(), CalcitTypeAnnotation::List(_))
    && args.len() == 2
    && matches!(method.trim_start_matches('.').trim_start_matches(':'), "fold" | "foldl")
  {
    let TypedExprKind::CallMethod { receiver, mut args, .. } =
      std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };
    let mut proc_args = Vec::with_capacity(3);
    proc_args.push(*receiver);
    proc_args.append(&mut args);
    expr.kind = TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args: proc_args,
    };
    return;
  }

  if let TypedExprKind::TraitCall {
    trait_def,
    trait_ref,
    receiver,
    method,
    args,
  } = &expr.kind
    && trait_def
      .as_ref()
      .is_some_and(|td| td.name.ref_str() == "Foldable" && td.definition_ref.as_deref() == Some("calcit.core/Foldable"))
    && matches!(
      trait_ref.kind,
      TypedExprKind::GlobalRef { .. } | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_)
    )
    && matches!(receiver.ty.as_ref(), CalcitTypeAnnotation::List(_))
    && args.len() == 2
    && matches!(method.ref_str().trim_start_matches('.').trim_start_matches(':'), "fold" | "foldl")
  {
    let TypedExprKind::TraitCall { receiver, mut args, .. } =
      std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };
    let mut proc_args = Vec::with_capacity(3);
    proc_args.push(*receiver);
    proc_args.append(&mut args);
    expr.kind = TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args: proc_args,
    };
    return;
  }

  // Canonicalize `calcit.internal` slice helpers into `CallMethod(..., "slice", ...)`.
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &mut expr.kind
    && callee_ns.as_ref() == CALCIT_INTERNAL_NS
    && matches!(callee_def.as_ref(), "&slice-list" | "&slice-string")
    && matches!(args.len(), 2 | 3)
  {
    let mut drained = std::mem::take(args);
    let receiver = drained.remove(0);
    expr.kind = TypedExprKind::CallMethod {
      receiver: Box::new(receiver),
      method: Arc::from("slice"),
      args: drained,
    };
    return;
  }

  // Desugar surface `calcit.core` direct calls into minimal Core IR.
  let is_core_direct = matches!(
    &expr.kind,
    TypedExprKind::CallDirect { callee_ns, .. } if callee_ns.as_ref() == CORE_NS
  );
  if !is_core_direct {
    try_fuse_get_unwrap_or(expr);
    return;
  }

  let expr_ty = expr.ty.clone();
  let loc = expr.location.clone();
  let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &mut expr.kind
  else {
    unreachable!();
  };

  let def_name = callee_def.as_ref();
  let argc = args.len();

  // 1. Structural Core IR desugarings.
  match (def_name, argc) {
    ("fold" | "foldl", 3) if matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::List(_)) => {
      let drained = std::mem::take(args);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldl,
        args: drained,
      };
      return;
    }
    ("foldl" | "reduce", 3) if is_static_non_list_foldable_receiver(&args[0].ty) => {
      let mut drained = std::mem::take(args);
      let receiver = drained.remove(0);
      expr.kind = TypedExprKind::CallMethod {
        receiver: Box::new(receiver),
        method: Arc::from("foldl"),
        args: drained,
      };
      return;
    }
    ("list:get-or", 3)
      if matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::List(_)
      ) =>
    {
      let mut drained = std::mem::take(args);
      let receiver = drained.remove(0);
      expr.kind = TypedExprKind::CallMethod {
        receiver: Box::new(receiver),
        method: Arc::from("get-or"),
        args: drained,
      };
      return;
    }
    ("buffer:get-or", 3)
      if matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::Buffer
      ) =>
    {
      let mut drained = std::mem::take(args);
      let receiver = drained.remove(0);
      expr.kind = TypedExprKind::CallMethod {
        receiver: Box::new(receiver),
        method: Arc::from("get-or"),
        args: drained,
      };
      return;
    }
    ("identity", 1) => {
      let mut inner = args.pop().expect("arity checked");
      if inner.location.is_none() {
        inner.location = loc;
      }
      *expr = inner;
      return;
    }
    ("reset!", 2) => {
      let value = args.pop().expect("arity checked");
      let target = args.pop().expect("arity checked");
      expr.kind = TypedExprKind::ResetRef {
        target: Box::new(target),
        value: Box::new(value),
      };
      return;
    }
    ("&fn:call", n) if n >= 1 => {
      let mut drained = std::mem::take(args);
      let callee = drained.remove(0);
      expr.kind = TypedExprKind::CallDynamic {
        callee: Box::new(callee),
        args: drained,
      };
      return;
    }
    ("&tuple", _) => {
      let elements = std::mem::take(args);
      expr.kind = TypedExprKind::TupleLiteral { elements };
      return;
    }
    ("include" | "exclude", 1) => {
      let mut inner = args.pop().expect("arity checked");
      inner.ty = expr_ty;
      if inner.location.is_none() {
        inner.location = loc;
      }
      *expr = inner;
      return;
    }
    ("include", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeInclude, drained, expr_ty, loc);
      return;
    }
    ("exclude", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeExclude, drained, expr_ty, loc);
      return;
    }
    ("union" | "difference" | "intersection", 0) => {
      let elem_ty = match expr_ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) => elem.clone(),
        _ => Arc::new(CalcitTypeAnnotation::Never),
      };
      expr.kind = TypedExprKind::SetLiteral {
        elem_ty,
        elements: Vec::new(),
      };
      return;
    }
    ("union" | "difference" | "intersection", 1) => {
      let mut inner = args.pop().expect("arity checked");
      inner.ty = expr_ty;
      if inner.location.is_none() {
        inner.location = loc;
      }
      *expr = inner;
      return;
    }
    ("union", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeUnion, drained, expr_ty, loc);
      return;
    }
    ("difference", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeDifference, drained, expr_ty, loc);
      return;
    }
    ("intersection", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeSetIntersection, drained, expr_ty, loc);
      return;
    }
    ("merge", 0) => {
      let (key_ty, val_ty) = match expr_ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => (k.clone(), v.clone()),
        _ => (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)),
      };
      expr.kind = TypedExprKind::MapLiteral {
        key_ty,
        val_ty,
        entries: Vec::new(),
      };
      return;
    }
    ("merge", 1) => {
      let mut inner = args.pop().expect("arity checked");
      inner.ty = expr_ty;
      if inner.location.is_none() {
        inner.location = loc;
      }
      *expr = inner;
      return;
    }
    ("merge" | "&merge", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_same_type_proc(CalcitProc::NativeMerge, drained, expr_ty, loc);
      return;
    }
    ("&list:empty", 1) => {
      let arg = args.pop().expect("arity checked");
      let elem_ty = match expr_ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => elem.clone(),
        _ => Arc::new(CalcitTypeAnnotation::Never),
      };
      let empty = TypedExpr::new(
        expr_ty,
        TypedExprKind::ListLiteral {
          elem_ty,
          elements: Vec::new(),
        },
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, empty]);
      return;
    }
    ("&set:empty", 1) => {
      let arg = args.pop().expect("arity checked");
      let elem_ty = match expr_ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) => elem.clone(),
        _ => Arc::new(CalcitTypeAnnotation::Never),
      };
      let empty = TypedExpr::new(
        expr_ty,
        TypedExprKind::SetLiteral {
          elem_ty,
          elements: Vec::new(),
        },
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, empty]);
      return;
    }
    ("&map:empty", 1) => {
      let arg = args.pop().expect("arity checked");
      let (key_ty, val_ty) = match expr_ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => (k.clone(), v.clone()),
        _ => (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)),
      };
      let empty = TypedExpr::new(
        expr_ty,
        TypedExprKind::MapLiteral {
          key_ty,
          val_ty,
          entries: Vec::new(),
        },
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, empty]);
      return;
    }
    ("&str:empty", 1) => {
      let arg = args.pop().expect("arity checked");
      let empty = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::String),
        TypedExprKind::Literal(TypedLiteral::Str(Arc::from(""))),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, empty]);
      return;
    }
    ("&number:empty", 1) => {
      let arg = args.pop().expect("arity checked");
      let empty = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Number),
        TypedExprKind::Literal(TypedLiteral::Number(0.0)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, empty]);
      return;
    }
    ("'", _) => {
      let elements = std::mem::take(args);
      if let CalcitTypeAnnotation::List(elem_ty) = expr_ty.as_ref() {
        expr.kind = TypedExprKind::ListLiteral {
          elem_ty: elem_ty.clone(),
          elements,
        };
      } else {
        expr.kind = TypedExprKind::CallProc {
          proc: CalcitProc::List,
          args: elements,
        };
      }
      return;
    }
    ("=", 1) => {
      let arg = args.pop().expect("arity checked");
      let t = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Bool),
        TypedExprKind::Literal(TypedLiteral::Bool(true)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, t]);
      return;
    }
    ("read-stdin-text", 0) => {
      let result_ref = core_result_global_ref(loc.clone());
      let err_msg = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::String),
        TypedExprKind::Literal(TypedLiteral::Str(Arc::from(
          "read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB",
        ))),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeReadStdinText,
        args: vec![result_ref, err_msg],
      };
      return;
    }
    ("wait-ms", 1) => {
      let ms = args.pop().expect("arity checked");
      let result_ref = core_result_global_ref(loc.clone());
      let err_msg = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::String),
        TypedExprKind::Literal(TypedLiteral::Str(Arc::from("wait-ms failed"))),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeWaitMs,
        args: vec![result_ref, ms, err_msg],
      };
      return;
    }
    ("secure-random-bytes", 1) => {
      let size = args.pop().expect("arity checked");
      let result_ref = core_result_global_ref(loc.clone());
      let err_msg = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::String),
        TypedExprKind::Literal(TypedLiteral::Str(Arc::from("secure-random-bytes failed"))),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeSecureRandomBytes,
        args: vec![result_ref, size, err_msg],
      };
      return;
    }
    ("fs:path", 1) => {
      let path_arg = args.pop().expect("arity checked");
      let struct_def = match crate::program::lookup_runtime_ready(CORE_NS, "FsPath") {
        Some(crate::calcit::Calcit::StructDef(sd)) => Some(sd),
        _ => None,
      };
      expr.kind = TypedExprKind::StructConstruct {
        struct_def,
        fields: vec![(cirru_edn::EdnTag::new("value"), path_arg)],
      };
      return;
    }
    (other, 1) if other.starts_with("&option:empty?:impl-") || other.starts_with("&result:empty?:impl-") => {
      let arg = args.pop().expect("arity checked");
      let f = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Bool),
        TypedExprKind::Literal(TypedLiteral::Bool(false)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::Do(vec![arg, f]);
      return;
    }
    _ => {}
  }

  // 2. Arithmetic & numeric desugarings into binary `CallProc`s.
  match (def_name, argc) {
    ("+", 0) => {
      expr.kind = TypedExprKind::Literal(TypedLiteral::Number(0.0));
      return;
    }
    ("+", 1) | ("*", 1) => {
      let mut inner = args.pop().expect("arity checked");
      inner.ty = expr_ty;
      if inner.location.is_none() {
        inner.location = loc;
      }
      *expr = inner;
      return;
    }
    ("+", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_binary_proc(CalcitProc::NativeAdd, drained, expr_ty, loc);
      return;
    }
    ("*", 0) => {
      expr.kind = TypedExprKind::Literal(TypedLiteral::Number(1.0));
      return;
    }
    ("*", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_binary_proc(CalcitProc::NativeMultiply, drained, expr_ty, loc);
      return;
    }
    ("-", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_binary_proc(CalcitProc::NativeMinus, drained, expr_ty, loc);
      return;
    }
    ("negate", 1) => {
      *callee_def = Arc::from("-");
      return;
    }
    ("/", 1) => {
      let denom = args.pop().expect("arity checked");
      let one = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Number),
        TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeDivide,
        args: vec![one, denom],
      };
      return;
    }
    ("/", n) if n >= 2 => {
      let drained = std::mem::take(args);
      *expr = fold_left_binary_proc(CalcitProc::NativeDivide, drained, expr_ty, loc);
      return;
    }
    ("inc", 1) => {
      let operand = args.pop().expect("arity checked");
      let one = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Number),
        TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![operand, one],
      };
      return;
    }
    ("dec", 1) => {
      let operand = args.pop().expect("arity checked");
      let one = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Number),
        TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::NativeMinus,
        args: vec![operand, one],
      };
      return;
    }
    _ => {}
  }

  // 3. Compound boolean/comparison desugarings (`not=` / `/=` / `&!=` / `!=`, `non-nil?`).
  match (def_name, argc) {
    ("not=" | "/=" | "&!=" | "!=", 2) => {
      let drained = std::mem::take(args);
      let eq_expr = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Bool),
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeEquals,
          args: drained,
        },
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args: vec![eq_expr],
      };
      return;
    }
    ("non-nil?", 1) => {
      let drained = std::mem::take(args);
      let nil_expr = TypedExpr::new(
        Arc::new(CalcitTypeAnnotation::Bool),
        TypedExprKind::CallProc {
          proc: CalcitProc::NilQuestion,
          args: drained,
        },
      )
      .with_location(loc);
      expr.kind = TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args: vec![nil_expr],
      };
      return;
    }
    _ => {}
  }

  // 3b. Option / Result / FsPath / collection / string method facades -> `CallMethod`.
  if let Some(method_name) = core_facade_to_method(def_name, argc) {
    let mut drained = std::mem::take(args);
    let receiver = drained.remove(0);
    expr.kind = TypedExprKind::CallMethod {
      receiver: Box::new(receiver),
      method: Arc::from(method_name),
      args: drained,
    };
    try_fuse_get_unwrap_or(expr);
    return;
  }

  // 4. Direct 1-to-1 `calcit.core/*` -> `CalcitProc` desugaring.
  if let Some(proc) = direct_core_call_to_proc(def_name, argc) {
    let drained = std::mem::take(args);
    expr.kind = TypedExprKind::CallProc { proc, args: drained };
    return;
  }

  // 5. Canonicalize remaining duplicate `calcit.core` alias names.
  let _ = callee_ns;
  if let Some(canonical_name) = canonicalize_core_alias(def_name) {
    *callee_def = Arc::from(canonical_name);
  }
}

fn clean_method_name(name: &str) -> &str {
  name.trim_start_matches('.').trim_start_matches(':')
}

fn is_pure_trait_ref(expr: &TypedExpr) -> bool {
  matches!(
    expr.kind,
    TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Literal(_)
  )
}

fn can_fuse_get_or_for_coll(coll_ty: &Arc<CalcitTypeAnnotation>, expr_ty: &Arc<CalcitTypeAnnotation>, buffer_only: bool) -> bool {
  let expanded_coll = CalcitTypeAnnotation::expand_schema_alias(coll_ty);
  let expanded_expr = CalcitTypeAnnotation::expand_schema_alias(expr_ty);
  match expanded_coll.as_ref() {
    CalcitTypeAnnotation::List(elem_ty) if !buffer_only => {
      let expanded_elem = CalcitTypeAnnotation::expand_schema_alias(elem_ty);
      !matches!(
        expanded_elem.as_ref(),
        CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
      ) && expanded_elem == expanded_expr
    }
    CalcitTypeAnnotation::Buffer => matches!(expanded_expr.as_ref(), CalcitTypeAnnotation::Number),
    _ => false,
  }
}

fn can_fuse_inner_get(opt_expr: &TypedExpr, expr_ty: &Arc<CalcitTypeAnnotation>) -> bool {
  match &opt_expr.kind {
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } if is_pure_trait_ref(trait_ref) && matches!(clean_method_name(method.ref_str()), "get" | "nth") && args.len() == 1 => {
      can_fuse_get_or_for_coll(&receiver.ty, expr_ty, false)
    }
    TypedExprKind::CallMethod { receiver, method, args } if matches!(clean_method_name(method), "get" | "nth") && args.len() == 1 => {
      can_fuse_get_or_for_coll(&receiver.ty, expr_ty, false)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && args.len() == 2 => match callee_def.as_ref() {
      "get" | "nth" => can_fuse_get_or_for_coll(&args[0].ty, expr_ty, false),
      "buffer:get" => can_fuse_get_or_for_coll(&args[0].ty, expr_ty, true),
      _ => false,
    },
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufferGet,
      args,
    } if args.len() == 2 => can_fuse_get_or_for_coll(&args[0].ty, expr_ty, true),
    _ => false,
  }
}

/// Fuse `(.unwrap-or (.get coll idx) default)` into `(.get-or coll idx default)`
/// for statically-typed `List<Elem>` and `Buffer` lookups.
fn try_fuse_get_unwrap_or(expr: &mut TypedExpr) {
  let can_fuse = match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } if clean_method_name(method) == "unwrap-or" && args.len() == 1 => {
      can_fuse_inner_get(receiver, &expr.ty)
    }
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } if is_pure_trait_ref(trait_ref) && clean_method_name(method.ref_str()) == "unwrap-or" && args.len() == 1 => {
      can_fuse_inner_get(receiver, &expr.ty)
    }
    _ => false,
  };

  if !can_fuse {
    return;
  }

  let (opt_expr, default_expr) = match std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) {
    TypedExprKind::CallMethod { receiver, mut args, .. } | TypedExprKind::TraitCall { receiver, mut args, .. } => {
      (*receiver, args.pop().expect("unwrap-or arity checked"))
    }
    _ => unreachable!(),
  };

  let (coll_expr, idx_expr) = match opt_expr.kind {
    TypedExprKind::TraitCall { receiver, mut args, .. } | TypedExprKind::CallMethod { receiver, mut args, .. } => {
      (*receiver, args.pop().expect("get/nth arity checked"))
    }
    TypedExprKind::CallDirect { mut args, .. } | TypedExprKind::CallProc { mut args, .. } => {
      let idx = args.pop().expect("get/nth arity checked");
      let coll = args.pop().expect("get/nth arity checked");
      (coll, idx)
    }
    _ => unreachable!(),
  };

  expr.kind = TypedExprKind::CallMethod {
    receiver: Box::new(coll_expr),
    method: Arc::from("get-or"),
    args: vec![idx_expr, default_expr],
  };
}

fn core_result_global_ref(loc: Option<Arc<crate::calcit::NodeLocation>>) -> TypedExpr {
  let result_ty = match crate::program::lookup_runtime_ready(CORE_NS, "Result") {
    Some(crate::calcit::Calcit::EnumDef(ed)) => Arc::new(CalcitTypeAnnotation::EnumDef(ed)),
    _ => Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::EnumDef)),
  };
  TypedExpr::new(
    result_ty,
    TypedExprKind::GlobalRef {
      ns: Arc::from(CORE_NS),
      def: Arc::from("Result"),
      def_id: None,
    },
  )
  .with_location(loc)
}

fn fold_left_same_type_proc(
  proc: CalcitProc,
  args: Vec<TypedExpr>,
  result_ty: Arc<CalcitTypeAnnotation>,
  loc: Option<Arc<crate::calcit::NodeLocation>>,
) -> TypedExpr {
  let mut iter = args.into_iter();
  let mut acc = iter.next().expect("fold_left_same_type_proc requires >= 2 args");
  for next in iter {
    acc = TypedExpr::new(
      result_ty.clone(),
      TypedExprKind::CallProc {
        proc,
        args: vec![acc, next],
      },
    )
    .with_location(loc.clone());
  }
  acc
}

fn fold_left_binary_proc(
  proc: CalcitProc,
  args: Vec<TypedExpr>,
  result_ty: Arc<CalcitTypeAnnotation>,
  loc: Option<Arc<crate::calcit::NodeLocation>>,
) -> TypedExpr {
  let preserve_result_ty = matches!(proc, CalcitProc::NativeAdd | CalcitProc::NativeMinus | CalcitProc::NativeMultiply)
    && matches!(result_ty.as_ref(), CalcitTypeAnnotation::Numeric(_));
  let mut iter = args.into_iter();
  let mut acc = iter.next().expect("fold_left_binary_proc requires >= 2 args");
  let rest_len = iter.len();
  for (i, next) in iter.enumerate() {
    let is_last = i + 1 == rest_len;
    let step_ty = if is_last || preserve_result_ty {
      result_ty.clone()
    } else {
      Arc::new(CalcitTypeAnnotation::Number)
    };
    acc = TypedExpr::new(
      step_ty,
      TypedExprKind::CallProc {
        proc,
        args: vec![acc, next],
      },
    )
    .with_location(loc.clone());
  }
  acc
}

fn canonicalize_proc(proc: CalcitProc) -> CalcitProc {
  match proc {
    CalcitProc::Append => CalcitProc::NativeListAppend,
    CalcitProc::Prepend => CalcitProc::NativeListPrepend,
    CalcitProc::Butlast => CalcitProc::NativeListButlast,
    CalcitProc::Sort => CalcitProc::NativeListSort,
    CalcitProc::Range => CalcitProc::NativeListRange,
    CalcitProc::Foldl => CalcitProc::NativeListFoldl,
    CalcitProc::NativeListQ => CalcitProc::ListQuestion,
    other => other,
  }
}

fn direct_core_call_to_proc(def_name: &str, argc: usize) -> Option<CalcitProc> {
  match (def_name, argc) {
    // Numeric & math
    ("rem", 2) => Some(CalcitProc::NativeNumberRem),
    ("sin", 1) => Some(CalcitProc::Sin),
    ("cos", 1) => Some(CalcitProc::Cos),
    ("round", 1) => Some(CalcitProc::Round),
    ("floor", 1) => Some(CalcitProc::Floor),
    ("ceil", 1) => Some(CalcitProc::Ceil),
    ("sqrt", 1) => Some(CalcitProc::Sqrt),
    ("pow", 2) => Some(CalcitProc::Pow),
    ("integer?", 1) => Some(CalcitProc::IsInteger),

    // Comparison, equality & logic
    ("not", 1) => Some(CalcitProc::Not),
    ("=", 2) => Some(CalcitProc::NativeEquals),
    ("<", 2) => Some(CalcitProc::NativeLessThan),
    (">", 2) => Some(CalcitProc::NativeGreaterThan),
    ("compare" | "&compare", 2) => Some(CalcitProc::NativeCompare),
    ("hash" | "&hash", 1) => Some(CalcitProc::NativeHash),

    // Type predicates & reflection
    ("nil?", 1) => Some(CalcitProc::NilQuestion),
    ("number?", 1) => Some(CalcitProc::NumberQuestion),
    ("string?", 1) => Some(CalcitProc::StringQuestion),
    ("bool?", 1) => Some(CalcitProc::BoolQuestion),
    ("tag?", 1) => Some(CalcitProc::TagQuestion),
    ("symbol?", 1) => Some(CalcitProc::SymbolQuestion),
    ("list?", 1) => Some(CalcitProc::ListQuestion),
    ("map?", 1) => Some(CalcitProc::MapQuestion),
    ("set?", 1) => Some(CalcitProc::SetQuestion),
    ("fn?", 1) => Some(CalcitProc::FnQuestion),
    ("struct?", 1) => Some(CalcitProc::StructQuestion),
    ("enum?", 1) => Some(CalcitProc::EnumQuestion),
    ("type-of", 1) => Some(CalcitProc::TypeOf),

    // Strings
    ("blank?", 1) => Some(CalcitProc::IsBlank),
    ("starts-with?", 2) => Some(CalcitProc::StartsWith),
    ("ends-with?", 2) => Some(CalcitProc::EndsWith),
    ("split", 2) => Some(CalcitProc::Split),
    ("split-lines", 1) => Some(CalcitProc::SplitLines),
    ("replace" | "str-replace" | "&str:replace", 3) => Some(CalcitProc::NativeStrReplace),
    ("trim", 1 | 2) => Some(CalcitProc::Trim),
    ("char-from-code", 1) => Some(CalcitProc::CharFromCode),
    ("get-char-code", 1) => Some(CalcitProc::GetCharCode),
    ("str:utf8-byte-count", 1) => Some(CalcitProc::NativeStrUtf8ByteCount),
    ("try-parse-float" | "&parse-float", 1) => Some(CalcitProc::ParseFloat),
    ("subs", 2 | 3) => Some(CalcitProc::NativeStrSlice),
    ("to-tag", 1) => Some(CalcitProc::TurnTag),
    ("to-symbol", 1) => Some(CalcitProc::TurnSymbol),

    // Lists
    ("append", 2) => Some(CalcitProc::NativeListAppend),
    ("prepend", 2) => Some(CalcitProc::NativeListPrepend),
    ("butlast", 1) => Some(CalcitProc::NativeListButlast),
    ("reverse", 1) => Some(CalcitProc::NativeListReverse),
    ("range", 1..=3) => Some(CalcitProc::NativeListRange),
    ("sort", 1 | 2) => Some(CalcitProc::NativeListSort),
    ("distinct", 1) => Some(CalcitProc::NativeListDistinct),
    ("reduce" | "foldl", 3) => Some(CalcitProc::NativeListFoldl),
    ("&list:foldl-shortcut", 4) => Some(CalcitProc::NativeListFoldlShortcut),

    // Formatting, parsing & host/WASI I/O
    ("format-cirru", 1 | 2) => Some(CalcitProc::FormatCirru),
    ("format-cirru-edn", 1 | 2) => Some(CalcitProc::FormatCirruEdn),
    ("format-cirru-one-liner", 1) => Some(CalcitProc::FormatCirruOneLiner),
    ("parse-cirru", 1) => Some(CalcitProc::ParseCirru),
    ("parse-cirru-list", 1) => Some(CalcitProc::ParseCirruList),
    ("to-lispy-string", _) => Some(CalcitProc::PrStr),
    ("get-args" | "&get-args", 0) => Some(CalcitProc::GetArgs),
    ("get-env" | "&get-env", 1) => Some(CalcitProc::GetEnv),
    ("cwd" | "&cwd", 0) => Some(CalcitProc::NativeCwd),
    ("env-map" | "&env-map", 0) => Some(CalcitProc::NativeEnvMap),
    ("stdin-tty?" | "&stdin-tty?", 0) => Some(CalcitProc::NativeStdinTty),
    ("stdout-tty?" | "&stdout-tty?", 0) => Some(CalcitProc::NativeStdoutTty),
    ("read-stdin-line" | "&read-stdin-line", 0) => Some(CalcitProc::NativeReadStdinLine),
    ("quit!", 1) => Some(CalcitProc::Quit),
    ("monotonic-time-ms", 0) => Some(CalcitProc::MonotonicTimeMs),
    ("unix-time-ms", 0) => Some(CalcitProc::UnixTimeMs),
    ("read-file", 1) => Some(CalcitProc::ReadFile),
    ("write-file", 2) => Some(CalcitProc::WriteFile),
    ("read-dir", 1 | 2) => Some(CalcitProc::ReadDir),
    ("&read-stdin-text", 2) => Some(CalcitProc::NativeReadStdinText),
    ("&wait-ms", 3) => Some(CalcitProc::NativeWaitMs),
    ("&secure-random-bytes", 3) => Some(CalcitProc::NativeSecureRandomBytes),
    ("&fs-read-dir", 4 | 5) => Some(CalcitProc::NativeFsReadDir),

    // Maps, sets & buffers
    ("keys" | "&map:keys", 1) => Some(CalcitProc::NativeMapKeys),
    ("values" | "vals" | "&map:vals", 1) => Some(CalcitProc::NativeMapVals),
    ("&map:to-list", 1) => Some(CalcitProc::NativeMapToList),
    ("to-pairs", 1) => Some(CalcitProc::ToPairs),
    ("&set:to-list", 1) => Some(CalcitProc::NativeSetToList),
    ("destruct-set", 1) => Some(CalcitProc::NativeSetDestruct),
    ("destruct-map", 1) => Some(CalcitProc::NativeMapDestruct),
    ("str:to-utf8-bytes" | "string-to-utf8" | "&buffer:from-utf8", 1) => Some(CalcitProc::NativeBufferFromUtf8),
    ("buffer:from-bytes" | "&buffer:from-bytes", 1) => Some(CalcitProc::NativeBufferFromBytes),
    ("&buffer:to-bytes", 1) => Some(CalcitProc::NativeBufferToBytes),
    ("buffer:get" | "&buffer:get", 2) => Some(CalcitProc::NativeBufferGet),
    ("&buffer:slice", 2 | 3) => Some(CalcitProc::NativeBufferSlice),
    ("buffer:concat" | "&buffer:concat", 2) => Some(CalcitProc::NativeBufferConcat),

    // Refs
    ("ref", 1) => Some(CalcitProc::Ref),
    ("deref", 1) => Some(CalcitProc::AtomDeref),

    // Nominal struct / enum ops
    ("try-struct-assoc", 3) => Some(CalcitProc::NativeStructTryWith),
    ("contains-field?" | "internal/&core-contains-field-struct-impl", 2) => Some(CalcitProc::NativeStructContains),
    ("try-struct->map", 1) => Some(CalcitProc::NativeStructTryToMap),
    ("::" | "&::", n) if n >= 1 => Some(CalcitProc::NativeEnum),

    _ => None,
  }
}

fn core_facade_to_method(def_name: &str, argc: usize) -> Option<&'static str> {
  match (def_name, argc) {
    // Option / Result facades
    ("option:some?", 1) => Some("some?"),
    ("option:none?", 1) => Some("none?"),
    ("option:unwrap", 1) => Some("unwrap"),
    ("option:unwrap-or", 2) => Some("unwrap-or"),
    ("option:map", 2) => Some("map"),
    ("option:and-then", 2) => Some("and-then"),
    ("option:or", 2) => Some("or"),
    ("option:or-else", 2) => Some("or-else"),
    ("option:filter", 2) => Some("filter"),
    ("option:zip", 2) => Some("zip"),
    ("option:ok-or", 2) => Some("ok-or"),
    ("result:ok?", 1) => Some("ok?"),
    ("result:err?", 1) => Some("err?"),
    ("result:unwrap", 1) => Some("unwrap"),
    ("result:unwrap-err", 1) => Some("unwrap-err"),
    ("result:unwrap-or", 2) => Some("unwrap-or"),
    ("result:map", 2) => Some("map"),
    ("result:and-then", 2) => Some("and-then"),
    ("result:map-err", 2) => Some("map-err"),
    ("result:or", 2) => Some("or"),
    ("result:or-else", 2) => Some("or-else"),
    ("and-then", 2) => Some("and-then"),

    // FsPath facades
    ("fs-path:to-string", 1) => Some("to-string"),
    ("fs-path:exists?", 1) => Some("exists?"),
    ("fs-path:read-text", 1) => Some("read-text"),
    ("fs-path:read-bytes", 1) => Some("read-bytes"),
    ("fs-path:write-text" | "fs-path:write-text!", 2) => Some("write-text!"),
    ("fs-path:write-bytes" | "fs-path:write-bytes!", 2) => Some("write-bytes!"),
    ("fs-path:create-dir-all" | "fs-path:create-dir-all!", 1) => Some("create-dir-all!"),
    ("fs-path:remove-file" | "fs-path:remove-file!", 1) => Some("remove-file!"),
    ("fs-path:rename" | "fs-path:rename!", 2) => Some("rename!"),
    ("fs-path:read-dir", 1) => Some("read-dir"),
    ("fs-path:walk-dir", 1) => Some("walk-dir"),

    // Buffer & String facades
    ("buffer:to-utf8" | "buffer-to-utf8", 1) => Some("to-utf8"),
    ("buffer:to-bytes", 1) => Some("to-bytes"),
    ("buffer:slice", 2 | 3) => Some("slice"),
    ("to-string", 1) => Some("to-string"),
    ("strip-prefix", 2) => Some("strip-prefix"),
    ("strip-suffix", 2) => Some("strip-suffix"),
    ("str-find-index", 2) => Some("find-index"),
    ("parse-float", 1) => Some("parse-float"),

    // Collection & sequence facades
    (
      "count"
      | "len"
      | "internal/&core-len-list-impl"
      | "internal/&core-len-map-impl"
      | "internal/&core-len-set-impl"
      | "internal/&core-len-string-impl"
      | "internal/&core-countable-list-impl"
      | "internal/&core-countable-map-impl"
      | "internal/&core-countable-set-impl"
      | "internal/&core-countable-string-impl"
      | "internal/&core-countable-struct-impl",
      1,
    ) => Some("count"),
    ("empty?", 1) => Some("empty?"),
    ("first", 1) => Some("first"),
    ("last", 1) => Some("last"),
    ("rest", 1) => Some("rest"),
    ("slice" | "internal/&slice-list" | "&slice-list" | "internal/&slice-string" | "&slice-string", 2 | 3) => Some("slice"),
    ("get", 2) => Some("get"),
    ("assoc", n) if n >= 3 && n % 2 == 1 => Some("assoc"),
    ("dissoc", n) if n >= 2 => Some("dissoc"),
    ("update", 3) => Some("update"),
    ("includes?", 2) => Some("includes?"),
    ("contains-index?", 2) => Some("contains-index?"),
    ("map" | "&list:map", 2) => Some("map"),
    ("filter" | "&list:filter", 2) => Some("filter"),
    ("every?" | "&iter-list-every?" | "&iter-set-every?" | "&iter-map-every?", 2) => Some("every?"),
    ("any?" | "&iter-list-any?" | "&iter-set-any?" | "&iter-map-any?", 2) => Some("any?"),
    ("each" | "&iter-list-each" | "&iter-set-each" | "&iter-map-each", 2) => Some("each"),
    ("mapcat" | "flat-map", 2) => Some("flat-map"),
    ("find", 2) => Some("find"),
    ("find-index", 2) => Some("find-index"),
    ("map-indexed", 2) => Some("map-indexed"),
    ("sort-by" | "&list:sort-by", 2) => Some("sort-by"),
    ("filter-map-kv", 2) => Some("filter-map-kv"),
    ("min" | "&list:min" | "&set:min", 1) => Some("min"),
    ("max" | "&list:max" | "&set:max", 1) => Some("max"),

    _ => None,
  }
}

fn canonicalize_core_alias(def_name: &str) -> Option<&'static str> {
  match def_name {
    "&<=" => Some("<="),
    "&>=" => Some(">="),
    "&list:min" | "&set:min" => Some("min"),
    "&list:max" | "&set:max" => Some("max"),
    "join" | "join-str" => Some("join-string"),
    "interpose" => Some("intersperse"),
    "json-stringify" => Some("json:stringify"),
    "json-pretty" => Some("json:pretty"),
    "&edn:parse-pure" => Some("edn:parse"),
    "map-list" => Some("&map:map-list"),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::CalcitTypeAnnotation;

  fn num_lit(n: f64) -> TypedExpr {
    TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::Literal(TypedLiteral::Number(n)),
    )
  }

  fn core_call(def: &str, args: Vec<TypedExpr>, ty: CalcitTypeAnnotation) -> TypedExpr {
    TypedExpr::new(
      Arc::new(ty),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from(def),
        args,
      },
    )
  }

  #[test]
  fn desugars_variadic_arithmetic_and_unary_helpers() {
    // (+ 1 2 3) -> NativeAdd(NativeAdd(1, 2), 3)
    let mut add3 = core_call("+", vec![num_lit(1.0), num_lit(2.0), num_lit(3.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut add3);
    match &add3.kind {
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args,
      } => {
        assert_eq!(args.len(), 2);
        assert!(matches!(
          &args[0].kind,
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: inner
          } if inner.len() == 2
        ));
        assert!(matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(3.0))));
      }
      other => panic!("expected left-folded NativeAdd, got {other:?}"),
    }

    // (inc 4) -> NativeAdd(4, 1)
    let mut inc = core_call("inc", vec![num_lit(4.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut inc);
    assert!(matches!(
      &inc.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args
      } if args.len() == 2 && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(1.0)))
    ));

    // (dec 4) -> NativeMinus(4, 1)
    let mut dec = core_call("dec", vec![num_lit(4.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut dec);
    assert!(matches!(
      &dec.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMinus,
        args
      } if args.len() == 2 && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(1.0)))
    ));

    // (negate 4) -> CallDirect("-", [4])
    let mut neg = core_call("negate", vec![num_lit(4.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut neg);
    assert!(matches!(
      &neg.kind,
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args
      } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "-" && args.len() == 1
    ));

    // (/ 2) -> NativeDivide(1, 2)
    let mut recip = core_call("/", vec![num_lit(2.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut recip);
    assert!(matches!(
      &recip.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeDivide,
        args
      } if args.len() == 2 && matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(1.0)))
    ));
  }

  #[test]
  fn desugars_structural_forms_and_compound_predicates() {
    // (identity 7) -> 7
    let mut id_expr = core_call("identity", vec![num_lit(7.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut id_expr);
    assert!(matches!(id_expr.kind, TypedExprKind::Literal(TypedLiteral::Number(7.0))));

    // (not= 1 2) -> Not(NativeEquals(1, 2))
    let mut neq = core_call("not=", vec![num_lit(1.0), num_lit(2.0)], CalcitTypeAnnotation::Bool);
    desugar_typed_expr(&mut neq);
    assert!(matches!(
      &neq.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args
      } if args.len() == 1 && matches!(
        &args[0].kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeEquals,
          args: inner
        } if inner.len() == 2
      )
    ));

    // (non-nil? 1) -> Not(NilQuestion(1))
    let mut nn = core_call("non-nil?", vec![num_lit(1.0)], CalcitTypeAnnotation::Bool);
    desugar_typed_expr(&mut nn);
    assert!(matches!(
      &nn.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args
      } if args.len() == 1 && matches!(
        &args[0].kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NilQuestion,
          args: inner
        } if inner.len() == 1
      )
    ));

    // (reset! r 1) -> ResetRef
    let mut reset = core_call("reset!", vec![num_lit(0.0), num_lit(1.0)], CalcitTypeAnnotation::Unit);
    desugar_typed_expr(&mut reset);
    assert!(matches!(reset.kind, TypedExprKind::ResetRef { .. }));

    // (&fn:call f 1) -> CallDynamic
    let mut fncall = core_call("&fn:call", vec![num_lit(0.0), num_lit(1.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut fncall);
    assert!(matches!(
      &fncall.kind,
      TypedExprKind::CallDynamic { args, .. } if args.len() == 1
    ));

    // (&tuple 1 2) -> TupleLiteral
    let mut tup = core_call("&tuple", vec![num_lit(1.0), num_lit(2.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut tup);
    assert!(matches!(
      &tup.kind,
      TypedExprKind::TupleLiteral { elements } if elements.len() == 2
    ));
  }

  #[test]
  fn canonicalizes_alias_procs_and_core_names() {
    let mut p = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      TypedExprKind::CallProc {
        proc: CalcitProc::Append,
        args: vec![num_lit(0.0), num_lit(1.0)],
      },
    );
    desugar_typed_expr(&mut p);
    assert!(matches!(
      p.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAppend,
        ..
      }
    ));

    let mut len_call = core_call("internal/&core-len-list-impl", vec![num_lit(0.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut len_call);
    assert!(matches!(
      &len_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "count" && args.is_empty()
    ));

    let mut map_call = core_call("&list:map", vec![num_lit(0.0), num_lit(1.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut map_call);
    assert!(matches!(
      &map_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "map" && args.len() == 1
    ));

    let mut stdin_call = core_call("read-stdin-text", vec![], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut stdin_call);
    assert!(matches!(
      &stdin_call.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeReadStdinText,
        args
      } if args.len() == 2
    ));

    let mut max_call = core_call("&list:max", vec![num_lit(0.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut max_call);
    assert!(matches!(
      &max_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "max" && args.is_empty()
    ));

    let mut json_call = core_call("json-stringify", vec![num_lit(1.0)], CalcitTypeAnnotation::String);
    desugar_typed_expr(&mut json_call);
    assert!(matches!(
      &json_call.kind,
      TypedExprKind::CallDirect { callee_def, args, .. } if callee_def.as_ref() == "json:stringify" && args.len() == 1
    ));

    let mut fs_call = core_call("fs-path:read-text", vec![num_lit(0.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut fs_call);
    assert!(matches!(
      &fs_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "read-text" && args.is_empty()
    ));

    let mut strip_call = core_call("strip-prefix", vec![num_lit(0.0), num_lit(1.0)], CalcitTypeAnnotation::String);
    desugar_typed_expr(&mut strip_call);
    assert!(matches!(
      &strip_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "strip-prefix" && args.len() == 1
    ));
  }

  #[test]
  fn desugars_variadic_set_map_empty_helpers_and_option_result_facades() {
    // (union a b c) -> NativeUnion(NativeUnion(a, b), c)
    let set_ty = CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number));
    let mut union3 = core_call("union", vec![num_lit(1.0), num_lit(2.0), num_lit(3.0)], set_ty.clone());
    desugar_typed_expr(&mut union3);
    assert!(matches!(
      &union3.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeUnion,
        args
      } if args.len() == 2 && matches!(
        &args[0].kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeUnion,
          args: inner
        } if inner.len() == 2
      )
    ));

    // (union) -> SetLiteral([])
    let mut union0 = core_call("union", vec![], set_ty);
    desugar_typed_expr(&mut union0);
    assert!(matches!(
      &union0.kind,
      TypedExprKind::SetLiteral { elements, .. } if elements.is_empty()
    ));

    // (merge a b) -> NativeMerge(a, b)
    let map_ty = CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::Number));
    let mut merge2 = core_call("merge", vec![num_lit(1.0), num_lit(2.0)], map_ty);
    desugar_typed_expr(&mut merge2);
    assert!(matches!(
      &merge2.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMerge,
        args
      } if args.len() == 2
    ));

    // (&str:empty x) -> Do([x, Literal("")])
    let mut str_empty = core_call("&str:empty", vec![num_lit(1.0)], CalcitTypeAnnotation::String);
    desugar_typed_expr(&mut str_empty);
    assert!(matches!(
      &str_empty.kind,
      TypedExprKind::Do(xs) if xs.len() == 2 && matches!(&xs[1].kind, TypedExprKind::Literal(TypedLiteral::Str(s)) if s.is_empty())
    ));

    // (option:ok-or opt err) -> CallMethod(opt, "ok-or", [err])
    let mut ok_or = core_call("option:ok-or", vec![num_lit(1.0), num_lit(2.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut ok_or);
    assert!(matches!(
      &ok_or.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "ok-or" && args.len() == 1
    ));

    // (result:or-else res f) -> CallMethod(res, "or-else", [f])
    let mut or_else = core_call("result:or-else", vec![num_lit(1.0), num_lit(2.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut or_else);
    assert!(matches!(
      &or_else.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "or-else" && args.len() == 1
    ));

    // (reverse xs) -> CallProc(NativeListReverse, [xs])
    let mut rev = core_call(
      "reverse",
      vec![num_lit(1.0)],
      CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)),
    );
    desugar_typed_expr(&mut rev);
    assert!(matches!(
      &rev.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListReverse,
        args
      } if args.len() == 1
    ));

    // (get-args) -> CallProc(GetArgs, [])
    let mut ga = core_call(
      "get-args",
      vec![],
      CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)),
    );
    desugar_typed_expr(&mut ga);
    assert!(matches!(
      &ga.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::GetArgs,
        args
      } if args.is_empty()
    ));
  }

  #[test]
  fn preserves_binary_numeric_min_and_max() {
    let mut bmin = core_call("&min", vec![num_lit(1.0), num_lit(2.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut bmin);
    assert!(matches!(
      &bmin.kind,
      TypedExprKind::CallDirect { callee_ns, callee_def, args }
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&min" && args.len() == 2
    ));

    let mut bmax = core_call("&max", vec![num_lit(3.0), num_lit(4.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut bmax);
    assert!(matches!(
      &bmax.kind,
      TypedExprKind::CallDirect { callee_ns, callee_def, args }
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&max" && args.len() == 2
    ));
  }

  #[test]
  fn desugars_phase5_wasi_and_trait_facades() {
    let mut to_str_call = core_call("to-string", vec![num_lit(42.0)], CalcitTypeAnnotation::String);
    desugar_typed_expr(&mut to_str_call);
    assert!(matches!(
      &to_str_call.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "to-string" && args.is_empty()
    ));

    let mut fs_path_call = core_call("fs:path", vec![num_lit(0.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut fs_path_call);
    assert!(matches!(
      &fs_path_call.kind,
      TypedExprKind::StructConstruct { fields, .. } if fields.len() == 1 && fields[0].0.ref_str() == "value"
    ));

    let mut wait_call = core_call("wait-ms", vec![num_lit(5.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut wait_call);
    assert!(matches!(
      &wait_call.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeWaitMs,
        args
      } if args.len() == 3
    ));

    let mut rand_call = core_call("secure-random-bytes", vec![num_lit(16.0)], CalcitTypeAnnotation::Dynamic);
    desugar_typed_expr(&mut rand_call);
    assert!(matches!(
      &rand_call.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeSecureRandomBytes,
        args
      } if args.len() == 3
    ));
  }

  #[test]
  fn desugars_list_fold_direct_and_method_to_native_list_foldl_with_non_list_fallback() {
    let list_num_ty = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number));
    let xs_list = TypedExpr::new(
      Arc::new(list_num_ty),
      TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::Number),
        elements: vec![num_lit(1.0), num_lit(2.0)],
      },
    );
    let reducer = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::Local {
        sym: Arc::from("f"),
        idx: 0,
      },
    );

    // CallDirect("calcit.core", "fold", [List<Number>, init, f]) -> CallProc(NativeListFoldl, [xs, init, f])
    let mut direct_list_fold = core_call(
      "fold",
      vec![xs_list.clone(), num_lit(0.0), reducer.clone()],
      CalcitTypeAnnotation::Number,
    );
    desugar_typed_expr(&mut direct_list_fold);
    match &direct_list_fold.kind {
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldl,
        args,
      } => {
        assert_eq!(args.len(), 3);
        assert!(matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::List(_)));
        assert!(matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(0.0))));
        assert!(matches!(args[2].kind, TypedExprKind::Local { .. }));
      }
      other => panic!("expected NativeListFoldl for List fold, got {other:?}"),
    }

    // CallDirect("calcit.core", "fold", [Dynamic, init, f]) -> preserved for non-List fallback
    let xs_dyn = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::Local {
        sym: Arc::from("xs"),
        idx: 1,
      },
    );
    let mut direct_dyn_fold = core_call(
      "fold",
      vec![xs_dyn.clone(), num_lit(0.0), reducer.clone()],
      CalcitTypeAnnotation::Dynamic,
    );
    desugar_typed_expr(&mut direct_dyn_fold);
    assert!(matches!(
      &direct_dyn_fold.kind,
      TypedExprKind::CallDirect { callee_ns, callee_def, args }
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "fold" && args.len() == 3
    ));

    // CallMethod(List<Number>, "fold", [init, f]) -> CallProc(NativeListFoldl, [xs, init, f])
    let mut method_list_fold = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::CallMethod {
        receiver: Box::new(xs_list),
        method: Arc::from("fold"),
        args: vec![num_lit(0.0), reducer.clone()],
      },
    );
    desugar_typed_expr(&mut method_list_fold);
    assert!(matches!(
      &method_list_fold.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldl,
        args
      } if args.len() == 3 && matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::List(_))
    ));

    // CallMethod(Dynamic, "fold", [init, f]) -> preserved for non-List fallback (e.g. Option/Result)
    let mut method_dyn_fold = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::CallMethod {
        receiver: Box::new(xs_dyn),
        method: Arc::from("fold"),
        args: vec![num_lit(0.0), reducer],
      },
    );
    desugar_typed_expr(&mut method_dyn_fold);
    assert!(matches!(
      &method_dyn_fold.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "fold" && args.len() == 2
    ));
  }

  fn pure_trait_ref(name: &str) -> TypedExpr {
    TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::GlobalRef {
        ns: Arc::from(CORE_NS),
        def: Arc::from(name),
        def_id: None,
      },
    )
  }

  fn local_var(sym: &str, idx: u16, ty: CalcitTypeAnnotation) -> TypedExpr {
    TypedExpr::new(Arc::new(ty), TypedExprKind::Local { sym: Arc::from(sym), idx })
  }

  #[test]
  fn fuses_trait_call_get_with_unwrap_or_on_list_option_list_and_buffer() {
    let opt_num_ty = CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
    let opt_opt_num_ty = CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![Arc::new(opt_num_ty.clone())]));

    // 1. TraitCall(.get) + CallMethod(.unwrap-or) on List<Number>, preserving ty and location
    let xs_num = local_var("xs", 0, CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
    let trait_get_num = TypedExpr::new(
      Arc::new(opt_num_ty.clone()),
      TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(pure_trait_ref("Indexable")),
        method: cirru_edn::EdnTag::new("get"),
        receiver: Box::new(xs_num),
        args: vec![num_lit(2.0)],
      },
    );
    let loc = Some(Arc::new(crate::calcit::NodeLocation::new(
      Arc::from("app.main"),
      Arc::from("demo"),
      Arc::new(vec![0, 1]),
    )));
    let mut fused_num = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::CallMethod {
        receiver: Box::new(trait_get_num),
        method: Arc::from(".unwrap-or"),
        args: vec![num_lit(99.0)],
      },
    )
    .with_location(loc.clone());
    desugar_typed_expr(&mut fused_num);
    assert_eq!(fused_num.ty.as_ref(), &CalcitTypeAnnotation::Number);
    assert_eq!(fused_num.location, loc);
    match &fused_num.kind {
      TypedExprKind::CallMethod { receiver, method, args } => {
        assert_eq!(method.as_ref(), "get-or");
        assert!(matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "xs"));
        assert_eq!(args.len(), 2);
        assert!(matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(2.0))));
        assert!(matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(99.0))));
      }
      other => panic!("expected fused CallMethod(get-or), got {other:?}"),
    }

    // 2. TraitCall(.get) + TraitCall(.unwrap-or) on List<Option<Number>>
    let xs_opt = local_var("xs-opt", 1, CalcitTypeAnnotation::List(Arc::new(opt_num_ty.clone())));
    let default_opt = local_var("fallback", 2, opt_num_ty.clone());
    let trait_get_opt = TypedExpr::new(
      Arc::new(opt_opt_num_ty),
      TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(pure_trait_ref("Indexable")),
        method: cirru_edn::EdnTag::new("get"),
        receiver: Box::new(xs_opt),
        args: vec![num_lit(0.0)],
      },
    );
    let mut fused_opt = TypedExpr::new(
      Arc::new(opt_num_ty.clone()),
      TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(pure_trait_ref("Option")),
        method: cirru_edn::EdnTag::new("unwrap-or"),
        receiver: Box::new(trait_get_opt),
        args: vec![default_opt],
      },
    );
    desugar_typed_expr(&mut fused_opt);
    assert_eq!(fused_opt.ty.as_ref(), &opt_num_ty);
    match &fused_opt.kind {
      TypedExprKind::CallMethod { receiver, method, args } => {
        assert_eq!(method.as_ref(), "get-or");
        assert!(matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "xs-opt"));
        assert_eq!(args.len(), 2);
        assert!(matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(0.0))));
        assert!(matches!(&args[1].kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "fallback"));
      }
      other => panic!("expected fused CallMethod(get-or) for List<Option<Number>>, got {other:?}"),
    }

    // 3. TraitCall(.get) + TraitCall(.unwrap-or) on Buffer
    let buf = local_var("buf", 3, CalcitTypeAnnotation::Buffer);
    let trait_get_buf = TypedExpr::new(
      Arc::new(opt_num_ty),
      TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(pure_trait_ref("Indexable")),
        method: cirru_edn::EdnTag::new("get"),
        receiver: Box::new(buf),
        args: vec![num_lit(4.0)],
      },
    );
    let mut fused_buf = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::TraitCall {
        trait_def: None,
        trait_ref: Box::new(pure_trait_ref("Option")),
        method: cirru_edn::EdnTag::new("unwrap-or"),
        receiver: Box::new(trait_get_buf),
        args: vec![num_lit(0.0)],
      },
    );
    desugar_typed_expr(&mut fused_buf);
    match &fused_buf.kind {
      TypedExprKind::CallMethod { receiver, method, args } => {
        assert_eq!(method.as_ref(), "get-or");
        assert!(matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "buf"));
        assert_eq!(args.len(), 2);
        assert!(matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(4.0))));
        assert!(matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(0.0))));
      }
      other => panic!("expected fused CallMethod(get-or) for Buffer, got {other:?}"),
    }
  }

  #[test]
  fn fuses_method_get_and_core_nth_with_option_unwrap_or_and_desugars_direct_get_or() {
    let opt_num_ty = CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));
    let xs = local_var("xs", 0, CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
    let buf = local_var("buf", 1, CalcitTypeAnnotation::Buffer);

    // CallMethod(.get) + CallDirect("calcit.core", "option:unwrap-or")
    let method_get = TypedExpr::new(
      Arc::new(opt_num_ty.clone()),
      TypedExprKind::CallMethod {
        receiver: Box::new(xs.clone()),
        method: Arc::from("get"),
        args: vec![num_lit(1.0)],
      },
    );
    let mut expr1 = core_call("option:unwrap-or", vec![method_get, num_lit(-1.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut expr1);
    assert!(matches!(
      &expr1.kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "get-or"
        && matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "xs")
        && args.len() == 2
        && matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(1.0)))
        && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(-1.0)))
    ));

    // CallDirect("calcit.core", "nth") + CallDirect("calcit.core", "option:unwrap-or")
    let core_nth = core_call("nth", vec![xs.clone(), num_lit(3.0)], opt_num_ty.clone());
    let mut expr2 = core_call("option:unwrap-or", vec![core_nth, num_lit(7.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut expr2);
    assert!(matches!(
      &expr2.kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "get-or"
        && matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "xs")
        && args.len() == 2
        && matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(3.0)))
        && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(7.0)))
    ));

    // CallDirect("calcit.core", "buffer:get") -> NativeBufferGet + option:unwrap-or -> CallMethod("get-or")
    let core_buf_get = core_call("buffer:get", vec![buf.clone(), num_lit(2.0)], opt_num_ty);
    let mut expr3 = core_call("option:unwrap-or", vec![core_buf_get, num_lit(0.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut expr3);
    assert!(matches!(
      &expr3.kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "get-or"
        && matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "buf")
        && args.len() == 2
        && matches!(args[0].kind, TypedExprKind::Literal(TypedLiteral::Number(2.0)))
        && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(0.0)))
    ));

    // CallDirect("calcit.core", "list:get-or", [List<Number>, idx, default]) -> CallMethod("get-or")
    let mut list_get_or = core_call("list:get-or", vec![xs, num_lit(0.0), num_lit(5.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut list_get_or);
    assert!(matches!(
      &list_get_or.kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "get-or"
        && matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "xs")
        && args.len() == 2
    ));

    // CallDirect("calcit.core", "buffer:get-or", [Buffer, idx, default]) -> CallMethod("get-or")
    let mut buf_get_or = core_call("buffer:get-or", vec![buf, num_lit(0.0), num_lit(5.0)], CalcitTypeAnnotation::Number);
    desugar_typed_expr(&mut buf_get_or);
    assert!(matches!(
      &buf_get_or.kind,
      TypedExprKind::CallMethod { receiver, method, args }
        if method.as_ref() == "get-or"
        && matches!(&receiver.kind, TypedExprKind::Local { sym, .. } if sym.as_ref() == "buf")
        && args.len() == 2
    ));

    // CallDirect("calcit.core", "list:get-or", [Dynamic, idx, default]) -> preserved
    let dyn_xs = local_var("dyn-xs", 2, CalcitTypeAnnotation::Dynamic);
    let mut dyn_list_get_or = core_call(
      "list:get-or",
      vec![dyn_xs, num_lit(0.0), num_lit(5.0)],
      CalcitTypeAnnotation::Dynamic,
    );
    desugar_typed_expr(&mut dyn_list_get_or);
    assert!(matches!(
      &dyn_list_get_or.kind,
      TypedExprKind::CallDirect { callee_ns, callee_def, args }
        if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "list:get-or" && args.len() == 3
    ));
  }

  #[test]
  fn does_not_fuse_map_get_or_native_list_nth() {
    let opt_num_ty = CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]));

    // Map .get + .unwrap-or must NOT fuse (preserve existing Map fast paths)
    let map_val = local_var(
      "m",
      0,
      CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::Number)),
    );
    let map_get = TypedExpr::new(
      Arc::new(opt_num_ty.clone()),
      TypedExprKind::CallMethod {
        receiver: Box::new(map_val),
        method: Arc::from("get"),
        args: vec![num_lit(0.0)],
      },
    );
    let mut map_unwrap = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::CallMethod {
        receiver: Box::new(map_get),
        method: Arc::from("unwrap-or"),
        args: vec![num_lit(42.0)],
      },
    );
    desugar_typed_expr(&mut map_unwrap);
    assert!(matches!(
      &map_unwrap.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "unwrap-or" && args.len() == 1
    ));

    // CalcitProc::NativeListNth + .unwrap-or must NOT fuse (NativeListNth traps out-of-bounds)
    let xs = local_var("xs", 1, CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
    let native_nth = TypedExpr::new(
      Arc::new(opt_num_ty.clone()),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListNth,
        args: vec![xs, num_lit(0.0)],
      },
    );
    let mut nth_unwrap = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Number),
      TypedExprKind::CallMethod {
        receiver: Box::new(native_nth),
        method: Arc::from("unwrap-or"),
        args: vec![num_lit(42.0)],
      },
    );
    desugar_typed_expr(&mut nth_unwrap);
    assert!(matches!(
      &nth_unwrap.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "unwrap-or" && args.len() == 1
    ));

    // List<Dynamic> + .unwrap-or must NOT fuse
    let dyn_list = local_var("dxs", 2, CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic)));
    let dyn_get = TypedExpr::new(
      Arc::new(opt_num_ty),
      TypedExprKind::CallMethod {
        receiver: Box::new(dyn_list),
        method: Arc::from("get"),
        args: vec![num_lit(0.0)],
      },
    );
    let mut dyn_unwrap = TypedExpr::new(
      Arc::new(CalcitTypeAnnotation::Dynamic),
      TypedExprKind::CallMethod {
        receiver: Box::new(dyn_get),
        method: Arc::from("unwrap-or"),
        args: vec![num_lit(42.0)],
      },
    );
    desugar_typed_expr(&mut dyn_unwrap);
    assert!(matches!(
      &dyn_unwrap.kind,
      TypedExprKind::CallMethod { method, args, .. } if method.as_ref() == "unwrap-or" && args.len() == 1
    ));
  }
}
