use crate::calcit::type_annotation::code_resolves_to_nominal_type_def;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{
  calcit::{
    self, Calcit, CalcitFnTypeAnnotation, CalcitImport, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, SchemaKind,
  },
  program,
};

use super::super::{
  ScopeTypes,
  checked_call_contract::{resolve_checked_call_contract, select_fn_case},
  find_trait_field_type, lookup_source_backed_trait_def, resolve_namespace_type_refs_for_body, tag_annotation,
  trait_is_external_object, trait_list_from_type,
};
use super::*;

/// Project one static step of `&get-raw` / `&get-in`. Returns `None` for
/// dynamic keys, missing struct fields, incompatible map keys, or open bases.
fn project_static_access_step(
  base_type: &Arc<CalcitTypeAnnotation>,
  step: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(base_type);
  match expanded.as_ref() {
    T::Struct(..) | T::TypeRef(..) if expanded.resolve_to_struct().is_some() => {
      let Calcit::Tag(field) = step else { return None };
      resolve_struct_field_type(expanded.as_ref(), field.ref_str())
    }
    T::Map(key_type, val_type) if !matches!(key_type.as_ref(), T::Never) => {
      let step_type = resolve_type_value(step, scope_types)?;
      step_type.as_ref().is_compatible_with(key_type.as_ref()).then(|| val_type.clone())
    }
    T::Tuple(slots) => {
      let idx = non_negative_int_literal(step)?;
      slots.get(idx).cloned()
    }
    T::List(elem_type) => {
      let step_type = resolve_type_value(step, scope_types)?;
      matches!(step_type.as_ref(), T::Number | T::Numeric(_)).then(|| elem_type.clone())
    }
    T::String => {
      let step_type = resolve_type_value(step, scope_types)?;
      matches!(step_type.as_ref(), T::Number | T::Numeric(_)).then(|| Arc::new(T::String))
    }
    _ if expanded.resolve_to_enum().is_some() => {
      let lit_idx = non_negative_int_literal(step)?;
      if lit_idx == 0 {
        let enum_def = expanded.resolve_to_enum()?;
        return (!CalcitTypeAnnotation::is_anonymous_enum_def(&enum_def)).then(|| Arc::new(T::Tag));
      }
      let (_, slots) = resolve_enum_slot_types(&expanded, Some(lit_idx), false)?;
      let mut iter = slots.into_iter();
      let mut common = iter.next()?;
      for next in iter {
        common = join_return_types(common, next)?;
      }
      (!matches!(common.as_ref(), T::Dynamic | T::Never)).then_some(common)
    }
    _ => None,
  }
}

fn infer_static_get_raw_type(base: &Calcit, key: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let base_type = resolve_type_value(base, scope_types)?;
  let projected = project_static_access_step(&base_type, key, scope_types)?;
  (!matches!(projected.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)).then_some(projected)
}

fn infer_static_get_in_type(base: &Calcit, path: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  let Calcit::List(path_items) = path else { return None };
  if !matches!(path_items.first(), Some(Calcit::Proc(CalcitProc::List))) {
    return None;
  }
  let mut current = resolve_type_value(base, scope_types)?;
  for step in path_items.iter().skip(1) {
    // `&get-in` returns `Option :none` upon encountering `nil`, so stepping past
    // a nullable value only proceeds when the value is non-nil.
    if let T::Nullable(inner) = current.as_ref() {
      current = inner.clone();
    }
    current = project_static_access_step(&current, step, scope_types)?;
  }
  if let T::Nullable(inner) = current.as_ref() {
    current = inner.clone();
  }
  (!matches!(current.as_ref(), T::Dynamic | T::Never | T::Nil)).then(|| T::core_option_type(current))
}

