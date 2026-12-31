use super::*;

pub(super) fn check_and_lower_proc_call(
  ys: &mut FingerVec<Calcit>,
  def_name: &Arc<str>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Option<Calcit>, CalcitErr> {
  let Some(Calcit::Proc(proc)) = ys.first().cloned() else {
    return Ok(None);
  };
  let mut processed_args = CalcitList::from(ys.drop_left());
  if let Some(refined) = refine_buflist_local_on_write(&proc, &processed_args, ctx.scope_types)
    && let (Some(Calcit::Local(local)), Some(second_arg)) = (ys.get(1), ys.get(2))
  {
    let mut updated = local.clone();
    updated.type_info = refined;
    *ys = CalcitList::new_inner_from(&[Calcit::Proc(proc), Calcit::Local(updated), second_arg.to_owned()]);
    processed_args = CalcitList::from(ys.drop_left());
  }

  if matches!(proc, CalcitProc::Todo) {
    check_todo_proc(&processed_args, def_name, ctx)?;
  }
  if matches!(proc, CalcitProc::Unreachable) {
    return lower_unreachable_call(
      &processed_args,
      ctx.scope_types,
      ctx.file_ns,
      def_name.as_ref(),
      ctx.call_stack,
      ctx.call_location.clone(),
      ctx.check_warnings,
    )
    .map(Some);
  }

  // A proc head carries no definition name; name the enclosing
  // definition the way the warning location already does (#2608).
  let proc_call_location = preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack);
  let proc_call_def = match &proc_call_location {
    Some(location) if def_name.as_ref() == "??" => location.def.clone(),
    _ => def_name.clone(),
  };
  check_proc_arg_types(
    &proc,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    &proc_call_def,
    proc_call_location,
    ctx.check_warnings,
  );

  check_trait_or_impl_declaration(&proc, &processed_args, def_name, &proc_call_def, ctx)?;

  if matches!(proc, CalcitProc::NativeNamedEnumNew) {
    reject_strict_unproven_enum_payload(
      &processed_args,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      ctx.call_location.clone(),
    )?;
  }

  check_proc_generic_contract(&proc, &processed_args, ctx)?;

  // Try predicate folding for type-predicate procs.
  if let Some(specialized) =
    try_specialize_polymorphic_call(calcit::CORE_NS, proc.as_ref(), &processed_args, ctx.scope_types, ctx.file_ns)
  {
    return check_and_lower_specialized_struct_update(specialized, ctx.scope_types, ctx.file_ns, ctx.call_stack).map(Some);
  }

  Ok(None)
}

fn is_fresh_empty_buf_list_call(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(items) if items.len() == 1 && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeBufListNew)))
  )
}

fn refine_buflist_local_on_write(
  proc: &CalcitProc,
  processed_args: &CalcitList,
  scope_types: &mut ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if processed_args.len() != 2 {
    return None;
  }
  let Some(Calcit::Local(local)) = processed_args.first() else {
    return None;
  };
  let is_empty_buf = scope_types.get(&local.sym).is_some_and(
    |ty| matches!(ty.as_ref(), CalcitTypeAnnotation::BufList(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Never)),
  );
  if !is_empty_buf {
    return None;
  }
  let second_arg = processed_args.get(1)?;
  let elem_ty = match proc {
    CalcitProc::NativeBufListPush => resolve_type_value(second_arg, scope_types),
    CalcitProc::NativeBufListConcat => resolve_type_value(second_arg, scope_types).and_then(|list_ty| {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&list_ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
        CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
        _ => None,
      }
    }),
    _ => None,
  };
  if let Some(elem_ty) = elem_ty
    && !matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic)
  {
    let refined = Arc::new(CalcitTypeAnnotation::BufList(elem_ty));
    scope_types.annotate(local.sym.clone(), refined.clone());
    return Some(refined);
  }
  None
}

