//! Restricted unions declared with `defunion`.
//!
//! A union value carries no wrapper, so the only way to use one is a `match`
//! with type patterns such as `(String s)`. The match lowers to a chain of
//! runtime kind tests, one per member, the same way `match (data-view x)`
//! does; each branch binds the matched value with the member's type.

use std::sync::Arc;

use super::{
  PreprocessContext, core_import, gen_check_warning_code, generated_call, generated_if, generated_let, generated_path_symbol,
};
use crate::calcit::{
  self, Calcit, CalcitCallKind, CalcitErr, CalcitErrKind, CalcitImport, CalcitList, CalcitLocal, CalcitProc, CalcitTypeAnnotation,
  CalcitUnionDef, ImportInfo,
  union_def::{UnionMember, UnionMemberKind},
};
use crate::program;

/// The checked union behind a type, when it names a `defunion`.
pub(super) fn union_of_type(annotation: &CalcitTypeAnnotation) -> Option<Arc<CalcitUnionDef>> {
  annotation.resolve_to_union()
}

fn union_error(message: String, code: &str, ctx: &PreprocessContext, location: Option<&Calcit>) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    message,
    code,
    ctx.call_stack,
    location.and_then(|node| node.get_location()),
  )
}

/// Check a `defunion` declaration where it is written, so an invalid union is
/// rejected even when no code uses its type yet.
pub(super) fn check_union_declaration(
  head: &Calcit,
  args: &CalcitList,
  file_ns: &str,
  call_stack: &crate::call_stack::CallStackList,
) -> Result<(), CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeUnionNew)) {
    return Ok(());
  }
  if args.is_empty() {
    return Ok(());
  }
  fn unquote(form: &Calcit) -> &Calcit {
    match form {
      Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(calcit::CalcitSyntax::Quote, _))) => {
        items.get(1).unwrap_or(form)
      }
      _ => form,
    }
  }
  fn is_static_member_arg(form: &Calcit) -> bool {
    matches!(
      form,
      Calcit::Nil | Calcit::Unit | Calcit::Bool(_) | Calcit::Number(_) | Calcit::Str(_) | Calcit::Tag(_) | Calcit::Symbol { .. }
    ) || matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(calcit::CalcitSyntax::Quote, _))))
  }
  // The macro passes `(turn-tag name)` or a literal tag, then quoted member forms.
  // When the union name comes from a runtime binding/expression, still validate any
  // statically supplied member forms (#2762).
  let static_name = match args.first().map(unquote) {
    Some(Calcit::Tag(tag)) => Some(tag.ref_str().to_owned()),
    Some(Calcit::Symbol { sym, .. }) => Some(sym.to_string()),
    Some(Calcit::List(items)) => match items.get(1).map(unquote) {
      Some(Calcit::Tag(tag)) => Some(tag.ref_str().to_owned()),
      Some(Calcit::Symbol { sym, .. }) => Some(sym.to_string()),
      _ => None,
    },
    _ => None,
  };
  let mut members = Vec::with_capacity(args.len().saturating_sub(1));
  if static_name.is_none() && args.len() < 3 {
    // Let proc arity checking report `E_ARITY` when a dynamic-name call lacks two members.
    return Ok(());
  }
  let mut all_members_static = true;
  for form in args.iter().skip(1) {
    if is_static_member_arg(form) {
      let member = unquote(form).to_owned();
      super::special_forms::reject_retired_any_type_form(&member, "defunion member", call_stack, member.get_location())?;
      super::special_forms::reject_forbidden_nil_type_form(&member, "defunion member", file_ns, call_stack, member.get_location())?;
      members.push(member);
    } else {
      all_members_static = false;
    }
  }
  let display_name = static_name.as_deref().unwrap_or("<dynamic>");
  let union_def = CalcitUnionDef::new(cirru_edn::EdnTag::from(display_name), members).with_definition_ref(file_ns, display_name);
  let is_external = union_def.is_external_union();
  if is_external {
    super::static_core::check_js_ffi_operation("`defexternal-union`", file_ns, display_name, None, call_stack)?;
    super::js_ffi::validate_js_backend_target("`defexternal-union`", None, file_ns, display_name, call_stack)?;
    if let Some(expected_target) = union_def.effective_external_target() {
      super::js_ffi::validate_js_ffi_target(expected_target, "`defexternal-union`", None, file_ns, display_name, call_stack)?;
    }
  }
  let check_result = if all_members_static {
    union_def.checked_members()
  } else if !union_def.member_forms.is_empty() {
    union_def.checked_partial_members()
  } else {
    return Ok(());
  };
  let error_code = if is_external { "E_JS_FFI_CONTRACT" } else { "E_UNION_CONTRACT" };
  check_result
    .map(|_| ())
    .map_err(|message| CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Type, message, error_code, call_stack, None))
}

