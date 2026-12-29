//! Read-only static hygiene inventory for `calcit analyze weak-types`.
//!
//! Tracks JS/dynamic-era patterns that remain hidden when `summary.hits == 0`
//! without altering `summary.hits`, `summary.kinds`, or `summary.intents`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::{CalcitTypeAnnotation, MacroExpansionType, MacroSyntaxType};
use calcit_core::ffi_boundary::js_syntax_proc_name;
use calcit_core::program::ImportRule;
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::entry_analysis::render_cirru_inline;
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
  pub suggestion: Cow<'static, str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct HygieneReport {
  pub summary: HygieneSummary,
  pub findings: Vec<HygieneFinding>,
}

type HostKey = (String, String);
type TypedExternalLocals = HashMap<String, Vec<HostKey>>;

enum CowScope<'a, T> {
  Borrowed(&'a T),
  Owned(T),
}

impl<T: Clone> CowScope<'_, T> {
  fn as_ref(&self) -> &T {
    match self {
      Self::Borrowed(value) => value,
      Self::Owned(value) => value,
    }
  }

  fn to_mut(&mut self) -> &mut T {
    if let Self::Borrowed(value) = self {
      *self = Self::Owned((*value).clone());
    }
    match self {
      Self::Owned(value) => value,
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

fn static_cirru_field_name(node: &Cirru) -> Option<&str> {
  let raw = leaf(node)?;
  let name = raw
    .strip_prefix(':')
    .or_else(|| raw.strip_prefix('|'))
    .or_else(|| raw.strip_prefix('"'))?;
  if name.is_empty() { None } else { Some(name) }
}

struct ExternalHostInfo {
  writable_fields: HashSet<String>,
  raw_parents: Vec<String>,
}

fn extract_external_host_info(entry: &snapshot::CodeEntry) -> ExternalHostInfo {
  let mut writable_fields = HashSet::new();
  let mut raw_parents = Vec::new();

  if let Some(ffi) = entry.ffi.as_ref()
    && let Some(cirru_edn::Edn::Set(values)) = snapshot::ffi_metadata_value(ffi, "writable")
  {
    for value in &values.0 {
      match value {
        cirru_edn::Edn::Tag(tag) => {
          writable_fields.insert(tag.ref_str().to_owned());
        }
        cirru_edn::Edn::Str(name) | cirru_edn::Edn::Symbol(name) => {
          let trimmed = name.as_ref().trim_start_matches(':');
          if !trimmed.is_empty() {
            writable_fields.insert(trimmed.to_owned());
          }
        }
        _ => {}
      }
    }
  }

  if let Cirru::List(items) = &entry.code {
    for item in items.iter().skip(2) {
      let Cirru::List(parts) = item else {
        continue;
      };
      if parts.len() != 2 {
        continue;
      }
      match leaf(&parts[0]) {
        Some(":writable") => {
          if let Cirru::List(set_items) = &parts[1]
            && set_items.first().and_then(leaf) == Some("#{}")
          {
            for field in set_items.iter().skip(1) {
              if let Some(name) = static_cirru_field_name(field) {
                writable_fields.insert(name.to_owned());
              }
            }
          }
        }
        Some("requires" | "'requires") => {
          if let Some(parent) = leaf(&parts[1]) {
            raw_parents.push(parent.to_owned());
          }
        }
        _ => {}
      }
    }
  }

  ExternalHostInfo {
    writable_fields,
    raw_parents,
  }
}

struct SnapshotHostResolver {
  imports: HashMap<String, HashMap<Arc<str>, Arc<ImportRule>>>,
  known_defs: HashSet<HostKey>,
  external_hosts: HashMap<HostKey, ExternalHostInfo>,
  def_schemas: HashMap<HostKey, Arc<CalcitTypeAnnotation>>,
}

impl SnapshotHostResolver {
  fn from_snapshot(snapshot: &snapshot::Snapshot) -> Self {
    let mut imports = HashMap::new();
    let mut known_defs = HashSet::new();
    let mut external_hosts = HashMap::new();
    let mut def_schemas = HashMap::new();

    for (ns, file) in &snapshot.files {
      let ns_imports = calcit_core::program::extract_import_map(&file.ns.code, ns).unwrap_or_default();
      imports.insert(ns.clone(), ns_imports);
      for (def, entry) in &file.defs {
        let key = (ns.clone(), def.clone());
        known_defs.insert(key.clone());
        if entry.ffi.as_ref().is_some_and(snapshot::ffi_metadata_is_external_object) || snapshot::code_declares_defexternal(&entry.code)
        {
          external_hosts.insert(key.clone(), extract_external_host_info(entry));
        }
        def_schemas.insert(key, entry.schema.clone());
      }
    }

    Self {
      imports,
      known_defs,
      external_hosts,
      def_schemas,
    }
  }

  fn resolve_name(&self, ns: &str, raw: &str) -> Option<HostKey> {
    let stripped = raw.trim_start_matches('\'').trim_start_matches(':');
    if let Some((prefix, def)) = stripped.rsplit_once('/') {
      if self.known_defs.contains(&(prefix.to_owned(), def.to_owned())) {
        return Some((prefix.to_owned(), def.to_owned()));
      }
      if let Some(ImportRule::NsAs(target_ns)) = self.imports.get(ns).and_then(|m| m.get(prefix)).map(AsRef::as_ref) {
        return Some((target_ns.to_string(), def.to_owned()));
      }
      Some((prefix.to_owned(), def.to_owned()))
    } else if self.known_defs.contains(&(ns.to_owned(), stripped.to_owned())) {
      Some((ns.to_owned(), stripped.to_owned()))
    } else if let Some(ImportRule::NsReferDef(target_ns, target_def)) =
      self.imports.get(ns).and_then(|m| m.get(stripped)).map(AsRef::as_ref)
    {
      Some((target_ns.to_string(), target_def.to_string()))
    } else {
      None
    }
  }

  fn resolve_external_host_type_name(&self, ns: &str, raw: &str) -> Option<HostKey> {
    let key = self.resolve_name(ns, raw)?;
    self.external_hosts.contains_key(&key).then_some(key)
  }

  fn annotation_external_hosts(&self, ns: &str, ann: &CalcitTypeAnnotation) -> Vec<HostKey> {
    match ann {
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
        self.resolve_external_host_type_name(ns, name).into_iter().collect()
      }
      CalcitTypeAnnotation::TraitSet(traits) if !traits.is_empty() => {
        let mut resolved = Vec::with_capacity(traits.len());
        for t in traits.iter() {
          let key = t
            .definition_ref
            .as_deref()
            .and_then(|r| self.resolve_external_host_type_name(ns, r))
            .or_else(|| self.resolve_external_host_type_name(ns, t.name.ref_str()));
          match key {
            Some(host) => resolved.push(host),
            None => return Vec::new(),
          }
        }
        resolved
      }
      _ => Vec::new(),
    }
  }

  fn def_external_hosts(&self, ns: &str, raw: &str) -> Vec<HostKey> {
    let Some((def_ns, def_name)) = self.resolve_name(ns, raw) else {
      return Vec::new();
    };
    self
      .def_schemas
      .get(&(def_ns.clone(), def_name))
      .map(|schema| self.annotation_external_hosts(&def_ns, schema.as_ref()))
      .unwrap_or_default()
  }

  fn fn_return_external_hosts(&self, ns: &str, raw_callee: &str) -> Vec<HostKey> {
    let Some((def_ns, def_name)) = self.resolve_name(ns, raw_callee) else {
      return Vec::new();
    };
    let Some(schema) = self.def_schemas.get(&(def_ns.clone(), def_name)) else {
      return Vec::new();
    };
    match schema.as_ref() {
      CalcitTypeAnnotation::Fn(fn_annot) => self.annotation_external_hosts(&def_ns, fn_annot.return_type.as_ref()),
      _ => Vec::new(),
    }
  }

  fn is_field_writable(&self, host: &HostKey, field: &str) -> bool {
    let mut visited = HashSet::new();
    self.is_field_writable_inner(host, field, &mut visited)
  }

  fn is_field_writable_inner(&self, host: &HostKey, field: &str, visited: &mut HashSet<HostKey>) -> bool {
    if !visited.insert(host.clone()) {
      return false;
    }
    let Some(info) = self.external_hosts.get(host) else {
      return false;
    };
    if info.writable_fields.contains(field) {
      return true;
    }
    info.raw_parents.iter().any(|parent| {
      self
        .resolve_external_host_type_name(&host.0, parent)
        .is_some_and(|parent_key| self.is_field_writable_inner(&parent_key, field, visited))
    })
  }
}

fn split_postfix_hygiene_leaf(raw: &str) -> Option<(HygieneCategory, String, String)> {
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
      return Some((HygieneCategory::UntypedJsAccess, format!("{marker}{member}"), receiver.to_owned()));
    }
  }
  if let Some((receiver, method)) = raw.split_once('.')
    && method == "unwrap"
    && is_valid_method_symbol(receiver)
  {
    return Some((HygieneCategory::UnsafeUnwrap, ".unwrap".to_owned(), receiver.to_owned()));
  }
  None
}

