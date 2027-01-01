use std::sync::Arc;

use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitFnTypeAnnotation, CalcitImport, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, ImportInfo,
    SchemaKind,
  },
  program,
};

use super::super::{
  ScopeTypes,
  checked_call_contract::{resolve_checked_call_contract, select_fn_case},
  find_trait_field_type, lookup_source_backed_trait_def, resolve_namespace_type_refs_for_body, resolve_program_trait_refs_for_body,
  tag_annotation, trait_is_external_object,
};
use super::*;

// ---------------------------------------------------------------------------
// Main synthesis: infer_type_from_expr
// ---------------------------------------------------------------------------

/// Infer type from an expression (for &let bindings)
/// Supports:
/// - Literals (number, string, bool, nil)
/// - Proc calls with known return types
/// - Function calls with return-type annotations
/// - Nested &let expressions (returns type of final expression)
/// - Local variables (reads from type_info field)
pub(crate) fn infer_type_from_expr(expr: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let annotation = infer_expression_type(expr, scope_types)?;
  let arguments = match annotation.as_ref() {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args)
      if args.iter().any(|arg| matches!(arg.as_ref(), CalcitTypeAnnotation::Dynamic)) =>
    {
      args
    }
    _ => return Some(annotation),
  };
  let Some(definition) = annotation.resolve_to_enum() else {
    return Some(annotation);
  };
  let Some(used) = enum_constructor_type_participation(expr, &definition, scope_types) else {
    return Some(annotation);
  };
  if definition.generics().len() != arguments.len() {
    return Some(annotation);
  }
  let completed = arguments
    .iter()
    .zip(definition.generics())
    .map(|(actual, name)| {
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) && !used.contains(name) {
        crate::calcit::type_annotation::NEVER_TYPE.clone()
      } else {
        actual.clone()
      }
    })
    .collect();
  Some(Arc::new(match annotation.as_ref() {
    CalcitTypeAnnotation::Enum(definition, _) => CalcitTypeAnnotation::Enum(definition.clone(), Arc::new(completed)),
    CalcitTypeAnnotation::TypeRef(name, _) => CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(completed)),
    _ => unreachable!(),
  }))
}

pub(super) fn infer_local_or_registered_call_return_type(
  head: &Calcit,
  xs: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let type_ann = infer_expression_type(head, scope_types)?;
  if let Some(fn_type) = type_ann.resolve_to_nonoptional_fn() {
    let returned = resolve_generic_return_type_parts(
      &fn_type.generics,
      &fn_type.arg_types,
      fn_type.rest_type.as_ref(),
      &fn_type.return_type,
      xs.iter().skip(1),
      scope_types,
    )
    .or_else(|| (fn_type.generics.is_empty() || !fn_type.return_type.contains_type_var()).then(|| fn_type.return_type.clone()))?;
    Some(invocation_return_type(&fn_type, returned, false))
  } else {
    if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Tag(_))) && type_ann.resolve_to_struct().is_some() {
      return None;
    }
    match type_ann.as_ref() {
      CalcitTypeAnnotation::DynFn => Some(calcit::DYNAMIC_TYPE.clone()),
      _ => Some(type_ann.clone()),
    }
  }
}

