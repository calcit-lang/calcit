//! Import and proc call return-type inference and generic instantiation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::type_annotation::{collect_bare_type_var_names, collect_raw_type_var_names};
use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImport, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE,
};
use crate::program;

use super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedParam};
use super::audit::is_dynamic_expr_type;
use super::hof_specialize::compose_fn_map_signature;
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  collect_type_var_bindings, infer_homogeneous_type, resolve_enum_def_from_type, resolve_struct_field_by_index,
  resolve_struct_field_by_name,
};
use super::lower_program::{
  extract_embedded_hint_fn_schema, fn_type_from_typed_fn, qualify_enum_def_in_ns, qualify_struct_def_in_ns, qualify_trait_def_in_ns,
  resolve_named_enum_def, resolve_named_struct_def, resolve_named_trait_def,
};
use super::{normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

pub(super) fn infer_import_call_return_type(
  import: &CalcitImport,
  callee_ty: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if import.ns.as_ref() == CORE_NS {
    let closed_arith = match import.def.as_ref() {
      "+" | "*" => infer_typed_expr_closed_numeric_arithmetic(args, false, false),
      "-" => infer_typed_expr_closed_numeric_arithmetic(args, args.len() == 1, false),
      "inc" | "dec" if args.len() == 1 => infer_typed_expr_closed_numeric_arithmetic(args, false, true),
      _ => None,
    };
    if let Some(refined) = closed_arith {
      return refined;
    }
    let cb_ret = args
      .last()
      .and_then(|cb| cb.ty.resolve_to_fn())
      .map(|sig| sig.return_type.clone())
      .filter(|ret| !is_dynamic_expr_type(ret) && !ret.contains_type_var());
    if let Some(elem_ty) = cb_ret {
      let arg_tys: Vec<_> = args.iter().map(|a| a.ty.clone()).collect();
      if let Some(ret) = CalcitTypeAnnotation::homogeneous_tuple_map_return_for_args(
        import.def.as_ref(),
        &arg_tys,
        &elem_ty,
        true,
        CalcitTypeAnnotation::expand_schema_alias,
      ) {
        return ret;
      }
    }
  }
  let Some(fn_sig) = callee_ty.resolve_to_fn() else {
    return DYNAMIC_TYPE.clone();
  };
  let args_have_never = args.iter().any(|a| a.ty.contains_never());
  if !fn_sig.cases.is_empty()
    && let Some(case_ret) = instantiate_matching_fn_case(&fn_sig, args, args_have_never)
  {
    return case_ret;
  }
  let instantiated = instantiate_fn_signature_return(&fn_sig, args);
  if import.ns.as_ref() == CORE_NS
    && (is_dynamic_expr_type(&instantiated) || instantiated.contains_type_var() || (!args_have_never && instantiated.contains_never()))
    && let Some(fallback) = infer_core_polymorphic_call_return(import.def.as_ref(), args)
  {
    return fallback;
  }
  if !is_dynamic_expr_type(&instantiated) && !instantiated.contains_type_var() {
    return instantiated;
  }
  instantiated
}

pub(super) fn instantiate_matching_fn_case(
  fn_sig: &CalcitFnTypeAnnotation,
  args: &[TypedExpr],
  args_have_never: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let first_arg_expanded = CalcitTypeAnnotation::expand_schema_alias(&args.first()?.ty);
  let first_arg_ty = first_arg_expanded.as_ref();
  for case in fn_sig.cases.iter() {
    let Some(expected_first) = case.arg_types.first() else {
      continue;
    };
    if !case_receiver_shape_matches(expected_first.as_ref(), first_arg_ty) {
      continue;
    }
    let ret = instantiate_fn_signature_return(case, args);
    if !matches!(ret.as_ref(), CalcitTypeAnnotation::Dynamic) && !ret.contains_type_var() && (args_have_never || !ret.contains_never())
    {
      return Some(ret);
    }
  }
  None
}

fn case_receiver_shape_matches(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  match (expected, actual) {
    (CalcitTypeAnnotation::List(exp_item), CalcitTypeAnnotation::List(act_item)) => case_list_item_shape_matches(exp_item, act_item),
    (CalcitTypeAnnotation::List(exp_item), CalcitTypeAnnotation::Tuple(slots)) => {
      CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_none_or(|act_item| case_list_item_shape_matches(exp_item, act_item))
    }
    (CalcitTypeAnnotation::Set(_), CalcitTypeAnnotation::Set(_))
    | (CalcitTypeAnnotation::Map(_, _), CalcitTypeAnnotation::Map(_, _))
    | (CalcitTypeAnnotation::String, CalcitTypeAnnotation::String)
    | (CalcitTypeAnnotation::Number, CalcitTypeAnnotation::Number) => true,
    _ => false,
  }
}

fn case_list_item_shape_matches(expected: &Arc<CalcitTypeAnnotation>, actual: &Arc<CalcitTypeAnnotation>) -> bool {
  if matches!(expected.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic)
    || matches!(actual.as_ref(), CalcitTypeAnnotation::Never)
  {
    return true;
  }
  let exp = CalcitTypeAnnotation::expand_schema_alias(expected);
  let act = CalcitTypeAnnotation::expand_schema_alias(actual);
  match (exp.as_ref(), act.as_ref()) {
    (CalcitTypeAnnotation::Tuple(es), CalcitTypeAnnotation::Tuple(as_)) => {
      es.len() == as_.len() && es.iter().zip(as_.iter()).all(|(e, a)| case_list_item_shape_matches(e, a))
    }
    (CalcitTypeAnnotation::List(e), CalcitTypeAnnotation::List(a)) => case_list_item_shape_matches(e, a),
    (CalcitTypeAnnotation::Map(ek, ev), CalcitTypeAnnotation::Map(ak, av)) => {
      case_list_item_shape_matches(ek, ak) && case_list_item_shape_matches(ev, av)
    }
    (CalcitTypeAnnotation::Set(e), CalcitTypeAnnotation::Set(a)) => case_list_item_shape_matches(e, a),
    (CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic, _) | (_, CalcitTypeAnnotation::Never) => true,
    _ => exp == act,
  }
}

pub(super) fn instantiate_fn_signature_return(fn_sig: &CalcitFnTypeAnnotation, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if fn_sig.generics.is_empty() {
    return fn_sig.return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut dynamic_in_args: HashSet<Arc<str>> = HashSet::new();
  for (expected, arg) in fn_sig.arg_types.iter().zip(args.iter()) {
    if arg.ty.contains_dynamic() {
      collect_bare_type_var_names(expected, &mut dynamic_in_args);
    }
    collect_type_var_bindings(expected, &arg.ty, &mut bindings);
  }
  if let Some(rest_expected) = &fn_sig.rest_type {
    for arg in args.iter().skip(fn_sig.arg_types.len()) {
      if arg.ty.contains_dynamic() {
        collect_bare_type_var_names(rest_expected, &mut dynamic_in_args);
      }
      collect_type_var_bindings(rest_expected, &arg.ty, &mut bindings);
    }
  }
  let mut ret_vars = Vec::new();
  fn_sig.return_type.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(v) = node {
      ret_vars.push(v.clone());
    }
    true
  });
  for generic in fn_sig.generics.iter() {
    let bare = CalcitTypeAnnotation::canonical_type_var_name(generic);
    let bound = crate::calcit::type_annotation::lookup_type_var_binding(&bindings, generic)
      .cloned()
      .unwrap_or_else(|| {
        if dynamic_in_args.contains(bare) {
          DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      });
    crate::calcit::type_annotation::insert_type_var_binding(&mut bindings, generic, bound.clone());
    for raw_v in &ret_vars {
      if CalcitTypeAnnotation::canonical_type_var_name(raw_v) == bare {
        bindings.entry(raw_v.clone()).or_insert_with(|| bound.clone());
      }
    }
  }
  fn_sig
    .return_type
    .substitute_type_vars_with_where_bounds(&bindings, &fn_sig.where_bounds)
}

fn shortcut_payload_matches(pay_ty: &Arc<CalcitTypeAnnotation>, expected_ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if is_dynamic_expr_type(pay_ty) {
    return false;
  }
  if matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  let joined = infer_homogeneous_type([pay_ty, expected_ty].into_iter());
  !is_dynamic_expr_type(&joined)
    && CalcitTypeAnnotation::expand_schema_alias(&joined) == CalcitTypeAnnotation::expand_schema_alias(expected_ty)
}

fn shortcut_tail_payload_compatible(
  expr: &TypedExpr,
  acc_ty: &Arc<CalcitTypeAnnotation>,
  ret_ty: &Arc<CalcitTypeAnnotation>,
  local_scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
) -> bool {
  super::ast::visit_shortcut_fold_tails(expr, local_scope, &|t| t.clone(), &mut |ctrl_expr, ctrl_ty, pay_ty| {
    if !matches!(
      CalcitTypeAnnotation::expand_schema_alias(ctrl_ty).as_ref(),
      CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Never
    ) || is_dynamic_expr_type(pay_ty)
    {
      return false;
    }
    match &ctrl_expr.kind {
      TypedExprKind::Literal(TypedLiteral::Bool(false)) => shortcut_payload_matches(pay_ty, acc_ty),
      TypedExprKind::Literal(TypedLiteral::Bool(true)) => shortcut_payload_matches(pay_ty, ret_ty),
      _ => shortcut_payload_matches(pay_ty, acc_ty) && shortcut_payload_matches(pay_ty, ret_ty),
    }
  })
}

fn shortcut_reducer_payload_compatible(
  reducer: &TypedExpr,
  acc_ty: &Arc<CalcitTypeAnnotation>,
  ret_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  if let Some(sig) = reducer.ty.resolve_to_fn() {
    if matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never) {
      return true;
    }
    if let Some((cb_acc, cb_ret)) = sig.return_type.extract_fold_step_inners() {
      return !sig.is_async_invocation() && shortcut_payload_matches(&cb_acc, acc_ty) && shortcut_payload_matches(&cb_ret, ret_ty);
    }
  }
  match &reducer.kind {
    TypedExprKind::Lambda(lambda) => {
      if !lambda.is_shortcut_reducer() {
        return false;
      }
      let Some(tail) = lambda.body.last() else {
        return false;
      };
      let mut local_scope = HashMap::new();
      let p0_ty = if matches!(lambda.params[0].ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
        acc_ty.clone()
      } else {
        lambda.params[0].ty.clone()
      };
      local_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      local_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), lambda.params[1].ty.clone());
      shortcut_tail_payload_compatible(tail, acc_ty, ret_ty, &local_scope)
    }
    TypedExprKind::GlobalRef { .. } => true,
    _ => false,
  }
}

