use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::checked_call_contract::{instantiate_fn_case_expected_types, resolve_checked_call_contract, select_fn_case};
use super::super::{ScopeTypes, check_enum_construction, gen_check_warning_code_at, resolve_type_value, tag_annotation};
use super::*;
use crate::calcit::{
  self, Calcit, CalcitFn, CalcitList, CalcitLocal, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, LocatedWarning, NodeLocation,
};
use crate::program;
use crate::snapshot::SchemaSlotStep;

// ---------------------------------------------------------------------------
// Public check functions
// ---------------------------------------------------------------------------

fn expand_literal_spread_args<'a>(args: &'a CalcitList) -> Option<Cow<'a, CalcitList>> {
  if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    super::super::type_inference::expand_literal_call_arguments(args)
      .ok()
      .map(Cow::Owned)
  } else {
    Some(Cow::Borrowed(args))
  }
}

/// Check Proc argument types against type signature
pub(crate) fn check_proc_arg_types(
  proc: &CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if matches!(proc, CalcitProc::NativeNamedEnumNew) {
    check_enum_construction(args, scope_types, file_ns, def_name, check_warnings);
    return;
  }

  // Get type signature for this proc
  let Some(signature) = proc.get_type_signature() else {
    return;
  };

  if matches!(proc, CalcitProc::NativeTraitCall) {
    let mut call = vec![Calcit::Proc(*proc)];
    call.extend(args.iter().cloned());
    if let Some(signature) =
      super::super::type_inference::lowered_trait_method_signature(&CalcitList::from(call.as_slice()), scope_types)
    {
      // The builtin only transports a dispatch request. Its open signature
      // cannot replace the selected method's actual input contract.
      let method_args = args.skip(2).expect("resolved trait method has trait and method operands");
      let method_schema = Arc::new(CalcitTypeAnnotation::Fn(signature.clone()));
      check_method_call_arg_types_with_declared(
        &Calcit::Proc(*proc),
        &signature,
        Some((file_ns, &method_schema)),
        &method_args,
        scope_types,
        &CallTypeCheckInfo {
          file_ns,
          def_name,
          call_location,
        },
        check_warnings,
      );
      return;
    }
  }

  // A fresh empty `(&buf-list:new)` passed directly to `&buf-list:push` / `&buf-list:concat`
  // adopts its element type from the second argument rather than locking `T = Never`.
  if matches!(proc, CalcitProc::NativeBufListPush | CalcitProc::NativeBufListConcat)
    && args.len() == 2
    && matches!(
      args.first(),
      Some(Calcit::List(items)) if items.len() == 1 && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeBufListNew)))
    )
  {
    if matches!(proc, CalcitProc::NativeBufListConcat)
      && let Some(rhs_ty) = args.get(1).and_then(|rhs| resolve_type_value(rhs, scope_types))
      && !matches!(
        CalcitTypeAnnotation::expand_schema_alias(&rhs_ty).as_ref(),
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never
      )
    {
      gen_check_warning_code_at(
        format!(
          "[Error] `&buf-list:concat` expects `List<T>` as 2nd arg, got `{}`, in call at {file_ns}/{def_name}",
          rhs_ty.to_brief_string()
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        args
          .get(1)
          .and_then(|rhs| super::super::preferred_argument_diagnostic_location(rhs, file_ns, call_location))
          .or_else(|| args.get(1).and_then(Calcit::get_location)),
        check_warnings,
      );
    }
    return;
  }

  // Every tuple is `Countable`, so `.count` on a heterogeneous tuple is not a `List T` read.
  if matches!(proc, CalcitProc::NativeListCount)
    && args.len() == 1
    && let Some(receiver_type) = args.first().and_then(|receiver| resolve_type_value(receiver, scope_types))
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&receiver_type).as_ref(),
      CalcitTypeAnnotation::Tuple(_)
    )
  {
    return;
  }

  // A tuple slot read is checked by its literal index instead of as `List T`.
  // Other arities fall through to the ordinary proc check.
  if matches!(proc, CalcitProc::NativeListNth)
    && args.len() == 2
    && let (Some(receiver), Some(index)) = (args.first(), args.get(1))
    && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
    && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
    && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
  {
    // A computed index on a homogeneous tuple reads it as `List T`, as the
    // generated `get` / `last` lowering does.
    let computed_list_read = !matches!(index, Calcit::Number(_))
      && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
      && resolve_type_value(index, scope_types)
        .is_some_and(|index_type| matches!(index_type.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Dynamic));
    if let Err(reason) = super::super::type_inference::tuple_literal_index(index, slots.len())
      && !computed_list_read
    {
      gen_check_warning_code_at(
        format!(
          "[Error] tuple `{}` cannot be read at `{index}`: {reason}, in call at {file_ns}/{def_name}",
          receiver_type.to_brief_string()
        ),
        "E_TUPLE_INDEX",
        file_ns,
        super::super::preferred_argument_diagnostic_location(index, file_ns, call_location),
        check_warnings,
      );
    }
    return;
  }

  // Literal spread changes the call shape, not its argument contract. Keep
  // ordinary checking (including eval) aligned with the proof traversal.
  // Only inspect the expanded operands; leave the executable call unchanged.
  let Some(args) = expand_literal_spread_args(args) else {
    return;
  };
  let args = args.as_ref();

  // Check argument count
  let Some(arity) = proc.arity() else {
    return;
  };
  let actual_count = args.len();
  let arity_location = || {
    call_location
      .clone()
      .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(super::super::GENERATED_DEF), Arc::from(vec![])))
  };

  if *proc == CalcitProc::NativeStructWithAt && actual_count > 0 && proc.struct_update_arity_ok(actual_count) == Some(false) {
    super::super::gen_check_warning_with_location_code(
      format!("[Error] Proc `{proc}` expects a Struct followed by index/tag/value triples, got {actual_count} args"),
      "E_ARITY",
      arity_location(),
      check_warnings,
    );
    return;
  }
  if *proc == CalcitProc::NativeMapAssoc && actual_count >= arity.min && !CalcitProc::map_assoc_arity_ok(actual_count) {
    super::super::gen_check_warning_with_location_code(
      format!("[Error] Proc `{proc}` expects a Map followed by key/value pairs, got {actual_count} args"),
      "E_ARITY",
      arity_location(),
      check_warnings,
    );
    return;
  }
  if !arity.accepts(actual_count) {
    let expected_str = arity.describe_expected_with_sep("~");
    super::super::gen_check_warning_with_location_code(
      format!(
        "[Error] Proc `{}` expects {} args, got {} in call `({} {})`, at {file_ns}/{def_name}",
        proc.as_ref(),
        expected_str,
        actual_count,
        proc.as_ref(),
        args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
      ),
      "E_ARITY",
      arity_location(),
      check_warnings,
    );
  }

  let identity_positions = proc_value_identity_positions(proc, actual_count);
  let call_info = CallTypeCheckInfo {
    file_ns,
    def_name,
    call_location: call_location.clone(),
  };
  check_host_value_identity(proc.as_ref(), args, &identity_positions, scope_types, &call_info, check_warnings);
  check_hashable_collection_keys(proc.as_ref(), args, &identity_positions, scope_types, &call_info, check_warnings);

  if matches!(
    proc,
    CalcitProc::NativeStruct | CalcitProc::NativeStructGet | CalcitProc::NativeStructNth | CalcitProc::NativeLooseStruct
  ) {
    return;
  }

  if matches!(proc, CalcitProc::NativeEnumAssoc)
    && args.len() == 3
    && let (Some(enum_arg), Some(idx_arg), Some(val_arg)) = (args.first(), args.get(1), args.get(2))
    && let Some(enum_type) = resolve_type_value(enum_arg, scope_types)
    && let Some(actual_type) = resolve_type_value(val_arg, scope_types)
  {
    let val_loc = || super::super::preferred_argument_diagnostic_location(val_arg, file_ns, call_location.clone());
    let lit_idx = super::super::type_inference::non_negative_int_literal(idx_arg);
    if lit_idx == Some(0) {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_type);
      if let Some(enum_def) = expanded.resolve_to_enum()
        && !CalcitTypeAnnotation::is_anonymous_enum_def(&enum_def)
        && !actual_type.as_ref().is_compatible_with(&CalcitTypeAnnotation::Tag)
      {
        gen_check_warning_code_at(
          format!(
            "[Error] Proc `&enum:assoc` arg 3 at index 0 expects type `:tag`, but got `{}` in call at {file_ns}/{def_name}",
            diagnostic_type_string(actual_type.as_ref()),
          ),
          "E_FN_ARG_TYPE_MISMATCH",
          file_ns,
          val_loc(),
          check_warnings,
        );
      }
    } else if let Some(k) = lit_idx
      && let Some((enum_def, slots)) = super::super::type_inference::resolve_enum_slot_types(&enum_type, Some(k), false)
    {
      if slots.is_empty() {
        gen_check_warning_code_at(
          format!(
            "[Error] Proc `&enum:assoc` index {k} is out of range for enum `{}` in call at {file_ns}/{def_name}",
            enum_def.name(),
          ),
          "E_FN_ARG_TYPE_MISMATCH",
          file_ns,
          super::super::preferred_argument_diagnostic_location(idx_arg, file_ns, call_location.clone()),
          check_warnings,
        );
      } else {
        let has_dynamic_slot = slots.iter().any(|st| matches!(st.as_ref(), CalcitTypeAnnotation::Dynamic));
        let ok = if has_dynamic_slot {
          slots.iter().any(|st| actual_type.as_ref().is_compatible_with(st.as_ref()))
        } else {
          slots.iter().all(|st| actual_type.as_ref().is_compatible_with(st.as_ref()))
        };
        if !ok {
          let expected_str = slots
            .iter()
            .find(|st| !actual_type.as_ref().is_compatible_with(st.as_ref()))
            .map(|st| diagnostic_type_string(st.as_ref()))
            .unwrap_or_else(|| "Dynamic".to_owned());
          gen_check_warning_code_at(
            format!(
              "[Error] Proc `&enum:assoc` arg 3 at index {k} expects type `{expected_str}` for enum `{}`, but got `{}` in call at {file_ns}/{def_name}",
              enum_def.name(),
              diagnostic_type_string(actual_type.as_ref()),
            ),
            "E_FN_ARG_TYPE_MISMATCH",
            file_ns,
            val_loc(),
            check_warnings,
          );
        }
      }
    }
  }

  let expected_types = match proc {
    CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv | CalcitProc::NativeListFoldlShortcut => {
      specialize_collection_fold_expected_types(args, scope_types, &signature.arg_types)
        .map(|specialized| carry_callback_slot_features(&signature.arg_types, specialized))
        .or_else(|| {
          if matches!(proc, CalcitProc::Foldl)
            && let CalcitTypeAnnotation::Fn(schema_fn) = program::lookup_def_schema(calcit::CORE_NS, proc.as_ref()).as_ref()
            && !schema_fn.cases.is_empty()
            && let Some(case) = select_fn_case(schema_fn, calcit::CORE_NS, args, scope_types)
            && let Some(instantiated) = instantiate_fn_case_expected_types(&case, calcit::CORE_NS, args, scope_types)
          {
            Some(instantiated)
          } else {
            None
          }
        })
        .unwrap_or_else(|| {
          let mut fallback = signature.arg_types.clone();
          if matches!(proc, CalcitProc::NativeListFoldlShortcut)
            && let Some(slot) = fallback.get_mut(3)
            && matches!(slot.as_ref(), CalcitTypeAnnotation::DynFn)
          {
            let mut reducer = CalcitTypeAnnotation::from_function_parts(
              vec![crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone()],
              crate::calcit::DYNAMIC_TYPE.clone(),
            );
            if let CalcitTypeAnnotation::Fn(ref mut fn_sig) = reducer {
              let mut updated = fn_sig.as_ref().clone();
              updated.features = Arc::new(HashSet::from([cirru_edn::EdnTag::from(crate::calcit::PASS_EFFECTS_FEATURE)]));
              *fn_sig = Arc::new(updated);
            }
            *slot = Arc::new(reducer);
          }
          fallback
        })
    }
    CalcitProc::NativeStructWithAt => {
      let mut expected = vec![signature.arg_types[0].clone()];
      let triple = [
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Tag),
        crate::calcit::DYNAMIC_TYPE.clone(),
      ];
      for _ in 0..actual_count.saturating_sub(1) / 3 {
        expected.extend(triple.iter().cloned());
      }
      expected
    }
    CalcitProc::NativeMapAssoc => {
      let mut expected = vec![signature.arg_types[0].clone()];
      let pair = [signature.arg_types[1].clone(), signature.arg_types[2].clone()];
      for _ in 0..actual_count.saturating_sub(1) / 2 {
        expected.extend(pair.iter().cloned());
      }
      expected
    }
    CalcitProc::Sort | CalcitProc::NativeListSort => specialize_collection_sort_expected_types(args, scope_types, &signature.arg_types)
      .map(|specialized| carry_callback_slot_features(&signature.arg_types, specialized))
      .unwrap_or_else(|| signature.arg_types.clone()),
    _ => {
      if let CalcitTypeAnnotation::Fn(schema_fn) = program::lookup_def_schema(calcit::CORE_NS, proc.as_ref()).as_ref()
        && !schema_fn.cases.is_empty()
        && let Some(case) = select_fn_case(schema_fn, calcit::CORE_NS, args, scope_types)
        && let Some(instantiated) = instantiate_fn_case_expected_types(&case, calcit::CORE_NS, args, scope_types)
      {
        instantiated
      } else {
        signature.arg_types.clone()
      }
    }
  };

  // Parameter omission is represented by Proc arity metadata. A nil-joined
  // T? remains a value type here and must accept either T or nil.
  let mut bindings = proc_widened_peer_bindings(proc, args, &expected_types, scope_types);
  let emit_proc_mismatch = |arg_pos: usize, expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation, arg: &Calcit| {
    let expected_str = diagnostic_type_string(expected);
    let actual_str = diagnostic_type_string(actual);
    let mut message = append_option_migration_hint(
      format!(
        "[Error] Proc `{}` arg {arg_pos} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name}",
        proc.as_ref(),
      ),
      expected,
      actual,
    );
    let effect_mismatch = callback_effect_mismatch_for_target(expected, actual, &format!("arg {arg_pos} of `{}`", proc.as_ref()), true);
    if let Some(mismatch) = &effect_mismatch {
      append_callback_effect_mismatch_message(&mut message, mismatch);
    }
    gen_check_warning_code_at_with_types_and_hint(
      message,
      "E_FN_ARG_TYPE_MISMATCH",
      file_ns,
      super::super::preferred_argument_diagnostic_location(arg, file_ns, call_location.clone()),
      expected_str,
      actual_str,
      effect_mismatch.map(|mismatch| mismatch.hint),
      check_warnings,
    );
  };

  for (idx, (arg, expected_type)) in args.iter().zip(expected_types.iter()).enumerate() {
    if let CalcitTypeAnnotation::Variadic(inner_type) = expected_type.as_ref() {
      // Collection constructors use Variadic<T> as common-type inference evidence and
      // deliberately fall back to Dynamic for heterogeneous literals. Other operations
      // opt into using it as a homogeneous call contract.
      if !proc.checks_variadic_arg_types() {
        break;
      }
      for (rest_idx, rest_arg) in args.iter().skip(idx).enumerate() {
        let expected_rest_type = inner_type.substitute_type_vars(&bindings);
        if let Some(actual_type) = resolve_type_value(rest_arg, scope_types)
          && !actual_type.as_ref().compatible_with_bindings(inner_type.as_ref(), &mut bindings)
        {
          emit_proc_mismatch(idx + rest_idx + 1, expected_rest_type.as_ref(), actual_type.as_ref(), rest_arg);
        }
      }
      break;
    }

    let expected_type = expected_type.substitute_type_vars(&bindings);
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }

    if let Some(actual_type) = resolve_type_value(arg, scope_types)
      && !actual_type.as_ref().compatible_with_bindings(expected_type.as_ref(), &mut bindings)
    {
      emit_proc_mismatch(idx + 1, expected_type.as_ref(), actual_type.as_ref(), arg);
    }
  }

  let declared_schema = program::lookup_def_schema(calcit::CORE_NS, proc.as_ref());
  if let Some(schema_fn) = declared_schema.resolve_to_fn() {
    let selected_case = select_fn_case(schema_fn.as_ref(), calcit::CORE_NS, args, scope_types);
    let active_fn = selected_case.as_deref().unwrap_or_else(|| schema_fn.as_ref());
    if !active_fn.where_bounds.is_empty() {
      let head_proc = Calcit::Proc(*proc);
      let bound_expected = expected_types_with_rest(&active_fn.arg_types, active_fn.rest_type.as_ref());
      let ctx = CheckContext {
        head_form: &head_proc,
        is_core_nth: false,
        args,
        expected_types: bound_expected.as_ref(),
        param_names: None,
        generics: &active_fn.generics,
        where_bounds: &active_fn.where_bounds,
        scope_types,
        file_ns,
        call_location,
        warning_code: "E_FN_ARG_TYPE_MISMATCH",
        check_warnings,
      };
      check_generic_trait_bounds_with_declared(&ctx, &bindings, Some((calcit::CORE_NS, &declared_schema)));
    }
  }
}