/// Whether any branch uses a type pattern `(Name binding)`, i.e. a pattern
/// list whose head is a symbol. Enum patterns always start with a tag.
pub(super) fn has_type_pattern(args: &CalcitList) -> bool {
  args.iter().skip(1).any(|branch| {
    matches!(branch, Calcit::List(pair)
      if matches!(pair.first(), Some(Calcit::List(pattern)) if matches!(pattern.first(), Some(Calcit::Symbol { .. }))))
  })
}

fn definition_ref_node(ns: &Arc<str>, def: &Arc<str>, file_ns: &str, def_name: &str) -> Calcit {
  let info = if ns.as_ref() == file_ns {
    ImportInfo::SameFile {
      at_def: Arc::from(def_name),
    }
  } else {
    ImportInfo::NsReferDef {
      at_ns: Arc::from(file_ns),
      at_def: Arc::from(def_name),
    }
  };
  Calcit::Import(CalcitImport {
    ns: ns.to_owned(),
    def: def.to_owned(),
    info: Arc::new(info),
    def_id: Some(program::ensure_def_id(ns, def).0),
  })
}

/// The runtime test selecting one member. `value` is a Dynamic-typed local,
/// so the tests never observe the union type itself.
fn member_test(member: &UnionMember, value: &Calcit, file_ns: &str, def_name: &str) -> Calcit {
  let predicate_call = |head: Calcit| {
    Calcit::from(CalcitList::executable(
      vec![head, value.to_owned()],
      CalcitCallKind::LoweredUnionPredicate,
    ))
  };
  let proc_test = |proc: CalcitProc| predicate_call(Calcit::Proc(proc));
  let core_predicate_test = |pred: &str| predicate_call(core_import(pred, file_ns));
  match &member.kind {
    UnionMemberKind::Bool => proc_test(CalcitProc::BoolQuestion),
    UnionMemberKind::Number => proc_test(CalcitProc::NumberQuestion),
    UnionMemberKind::String => proc_test(CalcitProc::StringQuestion),
    UnionMemberKind::Tag => proc_test(CalcitProc::TagQuestion),
    UnionMemberKind::Symbol => proc_test(CalcitProc::SymbolQuestion),
    UnionMemberKind::List => proc_test(CalcitProc::ListQuestion),
    UnionMemberKind::Map => proc_test(CalcitProc::MapQuestion),
    UnionMemberKind::Set => proc_test(CalcitProc::SetQuestion),
    UnionMemberKind::Fn => proc_test(CalcitProc::FnQuestion),
    UnionMemberKind::Ref => core_predicate_test("ref?"),
    UnionMemberKind::Buffer => core_predicate_test("buffer?"),
    UnionMemberKind::CirruQuote => core_predicate_test("cirru-quote?"),
    UnionMemberKind::Struct(_) => {
      let (ns, def) = member.definition.as_ref().expect("checked struct member has a definition");
      generated_if(
        proc_test(CalcitProc::StructQuestion),
        generated_call(vec![
          Calcit::Proc(CalcitProc::NativeStructMatches),
          value.to_owned(),
          definition_ref_node(ns, def, file_ns, def_name),
        ]),
        Calcit::Bool(false),
        file_ns,
      )
    }
    UnionMemberKind::Enum(_) => {
      let (ns, def) = member.definition.as_ref().expect("checked enum member has a definition");
      generated_if(
        proc_test(CalcitProc::EnumQuestion),
        generated_call(vec![
          Calcit::Proc(CalcitProc::NativeEquals),
          generated_call(vec![Calcit::Proc(CalcitProc::NativeEnumDefinition), value.to_owned()]),
          generated_call(vec![
            core_import("Option", file_ns),
            Calcit::tag("some"),
            definition_ref_node(ns, def, file_ns, def_name),
          ]),
        ]),
        Calcit::Bool(false),
        file_ns,
      )
    }
    UnionMemberKind::ExternalObject => generated_call(vec![
      Calcit::Proc(CalcitProc::NativeEquals),
      generated_call(vec![Calcit::Proc(CalcitProc::TypeOf), value.to_owned()]),
      Calcit::tag("js-object"),
    ]),
    UnionMemberKind::FfiResource => generated_call(vec![
      core_import("result:ok?", file_ns),
      generated_call(vec![
        Calcit::Syntax(calcit::CalcitSyntax::TryDecodeMapAs, Arc::from(file_ns)),
        value.to_owned(),
        generated_call(vec![
          Calcit::Syntax(calcit::CalcitSyntax::Quote, Arc::from(file_ns)),
          Calcit::Symbol {
            sym: Arc::from("FfiResource"),
            info: Arc::new(calcit::CalcitSymbolInfo {
              at_ns: Arc::from(file_ns),
              at_def: Arc::from(def_name),
            }),
            location: None,
          },
        ]),
      ]),
    ]),
  }
}