fn expr_external_hosts(
  node: &Cirru,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  typed_external_locals: &TypedExternalLocals,
  shadowed: &HashSet<String>,
) -> Vec<HostKey> {
  let Some(resolver) = resolver else {
    return Vec::new();
  };
  match node {
    Cirru::Leaf(name) => {
      let name_str = name.as_ref();
      if let Some(hosts) = typed_external_locals.get(name_str) {
        hosts.clone()
      } else if !shadowed.contains(name_str) {
        resolver.def_external_hosts(ns, name_str)
      } else {
        Vec::new()
      }
    }
    Cirru::List(items) => {
      let Some(head) = items.first().and_then(leaf) else {
        return Vec::new();
      };
      if items.len() == 3
        && resolve_core_symbol(head, shadowed) == Some("js-cast")
        && let Some(target_type) = items.get(2).and_then(leaf)
      {
        return resolver.resolve_external_host_type_name(ns, target_type).into_iter().collect();
      }
      if !shadowed.contains(head) {
        resolver.fn_return_external_hosts(ns, head)
      } else {
        Vec::new()
      }
    }
  }
}

fn expr_option_external_hosts(
  node: &Cirru,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  shadowed: &HashSet<String>,
) -> Vec<HostKey> {
  let Some(resolver) = resolver else {
    return Vec::new();
  };
  let Cirru::List(items) = node else {
    return Vec::new();
  };
  if items.len() == 3
    && let Some(head) = items.first().and_then(leaf)
    && resolve_core_symbol(head, shadowed) == Some("try-js-cast")
    && let Some(target_type) = items.get(2).and_then(leaf)
  {
    return resolver.resolve_external_host_type_name(ns, target_type).into_iter().collect();
  }
  Vec::new()
}