/// Proc signatures name their type variables implicitly. As for function
/// calls, a later argument of a wider type (such as `Map Tag Scalar` after
/// `Map Tag Number` for `&merge`) sets the variable to that common bound
/// instead of the first argument fixing it (#2608). Only bounds that accept
/// every argument's evidence are used; anything else keeps first-binding order.
fn proc_widened_peer_bindings(
  proc: &CalcitProc,
  args: &CalcitList,
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let generics = crate::calcit::type_annotation::free_type_variable_names(expected_types);
  if generics.is_empty() {
    return HashMap::new();
  }
  let checks_variadic = proc.checks_variadic_arg_types();
  let mut pairs = vec![];
  for (idx, arg) in args.iter().enumerate() {
    let expected = match expected_types.get(idx).or_else(|| expected_types.last()) {
      Some(expected) => match expected.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) if checks_variadic => inner.clone(),
        CalcitTypeAnnotation::Variadic(_) => break,
        _ if idx >= expected_types.len() => break,
        _ => expected.clone(),
      },
      None => break,
    };
    let Some(actual) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    pairs.push((arg, actual, expected));
  }
  let actual_context = pairs.iter().map(|(_, actual, _)| actual.clone()).collect::<Vec<_>>();
  let mut proof = scope_types.call_type_proof(&generics, expected_types, &actual_context);
  super::super::type_inference::prepare_generic_call_inputs(
    &mut proof,
    &generics,
    expected_types,
    None,
    pairs
      .iter()
      .map(|(arg, actual, expected)| (*arg, actual.as_ref(), expected.as_ref())),
  );
  generics
    .iter()
    .filter_map(|name| proof.widened_input_binding(name).map(|bound| (name.clone(), bound)))
    .collect()
}

