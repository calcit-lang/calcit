use std::collections::BTreeSet;

use calcit_core::calcit::{CalcitTypeAnnotation, MacroExpansionType};
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::entry_analysis::render_cirru_inline;
use super::ffi_boundary::ffi_postfix_operation;
use super::weak_types::{collect_dynamic_leaves, push_weak_type_occurrence, weak_type_detail};
use super::{UnsafeCoerceEvidence, WeakTypeIntent, WeakTypeKind, WeakTypeOccurrence, format_cirru_path};

#[derive(Debug, Clone)]
pub(super) struct WeakCodeParent {
  head: Option<String>,
  child_index: usize,
}

fn classify_code_dynamic(parent: Option<&WeakCodeParent>) -> &'static str {
  match parent.and_then(|it| it.head.as_deref()) {
    Some("assert-type") => "assert-type",
    Some("fn-type") => "fn-type",
    Some("::") => "schema-tag",
    Some("defstruct") => "defstruct",
    Some("defenum") => "defenum",
    Some("deftrait") => "deftrait",
    Some("[]") => "list-item",
    _ => "literal",
  }
}

fn classify_code_nil(parent: Option<&WeakCodeParent>) -> &'static str {
  match parent.and_then(|it| it.head.as_deref()) {
    Some("assert-type") if parent.is_some_and(|it| it.child_index == 1) => "assert-type",
    Some("if") if parent.is_some_and(|it| it.child_index == 2) => "if-then",
    Some("if") if parent.is_some_and(|it| it.child_index == 3) => "if-else",
    Some("let") | Some("&let") => "let-binding",
    Some("do") => "do-step",
    Some("[]") => "list-item",
    Some("{}") | Some("&{}") | Some("#{}") => "collection-item",
    Some("cond") | Some("case") => "branch",
    _ => "literal",
  }
}

/// Whether a source type form in `assert-type` explicitly names a `JsNullish<T>`
/// host null boundary, e.g. `(JsNullish String)`, `(quote (JsNullish JsObject))`,
/// or `(:: :js-nullish :string)`.
fn cirru_type_form_is_js_nullish(mut node: &Cirru) -> bool {
  while let Cirru::List(items) = node {
    if items.len() == 2 && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "quote") {
      node = &items[1];
      continue;
    }
    return match items.as_slice() {
      [Cirru::Leaf(head), _] => matches!(head.as_ref(), "JsNullish" | "calcit.core/JsNullish"),
      [Cirru::Leaf(head), Cirru::Leaf(tag), _] if head.as_ref() == "::" => {
        matches!(
          tag.as_ref(),
          ":js-nullish" | "'JsNullish" | "JsNullish" | "'js-nullish" | "calcit.core/JsNullish"
        )
      }
      _ => false,
    };
  }
  false
}

pub(super) fn nil_return_intent(annotation: &CalcitTypeAnnotation) -> WeakTypeIntent {
  let return_type = match annotation {
    CalcitTypeAnnotation::Fn(fn_annotation) => fn_annotation.return_type.as_ref(),
    CalcitTypeAnnotation::Macro(signature) => match &signature.expansion {
      MacroExpansionType::Expr(semantic) | MacroExpansionType::Definition(semantic) => semantic.as_ref(),
      MacroExpansionType::Dynamic | MacroExpansionType::Declarations => annotation,
    },
    other => other,
  };
  match return_type {
    CalcitTypeAnnotation::Unit => WeakTypeIntent::DeclaredUnit,
    CalcitTypeAnnotation::Nullable(_) => WeakTypeIntent::IntentionalJsFfi,
    _ => WeakTypeIntent::Unresolved,
  }
}

fn child_is_return_position(
  is_code_root: bool,
  parent_is_return_position: bool,
  head: Option<&str>,
  child_index: usize,
  child_count: usize,
) -> bool {
  if !parent_is_return_position {
    return false;
  }
  if is_code_root {
    return match head {
      Some("defn" | "defmacro" | "defcomp") => child_index >= 3 && child_index + 1 == child_count,
      Some("fn" | "macro") => child_index >= 2 && child_index + 1 == child_count,
      Some("def") => child_index == 2,
      _ => false,
    };
  }
  match head {
    Some("if") => matches!(child_index, 2 | 3),
    Some("let" | "&let") => child_index >= 2 && child_index + 1 == child_count,
    Some("do") => child_index >= 1 && child_index + 1 == child_count,
    _ => false,
  }
}

