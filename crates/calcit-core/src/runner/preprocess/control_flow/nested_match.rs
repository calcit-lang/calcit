//! Desugaring pass for nested `match` patterns and `:when` guards.
//!
//! Compiles pattern matrices containing nested enum, tuple, nominal struct,
//! literal sub-patterns, or 3-element `(pattern (:when guard) body)` arms into
//! standard 1-level `CalcitSyntax::Match`, `&let`, `if`, `&list:nth`, and
//! struct field access (`(:field value)`).
//!
//! Simple 1-level `match` forms bypass this pass via a fast path with zero
//! overhead and zero behavioral change.

use super::*;

#[derive(Clone, Debug)]
enum Pattern {
  Wildcard,
  Var(Calcit),
  Literal(Calcit),
  Enum { tag: EdnTag, subpats: Vec<Pattern> },
  Tuple(Vec<Pattern>),
  Struct { name: Arc<str>, fields: Vec<(EdnTag, Pattern)> },
}

impl Pattern {
  fn is_irrefutable_leaf(&self) -> bool {
    matches!(self, Pattern::Wildcard | Pattern::Var(_))
  }
}

#[derive(Clone)]
struct Arm {
  pats: Vec<Pattern>,
  extra_bindings: Vec<(Calcit, Calcit)>,
  guard: Option<Calcit>,
  body: Calcit,
}

fn is_when_clause(node: &Calcit) -> bool {
  matches!(
    node,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "when")
  )
}

fn is_literal_node(node: &Calcit) -> bool {
  matches!(
    node,
    Calcit::Number(_) | Calcit::Str(_) | Calcit::Bool(_) | Calcit::Nil | Calcit::Tag(_)
  )
}

fn is_struct_pattern_list(items: &CalcitList) -> bool {
  matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() != "&tuple")
    && items.len() >= 2
    && matches!(items.get(1), Some(Calcit::Tag(_)))
}

fn is_tuple_pattern_list(items: &CalcitList) -> bool {
  matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "&tuple")
}

fn pattern_needs_desugaring(pattern: &Calcit) -> bool {
  let Calcit::List(items) = pattern else {
    return false;
  };
  let Some(head) = items.first() else {
    return false;
  };
  match head {
    Calcit::Tag(_) => items.iter().skip(1).any(|sub| !matches!(sub, Calcit::Symbol { .. })),
    Calcit::Symbol { .. } => is_tuple_pattern_list(items) || is_struct_pattern_list(items),
    _ => false,
  }
}

fn needs_nested_match_desugaring(args: &CalcitList) -> bool {
  if args.len() < 2 {
    return false;
  }
  if args.len() == 3 && matches!(args.get(1), Some(Calcit::EnumDef(_))) {
    return false;
  }
  args.iter().skip(1).any(|branch| {
    let Calcit::List(items) = branch else {
      return false;
    };
    match items.len() {
      2 => pattern_needs_desugaring(&items[0]),
      3 => is_when_clause(&items[1]),
      _ => false,
    }
  })
}

fn parse_pattern(node: &Calcit, call_stack: &CallStackList) -> Result<Pattern, CalcitErr> {
  match node {
    Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => Ok(Pattern::Wildcard),
    Calcit::Symbol { .. } => Ok(Pattern::Var(node.to_owned())),
    lit if is_literal_node(lit) => Ok(Pattern::Literal(lit.to_owned())),
    Calcit::List(items) if !items.is_empty() => match &items[0] {
      Calcit::Tag(tag) => {
        let mut subpats = Vec::with_capacity(items.len() - 1);
        for sub in items.iter().skip(1) {
          subpats.push(parse_pattern(sub, call_stack)?);
        }
        Ok(Pattern::Enum {
          tag: tag.to_owned(),
          subpats,
        })
      }
      Calcit::Symbol { sym, .. } if sym.as_ref() == "&tuple" => {
        let mut subpats = Vec::with_capacity(items.len() - 1);
        for sub in items.iter().skip(1) {
          subpats.push(parse_pattern(sub, call_stack)?);
        }
        Ok(Pattern::Tuple(subpats))
      }
      Calcit::Symbol { sym, .. } if is_struct_pattern_list(items) => {
        if !(items.len() - 1).is_multiple_of(2) {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              format!("struct match pattern `({sym} ...)` expects `:field pattern` pairs, got: {node}"),
              call_stack,
              node.get_location(),
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        let mut fields = Vec::with_capacity((items.len() - 1) / 2);
        let mut seen: HashSet<EdnTag> = HashSet::new();
        let mut idx = 1;
        while idx < items.len() {
          let Calcit::Tag(field_tag) = &items[idx] else {
            return Err(
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Syntax,
                format!("struct match pattern `({sym} ...)` expected a field tag, got: {}", items[idx]),
                call_stack,
                items[idx].get_location(),
              )
              .with_code("E_MATCH_SHAPE"),
            );
          };
          if !seen.insert(field_tag.to_owned()) {
            return Err(
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Syntax,
                format!(
                  "struct match pattern `({sym} ...)` mentions field `:{}` more than once",
                  field_tag.ref_str()
                ),
                call_stack,
                items[idx].get_location(),
              )
              .with_code("E_MATCH_SHAPE"),
            );
          }
          let subpat = parse_pattern(&items[idx + 1], call_stack)?;
          fields.push((field_tag.to_owned(), subpat));
          idx += 2;
        }
        Ok(Pattern::Struct {
          name: sym.to_owned(),
          fields,
        })
      }
      other => Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("unsupported match pattern head: {other}"),
          call_stack,
          other.get_location(),
        )
        .with_code("E_MATCH_SHAPE"),
      ),
    },
    other => Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        format!("invalid match pattern: {other}"),
        call_stack,
        other.get_location(),
      )
      .with_code("E_MATCH_SHAPE"),
    ),
  }
}

