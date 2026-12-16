use super::*;

/// Preprocess a `(with-type-slot (:slot-name TypeExpr) body...)` form.
///
/// The first argument must be a two-element list `(:slot-name TypeExpr)`.
/// The type is resolved and pushed as a scoped override, then all body
/// expressions are preprocessed under that scope, and finally the override
/// is popped. The wrapper is always erased from the preprocessed output.
pub(super) fn preprocess_with_type_slot_block(
  head_form: &Calcit,
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let head_location = head_form.get_location();
  // --- Parse the binding pair ---
  let Some(binding_expr) = args.first() else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "with-type-slot expected a binding pair as first argument, e.g. `(:dispatch-op Op)`",
        call_stack,
        head_location,
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  };

  let Calcit::List(binding_list) = binding_expr else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Type,
        format!("with-type-slot binding must be a list, got: {binding_expr}"),
        call_stack,
        binding_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  };

  if binding_list.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "with-type-slot binding must be a 2-element list (:slot-name TypeExpr), got {} elements",
          binding_list.len()
        ),
        call_stack,
        binding_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_BINDING"),
    );
  }

  // Slot name (first element of binding pair)
  let slot_name: Arc<str> = match &binding_list[0] {
    Calcit::Tag(tag) => Arc::from(tag.ref_str()),
    Calcit::Str(s) => Arc::from(s.as_ref()),
    other => {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Type,
          format!("with-type-slot name must be a tag or string, got: {other}"),
          call_stack,
          other.get_location(),
        )
        .with_code("E_WITH_TYPE_SLOT_BINDING"),
      );
    }
  };

  // Type expression (second element of binding pair — preprocess it first)
  let raw_type_expr = &binding_list[1];
  let processed_type_expr = preprocess_expr(raw_type_expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;

  // Resolve the preprocessed expression to a type annotation
  let resolved = match &processed_type_expr {
    Calcit::Import(crate::calcit::CalcitImport { ns, def, .. }) => resolve_program_value_for_preprocess(ns, def, None),
    Calcit::Symbol { sym, info, .. } => resolve_program_value_for_preprocess(&info.at_ns, sym, None),
    other => Some(other.to_owned()),
  };
  let Some(resolved) = resolved else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Unexpected,
        format!("with-type-slot could not resolve type value for slot `{slot_name}`"),
        call_stack,
        raw_type_expr.get_location(),
      )
      .with_code("E_WITH_TYPE_SLOT_UNRESOLVED"),
    );
  };

  let import_path: Option<(Arc<str>, Arc<str>)> = match &processed_type_expr {
    Calcit::Import(crate::calcit::CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    _ => None,
  };

  let type_annotation: Arc<CalcitTypeAnnotation> = if let Some((ns, def)) = &import_path {
    match &resolved {
      Calcit::EnumDef(_) | Calcit::StructDef(_) => {
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])))
      }
      Calcit::Struct(struct_value) => infer_struct_value_annotation(struct_value, scope_types),
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Unexpected,
            format!(
              "with-type-slot expected an enum or struct import, got: {}",
              brief_type_of_value(other)
            ),
            call_stack,
            raw_type_expr.get_location(),
          )
          .with_code("E_WITH_TYPE_SLOT_VALUE"),
        );
      }
    }
  } else {
    match &resolved {
      Calcit::EnumDef(enum_def) => Arc::new(CalcitTypeAnnotation::Enum(enum_def.to_owned(), Arc::new(vec![]))),
      Calcit::StructDef(struct_def) => Arc::new(CalcitTypeAnnotation::Struct(struct_def.to_owned(), Arc::new(vec![]))),
      Calcit::Struct(struct_value) => infer_struct_value_annotation(struct_value, scope_types),
      other => match infer_type_from_expr(other, scope_types) {
        Some(inferred)
          if matches!(
            inferred.as_ref(),
            CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::Struct(_, _)
          ) =>
        {
          inferred
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Unexpected,
              format!(
                "with-type-slot expected an enum, struct, or record as type value, got: {}",
                brief_type_of_value(other)
              ),
              call_stack,
              raw_type_expr.get_location(),
            )
            .with_code("E_WITH_TYPE_SLOT_VALUE"),
          );
        }
      },
    }
  };

  let body_args = args.drop_left();
  if body_args.is_empty() {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "with-type-slot expected at least one body expression",
        call_stack,
        head_location,
      )
      .with_code("E_WITH_TYPE_SLOT_BODY"),
    );
  }

  // Push the scoped override
  push_type_slot_override(slot_name.clone(), type_annotation.clone());

  // Preprocess body expressions under the override
  let mut preprocessed_body: Vec<Calcit> = Vec::with_capacity(body_args.len());
  let mut preprocess_err: Option<CalcitErr> = None;
  let last_index = body_args.len() - 1;
  for (index, expr) in body_args.iter().enumerate() {
    // The last body expression is the value of the whole form, so the type
    // offered to `with-type-slot` reaches it one depth level down (#2733).
    let _tail = (index == last_index).then(tail_context::TailScope::forward);
    match preprocess_expr(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack) {
      Ok(form) => {
        condition_evidence::establish_normal_exit(&form, scope_types);
        preprocessed_body.push(form);
      }
      Err(e) => {
        preprocess_err = Some(e);
        break;
      }
    }
  }

  // Resolve lexical references to `slot_name` on the compiled body before popping the override
  // so downstream lowering sees the exact scoped binding without leaking it globally.
  if preprocess_err.is_none() {
    for form in &mut preprocessed_body {
      let (next, changed) = erase_scoped_type_slot_in_calcit(form, &slot_name, &type_annotation);
      if changed {
        *form = next;
      }
    }
  }

  // Always pop the override, even on error
  pop_type_slot_override(&slot_name);

  if let Some(e) = preprocess_err {
    return Err(e);
  }

  // The binding is compile-time-only and must never escape into runtime/codegen.
  if preprocessed_body.len() == 1 {
    return Ok(preprocessed_body.remove(0));
  }
  // `do` expands to `&let () body...`; construct the expanded sequence directly so
  // already-preprocessed body expressions are not expanded or checked a second time.
  let mut result_items = vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(file_ns)),
    Calcit::from(CalcitList::default()),
  ];
  result_items.extend(preprocessed_body);
  Ok(Calcit::from(CalcitList::from(result_items.as_slice())))
}