fn expr_is_typed_external_host(
  node: &Cirru,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  typed_external_locals: &TypedExternalLocals,
  shadowed: &HashSet<String>,
) -> bool {
  !expr_external_hosts(node, ns, resolver, typed_external_locals, shadowed).is_empty()
}

fn format_inline_snippet(node: &Cirru, fallback: &str) -> String {
  let rendered = render_cirru_inline(node);
  if rendered.len() <= 48 && !rendered.contains('\n') {
    rendered
  } else {
    fallback.to_owned()
  }
}

fn writable_external_js_set_suggestion(
  items: &[Cirru],
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  typed_external_locals: &TypedExternalLocals,
  shadowed: &HashSet<String>,
) -> Option<String> {
  let resolver = resolver?;
  if items.len() != 4 {
    return None;
  }
  let head_str = items.first().and_then(leaf)?;
  if resolve_js_proc(head_str, shadowed) != Some("js-set") {
    return None;
  }
  let receiver = items.get(1)?;
  let field_name = static_cirru_field_name(items.get(2)?)?;
  if !is_valid_method_symbol(field_name) {
    return None;
  }
  let value = items.get(3)?;
  let hosts = expr_external_hosts(receiver, ns, Some(resolver), typed_external_locals, shadowed);
  if !hosts.iter().any(|host| resolver.is_field_writable(host, field_name)) {
    return None;
  }
  let host_expr = format_inline_snippet(receiver, "<host>");
  let value_expr = format_inline_snippet(value, "<value>");
  Some(format!(
    "Typed external-object field `:{field_name}` is declared `:writable`; replace `js-set` with `calcit.js/set! (.-{field_name} {host_expr}) {value_expr}` for direct typed field assignment."
  ))
}