pub(crate) fn infer_return_type_from_compiled_callable(
  ns: &str,
  def: &str,
  call_expr: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A tuple position always exists, so `nth` with a literal index returns the
  // bare slot value, matching its `&list:nth` lowering. A named tuple alias
  // reads like its inline tuple, as the lowering expands it.
  if ns == calcit::CORE_NS
    && def == "nth"
    && let (Some(receiver), Some(index)) = (call_expr.get(1), call_expr.get(2))
    && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
    && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
    && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
    && let Ok(index) = tuple_literal_index(index, slots.len())
  {
    return Some(slots[index].clone());
  }
  if ns == calcit::CORE_NS {
    let args = call_expr.drop_left();
    // Lowered `&list:map` (homogeneous tuple length) and `&map:map` (closed
    // pair-tuple output) retain the checked `"map"` contract so pipelines keep
    // concrete output types.
    if def == "&list:map"
      && let Some(receiver) = args.first()
      && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
      && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
      && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
      && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
      && let Some(mapped) = infer_return_type_from_compiled_callable(ns, "map", call_expr, scope_types)
      && matches!(mapped.as_ref(), CalcitTypeAnnotation::Tuple(_))
    {
      return Some(mapped);
    }
    if matches!(def, "&list:map" | "&map:map")
      && let Some(contract) = resolve_checked_call_contract(ns, "map", &args, scope_types)
      && contract_return_captures_only_inputs(&contract.return_type, args.iter(), scope_types)
    {
      let keep = match def {
        "&list:map" => matches!(contract.return_type.as_ref(), CalcitTypeAnnotation::Tuple(_)),
        "&map:map" => {
          matches!(contract.return_type.as_ref(), CalcitTypeAnnotation::Map(_, _))
            && !matches!(
              contract.return_type.as_ref(),
              CalcitTypeAnnotation::Map(k, v)
                if matches!(k.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic)
            )
        }
        _ => false,
      };
      if keep {
        return Some(contract.return_type);
      }
    }
    if let Some(contract) = resolve_checked_call_contract(ns, def, &args, scope_types)
      && contract_return_captures_only_inputs(&contract.return_type, args.iter(), scope_types)
    {
      return Some(contract.return_type);
    }
  }
  if ns == calcit::CORE_NS
    && let Some(inferred) = infer_core_nominal_absence_return_type(def, call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "&get-raw"
    && call_expr.len() == 3
    && let (Some(base), Some(key)) = (call_expr.get(1), call_expr.get(2))
    && let Some(projected) = infer_static_get_raw_type(base, key, scope_types)
  {
    return Some(projected);
  }
  if ns == calcit::CORE_NS
    && def == "&get-in"
    && call_expr.len() == 3
    && let (Some(base), Some(path)) = (call_expr.get(1), call_expr.get(2))
    && let Some(projected) = infer_static_get_in_type(base, path, scope_types)
  {
    return Some(projected);
  }
  if ns == calcit::CORE_NS
    && def == "update"
    && call_expr.len() == 4
    && let Some(receiver_type) = call_expr.get(1).and_then(|receiver| resolve_type_value(receiver, scope_types))
    && CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type)
      .resolve_to_struct()
      .is_some()
  {
    // Struct update is outside the collection contract but still preserves
    // the nominal receiver for checked field access after the call.
    return Some(receiver_type);
  }
  if ns == calcit::CORE_NS
    && def == "%::"
    && let Some(inferred) = infer_enum_annotation(call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "impl-traits"
    && let Some(inferred) = infer_impl_attachment_type(call_expr, scope_types)
  {
    return Some(inferred);
  }

  // A definition schema is the public contract and is stronger evidence than
  // a Dynamic return inferred from its implementation body. Read it before
  // compiled metadata so generic collection/ref shapes survive call sites.
  // Resolve the declaration before substituting caller argument types. Resolving
  // the result afterward would reinterpret a caller-owned generic payload in ns.
  // Compiler-generated nominal method callables have no Snapshot definition.
  // Their checked trait schema lives in the compiled payload; looking only in
  // source metadata would discard that contract after method lowering.
  let callable_schema = lookup_definition_value_schema(ns, def);
  let declared_schema = resolve_namespace_type_refs_for_body(callable_schema, ns);
  let call_args = call_expr.drop_left();
  let selected_case = match declared_schema.as_ref() {
    CalcitTypeAnnotation::Fn(info) if !info.cases.is_empty() => select_fn_case(info, ns, &call_args, scope_types).filter(|case| {
      let dissoc_map_missing_key = ns == calcit::CORE_NS
        && def == "dissoc"
        && matches!(case.arg_types.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Map(_, _)))
        && !call_args
          .iter()
          .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        && call_args.len() < 2;
      !dissoc_map_missing_key && case_args_proven_for_return(case, ns, &call_args, scope_types)
    }),
    _ => None,
  };
  let open_return = match selected_case.as_deref() {
    Some(case) => matches!(case.return_type.as_ref(), CalcitTypeAnnotation::Dynamic),
    None => {
      matches!(declared_schema.as_ref(), CalcitTypeAnnotation::Fn(info) if matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic))
    }
  };
  if super::super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get)
    && selected_case.is_none()
    && (crate::snapshot::schema_annotation_is_missing(&declared_schema) || open_return)
    && let Some(returned) = with_callable_return_inference(ns, def, || {
      // Open metadata is not evidence either way. During an audit, recover
      // the source implementation's actual return without changing its public
      // contract or using a declared return as proof of that implementation.
      let implementation = infer_compiled_definition_implementation_type(ns, def)?;
      let CalcitTypeAnnotation::Fn(implementation) = implementation.as_ref() else {
        return None;
      };
      let signature = match declared_schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => signature,
        _ => implementation,
      };
      let returned = resolve_namespace_type_refs_for_body(implementation.return_type.clone(), ns);
      let resolved = resolve_generic_return_type_parts_with_where_bounds(
        signature.generics.as_ref(),
        signature.where_bounds.as_ref(),
        &signature.arg_types,
        signature.rest_type.as_ref(),
        &returned,
        call_expr.iter().skip(1),
        scope_types,
      )
      .or_else(|| (!returned.contains_type_var()).then(|| returned.clone()))?;
      Some(invocation_return_type(signature, resolved, definition_marks_async(ns, def)))
    })
  {
    super::super::mark_audit_inference_diverged();
    return Some(returned);
  }
  if let CalcitTypeAnnotation::Fn(info) = declared_schema.as_ref() {
    let active = selected_case.as_deref().unwrap_or(info);
    let declared_return = resolve_generic_return_type_parts_with_where_bounds(
      active.generics.as_ref(),
      active.where_bounds.as_ref(),
      &active.arg_types,
      active.rest_type.as_ref(),
      &active.return_type,
      call_expr.iter().skip(1),
      scope_types,
    )
    // An explicit Dynamic result is a known open contract, not missing
    // inference. Do not let the caller's concrete context fill that gap.
    .or_else(|| (!active.return_type.contains_type_var()).then(|| active.return_type.clone()));
    if let Some(declared_return) = declared_return {
      // A public schema remains authoritative for the nominal shape and type
      // arguments, but an implementation can construct that same nominal
      // type through a top-level `impl-traits` alias. Preserve the attached
      // method table when compiled inference has that stronger evidence.
      if declared_return.resolve_to_struct().is_some()
        && let Some(compiled) = program::lookup_compiled_def(ns, def)
        && let Some(inferred_body_return) = infer_compiled_callable_body_return(ns, def, &compiled.preprocessed_code)
        && let Some(enriched) =
          enrich_declared_struct_return_with_impls(&declared_return, &resolve_namespace_type_refs_for_body(inferred_body_return, ns))
      {
        return Some(invocation_return_type(info, enriched, definition_marks_async(ns, def)));
      }
      return Some(invocation_return_type(info, declared_return, definition_marks_async(ns, def)));
    }
  }
  if let CalcitTypeAnnotation::Macro(signature) = declared_schema.as_ref()
    && let Some(inferred) = infer_macro_call_return_type(ns, def, signature, &call_args, scope_types)
  {
    return Some(inferred);
  }

  // Prefer compiled callable metadata. The four core enum constructors are
  // also needed while the core is bootstrapping, before their payloads are
  // compiled; their declared schemas unlock receiver-first method calls.
  if let Some(compiled) = program::lookup_compiled_def(ns, def) {
    // Avoid evaluating compiled payloads during preprocess type inference.
    // Evaluating function code here can recurse back into preprocess and overflow stack.
    match compiled.preprocessed_code {
      Calcit::List(ref forms) if crate::snapshot::schema_annotation_is_missing(&declared_schema) => {
        // Source-backed definitions retain a preprocessed defn rather than a
        // runtime Fn. Reuse its checked contract, without evaluating the body
        // or replacing an explicit public Dynamic declaration.
        if let Some(CalcitTypeAnnotation::Fn(info)) = forms
          .iter()
          .skip(3)
          .find_map(CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form)
          .as_deref()
        {
          let qualified = resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(info.clone())), ns);
          let CalcitTypeAnnotation::Fn(info) = qualified.as_ref() else {
            unreachable!("a qualified function annotation remains a function annotation")
          };
          let returned = resolve_generic_return_type_parts_with_where_bounds(
            info.generics.as_ref(),
            info.where_bounds.as_ref(),
            &info.arg_types,
            info.rest_type.as_ref(),
            &info.return_type,
            call_expr.iter().skip(1),
            scope_types,
          )
          .or_else(|| (!info.return_type.contains_type_var()).then(|| info.return_type.clone()))?;
          return Some(invocation_return_type(info, returned, definition_marks_async(ns, def)));
        }
      }
      Calcit::Fn { info, .. } => {
        let qualified = resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::from_calcit_fn(&info)), ns);
        let CalcitTypeAnnotation::Fn(signature) = qualified.as_ref() else {
          unreachable!("a qualified function annotation remains a function annotation")
        };
        if let Some(resolved) = resolve_generic_return_type_parts_with_where_bounds(
          signature.generics.as_ref(),
          signature.where_bounds.as_ref(),
          &signature.arg_types,
          signature.rest_type.as_ref(),
          &signature.return_type,
          call_expr.iter().skip(1),
          scope_types,
        ) {
          return Some(if definition_marks_async(ns, def) {
            pending_async_value(resolved)
          } else {
            resolved
          });
        }
        return Some(if definition_marks_async(ns, def) {
          pending_async_value(signature.return_type.clone())
        } else {
          signature.return_type.clone()
        });
      }
      Calcit::Proc(proc) => {
        if let Some(type_sig) = proc.get_type_signature() {
          return Some(resolve_namespace_type_refs_for_body(type_sig.return_type.clone(), ns));
        }
      }
      _ => {}
    }
  }
  if let Some(Calcit::EnumDef(enum_def)) = resolve_program_value_for_preprocess(ns, def, None) {
    let mut enum_call = Vec::with_capacity(call_expr.len() + 1);
    enum_call.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
    enum_call.push(Calcit::EnumDef(enum_def));
    enum_call.extend(call_expr.iter().skip(1).cloned());
    if let Some(inferred) = infer_enum_annotation(&CalcitList::from(enum_call.as_slice()), scope_types) {
      return Some(inferred);
    }
  }

  None
}

