use super::super::*;

pub(crate) fn gen_check_warning_code(
  message: String,
  code: &'static str,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let loc = NodeLocation::new(Arc::from(file_ns), Arc::from(GENERATED_DEF), Arc::from(vec![]));
  gen_check_warning_with_location_code(message, code, loc, check_warnings);
}

pub(crate) fn gen_check_warning_code_at(
  message: String,
  code: &'static str,
  file_ns: &str,
  location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if let Some(location) = location {
    gen_check_warning_with_location_code(message, code, location, check_warnings);
  } else {
    gen_check_warning_code(message, code, file_ns, check_warnings);
  }
}

pub(crate) fn gen_check_warning_code_at_with_types(
  message: String,
  code: &'static str,
  file_ns: &str,
  location: Option<NodeLocation>,
  expected: String,
  actual: String,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  gen_check_warning_code_at_with_types_and_hint(message, code, file_ns, location, expected, actual, None, check_warnings);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn gen_check_warning_code_at_with_types_and_hint(
  message: String,
  code: &'static str,
  file_ns: &str,
  location: Option<NodeLocation>,
  expected: String,
  actual: String,
  hint: Option<String>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let location = location.unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(GENERATED_DEF), Arc::from(vec![])));
  check_warnings.borrow_mut().push(LocatedWarning::new_with_types_and_hint(
    message,
    location,
    Some(code.to_owned()),
    expected,
    actual,
    hint,
  ));
}

/// Check an explicit refer target without compiling it or changing builtin precedence.
pub(in super::super) fn warn_on_invalid_builtin_import(
  proc: CalcitProc,
  file_ns: &str,
  location: impl FnOnce() -> NodeLocation,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let name = proc.as_ref();
  if file_ns != calcit::CORE_NS
    && let Some(target_ns) = program::lookup_def_target_in_import(file_ns, name)
    && target_ns.as_ref() != calcit::CORE_NS
    && !target_ns.starts_with('|')
    && !target_ns.starts_with('"')
    && !program::has_def_code(&target_ns, name)
    && !is_registered_proc(&format!("{target_ns}/{name}"))
  {
    gen_check_warning_with_location_code(
      format!(
        "[Error] import `{target_ns}/{name}` does not exist; bare `{name}` resolves to builtin `calcit.core/{name}` before imports. Remove the stale import or correct its target; use a qualified reference when the module implementation is intended"
      ),
      "E_PREPROCESS",
      location(),
      check_warnings,
    );
  }
}

pub(in super::super) fn gen_check_warning_with_location_code(
  message: String,
  code: &'static str,
  location: NodeLocation,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let mut warnings = check_warnings.borrow_mut();
  warnings.push(LocatedWarning::new_with_detail(message, location, Some(code.to_string()), None));
}

pub(in super::super) fn derive_call_expr_location(head: &Calcit) -> Option<NodeLocation> {
  let location = head.get_location()?;
  let mut parent_coord = (*location.coord).clone();
  parent_coord.pop();
  Some(NodeLocation::new(location.ns.clone(), location.def, Arc::from(parent_coord)))
}

pub(in super::super) fn derive_list_call_expr_location(items: &CalcitList) -> Option<NodeLocation> {
  let head = items.first()?;
  if matches!(head, Calcit::Method(..)) {
    let receiver = items.get(1)?;
    let location = receiver.get_location().or_else(|| match receiver {
      Calcit::List(call) => derive_list_call_expr_location(call),
      _ => None,
    })?;
    let mut coord = (*location.coord).clone();
    coord.pop();
    return Some(NodeLocation::new(location.ns, location.def, Arc::from(coord)));
  }
  let location = head.get_location()?;
  // Reader-expanded calls share the original leaf coordinate for head and
  // operand. Unlike ordinary calls, their source expression is not a parent.
  if items.len() == 2
    && matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deref")
    && items
      .get(1)
      .and_then(Calcit::get_location)
      .is_some_and(|operand| operand == location)
  {
    Some(location)
  } else {
    derive_call_expr_location(head)
  }
}