pub(super) fn infer_expression_type(expr: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  match expr {
    // Literal types
    Calcit::Number(_) => Some(tag_annotation("number")),
    Calcit::Str(_) => Some(tag_annotation("string")),
    Calcit::Bool(_) => Some(tag_annotation("bool")),
    Calcit::Nil => Some(tag_annotation("nil")),
    Calcit::Unit => Some(tag_annotation("unit")),
    Calcit::Tag(_) => Some(tag_annotation("tag")),
    Calcit::Map(values) => Some(Arc::new(CalcitTypeAnnotation::Map(
      infer_homogeneous_type(values.iter().map(|(key, _)| key), scope_types),
      infer_homogeneous_type(values.iter().map(|(_, value)| value), scope_types),
    ))),
    Calcit::Set(values) => Some(Arc::new(CalcitTypeAnnotation::Set(infer_homogeneous_type(
      values.iter(),
      scope_types,
    )))),
    Calcit::Enum(enum_value) => match &enum_value.sum_type {
      Some(enum_def) => Some(Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone()))),
      None => Some(calcit::DYNAMIC_TYPE.clone()),
    },
    Calcit::Struct(struct_value) => Some(infer_struct_value_annotation(struct_value, scope_types)),
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def.to_owned()))),
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def.to_owned()))),
    Calcit::UnionDef(_) => Some(Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::UnionDef))),
    Calcit::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::TraitDef(trait_def.to_owned()))),
    Calcit::Impl(impl_def) => Some(Arc::new(CalcitTypeAnnotation::ImplDef(impl_def.to_owned()))),
    Calcit::Ref(..) => Some(Arc::new(CalcitTypeAnnotation::Ref(
      calcit::DYNAMIC_TYPE.clone(),
      calcit::FnOpenReasonNote(None),
    ))),
    Calcit::Buffer(_) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    Calcit::BufList(_) => Some(Arc::new(CalcitTypeAnnotation::BufList(calcit::DYNAMIC_TYPE.clone()))),
    Calcit::CirruQuote(_) => Some(Arc::new(CalcitTypeAnnotation::CirruQuote)),
    Calcit::Method(_, calcit::MethodKind::Invoke(_)) => Some(Arc::new(CalcitTypeAnnotation::Method)),
    Calcit::Fn { info, .. } => Some(resolve_namespace_type_refs_for_body(
      Arc::new(CalcitTypeAnnotation::from_calcit_fn(info)),
      &info.def_ns,
    )),
    Calcit::Proc(proc) => proc
      .get_type_signature()
      .map(|signature| {
        Arc::new(CalcitTypeAnnotation::from_proc_parts(
          signature.arg_types.clone(),
          signature.return_type.clone(),
          proc.arity(),
        ))
      })
      .or_else(|| Some(tag_annotation("fn"))),
    Calcit::Registered(name) => {
      let descriptor = builtins::registered_proc_descriptor(name)?;
      let signature = descriptor.type_signature?;
      Some(Arc::new(CalcitTypeAnnotation::from_proc_parts(
        signature.arg_types,
        signature.return_type,
        Some(calcit::ProcArity {
          min: descriptor.arity_min,
          max: descriptor.arity_max,
        }),
      )))
    }

    Calcit::Import(CalcitImport { info, .. }) if matches!(info.as_ref(), ImportInfo::JsDefault { .. }) => Some(js_host_value_type()),
    Calcit::Import(CalcitImport { ns, def, .. }) => infer_definition_value_type(ns, def),
    Calcit::Symbol { sym, .. } if sym.starts_with("js/") => Some(js_nullish_host_value_type()),
    Calcit::Symbol { sym, info, .. } => scope_types
      .get(sym)
      .cloned()
      .or_else(|| infer_definition_value_type(&info.at_ns, sym)),
    Calcit::RawCode(..) => Some(js_nullish_host_value_type()),

    // Local variable: read type_info
    Calcit::Local(local) => Some(local.type_info.clone()),

    // List/vector literal or expressions
    Calcit::List(xs) if xs.is_empty() => Some(tag_annotation("list")),

    // Function call or Proc call or special forms
    Calcit::List(xs) => {
      let head = xs.first()?;
      if xs.len() == 2
        && !matches!(head, Calcit::Syntax(..))
        && let Some(Calcit::Tag(field_tag)) = xs.get(1)
        && let Some(field_type) = infer_struct_field_type(head, field_tag.ref_str(), scope_types)
      {
        return Some(field_type);
      }
      match head {
        Calcit::Syntax(CalcitSyntax::CallSpread, _) => {
          let callable = xs.get(1)?;
          let arguments = xs.drop_left().drop_left();
          if let Ok(expanded) = expand_literal_call_arguments(&arguments) {
            return infer_type_from_expr(&Calcit::from(expanded.push_left(callable.clone())), scope_types);
          }
          if matches!(
            callable,
            Calcit::Method(_, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_))
              | Calcit::Proc(CalcitProc::NativeTraitCall)
          ) {
            return infer_type_from_expr(&Calcit::from(arguments.push_left(callable.clone())), scope_types);
          }
          // Shared variadic JS intrinsics (`js-array`, `&js-object`) have the same opaque
          // `JsObject` result for fixed and spread calls. Reuse the rest-call proof for
          // the List operand; its length and members do not establish any stronger host
          // contract, and shadowed local bindings still hit `_` (`Calcit::Local`).
          let annotation = match callable {
            Calcit::Symbol { sym, .. } => {
              special_js_intrinsic_signature(sym.as_ref()).or_else(|| resolve_type_value(callable, scope_types))?
            }
            _ => resolve_type_value(callable, scope_types)?,
          };
          let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref() else {
            return None;
          };
          let (projected, contract) = super::super::typed_rest_spread_contract(signature, &arguments)?;
          let actual_types = projected
            .iter()
            .map(|argument| resolve_type_value(argument, scope_types))
            .collect::<Option<Vec<_>>>()?;
          let mut expected_types = contract.arg_types.clone();
          expected_types.push(contract.return_type.clone());
          let mut call_proof = scope_types
            .call_type_proof(&contract.generics, &expected_types, &actual_types)
            .with_where_bounds(&contract.where_bounds);
          prepare_generic_call_inputs(
            &mut call_proof,
            &contract.generics,
            &contract.arg_types,
            contract.rest_type.as_ref(),
            projected
              .iter()
              .zip(&actual_types)
              .zip(&contract.arg_types)
              .map(|((argument, actual), expected)| (argument, actual.as_ref(), expected.as_ref())),
          );
          for (argument, expected) in projected.iter().zip(&contract.arg_types) {
            if !call_proof
              .prove(resolve_type_value(argument, scope_types)?.as_ref(), expected)
              .is_proven()
            {
              return None;
            }
          }
          let logical_return = call_proof.result(&contract.return_type)?;
          Some(invocation_return_type(&contract, logical_return, false))
        }
        // Hints refine the surrounding function or a local binding, but the
        // hint expression itself returns Unit; it never wraps a function value.
        Calcit::Syntax(CalcitSyntax::HintFn, _) => Some(tag_annotation("unit")),

        // A quoted symbol literal such as `'b` evaluates to that Symbol value
        // on every backend, so it is literal evidence for `Symbol`.
        Calcit::Syntax(CalcitSyntax::Quote, _) if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Symbol { .. })) => {
          Some(Arc::new(CalcitTypeAnnotation::Symbol))
        }
        Calcit::Syntax(CalcitSyntax::Gensym, _) => Some(Arc::new(CalcitTypeAnnotation::Symbol)),
        Calcit::Syntax(CalcitSyntax::Quasiquote, _) => xs.get(1).and_then(|template| infer_quasiquote_type(template, scope_types)),

        // &let expression: infer from final expression (last element)
        Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
          // &let has format: (&let (binding) body...)
          // The last element is the return value
          if xs.len() > 1 {
            resolve_type_value(&xs[xs.len() - 1], &core_let_scope(xs, scope_types))
          } else {
            None
          }
        }
        Calcit::Syntax(CalcitSyntax::If, _) => infer_if_return_type(xs, scope_types),
        Calcit::Syntax(CalcitSyntax::Try, _) => infer_try_return_type(xs, scope_types),
        Calcit::Syntax(CalcitSyntax::Match, _) => infer_match_return_type(xs, scope_types),

        // A preprocessed function remains a syntax list until runtime construction. Preserve an
        // explicit body `hint-fn` as its static value type; without a schema we only know that the
        // value is callable and deliberately keep its argument/return details dynamic.
        Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _) => {
          Some(infer_preprocessed_function_type(xs))
        }

        // A `defref` expression evaluates to the reference that it defines.
        // Preserve the initializer type so imported atoms and receiver-first
        // `.deref` calls do not lose `Ref<T>` at the definition boundary.
        Calcit::Syntax(CalcitSyntax::Defref, _) => xs
          .get(2)
          .and_then(|initial_value| infer_type_from_expr(initial_value, scope_types))
          .map(|initial_type| Arc::new(CalcitTypeAnnotation::Ref(initial_type, calcit::FnOpenReasonNote(None)))),

        // reset! evaluates the target first and returns the assigned value,
        // not Unit or the target's declared payload. Resolve the input through
        // the normal evidence path so an unsafe cast cannot prove itself.
        Calcit::Syntax(CalcitSyntax::Reset, _) if xs.len() == 3 => {
          if expression_definitely_diverges(&xs[1]) || expression_definitely_diverges(&xs[2]) {
            return Some(crate::calcit::type_annotation::NEVER_TYPE.clone());
          }
          if let Some(target_type) = resolve_type_value(&xs[1], scope_types)
            && matches!(target_type.as_ref(), CalcitTypeAnnotation::Never)
          {
            return Some(target_type);
          }
          resolve_type_value(&xs[2], scope_types)
        }

        // Assertion and coercion type expressions have no local generics, so names are concrete refs.
        // `assert-type` is erased for local bindings during preprocessing, but when it wraps an
        // arbitrary expression (notably on the right-hand side of `let`) the expression must keep
        // its declared type for the new local binding and later field/method checks.
        // A trusted coercion changes the ordinary static contract, but it is
        // not independent evidence in a proof audit. Retain the input evidence
        // so locals and producer returns cannot lend the cast its own proof.
        // Inside a lexical `:js-ffi` adapter a coercion to a host handle type is
        // the documented boundary for shapes `js-cast` cannot check; the strict
        // workflow reports it as a retained FFI boundary. Calcit data such as a
        // String stays checkable and still needs its own decoder. Inside a
        // lexical `:erased-cache` adapter the coercion is the declared restore
        // point of a cache that erased the value's type, so its target is the
        // contract; the quality gate still counts every such coercion.
        Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _)
          if super::super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get)
            && !(super::super::js_ffi::current_function_has_js_ffi_feature() && unsafe_coerce_targets_host_handle(xs.get(2)))
            && !super::super::js_ffi::current_function_has_erased_cache_feature() =>
        {
          super::super::mark_audit_inference_diverged();
          xs.get(1).and_then(|input| resolve_type_value(input, scope_types))
        }
        Calcit::Syntax(CalcitSyntax::AssertType | CalcitSyntax::UnsafeCoerce | CalcitSyntax::JsCast, _) => {
          xs.get(2).map(|form| parse_scoped_type_annotation_form(form, scope_types))
        }

        Calcit::Syntax(CalcitSyntax::TryJsCast, _) => xs
          .get(2)
          .map(|form| CalcitTypeAnnotation::core_option_type(parse_scoped_type_annotation_form(form, scope_types))),

        Calcit::Syntax(CalcitSyntax::TryJs, _) => {
          let ok_ty = xs
            .get(1)
            .and_then(|body| infer_type_from_expr(body, scope_types))
            .unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
          Some(CalcitTypeAnnotation::core_result_type(
            ok_ty,
            Arc::new(CalcitTypeAnnotation::String),
          ))
        }

        Calcit::Syntax(CalcitSyntax::ToJsDict, _) => Some(Arc::new(CalcitTypeAnnotation::JsObject)),

        Calcit::Syntax(CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::DecodeMapAs, _) => xs.get(2).map(|form| {
          let desugared = desugar_type_form(form);
          CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(form), &[])
        }),

        Calcit::Syntax(CalcitSyntax::TryParseCirruEdnAs | CalcitSyntax::TryParseJsonAs | CalcitSyntax::TryDecodeMapAs, _) => {
          xs.get(2).map(|form| {
            let desugared = desugar_type_form(form);
            let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(form), &[]);
            CalcitTypeAnnotation::core_result_type(target, Arc::new(CalcitTypeAnnotation::String))
          })
        }

        Calcit::Syntax(CalcitSyntax::FormatCirruEdnAs | CalcitSyntax::FormatJsonAs, _) => Some(Arc::new(CalcitTypeAnnotation::String)),

        Calcit::Syntax(CalcitSyntax::EncodeMapAs, _) => xs
          .get(3)
          .and_then(calcit::data_shape::DataShapeGraph::from_calcit_handle)
          .map(|graph| erase_internal_encoded_data_family(&crate::typed_ir::data_shape::infer_encoded_map_return_type(&graph))),

        Calcit::Syntax(CalcitSyntax::AnyBox, _) => Some(Arc::new(CalcitTypeAnnotation::Any)),

        Calcit::Syntax(CalcitSyntax::AnyDowncast, _) => xs.get(2).map(|form| {
          let lowered = xs.get(3).and_then(calcit::CompiledAnyTypeId::from_calcit_handle).is_some();
          let target = if lowered {
            super::super::resolve_type_form_in_scope(form, form, &[], scope_types)
          } else {
            let desugared = desugar_type_form(form);
            let parsed_form = desugared.as_ref().unwrap_or(form);
            super::super::resolve_type_form_in_scope(parsed_form, parsed_form, &[], scope_types)
          };
          CalcitTypeAnnotation::core_option_type(CalcitTypeAnnotation::normalize_any_downcast_target(&target))
        }),

        Calcit::Syntax(CalcitSyntax::DynBox, _) => xs.get(2).and_then(|trait_form| match trait_form {
          Calcit::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()))),
          Calcit::Import(import) => lookup_source_backed_trait_def(&import.ns, &import.def)
            .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def)))
            .or_else(
              || match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
                Some(Calcit::Trait(trait_def)) => Some(trait_def),
                _ => None,
              },
            )
            .map(|trait_def| Arc::new(CalcitTypeAnnotation::DynTrait(trait_def))),
          Calcit::Local(local) => scope_types.type_reference(&local.sym).and_then(|ann| match ann.as_ref() {
            CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => {
              Some(Arc::new(CalcitTypeAnnotation::DynTrait(traits[0].clone())))
            }
            _ => None,
          }),
          Calcit::Symbol { sym, info, .. } => scope_types
            .type_reference(sym)
            .and_then(|ann| match ann.as_ref() {
              CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => {
                Some(Arc::new(CalcitTypeAnnotation::DynTrait(traits[0].clone())))
              }
              _ => None,
            })
            .or_else(|| {
              let (ns, def) = super::super::resolve_trait_reference_target(trait_form, &info.at_ns)?;
              lookup_source_backed_trait_def(&ns, &def)
                .map(|trait_def| Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(trait_def.with_definition_ref(&ns, &def)))))
            }),
          _ => None,
        }),

        // Local variable as head (function call)
        // If it aliases a core indexed accessor or has a function type, return its return type
        Calcit::Local(local) => {
          if let Some(Calcit::Fn { info, .. }) = super::super::explicit_open::static_callee(local, scope_types)
            && info.def_ns.as_ref() == calcit::CORE_NS
            && matches!(
              info.name.as_ref(),
              "get"
                | "nth"
                | "first"
                | "last"
                | "filter"
                | "map"
                | "includes?"
                | "any?"
                | "every?"
                | "each"
                | "assoc"
                | "update"
                | "dissoc"
            )
            && let Some(inferred) = infer_return_type_from_compiled_callable(&info.def_ns, &info.name, xs, scope_types)
          {
            return Some(inferred);
          }
          infer_local_or_registered_call_return_type(head, xs, scope_types)
        }
        Calcit::Registered(_) => infer_local_or_registered_call_return_type(head, xs, scope_types),

        // Proc call: check if proc has return_type
        Calcit::Proc(proc) => infer_proc_call_return_type(proc, xs, scope_types),

        // Import: could be a function, try to get its return type
        Calcit::Import(CalcitImport { ns, def, .. }) => {
          if matches!(ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS) && def.as_ref() == "js-await" {
            return xs
              .get(1)
              .and_then(|value| resolve_type_value(value, scope_types))
              .map(awaited_async_value);
          }
          if &**ns == calcit::CORE_NS
            && (&**def == "record-get" || &**def == "&struct:get")
            && let Some(field_type) = infer_struct_get_type(xs, scope_types)
          {
            return Some(field_type);
          }
          if &**ns == calcit::CORE_NS
            && let Some(refined) = super::procs::infer_core_numeric_arithmetic_return_type(def.as_ref(), xs, scope_types)
          {
            return Some(refined);
          }
          infer_return_type_from_compiled_callable(ns, def, xs, scope_types)
        }

        // Symbol: might be a function reference before preprocessing
        // Try to resolve it and get the return type
        Calcit::Symbol { sym, info, .. } => {
          if sym.as_ref() == "js-await" {
            return xs
              .get(1)
              .and_then(|value| resolve_type_value(value, scope_types))
              .map(awaited_async_value);
          }
          if let Some(inferred) = infer_js_ffi_call_return_type(sym, xs, scope_types) {
            return Some(inferred);
          }

          if let Some(inferred) = infer_return_type_from_compiled_callable(&info.at_ns, sym, xs, scope_types) {
            return Some(inferred);
          }

          if let Some(code) = program::lookup_def_code(&info.at_ns, sym)
            && let Calcit::List(xs) = code
            && let Some(Calcit::Symbol { sym, .. }) = xs.first()
            && sym.as_ref() == "defn"
            && let Some(ret_type) = xs.get(3)
            && matches!(ret_type, Calcit::Tag(_))
          {
            return Some(CalcitTypeAnnotation::parse_type_annotation_form(ret_type));
          }
          None
        }

        Calcit::RawCode(calcit::RawCodeType::Js, code) if code.as_ref() == "typeof" => Some(tag_annotation("string")),
        Calcit::RawCode(..) => Some(js_nullish_host_value_type()),

        // Direct Fn call: return the function's return type
        Calcit::Fn { info, .. } => {
          if info.def_ns.as_ref() == calcit::CORE_NS
            && info.name.as_ref() == "&list:map"
            && let Some(receiver) = xs.get(1)
            && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
            && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
            && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
            && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
            && let Some(mapped) = infer_return_type_from_compiled_callable(&info.def_ns, "map", xs, scope_types)
            && matches!(mapped.as_ref(), CalcitTypeAnnotation::Tuple(_))
          {
            return Some(mapped);
          }
          if info.def_ns.as_ref() == calcit::CORE_NS
            && let Some(refined) = super::procs::infer_core_numeric_arithmetic_return_type(info.name.as_ref(), xs, scope_types)
          {
            return Some(refined);
          }
          if info.def_ns.as_ref() == calcit::CORE_NS
            && let Some(contract) = resolve_checked_call_contract(&info.def_ns, &info.name, &xs.drop_left(), scope_types)
            && contract_return_captures_only_inputs(&contract.return_type, xs.iter().skip(1), scope_types)
          {
            return Some(contract.return_type);
          }
          if info.def_ns.as_ref() == calcit::CORE_NS
            && let Some(inferred) = infer_core_nominal_absence_return_type(info.name.as_ref(), xs, scope_types)
          {
            return Some(inferred);
          }
          if !info.def_ns.is_empty()
            && !info.name.is_empty()
            && let schema = resolve_namespace_type_refs_for_body(lookup_definition_value_schema(&info.def_ns, &info.name), &info.def_ns)
            && let CalcitTypeAnnotation::Fn(fn_annot) = schema.as_ref()
            && !fn_annot.cases.is_empty()
            && let call_args = xs.drop_left()
            && let Some(case) = select_fn_case(fn_annot, &info.def_ns, &call_args, scope_types)
              .filter(|case| case_args_proven_for_return(case, &info.def_ns, &call_args, scope_types))
            && let Some(resolved) = resolve_generic_return_type_parts(
              case.generics.as_ref(),
              &case.arg_types,
              case.rest_type.as_ref(),
              &case.return_type,
              xs.iter().skip(1),
              scope_types,
            )
            .or_else(|| (!case.return_type.contains_type_var()).then(|| case.return_type.clone()))
          {
            return Some(invocation_return_type(
              fn_annot,
              resolved,
              definition_marks_async(&info.def_ns, &info.name),
            ));
          }
          if info.return_type.contains_type_var()
            && let Some(resolved) = resolve_generic_return_type(info, xs.iter().skip(1), scope_types)
          {
            return Some(if definition_marks_async(&info.def_ns, &info.name) {
              pending_async_value(resolved)
            } else {
              resolved
            });
          }
          Some(if definition_marks_async(&info.def_ns, &info.name) {
            pending_async_value(info.return_type.clone())
          } else {
            info.return_type.clone()
          })
        }

        // Typed method invocation: resolve the selected trait signature and
        // substitute receiver/argument types into its generic return type.
        Calcit::Method(_, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) => {
          let arguments = xs.drop_left();
          let signature = method_call_signature(head, &arguments, scope_types)?;
          Some(infer_typed_method_result(&signature, arguments.iter(), scope_types))
        }

        // Method access: infer struct field type when available
        Calcit::Method(
          field_name,
          calcit::MethodKind::Access
          | calcit::MethodKind::TagAccess
          | calcit::MethodKind::ExternalAccess(_)
          | calcit::MethodKind::ExternalGet(_),
        ) => {
          if let Some(receiver) = xs.get(1)
            && let Some(field_type) = infer_struct_field_type(receiver, field_name.as_ref(), scope_types)
          {
            return Some(field_type);
          }
          if let Some(receiver) = xs.get(1)
            && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
            && let Some(traits) = super::super::trait_list_for_receiver(receiver_type.as_ref(), scope_types)
            && let Some((trait_def, field_type)) = find_trait_field_type(&traits, field_name.as_ref())
            && trait_is_external_object(trait_def)
          {
            let qualified_field_type = match trait_def.definition_ref.as_deref().and_then(|r| r.rsplit_once('/')) {
              Some((ns, _)) => crate::typed_ir::qualify_schema_type_refs_in_ns(field_type, ns),
              None => field_type.clone(),
            };
            return Some(if matches!(head, Calcit::Method(_, calcit::MethodKind::ExternalGet(_))) {
              Arc::new(CalcitTypeAnnotation::Nullable(qualified_field_type))
            } else {
              qualified_field_type
            });
          }
          match head {
            Calcit::Method(_, calcit::MethodKind::Access) => Some(js_nullish_host_value_type()),
            _ => None,
          }
        }
        Calcit::Method(_, calcit::MethodKind::ExternalSet(_)) => xs.get(2).and_then(|value| resolve_type_value(value, scope_types)),

        // Native JavaScript access/calls remain explicit JsNullish boundary values,
        // not inferred nil joins or nominal Option values. The opaque JsObject payload
        // prevents an unchecked host value from matching strong Calcit types.
        Calcit::Method(field_name, calcit::MethodKind::AccessOptional) => {
          if let Some(receiver) = xs.get(1)
            && let Some(field_type) = infer_struct_field_type(receiver, field_name.as_ref(), scope_types)
          {
            return Some(CalcitTypeAnnotation::lift_with_nil(&field_type));
          }
          Some(js_nullish_host_value_type())
        }
        Calcit::Method(_, calcit::MethodKind::InvokeNative | calcit::MethodKind::InvokeNativeOptional) => {
          Some(js_nullish_host_value_type())
        }

        // Nested List call: the head is a function call expression
        // First infer what type the head returns, then if it's a function, get its return type
        Calcit::List(_) => {
          if let Some(head_type) = infer_type_from_expr(head, scope_types) {
            if let Some(fn_type) = head_type.resolve_to_nonoptional_fn() {
              let returned = resolve_generic_return_type_parts(
                &fn_type.generics,
                &fn_type.arg_types,
                fn_type.rest_type.as_ref(),
                &fn_type.return_type,
                xs.iter().skip(1),
                scope_types,
              )
              .or_else(|| {
                (fn_type.generics.is_empty() || !fn_type.return_type.contains_type_var()).then(|| fn_type.return_type.clone())
              })?;
              Some(invocation_return_type(&fn_type, returned, false))
            } else {
              if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Tag(_))) && head_type.resolve_to_struct().is_some() {
                return None;
              }
              match head_type.as_ref() {
                CalcitTypeAnnotation::DynFn => Some(calcit::DYNAMIC_TYPE.clone()),
                // If head returns a non-function type, the call will fail at runtime
                // Return the non-callable type so caller can detect this issue
                _ => Some(head_type),
              }
            }
          } else {
            None
          }
        }

        Calcit::Tag(field_tag) if xs.len() == 2 => xs
          .get(1)
          .and_then(|target| infer_struct_field_type(target, field_tag.ref_str(), scope_types)),

        _ => None,
      }
    }

    _ => None,
  }
}