thread_local! {
  static INFERRED_CALLABLE_IMPL_RETURNS: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

pub(super) fn with_callable_return_inference<R>(ns: &str, def: &str, infer: impl FnOnce() -> Option<R>) -> Option<R> {
  let key = (ns.to_owned(), def.to_owned());
  let entered = INFERRED_CALLABLE_IMPL_RETURNS.with(|definitions| definitions.borrow_mut().insert(key.clone()));
  if !entered {
    return None;
  }
  struct Restore((String, String));
  impl Drop for Restore {
    fn drop(&mut self) {
      INFERRED_CALLABLE_IMPL_RETURNS.with(|definitions| {
        definitions.borrow_mut().remove(&self.0);
      });
    }
  }
  let _restore = Restore(key);
  infer()
}

pub(super) fn infer_compiled_callable_body_return(ns: &str, def: &str, code: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  with_callable_return_inference(ns, def, || {
    let body = match code {
      Calcit::Fn { info, .. } => info.body.last()?,
      Calcit::List(items)
        if matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
            _
          ))
        ) =>
      {
        items.get(items.len().checked_sub(1)?)?
      }
      _ => return None,
    };
    infer_guaranteed_nominal_impl_return(body)
  })
}

pub(super) fn infer_guaranteed_nominal_impl_return(expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    match head {
      Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
        return items
          .get(items.len().checked_sub(1)?)
          .and_then(infer_guaranteed_nominal_impl_return);
      }
      Calcit::Syntax(CalcitSyntax::If, _) => {
        let true_type = infer_guaranteed_nominal_impl_return(items.get(2)?);
        let false_expr = items.get(3)?;
        let false_type = infer_guaranteed_nominal_impl_return(false_expr);
        return merge_guaranteed_impl_returns(items.get(2)?, true_type, false_expr, false_type);
      }
      Calcit::Syntax(CalcitSyntax::Match, _) => {
        let mut merged = None;
        for branch_expr in preprocessed_match_bodies(items)? {
          if expression_definitely_diverges(branch_expr) {
            continue;
          }
          let branch_type = infer_guaranteed_nominal_impl_return(branch_expr)?;
          if let Some(previous) = &merged
            && previous != &branch_type
          {
            return None;
          }
          merged = Some(branch_type);
        }
        return merged;
      }
      _ => {}
    }
  }

  infer_type_from_expr(expr, &ScopeTypes::new()).filter(|annotation| match annotation.as_ref() {
    CalcitTypeAnnotation::Struct(struct_def, _) => !struct_def.impls.is_empty(),
    _ => false,
  })
}