fn infer_shortcut_fold_call_return(args: &[TypedExpr]) -> Option<Arc<CalcitTypeAnnotation>> {
  let [_, init, default_val, reducer] = args else {
    return None;
  };
  let acc_ty = &init.ty;
  let mut ret_ty = default_val.ty.clone();
  if is_dynamic_expr_type(acc_ty) || is_dynamic_expr_type(&ret_ty) {
    return None;
  }
  if let Some(sig) = reducer.ty.resolve_to_fn()
    && let Some((cb_acc, cb_ret)) = sig.return_type.extract_fold_step_inners()
  {
    if is_dynamic_expr_type(&cb_acc) || is_dynamic_expr_type(&cb_ret) {
      return None;
    }
    if ret_ty.contains_never() {
      let joined = infer_homogeneous_type([&ret_ty, &cb_ret].into_iter());
      if !is_dynamic_expr_type(&joined) {
        ret_ty = joined;
      }
    }
  }
  if !shortcut_reducer_payload_compatible(reducer, acc_ty, &ret_ty) {
    None
  } else {
    Some(ret_ty)
  }
}

pub(crate) fn project_typed_access_step(base_ty: &Arc<CalcitTypeAnnotation>, step: &TypedExpr) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_schema_alias(base_ty);
  match expanded.as_ref() {
    T::Struct(..) | T::TypeRef(..) if expanded.resolve_to_struct().is_some() => {
      let tag = extract_literal_tag_expr(step)?;
      resolve_struct_field_by_name(&expanded, tag.ref_str()).map(|(_, ty)| ty)
    }
    T::Map(key_ty, val_ty) if !matches!(key_ty.as_ref(), T::Never) => {
      step.ty.as_ref().is_compatible_with(key_ty.as_ref()).then(|| val_ty.clone())
    }
    T::Tuple(slots) => {
      let idx = step.as_non_negative_int_literal()?;
      slots.get(idx).cloned()
    }
    T::List(elem_ty) => matches!(step.ty.as_ref(), T::Number | T::Numeric(_)).then(|| elem_ty.clone()),
    T::String => matches!(step.ty.as_ref(), T::Number | T::Numeric(_)).then(|| Arc::new(T::String)),
    _ if resolve_enum_def_from_type(&expanded).is_some() => {
      let lit_idx = step.as_non_negative_int_literal()?;
      if lit_idx == 0 {
        let enum_def = resolve_enum_def_from_type(&expanded)?;
        return (!CalcitTypeAnnotation::is_anonymous_enum_def(&enum_def)).then(|| Arc::new(T::Tag));
      }
      let enum_def = resolve_enum_def_from_type(&expanded)?;
      homogeneous_enum_nth_types(&expanded, &enum_def, Some(lit_idx))
    }
    _ => None,
  }
}

