use super::*;

pub(super) enum PostArgOutcome {
  EarlyReturn(Calcit),
  Continue(CalcitList),
}

pub(super) fn validate_and_rewrite_post_args(
  head_form: &Calcit,
  ys: &mut FingerVec<Calcit>,
  has_spread: bool,
  def_name: &Arc<str>,
  ctx: &PreprocessContext<'_>,
) -> Result<PostArgOutcome, CalcitErr> {
  // Check for struct field access after processing arguments.
  let mut processed_args = CalcitList::from(ys.drop_left());
  // Struct literal construction (`%{}`, or a direct constructor call that
  // lowers to it) wraps plain payloads of Option fields (#2652).
  if matches!(head_form, Calcit::Proc(CalcitProc::NativeStruct))
    && let Some(lifted) = lift_struct_literal_options(&processed_args, ctx.scope_types, ctx.file_ns)
  {
    processed_args = lifted;
    *ys = rebuild_call_list(head_form.clone(), &processed_args);
  }
  for arg in processed_args.iter() {
    check_value_position_nil_branch(
      arg,
      "call argument",
      NilBranchPolicy::RejectAll,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      None,
    )?;
  }
  if has_spread {
    reject_known_non_list_spreads(&processed_args, ctx.scope_types, ctx.call_stack, ctx.call_location.clone())?;
  }
  reject_pending_async_arguments(head_form, &processed_args, ctx.scope_types, ctx.call_stack)?;

  // Enforce specialized callable contracts before warning-emitting checks, matching postfix call order (#2637).
  if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = head_form
    && let Some(receiver) = processed_args.first()
    && let Some(type_value) = resolve_type_value(receiver, ctx.scope_types)
    && let Some(context) = expected_method_argument_types(type_value.as_ref(), method_name, &processed_args, ctx.scope_types)
    && context.receiver_specialized
    && context
      .argument_types
      .iter()
      .any(|annotation| annotation.resolve_to_nonoptional_fn().is_some())
    && let Ok(method_args) = processed_args.skip(1)
  {
    reject_strict_unproven_specialized_contract(
      head_form,
      &method_args,
      &context.argument_types,
      context.receiver_specialized,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
    )?;
  }

  validate_method_call(head_form, &processed_args, ctx.scope_types, ctx.file_ns, ctx.call_stack)?;
  check_struct_field_access(
    head_form,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    ctx.call_stack,
    ctx.check_warnings,
  );
  check_struct_construction_fields(
    head_form,
    &processed_args,
    ctx.scope_types,
    (ctx.file_ns, def_name),
    preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack),
    ctx.call_stack,
    ctx.check_warnings,
  )?;
  check_struct_update_fields(
    head_form,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name,
    ctx.check_warnings,
  );
  reject_unproven_struct_update(head_form, &processed_args, ctx.scope_types, ctx.file_ns, ctx.call_stack)?;
  check_struct_method_args(
    head_form,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name,
    preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack),
    ctx.check_warnings,
  );
  check_typed_js_field_operation(
    head_form,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(rewritten) = rewrite_typed_js_field_operation(head_form, &processed_args, ctx.scope_types) {
    let rewritten_head = match &rewritten {
      Calcit::List(items) => items.first().expect("typed JS field rewrite must have a head"),
      _ => &rewritten,
    };
    require_js_ffi_feature_for_operation(rewritten_head, ctx.file_ns, def_name, ctx.check_warnings, ctx.call_stack)?;
    return Ok(PostArgOutcome::EarlyReturn(rewritten));
  }

  Ok(PostArgOutcome::Continue(processed_args))
}