pub(super) fn merge_guaranteed_impl_returns(
  true_expr: &Calcit,
  true_type: Option<Arc<CalcitTypeAnnotation>>,
  false_expr: &Calcit,
  false_type: Option<Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match (true_type, false_type) {
    (Some(a), Some(b)) if a == b => Some(a),
    (Some(a), None) if expression_definitely_diverges(false_expr) => Some(a),
    (None, Some(b)) if expression_definitely_diverges(true_expr) => Some(b),
    _ => None,
  }
}

pub(super) fn enrich_declared_struct_return_with_impls(
  declared: &Arc<CalcitTypeAnnotation>,
  inferred: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CalcitTypeAnnotation::Struct(inferred_struct, _) = inferred.as_ref() else {
    return None;
  };
  if inferred_struct.impls.is_empty() {
    return None;
  }

  let mut declared_struct = declared.resolve_to_struct()?;
  if declared_struct.name != inferred_struct.name
    || declared_struct.fields != inferred_struct.fields
    || declared_struct.field_types != inferred_struct.field_types
    || declared_struct.generics != inferred_struct.generics
    || declared_struct.where_bounds != inferred_struct.where_bounds
  {
    return None;
  }
  declared_struct.impls.clone_from(&inferred_struct.impls);

  match declared.as_ref() {
    CalcitTypeAnnotation::TypeRef(_, args) | CalcitTypeAnnotation::Struct(_, args) => {
      Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(declared_struct), args.clone())))
    }
    _ => None,
  }
}