pub(crate) fn infer_typed_get_in_return(base_ty: &Arc<CalcitTypeAnnotation>, path: &TypedExpr) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  let steps: &[TypedExpr] = match &path.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::List,
      args,
    } => args,
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => elements,
    _ => return None,
  };
  let mut current = base_ty.clone();
  for step in steps {
    if let T::Nullable(inner) = current.as_ref() {
      current = inner.clone();
    }
    current = project_typed_access_step(&current, step)?;
  }
  if let T::Nullable(inner) = current.as_ref() {
    current = inner.clone();
  }
  (!is_dynamic_expr_type(&current) && !matches!(current.as_ref(), T::Never | T::Nil)).then(|| T::core_option_type(current))
}

fn infer_core_polymorphic_call_return(def: &str, args: &[TypedExpr]) -> Option<Arc<CalcitTypeAnnotation>> {
  match (def, args) {
    ("&get-raw", [base, key]) => {
      let projected = project_typed_access_step(&base.ty, key)?;
      (!is_dynamic_expr_type(&projected) && !matches!(projected.as_ref(), CalcitTypeAnnotation::Never)).then_some(projected)
    }
    ("&get-in", [base, path]) => infer_typed_get_in_return(&base.ty, path),
    ("concat", []) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never)))),
    ("concat", [first, ..]) => Some(first.ty.clone()),
    ("slice", [xs, ..]) => Some(xs.ty.clone()),
    ("&list:foldl-shortcut", args) => infer_shortcut_fold_call_return(args),
    ("nth", [xs, idx]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => match idx.as_non_negative_int_literal() {
        Some(i) => slots.get(i).cloned(),
        None => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(CalcitTypeAnnotation::core_option_type),
      },
      _ => None,
    },
    ("first" | "last", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .cloned()
        .map(CalcitTypeAnnotation::core_option_type),
      _ => None,
    },
    ("assoc", [coll, rest @ ..]) if rest.len() >= 2 && rest.len().is_multiple_of(2) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(_) if rest.len() == 2 => expanded.homogeneous_tuple_as_list(),
        CalcitTypeAnnotation::List(elem) if rest.len() == 2 => {
          if elem.contains_never() {
            Some(Arc::new(CalcitTypeAnnotation::List(refine_never_type_slot(elem, &rest[1].ty))))
          } else {
            Some(coll.ty.clone())
          }
        }
        CalcitTypeAnnotation::Map(k, v) => {
          if k.contains_never() || v.contains_never() {
            let mut k_acc = k.clone();
            let mut v_acc = v.clone();
            for pair in rest.as_chunks::<2>().0 {
              k_acc = refine_never_type_slot(&k_acc, &pair[0].ty);
              v_acc = refine_never_type_slot(&v_acc, &pair[1].ty);
            }
            Some(Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc)))
          } else {
            Some(coll.ty.clone())
          }
        }
        CalcitTypeAnnotation::TypeVar(_) if rest.len() == 2 => Some(coll.ty.clone()),
        _ if rest.len() == 2 && (coll.ty.resolve_to_struct().is_some() || resolve_enum_def_from_type(&expanded).is_some()) => {
          Some(coll.ty.clone())
        }
        _ => None,
      }
    }
    ("dissoc", [coll, rest @ ..]) if !rest.is_empty() => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_) if rest.len() == 1 => Some(coll.ty.clone()),
        CalcitTypeAnnotation::Tuple(_) if rest.len() == 1 => expanded.homogeneous_tuple_as_list(),
        CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("update", [coll, _, _]) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ if coll.ty.resolve_to_struct().is_some() || resolve_enum_def_from_type(&expanded).is_some() => Some(coll.ty.clone()),
        _ => None,
      }
    }
    (
      "reverse" | "merge" | "include" | "exclude" | "union" | "difference" | "intersection" | "intersperse" | "interpose" | "take"
      | "take-last" | "drop" | "butlast" | "append" | "prepend" | "distinct" | "sort" | "select-keys" | "unselect-keys" | "conj"
      | "&list:sort-by" | "&map:filter-kv" | "&list:filter-pair" | "interleave",
      [coll, ..],
    ) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Set(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ if coll.ty.resolve_to_struct().is_some() => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("&apply-proc", [callee, ..]) => callee.ty.resolve_to_fn().map(|sig| sig.return_type.clone()),
    ("&fn:map", [f, g]) => {
      let f_sig = f.ty.resolve_to_fn()?;
      let g_sig = g.ty.resolve_to_fn()?;
      Some(compose_fn_map_signature(&f_sig, &g_sig))
    }
    ("&fn:mappend", [f, g]) => {
      if !is_dynamic_expr_type(&f.ty) {
        Some(f.ty.clone())
      } else if !is_dynamic_expr_type(&g.ty) {
        Some(g.ty.clone())
      } else {
        None
      }
    }
    ("&list:to-map", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(inner) => match CalcitTypeAnnotation::expand_schema_alias(inner).as_ref() {
        CalcitTypeAnnotation::Never => Some(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Never),
          Arc::new(CalcitTypeAnnotation::Never),
        ))),
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
          Some(Arc::new(CalcitTypeAnnotation::Map(slots[0].clone(), slots[1].clone())))
        }
        CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(elem.clone(), elem.clone()))),
        _ => None,
      },
      _ => None,
    },
    ("&list:apply", [_, fs]) => match CalcitTypeAnnotation::expand_schema_alias(&fs.ty).as_ref() {
      CalcitTypeAnnotation::List(f_ty) => f_ty
        .resolve_to_fn()
        .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone()))),
      CalcitTypeAnnotation::Tuple(slots) => slots
        .first()
        .and_then(|f_ty| f_ty.resolve_to_fn())
        .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone()))),
      _ => None,
    },
    ("&try-catch", [thunk, handler]) => {
      let body_ty = thunk.ty.resolve_to_fn().map(|sig| sig.return_type.clone());
      let catch_ty = handler.ty.resolve_to_fn().map(|sig| sig.return_type.clone());
      match (body_ty, catch_ty) {
        (Some(a), Some(b)) => Some(merge_branch_never_type_args(&a, &b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
      }
    }
    ("result:or-else", [res, cb]) => cb
      .ty
      .resolve_to_fn()
      .map(|sig| sig.return_type.clone())
      .or_else(|| Some(res.ty.clone())),
    ("map" | "&map:map", [m, cb])
      if matches!(
        CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref(),
        CalcitTypeAnnotation::Map(_, _)
      ) =>
    {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      match CalcitTypeAnnotation::expand_schema_alias(&out).as_ref() {
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
          Some(Arc::new(CalcitTypeAnnotation::Map(slots[0].clone(), slots[1].clone())))
        }
        CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(elem.clone(), elem.clone()))),
        _ => None,
      }
    }
    ("fold" | "foldl" | "reduce", [_, init, cb]) => {
      if let Some(cb_ret) = cb.ty.resolve_to_fn().map(|sig| sig.return_type.clone()) {
        Some(refine_never_type_slot(&init.ty, &cb_ret))
      } else {
        Some(init.ty.clone())
      }
    }
    ("map" | "&list:map" | "map-indexed", [xs, cb]) if matches!(xs.ty.as_ref(), CalcitTypeAnnotation::List(_)) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    ("map" | "&set:map", [xs, cb]) if matches!(xs.ty.as_ref(), CalcitTypeAnnotation::Set(_)) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::Set(out)))
    }
    (name, [recv, rest @ ..]) if name.starts_with("option:") || name.starts_with("result:") => {
      let method = name.split_once(':').map(|(_, m)| m).unwrap_or(name);
      infer_option_or_result_method_return_type(recv.ty.as_ref(), method, rest).or_else(|| {
        let expanded = CalcitTypeAnnotation::expand_schema_alias(&recv.ty);
        infer_option_or_result_method_return_type(expanded.as_ref(), method, rest)
      })
    }
    _ => None,
  }
}

