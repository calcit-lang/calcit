//! Import and proc call return-type inference and generic instantiation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImport, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE,
};
use crate::program;

use super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedParam};
use super::audit::is_dynamic_expr_type;
use super::hof_specialize::compose_fn_map_signature;
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  collect_type_var_bindings, core_option_type, core_result_type, extract_enum_generic_bindings, infer_homogeneous_type,
  resolve_enum_def_from_type, resolve_struct_field_by_index,
};
use super::lower_program::{
  core_io_print_schema, extract_embedded_hint_fn_schema, fn_type_from_typed_fn, qualify_enum_def_in_ns, qualify_struct_def_in_ns,
  qualify_trait_def_in_ns, resolve_named_enum_def, resolve_named_struct_def, resolve_named_trait_def,
};
use super::{normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

pub(super) fn infer_import_call_return_type(
  import: &CalcitImport,
  callee_ty: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if import.ns.as_ref() == CORE_NS {
    match (import.def.as_ref(), args) {
      ("map" | "&list:map" | "map-indexed", [xs, cb]) => {
        if let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
          && let Some(sig) = cb.ty.resolve_to_fn()
          && !is_dynamic_expr_type(&sig.return_type)
          && !sig.return_type.contains_type_var()
        {
          return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![sig.return_type.clone(); slots.len()])));
        }
      }
      ("zip-with", [xs, ys, cb]) => {
        if let (CalcitTypeAnnotation::Tuple(s1), CalcitTypeAnnotation::Tuple(s2)) = (
          CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref(),
          CalcitTypeAnnotation::expand_schema_alias(&ys.ty).as_ref(),
        ) && s1.len() == s2.len()
          && CalcitTypeAnnotation::homogeneous_tuple_item(s1).is_some()
          && CalcitTypeAnnotation::homogeneous_tuple_item(s2).is_some()
          && let Some(sig) = cb.ty.resolve_to_fn()
          && !is_dynamic_expr_type(&sig.return_type)
          && !sig.return_type.contains_type_var()
        {
          return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![sig.return_type.clone(); s1.len()])));
        }
      }
      ("nil->option", [v]) => {
        return match CalcitTypeAnnotation::expand_schema_alias(&v.ty).as_ref() {
          CalcitTypeAnnotation::Nil => core_option_type(Arc::new(CalcitTypeAnnotation::Never)),
          CalcitTypeAnnotation::Nullable(inner, _) => core_option_type(inner.clone()),
          _ => core_option_type(v.ty.clone()),
        };
      }
      _ => {}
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
  if import.ns.as_ref() == CORE_NS
    && let Some(fallback) = infer_core_polymorphic_call_return(import.def.as_ref(), args)
  {
    return fallback;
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
  matches!(
    (expected, actual),
    (
      CalcitTypeAnnotation::List(_),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
    ) | (CalcitTypeAnnotation::Set(_), CalcitTypeAnnotation::Set(_))
      | (CalcitTypeAnnotation::Map(_, _), CalcitTypeAnnotation::Map(_, _))
      | (CalcitTypeAnnotation::String, CalcitTypeAnnotation::String)
      | (CalcitTypeAnnotation::Number, CalcitTypeAnnotation::Number)
  )
}

pub(super) fn instantiate_fn_signature_return(fn_sig: &CalcitFnTypeAnnotation, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if fn_sig.generics.is_empty() {
    return fn_sig.return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (expected, arg) in fn_sig.arg_types.iter().zip(args.iter()) {
    collect_type_var_bindings(expected, &arg.ty, &mut bindings);
  }
  if let Some(rest_expected) = &fn_sig.rest_type {
    for arg in args.iter().skip(fn_sig.arg_types.len()) {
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
    let bare = crate::calcit::type_annotation::source_type_variable(generic).trim_start_matches('\'');
    let bare_key: Arc<str> = Arc::from(bare);
    let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
    let bound = bindings
      .get(generic)
      .or_else(|| bindings.get(&bare_key))
      .or_else(|| bindings.get(&ticked_key))
      .cloned()
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    bindings.entry(generic.clone()).or_insert_with(|| bound.clone());
    bindings.entry(bare_key).or_insert_with(|| bound.clone());
    bindings.entry(ticked_key).or_insert_with(|| bound.clone());
    for raw_v in &ret_vars {
      if crate::calcit::type_annotation::source_type_variable(raw_v).trim_start_matches('\'') == bare {
        bindings.entry(raw_v.clone()).or_insert_with(|| bound.clone());
      }
    }
  }
  fn_sig.return_type.substitute_type_vars(&bindings)
}

fn shortcut_tail_payload_compatible(
  expr: &TypedExpr,
  acc_ty: &Arc<CalcitTypeAnnotation>,
  local_scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
) -> bool {
  if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let ctrl_ty = match &args[0].kind {
        TypedExprKind::Local { sym, idx } => local_scope.get(&(sym.clone(), *idx)).unwrap_or(&args[0].ty),
        _ => &args[0].ty,
      };
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope.get(&(sym.clone(), *idx)).unwrap_or(&args[1].ty),
        _ => &args[1].ty,
      };
      if !matches!(
        CalcitTypeAnnotation::expand_schema_alias(ctrl_ty).as_ref(),
        CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Never
      ) {
        return false;
      }
      if is_dynamic_expr_type(pay_ty) {
        return false;
      }
      if matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let joined = infer_homogeneous_type([pay_ty, acc_ty].into_iter());
      !is_dynamic_expr_type(&joined)
        && CalcitTypeAnnotation::expand_schema_alias(&joined) == CalcitTypeAnnotation::expand_schema_alias(acc_ty)
    }
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|t| shortcut_tail_payload_compatible(t, acc_ty, local_scope)),
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else {
        return false;
      };
      let mut inner = local_scope.clone();
      let refined = if is_dynamic_expr_type(&binding.ty) && !is_dynamic_expr_type(&init.ty) {
        init.ty.clone()
      } else {
        binding.ty.clone()
      };
      inner.insert((binding.sym.clone(), binding.idx), refined);
      shortcut_tail_payload_compatible(tail, acc_ty, &inner)
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      shortcut_tail_payload_compatible(then_branch, acc_ty, local_scope)
        && shortcut_tail_payload_compatible(else_branch, acc_ty, local_scope)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut inner = local_scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              inner.insert((b.sym.clone(), b.idx), b.ty.clone());
            }
          }
          shortcut_tail_payload_compatible(&arm.body, acc_ty, &inner)
        })
    }
    _ => false,
  }
}