pub(super) fn infer_core_nominal_absence_return_type(
  def: &str,
  call_expr: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match def {
    "find" => {
      let element_type = call_expr
        .get(1)
        .and_then(|value| resolve_type_value(value, scope_types))
        .and_then(|value_type| match value_type.as_ref() {
          CalcitTypeAnnotation::List(inner) => Some(inner.clone()),
          _ => None,
        })
        .unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
      Some(CalcitTypeAnnotation::core_option_type(element_type))
    }
    "find-index" | "index-of" => Some(CalcitTypeAnnotation::core_option_type(tag_annotation("number"))),
    "parse-float" => Some(CalcitTypeAnnotation::core_result_type(
      tag_annotation("number"),
      tag_annotation("string"),
    )),
    "get-env" => Some(CalcitTypeAnnotation::core_option_type(tag_annotation("string"))),
    _ => None,
  }
}

pub(super) fn js_host_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::JsObject)
}

pub(super) fn js_nullish_host_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Nullable(js_host_value_type()))
}

/// Shared compiler signature for variadic JS value-constructor intrinsics whose
/// return type is always an opaque `JsObject` across fixed calls, spread calls,
/// and CLI `query` metadata (#1243).
pub fn special_js_intrinsic_signature(name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  match name {
    "js-array" | "&js-object" => Some(Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Variadic(calcit::DYNAMIC_TYPE.clone()))],
      js_host_value_type(),
    ))),
    _ => None,
  }
}

pub(super) fn infer_external_field_type(
  base_type: &CalcitTypeAnnotation,
  key_arg: Option<&Calcit>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let field_name = key_arg.and_then(extract_field_name)?;
  let traits = trait_list_from_type(base_type)?;
  let (trait_def, field_type) = find_trait_field_type(&traits, field_name)?;
  trait_is_external_object(trait_def).then(|| field_type.clone())
}

pub(super) fn infer_js_ffi_call_return_type(
  name: &str,
  call_expr: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match name {
    // JavaScript's `typeof` operator always produces one of the specified
    // string tags. Unlike arbitrary host calls, its result is neither opaque
    // nor nullish, even when the inspected value is null or undefined.
    "js/typeof" => Some(tag_annotation("string")),
    // JavaScript indexed/property reads may yield `undefined` or `null`. Keep
    // the raw host value opaque as well as nullable so a nil check alone does
    // not silently prove that it is a Calcit Number/String/etc.
    "js-get" => {
      let field_type = call_expr
        .get(1)
        .and_then(|base| resolve_type_value(base, scope_types))
        .and_then(|base_type| infer_external_field_type(base_type.as_ref(), call_expr.get(2)));
      Some(
        field_type
          .map(|field_type| Arc::new(CalcitTypeAnnotation::Nullable(field_type)))
          .unwrap_or_else(js_nullish_host_value_type),
      )
    }
    "aget" => Some(js_nullish_host_value_type()),
    // Assignment expressions evaluate to the assigned value in JavaScript.
    "aset" | "js-set" => call_expr
      .get(3)
      .and_then(|value| resolve_type_value(value, scope_types))
      .or_else(|| Some(js_host_value_type())),
    "js-delete" | "exists?" | "instance?" => Some(tag_annotation("bool")),
    "&js-object" | "js-array" => special_js_intrinsic_signature(name)
      .as_deref()
      .and_then(|annotation| annotation.as_function().map(|sig| sig.return_type.clone())),
    "new" => Some(js_host_value_type()),
    _ if name.starts_with("js/") => Some(js_nullish_host_value_type()),
    _ => None,
  }
}

pub(in super::super) fn extract_literal_list_items(form: &Calcit) -> Option<Vec<&Calcit>> {
  literal_list_members(form, false)
}

pub(super) fn literal_list_members(form: &Calcit, allow_spread_wrapper: bool) -> Option<Vec<&Calcit>> {
  let Calcit::List(items) = form else {
    return None;
  };

  let mut members = items.iter();
  let head = members.next()?;
  let head = if allow_spread_wrapper && matches!(head, Calcit::Syntax(CalcitSyntax::CallSpread, _)) {
    members.next()?
  } else {
    head
  };
  let is_list_literal = matches!(head, Calcit::Proc(CalcitProc::List))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "[]");

  if !is_list_literal {
    return None;
  }

  Some(members.collect())
}

