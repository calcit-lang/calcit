//! Read-only static hygiene inventory for `calcit analyze weak-types`.
//!
//! Tracks JS/dynamic-era patterns that remain hidden when `summary.hits == 0`
//! without altering `summary.hits`, `summary.kinds`, or `summary.intents`.

use std::collections::HashSet;

use calcit_core::calcit::{CalcitTypeAnnotation, MacroExpansionType, MacroSyntaxType};
use calcit_core::ffi_boundary::js_syntax_proc_name;
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::{AnalysisScope, QuoteContext, WeakTypeContext, format_cirru_path, visit_scoped_definitions};
use crate::cli_args::WeakTypesCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HygieneCategory {
  DeprecatedTry,
  UnsafeUnwrap,
  RuntimeTypePredicate,
  UntypedJsAccess,
}

impl HygieneCategory {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::DeprecatedTry => "deprecated-try",
      Self::UnsafeUnwrap => "unsafe-unwrap",
      Self::RuntimeTypePredicate => "runtime-type-predicate",
      Self::UntypedJsAccess => "untyped-js-access",
    }
  }

  fn suggestion(self) -> &'static str {
    match self {
      Self::DeprecatedTry => {
        "Deprecated `(try ...)` relies on dynamic exception trapping; return `Result` and compose with `let?` / `match`, or use `try-js` at a `:js-ffi` host boundary."
      }
      Self::UnsafeUnwrap => {
        "Avoid `.unwrap` / `option:unwrap` / `result:unwrap` in `:code` (traps on `None`/`Err`); handle with `match`, `let-some?`, `let?`, `.unwrap-or`, or `.unwrap-or-else`."
      }
      Self::RuntimeTypePredicate => {
        "Avoid runtime type predicates (`map?`, `list?`, `nil?`, etc.) inside `:open` boundaries; prefer closed `defenum`/`defstruct` with `match`, `Option`/`Result`, or `Any` (`any:downcast`) / `(Dyn Trait)`."
      }
      Self::UntypedJsAccess => {
        "Replace bare dynamic JS access (`.-`, `.!`, `aget`, `aset`, `js-get`, `js-set`) with a typed `defexternal` trait or `JsValue` (`js-value:as-*`) / `try-js-cast` boundary."
      }
    }
  }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HygieneSummary {
  pub deprecated_try: usize,
  pub unsafe_unwrap: usize,
  pub runtime_type_predicate: usize,
  pub untyped_js_access: usize,
  pub total: usize,
}

impl HygieneSummary {
  fn record(&mut self, category: HygieneCategory) {
    match category {
      HygieneCategory::DeprecatedTry => self.deprecated_try += 1,
      HygieneCategory::UnsafeUnwrap => self.unsafe_unwrap += 1,
      HygieneCategory::RuntimeTypePredicate => self.runtime_type_predicate += 1,
      HygieneCategory::UntypedJsAccess => self.untyped_js_access += 1,
    }
    self.total += 1;
  }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HygieneFinding {
  pub ns: String,
  pub def: String,
  pub category: HygieneCategory,
  pub symbol: String,
  pub path: String,
  pub suggestion: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct HygieneReport {
  pub summary: HygieneSummary,
  pub findings: Vec<HygieneFinding>,
}

enum CowShadow<'a> {
  Borrowed(&'a HashSet<String>),
  Owned(HashSet<String>),
}

impl CowShadow<'_> {
  fn as_ref(&self) -> &HashSet<String> {
    match self {
      Self::Borrowed(set) => set,
      Self::Owned(set) => set,
    }
  }

  fn to_mut(&mut self) -> &mut HashSet<String> {
    if let Self::Borrowed(set) = self {
      *self = Self::Owned((*set).clone());
    }
    match self {
      Self::Owned(set) => set,
      Self::Borrowed(_) => unreachable!("converted to owned"),
    }
  }
}

fn leaf(node: &Cirru) -> Option<&str> {
  match node {
    Cirru::Leaf(text) => Some(text.as_ref()),
    Cirru::List(_) => None,
  }
}

fn resolve_core_symbol<'a>(raw: &'a str, shadowed: &HashSet<String>) -> Option<&'a str> {
  if let Some(qualified) = raw.strip_prefix("calcit.core/") {
    return Some(qualified);
  }
  if raw.contains('/') || shadowed.contains(raw) {
    None
  } else {
    Some(raw)
  }
}