fn seed_typed_external_params(ns: &str, entry: &snapshot::CodeEntry, resolver: Option<&SnapshotHostResolver>) -> TypedExternalLocals {
  let mut typed = HashMap::new();
  let Some(resolver) = resolver else {
    return typed;
  };
  let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref() else {
    return typed;
  };
  let Cirru::List(items) = &entry.code else {
    return typed;
  };
  let Some(head) = items.first().and_then(leaf) else {
    return typed;
  };
  let params_node = match head {
    "defn" | "defcomp" => items.get(2),
    "fn" => items.get(1),
    _ => None,
  };
  let Some(Cirru::List(param_items)) = params_node else {
    return typed;
  };
  let mut arg_index = 0usize;
  for param in param_items {
    let Some(param_name) = leaf(param) else {
      arg_index += 1;
      continue;
    };
    if matches!(param_name, "&" | "?") {
      continue;
    }
    if let Some(arg_ty) = fn_annot.arg_types.get(arg_index) {
      let hosts = resolver.annotation_external_hosts(ns, arg_ty.as_ref());
      if !hosts.is_empty() {
        typed.insert(param_name.to_owned(), hosts);
      }
    }
    arg_index += 1;
  }
  typed
}

fn remove_typed_external_bindings(node: &Cirru, target: &mut TypedExternalLocals) {
  let mut names = HashSet::new();
  collect_binding_names(node, &mut names);
  for name in names {
    target.remove(&name);
  }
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

fn classify_leaf_hygiene(
  raw: &str,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  typed_external_locals: &TypedExternalLocals,
  shadowed: &HashSet<String>,
  is_open: bool,
) -> Option<(HygieneCategory, String)> {
  if raw == ".unwrap" {
    return Some((HygieneCategory::UnsafeUnwrap, ".unwrap".to_owned()));
  }
  if raw.starts_with(".-") || raw.starts_with(".!") {
    return Some((HygieneCategory::UntypedJsAccess, raw.to_owned()));
  }
  if let Some((category, symbol, receiver)) = split_postfix_hygiene_leaf(raw) {
    if category == HygieneCategory::UntypedJsAccess
      && expr_is_typed_external_host(&Cirru::Leaf(Arc::from(receiver)), ns, resolver, typed_external_locals, shadowed)
    {
      return None;
    }
    return Some((category, symbol));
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

fn classify_list_head_hygiene(
  head: &str,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  typed_external_locals: &TypedExternalLocals,
  shadowed: &HashSet<String>,
  is_open: bool,
) -> Option<(HygieneCategory, String)> {
  if resolve_core_symbol(head, shadowed) == Some("try") {
    return Some((HygieneCategory::DeprecatedTry, "try".to_owned()));
  }
  classify_leaf_hygiene(head, ns, resolver, typed_external_locals, shadowed, is_open)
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
  suggestion: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn scan_cirru_hygiene(
  node: &Cirru,
  path: &mut Vec<usize>,
  ns: &str,
  resolver: Option<&SnapshotHostResolver>,
  quote: QuoteContext,
  type_context: WeakTypeContext,
  shadowed: &HashSet<String>,
  typed_external_locals: &TypedExternalLocals,
  is_open: bool,
  findings: &mut Vec<RawHygieneFinding>,
) {
  match node {
    Cirru::Leaf(text) => {
      if !quote.is_quoted()
        && type_context == WeakTypeContext::Code
        && let Some((category, symbol)) = classify_leaf_hygiene(text.as_ref(), ns, resolver, typed_external_locals, shadowed, is_open)
      {
        findings.push(RawHygieneFinding {
          category,
          symbol,
          path: path.clone(),
          suggestion: None,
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
              ns,
              resolver,
              quote.for_child(core_head, index),
              WeakTypeContext::Code,
              shadowed,
              typed_external_locals,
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
          && let Some((category, symbol)) = classify_list_head_hygiene(head_str, ns, resolver, typed_external_locals, shadowed, is_open)
        {
          let is_typed_member_access = category == HygieneCategory::UntypedJsAccess
            && (head_str.starts_with(".-") || head_str.starts_with(".!"))
            && items
              .get(1)
              .is_some_and(|receiver| expr_is_typed_external_host(receiver, ns, resolver, typed_external_locals, shadowed));
          if !is_typed_member_access {
            let suggestion = if category == HygieneCategory::UntypedJsAccess {
              writable_external_js_set_suggestion(items, ns, resolver, typed_external_locals, shadowed)
            } else {
              None
            };
            findings.push(RawHygieneFinding {
              category,
              symbol,
              path: path.clone(),
              suggestion,
            });
          }
          skip_head_leaf = true;
        } else if items.len() >= 2
          && let Some(second_str) = items.get(1).and_then(leaf)
          && let Some((category, symbol)) = classify_infix_method_hygiene(second_str)
        {
          let is_typed_member_access = category == HygieneCategory::UntypedJsAccess
            && items
              .first()
              .is_some_and(|receiver| expr_is_typed_external_host(receiver, ns, resolver, typed_external_locals, shadowed));
          if !is_typed_member_access {
            findings.push(RawHygieneFinding {
              category,
              symbol,
              path: path.clone(),
              suggestion: None,
            });
          }
          skip_infix_leaf = true;
        }
      }

      let mut inner_shadowed = CowScope::Borrowed(shadowed);
      let mut inner_typed_external = CowScope::Borrowed(typed_external_locals);
      if !quote.is_quoted() && type_context == WeakTypeContext::Code {
        match core_head {
          Some("defn" | "defmacro" | "defcomp") => {
            if let Some(params) = items.get(2) {
              collect_binding_names(params, inner_shadowed.to_mut());
              if !path.is_empty() {
                remove_typed_external_bindings(params, inner_typed_external.to_mut());
              }
            }
          }
          Some("fn" | "macro") => {
            if let Some(params) = items.get(1) {
              collect_binding_names(params, inner_shadowed.to_mut());
              if !path.is_empty() {
                remove_typed_external_bindings(params, inner_typed_external.to_mut());
              }
            }
          }
          Some("let" | "let?" | "let-some?") => {
            if let Some(Cirru::List(bindings)) = items.get(1) {
              for (bind_idx, binding) in bindings.iter().enumerate() {
                path.push(1);
                path.push(bind_idx);
                let mut bound_hosts = Vec::new();
                if let Cirru::List(pair) = binding
                  && let Some(value) = pair.get(1)
                {
                  bound_hosts = if core_head == Some("let") {
                    expr_external_hosts(value, ns, resolver, inner_typed_external.as_ref(), inner_shadowed.as_ref())
                  } else if core_head == Some("let-some?") {
                    expr_option_external_hosts(value, ns, resolver, inner_shadowed.as_ref())
                  } else {
                    Vec::new()
                  };
                  path.push(1);
                  scan_cirru_hygiene(
                    value,
                    path,
                    ns,
                    resolver,
                    quote.for_child(core_head, 1),
                    type_context.for_child(head, 1, items.len()),
                    inner_shadowed.as_ref(),
                    inner_typed_external.as_ref(),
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
                  if !bound_hosts.is_empty()
                    && let Some(name) = leaf(binder)
                  {
                    inner_typed_external.to_mut().insert(name.to_owned(), bound_hosts);
                  } else {
                    remove_typed_external_bindings(binder, inner_typed_external.to_mut());
                  }
                }
              }
            }
            for (index, child) in items.iter().enumerate().skip(2) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                ns,
                resolver,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                inner_typed_external.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            return;
          }
          Some("&let") => {
            if let Some(Cirru::List(pair)) = items.get(1) {
              let mut bound_hosts = Vec::new();
              if let Some(value) = pair.get(1) {
                bound_hosts = expr_external_hosts(value, ns, resolver, inner_typed_external.as_ref(), inner_shadowed.as_ref());
                path.push(1);
                path.push(1);
                scan_cirru_hygiene(
                  value,
                  path,
                  ns,
                  resolver,
                  quote.for_child(core_head, 1),
                  type_context.for_child(head, 1, items.len()),
                  inner_shadowed.as_ref(),
                  inner_typed_external.as_ref(),
                  is_open,
                  findings,
                );
                path.pop();
                path.pop();
              }
              if let Some(binder) = pair.first() {
                collect_binding_names(binder, inner_shadowed.to_mut());
                if !bound_hosts.is_empty()
                  && let Some(name) = leaf(binder)
                {
                  inner_typed_external.to_mut().insert(name.to_owned(), bound_hosts);
                } else {
                  remove_typed_external_bindings(binder, inner_typed_external.to_mut());
                }
              }
            }
            for (index, child) in items.iter().enumerate().skip(2) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                ns,
                resolver,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                inner_typed_external.as_ref(),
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
                ns,
                resolver,
                quote.for_child(core_head, 2),
                type_context.for_child(head, 2, items.len()),
                inner_shadowed.as_ref(),
                inner_typed_external.as_ref(),
                is_open,
                findings,
              );
              path.pop();
            }
            if let Some(binding_pattern) = items.get(1) {
              collect_binding_names(binding_pattern, inner_shadowed.to_mut());
              remove_typed_external_bindings(binding_pattern, inner_typed_external.to_mut());
            }
            for (index, child) in items.iter().enumerate().skip(3) {
              path.push(index);
              scan_cirru_hygiene(
                child,
                path,
                ns,
                resolver,
                quote.for_child(core_head, index),
                type_context.for_child(head, index, items.len()),
                inner_shadowed.as_ref(),
                inner_typed_external.as_ref(),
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
                ns,
                resolver,
                quote.for_child(core_head, 1),
                type_context.for_child(head, 1, items.len()),
                inner_shadowed.as_ref(),
                inner_typed_external.as_ref(),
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
              let mut clause_typed_external = inner_typed_external.as_ref().clone();
              if let Some(pattern) = clause_items.first() {
                collect_binding_names(pattern, &mut clause_shadowed);
                remove_typed_external_bindings(pattern, &mut clause_typed_external);
              }
              path.push(clause_idx);
              for (expr_idx, expr) in clause_items.iter().enumerate().skip(1) {
                path.push(expr_idx);
                scan_cirru_hygiene(
                  expr,
                  path,
                  ns,
                  resolver,
                  quote.for_child(core_head, clause_idx),
                  WeakTypeContext::Code,
                  &clause_shadowed,
                  &clause_typed_external,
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
          ns,
          resolver,
          quote.for_child(core_head, index),
          type_context.for_child(head, index, items.len()),
          inner_shadowed.as_ref(),
          inner_typed_external.as_ref(),
          is_open,
          findings,
        );
        path.pop();
      }
    }
  }
}

fn analyze_entry_hygiene_with_resolver(
  ns: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  resolver: Option<&SnapshotHostResolver>,
) -> Vec<HygieneFinding> {
  let is_open = entry_has_open_annotation(entry);
  let mut raw_findings = Vec::new();
  let shadowed = HashSet::new();
  let typed_external_locals = seed_typed_external_params(ns, entry, resolver);
  scan_cirru_hygiene(
    &entry.code,
    &mut Vec::new(),
    ns,
    resolver,
    QuoteContext::default(),
    WeakTypeContext::Code,
    &shadowed,
    &typed_external_locals,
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
      suggestion: finding
        .suggestion
        .map(Cow::Owned)
        .unwrap_or_else(|| Cow::Borrowed(finding.category.suggestion())),
    })
    .collect()
}

pub fn collect_hygiene_report(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<HygieneReport, String> {
  let mut report = HygieneReport::default();
  let resolver = SnapshotHostResolver::from_snapshot(snapshot);
  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| {
      for finding in analyze_entry_hygiene_with_resolver(namespace, definition, entry, Some(&resolver)) {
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