pub(super) fn lookup_import_type(import: &CalcitImport, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  lookup_import_type_by_ns_def(&import.ns, &import.def, compiled)
}

thread_local! {
  static INFER_IMPORT_STACK: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

pub(super) fn lookup_import_type_by_ns_def(ns: &str, def_name: &str, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  if ns == CORE_NS && matches!(def_name, "println" | "eprintln" | "echo") {
    return CalcitTypeAnnotation::core_io_print_schema();
  }
  if let Some(def) = compiled.get(ns).and_then(|file| file.defs.get(def_name)) {
    // Prefer concrete nominal/trait definitions over generic `:struct-def` / `:enum-def` / `:trait` tag schemas.
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(s, ns, def_name))),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(e, ns, def_name))),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::trait_bound(qualify_trait_def_in_ns(t, ns, def_name))),
      Calcit::List(items) => match items.first() {
        Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
          if let Some(s) = resolve_named_struct_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(&s, ns, def_name)));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
          if let Some(e) = resolve_named_enum_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(&e, ns, def_name)));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
          if let Some(t) = resolve_named_trait_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::trait_bound(qualify_trait_def_in_ns(&t, ns, def_name)));
          }
        }
        _ => {}
      },
      _ => {}
    }
    if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return qualify_schema_type_refs_in_ns(&def.schema, ns);
    }
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      Calcit::UnionDef(_) => return Arc::new(CalcitTypeAnnotation::Tag),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::ImplDef(i.clone())),
      Calcit::List(items) => match items.first() {
        Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
          if let Some(s) = resolve_named_struct_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::StructDef(s));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
          if let Some(e) = resolve_named_enum_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::EnumDef(e));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => return Arc::new(CalcitTypeAnnotation::Tag),
        Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
          if let Some(t) = resolve_named_trait_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::trait_bound(t));
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
          if let Some(init_expr) = items.get(2) {
            let mut scope = HashMap::new();
            let lowered_init = lower_expr(init_expr, &mut scope, compiled);
            if !matches!(lowered_init.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              return Arc::new(CalcitTypeAnnotation::Ref(lowered_init.ty, Default::default()));
            }
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) => {
          if let Some(embedded) = extract_embedded_hint_fn_schema(items) {
            return qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&embedded), ns);
          }
          let key = (ns.to_owned(), def_name.to_owned());
          let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
          if entered {
            let inferred = crate::runner::preprocess::infer_static_type_from_expr(&def.preprocessed_code)
              .filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Fn(_)));
            INFER_IMPORT_STACK.with(|s| {
              s.borrow_mut().remove(&key);
            });
            if let Some(fn_ty) = inferred {
              return qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&fn_ty), ns);
            }
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) | Some(Calcit::Proc(CalcitProc::NativeImplNew)) => {}
        _ => {
          let key = (ns.to_owned(), def_name.to_owned());
          let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
          if entered {
            let mut scope = HashMap::new();
            let lowered_const = lower_expr(&def.preprocessed_code, &mut scope, compiled);
            INFER_IMPORT_STACK.with(|s| {
              s.borrow_mut().remove(&key);
            });
            if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              return qualify_schema_type_refs_in_ns(&lowered_const.ty, ns);
            }
          }
        }
      },
      other => {
        let key = (ns.to_owned(), def_name.to_owned());
        let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
        if entered {
          let mut scope = HashMap::new();
          let lowered_const = lower_expr(other, &mut scope, compiled);
          INFER_IMPORT_STACK.with(|s| {
            s.borrow_mut().remove(&key);
          });
          if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
            return qualify_schema_type_refs_in_ns(&lowered_const.ty, ns);
          }
        }
      }
    }
  }
  if let Some(val) = program::lookup_runtime_ready(ns, def_name) {
    match val {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s)),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e)),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::trait_bound(t)),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::ImplDef(i)),
      _ => {}
    }
  }
  qualify_schema_type_refs_in_ns(&program::lookup_def_schema(ns, def_name), ns)
}