fn parse_arms(args: &CalcitList, call_stack: &CallStackList) -> Result<Vec<Arm>, CalcitErr> {
  let mut arms = Vec::with_capacity(args.len() - 1);
  for branch in args.iter().skip(1) {
    let Calcit::List(items) = branch else {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("match branch expected (pattern body) or (pattern (:when guard) body), got: {branch}"),
          call_stack,
          branch.get_location(),
        )
        .with_code("E_MATCH_SHAPE"),
      );
    };
    let (pattern_node, guard, body) = match items.len() {
      2 => (&items[0], None, items[1].to_owned()),
      3 if is_when_clause(&items[1]) => {
        let Calcit::List(when_items) = &items[1] else {
          unreachable!("checked by is_when_clause");
        };
        if when_items.len() != 2 {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              format!("match `:when` guard expected `(:when <expr>)`, got: {}", items[1]),
              call_stack,
              items[1].get_location(),
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        (&items[0], Some(when_items[1].to_owned()), items[2].to_owned())
      }
      _ => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match branch expected (pattern body) or (pattern (:when guard) body), got: {branch}"),
            call_stack,
            branch.get_location(),
          )
          .with_code("E_MATCH_SHAPE"),
        );
      }
    };
    let pat = parse_pattern(pattern_node, call_stack)?;
    arms.push(Arm {
      pats: vec![pat],
      extra_bindings: vec![],
      guard,
      body,
    });
  }
  Ok(arms)
}

fn wildcard_symbol(file_ns: &str) -> Calcit {
  Calcit::Symbol {
    sym: Arc::from("_"),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: Arc::from(file_ns),
      at_def: Arc::from(GENERATED_DEF),
    }),
    location: None,
  }
}

struct NestedMatchCompiler<'a, 'b> {
  head: &'a CalcitSyntax,
  head_ns: &'a str,
  file_ns: &'a str,
  checking: bool,
  emitted_not_exhaustive: bool,
  check_warnings: &'a RefCell<Vec<LocatedWarning>>,
  call_stack: &'b CallStackList,
}

impl<'a, 'b> NestedMatchCompiler<'a, 'b> {
  fn emit_not_exhaustive(&mut self) {
    if self.checking && !self.emitted_not_exhaustive {
      self.emitted_not_exhaustive = true;
      gen_check_warning_code(
        format!(
          "[Error] match is not exhaustive (guarded or partial patterns do not cover all cases), at {}/{}",
          self.file_ns,
          self.call_stack.as_list().first().map(|f| f.def.as_ref()).unwrap_or("?")
        ),
        "E_MATCH_NOT_EXHAUSTIVE",
        self.file_ns,
        self.check_warnings,
      );
    }
  }