fn typed_local(symbol: &Calcit, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
  let Calcit::Symbol { sym, info, location } = symbol else {
    unreachable!("union match local binding must be a symbol");
  };
  Calcit::Local(CalcitLocal {
    idx: CalcitLocal::track_sym(sym),
    sym: sym.to_owned(),
    info: info.to_owned(),
    location: location.to_owned(),
    type_info,
  })
}

fn nominal_pattern_type(name: &str, file_ns: &str) -> CalcitTypeAnnotation {
  let (ns, def) = program::resolve_type_name_in_ns(file_ns, name).unwrap_or_else(|| (Arc::from(calcit::CORE_NS), Arc::from(name)));
  CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]))
}

fn same_nominal_pattern(member: &UnionMember, pattern: &CalcitTypeAnnotation) -> bool {
  match member.kind {
    UnionMemberKind::Struct(_) => pattern
      .resolve_to_struct()
      .zip(member.annotation.resolve_to_struct())
      .is_some_and(|(actual, expected)| actual.same_nominal_definition(&expected)),
    UnionMemberKind::Enum(_) => pattern
      .resolve_to_enum()
      .zip(member.annotation.resolve_to_enum())
      .is_some_and(|(actual, expected)| actual.same_nominal_definition(&expected)),
    UnionMemberKind::ExternalObject => pattern
      .resolve_to_external_object_trait_with_ref()
      .zip(member.annotation.resolve_to_external_object_trait_with_ref())
      .is_some_and(|((actual, _), (expected, _))| CalcitTypeAnnotation::trait_references_match(&actual, &expected)),
    _ => false,
  }
}