fn resolve_js_proc<'a>(raw: &'a str, shadowed: &HashSet<String>) -> Option<&'a str> {
  if raw.starts_with("calcit.js/") {
    return js_syntax_proc_name(raw).filter(|op| matches!(*op, "aget" | "aset" | "js-get" | "js-set"));
  }
  if raw.contains('/') || shadowed.contains(raw) {
    return None;
  }
  js_syntax_proc_name(raw).filter(|op| matches!(*op, "aget" | "aset" | "js-get" | "js-set"))
}

fn is_valid_method_symbol(s: &str) -> bool {
  !s.is_empty()
    && !s.chars().next().is_some_and(|ch| ch.is_ascii_digit())
    && s
      .chars()
      .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '?' | '!' | '*'))
}

fn split_postfix_hygiene_leaf(raw: &str) -> Option<(HygieneCategory, String)> {
  if raw.starts_with(['|', '"', '\'', ':', '~', '@', '.', ';']) || raw.contains('/') {
    return None;
  }
  // Check optional JS access markers first so `.?-`/`.?!` are never misread as `.-`/`.!`.
  if raw.contains(".?-") || raw.contains(".?!") {
    return None;
  }
  for marker in [".-", ".!"] {
    if let Some((receiver, member)) = raw.split_once(marker)
      && is_valid_method_symbol(receiver)
      && is_valid_method_symbol(member)
    {
      return Some((HygieneCategory::UntypedJsAccess, format!("{marker}{member}")));
    }
  }
  if let Some((receiver, method)) = raw.split_once('.')
    && method == "unwrap"
    && is_valid_method_symbol(receiver)
  {
    return Some((HygieneCategory::UnsafeUnwrap, ".unwrap".to_owned()));
  }
  None
}

fn is_runtime_type_predicate(name: &str) -> bool {
  matches!(
    name,
    "type-of"
      | "&type-of"
      | "data-view"
      | "bool?"
      | "number?"
      | "string?"
      | "tag?"
      | "symbol?"
      | "list?"
      | "map?"
      | "set?"
      | "fn?"
      | "struct?"
      | "&struct?"
      | "enum?"
      | "tuple?"
      | "buffer?"
      | "buf-list?"
      | "ref?"
      | "struct-def?"
      | "enum-def?"
      | "nil?"
      | "non-nil?"
  )
}

fn classify_leaf_hygiene(raw: &str, shadowed: &HashSet<String>, is_open: bool) -> Option<(HygieneCategory, String)> {
  if raw == ".unwrap" {
    return Some((HygieneCategory::UnsafeUnwrap, ".unwrap".to_owned()));
  }
  if raw.starts_with(".-") || raw.starts_with(".!") {
    return Some((HygieneCategory::UntypedJsAccess, raw.to_owned()));
  }
  if let Some(postfix) = split_postfix_hygiene_leaf(raw) {
    return Some(postfix);
  }
  if let Some(js_op) = resolve_js_proc(raw, shadowed) {
    return Some((HygieneCategory::UntypedJsAccess, js_op.to_owned()));
  }
  if let Some(core_symbol) = resolve_core_symbol(raw, shadowed) {
    if matches!(core_symbol, "option:unwrap" | "result:unwrap") {
      return Some((HygieneCategory::UnsafeUnwrap, core_symbol.to_owned()));
    }
    if is_open && is_runtime_type_predicate(core_symbol) {
      return Some((HygieneCategory::RuntimeTypePredicate, core_symbol.to_owned()));
    }
  }
  None
}

fn classify_list_head_hygiene(head: &str, shadowed: &HashSet<String>, is_open: bool) -> Option<(HygieneCategory, String)> {
  if resolve_core_symbol(head, shadowed) == Some("try") {
    return Some((HygieneCategory::DeprecatedTry, "try".to_owned()));
  }
  classify_leaf_hygiene(head, shadowed, is_open)
}

fn classify_infix_method_hygiene(second: &str) -> Option<(HygieneCategory, String)> {
  if second == ".unwrap" {
    Some((HygieneCategory::UnsafeUnwrap, ".unwrap".to_owned()))
  } else if second.starts_with(".-") || second.starts_with(".!") {
    Some((HygieneCategory::UntypedJsAccess, second.to_owned()))
  } else {
    None
  }
}

