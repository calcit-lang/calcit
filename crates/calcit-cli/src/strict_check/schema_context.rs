use std::collections::BTreeMap;

use calcit_core::calcit::{CORE_NS, Calcit};
use calcit_core::{program, snapshot};
use cirru_parser::Cirru;

use crate::cli_handlers::{format_definition_schema_oneline, lookup_special_builtin_schema_oneline};

use super::report::render_diagnostic_snippet;
use super::types::{CheckData, CheckDiagnostic, SchemaContextEntry};

#[derive(Debug, Clone, PartialEq, Eq)]
enum CalleeRef {
  Definition {
    ns: String,
    def: String,
  },
  TraitMethod {
    trait_ns: String,
    trait_def: String,
    method: String,
  },
}

impl CalleeRef {
  fn symbol(&self) -> String {
    match self {
      Self::Definition { ns, def } => format!("{ns}/{def}"),
      Self::TraitMethod {
        trait_ns,
        trait_def,
        method,
      } => format!("{trait_ns}/{trait_def}/.{method}"),
    }
  }

  fn lookup_schema(&self) -> Option<String> {
    match self {
      Self::Definition { ns, def } => lookup_canonical_schema(ns, def),
      Self::TraitMethod {
        trait_ns,
        trait_def,
        method,
      } => lookup_trait_method_schema(trait_ns, trait_def, method),
    }
  }
}

/// Enrich diagnostics in `data` with compact call-site snippets, caller/callee
/// symbol references, and a deduplicated `schemas` table.
pub(super) fn attach_schema_context(data: &mut CheckData) {
  let mut schemas_map: BTreeMap<String, String> = BTreeMap::new();

  for result in &mut data.definitions {
    for diag in &mut result.diagnostics {
      diag.snippet = render_diagnostic_snippet(&diag.definition, &diag.path);
      let Some((caller_ns, caller_def)) = diag.definition.split_once('/') else {
        continue;
      };
      if let Some(caller_schema) = lookup_canonical_schema(caller_ns, caller_def) {
        schemas_map.entry(diag.definition.clone()).or_insert(caller_schema);
        diag.caller = Some(diag.definition.clone());
      }
      if let Some(callee) = extract_callee(diag, caller_ns, caller_def) {
        let callee_symbol = callee.symbol();
        if let Some(callee_schema) = callee.lookup_schema() {
          schemas_map.entry(callee_symbol.clone()).or_insert(callee_schema);
        }
        diag.callee = Some(callee_symbol);
      }
    }
  }

  data.include_schemas = true;
  data.schemas = schemas_map
    .into_iter()
    .map(|(symbol, schema)| SchemaContextEntry { symbol, schema })
    .collect();
}

fn lookup_canonical_schema(ns: &str, def: &str) -> Option<String> {
  let schema = program::lookup_def_schema(ns, def);
  if let Some(formatted) = format_definition_schema_oneline(&schema) {
    return Some(formatted);
  }
  lookup_special_builtin_schema_oneline(ns, def)
}

fn lookup_trait_method_schema(trait_ns: &str, trait_def: &str, method: &str) -> Option<String> {
  let compiled = program::lookup_compiled_def(trait_ns, trait_def)?;
  let Calcit::Trait(trait_val) = compiled.preprocessed_code else {
    return None;
  };
  let method_type = trait_val.lookup_method_type(method)?;
  format_definition_schema_oneline(&method_type)
}

fn def_exists_or_has_schema(ns: &str, def: &str) -> bool {
  if program::lookup_def_code(ns, def).is_some() {
    return true;
  }
  let schema = program::lookup_def_schema(ns, def);
  if !snapshot::schema_annotation_is_missing(&schema) {
    return true;
  }
  lookup_special_builtin_schema_oneline(ns, def).is_some()
}

