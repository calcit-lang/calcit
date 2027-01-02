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
  arm_id: usize,
  pats: Vec<Pattern>,
  extra_bindings: Vec<(Calcit, Calcit)>,
  guard: Option<Calcit>,
}

#[derive(Clone, PartialEq)]
enum DecisionNode {
  RaiseNoMatch,
  Leaf {
    arm_id: usize,
    bindings: Vec<(Calcit, Calcit)>,
  },
  Let {
    bindings: Vec<(Calcit, Calcit)>,
    body: Box<DecisionNode>,
  },
  Guard {
    bindings: Vec<(Calcit, Calcit)>,
    guard: Calcit,
    then_node: Box<DecisionNode>,
    else_node: Box<DecisionNode>,
  },
  IfEq {
    scrutinee: Calcit,
    lit: Calcit,
    then_node: Box<DecisionNode>,
    else_node: Box<DecisionNode>,
  },
  EnumMatch {
    scrutinee: Calcit,
    branches: Vec<(Vec<Calcit>, DecisionNode)>,
    default: Option<Box<DecisionNode>>,
  },
}

/// Minimum AST node count for an arm body to be considered non-trivial and eligible for
/// hoisting into a shared zero-arg local thunk when emitted in multiple decision-tree leaves.
const HOIST_MIN_AST_NODES: usize = 5;

fn arm_is_irrefutable_unguarded(arm: &Arm) -> bool {
  arm.guard.is_none() && arm.pats.iter().all(Pattern::is_irrefutable_leaf)
}

fn push_arm_if_reachable(arms: &mut Vec<Arm>, arm: Arm) {
  if arms.last().is_some_and(arm_is_irrefutable_unguarded) {
    return;
  }
  arms.push(arm);
}

fn ast_node_count(expr: &Calcit, limit: usize) -> usize {
  if limit == 0 {
    return 0;
  }
  let mut count = 1;
  if let Calcit::List(items) = expr {
    for item in items.iter() {
      if count >= limit {
        return count;
      }
      count += ast_node_count(item, limit - count);
    }
  }
  count
}

fn expr_disallows_thunk_hoisting(expr: &Calcit) -> bool {
  match expr {
    Calcit::Recur(_) => true,
    Calcit::Proc(CalcitProc::Recur) => true,
    Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "recur" | "js-await" | "await" | "set!" | "calcit.js/set!"),
    Calcit::Import(imp) => matches!(imp.def.as_ref(), "recur" | "js-await" | "await" | "set!"),
    Calcit::List(items) => items.iter().any(expr_disallows_thunk_hoisting),
    _ => false,
  }
}

#[derive(Clone)]
struct ArmLeafUsage {
  count: usize,
  /// `Some(bindings)` when every leaf emitting this arm uses the exact same bindings and
  /// every binding RHS is `top_scrutinee` (so it is in scope at the top of the `match`).
  shared_top_bindings: Option<Vec<(Calcit, Calcit)>>,
}