fn shortcut_reducer_payload_compatible(reducer: &TypedExpr, acc_ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if let Some(sig) = reducer.ty.resolve_to_fn()
    && matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never)
  {
    return true;
  }
  match &reducer.kind {
    TypedExprKind::Lambda(lambda) => {
      if lambda.is_async || lambda.rest_param.is_some() || lambda.params.len() != 2 {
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
      shortcut_tail_payload_compatible(tail, acc_ty, &local_scope)
    }
    TypedExprKind::GlobalRef { .. } => true,
    _ => false,
  }
}

fn infer_dissoc_in_step_type(coll_ty: &Arc<CalcitTypeAnnotation>, steps: Option<usize>) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_dissoc_in_step_type_inner(coll_ty, steps, false)
}

fn infer_dissoc_in_step_type_inner(
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  is_nested: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  fn has_nested_tuple(ty: &Arc<CalcitTypeAnnotation>, active_refs: &mut HashSet<Arc<str>>, depth: usize) -> bool {
    if depth > 32 {
      return true;
    }
    if let CalcitTypeAnnotation::TypeRef(name, args) = ty.as_ref()
      && args.is_empty()
      && !active_refs.insert(name.clone())
    {
      return false;
    }
    let expanded = CalcitTypeAnnotation::expand_schema_alias(ty);
    if let Some(enum_def) = resolve_enum_def_from_type(&expanded) {
      let bindings = extract_enum_generic_bindings(&expanded, Some(&enum_def));
      return enum_def.generics().len() != bindings.len()
        || enum_def.variants().iter().any(|variant| {
          variant.payload_types.iter().any(|payload| {
            let templ = if let Some((declaring_ns, _)) = enum_def.definition_ref().and_then(|r| r.rsplit_once('/')) {
              qualify_schema_type_refs_in_ns(payload, declaring_ns)
            } else {
              payload.clone()
            };
            has_nested_tuple(&templ.substitute_type_vars(&bindings), active_refs, depth + 1)
          })
        });
    }
    match expanded.as_ref() {
      CalcitTypeAnnotation::Tuple(_) => true,
      CalcitTypeAnnotation::Map(_, v) => has_nested_tuple(v, active_refs, depth + 1),
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => has_nested_tuple(elem, active_refs, depth + 1),
      _ => expanded
        .resolve_to_union()
        .is_some_and(|u| u.members().iter().any(|m| has_nested_tuple(m, active_refs, depth + 1))),
    }
  }

  let is_raising_leaf = |t: &CalcitTypeAnnotation| {
    matches!(
      t,
      CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
        | CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Fn(_)
        | CalcitTypeAnnotation::Struct(..)
        | CalcitTypeAnnotation::StructValue(_)
    ) || t.resolve_to_struct().is_some()
  };

  let expanded = CalcitTypeAnnotation::expand_schema_alias(coll_ty);
  match steps {
    Some(0) => Some(coll_ty.clone()),
    Some(1) => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::TypeVar(_) => Some(coll_ty.clone()),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .cloned()
        .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    Some(n) => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(k, v) => {
        let next_v = infer_dissoc_in_step_type_inner(v, Some(n - 1), true)?;
        if next_v == *v {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), next_v)))
        }
      }
      CalcitTypeAnnotation::List(elem) => {
        let next_elem = infer_dissoc_in_step_type_inner(elem, Some(n - 1), true)?;
        if next_elem == *elem {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(next_elem)))
        }
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let item = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
        let next_item = infer_dissoc_in_step_type_inner(item, Some(n - 1), true)?;
        if next_item == *item {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![next_item; slots.len()]))))
        }
      }
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    None => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) if !has_nested_tuple(coll_ty, &mut HashSet::new(), 0) => {
        Some(coll_ty.clone())
      }
      _ => None,
    },
  }
}