pub(super) fn code_declares_embedded_type_schema(code: &Cirru) -> bool {
  let inner = match code {
    Cirru::List(items) if items.len() == 3 && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "def") => &items[2],
    other => other,
  };
  if let Cirru::List(items) = inner
    && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defunion" | "deftype"))
  {
    let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
    let mut dynamic_leaves = vec![];
    for member in items.iter().skip(2 + clauses) {
      collect_dynamic_leaves(member, &mut vec![], &mut dynamic_leaves);
    }
    return dynamic_leaves.is_empty();
  }
  matches!(
    inner,
    Cirru::List(items)
      if matches!(
        items.first(),
        Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defstruct" | "defenum" | "deftrait" | "defimpl" | "defexternal" | "defexternal-union")
      )
  )
}

pub(super) fn classify_unsafe_coerce_source(items: &[Cirru]) -> &'static str {
  let Some(source) = items.get(1) else {
    return "missing-value";
  };
  match source {
    Cirru::Leaf(name) if name.starts_with("js/") => "raw-js-value",
    Cirru::List(parts) => match parts.first() {
      Some(Cirru::Leaf(head)) if head.starts_with("js/") => "raw-js-operation",
      Some(Cirru::Leaf(head))
        if calcit_core::ffi_boundary::js_syntax_proc_name(head.as_ref()).is_some_and(|op| matches!(op, "aget" | "js-get"))
          || head.starts_with(".-")
          || head.starts_with(".!")
          || head.starts_with(".?-")
          || head.starts_with(".?!") =>
      {
        "host-member-operation"
      }
      _ => "expression",
    },
    Cirru::Leaf(_) => "value",
  }
}

pub(super) fn is_raw_adapter_namespace(ns: &str) -> bool {
  ns == "js-ffi.raw" || ns.starts_with("js-ffi.raw.") || ns.contains(".js-ffi.raw.")
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct QuoteContext {
  quoted_depth: usize,
  quasiquoted_depth: usize,
}

impl QuoteContext {
  pub(super) fn is_quoted(self) -> bool {
    self.quoted_depth > 0 || self.quasiquoted_depth > 0
  }

  pub(super) fn for_child(self, head: Option<&str>, child_index: usize) -> Self {
    if child_index == 0 {
      return self;
    }
    match head {
      Some("quote") => Self {
        quoted_depth: self.quoted_depth + 1,
        ..self
      },
      Some("quasiquote") => Self {
        quasiquoted_depth: self.quasiquoted_depth + 1,
        ..self
      },
      Some("~" | "~@") if self.quoted_depth == 0 => Self {
        quasiquoted_depth: self.quasiquoted_depth.saturating_sub(1),
        ..self
      },
      _ => self,
    }
  }
}

// Tag spellings are type aliases only in annotation slots, not member names or
// ordinary data. Keep this source-only distinction shared by all weak-type views.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum WeakTypeContext {
  #[default]
  Code,
  Type,
  DeclarationMember,
  SchemaEntry,
}