/// Check recur calls against the arity and parameter types of their lexical function.
pub(in super::super) fn check_recur_args_in_expr(
  expr: &Calcit,
  expected_arity: usize,
  expected_types: &[Arc<CalcitTypeAnnotation>],
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  match expr {
    Calcit::Recur(args) => {
      // Runtime recur value (from macro expansion)
      let actual_arity = args.len();
      if actual_arity != expected_arity {
        let location = expr
          .get_location()
          .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
        gen_check_warning_with_location_code(
          format!("[Error] recur expects {expected_arity} args but got {actual_arity} in {file_ns}/{def_name}"),
          "E_ARITY",
          location,
          check_warnings,
        );
      } else {
        let source_location = find_calcit_location_matching(expr, |location| location.def.as_ref() != GENERATED_DEF);
        check_recur_arg_types(
          args,
          expected_types,
          scope_types,
          file_ns,
          def_name,
          source_location,
          check_warnings,
        );
      }
      // Also check nested expressions in recur arguments
      for arg in args {
        check_recur_args_in_expr(arg, expected_arity, expected_types, scope_types, file_ns, def_name, check_warnings);
      }
    }
    Calcit::List(xs) => {
      if xs.is_empty() {
        return;
      }
      if let Some(Calcit::Syntax(s, _)) = xs.first()
        && (s == &CalcitSyntax::Quote || s == &CalcitSyntax::Quasiquote)
      {
        // Do not inspect quoted data for recur arity.
        return;
      }
      // Check if this is a recur call: (recur arg1 arg2 ...)
      if let Some(Calcit::Proc(CalcitProc::Recur)) = xs.first() {
        // This is a recur call in preprocessed form
        let actual_arity = xs.len() - 1; // Subtract 1 for the recur proc itself
        if actual_arity != expected_arity {
          let location = expr
            .get_location()
            .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
          gen_check_warning_with_location_code(
            format!("[Error] recur expects {expected_arity} args but got {actual_arity} in {file_ns}/{def_name}"),
            "E_ARITY",
            location,
            check_warnings,
          );
        } else {
          let call_args = xs.iter().skip(1).cloned().collect::<Vec<_>>();
          let source_location = find_calcit_location_matching(expr, |location| location.def.as_ref() != GENERATED_DEF);
          check_recur_arg_types(
            &call_args,
            expected_types,
            scope_types,
            file_ns,
            def_name,
            source_location,
            check_warnings,
          );
        }
      } else if let Some(Calcit::Syntax(s, _)) = xs.first()
        && (s == &CalcitSyntax::Defn
          || s == &CalcitSyntax::Defmacro
          || s == &CalcitSyntax::DefWasmExport
          || s == &CalcitSyntax::DefWasmImport)
      {
        // This is a separate function scope. It will be checked by its own preprocess_defn call.
        return;
      }
      // Recurse into all list items
      for item in xs.iter() {
        check_recur_args_in_expr(item, expected_arity, expected_types, scope_types, file_ns, def_name, check_warnings);
      }
    }
    Calcit::Fn { info, .. } => {
      // Check recur inside nested lambda functions with their own arity
      // Get the arity of this nested function
      let nested_arity = match &*info.args {
        CalcitFnArgs::Args(args) => args.len(),
        CalcitFnArgs::MarkedArgs(args) => {
          // Count actual parameters, excluding & markers
          args.iter().filter(|a| !matches!(a, CalcitArgLabel::RestMark)).count()
        }
      };
      // Check body with nested function's arity
      for body_expr in &info.body {
        check_recur_args_in_expr(
          body_expr,
          nested_arity,
          &info.arg_types,
          scope_types,
          file_ns,
          def_name,
          check_warnings,
        );
      }
    }
    _ => {
      // For other types, we don't need to recurse into them
      // because recur can only appear in certain contexts
    }
  }
}

/// Warn about `recur` uses outside tail position of the enclosing function body.
pub(in super::super) fn check_recur_tail_position(
  body: &[Calcit],
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  for form in recur_tail::non_tail_recur_forms(body) {
    let location = form
      .get_location()
      .unwrap_or_else(|| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])));
    gen_check_warning_with_location_code(
      format!(
        "[Error] recur must be called directly in tail position of the function body, otherwise its value would leak as data or be dropped in {file_ns}/{def_name}\n[警告] recur 必须在函数体的尾部位置直接调用, 否则其结果会作为普通数据泄漏或被丢弃: {file_ns}/{def_name}"
      ),
      "E_SYNTAX",
      location,
      check_warnings,
    );
  }
}