fn infer_dissoc_in_return_type(coll_ty: &Arc<CalcitTypeAnnotation>, path: &TypedExpr) -> Option<Arc<CalcitTypeAnnotation>> {
  let steps = match &path.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => Some(elements.len()),
    _ => match CalcitTypeAnnotation::expand_schema_alias(&path.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => Some(slots.len()),
      _ => None,
    },
  };
  infer_dissoc_in_step_type(coll_ty, steps)
}

fn infer_core_polymorphic_call_return(def: &str, args: &[TypedExpr]) -> Option<Arc<CalcitTypeAnnotation>> {
  match (def, args) {
    ("deref", [r]) => match CalcitTypeAnnotation::expand_schema_alias(&r.ty).as_ref() {
      CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
      _ => None,
    },
    ("reset!", [_, val]) => Some(val.ty.clone()),
    ("swap!", [r, ..]) => match CalcitTypeAnnotation::expand_schema_alias(&r.ty).as_ref() {
      CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
      _ => None,
    },
    ("each", _) => Some(Arc::new(CalcitTypeAnnotation::Unit)),
    ("concat", []) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never)))),
    ("concat", [first, ..]) => Some(first.ty.clone()),
    ("slice", [xs, ..]) => Some(xs.ty.clone()),
    ("&list:foldl-shortcut", [_, init, default_val, reducer]) => {
      let acc = infer_homogeneous_type([&init.ty, &default_val.ty].into_iter());
      if is_dynamic_expr_type(&acc) || !shortcut_reducer_payload_compatible(reducer, &acc) {
        None
      } else {
        Some(acc)
      }
    }
    ("count", [_]) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    ("empty?" | "contains?" | "includes?" | "starts-with?" | "ends-with?" | "buffer?" | "ref?" | "non-nil?", _) => {
      Some(Arc::new(CalcitTypeAnnotation::Bool))
    }
    ("nth", [xs, idx]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => match &idx.kind {
        TypedExprKind::Literal(TypedLiteral::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => slots.get(*n as usize).cloned(),
        _ => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned().map(core_option_type),
      },
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("first" | "last", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned().map(core_option_type),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("get", [m, _]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, val) => Some(core_option_type(val.clone())),
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("assoc", [coll, rest @ ..]) if rest.len() >= 2 && rest.len().is_multiple_of(2) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) if rest.len() == 2 => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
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
        CalcitTypeAnnotation::Tuple(slots) if rest.len() == 1 => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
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
    ("dissoc-in", [coll, path]) => infer_dissoc_in_return_type(&coll.ty, path),
    (
      "reverse" | "merge" | "include" | "exclude" | "union" | "difference" | "intersection" | "intersperse" | "interpose" | "take"
      | "take-last" | "drop" | "butlast" | "append" | "prepend" | "distinct" | "sort" | "assoc-in" | "update-in" | "select-keys"
      | "unselect-keys" | "conj" | "&list:sort-by" | "&map:filter-kv" | "&list:filter-pair" | "interleave",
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
    ("chunks", [xs, _]) => Some(Arc::new(CalcitTypeAnnotation::List(xs.ty.clone()))),
    ("repeat", [x, _]) => Some(Arc::new(CalcitTypeAnnotation::List(x.ty.clone()))),
    ("fold-while", [_, init, _]) => Some(init.ty.clone()),
    ("nil->option", [v]) => match CalcitTypeAnnotation::expand_schema_alias(&v.ty).as_ref() {
      CalcitTypeAnnotation::Nil => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Never))),
      CalcitTypeAnnotation::Nullable(inner, _) => Some(core_option_type(inner.clone())),
      _ => Some(core_option_type(v.ty.clone())),
    },
    ("&list:find-last", [xs, _]) | ("max" | "min" | "&list:max" | "&set:max" | "&list:min" | "&set:min", [xs]) => {
      match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => Some(core_option_type(elem.clone())),
        _ => None,
      }
    }
    ("&list:find-last-index" | "&list:last-index-of", [_, _]) => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    ("&apply-proc", [callee, ..]) => callee.ty.resolve_to_fn().map(|sig| sig.return_type.clone()),
    ("apply", [callee, xs]) => {
      let sig = callee.ty.resolve_to_fn()?;
      if sig.generics.is_empty() {
        return Some(sig.return_type.clone());
      }
      if let TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } = &xs.kind {
        return if elements.len() >= sig.arg_types.len() && (sig.rest_type.is_some() || elements.len() == sig.arg_types.len()) {
          Some(instantiate_fn_signature_return(&sig, elements))
        } else {
          Some(DYNAMIC_TYPE.clone())
        };
      }
      match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => {
          if slots.len() >= sig.arg_types.len() && (sig.rest_type.is_some() || slots.len() == sig.arg_types.len()) {
            let synths: Vec<TypedExpr> = slots
              .iter()
              .map(|slot| TypedExpr {
                ty: slot.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              })
              .collect();
            Some(instantiate_fn_signature_return(&sig, &synths))
          } else {
            Some(DYNAMIC_TYPE.clone())
          }
        }
        CalcitTypeAnnotation::List(elem) => {
          if sig.arg_types.is_empty() {
            if matches!(elem.as_ref(), CalcitTypeAnnotation::Never) {
              Some(instantiate_fn_signature_return(&sig, &[]))
            } else {
              let synth = TypedExpr {
                ty: elem.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              };
              Some(instantiate_fn_signature_return(&sig, &[synth]))
            }
          } else if !sig.return_type.contains_type_var() {
            Some(sig.return_type.clone())
          } else {
            Some(DYNAMIC_TYPE.clone())
          }
        }
        _ => Some(DYNAMIC_TYPE.clone()),
      }
    }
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
    ("pairs-map" | "&list:to-map", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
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
    ("keys" | "&map:keys", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, _) => Some(Arc::new(CalcitTypeAnnotation::Set(k.clone()))),
      _ => None,
    },
    ("values" | "vals" | "&map:vals", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, v) => Some(Arc::new(CalcitTypeAnnotation::List(v.clone()))),
      _ => None,
    },
    ("distinct-values", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, v) => Some(Arc::new(CalcitTypeAnnotation::Set(v.clone()))),
      _ => None,
    },
    ("to-pairs", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("&map:to-list", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("to-list" | "&set:to-list", [coll]) => match CalcitTypeAnnotation::expand_schema_alias(&coll.ty).as_ref() {
      CalcitTypeAnnotation::Set(elem) | CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::List(elem.clone()))),
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("&map:map-list" | "map-list" | "map-list-kv" | "&list:map-pair", [_, cb]) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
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
    ("zipmap", [ks, vs]) => match (
      CalcitTypeAnnotation::expand_schema_alias(&ks.ty).as_ref(),
      CalcitTypeAnnotation::expand_schema_alias(&vs.ty).as_ref(),
    ) {
      (CalcitTypeAnnotation::List(k), CalcitTypeAnnotation::List(v)) => Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), v.clone()))),
      _ => None,
    },
    ("group-by", [xs, cb]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => {
        let key_ty = cb.ty.resolve_to_fn()?.return_type.clone();
        Some(Arc::new(CalcitTypeAnnotation::Map(
          key_ty,
          Arc::new(CalcitTypeAnnotation::List(elem.clone())),
        )))
      }
      _ => None,
    },
    ("frequencies", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(
        elem.clone(),
        Arc::new(CalcitTypeAnnotation::Number),
      ))),
      _ => None,
    },
    ("split" | "split-lines", _) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))),
    ("hash", [_]) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    (
      "replace" | "str-replace" | "&str:replace" | "subs" | "join" | "join-str" | "join-string" | "format-cirru-edn" | "json-stringify"
      | "json-pretty" | "json:stringify" | "json:pretty" | "edn:format",
      _,
    ) => Some(Arc::new(CalcitTypeAnnotation::String)),
    ("try-parse-json", [_]) => Some(core_result_type(DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::String))),
    ("json:parse", [_]) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("edn:parse", [_]) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("str-find-index" | "try-parse-float" | "&parse-float", _) => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    ("parse-float", _) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("buffer:to-utf8" | "buffer-to-utf8", _) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("str:to-utf8-bytes" | "string-to-utf8", _) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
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
    return core_io_print_schema();
  }
  if let Some(def) = compiled.get(ns).and_then(|file| file.defs.get(def_name)) {
    // Prefer concrete nominal/trait definitions over generic `:struct-def` / `:enum-def` / `:trait` tag schemas.
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(s, ns, def_name))),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(e, ns, def_name))),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(t, ns, def_name))),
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
            return Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(&t, ns, def_name)));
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
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i.clone())))),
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
            return Arc::new(CalcitTypeAnnotation::Trait(t));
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
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t)),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i)))),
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
    AtomDeref => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Ref(inner, _) => inner.clone(),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    Ref => match args.first() {
      Some(inner) => Arc::new(CalcitTypeAnnotation::Ref(inner.ty.clone(), Default::default())),
      None => DYNAMIC_TYPE.clone(),
    },
    WriteFile => Arc::new(CalcitTypeAnnotation::Unit),
    ReadFile => Arc::new(CalcitTypeAnnotation::String),
    ReadDir | GetArgs => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
    GetEnv => core_option_type(Arc::new(CalcitTypeAnnotation::String)),
    UnixTimeMs | MonotonicTimeMs => Arc::new(CalcitTypeAnnotation::Number),
    NativeGetCalcitBackend => Arc::new(CalcitTypeAnnotation::Tag),
    NativeWaitMs | NativeFsWriteText | NativeFsWriteBytes => {
      core_result_type(Arc::new(CalcitTypeAnnotation::Unit), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadText | NativeReadStdinText => {
      core_result_type(Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadBytes | NativeSecureRandomBytes => {
      core_result_type(Arc::new(CalcitTypeAnnotation::Buffer), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadDir => infer_fs_read_dir_return_type(args),
    NativeBuffer | NativeBufferFromUtf8 => Arc::new(CalcitTypeAnnotation::Buffer),
    NativeBufferCount => Arc::new(CalcitTypeAnnotation::Number),
    NativeBufferToUtf8 => core_result_type(Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)),
    ParseFloat => core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
    NativeListNth => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => elem.clone(),
        CalcitTypeAnnotation::Tuple(slots) => match args.get(1).map(|idx| &idx.kind) {
          Some(TypedExprKind::Literal(TypedLiteral::Number(n))) if *n >= 0.0 && n.fract() == 0.0 => slots
            .get(*n as usize)
            .cloned()
            .or_else(|| CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned())
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          _ => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        },
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListFirst | NativeListLast => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => core_option_type(elem.clone()),
        CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(core_option_type)
          .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListRest
    | NativeListButlast
    | Butlast
    | NativeListReverse
    | NativeListSlice
    | NativeListAppend
    | Append
    | NativeListPrepend
    | Prepend
    | NativeListConcat
    | NativeListAssoc
    | NativeListAssocBefore
    | NativeListAssocAfter
    | NativeListDissoc
    | NativeListDistinct
    | NativeListSort
    | Sort => match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
      Some((raw_ty, expanded)) => match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          Some(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
          None => DYNAMIC_TYPE.clone(),
        },
        _ => raw_ty.clone(),
      },
      None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    },
    NativeListToSet => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => Arc::new(CalcitTypeAnnotation::Set(elem.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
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
    NativeMapGet => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(_, val) => core_option_type(val.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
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
    NativeMapKeys => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, _) => Arc::new(CalcitTypeAnnotation::Set(k.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapVals => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(_, v) => Arc::new(CalcitTypeAnnotation::List(v.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapToList => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
          k.clone(),
          v.clone(),
        ]))))),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    ToPairs => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
          k.clone(),
          v.clone(),
        ]))))),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapFoldKv => args.get(1).map(|init| init.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeListFoldlShortcut => infer_homogeneous_type([args.get(1), args.get(2)].into_iter().flatten().map(|a| &a.ty)),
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
    NativeUnion | NativeDifference | NativeSetIntersection => {
      args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone())
    }
    NativeSetToList => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeEnum => Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
    NativeEnumNth => infer_enum_nth_return_type(args),
    NativeEnumAssoc => args
      .first()
      .map(|a| a.ty.clone())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def()))),
    NativeStructToMap => infer_struct_to_map_return_type(args),
    NativeStructTryToMap => core_option_type(Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      DYNAMIC_TYPE.clone(),
    ))),
    NativeStructTryWith => {
      let s_ty = args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      core_result_type(s_ty, Arc::new(CalcitTypeAnnotation::String))
    }
    NativeStructDefinition => args
      .first()
      .and_then(|a| a.ty.resolve_to_struct())
      .map(|s| core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(s)))))
      .unwrap_or_else(|| core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))))),
    NativeEnumDefinition => core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def"))))),
    NativeAssertTraits => args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    StructQuestion | EnumQuestion | NativeStructMatches | NilQuestion | BoolQuestion | NumberQuestion | StringQuestion
    | TagQuestion | SymbolQuestion | ListQuestion | NativeListQ | MapQuestion | SetQuestion | FnQuestion | Identical | NativeEquals
    | NativeLessThan | NativeGreaterThan | Not | IsInteger | IsBlank | NativeNumberFits | NativeStrEmpty | NativeStrContains
    | NativeStrIncludes | StartsWith | EndsWith | NativeListEmpty | NativeListContains | NativeListIncludes | NativeMapEmpty
    | NativeMapContains | NativeMapIncludes | NativeSetEmpty | NativeSetIncludes => Arc::new(CalcitTypeAnnotation::Bool),
    FormatCirruEdn | FormatCirru | FormatCirruOneLiner | JsonStringify | JsonPretty | FormatToLisp | FormatToCirru | PrStr => {
      Arc::new(CalcitTypeAnnotation::String)
    }
    NativeTryParseJson | NativeTryParseCirruEdn => core_result_type(DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::String)),
    NativeTryParseJsonValue => core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    NativeTryParseEdnValue => core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    TurnTag => Arc::new(CalcitTypeAnnotation::Tag),
    TurnSymbol => Arc::new(CalcitTypeAnnotation::Symbol),
    ParseCirru | NativeCirruNth => Arc::new(CalcitTypeAnnotation::CirruQuote),
    NativeTryParseCirru => core_result_type(Arc::new(CalcitTypeAnnotation::CirruQuote), Arc::new(CalcitTypeAnnotation::String)),
    ParseCirruList | NativeCirruQuoteToList => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/CirruNode"),
      Arc::new(vec![]),
    )))),
    NativeTryParseCirruList => core_result_type(
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/CirruNode"),
        Arc::new(vec![]),
      )))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    NativeCirruQuoteLeafText => Arc::new(CalcitTypeAnnotation::String),
    NativeCirruType => Arc::new(CalcitTypeAnnotation::Tag),
    NativeStructNew | NativeStructImplTraits => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))),
    NativeEnumNew | NativeEnumImplTraits => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))),
    NativeTraitNew => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))),
    NativeImplNew => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("impl")))),
    Raise | Unreachable | NativeUnreachable | Todo => Arc::new(CalcitTypeAnnotation::Never),
    _ => proc
      .get_type_signature()
      .map(|sig| instantiate_proc_return_type(&sig.arg_types, &sig.return_type, args))
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  }
}