/// Check core arithmetic fn arguments (hardcoded :number for +, -, *, /).
pub(crate) fn check_core_fn_arg_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return;
  }

  if matches!(fn_info.name.as_ref(), "=" | "not=") {
    let positions = (0..args.len()).map(|idx| (idx, ValueIdentityRole::Equality)).collect::<Vec<_>>();
    let head_name = format!("calcit.core/{}", fn_info.name);
    check_host_value_identity(
      &head_name,
      args,
      &positions,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location: call_location.clone(),
      },
      check_warnings,
    );
  }

  let core_collection_positions = receiver_collection_value_identity_positions(fn_info.name.as_ref(), args, scope_types);
  if !core_collection_positions.is_empty() {
    let head_name = format!("calcit.core/{}", fn_info.name);
    check_hashable_collection_keys(
      &head_name,
      args,
      &core_collection_positions,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location: call_location.clone(),
      },
      check_warnings,
    );
  }

  if !fn_info.arg_types.is_empty()
    && fn_info
      .arg_types
      .iter()
      .any(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    return;
  }

  let needs_number_args = matches!(fn_info.name.as_ref(), "+" | "-" | "*" | "/");
  if !needs_number_args {
    return;
  }

  let expected_type = tag_annotation("number");

  for (idx, arg) in args.iter().enumerate() {
    if let Some(actual_type) = resolve_type_value(arg, scope_types)
      && !actual_type.as_ref().is_compatible_with(expected_type.as_ref())
    {
      let actual_str = diagnostic_type_string(actual_type.as_ref());
      let warning_location = super::super::preferred_argument_diagnostic_location(arg, file_ns, call_location.clone());
      gen_check_warning_code_at(
        append_option_migration_hint(
          format!(
            "[Error] Function `calcit.core/{}` arg {} expects type `:number`, but got `{actual_str}` in call at {file_ns}/{def_name}",
            fn_info.name,
            idx + 1
          ),
          expected_type.as_ref(),
          actual_type.as_ref(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        file_ns,
        warning_location,
        check_warnings,
      );
    }
  }
}

/// Find erased positions relative to a fixed write contract, not merely any
/// Dynamic nested somewhere in a type (which may be intentionally open).
fn reset_type_erases_contract(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match (actual, expected) {
    // Explicitly opaque function storage promises no concrete call signature.
    (_, T::Dynamic) | (T::DynFn, T::DynFn) => false,
    (T::Dynamic | T::DynFn, _) => true,
    (T::List(a), T::List(e))
    | (T::Set(a), T::Set(e))
    | (T::Ref(a, _), T::Ref(e, _))
    | (T::Nullable(a), T::Nullable(e))
    | (T::Variadic(a), T::Variadic(e)) => reset_type_erases_contract(a, e),
    (T::Map(ak, av), T::Map(ek, ev)) => reset_type_erases_contract(ak, ek) || reset_type_erases_contract(av, ev),
    (T::TypeRef(_, a), T::TypeRef(_, e)) | (T::Struct(_, a), T::Struct(_, e)) | (T::Enum(_, a), T::Enum(_, e)) => {
      a.iter().zip(e.iter()).any(|(a, e)| reset_type_erases_contract(a, e))
    }
    (T::Fn(a), T::Fn(e)) => {
      a.arg_types
        .iter()
        .zip(e.arg_types.iter())
        .any(|(a, e)| reset_type_erases_contract(a, e))
        || reset_type_erases_contract(&a.return_type, &e.return_type)
        || a
          .rest_type
          .as_ref()
          .zip(e.rest_type.as_ref())
          .is_some_and(|(a, e)| reset_type_erases_contract(a, e))
    }
    _ => false,
  }
}

/// Literal constructors provide stronger evidence than their homogeneous
/// inferred types, especially for empty collections and nested empty values.
fn reset_value_erases_contract(value: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
  use CalcitTypeAnnotation as T;
  // A guaranteed exit supplies no payload and cannot erase a write contract.
  if super::super::type_inference::expression_definitely_diverges(value) {
    return false;
  }
  if matches!(expected, T::Dynamic) {
    return false;
  }
  if let Calcit::List(items) = value {
    match (items.first(), expected) {
      (Some(Calcit::Proc(CalcitProc::List)), T::List(inner)) | (Some(Calcit::Proc(CalcitProc::Set)), T::Set(inner)) => {
        return items.iter().skip(1).any(|item| reset_value_erases_contract(item, inner, scope));
      }
      (Some(Calcit::Proc(CalcitProc::NativeMap)), T::Map(key, val)) if items.len() % 2 == 1 => {
        return items
          .iter()
          .skip(1)
          .enumerate()
          .any(|(index, item)| reset_value_erases_contract(item, if index % 2 == 0 { key } else { val }, scope));
      }
      (Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)), _) if expected.is_option_type() => {
        let is_core_option = matches!(items.get(1), Some(Calcit::Import(import))
          if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "Option");
        match items.get(2) {
          Some(Calcit::Tag(variant)) if is_core_option && variant.ref_str() == "none" && items.len() == 3 => return false,
          Some(Calcit::Tag(variant))
            if is_core_option
              && variant.ref_str() == "some"
              && items.len() == 4
              && let T::TypeRef(_, args) = expected
              && let Some(inner) = args.first() =>
          {
            return reset_value_erases_contract(&items[3], inner, scope);
          }
          _ => {}
        }
      }
      _ => {}
    }
  }
  let actual = resolve_type_value(value, scope).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  reset_type_erases_contract(actual.as_ref(), expected) || !actual.is_compatible_with(expected)
}