fn is_non_callee_token(token: &str) -> bool {
  if token.is_empty() {
    return true;
  }
  if token.starts_with('|')
    || token.starts_with('"')
    || token.starts_with(':')
    || token.starts_with('.')
    || token.chars().next().is_some_and(|c| c.is_ascii_digit())
  {
    return true;
  }
  matches!(
    token,
    "defn"
      | "defmacro"
      | "def"
      | "fn"
      | "let"
      | "do"
      | "if"
      | "cond"
      | "case"
      | "case-default"
      | "quote"
      | "quasiquote"
      | "defstruct"
      | "defenum"
      | "deftrait"
      | "defimpl"
      | "defunion"
      | "ns"
      | "recur"
      | "try"
      | "set!"
      | "assert-type"
      | "hint-fn"
      | "fn-type"
      | ","
      | ";"
      | "$"
      | "[]"
      | "{}"
      | "%{}"
      | "%::"
      | "&"
  )
}

pub(super) fn normalize_message_callee_token(raw: &str) -> Option<&str> {
  let trimmed = raw.trim();
  let unwrapped = if let Some(inner) = trimmed.strip_prefix("(&proc ").and_then(|s| s.strip_suffix(')')) {
    inner.trim()
  } else if let Some(inner) = trimmed.strip_prefix("(&fn ").and_then(|s| s.strip_suffix(')')) {
    inner.split_whitespace().next().unwrap_or("")
  } else if let Some(inner) = trimmed.strip_prefix("(&macro ").and_then(|s| s.strip_suffix(')')) {
    inner.split_whitespace().next().unwrap_or("")
  } else {
    trimmed
  };
  let token = unwrapped.strip_prefix('\'').unwrap_or(unwrapped).trim();
  if is_non_callee_token(token) { None } else { Some(token) }
}

fn resolve_symbol_in_ns(caller_ns: &str, raw: &str) -> Option<(String, String)> {
  let token = normalize_message_callee_token(raw)?;
  if let Some((prefix, def)) = token.rsplit_once('/') {
    if def_exists_or_has_schema(prefix, def) {
      return Some((prefix.to_owned(), def.to_owned()));
    }
    if let Some(target_ns) = program::lookup_ns_target_in_import(caller_ns, prefix)
      && def_exists_or_has_schema(&target_ns, def)
    {
      return Some((target_ns.to_string(), def.to_owned()));
    }
    if let Some(target_ns) = program::lookup_default_target_in_import(caller_ns, prefix)
      && def_exists_or_has_schema(&target_ns, def)
    {
      return Some((target_ns.to_string(), def.to_owned()));
    }
    return None;
  }

  if def_exists_or_has_schema(caller_ns, token) {
    return Some((caller_ns.to_owned(), token.to_owned()));
  }
  if let Some((target_ns, target_def)) = program::lookup_refer_target_in_import(caller_ns, token) {
    return Some((target_ns.to_string(), target_def.to_string()));
  }
  if def_exists_or_has_schema(CORE_NS, token) {
    return Some((CORE_NS.to_owned(), token.to_owned()));
  }
  None
}

fn extract_backticked_after<'a>(text: &'a str, marker: &str) -> Option<&'a str> {
  let rest = text.split_once(marker)?.1;
  let end = rest.find('`')?;
  Some(&rest[..end])
}

fn extract_callee_from_message(message: &str, caller_ns: &str) -> Option<CalleeRef> {
  // 1. Nominal method implementation marker: `(implementation ns/def)`
  if let Some((_, rest)) = message.split_once("(implementation ")
    && let Some(end) = rest.find(')')
  {
    let target = rest[..end].trim();
    if let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, target) {
      return Some(CalleeRef::Definition { ns, def });
    }
  }

  // 2. Explicit trait dispatch: `&trait-call ns/Trait .method`
  if let Some((_, rest)) = message.split_once("&trait-call ") {
    let mut parts = rest.split_whitespace();
    if let (Some(trait_token), Some(method_token)) = (parts.next(), parts.next())
      && let Some(method) = method_token.strip_prefix('.')
      && let Some((trait_ns, trait_def)) = resolve_symbol_in_ns(caller_ns, trait_token.trim_matches('`'))
    {
      return Some(CalleeRef::TraitMethod {
        trait_ns,
        trait_def,
        method: method
          .trim_end_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '?' && c != '!')
          .to_owned(),
      });
    }
  }

  // 3. Explicit call/proc/function markers with backticked target
  for marker in ["call to `", "Call to `", "Function `", "function `", "[Error] `", "[Warn] `"] {
    if let Some(raw) = extract_backticked_after(message, marker)
      && let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, raw)
    {
      return Some(CalleeRef::Definition { ns, def });
    }
  }

  // 4. Proc marker resolves against calcit.core directly
  if let Some(raw) = extract_backticked_after(message, "Proc `") {
    let token = normalize_message_callee_token(raw)?;
    if def_exists_or_has_schema(CORE_NS, token) {
      return Some(CalleeRef::Definition {
        ns: CORE_NS.to_owned(),
        def: token.to_owned(),
      });
    }
  }

  None
}

