//! Deterministic compiler-owned AST lowerers for high-frequency structural core macros.
//!
//! Each lowerer preserves exact user AST nodes (keeping symbol `NodeLocation` spans
//! and reader `Arc<CalcitList>` identities intact), emits pre-resolved `Calcit::Syntax`
//! and `Calcit::Import` nodes so caller-scope shadowing cannot hijack core semantics,
//! and allocates guaranteed-fresh hygienic local symbols for internal bindings.
//! Unusual spread/unquote or malformed surface shapes cleanly return `None` so the
//! general macro evaluator preserves all established diagnostics.

use std::{
  collections::HashMap,
  sync::{Arc, LazyLock},
};

use crate::{
  builtins,
  calcit::{self, Calcit, CalcitList, CalcitMacro, CalcitSymbolInfo, CalcitSyntax},
  data::cirru::code_to_calcit,
  program,
};

use super::{core_import, try_lower_core_let_macro, try_lower_core_map_macro};

struct BundledCoreMacroCatalog {
  import_map: HashMap<Arc<str>, Arc<program::ImportRule>>,
  defs: HashMap<Arc<str>, Calcit>,
}

static BUNDLED_CORE_MACRO_CATALOG: LazyLock<BundledCoreMacroCatalog> = LazyLock::new(|| {
  let snapshot = crate::core_runtime_snapshot().expect("embedded core snapshot");
  let core_file = snapshot.files.get(calcit::CORE_NS).expect("embedded calcit.core file");
  let import_map = program::extract_import_map(&core_file.ns.code, calcit::CORE_NS).expect("embedded calcit.core import map");
  let tracked = [
    "let",
    "{}",
    "cond",
    "->",
    "->>",
    "when",
    "when-not",
    "if-not",
    "let?",
    "let-some?",
    "thread-step?",
    "every?",
    "empty?",
    "=",
    "Result",
    "Option",
  ];
  let mut defs = HashMap::with_capacity(tracked.len());
  for name in tracked {
    let entry = core_file
      .defs
      .get(name)
      .unwrap_or_else(|| panic!("missing bundled calcit.core/{name}"));
    let code = code_to_calcit(&entry.code, calcit::CORE_NS, name, vec![]).expect("embedded calcit.core def code");
    defs.insert(Arc::from(name), code);
  }
  BundledCoreMacroCatalog { import_map, defs }
});

fn core_def_matches_bundled(file: &program::ProgramFileData, catalog: &BundledCoreMacroCatalog, name: &str) -> bool {
  let Some(entry) = file.defs.get(name) else {
    return false;
  };
  let Some(expected) = catalog.defs.get(name) else {
    return false;
  };
  let written = program::written_source_code_for_attached_def(calcit::CORE_NS, name, &entry.code).unwrap_or_else(|| entry.code.clone());
  &written == expected
}

fn compiled_macro_matches_active_def(name: &str, info: &CalcitMacro) -> bool {
  let Some(compiled) = program::lookup_compiled_def(calcit::CORE_NS, name) else {
    return false;
  };
  let Calcit::List(forms) = &compiled.preprocessed_code else {
    return false;
  };
  matches!(forms.first(), Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)))
    && forms.len() == info.body.len() + 3
    && info.body.iter().zip(forms.iter().skip(3)).all(|(a, b)| a == b)
}

/// Verify `info` is the active compiled `calcit.core` macro AND its source definition
/// (plus any helper definition its macro body relies on) matches the bundled core snapshot.
/// Replacement `calcit.core` macro bodies supplied by custom snapshots stay on the evaluator path.
pub(super) fn is_bundled_core_macro(info: &CalcitMacro) -> bool {
  if info.def_ns.as_ref() != calcit::CORE_NS {
    return false;
  }
  let name = info.name.as_ref();
  let deps: &[&str] = match name {
    "let" | "{}" => &["every?"],
    "cond" => &["empty?", "="],
    "->" | "->>" => &["thread-step?"],
    "when" | "when-not" | "if-not" => &[],
    "let?" => &["Result"],
    "let-some?" => &["Option"],
    _ => return false,
  };

  if !compiled_macro_matches_active_def(name, info) {
    return false;
  }

  if program::has_bundled_core_source() {
    return true;
  }

  let catalog = LazyLock::force(&BUNDLED_CORE_MACRO_CATALOG);
  let program_code = program::PROGRAM_CODE_DATA.read().expect("read program code");
  let Some(core_file) = program_code.get(calcit::CORE_NS) else {
    return false;
  };
  core_file.import_map == catalog.import_map
    && core_def_matches_bundled(core_file, catalog, name)
    && deps.iter().all(|dep| core_def_matches_bundled(core_file, catalog, dep))
}