fn desugar_type_form(form: &Calcit) -> Option<Calcit> {
  crate::calcit::type_expr::desugar_quoted_form(form)
    .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
    .and_then(Result::ok)
}

fn parse_scoped_type_annotation_form(form: &Calcit, scope_types: &ScopeTypes) -> Arc<CalcitTypeAnnotation> {
  let mut lexical_generics =
    crate::calcit::type_annotation::free_type_variable_names(&scope_types.values().cloned().collect::<Vec<_>>());
  for name in scope_types.generic_names() {
    let source = crate::calcit::type_annotation::source_type_variable(&name);
    if !lexical_generics
      .iter()
      .any(|existing| crate::calcit::type_annotation::source_type_variable(existing) == source)
    {
      lexical_generics.push(name);
    }
  }
  let desugared = if matches!(form, Calcit::Trait(_)) {
    None
  } else {
    desugar_type_form(form)
  };
  let parsed_form = desugared.as_ref().unwrap_or(form);
  resolve_program_trait_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
    parsed_form,
    &lexical_generics,
  ))
}

pub(super) fn infer_preprocessed_function_type(xs: &CalcitList) -> Arc<CalcitTypeAnnotation> {
  let is_async = xs.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async);
  let (parameter_types, inferred_rest_type) = infer_preprocessed_function_parameters(xs.get(2));
  let lexical_generics = crate::calcit::type_annotation::lexical_type_variables_in_forms(xs.iter().skip(2));
  let hinted = xs
    .iter()
    .skip(3)
    .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &lexical_generics));
  let Some(hinted) = hinted else {
    // Preserve independently inferred output when every lexical input already
    // carries evidence, including call-site parameter contexts. Open inputs
    // remain open; an expected return declaration is never output evidence.
    let Some(inferred) = infer_unhinted_callback_signature(xs, &ScopeTypes::new()) else {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    };
    let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    };
    // An unused open input imposes no capability requirement on the caller.
    // Do not discard a known result merely because such a parameter is open.
    // Used open inputs still need contextual or declared evidence.
    let reads_open_parameter = xs.get(2).is_some_and(|params| {
      let Calcit::List(params) = params else { return true };
      params.iter().any(|parameter| {
        let Calcit::Local(parameter) = parameter else { return true };
        super::super::contains_dynamic_type(&parameter.type_info)
          && xs.iter().skip(3).any(|body| expression_reads_parameter(body, &parameter.sym))
      })
    });
    if signature.rest_type.is_some() || reads_open_parameter {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    }
    return mark_async_callable(inferred, is_async);
  };
  let CalcitTypeAnnotation::Fn(fn_annotation) = hinted.as_ref() else {
    if is_async && let Some(inferred) = infer_unhinted_callback_signature(xs, &ScopeTypes::new()) {
      return mark_async_callable(inferred, true);
    }
    return mark_async_callable(hinted, is_async);
  };

  // Contextual metadata cannot invent lexical parameters. In particular, a
  // zero-argument callback does not become unary because its callee expects
  // a String input. Keep the actual fixed call shape alongside its evidence.
  let mut arg_types = fn_annotation
    .arg_types
    .iter()
    .take(parameter_types.len())
    .cloned()
    .collect::<Vec<_>>();
  for parameter_type in parameter_types.iter().skip(arg_types.len()) {
    arg_types.push(parameter_type.clone());
  }

  let fn_kind = match xs.first() {
    Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => SchemaKind::Macro,
    _ => fn_annotation.fn_kind,
  };
  // Legacy `?` is a property of the lexical parameter list, not of a
  // nil-joined value type. Preserve it when a local function gains a signature.
  let runtime_arity = fn_annotation.runtime_arity.or_else(|| {
    let Calcit::List(params) = xs.get(2)? else { return None };
    let shape = super::super::analyze_def_schema_param_shape(params);
    if shape.optional == 0 || !shape.errors.is_empty() {
      return None;
    }
    let fixed_count = shape.required + shape.optional;
    let optional_count = if shape.has_rest {
      shape.optional
    } else {
      shape.optional.max(calcit::trailing_option_arg_count(&arg_types, fixed_count))
    };
    Some(calcit::ProcArity {
      min: fixed_count - optional_count,
      max: (!shape.has_rest).then_some(fixed_count),
    })
  });

  mark_async_callable(
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: fn_annotation.open_reason,
      cases: fn_annotation.cases.clone(),
      guard: None,
      runtime_arity,
      generics: fn_annotation.generics.clone(),
      where_bounds: fn_annotation.where_bounds.clone(),
      arg_types,
      return_type: fn_annotation.return_type.clone(),
      fn_kind,
      rest_type: fn_annotation.rest_type.clone().or(inferred_rest_type),
      features: fn_annotation.features.clone(),
    }))),
    is_async,
  )
}