  fn compile(&mut self, scrutinees: &[Calcit], arms: &[Arm], fallback: Option<Calcit>) -> Result<Calcit, CalcitErr> {
    let Some(first) = arms.first() else {
      if let Some(fb) = fallback {
        return Ok(fb);
      }
      self.emit_not_exhaustive();
      return Ok(generated_call(vec![
        Calcit::Proc(CalcitProc::Raise),
        Calcit::Str(Arc::from("match: no matching branch")),
      ]));
    };

    // If the first arm has only wildcard / variable patterns across all columns,
    // bind its variables and either return its body or test its `:when` guard.
    if first.pats.iter().all(Pattern::is_irrefutable_leaf) {
      let mut bindings = first.extra_bindings.clone();
      for (col, pat) in first.pats.iter().enumerate() {
        if let Pattern::Var(sym) = pat {
          bindings.push((sym.clone(), scrutinees[col].clone()));
        }
      }
      return match &first.guard {
        None => Ok(generated_lets(bindings, first.body.clone(), self.file_ns)),
        Some(guard_expr) => {
          let else_branch = self.compile(scrutinees, &arms[1..], fallback)?;
          if bindings.is_empty() {
            Ok(generated_if(guard_expr.clone(), first.body.clone(), else_branch, self.file_ns))
          } else {
            // Evaluate the guard in a scoped `&let` so bindings never shadow outer names in `else_branch`.
            let guard_ok = generated_path_symbol("match_g", self.file_ns, self.call_stack)?;
            let guard_eval = generated_lets(bindings.clone(), guard_expr.clone(), self.file_ns);
            let then_eval = generated_lets(bindings, first.body.clone(), self.file_ns);
            Ok(generated_let(
              guard_ok.clone(),
              guard_eval,
              generated_if(guard_ok, then_eval, else_branch, self.file_ns),
              self.file_ns,
            ))
          }
        }
      };
    }

    // Pick the first column where `arms[0]` has a refutable or structured pattern.
    let col = first
      .pats
      .iter()
      .position(|p| !p.is_irrefutable_leaf())
      .expect("at least one non-leaf pattern");

    match &first.pats[col] {
      Pattern::Tuple(subpats) => self.compile_tuple_column(scrutinees, arms, col, subpats.len(), fallback),
      Pattern::Struct { name, .. } => self.compile_struct_column(scrutinees, arms, col, name.clone(), fallback),
      Pattern::Enum { .. } => self.compile_enum_column(scrutinees, arms, col, fallback),
      Pattern::Literal(lit) => self.compile_literal_column(scrutinees, arms, col, lit.clone(), fallback),
      Pattern::Wildcard | Pattern::Var(_) => unreachable!("checked above"),
    }
  }

