use super::super::*;

pub(in super::super) fn macro_syntax_contract_label(contract: &MacroSyntaxType) -> String {
  match contract {
    MacroSyntaxType::Syntax => "Syntax".to_owned(),
    MacroSyntaxType::SyntaxSymbol => "SyntaxSymbol".to_owned(),
    MacroSyntaxType::SyntaxList => "SyntaxList".to_owned(),
    MacroSyntaxType::Expr(semantic) => format!("Expr<{}>", semantic.to_brief_string()),
  }
}

pub(in super::super) fn macro_input_contract(signature: &MacroSignature, idx: usize) -> Option<&MacroSyntaxType> {
  if idx < signature.required_inputs.len() {
    signature.required_inputs.get(idx)
  } else if idx < signature.required_inputs.len() + signature.optional_inputs.len() {
    signature.optional_inputs.get(idx - signature.required_inputs.len())
  } else {
    signature.rest_input.as_ref()
  }
}

/// Core condition macros expand into `if`, where `check_if_condition_is_bool`
/// produces uniform condition-specific errors without aborting on the first operand.
pub(in super::super) fn core_condition_macro_defers_bool_input(def_ns: &str, macro_name: &str) -> bool {
  (def_ns == calcit::CORE_NS
    && matches!(
      macro_name,
      "and" | "or" | "when" | "when-not" | "if-not" | "assert" | "&assert-then"
    ))
    || (def_ns == "calcit.test" && macro_name == "is")
}

/// Whether `signature`'s variadic `:rest (Expr T)` slot represents a sequential
/// expression block whose final expression determines `T` (such as `do`), rather
/// than requiring every non-tail side-effect expression to share `T`.
pub(in super::super) fn is_tail_polymorphic_rest_input(signature: &MacroSignature) -> bool {
  let Some(MacroSyntaxType::Expr(rest_expected)) = &signature.rest_input else {
    return false;
  };
  let CalcitTypeAnnotation::TypeVar(rest_var) = rest_expected.as_ref() else {
    return false;
  };
  if !signature.generics.contains(rest_var) {
    return false;
  }
  let used_in_fixed_inputs = signature
    .required_inputs
    .iter()
    .chain(signature.optional_inputs.iter())
    .any(|contract| match contract {
      MacroSyntaxType::Expr(semantic) => {
        semantic.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(v) if v == rest_var))
      }
      MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => false,
    });
  if used_in_fixed_inputs {
    return false;
  }
  match &signature.expansion {
    MacroExpansionType::Expr(expansion) => {
      matches!(expansion.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v == rest_var)
    }
    MacroExpansionType::Definition(_) | MacroExpansionType::Dynamic | MacroExpansionType::Declarations => false,
  }
}

fn normalize_pre_expansion_macro_expr_type(annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match annotation.as_ref() {
    CalcitTypeAnnotation::Custom(custom) => match custom.as_ref() {
      Calcit::Impl(_) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("impl")))),
      Calcit::Trait(_) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))),
      _ => annotation,
    },
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(normalize_pre_expansion_macro_expr_type(inner.clone()))),
    _ => annotation,
  }
}

fn macro_display_name(def_ns: &str, macro_name: &str) -> String {
  if def_ns.is_empty() || def_ns == calcit::CORE_NS {
    macro_name.to_owned()
  } else {
    format!("{def_ns}/{macro_name}")
  }
}

/// Fail fast at the macro call site if raw argument count cannot bind `info.args`,
/// even when a synthetic or wide `MacroSignature` allowed the call through.
pub(in super::super) fn validate_macro_args_arity(
  def_ns: &str,
  macro_name: &str,
  param_labels: &[calcit::CalcitArgLabel],
  args: &CalcitList,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let mut required = 0usize;
  let mut has_rest = false;
  for label in param_labels {
    match label {
      calcit::CalcitArgLabel::RestMark => {
        has_rest = true;
        break;
      }
      calcit::CalcitArgLabel::Idx(_) => required += 1,
    }
  }
  if args.len() < required || (!has_rest && args.len() > required) {
    let expected = if has_rest {
      format!("at least {required}")
    } else {
      required.to_string()
    };
    let display_name = macro_display_name(def_ns, macro_name);
    let mut error = CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!(
        "macro input-syntax violation in `{display_name}`: expected {expected} argument(s), got {}",
        args.len()
      ),
      "E_MACRO_INPUT_ARITY",
      call_stack,
      call_location,
    );
    error.hint = Some(
      format!("Check the argument count of macro `{display_name}` against its `defmacro` parameter list and `Macro` signature.")
        .into_boxed_str(),
    );
    return Err(error);
  }
  Ok(())
}