impl WeakTypeContext {
  pub(super) fn for_child(self, head: Option<&str>, index: usize, count: usize) -> Self {
    match self {
      Self::Type if head == Some("{}") => {
        if index > 0 {
          Self::SchemaEntry
        } else {
          Self::Code
        }
      }
      Self::Type => {
        if index > 0 {
          Self::Type
        } else {
          Self::Code
        }
      }
      Self::SchemaEntry => {
        if index > 0
          && matches!(
            head,
            Some(":args" | ":return" | ":rest" | ":inputs" | ":expansion" | ":required" | ":optional")
          )
        {
          Self::Type
        } else {
          Self::Code
        }
      }
      Self::DeclarationMember if count == 1 && head.is_none() => Self::DeclarationMember,
      Self::DeclarationMember if index > 0 && head.is_some_and(|name| name.starts_with([':', '.'])) => Self::Type,
      Self::Code | Self::DeclarationMember => match head {
        Some("assert-type" | "unsafe-coerce") if index == 2 => Self::Type,
        Some(op) if calcit_core::calcit::CalcitSyntax::is_fn_type_head(op) && index > 0 && index + 1 == count => Self::Type,
        Some("defstruct" | "defenum" | "deftrait" | "defexternal" | "defexternal-union") if index >= 2 => Self::DeclarationMember,
        _ => Self::Code,
      },
    }
  }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct WeakScanState {
  pub(super) nil_return_intent: Option<WeakTypeIntent>,
  /// True when `nil_return_intent` comes from an enclosing `(assert-type <expr> (JsNullish <T>))`,
  /// so result-position `nil`s preserve `code-nil:assert-type` provenance.
  pub(super) nil_from_js_nullish_assert: bool,
  /// True when scanning a 2-element `match` branch pair `(pattern body)` in result position;
  /// only index 1 (`body`) inherits result position, not index 0 (`pattern`).
  pub(super) in_match_branch: bool,
  pub(super) quote_context: QuoteContext,
  pub(super) type_context: WeakTypeContext,
}

pub(super) fn scan_cirru_weak_types(
  node: &Cirru,
  root: &str,
  path: &mut Vec<usize>,
  parent: Option<&WeakCodeParent>,
  state: WeakScanState,
  selected: &BTreeSet<WeakTypeKind>,
  occurrences: &mut Vec<WeakTypeOccurrence>,
) {
  match node {
    Cirru::Leaf(text) => {
      let is_dynamic = text.as_ref() == ":dynamic";
      if is_dynamic && root == "schema" && selected.contains(&WeakTypeKind::SchemaDynamic) {
        push_weak_type_occurrence(
          occurrences,
          WeakTypeKind::SchemaDynamic,
          weak_type_detail(WeakTypeKind::SchemaDynamic, "raw-schema"),
          format_cirru_path(root, path),
        );
      } else if is_dynamic
        && root == "code"
        && state.type_context == WeakTypeContext::Type
        && selected.contains(&WeakTypeKind::CodeDynamic)
        && !state.quote_context.is_quoted()
      {
        let detail = classify_code_dynamic(parent).to_owned();
        push_weak_type_occurrence(
          occurrences,
          WeakTypeKind::CodeDynamic,
          weak_type_detail(WeakTypeKind::CodeDynamic, &detail),
          format_cirru_path(root, path),
        );
      } else if text.as_ref() == "nil"
        && root == "code"
        && selected.contains(&WeakTypeKind::CodeNil)
        && !state.quote_context.is_quoted()
      {
        let nil_detail = if state.nil_from_js_nullish_assert {
          "assert-type"
        } else {
          classify_code_nil(parent)
        };
        push_weak_type_occurrence(
          occurrences,
          WeakTypeKind::CodeNil,
          weak_type_detail(WeakTypeKind::CodeNil, nil_detail),
          format_cirru_path(root, path),
        );
        if let (Some(intent), Some(occurrence)) = (state.nil_return_intent, occurrences.last_mut()) {
          occurrence.intent = intent;
        }
      }
    }
    Cirru::List(items) => {
      let head = items.first().and_then(|item| match item {
        Cirru::Leaf(text) => Some(text.to_string()),
        _ => None,
      });
      if root == "code"
        && selected.contains(&WeakTypeKind::CodeNil)
        && matches!(head.as_deref(), Some(";nil"))
        && !state.quote_context.is_quoted()
      {
        let nil_detail = if state.nil_from_js_nullish_assert {
          "assert-type"
        } else {
          classify_code_nil(parent)
        };
        push_weak_type_occurrence(
          occurrences,
          WeakTypeKind::CodeNil,
          weak_type_detail(WeakTypeKind::CodeNil, &format!("nil-macro:{nil_detail}")),
          format_cirru_path(root, path),
        );
        if let (Some(intent), Some(occurrence)) = (state.nil_return_intent, occurrences.last_mut()) {
          // `;nil` is a legacy spelling of Nil. It inherits a declared return
          // intent only when structural analysis proves that it is returned.
          occurrence.intent = intent;
        }
      }
      if root == "code"
        && selected.contains(&WeakTypeKind::UnsafeCoerce)
        && matches!(head.as_deref(), Some("unsafe-coerce"))
        && !state.quote_context.is_quoted()
      {
        let target = items
          .get(2)
          .map(render_cirru_inline)
          .unwrap_or_else(|| "<missing-target>".to_owned());
        occurrences.push(WeakTypeOccurrence {
          kind: WeakTypeKind::UnsafeCoerce,
          intent: WeakTypeIntent::ExplicitUnsafe,
          detail: format!("unsafe-coerce:target={target}"),
          path: format_cirru_path(root, path),
          unsafe_evidence: Some(UnsafeCoerceEvidence {
            source_form: classify_unsafe_coerce_source(items).to_owned(),
            target_schema: target,
            js_ffi_feature: false,
            raw_adapter_namespace: false,
          }),
        });
      }
      let assert_type_js_nullish = root == "code"
        && !state.quote_context.is_quoted()
        && head.as_deref() == Some("assert-type")
        && items.len() == 3
        && items.get(2).is_some_and(cirru_type_form_is_js_nullish);
      for (idx, item) in items.iter().enumerate() {
        path.push(idx);
        let next_parent = WeakCodeParent {
          head: head.clone(),
          child_index: idx,
        };
        let is_code_root = root == "code" && path.len() == 1;
        let (child_nil_return_intent, child_from_js_nullish_assert, child_in_match_branch) = if assert_type_js_nullish && idx == 1 {
          (Some(WeakTypeIntent::IntentionalJsFfi), true, false)
        } else if state.in_match_branch {
          if idx == 1 {
            (state.nil_return_intent, state.nil_from_js_nullish_assert, false)
          } else {
            (None, false, false)
          }
        } else if !is_code_root
          && state.nil_return_intent.is_some()
          && head.as_deref() == Some("match")
          && idx >= 2
          && matches!(item, Cirru::List(pair) if pair.len() == 2)
        {
          (state.nil_return_intent, state.nil_from_js_nullish_assert, true)
        } else {
          let child_return_position =
            child_is_return_position(is_code_root, state.nil_return_intent.is_some(), head.as_deref(), idx, items.len());
          if child_return_position {
            (state.nil_return_intent, state.nil_from_js_nullish_assert, false)
          } else {
            (None, false, false)
          }
        };
        let child_state = WeakScanState {
          nil_return_intent: child_nil_return_intent,
          nil_from_js_nullish_assert: child_from_js_nullish_assert,
          in_match_branch: child_in_match_branch,
          quote_context: state.quote_context.for_child(head.as_deref(), idx),
          type_context: state.type_context.for_child(head.as_deref(), idx, items.len()),
        };
        scan_cirru_weak_types(item, root, path, Some(&next_parent), child_state, selected, occurrences);
        path.pop();
      }
    }
  }
}

/// Which schema positions of a `:js-ffi` function touch host operations.
///
/// This reads source only. A parameter reaches the host when it appears inside
/// a host operation, directly or through `let` bindings; the return reaches the
/// host when a tail expression contains a host operation or a binding derived
/// from one. Calls into other adapters, imported JS module functions and
/// external-object methods written as `.method` are not followed, so those
/// positions count as non-host.
pub(super) struct JsFfiHostReach {
  pub(super) params: Vec<bool>,
  pub(super) rest: Option<bool>,
  pub(super) ret: bool,
}

impl JsFfiHostReach {
  pub(super) fn schema_path_reaches_host(&self, path: &str) -> bool {
    let position = |prefix: &str| {
      path
        .strip_prefix(prefix)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('.'))
    };
    if let Some(tail) = path.strip_prefix("schema.args.") {
      let index = tail.split('.').next().and_then(|idx| idx.parse::<usize>().ok());
      return index.and_then(|idx| self.params.get(idx).copied()).unwrap_or(true);
    }
    if position("schema.rest") {
      return self.rest.unwrap_or(true);
    }
    if position("schema.return") {
      return self.ret;
    }
    true
  }
}