fn lookup_normalized_generic_binding(
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  name: &Arc<str>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(found) = bindings.get(name) {
    return Some(found.clone());
  }
  let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
  bindings
    .get(bare)
    .cloned()
    .or_else(|| bindings.get(format!("'{bare}").as_str()).cloned())
}

pub(crate) fn synthesize_fs_read_dir_type_from_prototypes(
  result_proto: &Arc<CalcitTypeAnnotation>,
  path_proto: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let result_ty = CalcitTypeAnnotation::expand_schema_alias(result_proto);
  let path_ty = CalcitTypeAnnotation::expand_schema_alias(path_proto);
  let (CalcitTypeAnnotation::EnumDef(result_def)
  | CalcitTypeAnnotation::EnumValue(result_def)
  | CalcitTypeAnnotation::Enum(result_def, _)) = result_ty.as_ref()
  else {
    return None;
  };
  let (CalcitTypeAnnotation::StructDef(path_def)
  | CalcitTypeAnnotation::StructValue(path_def)
  | CalcitTypeAnnotation::Struct(path_def, _)) = path_ty.as_ref()
  else {
    return None;
  };
  if path_def.fields.len() != 1 || !path_def.where_bounds.is_empty() || !result_def.where_bounds().is_empty() {
    return None;
  }
  fn fs_read_dir_slot_accepts(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
    if expected == actual || matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any) {
      return true;
    }
    match (expected, actual) {
      (CalcitTypeAnnotation::List(e_elem), CalcitTypeAnnotation::List(a_elem)) => {
        fs_read_dir_slot_accepts(e_elem.as_ref(), a_elem.as_ref())
      }
      (CalcitTypeAnnotation::StructValue(e_def), CalcitTypeAnnotation::StructValue(a_def)) => {
        Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name
      }
      (CalcitTypeAnnotation::Struct(e_def, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
        (Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name)
          && e_args.len() == a_args.len()
          && e_args
            .iter()
            .zip(a_args.iter())
            .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
      }
      (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::StructValue(a_def)) if e_args.is_empty() => {
        a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref()
      }
      (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
        (a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref())
          && e_args.len() == a_args.len()
          && e_args
            .iter()
            .zip(a_args.iter())
            .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
      }
      _ => false,
    }
  }

  let text = Arc::new(CalcitTypeAnnotation::String);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let field = path_def.field_types.first()?;
  collect_type_var_bindings(field.as_ref(), &text, &mut bindings);
  let substituted_field = if bindings.is_empty() {
    field.clone()
  } else {
    field.substitute_type_vars(&bindings)
  };
  if !fs_read_dir_slot_accepts(substituted_field.as_ref(), text.as_ref()) {
    return None;
  }
  let path_instance = if path_def.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::StructValue(path_def.clone()))
  } else {
    let path_args = path_def
      .generics
      .iter()
      .map(|name| lookup_normalized_generic_binding(&bindings, name))
      .collect::<Option<Vec<_>>>()?;
    Arc::new(CalcitTypeAnnotation::Struct(path_def.clone(), Arc::new(path_args)))
  };
  let children = Arc::new(CalcitTypeAnnotation::List(path_instance));
  bindings.clear();
  let mut variant_payloads: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = Vec::with_capacity(2);
  for (tag, actual) in [("ok", children), ("err", text)] {
    let variant = result_def.find_variant_by_name(tag)?;
    let [payload] = variant.payload_types() else {
      return None;
    };
    let payload = match result_def.definition_ref().and_then(|name| name.rsplit_once('/')) {
      Some((ns, _)) => qualify_schema_type_refs_in_ns(payload, ns),
      None => payload.clone(),
    };
    collect_type_var_bindings(payload.as_ref(), &actual, &mut bindings);
    variant_payloads.push((payload, actual));
  }
  for (payload, actual) in &variant_payloads {
    let substituted = if bindings.is_empty() {
      payload.clone()
    } else {
      payload.substitute_type_vars(&bindings)
    };
    if !fs_read_dir_slot_accepts(substituted.as_ref(), actual.as_ref()) {
      return None;
    }
  }
  if result_def.generics().is_empty() {
    Some(Arc::new(CalcitTypeAnnotation::EnumValue(result_def.clone())))
  } else {
    let result_args = result_def
      .generics()
      .iter()
      .map(|name| lookup_normalized_generic_binding(&bindings, name))
      .collect::<Option<Vec<_>>>()?;
    Some(Arc::new(CalcitTypeAnnotation::Enum(result_def.clone(), Arc::new(result_args))))
  }
}