/// Conservatively include captures and shadowed names, but not quoted data or metadata.
pub(super) fn expression_reads_parameter(expr: &Calcit, name: &str) -> bool {
  match expr {
    Calcit::Local(local) => local.sym.as_ref() == name,
    Calcit::Fn { .. } => true,
    Calcit::List(items) => {
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::HintFn, _))) {
        return false;
      }
      items.iter().any(|item| expression_reads_parameter(item, name))
    }
    _ => false,
  }
}

/// Recover a concrete signature from an already preprocessed anonymous
/// callback when its body has a statically known final expression. Callers
/// choose whether using the recovered signature is appropriate for their
/// contract; ordinary unhinted functions remain dynamic by default.
pub(crate) fn infer_unhinted_callback_signature(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let fn_kind = match xs.first()? {
    Calcit::Syntax(CalcitSyntax::Defmacro, _) => SchemaKind::Macro,
    Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _) => SchemaKind::Fn,
    _ => return None,
  };
  if xs.len() <= 3
    || xs.iter().skip(3).any(|form| {
      matches!(
        CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form).as_deref(),
        Some(CalcitTypeAnnotation::Fn(_))
      )
    })
  {
    return None;
  }
  if let Some(Calcit::List(params)) = xs.get(2)
    && params
      .iter()
      .any(|param| matches!(param, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    // Function annotations do not retain rest-parameter call shapes.
    // Recovering these callbacks as fixed arity would reject variadic lambdas.
    return None;
  }
  let (arg_types, rest_type) = infer_preprocessed_function_parameters(xs.get(2));
  let return_type = infer_type_from_expr(xs.get(xs.len() - 1)?, scope_types)
    .filter(|annotation| !matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn))?;
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind,
    rest_type,
    features: Arc::new(std::collections::HashSet::new()),
  }))))
}