/// Lower `match` on a union value. `value_form` is already preprocessed.
pub(super) fn lower_union_match(
  union_def: &CalcitUnionDef,
  value_form: &Calcit,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  phase: &mut super::MacroSourcePhase,
  expected: Option<super::tail_context::Expected>,
) -> Result<Calcit, CalcitErr> {
  let checking = matches!(phase, super::MacroSourcePhase::Check);
  let file_ns = ctx.file_ns;
  let def_name: Arc<str> = ctx
    .call_stack
    .as_list()
    .first()
    .map(|frame| frame.def.to_owned())
    .unwrap_or_else(|| Arc::from(calcit::GENERATED_DEF));
  let union_name = union_def
    .definition_ref()
    .map(|reference| reference.to_string())
    .unwrap_or_else(|| union_def.name.ref_str().to_owned());
  if union_def.is_external_union() {
    return Err(union_error(
      format!(
        "match cannot dispatch on `defexternal-union` {union_name}; `defexternal-union` is an input/passthrough-only JS host union with no runtime tag, so it cannot be taken apart with `match`"
      ),
      "E_JS_FFI_CONTRACT",
      ctx,
      args.first(),
    ));
  }
  let members = union_def
    .checked_members()
    .map_err(|message| union_error(message, "E_UNION_CONTRACT", ctx, args.first()))?;

  // (member index, binding, body)
  let mut arms: Vec<(usize, Option<Calcit>, &Calcit)> = vec![];
  let mut wildcard: Option<&Calcit> = None;
  for (idx, branch) in args.iter().enumerate().skip(1) {
    let Calcit::List(pair) = branch else {
      return Err(union_error(
        format!("match branch expected a 2-element list (pattern body), got: {branch}"),
        "E_MATCH_SHAPE",
        ctx,
        Some(branch),
      ));
    };
    if pair.len() != 2 {
      return Err(union_error(
        format!("match branch expected a 2-element list (pattern body), got: {branch}"),
        "E_MATCH_SHAPE",
        ctx,
        Some(branch),
      ));
    }
    match &pair[0] {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if idx + 1 != args.len() {
          return Err(union_error(
            "match wildcard `_` must be the last branch".to_owned(),
            "E_MATCH_SHAPE",
            ctx,
            Some(&pair[0]),
          ));
        }
        wildcard = Some(&pair[1]);
      }
      Calcit::List(pattern) => {
        let Some(Calcit::Symbol { sym: type_name, .. }) = pattern.first() else {
          return Err(union_error(
            format!(
              "match on union {union_name} takes type patterns such as `(String s)`; tag patterns are for enums, got: {}",
              pair[0]
            ),
            "E_MATCH_SHAPE",
            ctx,
            Some(&pair[0]),
          ));
        };
        // Canonical member names remain valid labels. Other spellings must
        // resolve to the same nominal definition, including constructor aliases.
        let Some(member_index) = members
          .iter()
          .position(|member| member.pattern_name.as_ref() == type_name.as_ref())
          .or_else(|| {
            let pattern_type = nominal_pattern_type(type_name, file_ns);
            members.iter().position(|member| same_nominal_pattern(member, &pattern_type))
          })
        else {
          let names: Vec<&str> = members.iter().map(|member| member.pattern_name.as_ref()).collect();
          return Err(union_error(
            format!(
              "`{type_name}` is not a member of union {union_name}; members are [{}]",
              names.join(", ")
            ),
            "E_MATCH_SHAPE",
            ctx,
            Some(&pair[0]),
          ));
        };
        if arms.iter().any(|(seen, _, _)| *seen == member_index) {
          return Err(union_error(
            format!("duplicate branch for member `{type_name}` of union {union_name}"),
            "E_MATCH_SHAPE",
            ctx,
            Some(&pair[0]),
          ));
        }
        if pattern.len() > 2 {
          return Err(union_error(
            format!("type pattern `{}` binds at most one name", pair[0]),
            "E_MATCH_SHAPE",
            ctx,
            Some(&pair[0]),
          ));
        }
        let binding = match pattern.get(1) {
          None => None,
          Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_" => None,
          Some(symbol @ Calcit::Symbol { .. }) => Some(typed_local(symbol, members[member_index].annotation.to_owned())),
          Some(other) => {
            return Err(union_error(
              format!("type pattern binding must be a symbol, got: {other}"),
              "E_MATCH_SHAPE",
              ctx,
              Some(other),
            ));
          }
        };
        arms.push((member_index, binding, &pair[1]));
      }
      other => {
        return Err(union_error(
          format!("match on union {union_name} takes type patterns such as `(String s)`, got: {other}"),
          "E_MATCH_SHAPE",
          ctx,
          Some(other),
        ));
      }
    }
  }

  let covers_all = arms.len() == members.len();
  if checking && covers_all && wildcard.is_some() {
    gen_check_warning_code(
      format!("[Error] match on union {union_name} names every member, so the `_` branch is unreachable, at {file_ns}/{def_name}"),
      "E_MATCH_SHAPE",
      file_ns,
      ctx.check_warnings,
    );
  }

  let value_sym_symbol = generated_path_symbol("union_v", file_ns, ctx.call_stack)?;
  // The tested value is held as Dynamic so the generated kind tests stay
  // ordinary predicate calls; each branch rebinds it with the member type.
  let value_local = typed_local(&value_sym_symbol, calcit::DYNAMIC_TYPE.clone());
  let scrutinee_local = match value_form {
    Calcit::Local(local) => Some(local),
    _ => None,
  };
  let narrow_scrutinee = |body: Calcit, member_type: &Arc<CalcitTypeAnnotation>, binding: Option<&Calcit>| -> Calcit {
    let Some(scrutinee) = scrutinee_local else {
      return body;
    };
    // When the arm already binds an explicit pattern variable (e.g. `(String s)`),
    // or when the arm mutates (`set!`) or re-matches (`match`) the scrutinee local,
    // keep the original binding's storage identity and declared union type intact.
    if binding.is_some() || body_assigns_or_rematches_symbol(&body, scrutinee.sym.as_ref()) {
      return body;
    }
    let narrowed = Calcit::Local(CalcitLocal {
      idx: scrutinee.idx,
      sym: scrutinee.sym.to_owned(),
      info: scrutinee.info.to_owned(),
      location: scrutinee.location.to_owned(),
      type_info: member_type.to_owned(),
    });
    generated_let(narrowed, value_local.to_owned(), body, file_ns)
  };

  let mut chain = match wildcard {
    Some(body) => {
      let remaining: Vec<usize> = (0..members.len())
        .filter(|index| !arms.iter().any(|(seen, _, _)| seen == index))
        .collect();
      if remaining.len() == 1 {
        narrow_scrutinee(body.to_owned(), &members[remaining[0]].annotation, None)
      } else {
        body.to_owned()
      }
    }
    None if covers_all => generated_call(vec![
      Calcit::Proc(CalcitProc::Raise),
      Calcit::Str(Arc::from(format!("match: value is not a member of union {union_name}"))),
    ]),
    None => {
      let missing: Vec<&str> = members
        .iter()
        .enumerate()
        .filter(|(index, _)| !arms.iter().any(|(seen, _, _)| seen == index))
        .map(|(_, member)| member.pattern_name.as_ref())
        .collect();
      return Err(union_error(
        format!(
          "match on union {union_name} is not exhaustive; add branches for [{}] or a `_` branch",
          missing.join(", ")
        ),
        "E_MATCH_NOT_EXHAUSTIVE",
        ctx,
        args.first(),
      ));
    }
  };
  for (member_index, binding, body) in arms.iter().rev() {
    let body = narrow_scrutinee((*body).to_owned(), &members[*member_index].annotation, binding.as_ref());
    let body = match binding {
      Some(local) => generated_let(local.to_owned(), value_local.to_owned(), body, file_ns),
      None => body,
    };
    let test = member_test(&members[*member_index], &value_local, file_ns, &def_name);
    chain = generated_if(test, body, chain, file_ns);
  }

  let lowered = generated_let(value_local.clone(), value_form.to_owned(), chain, file_ns);
  phase.process_expected(
    &lowered,
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, file_ns, ctx.check_warnings, ctx.call_stack),
    expected,
  )
}