fn extract_callee_from_ast(caller_ns: &str, caller_def: &str, path: &[u16]) -> Option<CalleeRef> {
  if path.is_empty() {
    return None;
  }
  let root = program::lookup_def_cirru(caller_ns, caller_def)?;
  let mut ancestors: Vec<&[Cirru]> = Vec::with_capacity(path.len());
  let mut current = &root;
  for &step in path {
    let Cirru::List(items) = current else {
      return None;
    };
    let next = items.get(usize::from(step))?;
    ancestors.push(items.as_slice());
    current = next;
  }

  // Try the target list's head first when the path points directly at a call form.
  if let Cirru::List(items) = current
    && let Some(Cirru::Leaf(head)) = items.first()
    && let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, head)
  {
    return Some(CalleeRef::Definition { ns, def });
  }

  // Otherwise check enclosing call forms from innermost to outermost (skipping root defn header).
  for parent in ancestors.iter().rev() {
    if let Some(Cirru::Leaf(head)) = parent.first()
      && let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, head)
    {
      return Some(CalleeRef::Definition { ns, def });
    }
  }

  None
}

fn extract_callee_from_provenance(diag: &CheckDiagnostic, caller_ns: &str) -> Option<CalleeRef> {
  for entry in &diag.provenance {
    if let Some(def_id) = entry.definition.as_deref()
      && def_id != diag.definition
      && let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, def_id)
    {
      return Some(CalleeRef::Definition { ns, def });
    }
    if let Some((ns, def)) = resolve_symbol_in_ns(caller_ns, &entry.operation) {
      return Some(CalleeRef::Definition { ns, def });
    }
  }
  None
}

fn extract_callee(diag: &CheckDiagnostic, caller_ns: &str, caller_def: &str) -> Option<CalleeRef> {
  extract_callee_from_message(&diag.message, caller_ns)
    .or_else(|| extract_callee_from_ast(caller_ns, caller_def, &diag.path))
    .or_else(|| extract_callee_from_provenance(diag, caller_ns))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn normalizes_proc_fn_and_symbol_callee_tokens() {
    assert_eq!(normalize_message_callee_token("(&proc &+)"), Some("&+"));
    assert_eq!(normalize_message_callee_token("(&fn helper (x) x)"), Some("helper"));
    assert_eq!(normalize_message_callee_token("'calcit.core/+"), Some("calcit.core/+"));
    assert_eq!(normalize_message_callee_token("demo.main/parse"), Some("demo.main/parse"));
    assert_eq!(normalize_message_callee_token("defn"), None);
    assert_eq!(normalize_message_callee_token("|literal"), None);
    assert_eq!(normalize_message_callee_token(":tag"), None);
  }

  #[test]
  fn extracts_backticked_marker_from_diagnostic_message() {
    let msg = "call to `calcit.core/+` has an argument type mismatch at argument 2: expected `Number`, got `String`";
    assert_eq!(extract_backticked_after(msg, "call to `"), Some("calcit.core/+"));
    let proc_msg = "[Error] Proc `&list:nth` expects 2 args, got 1 in call `(&list:nth xs)`, at demo.main/f";
    assert_eq!(extract_backticked_after(proc_msg, "Proc `"), Some("&list:nth"));
  }
}