  fn compile_tuple_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    arity: usize,
    fallback: Option<Calcit>,
  ) -> Result<Calcit, CalcitErr> {
    let mut elem_syms = Vec::with_capacity(arity);
    let mut let_bindings = Vec::with_capacity(arity);
    for idx in 0..arity {
      let elem_sym = generated_path_symbol("match_t", self.file_ns, self.call_stack)?;
      let read = generated_call(vec![
        Calcit::Proc(CalcitProc::NativeListNth),
        scrutinees[col].clone(),
        Calcit::Number(idx as f64),
      ]);
      elem_syms.push(elem_sym.clone());
      let_bindings.push((elem_sym, read));
    }

    let mut next_scrutinees = Vec::with_capacity(scrutinees.len() - 1 + arity);
    next_scrutinees.extend_from_slice(&scrutinees[..col]);
    next_scrutinees.extend(elem_syms);
    next_scrutinees.extend_from_slice(&scrutinees[col + 1..]);

    let mut next_arms = Vec::with_capacity(arms.len());
    for arm in arms {
      let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
      new_pats.extend_from_slice(&arm.pats[..col]);
      let mut extra_bindings = arm.extra_bindings.clone();
      match &arm.pats[col] {
        Pattern::Tuple(ps) if ps.len() == arity => new_pats.extend(ps.iter().cloned()),
        Pattern::Tuple(ps) => {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              format!("tuple match patterns have mismatched arities: expected {arity}, got {}", ps.len()),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        Pattern::Wildcard => new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity)),
        Pattern::Var(sym) => {
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity));
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              "match mixes tuple pattern with incompatible pattern in the same position".to_owned(),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
      }
      new_pats.extend_from_slice(&arm.pats[col + 1..]);
      next_arms.push(Arm {
        pats: new_pats,
        extra_bindings,
        guard: arm.guard.clone(),
        body: arm.body.clone(),
      });
    }

    let body = self.compile(&next_scrutinees, &next_arms, fallback)?;
    Ok(generated_lets(let_bindings, body, self.file_ns))
  }

  fn compile_struct_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    struct_name: Arc<str>,
    fallback: Option<Calcit>,
  ) -> Result<Calcit, CalcitErr> {
    let mut all_fields: Vec<EdnTag> = vec![];
    for arm in arms {
      if let Pattern::Struct { name, fields } = &arm.pats[col] {
        if *name != struct_name {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              format!("match mixes different struct patterns `{struct_name}` and `{name}` in the same position"),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
        for (tag, _) in fields {
          if !all_fields.contains(tag) {
            all_fields.push(tag.clone());
          }
        }
      }
    }

    let mut field_syms = Vec::with_capacity(all_fields.len());
    let mut let_bindings = Vec::with_capacity(all_fields.len());
    for tag in &all_fields {
      let field_sym = generated_path_symbol("match_f", self.file_ns, self.call_stack)?;
      let read = generated_call(vec![Calcit::Tag(tag.clone()), scrutinees[col].clone()]);
      field_syms.push(field_sym.clone());
      let_bindings.push((field_sym, read));
    }

    let field_count = all_fields.len();
    let mut next_scrutinees = Vec::with_capacity(scrutinees.len() - 1 + field_count);
    next_scrutinees.extend_from_slice(&scrutinees[..col]);
    next_scrutinees.extend(field_syms);
    next_scrutinees.extend_from_slice(&scrutinees[col + 1..]);

    let mut next_arms = Vec::with_capacity(arms.len());
    for arm in arms {
      let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + field_count);
      new_pats.extend_from_slice(&arm.pats[..col]);
      let mut extra_bindings = arm.extra_bindings.clone();
      match &arm.pats[col] {
        Pattern::Struct { fields, .. } => {
          for tag in &all_fields {
            if let Some((_, subpat)) = fields.iter().find(|(t, _)| t == tag) {
              new_pats.push(subpat.clone());
            } else {
              new_pats.push(Pattern::Wildcard);
            }
          }
        }
        Pattern::Wildcard => new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, field_count)),
        Pattern::Var(sym) => {
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, field_count));
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              format!("match mixes struct pattern `{struct_name}` with incompatible pattern in the same position"),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
      }
      new_pats.extend_from_slice(&arm.pats[col + 1..]);
      next_arms.push(Arm {
        pats: new_pats,
        extra_bindings,
        guard: arm.guard.clone(),
        body: arm.body.clone(),
      });
    }

    let body = self.compile(&next_scrutinees, &next_arms, fallback)?;
    Ok(generated_lets(let_bindings, body, self.file_ns))
  }

  fn compile_enum_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    fallback: Option<Calcit>,
  ) -> Result<Calcit, CalcitErr> {
    let mut variants: Vec<(EdnTag, usize)> = vec![];
    let mut default_arms: Vec<Arm> = vec![];
    for arm in arms {
      match &arm.pats[col] {
        Pattern::Enum { tag, subpats } => {
          let key = (tag.clone(), subpats.len());
          if !variants.contains(&key) {
            variants.push(key);
          }
        }
        Pattern::Wildcard => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          default_arms.push(Arm {
            pats: new_pats,
            extra_bindings: arm.extra_bindings.clone(),
            guard: arm.guard.clone(),
            body: arm.body.clone(),
          });
        }
        Pattern::Var(sym) => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          let mut extra_bindings = arm.extra_bindings.clone();
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          default_arms.push(Arm {
            pats: new_pats,
            extra_bindings,
            guard: arm.guard.clone(),
            body: arm.body.clone(),
          });
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              "match mixes enum pattern with incompatible pattern in the same position".to_owned(),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
      }
    }

    let mut match_items: Vec<Calcit> = Vec::with_capacity(2 + variants.len() + 1);
    match_items.push(Calcit::Syntax(self.head.to_owned(), Arc::from(self.head_ns)));
    match_items.push(scrutinees[col].clone());

    for (tag, arity) in variants {
      let mut payload_syms = Vec::with_capacity(arity);
      let mut pat_items = Vec::with_capacity(1 + arity);
      pat_items.push(Calcit::Tag(tag.clone()));
      for _ in 0..arity {
        let p = generated_path_symbol("match_p", self.file_ns, self.call_stack)?;
        payload_syms.push(p.clone());
        pat_items.push(p);
      }

      let mut next_scrutinees = Vec::with_capacity(scrutinees.len() - 1 + arity);
      next_scrutinees.extend_from_slice(&scrutinees[..col]);
      next_scrutinees.extend(payload_syms);
      next_scrutinees.extend_from_slice(&scrutinees[col + 1..]);

      let mut specialized_arms = vec![];
      for arm in arms {
        match &arm.pats[col] {
          Pattern::Enum { tag: t, subpats } if *t == tag && subpats.len() == arity => {
            let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
            new_pats.extend_from_slice(&arm.pats[..col]);
            new_pats.extend(subpats.iter().cloned());
            new_pats.extend_from_slice(&arm.pats[col + 1..]);
            specialized_arms.push(Arm {
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            });
          }
          Pattern::Wildcard => {
            let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
            new_pats.extend_from_slice(&arm.pats[..col]);
            new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity));
            new_pats.extend_from_slice(&arm.pats[col + 1..]);
            specialized_arms.push(Arm {
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            });
          }
          Pattern::Var(sym) => {
            let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
            new_pats.extend_from_slice(&arm.pats[..col]);
            new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity));
            new_pats.extend_from_slice(&arm.pats[col + 1..]);
            let mut extra_bindings = arm.extra_bindings.clone();
            extra_bindings.push((sym.clone(), scrutinees[col].clone()));
            specialized_arms.push(Arm {
              pats: new_pats,
              extra_bindings,
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            });
          }
          _ => {}
        }
      }

      let branch_body = self.compile(&next_scrutinees, &specialized_arms, fallback.clone())?;
      match_items.push(Calcit::from(CalcitList::from(&[
        Calcit::from(CalcitList::from(pat_items.as_slice())),
        branch_body,
      ])));
    }

    if !default_arms.is_empty() {
      let mut default_scrutinees = Vec::with_capacity(scrutinees.len() - 1);
      default_scrutinees.extend_from_slice(&scrutinees[..col]);
      default_scrutinees.extend_from_slice(&scrutinees[col + 1..]);
      let default_body = self.compile(&default_scrutinees, &default_arms, fallback)?;
      match_items.push(Calcit::from(CalcitList::from(&[wildcard_symbol(self.file_ns), default_body])));
    } else if let Some(fb) = fallback {
      match_items.push(Calcit::from(CalcitList::from(&[wildcard_symbol(self.file_ns), fb])));
    }

    Ok(Calcit::from(CalcitList::Vector(match_items)))
  }

  fn compile_literal_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    lit: Calcit,
    fallback: Option<Calcit>,
  ) -> Result<Calcit, CalcitErr> {
    let mut reduced_scrutinees = Vec::with_capacity(scrutinees.len() - 1);
    reduced_scrutinees.extend_from_slice(&scrutinees[..col]);
    reduced_scrutinees.extend_from_slice(&scrutinees[col + 1..]);

    // If all literals in this column are booleans, split directly into true/false
    // so covering both `true` and `false` is recognized as exhaustive.
    let all_bool_literals = matches!(lit, Calcit::Bool(_))
      && arms.iter().all(|arm| {
        matches!(
          &arm.pats[col],
          Pattern::Literal(Calcit::Bool(_)) | Pattern::Wildcard | Pattern::Var(_)
        )
      });

    if all_bool_literals {
      let Calcit::Bool(b) = lit else { unreachable!() };
      let mut matched_arms = vec![];
      let mut opposite_arms = vec![];
      for arm in arms {
        let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
        new_pats.extend_from_slice(&arm.pats[..col]);
        new_pats.extend_from_slice(&arm.pats[col + 1..]);
        match &arm.pats[col] {
          Pattern::Literal(Calcit::Bool(v)) if *v == b => {
            matched_arms.push(Arm {
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            });
          }
          Pattern::Literal(Calcit::Bool(_)) => {
            opposite_arms.push(Arm {
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            });
          }
          Pattern::Wildcard => {
            let cloned = Arm {
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            };
            matched_arms.push(cloned.clone());
            opposite_arms.push(cloned);
          }
          Pattern::Var(sym) => {
            let mut extra_bindings = arm.extra_bindings.clone();
            extra_bindings.push((sym.clone(), scrutinees[col].clone()));
            let cloned = Arm {
              pats: new_pats,
              extra_bindings,
              guard: arm.guard.clone(),
              body: arm.body.clone(),
            };
            matched_arms.push(cloned.clone());
            opposite_arms.push(cloned);
          }
          _ => unreachable!("checked by all_bool_literals"),
        }
      }
      let then_branch = self.compile(&reduced_scrutinees, &matched_arms, fallback.clone())?;
      let else_branch = self.compile(&reduced_scrutinees, &opposite_arms, fallback)?;
      return Ok(generated_if(
        generated_call(vec![
          Calcit::Proc(CalcitProc::NativeEquals),
          scrutinees[col].clone(),
          Calcit::Bool(b),
        ]),
        then_branch,
        else_branch,
        self.file_ns,
      ));
    }

    let mut matched_arms = vec![];
    let mut unmatched_arms = vec![];
    for arm in arms {
      match &arm.pats[col] {
        Pattern::Literal(other) if *other == lit => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          matched_arms.push(Arm {
            pats: new_pats,
            extra_bindings: arm.extra_bindings.clone(),
            guard: arm.guard.clone(),
            body: arm.body.clone(),
          });
        }
        Pattern::Literal(_) => {
          unmatched_arms.push(arm.clone());
        }
        Pattern::Wildcard => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          matched_arms.push(Arm {
            pats: new_pats,
            extra_bindings: arm.extra_bindings.clone(),
            guard: arm.guard.clone(),
            body: arm.body.clone(),
          });
          unmatched_arms.push(arm.clone());
        }
        Pattern::Var(sym) => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          let mut extra_bindings = arm.extra_bindings.clone();
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          matched_arms.push(Arm {
            pats: new_pats,
            extra_bindings,
            guard: arm.guard.clone(),
            body: arm.body.clone(),
          });
          unmatched_arms.push(arm.clone());
        }
        _ => {
          return Err(
            CalcitErr::use_msg_stack(
              CalcitErrKind::Syntax,
              "match mixes literal pattern with incompatible pattern in the same position".to_owned(),
              self.call_stack,
            )
            .with_code("E_MATCH_SHAPE"),
          );
        }
      }
    }

    let then_branch = self.compile(&reduced_scrutinees, &matched_arms, fallback.clone())?;
    let else_branch = self.compile(scrutinees, &unmatched_arms, fallback)?;
    Ok(generated_if(
      generated_call(vec![Calcit::Proc(CalcitProc::NativeEquals), scrutinees[col].clone(), lit]),
      then_branch,
      else_branch,
      self.file_ns,
    ))
  }
}