/// Optimize `&struct:get`, `&struct:assoc`, and `&struct:with` to indexed
/// variants when all field indices can be resolved at compile time.
pub(super) fn optimize_static_struct_ops(
  head_form: &Calcit,
  processed_args: &CalcitList,
  ys: &mut FingerVec<Calcit>,
  scope_types: &ScopeTypes,
) {
  // Optimize &struct:get to &struct:nth when field index can be resolved at compile time.
  if matches!(head_form, Calcit::Proc(CalcitProc::NativeStructGet))
    && processed_args.len() == 2
    && let (Some(struct_arg), Some(Calcit::Tag(field_tag))) = (processed_args.first(), processed_args.get(1))
    && let Some(type_info) = resolve_type_value(struct_arg, scope_types)
    && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
    && let Some(idx) = struct_def.index_of(field_tag.ref_str())
  {
    *ys = CalcitList::new_inner_from(&[
      Calcit::Proc(CalcitProc::NativeStructNth),
      struct_arg.to_owned(),
      Calcit::Number(idx as f64),
      Calcit::Tag(field_tag.to_owned()),
    ]);
  }

  // Optimize &struct:assoc to &struct:assoc-at when field index can be resolved at compile time.
  if let Some(indexed_call) = lower_static_struct_assoc(head_form, processed_args, scope_types) {
    *ys = CalcitList::new_inner_from(&indexed_call);
  }

  // Optimize &struct:with to &struct:with-at when all field indices can be resolved at compile time.
  if matches!(head_form, Calcit::Proc(CalcitProc::NativeStructWith))
    && processed_args.len() >= 3
    && (processed_args.len() - 1).is_multiple_of(2)
    && let Some(struct_arg) = processed_args.first()
    && let Some(type_info) = resolve_type_value(struct_arg, scope_types)
    && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
  {
    let pair_count = (processed_args.len() - 1) / 2;
    let mut items: Vec<Calcit> = Vec::with_capacity(2 + pair_count * 3);
    items.push(Calcit::Proc(CalcitProc::NativeStructWithAt));
    items.push(struct_arg.to_owned());
    let all_resolved = (0..pair_count).all(|i| {
      let k_idx = 1 + i * 2;
      let Some(field_tag) = processed_args.get(k_idx).and_then(static_struct_field_tag) else {
        return false;
      };
      let (Some(idx), Some(val)) = (struct_def.index_of(field_tag.ref_str()), processed_args.get(k_idx + 1)) else {
        return false;
      };
      items.push(Calcit::Number(idx as f64));
      items.push(Calcit::Tag(field_tag));
      items.push(val.to_owned());
      true
    });
    if all_resolved {
      *ys = CalcitList::new_inner_from(&items);
    }
  }

  // Record the field-index lowering of `&struct:get` / `assoc` / `with` (#1553).
  if post_lowering::enabled()
    && !matches!(
      head_form,
      Calcit::Proc(CalcitProc::NativeStructNth | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWithAt)
    )
    && matches!(
      ys.first(),
      Some(Calcit::Proc(
        CalcitProc::NativeStructNth | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWithAt
      ))
    )
  {
    post_lowering::record_rewrite(
      post_lowering::RewriteOrigin::StructFieldIndex,
      || {
        let mut call = vec![head_form.clone()];
        call.extend(processed_args.iter().cloned());
        Calcit::from(call)
      },
      &Calcit::from(CalcitList::List(ys.clone())),
      scope_types,
      None,
    );
  }
}

pub(super) fn specialize_method_head(
  head_form: &Calcit,
  processed_args: &CalcitList,
  ys: &mut FingerVec<Calcit>,
  ctx: &PreprocessContext<'_>,
) -> Result<(), CalcitErr> {
  if let Calcit::Method(method_name, _) = head_form
    && let Some(receiver) = processed_args.first()
  {
    union_types::reject_union_method_receiver(method_name, receiver, ctx.scope_types, ctx.call_stack)?;
  }
  // Infer type for Method(Invoke) and update the head if type info is available.
  if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = head_form
    && let Some(receiver) = processed_args.first()
    && let Some(type_value) = resolve_type_value(receiver, ctx.scope_types)
  {
    // Reconstruct the list with updated Method node carrying inferred type.
    let is_external = trait_list_for_receiver(type_value.as_ref(), ctx.scope_types)
      .is_some_and(|traits| traits.iter().any(|trait_def| trait_is_external_object(trait_def.as_ref())));
    let method_kind = if is_external {
      calcit::MethodKind::ExternalInvoke(type_value)
    } else {
      calcit::MethodKind::Invoke(type_value)
    };
    let typed_method = Calcit::Method(method_name.clone(), method_kind);
    *ys = rebuild_call_list(typed_method, processed_args);
  }

  // A raw field read on a statically asserted external-object receiver
  // carries the same trait evidence as `.:field`. Preserve that evidence
  // so JS codegen applies the trait's `:names` mapping instead of reading
  // the Calcit spelling as a literal JavaScript property.
  if let Calcit::Method(field_name, calcit::MethodKind::Access) = head_form
    && processed_args.len() == 1
    && let Some(receiver) = processed_args.first()
    && let Some(type_value) = resolve_type_value(receiver, ctx.scope_types)
    && is_external_trait_field(type_value.as_ref(), field_name.as_ref())
  {
    *ys = rebuild_call_list(
      Calcit::Method(field_name.clone(), calcit::MethodKind::ExternalAccess(type_value)),
      processed_args,
    );
  }
  Ok(())
}