pub(super) fn infer_proc_return_type(proc: CalcitProc, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  use CalcitProc::*;
  match proc {
    List => {
      let elem = infer_homogeneous_type(args.iter().map(|a| &a.ty));
      Arc::new(CalcitTypeAnnotation::List(elem))
    }
    Set => {
      let elem = infer_homogeneous_type(args.iter().map(|a| &a.ty));
      Arc::new(CalcitTypeAnnotation::Set(elem))
    }
    NativeBufListNew => Arc::new(CalcitTypeAnnotation::BufList(Arc::new(CalcitTypeAnnotation::Never))),
    NativeBufListPush => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::BufList(elem) if !matches!(elem.as_ref(), CalcitTypeAnnotation::Never) => {
          Arc::new(CalcitTypeAnnotation::BufList(elem.clone()))
        }
        CalcitTypeAnnotation::BufList(_) => args
          .get(1)
          .map(|item| Arc::new(CalcitTypeAnnotation::BufList(item.ty.clone())))
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::BufList(Arc::new(CalcitTypeAnnotation::Never)))),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeBufListConcat => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::BufList(elem) if !matches!(elem.as_ref(), CalcitTypeAnnotation::Never) => {
          Arc::new(CalcitTypeAnnotation::BufList(elem.clone()))
        }
        CalcitTypeAnnotation::BufList(_) => match args.get(1).map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
          Some(rhs) => match rhs.as_ref() {
            CalcitTypeAnnotation::List(elem) => Arc::new(CalcitTypeAnnotation::BufList(elem.clone())),
            CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
              Some(elem) => Arc::new(CalcitTypeAnnotation::BufList(elem.clone())),
              None => DYNAMIC_TYPE.clone(),
            },
            _ => Arc::new(CalcitTypeAnnotation::BufList(Arc::new(CalcitTypeAnnotation::Never))),
          },
          None => Arc::new(CalcitTypeAnnotation::BufList(Arc::new(CalcitTypeAnnotation::Never))),
        },
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeBufListToList => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::BufList(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeBufListCount => Arc::new(CalcitTypeAnnotation::Number),
    NativeFsReadDir => infer_fs_read_dir_return_type(args),
    NativeListNth => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => elem.clone(),
        CalcitTypeAnnotation::Tuple(slots) => args
          .get(1)
          .and_then(TypedExpr::as_non_negative_int_literal)
          .and_then(|i| slots.get(i).cloned())
          .or_else(|| CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned())
          .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListFirst | NativeListLast => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => CalcitTypeAnnotation::core_option_type(elem.clone()),
        CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(CalcitTypeAnnotation::core_option_type)
          .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListAppend | Append | NativeListPrepend | Prepend => {
      match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
        Some((raw_ty, expanded)) => match expanded.as_ref() {
          CalcitTypeAnnotation::List(elem) if elem.contains_never() => {
            if let Some(item) = args.get(1) {
              Arc::new(CalcitTypeAnnotation::List(refine_never_type_slot(elem, &item.ty)))
            } else {
              raw_ty.clone()
            }
          }
          CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
            Some(elem) => {
              let elem = if elem.contains_never()
                && let Some(item) = args.get(1)
              {
                refine_never_type_slot(elem, &item.ty)
              } else {
                elem.clone()
              };
              Arc::new(CalcitTypeAnnotation::List(elem))
            }
            None => DYNAMIC_TYPE.clone(),
          },
          _ => raw_ty.clone(),
        },
        None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      }
    }
    NativeListAssoc | NativeListAssocBefore | NativeListAssocAfter => {
      match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
        Some((raw_ty, expanded)) => match expanded.as_ref() {
          CalcitTypeAnnotation::List(elem) if elem.contains_never() => {
            if let Some(item) = args.get(2) {
              Arc::new(CalcitTypeAnnotation::List(refine_never_type_slot(elem, &item.ty)))
            } else {
              raw_ty.clone()
            }
          }
          CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
            Some(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
            None => DYNAMIC_TYPE.clone(),
          },
          _ => raw_ty.clone(),
        },
        None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      }
    }
    NativeListConcat => match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
      Some((raw_ty, expanded)) => match expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) if elem.contains_never() => {
          let mut elem_acc = elem.clone();
          for other in &args[1..] {
            let other_exp = CalcitTypeAnnotation::expand_schema_alias(&other.ty);
            if let CalcitTypeAnnotation::List(other_elem) = other_exp.as_ref() {
              elem_acc = refine_never_type_slot(&elem_acc, other_elem);
            } else if let CalcitTypeAnnotation::Tuple(slots) = other_exp.as_ref()
              && let Some(other_elem) = CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            {
              elem_acc = refine_never_type_slot(&elem_acc, other_elem);
            }
          }
          Arc::new(CalcitTypeAnnotation::List(elem_acc))
        }
        CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          Some(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
          None => DYNAMIC_TYPE.clone(),
        },
        _ => raw_ty.clone(),
      },
      None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    },
    NativeListRest | NativeListButlast | Butlast | NativeListReverse | NativeListSlice | NativeListDissoc | NativeListDistinct
    | NativeListSort | Sort => match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
      Some((raw_ty, expanded)) => match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          Some(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
          None => DYNAMIC_TYPE.clone(),
        },
        _ => raw_ty.clone(),
      },
      None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    },
    NativeListFoldl | Foldl => args
      .get(1)
      .map(|init| {
        if let Some(cb_ret) = args.get(2).and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()) {
          refine_never_type_slot(&init.ty, &cb_ret)
        } else {
          init.ty.clone()
        }
      })
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeMapAssoc => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) if k.contains_never() || v.contains_never() => {
          let mut k_acc = k.clone();
          let mut v_acc = v.clone();
          for pair in args[1..].as_chunks::<2>().0 {
            k_acc = refine_never_type_slot(&k_acc, &pair[0].ty);
            v_acc = refine_never_type_slot(&v_acc, &pair[1].ty);
          }
          Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
        }
        CalcitTypeAnnotation::Map(_, _) => args[0].ty.clone(),
        _ if ty.resolve_to_struct().is_some() => args[0].ty.clone(),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapDissoc => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) if matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _)) || ty.resolve_to_struct().is_some() => args[0].ty.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeMerge => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) if matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _)) => {
        if let CalcitTypeAnnotation::Map(k, v) = ty.as_ref() {
          let (mut key, mut val) = (k.clone(), v.clone());
          for other in args.iter().skip(1) {
            let expanded = CalcitTypeAnnotation::expand_schema_alias(&other.ty);
            if let CalcitTypeAnnotation::Map(ok, ov) = expanded.as_ref() {
              if key.is_compatible_with(ok) && !ok.is_compatible_with(&key) {
                key = ok.clone();
              }
              if val.is_compatible_with(ov) && !ov.is_compatible_with(&val) {
                val = ov.clone();
              }
            }
          }
          Arc::new(CalcitTypeAnnotation::Map(key, val))
        } else {
          args[0].ty.clone()
        }
      }
      Some(ty) if ty.resolve_to_struct().is_some() => args[0].ty.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeMapFoldKv => args.get(1).map(|init| init.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeListFoldlShortcut => infer_shortcut_fold_call_return(args).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeInclude | NativeExclude => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) if elem.contains_never() => {
          let mut elem_acc = elem.clone();
          for item in &args[1..] {
            elem_acc = refine_never_type_slot(&elem_acc, &item.ty);
          }
          Arc::new(CalcitTypeAnnotation::Set(elem_acc))
        }
        _ => args[0].ty.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeUnion => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) if elem.contains_never() => {
          let mut elem_acc = elem.clone();
          for item in &args[1..] {
            if let CalcitTypeAnnotation::Set(other_elem) = CalcitTypeAnnotation::expand_schema_alias(&item.ty).as_ref() {
              elem_acc = refine_never_type_slot(&elem_acc, other_elem);
            }
          }
          Arc::new(CalcitTypeAnnotation::Set(elem_acc))
        }
        _ => args[0].ty.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeDifference | NativeSetIntersection => args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeEnum => CalcitTypeAnnotation::anonymous_enum_type(),
    NativeEnumNth => infer_enum_nth_return_type(args),
    NativeEnumParams => infer_enum_params_return_type(args),
    NativeEnumAssoc => args
      .first()
      .map(|a| a.ty.clone())
      .unwrap_or_else(CalcitTypeAnnotation::anonymous_enum_type),
    NativeStructToMap => infer_struct_to_map_return_type(args),
    NativeStructTryWith => {
      let s_ty = args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      CalcitTypeAnnotation::core_result_type(s_ty, Arc::new(CalcitTypeAnnotation::String))
    }
    NativeStructDefinition => args
      .first()
      .and_then(|a| a.ty.resolve_to_struct())
      .map(|s| CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(s)))))
      .unwrap_or_else(|| {
        CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::StructDef)))
      }),
    NativeStructNew | NativeStructImplTraits => Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::StructDef)),
    NativeEnumNew | NativeEnumImplTraits => Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::EnumDef)),
    NativeTraitNew => Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::TraitDef)),
    NativeImplNew => Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::ImplDef)),
    NativeAdd | NativeMultiply => {
      infer_typed_expr_closed_numeric_arithmetic(args, false, false).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number))
    }
    NativeMinus => {
      infer_typed_expr_closed_numeric_arithmetic(args, args.len() == 1, false).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number))
    }
    _ => proc
      .get_type_signature()
      .map(|sig| instantiate_proc_return_type(&sig.arg_types, &sig.return_type, args))
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  }
}