fn infer_fs_read_dir_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if !(4..=5).contains(&args.len()) {
    return DYNAMIC_TYPE.clone();
  }
  synthesize_fs_read_dir_type_from_prototypes(&args[0].ty, &args[1].ty).unwrap_or_else(|| DYNAMIC_TYPE.clone())
}

/// Instantiate a generic proc return type from the synthesized argument types.
/// Type variables that no argument binds (e.g. on empty collections) default to `Never`.
fn instantiate_proc_return_type(
  arg_templates: &[Arc<CalcitTypeAnnotation>],
  return_type: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if !return_type.contains_type_var() {
    return return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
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
    bind_proc_type_vars(template, &arg.ty, &mut bindings);
  }
  let mut free = HashSet::new();
  collect_free_type_var_names(return_type, &mut free);
  for name in free {
    let bare = name.trim_start_matches('\'');
    if !bindings.contains_key(bare) {
      let never = Arc::new(CalcitTypeAnnotation::Never);
      bindings.insert(Arc::from(bare), never.clone());
      bindings.insert(Arc::from(format!("'{bare}")), never);
    }
  }
  return_type.substitute_type_vars(&bindings)
}

fn bind_proc_type_vars(
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) {
    return;
  }
  match (template, actual.as_ref()) {
    (CalcitTypeAnnotation::TypeVar(name), _) => {
      let bare = name.trim_start_matches('\'');
      if !bindings.contains_key(bare) {
        bindings.insert(Arc::from(bare), actual.clone());
        bindings.insert(Arc::from(format!("'{bare}")), actual.clone());
      }
    }
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::List(a))
    | (CalcitTypeAnnotation::Set(t), CalcitTypeAnnotation::Set(a))
    | (CalcitTypeAnnotation::Ref(t, _), CalcitTypeAnnotation::Ref(a, _))
    | (CalcitTypeAnnotation::Nullable(t, _), CalcitTypeAnnotation::Nullable(a, _)) => bind_proc_type_vars(t, a, bindings),
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::Tuple(items)) => {
      if let Some(item) = CalcitTypeAnnotation::homogeneous_tuple_item(items) {
        bind_proc_type_vars(t, item, bindings);
      }
    }
    (CalcitTypeAnnotation::Map(tk, tv), CalcitTypeAnnotation::Map(ak, av)) => {
      bind_proc_type_vars(tk, ak, bindings);
      bind_proc_type_vars(tv, av, bindings);
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::Tuple(xs)) if ts.len() == xs.len() => {
      for (t, a) in ts.iter().zip(xs.iter()) {
        bind_proc_type_vars(t, a, bindings);
      }
    }
    (CalcitTypeAnnotation::Fn(t), CalcitTypeAnnotation::Fn(a)) if t.arg_types.len() == a.arg_types.len() && a.generics.is_empty() => {
      for (tp, ap) in t.arg_types.iter().zip(a.arg_types.iter()) {
        bind_proc_type_vars(tp, ap, bindings);
      }
      bind_proc_type_vars(&t.return_type, &a.return_type, bindings);
    }
    _ => {}
  }
}