pub(super) fn run_post_rewrite_call_checks(
  xs: &Arc<CalcitList>,
  args: &CalcitList,
  ys: &FingerVec<Calcit>,
  def_name: &Arc<str>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(), CalcitErr> {
  let Some(call_head) = ys.first() else {
    return Ok(());
  };
  // Recompute processed_args from ys after optimization rewrites (e.g. struct:get->nth, assoc->assoc-at).
  let processed_args = CalcitList::from(ys.drop_left());
  require_js_ffi_feature_for_operation(call_head, ctx.file_ns, def_name.as_ref(), ctx.check_warnings, ctx.call_stack)?;
  check_local_assignment(call_head, &processed_args, ctx)?;
  reject_or_warn_on_nullable_js_ffi_dereference(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  reject_or_warn_on_untyped_js_ffi_field_access(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  reject_strict_bare_enum_constructor_comparison(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.call_stack,
  )?;
  reject_strict_nominal_enum_stringification(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.call_stack,
  )?;
  union_types::reject_union_value_use(call_head, &processed_args, ctx.scope_types, ctx.call_stack)?;
  union_types::check_union_declaration(call_head, &processed_args, ctx.file_ns, ctx.call_stack)?;
  warn_on_nominal_enum_legacy_absence_use_at(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack),
    ctx.check_warnings,
  );
  warn_on_option_erased_to_nil(call_head, &processed_args, ctx.scope_types, ctx.file_ns, ctx.call_stack);
  if let Calcit::Proc(proc) = call_head {
    note_legacy_proc_migration(
      proc,
      xs,
      args,
      &processed_args,
      ProcCallSite {
        call_location: ctx.call_location.clone(),
        call_stack: ctx.call_stack,
        scope_types: ctx.scope_types,
        file_ns: ctx.file_ns,
      },
    );
  }
  reject_or_warn_on_js_nullish_predicate_mismatch(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  reject_or_warn_on_dynamic_trait_call(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  validate_explicit_trait_call(call_head, &processed_args, ctx.scope_types, ctx.file_ns, ctx.call_stack)?;
  warn_on_method_name_conflict(
    call_head,
    &processed_args,
    ctx.scope_types,
    ctx.file_ns,
    def_name.as_ref(),
    ctx.check_warnings,
  );
  Ok(())
}

/// JS local assignment must preserve the binding contract. Otherwise later uses
/// can borrow obsolete literal or predicate evidence.
fn check_local_assignment(call_head: &Calcit, processed_args: &CalcitList, ctx: &mut PreprocessContext<'_>) -> Result<(), CalcitErr> {
  if !is_local_assignment(call_head) {
    return Ok(());
  }
  let (Some(Calcit::Local(local)), Some(value)) = (processed_args.first(), processed_args.get(1)) else {
    return Ok(());
  };

  let expected = explicit_open::binding_contract(local)
    .or_else(|| ctx.scope_types.binding_type(&local.sym).cloned())
    .unwrap_or_else(|| local.type_info.clone());
  let actual = resolve_type_value(value, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  if !ctx
    .scope_types
    .call_type_proof(&[], std::slice::from_ref(&expected), std::slice::from_ref(&actual))
    .prove(&actual, &expected)
    .is_proven()
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "set! value cannot prove the local `{}` contract: expected `{}`, got `{}`; declare the binding's intended type at initialization",
        local.sym,
        expected.to_brief_string(),
        actual.to_brief_string()
      ),
      "E_CALL_ARGUMENT_UNPROVEN",
      ctx.call_stack,
      value.get_location().or_else(|| ctx.call_location.clone()),
    ));
  }

  // A successful write invalidates read refinements of this local.
  let is_nominal_type = |ty: &CalcitTypeAnnotation| {
    matches!(
      ty,
      CalcitTypeAnnotation::Struct(_, _)
        | CalcitTypeAnnotation::StructDef(_)
        | CalcitTypeAnnotation::Enum(_, _)
        | CalcitTypeAnnotation::EnumDef(_)
        | CalcitTypeAnnotation::TypeRef(_, _)
    )
  };
  let may_carry_nominal_impls = is_nominal_type(expected.as_ref()) || is_nominal_type(actual.as_ref());
  let impls_differ = match (
    type_inference::annotation_impls(expected.as_ref()),
    type_inference::annotation_impls(actual.as_ref()),
  ) {
    (Some(expected_impls), Some(actual_impls)) => !type_inference::impl_tables_match(&expected_impls, &actual_impls),
    (Some(_), None) | (None, Some(_)) => true,
    (None, None) => false,
  };
  let keeps_incomplete_impls = ctx.scope_types.has_incomplete_impls(&local.sym)
    || (may_carry_nominal_impls && (impls_differ || !type_inference::expr_has_complete_impls(value, actual.as_ref(), ctx.scope_types)));
  ctx.scope_types.insert(local.sym.clone(), expected);
  if keeps_incomplete_impls {
    ctx.scope_types.mark_incomplete_impls(local.sym.clone());
  }
  if explicit_open::invalidate_static_callee(local) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "set! reassigns callable `{}` after its implementation supplied callback context; keep this alias immutable or provide a complete callable contract independent of its initializer",
        local.sym,
      ),
      "E_CALL_ARGUMENT_UNPROVEN",
      ctx.call_stack,
      value.get_location().or_else(|| ctx.call_location.clone()),
    ));
  }
  Ok(())
}