fn infer_typed_expr_closed_numeric_arithmetic(
  args: &[TypedExpr],
  disallow_unsigned: bool,
  extra_one: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let expanded: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)).collect();
  let ops = args
    .iter()
    .zip(&expanded)
    .map(|(arg, ty)| match (&arg.kind, ty.as_ref()) {
      (TypedExprKind::Literal(TypedLiteral::Number(n)), CalcitTypeAnnotation::Number) => {
        crate::calcit::type_annotation::ClosedNumericOperand::Literal(*n)
      }
      _ => crate::calcit::type_annotation::ClosedNumericOperand::Typed(ty.as_ref()),
    })
    .chain(extra_one.then_some(crate::calcit::type_annotation::ClosedNumericOperand::Literal(1.0)));
  crate::calcit::CalcitNumericRefinement::infer_closed_arithmetic(ops, disallow_unsigned)
    .map(|refinement| Arc::new(CalcitTypeAnnotation::Numeric(refinement)))
}

fn infer_fs_read_dir_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if !(4..=5).contains(&args.len()) {
    return DYNAMIC_TYPE.clone();
  }
  let result_ty = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty);
  let path_ty = CalcitTypeAnnotation::expand_schema_alias(&args[1].ty);
  crate::calcit::type_annotation::synthesize_fs_read_dir_type_from_prototypes(&result_ty, &path_ty, |ty, ns| {
    qualify_schema_type_refs_in_ns(ty, ns)
  })
  .unwrap_or_else(|| DYNAMIC_TYPE.clone())
}

/// Instantiate a generic proc return type from the synthesized argument types.
/// Type variables that appear in a passed argument template whose actual argument contains
/// `Dynamic` (so `collect_type_var_bindings` skips binding them) preserve `Dynamic`,
/// while unbound type variables from concrete/empty arguments or return-only positions
/// default to `Never`.
fn instantiate_proc_return_type(
  arg_templates: &[Arc<CalcitTypeAnnotation>],
  return_type: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if !return_type.contains_type_var() {
    return return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut dynamic_in_args: HashSet<Arc<str>> = HashSet::new();
  for (idx, arg) in args.iter().enumerate() {
    let template = match arg_templates.get(idx) {
      Some(t) => t,
      None => match arg_templates.last() {
        Some(last) if matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)) => last,
        _ => continue,
      },
    };
    let template = match template.as_ref() {
      CalcitTypeAnnotation::Variadic(inner) => inner,
      _ => template,
    };
    if arg.ty.contains_dynamic() {
      collect_bare_type_var_names(template, &mut dynamic_in_args);
    }
    collect_type_var_bindings(template, &arg.ty, &mut bindings);
  }
  let mut free = HashSet::new();
  collect_raw_type_var_names(return_type, &mut free);
  for name in free {
    let bare = CalcitTypeAnnotation::canonical_type_var_name(&name);
    if !bindings.contains_key(bare) {
      let fallback = if dynamic_in_args.contains(bare) {
        DYNAMIC_TYPE.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::Never)
      };
      crate::calcit::type_annotation::insert_type_var_binding(&mut bindings, &Arc::from(bare), fallback);
    }
  }
  return_type.substitute_type_vars(&bindings)
}

