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

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation};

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

  // Canonicalize alias CalcitProcs into a single representative proc.
  if let TypedExprKind::CallProc { proc, .. } = &mut expr.kind {
    *proc = canonicalize_proc(*proc);
    return;
  }

  // Desugar surface `calcit.core` direct calls into minimal Core IR.
  let is_core_direct = matches!(
    &expr.kind,
    TypedExprKind::CallDirect { callee_ns, .. } if callee_ns.as_ref() == CORE_NS
  );
  if !is_core_direct {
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
  let mut iter = args.into_iter();
  let mut acc = iter.next().expect("fold_left_binary_proc requires >= 2 args");
  let rest_len = iter.len();
  for (i, next) in iter.enumerate() {
    let is_last = i + 1 == rest_len;
    let step_ty = if is_last {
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

    // Lists
    ("append", 2) => Some(CalcitProc::NativeListAppend),
    ("prepend", 2) => Some(CalcitProc::NativeListPrepend),
    ("butlast", 1) => Some(CalcitProc::NativeListButlast),
    ("range", 1..=3) => Some(CalcitProc::NativeListRange),
    ("sort", 1 | 2) => Some(CalcitProc::NativeListSort),
    ("distinct", 1) => Some(CalcitProc::NativeListDistinct),
    ("&list:foldl-shortcut", 4) => Some(CalcitProc::NativeListFoldlShortcut),

    // Maps, sets & buffers
    ("keys" | "&map:keys", 1) => Some(CalcitProc::NativeMapKeys),
    ("values" | "vals" | "&map:vals", 1) => Some(CalcitProc::NativeMapVals),
    ("&map:to-list", 1) => Some(CalcitProc::NativeMapToList),
    ("to-pairs", 1) => Some(CalcitProc::ToPairs),
    ("&set:to-list", 1) => Some(CalcitProc::NativeSetToList),
    ("destruct-set", 1) => Some(CalcitProc::NativeSetDestruct),
    ("destruct-map", 1) => Some(CalcitProc::NativeMapDestruct),
    ("str:to-utf8-bytes" | "string-to-utf8" | "&buffer:from-utf8", 1) => Some(CalcitProc::NativeBufferFromUtf8),

    // Refs
    ("ref", 1) => Some(CalcitProc::Ref),
    ("deref", 1) => Some(CalcitProc::AtomDeref),

    // Nominal struct / enum ops
    ("try-struct-assoc", 3) => Some(CalcitProc::NativeStructTryWith),
    ("contains-field?" | "internal/&core-contains-field-struct-impl", 2) => Some(CalcitProc::NativeStructContains),
    ("struct-definition", 1) => Some(CalcitProc::NativeStructDefinition),
    ("enum-definition", 1) => Some(CalcitProc::NativeEnumDefinition),
    ("try-struct->map", 1) => Some(CalcitProc::NativeStructTryToMap),
    ("::" | "&::", n) if n >= 1 => Some(CalcitProc::NativeEnum),

    _ => None,
  }
}

fn canonicalize_core_alias(def_name: &str) -> Option<&'static str> {
  match def_name {
    "len"
    | "internal/&core-len-list-impl"
    | "internal/&core-len-map-impl"
    | "internal/&core-len-set-impl"
    | "internal/&core-len-string-impl"
    | "internal/&core-countable-list-impl"
    | "internal/&core-countable-map-impl"
    | "internal/&core-countable-set-impl"
    | "internal/&core-countable-string-impl"
    | "internal/&core-countable-struct-impl" => Some("count"),
    "flat-map" => Some("mapcat"),
    "sort-by" => Some("&list:sort-by"),
    "&<=" => Some("<="),
    "&>=" => Some(">="),
    "&min" => Some("min"),
    "&max" => Some("max"),
    "&merge" => Some("merge"),
    "join" | "join-str" => Some("join-string"),
    "interpose" => Some("intersperse"),
    "buffer-to-utf8" => Some("buffer:to-utf8"),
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
      TypedExprKind::CallDirect { callee_def, .. } if callee_def.as_ref() == "count"
    ));
  }
}