fn collect_binding_names(node: &Cirru, target: &mut HashSet<String>) {
  match node {
    Cirru::Leaf(name) => {
      let name = name.as_ref();
      if !matches!(name, "&" | "?" | "[]" | "{}") && !name.starts_with([':', '|', '"', '\'']) {
        target.insert(name.to_owned());
      }
    }
    Cirru::List(items) => {
      for item in items {
        collect_binding_names(item, target);
      }
    }
  }
}

fn schema_has_open_annotation(annotation: &CalcitTypeAnnotation) -> bool {
  match annotation {
    CalcitTypeAnnotation::Fn(fn_annot) => {
      fn_annot.open_reason.0.is_some()
        || fn_annot.arg_types.iter().any(|arg| schema_has_open_annotation(arg.as_ref()))
        || schema_has_open_annotation(fn_annot.return_type.as_ref())
        || fn_annot.rest_type.as_deref().is_some_and(schema_has_open_annotation)
        || fn_annot.cases.iter().any(|case| {
          case.open_reason.0.is_some()
            || case.arg_types.iter().any(|arg| schema_has_open_annotation(arg.as_ref()))
            || schema_has_open_annotation(case.return_type.as_ref())
            || case.rest_type.as_deref().is_some_and(schema_has_open_annotation)
        })
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => open_reason.0.is_some() || schema_has_open_annotation(inner.as_ref()),
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => schema_has_open_annotation(inner.as_ref()),
    CalcitTypeAnnotation::Map(key, value) => schema_has_open_annotation(key.as_ref()) || schema_has_open_annotation(value.as_ref()),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| schema_has_open_annotation(item.as_ref())),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.iter().any(|arg| schema_has_open_annotation(arg.as_ref()))
    }
    CalcitTypeAnnotation::Macro(signature) => {
      let check_syntax = |slot: &MacroSyntaxType| match slot {
        MacroSyntaxType::Expr(semantic) => schema_has_open_annotation(semantic.as_ref()),
        _ => false,
      };
      signature.required_inputs.iter().any(check_syntax)
        || signature.optional_inputs.iter().any(check_syntax)
        || signature.rest_input.as_ref().is_some_and(check_syntax)
        || match &signature.expansion {
          MacroExpansionType::Expr(semantic) | MacroExpansionType::Definition(semantic) => {
            schema_has_open_annotation(semantic.as_ref())
          }
          MacroExpansionType::Dynamic | MacroExpansionType::Declarations => false,
        }
    }
    _ => false,
  }
}

fn cirru_contains_open_clause(node: &Cirru) -> bool {
  let Cirru::List(items) = node else {
    return false;
  };
  if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":open") && items.len() >= 2 {
    return true;
  }
  items.iter().any(cirru_contains_open_clause)
}

fn code_has_open_annotation(node: &Cirru, quote: QuoteContext) -> bool {
  let Cirru::List(items) = node else {
    return false;
  };
  let head = items.first().and_then(leaf);
  if !quote.is_quoted() && matches!(head, Some(";" | "cirru-quote")) {
    return false;
  }
  if !quote.is_quoted() && head.is_some_and(calcit_core::calcit::CalcitSyntax::is_fn_type_head) {
    return items.iter().skip(1).any(cirru_contains_open_clause);
  }
  items
    .iter()
    .enumerate()
    .any(|(index, child)| code_has_open_annotation(child, quote.for_child(head, index)))
}

fn entry_has_open_annotation(entry: &snapshot::CodeEntry) -> bool {
  schema_has_open_annotation(entry.schema.as_ref())
    || entry.tags.iter().any(|tag| tag.ref_str() == "open")
    || code_has_open_annotation(&entry.code, QuoteContext::default())
}

struct RawHygieneFinding {
  category: HygieneCategory,
  symbol: String,
  path: Vec<usize>,
}