pub(super) fn collect_free_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(name) => {
      out.insert(name.clone());
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _) => collect_free_type_var_names(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_free_type_var_names(k, out);
      collect_free_type_var_names(v, out);
    }
    CalcitTypeAnnotation::Tuple(items) => {
      for item in items.iter() {
        collect_free_type_var_names(item, out);
      }
    }
    CalcitTypeAnnotation::TypeRef(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) => {
      for arg in args.iter() {
        collect_free_type_var_names(arg, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for arg in sig.arg_types.iter() {
        collect_free_type_var_names(arg, out);
      }
      if let Some(rest) = &sig.rest_type {
        collect_free_type_var_names(rest, out);
      }
      collect_free_type_var_names(&sig.return_type, out);
    }
    _ => {}
  }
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
    let sym: Arc<str> = Arc::from(format!("__proc_arg_{i}"));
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
  collect_free_type_var_names(&ty, &mut generics);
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

pub(super) fn extract_option_inner_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(name.trim_start_matches('\''), "Option" | "calcit.core/Option") && args.len() == 1 =>
    {
      Some(args[0].clone())
    }
    CalcitTypeAnnotation::Enum(def, args)
      if (def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Option") || def.name().ref_str() == "Option")
        && args.len() == 1 =>
    {
      Some(args[0].clone())
    }
    CalcitTypeAnnotation::EnumValue(def)
      if def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Option") || def.name().ref_str() == "Option" =>
    {
      Some(Arc::new(CalcitTypeAnnotation::Never))
    }
    _ => None,
  }
}