/// Attempt deterministic native AST lowering for supported `calcit.core` macros.
pub(super) fn try_lower_core_macro(macro_name: &str, args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  match macro_name {
    "let" => {
      if args.iter().any(is_top_level_spread_or_unquote) {
        return None;
      }
      try_lower_core_let_macro(args, file_ns)
    }
    "{}" => {
      if args.iter().any(is_top_level_spread_or_unquote) {
        return None;
      }
      try_lower_core_map_macro(args)
    }
    "cond" => try_lower_core_cond_macro(args, file_ns),
    "->" => try_lower_core_thread_first_macro(args),
    "->>" => try_lower_core_thread_last_macro(args),
    "when" => try_lower_core_when_macro(args, file_ns),
    "when-not" => try_lower_core_when_not_macro(args, file_ns),
    "if-not" => try_lower_core_if_not_macro(args, file_ns),
    "let?" => try_lower_core_let_try_macro(args, file_ns),
    "let-some?" => try_lower_core_let_some_macro(args, file_ns),
    _ => None,
  }
}

/// Detect argument-level spread (`&`) or quasiquote unquote (`~`, `~@`) markers
/// that require general macro parameter binding or evaluator execution.
fn is_top_level_spread_or_unquote(node: &Calcit) -> bool {
  match node {
    Calcit::Syntax(CalcitSyntax::ArgSpread | CalcitSyntax::MacroInterpolate | CalcitSyntax::MacroInterpolateSpread, _) => true,
    Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "&" | "~" | "~@"),
    Calcit::List(items) => {
      matches!(
        items.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::MacroInterpolate | CalcitSyntax::MacroInterpolateSpread,
          _
        ))
      ) || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "~" | "~@"))
    }
    _ => false,
  }
}

/// Mirrors `calcit.core/thread-step?`: symbols, tags, methods, procs, and fns.
fn is_thread_step(node: &Calcit) -> bool {
  matches!(
    node,
    Calcit::Symbol { .. } | Calcit::Tag(..) | Calcit::Method(..) | Calcit::Proc(..) | Calcit::Fn { .. }
  )
}

fn ast_mentions_symbol(node: &Calcit, target: &str) -> bool {
  match node {
    Calcit::Symbol { sym, .. } => sym.as_ref() == target,
    Calcit::Local(local) => local.sym.as_ref() == target,
    Calcit::List(items) => list_mentions_symbol(items, target),
    Calcit::Recur(items) => items.iter().any(|item| ast_mentions_symbol(item, target)),
    _ => false,
  }
}

fn list_mentions_symbol(items: &CalcitList, target: &str) -> bool {
  items.iter().any(|item| ast_mentions_symbol(item, target))
}

/// Allocate a deterministic per-definition hygienic symbol guaranteed not to
/// collide with any identifier appearing in `avoid_args` or core definitions.
fn fresh_hygienic_symbol(role: &str, file_ns: &str, avoid_args: &CalcitList) -> Calcit {
  loop {
    let index = builtins::meta::current_gensym_index(file_ns);
    builtins::meta::advance_gensym_index(file_ns, 1);
    let candidate = format!("%calcit$hyg${role}__{index}");
    if !list_mentions_symbol(avoid_args, &candidate) {
      return Calcit::Symbol {
        sym: candidate.into(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(file_ns),
          at_def: calcit::GENERATED_DEF.into(),
        }),
        location: None,
      };
    }
  }
}

/// Lower `cond` `(cond (c1 b1) ... (true default))` into nested `if` syntax nodes.
pub(super) fn try_lower_core_cond_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if args.is_empty() || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let mut clauses: Vec<(&Calcit, &Calcit)> = Vec::with_capacity(args.len());
  for item in args.iter() {
    let Calcit::List(pair) = item else {
      return None;
    };
    if pair.len() != 2 || is_top_level_spread_or_unquote(&pair[0]) || is_top_level_spread_or_unquote(&pair[1]) {
      return None;
    }
    clauses.push((&pair[0], &pair[1]));
  }

  let &(last_cond, last_branch) = clauses.last()?;
  if !matches!(last_cond, Calcit::Bool(true)) {
    return None;
  }

  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  let mut acc = last_branch.clone();
  for &(cond_expr, branch_expr) in clauses[..clauses.len() - 1].iter().rev() {
    acc = Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::clone(&file_ns_arc)),
      cond_expr.clone(),
      branch_expr.clone(),
      acc,
    ]));
  }
  Some(acc)
}