/// Desugar `match` forms containing nested patterns (Enum, Tuple, Struct, literals)
/// or `:when` guard arms into standard 1-level `match` / `&let` / `if` expressions.
/// Returns `Ok(None)` immediately on the fast path when no arm uses these features.
pub(super) fn try_desugar_nested_match(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  phase: &mut MacroSourcePhase,
) -> Result<Option<Calcit>, CalcitErr> {
  if !needs_nested_match_desugaring(args) {
    return Ok(None);
  }

  let arms = parse_arms(args, ctx.call_stack)?;
  let scrutinee_raw = &args[0];
  let scrutinee_is_simple = matches!(scrutinee_raw, Calcit::Symbol { .. } | Calcit::Local(_));
  let scrutinee_sym = if scrutinee_is_simple {
    scrutinee_raw.to_owned()
  } else {
    generated_path_symbol("match_v", ctx.file_ns, ctx.call_stack)?
  };

  let mut compiler = NestedMatchCompiler {
    head,
    head_ns,
    file_ns: ctx.file_ns,
    checking: matches!(phase, MacroSourcePhase::Check),
    emitted_not_exhaustive: false,
    check_warnings: ctx.check_warnings,
    call_stack: ctx.call_stack,
  };
  let body = compiler.compile(std::slice::from_ref(&scrutinee_sym), &arms, None)?;
  let desugared = if scrutinee_is_simple {
    body
  } else {
    generated_let(scrutinee_sym, scrutinee_raw.to_owned(), body, ctx.file_ns)
  };

  let processed = phase.process(
    &desugared,
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
  )?;

  if matches!(phase, MacroSourcePhase::Check) && post_lowering::enabled() {
    let before_type = infer_type_from_expr(&processed, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    post_lowering::record_rewrite_with_expected_type(
      post_lowering::RewriteOrigin::MatchLowering,
      || {
        let mut form = Vec::with_capacity(args.len() + 1);
        form.push(Calcit::Syntax(head.to_owned(), Arc::from(head_ns)));
        form.extend(args.iter().cloned());
        Calcit::from(CalcitList::Vector(form))
      },
      before_type,
      &processed,
      ctx.scope_types,
      ctx.call_location.clone(),
    );
  }
  Ok(Some(processed))
}