pub(super) fn extract_result_inner_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(name.trim_start_matches('\''), "Result" | "calcit.core/Result") && args.len() == 2 =>
    {
      Some((args[0].clone(), args[1].clone()))
    }
    CalcitTypeAnnotation::Enum(def, args)
      if (def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Result") || def.name().ref_str() == "Result")
        && args.len() == 2 =>
    {
      Some((args[0].clone(), args[1].clone()))
    }
    CalcitTypeAnnotation::EnumValue(def)
      if def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Result") || def.name().ref_str() == "Result" =>
    {
      let never = Arc::new(CalcitTypeAnnotation::Never);
      Some((never.clone(), never))
    }
    _ => None,
  }
}

pub(super) fn infer_option_or_result_method_return_type(
  recv_ty: &CalcitTypeAnnotation,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(inner) = extract_option_inner_type(recv_ty) {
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
        .map(|a| merge_branch_never_type_args(&core_option_type(inner.clone()), &a.ty)),
      "or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| merge_branch_never_type_args(&core_option_type(inner.clone()), &sig.return_type)),
      "map" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_option_type(sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "filter" => Some(core_option_type(inner)),
      "ok-or" => args.first().map(|err| core_result_type(inner.clone(), err.ty.clone())),
      "ok-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_result_type(inner.clone(), sig.return_type.clone())),
      "fold" => args.first().map(|none_val| none_val.ty.clone()),
      _ => None,
    };
  }
  if let Some((ok_ty, err_ty)) = extract_result_inner_types(recv_ty) {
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
        .map(|sig| core_result_type(sig.return_type.clone(), err_ty.clone())),
      "map-err" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_result_type(ok_ty.clone(), sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "ok" => Some(core_option_type(ok_ty)),
      "err" => Some(core_option_type(err_ty)),
      _ => None,
    };
  }
  None
}