fn check_todo_proc(processed_args: &CalcitList, def_name: &Arc<str>, ctx: &PreprocessContext<'_>) -> Result<(), CalcitErr> {
  if processed_args.len() > 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("todo! expects 0~1 arguments, got {}", processed_args.len()),
        ctx.call_stack,
        ctx.call_location.clone(),
      )
      .with_code("E_ARITY"),
    );
  }
  if let Some(message) = processed_args.first()
    && !matches!(message, Calcit::Str(_))
  {
    let argument_location = message.get_location().or_else(|| ctx.call_location.clone());
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Type,
        "todo! expects an optional static String message",
        ctx.call_stack,
        argument_location,
      )
      .with_code("E_ARITY"),
    );
  }
  let call_frames = ctx.call_stack.as_list();
  let enclosing_def = ctx
    .call_location
    .as_ref()
    .map(|location| location.def.as_ref())
    .or_else(|| call_frames.first().map(|frame| frame.def.as_ref()))
    .unwrap_or_else(|| def_name.as_ref());
  let message = match processed_args.first() {
    None => ": implementation is pending".to_owned(),
    Some(Calcit::Str(message)) => format!(": {message}"),
    Some(_) => unreachable!("invalid todo! message was rejected above"),
  };
  gen_check_warning_code_at(
    format!("[Error] TODO placeholder in {}/{enclosing_def}{message}", ctx.file_ns),
    "E_TODO",
    ctx.file_ns,
    ctx.call_location.clone(),
    ctx.check_warnings,
  );
  Ok(())
}

fn check_trait_or_impl_declaration(
  proc: &CalcitProc,
  processed_args: &CalcitList,
  def_name: &Arc<str>,
  proc_call_def: &Arc<str>,
  ctx: &PreprocessContext<'_>,
) -> Result<(), CalcitErr> {
  let requires_error = match proc {
    CalcitProc::NativeTraitNew => {
      // `deftrait` expands inside `def`, so prefer the active compiling
      // definition, then the resolved proc call location or stack leaf.
      let compiling_def = builtins::meta::current_compiling_key(ctx.file_ns)
        .strip_prefix(&format!("{}/", ctx.file_ns))
        .filter(|name| *name != "??" && *name != GENERATED_DEF)
        .map(str::to_owned);
      let trait_def_name = compiling_def
        .or_else(|| (proc_call_def.as_ref() != "??" && proc_call_def.as_ref() != GENERATED_DEF).then(|| proc_call_def.to_string()))
        .or_else(|| {
          ctx
            .call_stack
            .as_list()
            .iter()
            .find(|frame| frame.ns.as_ref() == ctx.file_ns && !matches!(frame.kind, StackKind::Macro))
            .map(|frame| frame.def.to_string())
        })
        .unwrap_or_else(|| def_name.to_string());
      // Reachable declarations may be compiled beneath a caller frame;
      // quoted signature nodes still identify their owning CodeEntry.
      let signature_owner = processed_args
        .iter()
        .find_map(|argument| source_location_in_namespace(argument, ctx.file_ns))
        .map(|location| location.def.to_string())
        .unwrap_or_else(|| trait_def_name.clone());
      let external_object = trait_definition_is_external_object(ctx.file_ns, &signature_owner);
      if !external_object && let Some((message, source)) = type_inference::check_trait_method_signatures(processed_args) {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Type,
            message,
            ctx.call_stack,
            source_location_in_namespace(source, ctx.file_ns).or_else(|| ctx.call_location.clone()),
          )
          .with_code("E_INVALID_TRAIT_SCHEMA"),
        );
      }
      object_safety::reject_non_object_safe_dyn_traits_in_deftrait(
        &format!("{}/{signature_owner}", ctx.file_ns),
        processed_args,
        ctx.file_ns,
        ctx.scope_types,
        ctx.call_stack,
        ctx.call_location.as_ref(),
      )?;
      type_inference::check_trait_requires_declaration(processed_args, ctx.scope_types, ctx.file_ns, &signature_owner)
        .map(|message| (message, "E_INVALID_TRAIT_SCHEMA"))
        .or_else(|| {
          type_inference::check_trait_associated_types_declaration(processed_args, ctx.scope_types, ctx.file_ns, &signature_owner)
            .map(|message| (message, "E_INVALID_TRAIT_SCHEMA"))
        })
    }
    CalcitProc::NativeImplNew => {
      type_inference::check_impl_associated_types_declaration(processed_args, ctx.scope_types).map(|(code, message)| (message, code))
    }
    CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits => {
      type_inference::check_impl_attachment_coherence(processed_args, ctx.scope_types).map(|(code, message)| (message, code))
    }
    _ => None,
  };
  if let Some((message, code)) = requires_error {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      code,
      ctx.call_stack,
      ctx.call_location.clone(),
    ));
  }
  Ok(())
}