fn body_assigns_or_rematches_symbol(expr: &Calcit, target: &str) -> bool {
  let Calcit::List(items) = expr else {
    return false;
  };
  let is_target = |node: &Calcit| match node {
    Calcit::Symbol { sym, .. } => sym.as_ref() == target,
    Calcit::Local(local) => local.sym.as_ref() == target,
    _ => false,
  };
  let head_is = |name: &str| match items.first() {
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == name,
    Some(Calcit::Import(import)) => import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == name,
    Some(Calcit::Syntax(syntax, _)) => syntax.as_ref() == name,
    _ => false,
  };
  if (head_is("set!") || head_is("match")) && items.get(1).is_some_and(is_target) {
    return true;
  }
  items.iter().any(|item| body_assigns_or_rematches_symbol(item, target))
}

fn named_head(head: &Calcit) -> Option<&str> {
  match head {
    Calcit::Proc(proc) => Some(proc.as_ref()),
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS => Some(def.as_ref()),
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS => Some(info.name.as_ref()),
    _ => None,
  }
}

fn is_type_predicate(name: &str) -> bool {
  matches!(
    name,
    "nil?"
      | "some?"
      | "bool?"
      | "number?"
      | "string?"
      | "tag?"
      | "symbol?"
      | "list?"
      | "map?"
      | "set?"
      | "fn?"
      | "enum?"
      | "struct?"
      | "ref?"
      | "buffer?"
      | "cirru-quote?"
      | "record?"
      | "tuple?"
  )
}

fn is_literal(node: &Calcit) -> bool {
  matches!(
    node,
    Calcit::Nil | Calcit::Bool(_) | Calcit::Number(_) | Calcit::Str(_) | Calcit::Tag(_)
  )
}

