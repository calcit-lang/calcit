use super::super::*;

pub fn preprocess_assert_traits(
  head: &CalcitSyntax,
  _head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if args.len() < 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "assert-traits expected an expression and one or more trait definitions, got {head} with {} argument(s).",
          args.len()
        ),
        ctx.call_stack,
        args.first().and_then(|node| node.get_location()),
      )
      .with_code("E_ARITY"),
    );
  }

  let target_raw = args.get(0).unwrap();
  let trait_forms = args.iter().skip(1).collect::<Vec<_>>();

  let target_form = preprocess_expr(
    target_raw,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let local_opt = match &target_form {
    Calcit::Local(local) => Some(local.to_owned()),
    _ => None,
  };

  let mut trait_defs: Vec<Arc<CalcitTrait>> = vec![];
  let mut fallback_entry: Option<Arc<CalcitTypeAnnotation>> = None;

  for trait_form in trait_forms.iter() {
    let parsed_entry = CalcitTypeAnnotation::parse_type_annotation_form(trait_form);
    if let Some(traits) = parsed_entry.trait_bounds() {
      trait_defs.extend(traits.iter().cloned());
      continue;
    }

    let resolved = match trait_form {
      Calcit::Symbol { sym, info, .. } => match runner::parse_ns_def(sym) {
        Some((ns_part, def_part)) => lookup_trait_ns_def_for_preprocess(&ns_part, &def_part, ctx.check_warnings, ctx.call_stack)
          .ok()
          .flatten(),
        None => lookup_trait_ns_def_for_preprocess(&info.at_ns, sym, ctx.check_warnings, ctx.call_stack)
          .ok()
          .flatten(),
      },
      Calcit::Import(import) => lookup_trait_ns_def_for_preprocess(&import.ns, &import.def, ctx.check_warnings, ctx.call_stack)
        .ok()
        .flatten(),
      _ => None,
    };

    if let Some(trait_def) = resolved {
      trait_defs.push(trait_def);
    } else if fallback_entry.is_none() {
      let fallback = match trait_form {
        Calcit::Import(import) => Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{}/{}", import.ns, import.def)),
          Arc::new(vec![]),
        )),
        Calcit::Symbol { sym, info, .. } => {
          let qualified = if sym.contains('/') {
            sym.to_owned()
          } else {
            Arc::from(format!("{}/{sym}", info.at_ns))
          };
          Arc::new(CalcitTypeAnnotation::TypeRef(qualified, Arc::new(vec![])))
        }
        _ => parsed_entry,
      };
      fallback_entry = Some(fallback);
    }
  }

  let mut assert_target = target_form;

  if let Some(local) = local_opt {
    let existing_entry = ctx.scope_types.get(&local.sym).cloned().or_else(|| {
      if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        None
      } else {
        Some(local.type_info.clone())
      }
    });

    let is_concrete_non_trait = |ann: &CalcitTypeAnnotation| !is_dynamic_annotation(ann) && !is_trait_annotation(ann);
    let resolved_entry = if let Some(existing) = existing_entry.as_ref().filter(|ann| is_concrete_non_trait(ann)) {
      existing.clone()
    } else if let Some(fallback) = fallback_entry.as_ref().filter(|ann| is_concrete_non_trait(ann)) {
      fallback.clone()
    } else if !trait_defs.is_empty() {
      Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(trait_defs)))
    } else if let Some(fallback) = fallback_entry {
      fallback
    } else {
      crate::calcit::DYNAMIC_TYPE.clone()
    };

    ctx.scope_types.annotate(local.sym.to_owned(), resolved_entry.clone());

    let mut typed_local = local;
    typed_local.type_info = resolved_entry;
    assert_target = Calcit::Local(typed_local);
  }

  let mut assert_expr: Calcit = assert_target;
  for trait_form in trait_forms.iter() {
    let trait_value = preprocess_expr(
      trait_form,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    assert_expr = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAssertTraits), assert_expr, trait_value]);
  }

  Ok(assert_expr)
}