pub(super) fn lower_proc_as_lambda(proc: CalcitProc) -> TypedExpr {
  let sig = proc.get_type_signature();
  let arg_types: Vec<Arc<CalcitTypeAnnotation>> = match &sig {
    Some(s) if !s.arg_types.is_empty() => {
      if s.arg_types.len() == 1
        && let CalcitTypeAnnotation::Variadic(inner) = s.arg_types[0].as_ref()
      {
        let item = normalize_lexical_type_vars(inner);
        vec![item.clone(), item]
      } else {
        s.arg_types
          .iter()
          .map(|t| match t.as_ref() {
            CalcitTypeAnnotation::Variadic(inner) => normalize_lexical_type_vars(inner),
            _ => normalize_lexical_type_vars(t),
          })
          .collect()
      }
    }
    _ => vec![DYNAMIC_TYPE.clone()],
  };
  let return_ty = sig
    .as_ref()
    .map(|s| normalize_lexical_type_vars(&s.return_type))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  let mut params = Vec::with_capacity(arg_types.len());
  let mut call_args = Vec::with_capacity(arg_types.len());
  for (i, ty) in arg_types.into_iter().enumerate() {
    let sym: Arc<str> = Arc::from(format!("{}{i}", super::PROC_ETA_ARG_PREFIX));
    let idx = (60_000 + i) as u16;
    params.push(TypedParam {
      sym: sym.clone(),
      idx,
      ty: ty.clone(),
    });
    call_args.push(TypedExpr {
      ty,
      kind: TypedExprKind::Local { sym, idx },
      location: None,
    });
  }
  let body_expr = TypedExpr {
    ty: return_ty.clone(),
    kind: TypedExprKind::CallProc { proc, args: call_args },
    location: None,
  };
  let lambda = TypedFn {
    params,
    rest_param: None,
    return_ty,
    body: vec![body_expr],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let ty = fn_type_from_typed_fn(&lambda);
  let mut generics = HashSet::new();
  // A primitive used as a value has no lexical type captures.
  collect_raw_type_var_names(&ty, &mut generics);
  let ty = if let Some(sig) = ty.resolve_to_fn()
    && !generics.is_empty()
  {
    let mut quantified = sig.as_ref().clone();
    let mut generics: Vec<_> = generics.into_iter().collect();
    generics.sort();
    quantified.generics = Arc::new(generics);
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(quantified)))
  } else {
    ty
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::Lambda(lambda),
    location: None,
  }
}
pub(super) fn extract_literal_tag_expr(expr: &TypedExpr) -> Option<&EdnTag> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t),
    _ => None,
  }
}

pub(super) fn infer_option_or_result_method_return_type(
  recv_ty: &CalcitTypeAnnotation,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(inner) = recv_ty.extract_option_inner() {
    let choose =
      |candidate: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> { merge_branch_never_type_args(&inner, candidate) };
    return match method_name {
      "unwrap" => Some(inner),
      "unwrap-or" => args.first().map(|a| choose(&a.ty)),
      "unwrap-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| choose(&sig.return_type)),
      "or" => args
        .first()
        .map(|a| merge_branch_never_type_args(&CalcitTypeAnnotation::core_option_type(inner.clone()), &a.ty)),
      "or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| merge_branch_never_type_args(&CalcitTypeAnnotation::core_option_type(inner.clone()), &sig.return_type)),
      "map" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| CalcitTypeAnnotation::core_option_type(sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "filter" => Some(CalcitTypeAnnotation::core_option_type(inner)),
      "zip" => args.first().and_then(|other| other.ty.extract_option_inner()).map(|other_inner| {
        CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![inner.clone(), other_inner]))))
      }),
      "ok-or" => args
        .first()
        .map(|err| CalcitTypeAnnotation::core_result_type(inner.clone(), err.ty.clone())),
      "ok-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| CalcitTypeAnnotation::core_result_type(inner.clone(), sig.return_type.clone())),
      "fold" => args.first().map(|none_val| none_val.ty.clone()),
      _ => None,
    };
  }
  if let Some((ok_ty, err_ty)) = recv_ty.extract_result_inners() {
    let choose_ok =
      |candidate: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> { merge_branch_never_type_args(&ok_ty, candidate) };
    return match method_name {
      "unwrap" => Some(ok_ty),
      "unwrap-err" => Some(err_ty),
      "unwrap-or" => args.first().map(|a| choose_ok(&a.ty)),
      "unwrap-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| choose_ok(&sig.return_type)),
      "map" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| CalcitTypeAnnotation::core_result_type(sig.return_type.clone(), err_ty.clone())),
      "map-err" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| CalcitTypeAnnotation::core_result_type(ok_ty.clone(), sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "or" => args
        .first()
        .and_then(|a| a.ty.extract_result_inners())
        .map(|(fb_ok, fb_err)| CalcitTypeAnnotation::core_result_type(choose_ok(&fb_ok), fb_err)),
      "ok" => Some(CalcitTypeAnnotation::core_option_type(ok_ty)),
      "err" => Some(CalcitTypeAnnotation::core_option_type(err_ty)),
      "fold" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())
        .or_else(|| args.get(1).and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone())),
      _ => None,
    };
  }
  None
}

fn homogeneous_enum_nth_types(
  enum_ty: &CalcitTypeAnnotation,
  enum_def: &CalcitEnumDef,
  nth_index: Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
    .nth_payload_slot_types(enum_ty.applied_nominal_args(), nth_index)?
    .iter()
    .map(normalize_lexical_type_vars)
    .collect();
  if slot_tys.is_empty() {
    return None;
  }
  let hom = infer_homogeneous_type(slot_tys.iter());
  (!is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never)).then_some(hom)
}