/// Expand only source-owned literal spreads without evaluating any expression.
pub(in super::super) fn expand_literal_call_arguments(args: &CalcitList) -> Result<CalcitList, Option<&Calcit>> {
  let mut expanded = Vec::new();
  let mut arguments = args.iter().collect::<Vec<_>>();
  arguments.reverse();
  while let Some(argument) = arguments.pop() {
    if !matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      expanded.push(argument.clone());
      continue;
    }
    let operand = arguments.pop();
    let items = operand.and_then(|form| literal_list_members(form, true)).ok_or(operand)?;
    // Nested constructor spreads retain their source-owned members. Inspect
    // them iteratively in evaluation order, without evaluating runtime lists.
    arguments.extend(items.into_iter().rev());
  }
  Ok(CalcitList::from(expanded.as_slice()))
}

pub(super) fn infer_macro_call_return_type(
  ns: &str,
  def: &str,
  signature: &calcit::MacroSignature,
  call_args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let min = signature.required_inputs.len();
  let max = min + signature.optional_inputs.len();
  if call_args.len() < min
    || (signature.rest_input.is_none() && call_args.len() > max)
    || call_args.iter().any(super::super::type_checking::may_rebind_local)
  {
    return None;
  }

  if ns == calcit::CORE_NS && program::has_bundled_core_source() {
    let lowered = match def {
      "let" => super::super::try_lower_core_let_macro(call_args, ns),
      "cond" => super::super::native_macros::try_lower_core_cond_macro(call_args, ns),
      "->" => super::super::native_macros::try_lower_core_thread_first_macro(call_args),
      "->>" => super::super::native_macros::try_lower_core_thread_last_macro(call_args),
      "if-not" => super::super::native_macros::try_lower_core_if_not_macro(call_args, ns),
      "when" => super::super::native_macros::try_lower_core_when_macro(call_args, ns),
      "when-not" => super::super::native_macros::try_lower_core_when_not_macro(call_args, ns),
      "let-some?" => super::super::native_macros::try_lower_core_let_some_macro(call_args, ns),
      "{}" => super::super::try_lower_core_map_macro(call_args),
      _ => None,
    };
    if let Some(lowered) = lowered {
      return infer_type_from_expr(&lowered, scope_types);
    }
  }

  let calcit::MacroExpansionType::Expr(expected) = &signature.expansion else {
    return None;
  };
  let tail_polymorphic_rest = super::super::is_tail_polymorphic_rest_input(signature);
  let macro_generics: HashSet<&Arc<str>> = signature.generics.iter().collect();
  let mut matched_macro_vars: HashSet<Arc<str>> = HashSet::new();
  let mut bindings = HashMap::new();
  for (idx, arg) in call_args.iter().enumerate() {
    let Some(contract) = super::super::macro_input_contract(signature, idx) else {
      continue;
    };
    match contract {
      calcit::MacroSyntaxType::Syntax => {}
      calcit::MacroSyntaxType::SyntaxSymbol => {
        if !matches!(arg, Calcit::Symbol { .. }) {
          return None;
        }
      }
      calcit::MacroSyntaxType::SyntaxList => {
        if !matches!(arg, Calcit::List(_)) {
          return None;
        }
      }
      calcit::MacroSyntaxType::Expr(param) => {
        if tail_polymorphic_rest && idx >= max && idx + 1 < call_args.len() {
          continue;
        }
        let actual = infer_type_from_expr(arg, scope_types)?;
        if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
          || !actual.as_ref().compatible_with_bindings(param.as_ref(), &mut bindings)
        {
          return None;
        }
        for v in signature.generics.iter() {
          if param.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(name) if name == v)) {
            matched_macro_vars.insert(v.clone());
          }
        }
      }
    }
  }

  let has_unbound_macro_var = expected.any_component(|annotation| {
    matches!(annotation, CalcitTypeAnnotation::TypeVar(name) if macro_generics.contains(name) && !matched_macro_vars.contains(name))
  });
  if has_unbound_macro_var {
    return None;
  }
  Some(expected.substitute_type_vars(&bindings))
}

thread_local! {
  static INFERRED_DEFINITIONS: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

pub(super) fn infer_definition_value_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (ns.to_owned(), def.to_owned());
  let entered = INFERRED_DEFINITIONS.with(|definitions| definitions.borrow_mut().insert(key.clone()));
  if !entered {
    return Some(calcit::DYNAMIC_TYPE.clone());
  }

  let inferred = infer_definition_value_type_inner(ns, def);
  INFERRED_DEFINITIONS.with(|definitions| {
    definitions.borrow_mut().remove(&key);
  });
  inferred
}