pub(super) fn infer_preprocessed_function_parameters(
  params: Option<&Calcit>,
) -> (Vec<Arc<CalcitTypeAnnotation>>, Option<Arc<CalcitTypeAnnotation>>) {
  let Some(Calcit::List(params)) = params else {
    return (vec![], None);
  };

  let mut fixed = vec![];
  let mut expects_rest_binding = false;
  let mut rest_type = None;
  for param in params.iter() {
    match param {
      Calcit::Syntax(CalcitSyntax::ArgSpread, _) => expects_rest_binding = true,
      Calcit::Local(local) if expects_rest_binding => {
        rest_type = Some(match local.type_info.as_ref() {
          CalcitTypeAnnotation::Variadic(inner) => inner.clone(),
          CalcitTypeAnnotation::Dynamic => calcit::DYNAMIC_TYPE.clone(),
          other => Arc::new(other.to_owned()),
        });
        expects_rest_binding = false;
      }
      Calcit::Local(local) => fixed.push(local.type_info.clone()),
      _ => {}
    }
  }
  if expects_rest_binding && rest_type.is_none() {
    rest_type = Some(calcit::DYNAMIC_TYPE.clone());
  }
  (fixed, rest_type)
}

pub(super) fn quasiquote_item_proves_syntax(node: &Calcit, scope_types: &ScopeTypes) -> bool {
  let syntax_ty = CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax));
  let list_syntax_ty = CalcitTypeAnnotation::List(Arc::new(syntax_ty.clone()));
  match node {
    Calcit::Symbol { .. }
    | Calcit::Tag(_)
    | Calcit::Str(_)
    | Calcit::Number(_)
    | Calcit::Bool(_)
    | Calcit::Nil
    | Calcit::Unit
    | Calcit::CirruQuote(_)
    | Calcit::Syntax(_, _)
    | Calcit::Proc(_)
    | Calcit::Import(_)
    | Calcit::Local(_) => true,
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)) => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&syntax_ty)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~" => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&syntax_ty)),
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _)) => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&list_syntax_ty)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~@" => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&list_syntax_ty)),
      _ => items.iter().all(|item| quasiquote_item_proves_syntax(item, scope_types)),
    },
    _ => false,
  }
}