/// Reject the uses a union value does not support: type predicates, equality
/// against literals and implicit stringification. None of these narrow a
/// union, so each points to `match` instead.
pub(super) fn reject_union_value_use(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &super::ScopeTypes,
  call_stack: &crate::call_stack::CallStackList,
) -> Result<(), CalcitErr> {
  let Some(name) = named_head(head) else {
    return Ok(());
  };
  let union_arg = || {
    args.iter().find_map(|arg| {
      let annotation = super::resolve_type_value(arg, scope_types)?;
      let union_def = annotation.resolve_to_union()?;
      Some((arg, union_def))
    })
  };
  let error = |arg: &Calcit, message: String, code: &str| {
    Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      code,
      call_stack,
      arg.get_location().or_else(|| head.get_location()),
    ))
  };
  if is_type_predicate(name) {
    if let Some((arg, union_def)) = union_arg() {
      if union_def.is_external_union() {
        return error(
          arg,
          format!(
            "`{name}` cannot inspect a value of `defexternal-union` {}; `defexternal-union` is an input/passthrough-only JS host union",
            union_def.name
          ),
          "E_JS_FFI_CONTRACT",
        );
      }
      return error(
        arg,
        format!(
          "`{name}` on a value of union {} does not narrow it; take the union apart with `match` type patterns such as `(String s)`",
          union_def.name
        ),
        "E_UNION_CONTRACT",
      );
    }
  } else if matches!(name, "=" | "&=" | "not=" | "identical?") {
    if args.iter().any(is_literal)
      && let Some((arg, union_def)) = union_arg()
    {
      if union_def.is_external_union() {
        return error(
          arg,
          format!(
            "`{name}` cannot compare a value of `defexternal-union` {} with a literal; `defexternal-union` is an input/passthrough-only JS host union",
            union_def.name
          ),
          "E_JS_FFI_CONTRACT",
        );
      }
      return error(
        arg,
        format!(
          "`{name}` compares a value of union {} with a literal; take the union apart with `match` first and compare the member value",
          union_def.name
        ),
        "E_UNION_CONTRACT",
      );
    }
  } else if matches!(name, "str" | "&turn-string" | "turn-string")
    && let Some((arg, union_def)) = union_arg()
  {
    if union_def.is_external_union() {
      return error(
        arg,
        format!(
          "`{name}` does not accept a value of `defexternal-union` {}; `defexternal-union` is an input/passthrough-only JS host union",
          union_def.name
        ),
        "E_JS_FFI_CONTRACT",
      );
    }
    return error(
      arg,
      format!(
        "`{name}` does not accept a value of union {}; take it apart with `match` and convert the member value",
        union_def.name
      ),
      "E_UNION_CONTRACT",
    );
  }
  Ok(())
}

/// A union has no methods or fields of its own; only its members do.
pub(super) fn reject_union_method_receiver(
  method_name: &str,
  receiver: &Calcit,
  scope_types: &super::ScopeTypes,
  call_stack: &crate::call_stack::CallStackList,
) -> Result<(), CalcitErr> {
  let Some(union_def) = super::resolve_type_value(receiver, scope_types).and_then(|annotation| annotation.resolve_to_union()) else {
    return Ok(());
  };
  if union_def.is_external_union() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "`.{method_name}` cannot be called on a value of `defexternal-union` {}; `defexternal-union` is an input/passthrough-only JS host union",
        union_def.name
      ),
      "E_JS_FFI_CONTRACT",
      call_stack,
      receiver.get_location(),
    ));
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`.{method_name}` is called on a value of union {}, which has no methods or fields; take it apart with `match` type patterns first",
      union_def.name
    ),
    "E_UNION_CONTRACT",
    call_stack,
    receiver.get_location(),
  ))
}

fn find_inline_union(annotation: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match annotation {
    T::TypeRef(name, args) => {
      let name = name.trim_start_matches('\'');
      matches!(name, "Union" | "calcit.core/Union") || args.iter().any(|arg| find_inline_union(arg))
    }
    T::List(inner) | T::Set(inner) | T::Ref(inner, _) | T::Nullable(inner) | T::Variadic(inner) => find_inline_union(inner),
    T::Map(key, value) => find_inline_union(key) || find_inline_union(value),
    T::Struct(_, args) | T::Enum(_, args) | T::Tuple(args) => args.iter().any(|arg| find_inline_union(arg)),
    T::Fn(signature) => {
      signature.arg_types.iter().any(|arg| find_inline_union(arg))
        || signature.rest_type.as_ref().is_some_and(|rest| find_inline_union(rest))
        || find_inline_union(&signature.return_type)
    }
    _ => false,
  }
}