/// A mutable reference's payload type is fixed by its declaration/initializer,
/// not widened by an incompatible write before a later typed read.
pub(in super::super::super) fn check_reset_arg_types(
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let payload = args.first().and_then(|target| resolve_type_value(target, scope_types));
  let payload = match payload.as_deref() {
    Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
    _ => calcit::DYNAMIC_TYPE.clone(),
  };
  // A payload-free initializer (e.g. `ref (Option :none)`) fixes the slot to
  // Never. References are invariant, so later writes never widen it; point the
  // user at the initializer instead of the write.
  let fixed_by_empty_initializer = payload.contains_never();
  let expected_types = [
    Arc::new(CalcitTypeAnnotation::Ref(payload.clone(), calcit::FnOpenReasonNote(None))),
    payload,
  ];
  let ctx = CheckContext {
    head_form,
    is_core_nth: false,
    args,
    expected_types: &expected_types,
    param_names: None,
    generics: &[],
    where_bounds: &[],
    scope_types,
    file_ns,
    call_location: head_form.get_location(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  let message = |index, expected: &str, actual: &str, expr: String| {
    let hint = if index == 2 && fixed_by_empty_initializer {
      "; the reference type was fixed by an empty initializer and later writes do not widen it; give the initializer explicit type context, e.g. `ref $ assert-type (Option :none) $ :: 'Option 'Number`"
    } else {
      ""
    };
    format!("[Error] `reset!` arg {index} expects type `{expected}`, but got `{actual}`{hint}\n  Expression: ({expr})")
  };
  if let Some(value) = args.get(1) {
    let actual = resolve_type_value(value, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    let expected = expected_types[1].as_ref();
    // Unknown positions cannot establish a concrete payload contract. Literal
    // constructors can prove empty/nested values without inventing element types.
    // Explicit Dynamic positions stay open; compatibility mode is unchanged.
    if super::super::strict_types_enabled()
      && super::super::should_emit_project_source_lint(file_ns)
      && reset_value_erases_contract(value, expected, scope_types)
    {
      ctx.emit_warning(2, expected, actual.as_ref(), message);
      return;
    }
    // Unlike a fresh polymorphic function call, a write cannot specialize an
    // existing reference's type variables, nor assume an unrelated input T is
    // the reference's concrete payload type. Identical variables need no binding.
    let mut bindings = HashMap::new();
    if actual.compatible_with_bindings(expected, &mut bindings) && !bindings.is_empty() {
      ctx.emit_warning(2, expected, actual.as_ref(), message);
      return;
    }
  }
  check_arg_types_loop(ctx, message);
}

/// Check argument types when calling a local variable with a known Fn type.
pub(crate) fn check_local_fn_call_arg_types(
  head_form: &Calcit,
  local: &CalcitLocal,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let local_type = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
    match scope_types.get(&local.sym) {
      Some(t) => t.as_ref(),
      None => return,
    }
  } else {
    &*local.type_info
  };

  let Some(fn_annot) = local_type.resolve_to_fn() else {
    return;
  };

  // Calling a parameter of the current function, such as a `d!` callback,
  // tells what that parameter's own parameters receive.
  // A `let`, pattern or nested `fn` that rebinds the name is another binding.
  let _broad_slot_owner = scope_types
    .is_defn_parameter(&local.sym)
    .then(|| super::super::broad_type_evidence::defn_param_index(call_info.file_ns, call_info.def_name, &local.sym, local_type))
    .flatten()
    .and_then(|index| {
      super::super::broad_type_evidence::CallOwnerScope::enter(call_info.file_ns, call_info.def_name, vec![SchemaSlotStep::Arg(index)])
    });
  check_resolved_fn_call_arg_types(head_form, &fn_annot, &local.sym, args, scope_types, call_info, check_warnings);
}

/// Apply the ordinary call contract to either a local or a computed function.
pub(crate) fn check_resolved_fn_call_arg_types(
  head_form: &Calcit,
  fn_annot: &crate::calcit::CalcitFnTypeAnnotation,
  display_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if check_fn_call_arity(head_form, fn_annot, args, call_info, "E_FN_ARG_TYPE_MISMATCH", check_warnings) {
    return;
  }
  if fn_annot.arg_types.is_empty() && fn_annot.rest_type.is_none() {
    return;
  }

  let expected_types = expected_types_with_rest(&fn_annot.arg_types, fn_annot.rest_type.as_ref());

  let local_sym = display_name;
  let def_name = call_info.def_name.to_owned();
  let file_ns_owned = call_info.file_ns.to_owned();
  let ctx = CheckContext {
    head_form,
    is_core_nth: false,
    args,
    expected_types: expected_types.as_ref(),
    param_names: None,
    generics: &fn_annot.generics,
    where_bounds: fn_annot.where_bounds.as_ref(),
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_arg_types_loop(ctx, |arg_idx, expected_str, actual_str, expr_str| {
    format!(
      "[Error] calling `{local_sym}` arg {arg_idx} expects type `{expected_str}`, but got `{actual_str}` at {file_ns_owned}/{def_name}\n  Expression: ({local_sym} {expr_str})"
    )
  });
}

/// Check a known callable's range without evaluating or rewriting operands.
/// An unknown spread length is left to the existing spread proof/runtime path.
pub(in super::super::super) fn check_fn_call_arity(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  args: &CalcitList,
  call_info: &CallTypeCheckInfo<'_>,
  warning_code: &'static str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> bool {
  let Some(expanded) = expand_literal_spread_args(args) else {
    return false;
  };
  let actual_count = expanded.len();
  let arity = signature.call_arity();
  if arity.accepts(actual_count) {
    return false;
  }
  let expected = arity.describe_expected();
  let location = call_info.call_location.clone().or_else(|| {
    let owner = super::super::source_location_in_namespace(head, call_info.file_ns)?;
    super::super::source_argument_location(head, Some(&owner))
  });
  let definition = location.as_ref().map_or(call_info.def_name, |location| location.def.as_ref());
  gen_check_warning_code_at(
    format!(
      "[Error] Function `{head}` expects {expected} args, got {actual_count} in call at {}/{}",
      call_info.file_ns, definition
    ),
    warning_code,
    call_info.file_ns,
    location,
    check_warnings,
  );
  true
}

/// Check trait method arity and reuse ordinary callable argument proof.
pub(in super::super::super) fn check_method_call_arg_types(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  check_method_call_arg_types_with_declared(head, signature, None, args, scope_types, call_info, check_warnings);
}

/// Check method arity and argument/where bounds with optional declared fn schema.
pub(in super::super::super) fn check_method_call_arg_types_with_declared(
  head: &Calcit,
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let fixed_count = signature.arg_types.len();
  let has_rest = signature.rest_type.is_some();
  let spread = args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
  let normalized = spread.then(|| super::super::expanded_call_contract(signature, args).ok()).flatten();
  let complete_arguments = !spread || normalized.is_some();
  let (args, signature) = normalized
    .as_ref()
    .map(|(args, signature)| (args, signature))
    .unwrap_or((args, signature));
  let arity = signature.call_arity();
  if complete_arguments && !arity.accepts(args.len()) {
    let expected = arity.describe_expected();
    gen_check_warning_code_at(
      format!(
        "[Error] Method `{head}` expects {expected} args (including receiver), got {} in call at {}/{}",
        args.len(),
        call_info.file_ns,
        call_info.def_name
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      call_info.file_ns,
      call_info.call_location.clone(),
      check_warnings,
    );
    return;
  }
  if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = head {
    let positions = receiver_collection_value_identity_positions(method_name.as_ref(), args, scope_types);
    if !positions.is_empty() {
      let head_name = format!(".{method_name}");
      check_hashable_collection_keys(&head_name, args, &positions, scope_types, call_info, check_warnings);
    }
  }
  let expected_types = expected_types_with_rest(&signature.arg_types, signature.rest_type.as_ref());
  check_arg_types_loop_with_declared(
    CheckContext {
      head_form: head,
      is_core_nth: false,
      args,
      expected_types: &expected_types,
      param_names: None,
      generics: &signature.generics,
      where_bounds: &signature.where_bounds,
      scope_types,
      file_ns: call_info.file_ns,
      call_location: call_info.call_location.clone(),
      warning_code: "E_FN_ARG_TYPE_MISMATCH",
      check_warnings,
    },
    declared,
    |index, expected, actual, _| {
      let role = if has_rest && index > fixed_count { "variadic " } else { "" };
      format!(
        "[Error] Method `{head}` {role}arg {index} expects type `{expected}`, but got `{actual}` in call at {}/{}",
        call_info.file_ns, call_info.def_name
      )
    },
  );
}

/// Check user-defined function argument types against type annotations.
pub(crate) fn check_user_fn_arg_types(
  fn_info: &CalcitFn,
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if super::super::checked_call_contract::check_collection_update_call(fn_info, head_form, args, scope_types, call_info, check_warnings)
    || is_core_public_predicate_method_call(fn_info, args, call_info.file_ns, scope_types)
  {
    return;
  }
  let effective_schema = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name);
  let schema_fn_annot = match effective_schema.as_ref() {
    CalcitTypeAnnotation::Fn(fn_annot) => Some(fn_annot.as_ref()),
    _ => None,
  };
  let selected_case = schema_fn_annot.and_then(|fn_annot| select_fn_case(fn_annot, &fn_info.def_ns, args, scope_types));

  let (fn_fixed_types, trailing_rest_type) = split_trailing_rest_type(&fn_info.arg_types);

  let expected_types = if let Some(case) = selected_case.as_deref() {
    case.arg_types.as_slice()
  } else if fn_fixed_types.is_empty() || fn_fixed_types.iter().all(|t| matches!(**t, CalcitTypeAnnotation::Dynamic)) {
    schema_fn_annot
      .map(|fn_annot| fn_annot.arg_types.as_slice())
      .unwrap_or(fn_fixed_types)
  } else {
    fn_fixed_types
  };

  let where_bounds = if let Some(case) = selected_case.as_deref() {
    case.where_bounds.as_slice()
  } else if fn_info.where_bounds.is_empty() {
    schema_fn_annot
      .map(|fn_annot| fn_annot.where_bounds.as_slice())
      .unwrap_or(fn_info.where_bounds.as_ref())
  } else {
    fn_info.where_bounds.as_ref()
  };

  let declared_rest_type = fn_info.rest_type.as_ref().or(trailing_rest_type);
  let rest_type = if let Some(case) = selected_case.as_deref() {
    case.rest_type.as_ref()
  } else {
    match declared_rest_type {
      Some(rest_type) if !matches!(rest_type.as_ref(), CalcitTypeAnnotation::Dynamic) => Some(rest_type),
      fallback => schema_fn_annot.and_then(|fn_annot| fn_annot.rest_type.as_ref()).or(fallback),
    }
  };

  let specialized_expected_types = if selected_case.is_some()
    && fn_info.def_ns.as_ref() == calcit::CORE_NS
    && let Some(contract) = resolve_checked_call_contract(&fn_info.def_ns, &fn_info.name, args, scope_types)
  {
    contract.expected_types
  } else if selected_case.is_some() {
    None
  } else {
    specialize_core_expected_types(fn_info, args, scope_types, expected_types)
  };
  let specialized_rest_type = if selected_case.is_some() {
    None
  } else {
    specialize_core_rest_type(fn_info, args, scope_types)
  };
  let effective_fixed_types = specialized_expected_types.as_deref().unwrap_or(expected_types);
  let effective_rest_type = specialized_rest_type.as_ref().or(rest_type);
  if effective_fixed_types.is_empty() && effective_rest_type.is_none() {
    return;
  }
  let expected_types = expected_types_with_rest(effective_fixed_types, effective_rest_type);
  let expected_types = expected_types
    .iter()
    .map(|expected| super::super::resolve_namespace_type_refs_for_body(expected.clone(), &fn_info.def_ns))
    .collect::<Vec<_>>();

  let fn_def_ns = fn_info.def_ns.clone();
  let fn_name = fn_info.name.clone();
  let _broad_slot_owner = super::super::broad_type_evidence::CallOwnerScope::enter(&fn_def_ns, &fn_name, vec![]);
  let equality_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && matches!(fn_name.as_ref(), "=" | "not=" | "/=");
  let list_apply_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && fn_name.as_ref() == "&list:apply";
  let interleave_migration = fn_def_ns.as_ref() == crate::calcit::CORE_NS && fn_name.as_ref() == "interleave";
  let def_name = call_info.def_name.to_owned();
  let file_ns_owned = call_info.file_ns.to_owned();
  let ctx = CheckContext {
    head_form,
    is_core_nth: fn_def_ns.as_ref() == calcit::CORE_NS && fn_name.as_ref() == "nth",
    args,
    expected_types: expected_types.as_ref(),
    param_names: Some(&fn_info.args),
    generics: if let Some(case) = selected_case.as_deref() {
      case.generics.as_slice()
    } else if fn_info.generics.is_empty() {
      schema_fn_annot.map_or(&[], |signature| signature.generics.as_slice())
    } else {
      &fn_info.generics
    },
    where_bounds: if is_core_tuple_nth_call(fn_info, args, scope_types)
      || is_core_direct_struct_update_call(fn_info, args, scope_types)
      || (effective_rest_type.is_none() && args.len() > effective_fixed_types.len())
    {
      &[]
    } else {
      where_bounds
    },
    scope_types,
    file_ns: call_info.file_ns,
    call_location: call_info.call_location.clone(),
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  check_arg_types_loop(ctx, |arg_idx, expected_str, actual_str, expr_str| {
    let migration = if equality_migration {
      "\n  Migration: public equality now requires operands of one static type. Normalize both values, narrow Dynamic/FFI values with a typed adapter, validator, or assert-type, use a type predicate for category checks, or pattern-match nominal values before comparing."
    } else if list_apply_migration {
      LIST_APPLY_MIGRATION_HINT
    } else if interleave_migration {
      "\n  Migration: interleave preserves one shared element type across both inputs and the result. Normalize both lists to the same type, or declare List<Dynamic> explicitly only at a reviewed heterogeneous boundary."
    } else {
      ""
    };
    format!(
      "[Error] Function `{fn_def_ns}/{fn_name}` arg {arg_idx} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns_owned}/{def_name}\n  Expression: `{expr_str}`{migration}"
    )
  });
}

/// Check a tail call against the parameter contract of its lexical function.
pub(crate) fn check_recur_arg_types(
  args: &[Calcit],
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if args.len() != expected_types.len() || expected_types.is_empty() {
    return;
  }
  let head = Calcit::Proc(CalcitProc::Recur);
  let args = CalcitList::from(args);
  let context = CheckContext {
    head_form: &head,
    is_core_nth: false,
    args: &args,
    expected_types,
    param_names: None,
    generics: &[],
    where_bounds: &[],
    scope_types,
    file_ns,
    call_location,
    warning_code: "E_FN_ARG_TYPE_MISMATCH",
    check_warnings,
  };
  let message = |index, expected: &str, actual: &str, expression| {
    format!(
      "[Error] `recur` argument {index} expects type `{expected}`, but got `{actual}` in {file_ns}/{def_name}\n  Expression: `{expression}`"
    )
  };
  if super::super::strict_types_enabled() {
    // A tail transfer preserves its lexical instantiation; it is not a new
    // generic call. Unknown inputs cannot reuse earlier parameter evidence.
    for (index, (argument, expected)) in args.iter().zip(expected_types).enumerate() {
      let actual = resolve_type_value(argument, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
      let mut bindings = HashMap::new();
      if !actual.prove_with_bindings(expected, &mut bindings).is_proven() || !bindings.is_empty() {
        context.emit_warning(index + 1, expected.as_ref(), actual.as_ref(), message);
      }
    }
  } else {
    check_arg_types_loop(context, message);
  }
}