/// Known builtin callback contracts use the same ordinary input proof as
/// named/indirect calls. Other proc arguments keep their existing policy;
/// the audit validates all of them.
fn check_proc_generic_contract(proc: &CalcitProc, processed_args: &CalcitList, ctx: &PreprocessContext<'_>) -> Result<(), CalcitErr> {
  if matches!(proc, CalcitProc::NativeBufListPush | CalcitProc::NativeBufListConcat)
    && processed_args.len() == 2
    && processed_args.first().is_some_and(is_fresh_empty_buf_list_call)
  {
    return Ok(());
  }
  if let Some(contract) = proc.get_type_signature()
    && (REQUIRE_ASSERTION_PROOF.with(Cell::get)
      || contract
        .arg_types
        .iter()
        .any(|argument| argument.resolve_to_nonoptional_fn().is_some())
      || (!calcit::is_bundled_core_ns(ctx.file_ns)
        && !processed_args
          .iter()
          .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        && processed_args.iter().enumerate().any(|(idx, arg)| {
          let Some(expected_slot) = contract.arg_types.get(idx).or_else(|| {
            contract
              .arg_types
              .last()
              .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
          }) else {
            return false;
          };
          let expected = match expected_slot.as_ref() {
            CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
            other => other,
          };
          !expected.contains_type_var()
            && !matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
            && is_explicitly_open_expression(arg, ctx.scope_types)
            && resolve_type_value(arg, ctx.scope_types).is_some_and(|actual| contains_dynamic_type(actual.as_ref()))
        })))
    && let CalcitTypeAnnotation::Fn(mut signature) =
      CalcitTypeAnnotation::from_proc_parts(contract.arg_types.clone(), contract.return_type.clone(), proc.arity())
  {
    if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
      && let Some(specialized) =
        type_checking::specialize_proc_callback_expected_types(*proc, processed_args, ctx.scope_types, &signature.arg_types)
    {
      Arc::make_mut(&mut signature).arg_types = specialized;
    }
    let expanded_assoc_args;
    let assoc_args = if matches!(proc, CalcitProc::NativeMapAssoc)
      && processed_args
        .iter()
        .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      match type_inference::expand_literal_call_arguments(processed_args) {
        Ok(arguments) => {
          expanded_assoc_args = arguments;
          Some(&expanded_assoc_args)
        }
        Err(_) => None,
      }
    } else {
      Some(processed_args)
    };
    if matches!(proc, CalcitProc::NativeMapAssoc)
      && let Some(assoc_args) = assoc_args
      && assoc_args.len() >= 3
      && (assoc_args.len() - 1).is_multiple_of(2)
      && signature.arg_types.len() >= 3
    {
      let mut expected = vec![signature.arg_types[0].clone()];
      let pair = [signature.arg_types[1].clone(), signature.arg_types[2].clone()];
      for _ in 0..(assoc_args.len() - 1) / 2 {
        expected.extend(pair.iter().cloned());
      }
      let specialized = Arc::make_mut(&mut signature);
      specialized.arg_types = expected;
      specialized.rest_type = None;
    }
    reject_strict_unproven_generic_relation(
      &Calcit::Proc(*proc),
      processed_args,
      &signature,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      ctx.call_location.clone(),
    )?;
  }
  Ok(())
}