/// Lower `->` `(-> base step1 step2 ...)` by inserting the threaded expression as
/// the first argument of each step while preserving step head `NodeLocation` spans.
pub(super) fn try_lower_core_thread_first_macro(args: &CalcitList) -> Option<Calcit> {
  if args.is_empty() || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let mut acc = args[0].clone();
  for step in args.iter().skip(1) {
    match step {
      Calcit::List(step_items) => {
        if step_items.is_empty() || is_top_level_spread_or_unquote(&step_items[0]) {
          return None;
        }
        let mut call_items = Vec::with_capacity(step_items.len() + 1);
        call_items.push(step_items[0].clone());
        call_items.push(acc);
        call_items.extend(step_items.iter().skip(1).cloned());
        acc = Calcit::from(CalcitList::Vector(call_items));
      }
      step if is_thread_step(step) => {
        acc = Calcit::from(CalcitList::Vector(vec![step.clone(), acc]));
      }
      _ => return None,
    }
  }
  Some(acc)
}

/// Lower `->>` `(->> base step1 step2 ...)` by appending the threaded expression
/// at the end of each step while preserving step head `NodeLocation` spans.
pub(super) fn try_lower_core_thread_last_macro(args: &CalcitList) -> Option<Calcit> {
  if args.is_empty() || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let mut acc = args[0].clone();
  for step in args.iter().skip(1) {
    match step {
      Calcit::List(step_items) => {
        if step_items.is_empty() || is_top_level_spread_or_unquote(&step_items[0]) {
          return None;
        }
        let mut call_items = Vec::with_capacity(step_items.len() + 1);
        call_items.extend(step_items.iter().cloned());
        call_items.push(acc);
        acc = Calcit::from(CalcitList::Vector(call_items));
      }
      step if is_thread_step(step) => {
        acc = Calcit::from(CalcitList::Vector(vec![step.clone(), acc]));
      }
      _ => return None,
    }
  }
  Some(acc)
}

/// Lower `when` `(when condition body...)` into `(if condition (&let () body... &unit) &unit)`.
pub(super) fn try_lower_core_when_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if args.len() < 2 || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  let mut then_items = Vec::with_capacity(args.len() + 2);
  then_items.push(Calcit::Syntax(CalcitSyntax::CoreLet, Arc::clone(&file_ns_arc)));
  then_items.push(Calcit::from(CalcitList::default()));
  then_items.extend(args.iter().skip(1).cloned());
  then_items.push(Calcit::Unit);
  let then_branch = Calcit::from(CalcitList::Vector(then_items));

  Some(Calcit::from(CalcitList::Vector(vec![
    Calcit::Syntax(CalcitSyntax::If, file_ns_arc),
    args[0].clone(),
    then_branch,
    Calcit::Unit,
  ])))
}

/// Lower `when-not` `(when-not condition body...)` into `(if condition &unit (&let () body... &unit))`.
pub(super) fn try_lower_core_when_not_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if args.len() < 2 || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  let mut else_items = Vec::with_capacity(args.len() + 2);
  else_items.push(Calcit::Syntax(CalcitSyntax::CoreLet, Arc::clone(&file_ns_arc)));
  else_items.push(Calcit::from(CalcitList::default()));
  else_items.extend(args.iter().skip(1).cloned());
  else_items.push(Calcit::Unit);
  let else_branch = Calcit::from(CalcitList::Vector(else_items));

  Some(Calcit::from(CalcitList::Vector(vec![
    Calcit::Syntax(CalcitSyntax::If, file_ns_arc),
    args[0].clone(),
    Calcit::Unit,
    else_branch,
  ])))
}

/// Lower `if-not` `(if-not condition then [else])` with strict `&unit` 2-arg semantics.
pub(super) fn try_lower_core_if_not_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if !(2..=3).contains(&args.len()) || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }

  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  if args.len() == 2 {
    let else_branch = Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::clone(&file_ns_arc)),
      Calcit::from(CalcitList::default()),
      args[1].clone(),
      Calcit::Unit,
    ]));
    Some(Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::If, file_ns_arc),
      args[0].clone(),
      Calcit::Unit,
      else_branch,
    ])))
  } else {
    Some(Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::If, file_ns_arc),
      args[0].clone(),
      args[2].clone(),
      args[1].clone(),
    ])))
  }
}

fn lower_body_sequence(args: &CalcitList, file_ns_arc: &Arc<str>) -> Calcit {
  if args.len() == 2 {
    args[1].clone()
  } else {
    let mut items = Vec::with_capacity(args.len() + 1);
    items.push(Calcit::Syntax(CalcitSyntax::CoreLet, Arc::clone(file_ns_arc)));
    items.push(Calcit::from(CalcitList::default()));
    items.extend(args.iter().skip(1).cloned());
    Calcit::from(CalcitList::Vector(items))
  }
}