pub(super) fn infer_quasiquote_type(template: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let syntax_arc = || Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  match template {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)) => items.get(1).and_then(|expr| resolve_type_value(expr, scope_types)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~" => items.get(1).and_then(|expr| resolve_type_value(expr, scope_types)),
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _)) => None,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~@" => None,
      _ => {
        if items.iter().all(|item| quasiquote_item_proves_syntax(item, scope_types)) {
          Some(Arc::new(CalcitTypeAnnotation::List(syntax_arc())))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())))
        }
      }
    },
    _ if quasiquote_item_proves_syntax(template, scope_types) => Some(syntax_arc()),
    _ => None,
  }
}

pub(super) fn infer_homogeneous_type<'a>(
  values: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let syntax_type = || Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  let mut inferred: Option<Arc<CalcitTypeAnnotation>> = None;
  let mut saw_syntax = false;
  for value in values {
    let Some(next) = resolve_type_value(value, scope_types) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    if matches!(next.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return calcit::DYNAMIC_TYPE.clone();
    }
    saw_syntax |= super::super::checked_call_contract::is_syntax_member(&next);
    match &inferred {
      Some(current)
        if matches!(current.as_ref(), CalcitTypeAnnotation::Fn(_)) && matches!(next.as_ref(), CalcitTypeAnnotation::Fn(_)) =>
      {
        // Function inputs are contravariant: retain a common callable contract,
        // not an invariant equality requirement on every parameter annotation.
        if current.is_proven_for(next.as_ref()) {
          inferred = Some(next);
        } else if !next.is_proven_for(current.as_ref()) {
          return calcit::DYNAMIC_TYPE.clone();
        }
      }
      // A fresh relation binds one type variable to another, so `'A` and `'B`
      // would prove each other. Distinct generic members are heterogeneous,
      // e.g. `[] a b` in a `Tuple A B` constructor stays an open List.
      Some(current) if (current.contains_type_var() || next.contains_type_var()) && current != &next => {
        return calcit::DYNAMIC_TYPE.clone();
      }
      Some(current) if !current.as_ref().is_proven_for(next.as_ref()) || !next.as_ref().is_proven_for(current.as_ref()) => {
        let syntax = syntax_type();
        let impl_family = Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::ImplDef));
        let trait_family = Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::TraitDef));
        let struct_def_family = Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::StructDef));
        let enum_def_family = Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::EnumDef));
        let struct_family = Arc::new(CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::Struct));
        let is_struct_def_val = |t: &CalcitTypeAnnotation| {
          matches!(
            t,
            CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::StructDef)
          )
        };
        let is_enum_def_val = |t: &CalcitTypeAnnotation| {
          matches!(
            t,
            CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::EnumDef)
          )
        };
        if saw_syntax && current.as_ref().is_proven_for(&syntax) && next.as_ref().is_proven_for(&syntax) {
          inferred = Some(syntax);
        } else if current.as_ref().is_proven_for(&impl_family) && next.as_ref().is_proven_for(&impl_family) {
          inferred = Some(impl_family);
        } else if current.as_ref().is_proven_for(&trait_family) && next.as_ref().is_proven_for(&trait_family) {
          inferred = Some(trait_family);
        } else if is_struct_def_val(current.as_ref()) && is_struct_def_val(next.as_ref()) {
          inferred = Some(struct_def_family);
        } else if is_enum_def_val(current.as_ref()) && is_enum_def_val(next.as_ref()) {
          inferred = Some(enum_def_family);
        } else if current.as_ref().is_proven_for(&struct_family) && next.as_ref().is_proven_for(&struct_family) {
          inferred = Some(struct_family);
        } else {
          return calcit::DYNAMIC_TYPE.clone();
        }
      }
      Some(_) => {}
      None => inferred = Some(next),
    }
  }
  // No members supply no inhabitant, not an explicitly open value. Carry the
  // bottom member type through aliases and wrappers using ordinary relations.
  inferred.unwrap_or_else(|| crate::calcit::type_annotation::NEVER_TYPE.clone())
}

/// Replace Typed IR's internal `OpenTypeFamily::EncodedData` marker with surface
/// `Dynamic` while preserving concrete encoded container/scalar shapes (`Map`,
/// `List`, `Set`, `Tuple`, `Enum`, `Ref`, scalars) during preprocessing.
fn erase_internal_encoded_data_family(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::OpenFamily(calcit::OpenTypeFamily::EncodedData) => calcit::DYNAMIC_TYPE.clone(),
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(erase_internal_encoded_data_family(inner))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(erase_internal_encoded_data_family(inner))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(erase_internal_encoded_data_family(inner), *note)),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      erase_internal_encoded_data_family(k),
      erase_internal_encoded_data_family(v),
    )),
    CalcitTypeAnnotation::Tuple(slots) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      slots.iter().map(erase_internal_encoded_data_family).collect(),
    ))),
    CalcitTypeAnnotation::Enum(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(erase_internal_encoded_data_family).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(name, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(erase_internal_encoded_data_family).collect()),
    )),
    _ => ty.clone(),
  }
}