fn collect_arm_leaf_usages(node: &DecisionNode, top_scrutinee: &Calcit, usages: &mut [ArmLeafUsage]) {
  match node {
    DecisionNode::RaiseNoMatch => {}
    DecisionNode::Leaf { arm_id, bindings } => {
      let usage = &mut usages[*arm_id];
      let bindings_in_top_scope = bindings.iter().all(|(_, rhs)| rhs == top_scrutinee);
      if usage.count == 0 {
        usage.shared_top_bindings = bindings_in_top_scope.then(|| bindings.clone());
      } else if !bindings_in_top_scope || usage.shared_top_bindings.as_ref() != Some(bindings) {
        usage.shared_top_bindings = None;
      }
      usage.count += 1;
    }
    DecisionNode::Let { body, .. } => collect_arm_leaf_usages(body, top_scrutinee, usages),
    DecisionNode::Guard { then_node, else_node, .. } | DecisionNode::IfEq { then_node, else_node, .. } => {
      collect_arm_leaf_usages(then_node, top_scrutinee, usages);
      collect_arm_leaf_usages(else_node, top_scrutinee, usages);
    }
    DecisionNode::EnumMatch { branches, default, .. } => {
      for (_, branch) in branches {
        collect_arm_leaf_usages(branch, top_scrutinee, usages);
      }
      if let Some(def_node) = default {
        collect_arm_leaf_usages(def_node, top_scrutinee, usages);
      }
    }
  }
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

fn parse_arms(args: &CalcitList, call_stack: &CallStackList) -> Result<(Vec<Arm>, Vec<Calcit>), CalcitErr> {
  let mut arms = Vec::with_capacity(args.len() - 1);
  let mut bodies = Vec::with_capacity(args.len() - 1);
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
    let arm_id = bodies.len();
    bodies.push(body);
    arms.push(Arm {
      arm_id,
      pats: vec![pat],
      extra_bindings: vec![],
      guard,
    });
  }
  Ok((arms, bodies))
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

  fn compile(&mut self, scrutinees: &[Calcit], arms: &[Arm], fallback: Option<DecisionNode>) -> Result<DecisionNode, CalcitErr> {
    let Some(first) = arms.first() else {
      if let Some(fb) = fallback {
        return Ok(fb);
      }
      self.emit_not_exhaustive();
      return Ok(DecisionNode::RaiseNoMatch);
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
        None => Ok(DecisionNode::Leaf {
          arm_id: first.arm_id,
          bindings,
        }),
        Some(guard_expr) => {
          let else_node = self.compile(scrutinees, &arms[1..], fallback)?;
          Ok(DecisionNode::Guard {
            bindings: bindings.clone(),
            guard: guard_expr.clone(),
            then_node: Box::new(DecisionNode::Leaf {
              arm_id: first.arm_id,
              bindings,
            }),
            else_node: Box::new(else_node),
          })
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
    fallback: Option<DecisionNode>,
  ) -> Result<DecisionNode, CalcitErr> {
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
      push_arm_if_reachable(
        &mut next_arms,
        Arm {
          arm_id: arm.arm_id,
          pats: new_pats,
          extra_bindings,
          guard: arm.guard.clone(),
        },
      );
    }

    let body = self.compile(&next_scrutinees, &next_arms, fallback)?;
    Ok(DecisionNode::Let {
      bindings: let_bindings,
      body: Box::new(body),
    })
  }

  fn compile_struct_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    struct_name: Arc<str>,
    fallback: Option<DecisionNode>,
  ) -> Result<DecisionNode, CalcitErr> {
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
      push_arm_if_reachable(
        &mut next_arms,
        Arm {
          arm_id: arm.arm_id,
          pats: new_pats,
          extra_bindings,
          guard: arm.guard.clone(),
        },
      );
    }

    let body = self.compile(&next_scrutinees, &next_arms, fallback)?;
    Ok(DecisionNode::Let {
      bindings: let_bindings,
      body: Box::new(body),
    })
  }

  fn compile_enum_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    fallback: Option<DecisionNode>,
  ) -> Result<DecisionNode, CalcitErr> {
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
          push_arm_if_reachable(
            &mut default_arms,
            Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
            },
          );
        }
        Pattern::Var(sym) => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          let mut extra_bindings = arm.extra_bindings.clone();
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          push_arm_if_reachable(
            &mut default_arms,
            Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings,
              guard: arm.guard.clone(),
            },
          );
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

    let mut branches = Vec::with_capacity(variants.len());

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
            push_arm_if_reachable(
              &mut specialized_arms,
              Arm {
                arm_id: arm.arm_id,
                pats: new_pats,
                extra_bindings: arm.extra_bindings.clone(),
                guard: arm.guard.clone(),
              },
            );
          }
          Pattern::Wildcard => {
            let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
            new_pats.extend_from_slice(&arm.pats[..col]);
            new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity));
            new_pats.extend_from_slice(&arm.pats[col + 1..]);
            push_arm_if_reachable(
              &mut specialized_arms,
              Arm {
                arm_id: arm.arm_id,
                pats: new_pats,
                extra_bindings: arm.extra_bindings.clone(),
                guard: arm.guard.clone(),
              },
            );
          }
          Pattern::Var(sym) => {
            let mut new_pats = Vec::with_capacity(arm.pats.len() - 1 + arity);
            new_pats.extend_from_slice(&arm.pats[..col]);
            new_pats.extend(std::iter::repeat_n(Pattern::Wildcard, arity));
            new_pats.extend_from_slice(&arm.pats[col + 1..]);
            let mut extra_bindings = arm.extra_bindings.clone();
            extra_bindings.push((sym.clone(), scrutinees[col].clone()));
            push_arm_if_reachable(
              &mut specialized_arms,
              Arm {
                arm_id: arm.arm_id,
                pats: new_pats,
                extra_bindings,
                guard: arm.guard.clone(),
              },
            );
          }
          _ => {}
        }
      }

      let branch_body = self.compile(&next_scrutinees, &specialized_arms, fallback.clone())?;
      branches.push((pat_items, branch_body));
    }

    let default = if !default_arms.is_empty() {
      let mut default_scrutinees = Vec::with_capacity(scrutinees.len() - 1);
      default_scrutinees.extend_from_slice(&scrutinees[..col]);
      default_scrutinees.extend_from_slice(&scrutinees[col + 1..]);
      Some(Box::new(self.compile(&default_scrutinees, &default_arms, fallback)?))
    } else {
      fallback.map(Box::new)
    };

    Ok(DecisionNode::EnumMatch {
      scrutinee: scrutinees[col].clone(),
      branches,
      default,
    })
  }

  fn compile_literal_column(
    &mut self,
    scrutinees: &[Calcit],
    arms: &[Arm],
    col: usize,
    lit: Calcit,
    fallback: Option<DecisionNode>,
  ) -> Result<DecisionNode, CalcitErr> {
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
            push_arm_if_reachable(
              &mut matched_arms,
              Arm {
                arm_id: arm.arm_id,
                pats: new_pats,
                extra_bindings: arm.extra_bindings.clone(),
                guard: arm.guard.clone(),
              },
            );
          }
          Pattern::Literal(Calcit::Bool(_)) => {
            push_arm_if_reachable(
              &mut opposite_arms,
              Arm {
                arm_id: arm.arm_id,
                pats: new_pats,
                extra_bindings: arm.extra_bindings.clone(),
                guard: arm.guard.clone(),
              },
            );
          }
          Pattern::Wildcard => {
            let cloned = Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
            };
            push_arm_if_reachable(&mut matched_arms, cloned.clone());
            push_arm_if_reachable(&mut opposite_arms, cloned);
          }
          Pattern::Var(sym) => {
            let mut extra_bindings = arm.extra_bindings.clone();
            extra_bindings.push((sym.clone(), scrutinees[col].clone()));
            let cloned = Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings,
              guard: arm.guard.clone(),
            };
            push_arm_if_reachable(&mut matched_arms, cloned.clone());
            push_arm_if_reachable(&mut opposite_arms, cloned);
          }
          _ => unreachable!("checked by all_bool_literals"),
        }
      }
      let then_node = self.compile(&reduced_scrutinees, &matched_arms, fallback.clone())?;
      let else_node = self.compile(&reduced_scrutinees, &opposite_arms, fallback)?;
      if then_node == else_node {
        return Ok(then_node);
      }
      return Ok(DecisionNode::IfEq {
        scrutinee: scrutinees[col].clone(),
        lit: Calcit::Bool(b),
        then_node: Box::new(then_node),
        else_node: Box::new(else_node),
      });
    }

    let mut matched_arms = vec![];
    let mut unmatched_arms = vec![];
    for arm in arms {
      match &arm.pats[col] {
        Pattern::Literal(other) if *other == lit => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          push_arm_if_reachable(
            &mut matched_arms,
            Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
            },
          );
        }
        Pattern::Literal(_) => {
          push_arm_if_reachable(&mut unmatched_arms, arm.clone());
        }
        Pattern::Wildcard => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          push_arm_if_reachable(
            &mut matched_arms,
            Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings: arm.extra_bindings.clone(),
              guard: arm.guard.clone(),
            },
          );
          push_arm_if_reachable(&mut unmatched_arms, arm.clone());
        }
        Pattern::Var(sym) => {
          let mut new_pats = Vec::with_capacity(arm.pats.len() - 1);
          new_pats.extend_from_slice(&arm.pats[..col]);
          new_pats.extend_from_slice(&arm.pats[col + 1..]);
          let mut extra_bindings = arm.extra_bindings.clone();
          extra_bindings.push((sym.clone(), scrutinees[col].clone()));
          push_arm_if_reachable(
            &mut matched_arms,
            Arm {
              arm_id: arm.arm_id,
              pats: new_pats,
              extra_bindings,
              guard: arm.guard.clone(),
            },
          );
          push_arm_if_reachable(&mut unmatched_arms, arm.clone());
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

    let then_node = self.compile(&reduced_scrutinees, &matched_arms, fallback.clone())?;
    let else_node = self.compile(scrutinees, &unmatched_arms, fallback)?;
    if then_node == else_node {
      return Ok(then_node);
    }
    Ok(DecisionNode::IfEq {
      scrutinee: scrutinees[col].clone(),
      lit,
      then_node: Box::new(then_node),
      else_node: Box::new(else_node),
    })
  }

  fn lower_decision_tree(&mut self, root: DecisionNode, top_scrutinee: &Calcit, arm_bodies: &[Calcit]) -> Result<Calcit, CalcitErr> {
    let mut usages = vec![
      ArmLeafUsage {
        count: 0,
        shared_top_bindings: None,
      };
      arm_bodies.len()
    ];
    collect_arm_leaf_usages(&root, top_scrutinee, &mut usages);

    // Only hoist non-trivial arm bodies that are actually emitted in >= 2 decision-tree
    // leaves and whose bindings are available at the top of the `match`. Single-leaf arms
    // and trivial bodies remain inline with zero closure allocation overhead.
    let mut hoisted_syms: Vec<Option<Calcit>> = vec![None; arm_bodies.len()];
    let mut hoisted_bindings: Vec<(Calcit, Calcit)> = Vec::new();
    for (arm_id, usage) in usages.into_iter().enumerate() {
      if usage.count < 2 {
        continue;
      }
      let Some(shared_bindings) = usage.shared_top_bindings else {
        continue;
      };
      let body = &arm_bodies[arm_id];
      if ast_node_count(body, HOIST_MIN_AST_NODES) < HOIST_MIN_AST_NODES || expr_disallows_thunk_hoisting(body) {
        continue;
      }
      let thunk_sym = generated_path_symbol("match_arm", self.file_ns, self.call_stack)?;
      let thunk_body = generated_lets(shared_bindings, body.clone(), self.file_ns);
      let thunk_fn = generated_call(vec![
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from(self.file_ns)),
        thunk_sym.clone(),
        Calcit::from(CalcitList::default()),
        thunk_body,
      ]);
      hoisted_syms[arm_id] = Some(thunk_sym.clone());
      hoisted_bindings.push((thunk_sym, thunk_fn));
    }

    let lowered = self.lower_decision_node(root, arm_bodies, &hoisted_syms)?;
    if hoisted_bindings.is_empty() {
      Ok(lowered)
    } else {
      Ok(generated_lets(hoisted_bindings, lowered, self.file_ns))
    }
  }

  fn lower_decision_node(
    &mut self,
    node: DecisionNode,
    arm_bodies: &[Calcit],
    hoisted_syms: &[Option<Calcit>],
  ) -> Result<Calcit, CalcitErr> {
    match node {
      DecisionNode::RaiseNoMatch => Ok(generated_call(vec![
        Calcit::Proc(CalcitProc::Raise),
        Calcit::Str(Arc::from("match: no matching branch")),
      ])),
      DecisionNode::Leaf { arm_id, bindings } => {
        if let Some(thunk_sym) = &hoisted_syms[arm_id] {
          Ok(generated_call(vec![thunk_sym.clone()]))
        } else {
          Ok(generated_lets(bindings, arm_bodies[arm_id].clone(), self.file_ns))
        }
      }
      DecisionNode::Let { bindings, body } => {
        let lowered_body = self.lower_decision_node(*body, arm_bodies, hoisted_syms)?;
        Ok(generated_lets(bindings, lowered_body, self.file_ns))
      }
      DecisionNode::Guard {
        bindings,
        guard,
        then_node,
        else_node,
      } => {
        let then_eval = self.lower_decision_node(*then_node, arm_bodies, hoisted_syms)?;
        let else_eval = self.lower_decision_node(*else_node, arm_bodies, hoisted_syms)?;
        if bindings.is_empty() {
          Ok(generated_if(guard, then_eval, else_eval, self.file_ns))
        } else {
          // Evaluate the guard in a scoped `&let` so bindings never shadow outer names in `else_eval`.
          let guard_ok = generated_path_symbol("match_g", self.file_ns, self.call_stack)?;
          let guard_eval = generated_lets(bindings, guard, self.file_ns);
          Ok(generated_let(
            guard_ok.clone(),
            guard_eval,
            generated_if(guard_ok, then_eval, else_eval, self.file_ns),
            self.file_ns,
          ))
        }
      }
      DecisionNode::IfEq {
        scrutinee,
        lit,
        then_node,
        else_node,
      } => {
        let then_branch = self.lower_decision_node(*then_node, arm_bodies, hoisted_syms)?;
        let else_branch = self.lower_decision_node(*else_node, arm_bodies, hoisted_syms)?;
        Ok(generated_if(
          generated_call(vec![Calcit::Proc(CalcitProc::NativeEquals), scrutinee, lit]),
          then_branch,
          else_branch,
          self.file_ns,
        ))
      }
      DecisionNode::EnumMatch {
        scrutinee,
        branches,
        default,
      } => {
        let mut match_items: Vec<Calcit> = Vec::with_capacity(2 + branches.len() + usize::from(default.is_some()));
        match_items.push(Calcit::Syntax(self.head.to_owned(), Arc::from(self.head_ns)));
        match_items.push(scrutinee);
        for (pat_items, branch_node) in branches {
          let branch_body = self.lower_decision_node(branch_node, arm_bodies, hoisted_syms)?;
          match_items.push(Calcit::from(CalcitList::from(&[
            Calcit::from(CalcitList::from(pat_items.as_slice())),
            branch_body,
          ])));
        }
        if let Some(default_node) = default {
          let default_body = self.lower_decision_node(*default_node, arm_bodies, hoisted_syms)?;
          match_items.push(Calcit::from(CalcitList::from(&[wildcard_symbol(self.file_ns), default_body])));
        }
        Ok(Calcit::from(CalcitList::Vector(match_items)))
      }
    }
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

  let (arms, arm_bodies) = parse_arms(args, ctx.call_stack)?;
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
  let tree = compiler.compile(std::slice::from_ref(&scrutinee_sym), &arms, None)?;
  let body = compiler.lower_decision_tree(tree, &scrutinee_sym, &arm_bodies)?;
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