pub(super) fn homogeneous_enum_payload_slot_type(
  enum_ty: &CalcitTypeAnnotation,
  enum_def: &CalcitEnumDef,
  payload_slot: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let generic_bindings = extract_enum_generic_bindings(enum_ty, Some(enum_def));
  let mut slot_tys = Vec::new();
  for variant in enum_def.variants() {
    if let Some(raw_ty) = variant.payload_types().get(payload_slot) {
      slot_tys.push(normalize_lexical_type_vars(&raw_ty.substitute_type_vars(&generic_bindings)));
    }
  }
  if slot_tys.is_empty() {
    return None;
  }
  let hom = infer_homogeneous_type(slot_tys.iter());
  if is_dynamic_expr_type(&hom) || matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
    None
  } else {
    Some(hom)
  }
}

fn infer_enum_nth_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let Some(enum_arg) = args.first() else {
    return DYNAMIC_TYPE.clone();
  };
  let Some(idx_arg) = args.get(1) else {
    return DYNAMIC_TYPE.clone();
  };
  if let TypedExprKind::Literal(TypedLiteral::Number(n)) = idx_arg.kind
    && n >= 0.0
    && n.fract() == 0.0
  {
    let idx = n as usize;
    if idx == 0 {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnum,
        args: ctor_args,
      } = &enum_arg.kind
        && let Some(head_arg) = ctor_args.first()
      {
        return head_arg.ty.clone();
      }
      return Arc::new(CalcitTypeAnnotation::Tag);
    }
    let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
    if let Some(enum_def) = resolve_enum_def_from_type(&expanded)
      && let Some(slot_ty) = homogeneous_enum_payload_slot_type(&expanded, &enum_def, idx - 1)
    {
      return slot_ty;
    }
    return DYNAMIC_TYPE.clone();
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
  if let Some(enum_def) = resolve_enum_def_from_type(&expanded)
    && enum_def.variants().len() == 1
  {
    let generic_bindings = extract_enum_generic_bindings(&expanded, Some(&enum_def));
    let payloads: Vec<Arc<CalcitTypeAnnotation>> = enum_def.variants()[0]
      .payload_types()
      .iter()
      .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&generic_bindings)))
      .collect();
    let hom = infer_homogeneous_type(payloads.iter());
    if !is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
      return hom;
    }
  }
  DYNAMIC_TYPE.clone()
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
  match (left.as_ref(), right.as_ref()) {
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => {
      Arc::new(CalcitTypeAnnotation::List(merge_branch_never_type_args(a, b)))
    }
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => {
      Arc::new(CalcitTypeAnnotation::Set(merge_branch_never_type_args(a, b)))
    }
    (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => Arc::new(CalcitTypeAnnotation::Map(
      merge_branch_never_type_args(k1, k2),
      merge_branch_never_type_args(v1, v2),
    )),
    (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) if t1.len() == t2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = t1.iter().zip(t2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Enum(e1, a1), CalcitTypeAnnotation::Enum(e2, a2)) if e1 == e2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Enum(e1, a1), CalcitTypeAnnotation::TypeRef(n2, a2))
      if a1.len() == a2.len() && enum_def_matches_type_ref(e1, n2) =>
    {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::Enum(e2, a2))
      if a1.len() == a2.len() && enum_def_matches_type_ref(e2, n1) =>
    {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e2.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::TypeRef(n2, a2)) if n1 == n2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::TypeRef(n1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Struct(s1, a1), CalcitTypeAnnotation::Struct(s2, a2)) if s1 == s2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Struct(s1.clone(), Arc::new(merged)))
    }
    _ => infer_homogeneous_type([left, right].into_iter()),
  }
}

fn enum_def_matches_type_ref(enum_def: &CalcitEnumDef, ref_name: &str) -> bool {
  let clean_ref = ref_name.trim_start_matches('\'');
  if let Some(def_ref) = enum_def.definition_ref().map(AsRef::as_ref)
    && clean_ref.contains('/')
  {
    return def_ref == clean_ref;
  }
  let short_ref = clean_ref.rsplit('/').next().unwrap_or(clean_ref);
  enum_def.name().ref_str() == short_ref
}