/// Generated callables have no source entry; retain their checked compiled
/// contract for both ordinary calls and first-class/spread-call inference.
pub(super) fn lookup_definition_value_schema(ns: &str, def: &str) -> Arc<CalcitTypeAnnotation> {
  let schema = program::lookup_def_schema(ns, def);
  if !program::has_def_code(ns, def) {
    program::lookup_compiled_def(ns, def)
      .map(|compiled| compiled.schema)
      .unwrap_or(schema)
  } else {
    schema
  }
}

pub(super) fn infer_definition_value_type_inner(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let schema = lookup_definition_value_schema(ns, def);

  // A declaration has a stable source origin. Re-running its constructor
  // during inference would mint unrelated runtime IDs on every lookup.
  let schema_allows_trait_metadata = matches!(
    schema.as_ref(),
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::TraitDef)
  );
  if schema_allows_trait_metadata && let Some(definition) = lookup_source_backed_trait_def(ns, def) {
    return Some(Arc::new(CalcitTypeAnnotation::TraitDef(Arc::new(
      definition.with_definition_ref(ns, def),
    ))));
  }

  // Data definitions keep `:dynamic` as their value schema because their
  // concrete shape is declared in the source form. Resolve the nominal name
  // before looking at compiled metadata: preprocessing a `defstruct` can
  // temporarily expose an implementation helper, which must not replace the
  // source-owned definition object or conflate it with an instance type.
  let schema_is_data_definition_marker = matches!(
    schema.as_ref(),
    CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::StructDef | calcit::OpenTypeFamily::EnumDef)
  );
  if schema_is_data_definition_marker {
    let named_type = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])));
    let source_is_nominal = program::lookup_def_code(ns, def).is_some_and(|code| code_resolves_to_nominal_type_def(&code));
    if source_is_nominal {
      if let Some(definition) = named_type.resolve_to_enum() {
        return Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(definition))));
      }
      if let Some(definition) = named_type.resolve_to_struct() {
        return Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(definition))));
      }
      return Some(named_type);
    }
  }

  let explicitly_dynamic =
    matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) && !crate::snapshot::schema_annotation_is_missing(&schema);

  // Static data/trait/impl declarations carry richer metadata in their
  // preprocessed value than in the intentionally broad top-level schema.
  // Prefer that concrete metadata so definition values stay distinct from
  // their instance types and imported `impl-traits` calls retain their method table.
  if let Some(compiled) = program::lookup_compiled_def(ns, def)
    && let Some(inferred) = infer_type_from_expr(&compiled.preprocessed_code, &ScopeTypes::new())
  {
    let is_concrete_metadata = matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::Struct(..)
        | CalcitTypeAnnotation::Enum(..)
        | CalcitTypeAnnotation::StructDef(..)
        | CalcitTypeAnnotation::EnumDef(..)
        | CalcitTypeAnnotation::TraitDef(..)
        | CalcitTypeAnnotation::ImplDef(..)
        | CalcitTypeAnnotation::TraitSet(..)
    );
    // TraitSet annotations prove capabilities of values; only TraitDef
    // describes the trait definition itself.
    let is_definition_metadata = matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::StructDef(..)
        | CalcitTypeAnnotation::EnumDef(..)
        | CalcitTypeAnnotation::TraitDef(..)
        | CalcitTypeAnnotation::ImplDef(..)
    );
    if is_concrete_metadata && (!explicitly_dynamic || is_definition_metadata) {
      return Some(inferred);
    }
  }

  // Preserve definition descriptors above, but never recover an ordinary
  // value's concrete type through an explicitly open producer contract.
  if explicitly_dynamic {
    return Some(schema);
  }

  if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Some(definition_value_schema(ns, def, schema));
  }

  // Data definitions often keep `:dynamic` as their value schema because their concrete field
  // shape lives in the source form. Preserve a named TypeRef here instead of mistaking the
  // synthetic struct prototype used during preprocessing for a runtime struct instance.
  let named_type = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])));
  if named_type.resolve_to_struct().is_some() || named_type.resolve_to_enum().is_some() {
    return Some(named_type);
  }

  let compiled = program::lookup_compiled_def(ns, def)?;
  match compiled.preprocessed_code {
    Calcit::Fn { info, .. } => Some(definition_value_schema(
      ns,
      def,
      Arc::new(CalcitTypeAnnotation::from_calcit_fn(&info)),
    )),
    Calcit::Proc(proc) => proc.get_type_signature().map(|signature| {
      Arc::new(CalcitTypeAnnotation::from_proc_parts(
        signature.arg_types.clone(),
        signature.return_type.clone(),
        proc.arity(),
      ))
    }),
    value => infer_type_from_expr(&value, &ScopeTypes::new()),
  }
}