/// Validate any `defexternal-union` referenced in a type annotation (schema,
/// `fn-type`, `assert-type`, etc.), ensuring invalid members, cross-target
/// mixing, or non-JS entry targets are rejected even when the union definition
/// itself is only referenced as a type.
pub(super) fn validate_external_union_annotations(
  owner: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
  file_ns: &str,
  call_stack: &crate::call_stack::CallStackList,
  location: Option<calcit::NodeLocation>,
) -> Result<(), CalcitErr> {
  fn walk(
    ty: &CalcitTypeAnnotation,
    owner: &str,
    file_ns: &str,
    call_stack: &crate::call_stack::CallStackList,
    location: &Option<calcit::NodeLocation>,
    visited: &mut std::collections::HashSet<Arc<str>>,
  ) -> Result<(), CalcitErr> {
    use CalcitTypeAnnotation as T;
    match ty {
      T::Union(u) if u.is_external_union() => check_external_union_contract(u, owner, file_ns, call_stack, location.clone()),
      T::TypeRef(name, args) => {
        if args.is_empty() && visited.insert(name.clone()) {
          let qualified = super::resolve_namespace_type_refs_for_body(Arc::new(ty.clone()), file_ns);
          if let Some(u) = qualified.resolve_to_union()
            && u.is_external_union()
          {
            check_external_union_contract(&u, owner, file_ns, call_stack, location.clone())?;
          }
        }
        for arg in args.iter() {
          walk(arg, owner, file_ns, call_stack, location, visited)?;
        }
        Ok(())
      }
      T::List(inner)
      | T::Set(inner)
      | T::Ref(inner, _)
      | T::Nullable(inner)
      | T::JsPromise(inner)
      | T::Variadic(inner)
      | T::BufList(inner) => walk(inner, owner, file_ns, call_stack, location, visited),
      T::Map(k, v) => {
        walk(k, owner, file_ns, call_stack, location, visited)?;
        walk(v, owner, file_ns, call_stack, location, visited)
      }
      T::Struct(_, args) | T::Enum(_, args) | T::Tuple(args) => {
        for arg in args.iter() {
          walk(arg, owner, file_ns, call_stack, location, visited)?;
        }
        Ok(())
      }
      T::Fn(sig) => {
        for arg in sig.arg_types.iter() {
          walk(arg, owner, file_ns, call_stack, location, visited)?;
        }
        if let Some(rest) = sig.rest_type.as_ref() {
          walk(rest, owner, file_ns, call_stack, location, visited)?;
        }
        walk(&sig.return_type, owner, file_ns, call_stack, location, visited)
      }
      _ => Ok(()),
    }
  }

  fn check_external_union_contract(
    union_def: &CalcitUnionDef,
    owner: &str,
    file_ns: &str,
    call_stack: &crate::call_stack::CallStackList,
    location: Option<calcit::NodeLocation>,
  ) -> Result<(), CalcitErr> {
    super::static_core::check_js_ffi_operation("`defexternal-union`", file_ns, owner, location.clone(), call_stack)?;
    super::js_ffi::validate_js_backend_target("`defexternal-union`", location.clone(), file_ns, owner, call_stack)?;
    if let Some(expected_target) = union_def.effective_external_target() {
      super::js_ffi::validate_js_ffi_target(expected_target, "`defexternal-union`", location.clone(), file_ns, owner, call_stack)?;
    }
    union_def.checked_members().map(|_| ()).map_err(|message| {
      CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Type, message, "E_JS_FFI_CONTRACT", call_stack, location)
    })
  }

  let mut visited = std::collections::HashSet::new();
  walk(annotation.as_ref(), owner, file_ns, call_stack, &location, &mut visited)
}

/// Unions are only written as named `defunion` definitions.
pub(super) fn reject_inline_union_schema(
  ns: &str,
  def_name: &str,
  schema: &CalcitTypeAnnotation,
  call_stack: &crate::call_stack::CallStackList,
  location: Option<calcit::NodeLocation>,
) -> Result<(), CalcitErr> {
  if !find_inline_union(schema) {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "{ns}/{def_name} writes an inline `Union` in its schema; declare the union with `defunion Name MemberA MemberB` and refer to it by name"
    ),
    "E_UNION_CONTRACT",
    call_stack,
    location,
  ))
}

#[cfg(test)]
mod tests {
  use super::super::LocatedWarning;
  use crate::{Calcit, builtins, call_stack::CallStackList, program, runner, snapshot};
  use std::{
    cell::RefCell,
    collections::HashSet,
    sync::{
      Arc,
      atomic::{AtomicUsize, Ordering},
    },
  };

  #[test]
  fn union_ffi_resource_runtime_match_preserves_lease_and_rejects_plain_anyref() {
    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
      RELEASES.fetch_add(1, Ordering::SeqCst);
      0
    }