fn is_js_host_head(head: &str) -> bool {
  head.starts_with(".-")
    || head.starts_with(".!")
    || head.starts_with(".?-")
    || head.starts_with(".?!")
    || head.starts_with("js/")
    || head.starts_with("calcit.js/")
    || ffi_postfix_operation(head).is_some()
    || matches!(
      head,
      "aget"
        | "aset"
        | "js-get"
        | "js-set"
        | "js-delete"
        | "exists?"
        | "instance?"
        | "&js-object"
        | "js-array"
        | "js-await"
        | "js-for-await"
        | "new"
        | "set!"
        | "to-calcit-data"
        | "to-js-data"
        | "&raw-code"
        | "js-cast"
        | "try-js-cast"
        | "unsafe-coerce"
    )
}

fn collect_cirru_leaves<'a>(code: &'a Cirru, leaves: &mut BTreeSet<&'a str>) {
  match code {
    Cirru::Leaf(leaf) => {
      leaves.insert(leaf.as_ref());
    }
    Cirru::List(items) => items.iter().for_each(|item| collect_cirru_leaves(item, leaves)),
  }
}

/// Collects leaves used by host operations and `let` bindings as `(name, value)`.
fn collect_js_host_uses<'a>(code: &'a Cirru, host_leaves: &mut BTreeSet<&'a str>, bindings: &mut Vec<(&'a str, &'a Cirru)>) {
  let Cirru::List(items) = code else {
    // A postfix access such as `node.!focus` names its receiver inside the leaf.
    if let Cirru::Leaf(leaf) = code
      && let Some((receiver, ..)) = ffi_postfix_operation(leaf)
    {
      host_leaves.insert(&leaf[..receiver.len()]);
    }
    return;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) if is_js_host_head(head) => collect_cirru_leaves(code, host_leaves),
    Some(Cirru::Leaf(head)) if head.as_ref() == "let" => {
      if let Some(Cirru::List(pairs)) = items.get(1) {
        for pair in pairs {
          if let Cirru::List(pair) = pair
            && let [Cirru::Leaf(name), value] = pair.as_slice()
          {
            bindings.push((name.as_ref(), value));
          }
        }
      }
    }
    Some(Cirru::Leaf(head)) if head.as_ref() == "&let" => {
      if let Some(Cirru::List(pair)) = items.get(1)
        && let [Cirru::Leaf(name), value] = pair.as_slice()
      {
        bindings.push((name.as_ref(), value));
      }
    }
    _ => {}
  }
  items.iter().for_each(|item| collect_js_host_uses(item, host_leaves, bindings));
}