pub(super) fn erase_scoped_type_slot_in_calcit(form: &Calcit, slot_name: &str, bound_ty: &Arc<CalcitTypeAnnotation>) -> (Calcit, bool) {
  match form {
    Calcit::Fn { id, info } => {
      let mut updated = info.as_ref().clone();
      let mut changed = false;
      for arg_ty in &mut updated.arg_types {
        let next = crate::calcit::type_annotation::substitute_type_slot_in_annotation(arg_ty, slot_name, bound_ty);
        if next != *arg_ty {
          *arg_ty = next;
          changed = true;
        }
      }
      if let Some(rest_ty) = &mut updated.rest_type {
        let next = crate::calcit::type_annotation::substitute_type_slot_in_annotation(rest_ty, slot_name, bound_ty);
        if next != *rest_ty {
          *rest_ty = next;
          changed = true;
        }
      }
      let next_ret = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&updated.return_type, slot_name, bound_ty);
      if next_ret != updated.return_type {
        updated.return_type = next_ret;
        changed = true;
      }
      for stmt in &mut updated.body {
        let (next, stmt_changed) = erase_scoped_type_slot_in_calcit(stmt, slot_name, bound_ty);
        if stmt_changed {
          *stmt = next;
          changed = true;
        }
      }
      if changed {
        (
          Calcit::Fn {
            id: id.clone(),
            info: Arc::new(updated),
          },
          true,
        )
      } else {
        (form.to_owned(), false)
      }
    }
    Calcit::Local(local) => {
      let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&local.type_info, slot_name, bound_ty);
      if replaced == local.type_info {
        (form.to_owned(), false)
      } else {
        let mut updated = local.to_owned();
        updated.type_info = replaced;
        (Calcit::Local(updated), true)
      }
    }
    Calcit::List(items) => {
      if let crate::calcit::CalcitCallKind::TypedFnHint(sig, generated) = items.call_kind() {
        let fn_ty = Arc::new(CalcitTypeAnnotation::Fn(sig.clone()));
        let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&fn_ty, slot_name, bound_ty);
        if replaced != fn_ty
          && let CalcitTypeAnnotation::Fn(resolved_sig) = replaced.as_ref()
        {
          let head = items
            .first()
            .cloned()
            .unwrap_or_else(|| Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(calcit::CORE_NS)));
          let rebuilt = CalcitList::executable(
            vec![head, resolved_sig.to_schema_calcit()],
            crate::calcit::CalcitCallKind::TypedFnHint(resolved_sig.clone(), *generated),
          );
          return (Calcit::List(Arc::new(rebuilt)), true);
        }
      } else if let Some(Calcit::Syntax(CalcitSyntax::HintFn, ns)) = items.first()
        && let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form)
          .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(form))
      {
        let replaced = crate::calcit::type_annotation::substitute_type_slot_in_annotation(&parsed, slot_name, bound_ty);
        if replaced != parsed
          && let CalcitTypeAnnotation::Fn(fn_annot) = replaced.as_ref()
        {
          return (
            Calcit::from(CalcitList::from(
              [Calcit::Syntax(CalcitSyntax::HintFn, ns.clone()), fn_annot.to_schema_calcit()].as_slice(),
            )),
            true,
          );
        }
      }
      let mut changed = false;
      let mut out = Vec::with_capacity(items.len());
      for item in items.iter() {
        let (next, item_changed) = erase_scoped_type_slot_in_calcit(item, slot_name, bound_ty);
        if item_changed {
          changed = true;
        }
        out.push(next);
      }
      if changed {
        let rebuilt = CalcitList::executable(out, items.call_kind().clone());
        (Calcit::List(Arc::new(rebuilt)), true)
      } else {
        (form.to_owned(), false)
      }
    }
    _ => (form.to_owned(), false),
  }
}