fn scan_cirru_hygiene(
  node: &Cirru,
  path: &mut Vec<usize>,
  quote: QuoteContext,
  type_context: WeakTypeContext,
  shadowed: &HashSet<String>,
  is_open: bool,
  findings: &mut Vec<RawHygieneFinding>,
) {
  match node {
    Cirru::Leaf(text) => {
      if !quote.is_quoted()
        && type_context == WeakTypeContext::Code
        && let Some((category, symbol)) = classify_leaf_hygiene(text.as_ref(), shadowed, is_open)
      {
        findings.push(RawHygieneFinding {
          category,
          symbol,
          path: path.clone(),
        });
      }
    }
    Cirru::List(items) => {
      let head = items.first().and_then(leaf);
      let core_head = head.and_then(|name| resolve_core_symbol(name, shadowed));

      if !quote.is_quoted() && matches!(core_head, Some(";" | "cirru-quote")) {
        return;
      }
      if !quote.is_quoted()
        && type_context == WeakTypeContext::Code
        && matches!(
          core_head,
          Some("defstruct" | "defenum" | "deftrait" | "defexternal" | "defunion" | "defexternal-union" | "deftype")
        )
      {
        return;
      }
      if !quote.is_quoted()
        && type_context == WeakTypeContext::Code
        && head.is_some_and(calcit_core::calcit::CalcitSyntax::is_fn_type_head)
      {
        return;
      }

      if !quote.is_quoted() && type_context == WeakTypeContext::Code && core_head == Some("defimpl") {
        for (index, member) in items.iter().enumerate().skip(3) {
          let Cirru::List(member_items) = member else {
            continue;
          };
          let is_method_decl = matches!(member_items.first(), Some(Cirru::Leaf(name)) if name.starts_with('.'));
          path.push(index);
          for (member_idx, child) in member_items.iter().enumerate() {
            if is_method_decl && member_idx == 0 {
              continue;
            }
            path.push(member_idx);
            scan_cirru_hygiene(
              child,
              path,
              quote.for_child(core_head, index),
              WeakTypeContext::Code,
              shadowed,
              is_open,
              findings,
            );
            path.pop();
          }
          path.pop();
        }
        return;
      }

      let mut skip_head_leaf = false;
      let mut skip_infix_leaf = false;

      if !quote.is_quoted() && type_context == WeakTypeContext::Code {
        if let Some(head_str) = head
          && let Some((category, symbol)) = classify_list_head_hygiene(head_str, shadowed, is_open)
        {
          findings.push(RawHygieneFinding {
            category,
            symbol,
            path: path.clone(),
          });
          skip_head_leaf = true;
        } else if items.len() >= 2
          && let Some(second_str) = items.get(1).and_then(leaf)
          && let Some((category, symbol)) = classify_infix_method_hygiene(second_str)
        {
          findings.push(RawHygieneFinding {
            category,
            symbol,
            path: path.clone(),
          });
          skip_infix_leaf = true;
        }
      }

      let mut inner_shadowed = CowShadow::Borrowed(shadowed);
      if !quote.is_quoted() && type_context == WeakTypeContext::Code {
        match core_head {
          Some("defn" | "defmacro" | "defcomp") => {
            if let Some(params) = items.get(2) {
              collect_binding_names(params, inner_shadowed.to_mut());
            }
          }
          Some("fn" | "macro") => {
            if let Some(params) = items.get(1) {
              collect_binding_names(params, inner_shadowed.to_mut());
            }
          }
          Some("let" | "let?" | "let-some?") => {
            if let Some(Cirru::List(bindings)) = items.get(1) {
              for (bind_idx, binding) in bindings.iter().enumerate() {
                path.push(1);
                path.push(bind_idx);
                if let Cirru::List(pair) = binding
                  && let Some(value) = pair.get(1)
                {
                  path.push(1);
                  scan_cirru_hygiene(
                    value,
                    path,
                    quote.for_child(core_head, 1),
                    type_context.for_child(head, 1, items.len()),
                    inner_shadowed.as_ref(),
                    is_open,
                    findings,
                  );
                  path.pop();
                }
                path.pop();
                path.pop();
                if let Cirru::List(pair) = binding
                  && let Some(binder) = pair.first()
                {
                  collect_binding_names(binder, inner_shadowed.to_mut());
                }
              }
            }
            for (index, child) in items.iter().enumerate().skip(2) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            return;
          }
          Some("&let") => {
            if let Some(Cirru::List(pair)) = items.get(1) {
              if let Some(value) = pair.get(1) {
                path.push(1);
                path.push(1);
                scan_cirru_hygiene(
                  value,
                  path,
                  quote.for_child(core_head, 1),
                  type_context.for_child(head, 1, items.len()),
                  inner_shadowed.as_ref(),
                  is_open,
                  findings,
                );
                path.pop();
                path.pop();
              }
              if let Some(binder) = pair.first() {
                collect_binding_names(binder, inner_shadowed.to_mut());
              }
            }
            for (index, child) in items.iter().enumerate().skip(2) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            return;
          }
          Some("let[]" | "let{}") => {
            if let Some(value) = items.get(2) {
              path.push(2);
              scan_cirru_hygiene(
                value,
                path,
                quote.for_child(core_head, 2),
                type_context.for_child(head, 2, items.len()),
                inner_shadowed.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            if let Some(binding_pattern) = items.get(1) {
              collect_binding_names(binding_pattern, inner_shadowed.to_mut());
            }
            for (index, child) in items.iter().enumerate().skip(3) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            return;
          }
          Some("match") => {
            if let Some(scrutinee) = items.get(1) {
              path.push(1);
              scan_cirru_hygiene(
                scrutinee,
                path,
                quote.for_child(core_head, 1),
                type_context.for_child(head, 1, items.len()),
                inner_shadowed.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            for (clause_idx, clause) in items.iter().enumerate().skip(2) {
              let Cirru::List(clause_items) = clause else {
                continue;
              };
              let mut clause_shadowed = inner_shadowed.as_ref().clone();
              if let Some(pattern) = clause_items.first() {
                collect_binding_names(pattern, &mut clause_shadowed);
              }
              path.push(clause_idx);
              for (expr_idx, expr) in clause_items.iter().enumerate().skip(1) {
                path.push(expr_idx);
                scan_cirru_hygiene(
                  expr,
                  path,
                  quote.for_child(core_head, clause_idx),
                  WeakTypeContext::Code,
                  &clause_shadowed,
                  is_open,
                  findings,
                );
                path.pop();
              }
              path.pop();
            }
            return;
          }
          _ => {}
        }
      }

      for (index, child) in items.iter().enumerate() {
        if index == 0
          && (skip_head_leaf || (matches!(child, Cirru::Leaf(_)) && !quote.is_quoted() && type_context == WeakTypeContext::Code))
        {
          continue;
        }
        if index == 1 && skip_infix_leaf {
          continue;
        }
        let is_definition_name = index == 1
          && matches!(
            core_head,
            Some("defn" | "defmacro" | "defcomp" | "def" | "defatom" | "defref" | "defwasm-export" | "defwasm-import")
          );
        let is_param_list = (matches!(core_head, Some("defn" | "defmacro" | "defcomp")) && index == 2)
          || (matches!(core_head, Some("fn" | "macro")) && index == 1);
        if !quote.is_quoted() && type_context == WeakTypeContext::Code && (is_definition_name || is_param_list) {
          continue;
        }
        path.push(index);
        scan_cirru_hygiene(
          child,
          path,
          quote.for_child(core_head, index),
          type_context.for_child(head, index, items.len()),
          inner_shadowed.as_ref(),
          is_open,
          findings,
        );
        path.pop();
      }
    }
  }
}

pub fn analyze_entry_hygiene(ns: &str, def_name: &str, entry: &snapshot::CodeEntry) -> Vec<HygieneFinding> {
  let is_open = entry_has_open_annotation(entry);
  let mut raw_findings = Vec::new();
  let shadowed = HashSet::new();
  scan_cirru_hygiene(
    &entry.code,
    &mut Vec::new(),
    QuoteContext::default(),
    WeakTypeContext::Code,
    &shadowed,
    is_open,
    &mut raw_findings,
  );
  raw_findings
    .into_iter()
    .map(|finding| HygieneFinding {
      ns: ns.to_owned(),
      def: def_name.to_owned(),
      category: finding.category,
      symbol: finding.symbol,
      path: format_cirru_path("code", &finding.path),
      suggestion: finding.category.suggestion(),
    })
    .collect()
}

pub fn collect_hygiene_report(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<HygieneReport, String> {
  let mut report = HygieneReport::default();
  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| {
      for finding in analyze_entry_hygiene(namespace, definition, entry) {
        report.summary.record(finding.category);
        report.findings.push(finding);
      }
    },
  )?;
  report
    .findings
    .sort_by(|left, right| left.ns.cmp(&right.ns).then(left.def.cmp(&right.def)));
  Ok(report)
}