fn validate_binding_pairs(pairs: &CalcitList) -> Option<Vec<(&Calcit, &Arc<str>, &Calcit)>> {
  let mut validated = Vec::with_capacity(pairs.len());
  for pair in pairs.iter() {
    if is_top_level_spread_or_unquote(pair) {
      return None;
    }
    let Calcit::List(pair_items) = pair else {
      return None;
    };
    if pair_items.len() != 2 || is_top_level_spread_or_unquote(&pair_items[0]) || is_top_level_spread_or_unquote(&pair_items[1]) {
      return None;
    }
    let Calcit::Symbol { sym, .. } = &pair_items[0] else {
      return None;
    };
    validated.push((&pair_items[0], sym, &pair_items[1]));
  }
  Some(validated)
}

/// Lower `let?` over `Result<T, E>` with hygienic error/wildcard bindings and
/// fully-resolved `CalcitSyntax::Match` + `calcit.core/Result` imports.
pub(super) fn try_lower_core_let_try_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if args.is_empty() || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }
  let Calcit::List(pairs) = &args[0] else {
    return None;
  };
  let validated = validate_binding_pairs(pairs)?;
  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  let mut cont = lower_body_sequence(args, &file_ns_arc);
  if validated.is_empty() {
    return Some(cont);
  }

  let result_import = core_import("Result", file_ns);
  let ok_tag = Calcit::tag("ok");
  let err_tag = Calcit::tag("err");

  let steps: Vec<(Calcit, Calcit, &Calcit)> = validated
    .into_iter()
    .map(|(var_node, _sym, rhs_node)| {
      // Preserve `_` directly as an ignored payload pattern `(:ok _)` so no lexical
      // binding is introduced into the continuation scope.
      let bind_var = var_node.clone();
      let err_var = fresh_hygienic_symbol("let_try_err", file_ns, args);
      (bind_var, err_var, rhs_node)
    })
    .collect();

  for (bind_var, err_var, rhs_node) in steps.into_iter().rev() {
    let ok_pattern = Calcit::from(CalcitList::Vector(vec![ok_tag.clone(), bind_var]));
    let ok_branch = Calcit::from(CalcitList::Vector(vec![ok_pattern, cont]));
    let err_pattern = Calcit::from(CalcitList::Vector(vec![err_tag.clone(), err_var.clone()]));
    let err_value = Calcit::from(CalcitList::Vector(vec![result_import.clone(), err_tag.clone(), err_var]));
    let err_branch = Calcit::from(CalcitList::Vector(vec![err_pattern, err_value]));
    cont = Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::clone(&file_ns_arc)),
      rhs_node.clone(),
      ok_branch,
      err_branch,
    ]));
  }

  Some(cont)
}

/// Lower `let-some?` over `Option<T>` with hygienic wildcard bindings and
/// fully-resolved `CalcitSyntax::Match` + `calcit.core/Option` imports.
pub(super) fn try_lower_core_let_some_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  if args.is_empty() || args.iter().any(is_top_level_spread_or_unquote) {
    return None;
  }
  let Calcit::List(pairs) = &args[0] else {
    return None;
  };
  let validated = validate_binding_pairs(pairs)?;
  let file_ns_arc: Arc<str> = Arc::from(file_ns);
  let mut cont = lower_body_sequence(args, &file_ns_arc);
  if validated.is_empty() {
    return Some(cont);
  }

  let option_import = core_import("Option", file_ns);
  let some_tag = Calcit::tag("some");
  let none_tag = Calcit::tag("none");
  let none_pattern = Calcit::from(CalcitList::Vector(vec![none_tag.clone()]));
  let none_value = Calcit::from(CalcitList::Vector(vec![option_import, none_tag]));
  let none_branch = Calcit::from(CalcitList::Vector(vec![none_pattern, none_value]));

  for &(var_node, _sym, rhs_node) in validated.iter().rev() {
    // Preserve `_` directly as an ignored payload pattern `(:some _)` so no lexical
    // binding is introduced into the continuation scope.
    let some_pattern = Calcit::from(CalcitList::Vector(vec![some_tag.clone(), var_node.clone()]));
    let some_branch = Calcit::from(CalcitList::Vector(vec![some_pattern, cont]));
    cont = Calcit::from(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::clone(&file_ns_arc)),
      rhs_node.clone(),
      some_branch,
      none_branch.clone(),
    ]));
  }

  Some(cont)
}