    std::thread::Builder::new()
      .stack_size(32 * 1024 * 1024)
      .spawn(|| {
        let _prog_lock = program::lock_program_test_state();
        builtins::effects::init_effects_states();

        let app_ns = "tests.union_ffi_runtime";
        let app_code = r#"
ns tests.union_ffi_runtime

defunion PatternHandle String FfiResource

defn handle-kind (p)
  fn-type $ Fn PatternHandle (-> String)
  match p
    (FfiResource _h) |ffi
    (String s) (str |str: s)

defn decode-it (raw)
  fn-type $ Fn Dynamic (-> (Result PatternHandle String))
  try-decode-map-as raw PatternHandle

defn pass-string ()
  fn-type $ Fn (-> String)
  handle-kind |abc

defn main! ()
  fn-type $ Fn (-> String)
  pass-string
"#;
        let mut snap = crate::load_core_snapshot().expect("embedded core");
        snap.files.insert(
          app_ns.to_owned(),
          snapshot::create_file_from_snippet(app_code).expect("app snippet parses"),
        );
        runner::preprocess::set_project_namespaces(&HashSet::from([app_ns.to_owned()]));
        {
          let mut prgm = program::PROGRAM_CODE_DATA.write().expect("program lock");
          *prgm = program::extract_program_data(&snap).expect("extract program");
        }
        program::clear_runtime_caches_for_reload(app_ns.into(), app_ns.into(), true).expect("clear caches");

        let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
        for def in ["main!", "handle-kind", "decode-it"] {
          runner::preprocess::ensure_ns_def_compiled(app_ns, def, &warnings, &CallStackList::default())
            .expect("compile PatternHandle definitions");
        }
        assert!(warnings.borrow().is_empty(), "unexpected warnings: {:?}", warnings.borrow());

        let main_fn = runner::evaluate_symbol_from_program("main!", app_ns, None, &CallStackList::default()).expect("main! evaluates");
        let Calcit::Fn { info: main_info, .. } = main_fn else {
          panic!("expected fn for main!, got {main_fn:?}");
        };
        let str_res = runner::run_fn(&[], &main_info, &CallStackList::default()).expect("main! runs cleanly");
        assert_eq!(str_res, Calcit::Str(Arc::from("str:abc")));

        let handle_fn = runner::evaluate_symbol_from_program("handle-kind", app_ns, None, &CallStackList::default())
          .expect("handle-kind symbol resolves");
        let Calcit::Fn { info: handle_info, .. } = handle_fn else {
          panic!("expected fn, got {handle_fn:?}");
        };
        let decode_fn = runner::evaluate_symbol_from_program("decode-it", app_ns, None, &CallStackList::default())
          .expect("decode-it symbol resolves");
        let Calcit::Fn { info: decode_info, .. } = decode_fn else {
          panic!("expected fn, got {decode_fn:?}");
        };

        let before = RELEASES.load(Ordering::SeqCst);
        {
          let resource = Calcit::AnyRef(
            crate::wasm::ffi_abi::new_test_resource_anyref("regex_runtime_lib", 41, 3, release_stub).expect("create test resource"),
          );
          let out = runner::run_fn(std::slice::from_ref(&resource), &handle_info, &CallStackList::default())
            .expect("handle-kind accepts genuine FfiResource");
          assert_eq!(out, Calcit::Str(Arc::from("ffi")));

          let ok_res =
            runner::run_fn(&[resource], &decode_info, &CallStackList::default()).expect("decode-it accepts genuine FfiResource");
          assert!(
            matches!(&ok_res, Calcit::Enum(e) if matches!(e.tag.as_ref(), Calcit::Tag(t) if t.ref_str() == "ok")),
            "expected :ok for genuine resource, got {ok_res:?}"
          );

          let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(123usize));
          let forged =
            runner::run_fn(&[plain_anyref], &decode_info, &CallStackList::default()).expect("decode-it runs on plain AnyRef");
          assert!(
            matches!(&forged, Calcit::Enum(e) if matches!(e.tag.as_ref(), Calcit::Tag(t) if t.ref_str() == "err")),
            "plain AnyRef must not decode as PatternHandle: {forged:?}"
          );
        }
        assert_eq!(
          RELEASES.load(Ordering::SeqCst),
          before + 1,
          "dropping final FfiResource lease must release once"
        );
      })
      .expect("spawn union ffi test thread")
      .join()
      .expect("union ffi test thread panicked");
  }
}