/// Handle eager preprocessing procs: `DeftypeSlot` registration and
/// `&inspect-type` diagnostic reporting.
pub(super) fn try_handle_eager_proc(
  head: &Calcit,
  ys: &FingerVec<Calcit>,
  processed_args: &CalcitList,
  def_name: &Arc<str>,
  ctx: &PreprocessContext<'_>,
) -> Result<Option<Calcit>, CalcitErr> {
  // Eagerly execute type-slot procs during preprocessing so that TypeSlot
  // annotations can be resolved by the type checker within the same compilation.
  // Skip re-registration during speculative `:cases` replay because the base
  // pass already registered each declaration (and diagnosed real duplicates).
  if !in_case_body_verification()
    && let Some(Calcit::Proc(CalcitProc::DeftypeSlot)) = ys.first()
    && let Some(slot_name) = processed_args.first().and_then(|arg| match arg {
      Calcit::Tag(tag) => Some(Arc::from(tag.ref_str())),
      Calcit::Str(text) => Some(Arc::from(text.as_ref())),
      _ => None,
    })
  {
    register_type_slot(slot_name).map_err(|msg| {
      CalcitErr::use_msg_stack_location(CalcitErrKind::Unexpected, msg, ctx.call_stack, head.get_location())
        .with_code("E_UNBOUND_TYPE_SLOT")
    })?;
  }

  // Handle &inspect-type: print type information for the given symbol.
  if let Some(Calcit::Proc(CalcitProc::NativeInspectType)) = ys.first() {
    if let Some(first_arg) = processed_args.first() {
      // Look up the type of the symbol in scope_types.
      let sym_name = match first_arg {
        Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
        Calcit::Local(local) => Some(local.sym.as_ref()),
        _ => None,
      };
      let type_info = if let Some(name) = sym_name {
        ctx.scope_types.get(name).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
      } else {
        infer_type_from_expr(first_arg, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
      };

      let loc = head.get_location().or_else(|| first_arg.get_location());
      if let Some(l) = loc {
        eprintln!(
          "[&inspect-type] in {}/{} {}\n  {} => {}",
          l.ns,
          l.def,
          format_inspect_type_coord(&l.coord),
          first_arg,
          type_info.describe()
        );
      } else {
        eprintln!(
          "[&inspect-type] in {}/{}\n  {} => {}",
          ctx.file_ns,
          def_name,
          first_arg,
          type_info.describe()
        );
      }

      if let Some(Calcit::Tag(tag)) = processed_args.get(1)
        && tag.ref_str().trim_start_matches(':') == "fail-on-dynamic"
        && matches!(*type_info, CalcitTypeAnnotation::Dynamic)
      {
        let msg = format!("&inspect-type failed to infer type for {first_arg}");
        gen_check_warning_code_at(msg, "E_BROAD_TYPE", ctx.file_ns, head.get_location(), ctx.check_warnings);
      }
    }
    // Return Unit for &inspect-type.
    return Ok(Some(Calcit::Unit));
  }

  Ok(None)
}

/// Check an `unreachable!` call and fold its call site into the message.
///
/// The surface form takes an optional String note. The lowered form is the
/// internal `&unreachable!` with one String: a literal when the note is
/// static, otherwise a `&str:concat` of the site prefix and the note, so every
/// backend reports where the impossible branch was reached. A separate proc
/// keeps re-preprocessing of lowered code from prefixing the message again.
fn lower_unreachable_call(
  processed_args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<Calcit, CalcitErr> {
  if processed_args
    .iter()
    .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "unreachable! takes its optional note directly; `&` spread is not supported",
        call_stack,
        call_location,
      )
      .with_code("E_ARITY"),
    );
  }
  if processed_args.len() > 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("unreachable! expects 0~1 arguments, got {}", processed_args.len()),
        call_stack,
        call_location,
      )
      .with_code("E_ARITY"),
    );
  }
  let proc_call_location = preferred_source_call_location(call_location, call_stack);
  let enclosing_def = proc_call_location
    .as_ref()
    .map(|location| location.def.to_string())
    .or_else(|| call_stack.as_list().first().map(|frame| frame.def.to_string()))
    .or_else(|| {
      builtins::meta::CURRENT_COMPILING_DEF.with(|current| {
        current
          .borrow()
          .as_deref()
          .and_then(runner::parse_ns_def)
          .filter(|(ns, _)| ns.as_ref() == file_ns)
          .map(|(_, def)| def.to_string())
      })
    })
    .unwrap_or_else(|| def_name.to_owned());
  let site = if enclosing_def == "??" {
    format!("unreachable! reached in {file_ns}")
  } else {
    format!("unreachable! reached in {file_ns}/{enclosing_def}")
  };
  let message = match processed_args.first() {
    None => Calcit::Str(Arc::from(site)),
    Some(Calcit::Str(note)) => Calcit::Str(Arc::from(format!("{site}: {note}"))),
    Some(note) => {
      check_proc_arg_types(
        &CalcitProc::Unreachable,
        processed_args,
        scope_types,
        file_ns,
        &enclosing_def,
        proc_call_location,
        check_warnings,
      );
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeStrConcat),
        Calcit::Str(Arc::from(format!("{site}: "))),
        note.to_owned(),
      ])
    }
  };
  Ok(generated_call(vec![Calcit::Proc(CalcitProc::NativeUnreachable), message]))
}