fn cirru_contains_host_value(code: &Cirru, host_values: &BTreeSet<&str>) -> bool {
  match code {
    Cirru::Leaf(leaf) => leaf.starts_with("js/") || ffi_postfix_operation(leaf).is_some() || host_values.contains(leaf.as_ref()),
    Cirru::List(items) => {
      matches!(items.first(), Some(Cirru::Leaf(head)) if is_js_host_head(head))
        || items.iter().any(|item| cirru_contains_host_value(item, host_values))
    }
  }
}

fn collect_tail_expressions<'a>(code: &'a Cirru, is_code_root: bool, tails: &mut Vec<&'a Cirru>) {
  let Cirru::List(items) = code else {
    if !is_code_root {
      tails.push(code);
    }
    return;
  };
  let head = match items.first() {
    Some(Cirru::Leaf(head)) => Some(head.as_ref()),
    _ => None,
  };
  let mut descended = false;
  for (idx, item) in items.iter().enumerate() {
    if child_is_return_position(is_code_root, true, head, idx, items.len()) {
      descended = true;
      collect_tail_expressions(item, false, tails);
    }
  }
  if !descended && !is_code_root {
    tails.push(code);
  }
}

pub(super) fn js_ffi_host_reach(code: &Cirru) -> Option<JsFfiHostReach> {
  let Cirru::List(items) = code else {
    return None;
  };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defn" || head.as_ref() == "defcomp") {
    return None;
  }
  let Some(Cirru::List(raw_params)) = items.get(2) else {
    return None;
  };
  let body = &items[3..];
  let mut host_leaves = BTreeSet::new();
  let mut bindings = vec![];
  body
    .iter()
    .for_each(|form| collect_js_host_uses(form, &mut host_leaves, &mut bindings));

  // A binding that feeds a host operation makes its inputs host-facing too.
  loop {
    let before = host_leaves.len();
    for (name, value) in &bindings {
      if host_leaves.contains(name) {
        collect_cirru_leaves(value, &mut host_leaves);
      }
    }
    if host_leaves.len() == before {
      break;
    }
  }
  // A binding computed from a host operation carries a host value forward.
  let mut host_values = BTreeSet::new();
  loop {
    let before = host_values.len();
    for (name, value) in &bindings {
      if cirru_contains_host_value(value, &host_values) {
        host_values.insert(*name);
      }
    }
    if host_values.len() == before {
      break;
    }
  }

  let mut params = vec![];
  let mut rest = None;
  let mut after_rest_marker = false;
  for param in raw_params {
    let Cirru::Leaf(name) = param else {
      return None;
    };
    match name.as_ref() {
      "&" => after_rest_marker = true,
      "?" | "[]" | "," => {}
      name if after_rest_marker => rest = Some(host_leaves.contains(name)),
      name => params.push(host_leaves.contains(name)),
    }
  }
  let mut tails = vec![];
  collect_tail_expressions(code, true, &mut tails);
  let ret = tails.iter().any(|tail| cirru_contains_host_value(tail, &host_values));
  Some(JsFfiHostReach { params, rest, ret })
}