/// Infer an expression type from already-preprocessed code without executing it.
/// Local nodes retain their lexical type information, while imports resolve from compiled metadata.
pub fn infer_static_type_from_expr(expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_type_from_expr(expr, &ScopeTypes::new())
}

/// Read the static value type of one definition, the same way a resolved
/// reference to it is typed during preprocessing. This is the definition's
/// declared contract, not evidence about any particular use site.
pub fn infer_static_definition_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_definition_value_type(ns, def)
}

/// Prove a fixed call from already-processed expressions, without executing them.
/// This uses the compiler's ordinary proof relation, not compatibility matching.
pub fn fixed_call_arguments_are_proven(callable: &Calcit, arguments: &[Calcit]) -> bool {
  let Some(signature) = infer_static_type_from_expr(callable).and_then(|annotation| annotation.resolve_to_nonoptional_fn()) else {
    return false;
  };
  if signature.fn_kind != SchemaKind::Fn
    || signature.rest_type.is_some()
    || !signature.where_bounds.is_empty()
    || signature.arg_types.len() != arguments.len()
    || calcit::trailing_option_arg_count(&signature.arg_types, signature.arg_types.len()) > 0
  {
    return false;
  }
  let mut bindings = HashMap::new();
  arguments.iter().zip(&signature.arg_types).all(|(argument, expected)| {
    infer_static_type_from_expr(argument).is_some_and(|actual| actual.prove_with_bindings(expected, &mut bindings).is_proven())
  })
}

/// Resolve a declarative core nominal definition through the same value path
/// used by method preprocessing, preserving attached implementations.
pub fn resolve_core_nominal_instance_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if ns != calcit::CORE_NS || !program::lookup_def_code(ns, def).is_some_and(|code| code_resolves_to_nominal_type_def(&code)) {
    return None;
  }
  match resolve_program_value_for_preprocess(ns, def, None)? {
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::Struct(struct_def, Arc::new(vec![])))),
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::Enum(enum_def, Arc::new(vec![])))),
    _ => None,
  }
}

/// Recover the implementation type already present in a compiled definition.
///
/// This deliberately reuses the normal preprocessor output and bottom-up
/// inference. It does not use the source schema as a fallback, so callers can
/// compare the implementation evidence with an incomplete declaration without
/// accidentally treating that declaration as inferred proof.
pub fn infer_compiled_definition_implementation_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let compiled = program::lookup_compiled_def(ns, def)?;
  let Calcit::List(items) = &compiled.preprocessed_code else {
    return infer_type_from_expr(&compiled.preprocessed_code, &ScopeTypes::new());
  };

  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => None,
    Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) => {
      let Calcit::List(params) = items.get(2)? else {
        return None;
      };
      let mut arg_types = Vec::new();
      let mut rest_type = None;
      let mut spread = false;
      for param in params.iter() {
        match param {
          Calcit::Syntax(CalcitSyntax::ArgSpread, _) => spread = true,
          Calcit::Local(local) if spread => {
            rest_type = Some(local.type_info.clone());
            spread = false;
          }
          Calcit::Local(local) => arg_types.push(local.type_info.clone()),
          _ => return None,
        }
      }
      if spread {
        return None;
      }
      let mut returned = None;
      for form in items.iter().skip(3) {
        if !crate::builtins::syntax::is_function_metadata_hint(form) {
          returned = Some(form);
        }
      }
      // Reconstruct lexical parameter evidence from the compiled definition,
      // including open inputs. Missing scope is not an explicit Dynamic input.
      let mut parameter_scope = ScopeTypes::new();
      bind_pattern_scope(items.get(2)?, &mut parameter_scope);
      let return_type = returned.and_then(|body| resolve_type_value(body, &parameter_scope))?;
      let mut signature = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types,
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type,
        features: Arc::new(HashSet::new()),
      };
      if definition_marks_async(ns, def) {
        signature = signature.with_async_invocation();
      }
      Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))))
    }
    Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => items
      .get(2)
      .and_then(|initializer| resolve_type_value(initializer, &ScopeTypes::new()))
      .map(|inner| Arc::new(CalcitTypeAnnotation::Ref(inner, calcit::FnOpenReasonNote(None)))),
    // `def` expands to its value, so any other list is the value expression
    // itself, e.g. a map literal, not a form whose last item is the value.
    _ => resolve_type_value(&compiled.preprocessed_code, &ScopeTypes::new()),
  }
}