pub(super) fn homogeneous_enum_payload_slot_type(
  enum_ty: &CalcitTypeAnnotation,
  enum_def: &CalcitEnumDef,
  payload_slot: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  homogeneous_enum_nth_types(enum_ty, enum_def, Some(payload_slot + 1))
}

fn infer_enum_nth_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let (Some(enum_arg), Some(idx_arg)) = (args.first(), args.get(1)) else {
    return DYNAMIC_TYPE.clone();
  };
  let lit_idx = idx_arg.as_non_negative_int_literal();
  if lit_idx == Some(0) {
    return enum_arg.enum_tag_slot_type();
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
  resolve_enum_def_from_type(&expanded)
    .and_then(|enum_def| homogeneous_enum_nth_types(&expanded, &enum_def, lit_idx))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone())
}

fn infer_enum_params_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let Some(enum_arg) = args.first() else {
    return Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()));
  };
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
  let elem_ty = resolve_enum_def_from_type(&expanded)
    .filter(|enum_def| !CalcitTypeAnnotation::is_anonymous_enum_def(enum_def))
    .and_then(|enum_def| {
      let subst = crate::calcit::type_annotation::build_type_var_subst(enum_def.generics(), expanded.applied_nominal_args());
      let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
        .payload_types_at_slot(None, &subst)
        .iter()
        .map(normalize_lexical_type_vars)
        .collect();
      if slot_tys.is_empty() {
        return None;
      }
      let hom = infer_homogeneous_type(slot_tys.iter());
      (!is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never)).then_some(hom)
    })
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  Arc::new(CalcitTypeAnnotation::List(elem_ty))
}

fn infer_struct_to_map_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let Some(target) = args.first() else {
    return DYNAMIC_TYPE.clone();
  };
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&target.ty);
  let Some(struct_def) = expanded.resolve_to_struct() else {
    return DYNAMIC_TYPE.clone();
  };
  let mut field_tys = Vec::with_capacity(struct_def.field_types.len());
  for idx in 0..struct_def.field_types.len() {
    if let Some(ft) = resolve_struct_field_by_index(&expanded, idx) {
      field_tys.push(normalize_lexical_type_vars(&ft));
    } else {
      return DYNAMIC_TYPE.clone();
    }
  }
  let val_ty = infer_homogeneous_type(field_tys.iter());
  Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty))
}

pub(super) fn refine_never_type_slot(
  base: &Arc<CalcitTypeAnnotation>,
  evidence: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  if !base.contains_never() || is_dynamic_expr_type(evidence) || evidence.contains_type_var() {
    return base.clone();
  }
  let merged = merge_branch_never_type_args(base, evidence);
  if is_dynamic_expr_type(&merged) && !is_dynamic_expr_type(base) {
    base.clone()
  } else {
    merged
  }
}

pub(super) fn merge_branch_never_type_args(
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  if matches!(left.as_ref(), CalcitTypeAnnotation::Never) {
    return right.clone();
  }
  if matches!(right.as_ref(), CalcitTypeAnnotation::Never) {
    return left.clone();
  }
  struct MergeBranchNeverCtx;
  impl crate::calcit::type_annotation::StructuralJoinContext for MergeBranchNeverCtx {
    fn join_child(
      &self,
      _expected: Option<&Arc<CalcitTypeAnnotation>>,
      left: &Arc<CalcitTypeAnnotation>,
      right: &Arc<CalcitTypeAnnotation>,
    ) -> Option<Arc<CalcitTypeAnnotation>> {
      Some(merge_branch_never_type_args(left, right))
    }
    fn join_nominal(
      &self,
      _expected: Option<&Arc<CalcitTypeAnnotation>>,
      left: &Arc<CalcitTypeAnnotation>,
      right: &Arc<CalcitTypeAnnotation>,
    ) -> crate::calcit::type_annotation::StructuralJoinOutcome {
      use crate::calcit::type_annotation::{StructuralJoinOutcome as Out, join_type_slices_with};
      let merge_args = |a1: &[Arc<CalcitTypeAnnotation>], a2: &[Arc<CalcitTypeAnnotation>]| {
        join_type_slices_with(None, a1, a2, |_, x, y| Some(merge_branch_never_type_args(x, y))).expect("same len")
      };
      match (left.as_ref(), right.as_ref()) {
        (CalcitTypeAnnotation::Enum(e1, a1), CalcitTypeAnnotation::Enum(e2, a2)) if e1 == e2 && a1.len() == a2.len() => {
          Out::Joined(Arc::new(CalcitTypeAnnotation::Enum(e1.clone(), merge_args(a1, a2))))
        }
        (CalcitTypeAnnotation::Enum(e, a1), CalcitTypeAnnotation::TypeRef(n, a2))
        | (CalcitTypeAnnotation::TypeRef(n, a1), CalcitTypeAnnotation::Enum(e, a2))
          if a1.len() == a2.len() && e.matches_type_ref(n) =>
        {
          Out::Joined(Arc::new(CalcitTypeAnnotation::Enum(e.clone(), merge_args(a1, a2))))
        }
        (CalcitTypeAnnotation::Struct(s1, a1), CalcitTypeAnnotation::Struct(s2, a2))
          if (s1 == s2 || s1.same_nominal_definition(s2) || s1.shares_local_definition_storage(s2)) && a1.len() == a2.len() =>
        {
          Out::Joined(Arc::new(CalcitTypeAnnotation::Struct(s1.clone(), merge_args(a1, a2))))
        }
        (CalcitTypeAnnotation::Struct(s, a1), CalcitTypeAnnotation::TypeRef(n, a2))
        | (CalcitTypeAnnotation::TypeRef(n, a1), CalcitTypeAnnotation::Struct(s, a2))
          if a1.len() == a2.len() && s.matches_type_ref(n) =>
        {
          Out::Joined(Arc::new(CalcitTypeAnnotation::Struct(s.clone(), merge_args(a1, a2))))
        }
        _ => Out::NotApplicable,
      }
    }
    fn match_type_ref_names(&self, _left: &Arc<CalcitTypeAnnotation>, n1: &str, _right: &Arc<CalcitTypeAnnotation>, n2: &str) -> bool {
      n1 == n2
    }
  }
  crate::calcit::type_annotation::join_structural_with(&MergeBranchNeverCtx, None, left, right)
    .into_joined()
    .unwrap_or_else(|| infer_homogeneous_type([left, right].into_iter()))
}