pub(in super::super) fn validate_macro_call_inputs(
  def_ns: &str,
  macro_name: &str,
  signature: &MacroSignature,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>, CalcitErr> {
  let mut bindings = HashMap::new();
  let display_name = macro_display_name(def_ns, macro_name);
  let min = signature.required_inputs.len();
  let max = signature.required_inputs.len() + signature.optional_inputs.len();
  if args.len() < min || (signature.rest_input.is_none() && args.len() > max) {
    let expected = if signature.rest_input.is_some() {
      format!("at least {min}")
    } else if min == max {
      min.to_string()
    } else {
      format!("{min}..={max}")
    };
    let mut error = CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Arity,
      format!(
        "macro input-syntax violation in `{display_name}`: expected {expected} argument(s), got {}",
        args.len()
      ),
      "E_MACRO_INPUT_ARITY",
      call_stack,
      call_location,
    );
    error.hint = Some(format!("Check the argument count of macro `{display_name}` against its `Macro` signature.").into_boxed_str());
    return Err(error);
  }
  let tail_polymorphic_rest = is_tail_polymorphic_rest_input(signature);
  for (idx, arg) in args.iter().enumerate() {
    let Some(contract) = macro_input_contract(signature, idx) else {
      continue;
    };
    let shape_matches = match contract {
      MacroSyntaxType::Syntax | MacroSyntaxType::Expr(_) => true,
      MacroSyntaxType::SyntaxSymbol => matches!(arg, Calcit::Symbol { .. }),
      MacroSyntaxType::SyntaxList => matches!(arg, Calcit::List(_)),
    };
    if !shape_matches {
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "macro input-syntax violation in `{display_name}` at argument {}: expected {}, got {}",
          idx + 1,
          macro_syntax_contract_label(contract),
          brief_type_of_value(arg)
        ),
        "E_MACRO_INPUT_SYNTAX",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      );
      error.hint = Some(
        format!(
          "Macro `{display_name}` requires {} at argument {} (declared in its `Macro` signature).",
          macro_syntax_contract_label(contract),
          idx + 1
        )
        .into_boxed_str(),
      );
      return Err(error);
    }
    if tail_polymorphic_rest && idx >= max && (idx + 1 < args.len() || args.iter().any(type_checking::may_rebind_local)) {
      continue;
    }
    if let MacroSyntaxType::Expr(expected) = contract
      && !(matches!(expected.as_ref(), CalcitTypeAnnotation::Bool) && core_condition_macro_defers_bool_input(def_ns, macro_name))
      && let Some(actual) = infer_type_from_expr(arg, scope_types).map(normalize_pre_expansion_macro_expr_type)
      && !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
    {
      let mut error = CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "macro input-syntax violation in `{display_name}` at argument {}: expression expects semantic type `{}`, got `{}`",
          idx + 1,
          expected.to_brief_string(),
          actual.to_brief_string()
        ),
        "E_MACRO_INPUT_EXPR_TYPE",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      );
      error.hint = Some(
        format!(
          "Pass an expression of type `{}` to argument {} of macro `{display_name}`.",
          expected.to_brief_string(),
          idx + 1
        )
        .into_boxed_str(),
      );
      return Err(error);
    }
  }
  Ok(bindings)
}

pub(in super::super) fn is_definition_syntax(code: &Calcit) -> bool {
  let Calcit::List(xs) = code else { return false };
  match xs.first() {
    Some(Calcit::Syntax(head, _)) => matches!(
      head,
      CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport
    ),
    Some(Calcit::Symbol { sym, .. }) => matches!(
      sym.as_ref(),
      "defn" | "defmacro" | "defstruct" | "defenum" | "deftrait" | "defimpl" | "defwasm-export" | "defwasm-import"
    ),
    _ => false,
  }
}

pub(in super::super) fn validate_macro_expansion_result(
  macro_name: &str,
  signature: &MacroSignature,
  expansion: (&Calcit, &Calcit),
  scope_types: &ScopeTypes,
  mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let (raw_expansion, processed) = expansion;
  match &signature.expansion {
    MacroExpansionType::Dynamic => Ok(()),
    MacroExpansionType::Declarations => {
      let valid = is_definition_syntax(raw_expansion)
        || matches!(raw_expansion, Calcit::List(xs) if xs.first().is_some_and(|head| matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "do")) && xs.iter().skip(1).all(is_definition_syntax));
      if valid {
        Ok(())
      } else {
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!("macro expansion-result violation in `{macro_name}`: expected Declarations, got `{raw_expansion}`"),
          "E_MACRO_EXPANSION_DECLARATIONS",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ))
      }
    }
    MacroExpansionType::Definition(expected) => {
      if !is_definition_syntax(raw_expansion) {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected Definition<{}>",
            expected.to_brief_string()
          ),
          "E_MACRO_EXPANSION_DEFINITION",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ));
      }
      if let Some(actual) = resolve_type_value(processed, scope_types)
        && !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
        && !actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
      {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected definition type `{}`, got `{}`",
            expected.to_brief_string(),
            actual.to_brief_string()
          ),
          "E_MACRO_EXPANSION_DEFINITION_TYPE",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ));
      }
      Ok(())
    }
    MacroExpansionType::Expr(expected) => {
      let Some(actual) = resolve_type_value(processed, scope_types) else {
        return Ok(());
      };
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
        || actual.as_ref().compatible_with_bindings(expected.as_ref(), &mut bindings)
      {
        Ok(())
      } else {
        let rendered_expected = expected.substitute_type_vars(&bindings);
        Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "macro expansion-result violation in `{macro_name}`: expected Expr<{}>, got `{}`",
            rendered_expected.to_brief_string(),
            actual.to_brief_string()
          ),
          "E_MACRO_EXPANSION_EXPR_TYPE",
          call_stack,
          raw_expansion.get_location().or(call_location),
        ))
      }
    }
  }
}
