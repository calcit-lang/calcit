#[allow(unused_imports)]
use cirru_edn::{Edn, EdnListView, EdnMapView, EdnSetView, EdnStructView, EdnTag, from_edn};
#[allow(unused_imports)]
use cirru_parser::Cirru;
#[allow(unused_imports)]
use md5::{Digest, Md5};
#[allow(unused_imports)]
use serde::{Deserialize, Serialize};
#[allow(unused_imports)]
use std::collections::hash_map::HashMap;
#[allow(unused_imports)]
use std::collections::hash_set::HashSet;
#[allow(unused_imports)]
use std::path::Path;
#[allow(unused_imports)]
use std::sync::Arc;

#[allow(unused_imports)]
use crate::calcit::{
  Calcit, CalcitFnTypeAnnotation, CalcitTypeAnnotation, DYNAMIC_TYPE, MacroExpansionType, MacroSignature, MacroSyntaxType, ParamShape,
  ParamShapeToken, SchemaKind, with_type_annotation_warning_context,
};
#[allow(unused_imports)]
use crate::data::edn::{format_deserialize_error, format_edn_display};

mod config_parsing;
mod diagnostics;
mod loader_and_changes;
mod schema_validation;
mod type_syntax;

#[allow(unused_imports)]
use self::{config_parsing::*, diagnostics::*, loader_and_changes::*, schema_validation::*, type_syntax::*};

pub use self::config_parsing::{
  drop_legacy_entry_fields, load_snapshot_data, load_snapshot_data_for_format, load_snapshot_data_for_metadata,
  load_snapshot_data_for_source_tools, retired_snapshot_configs_error, retired_snapshot_migration_error,
};
pub use self::diagnostics::{
  BROAD_TYPE_ERROR, BroadTypeHit, LEGACY_DYNAMIC_STYLE_ERROR, LEGACY_NIL_USAGE_ERROR, LEGACY_OPTIONAL_TYPE_CODE,
  LEGACY_TYPE_SYNTAX_CODE, LEGACY_TYPE_SYNTAX_WARNING, NIL_LITERAL_FORBIDDEN_ERROR, NIL_TYPE_FORBIDDEN_ERROR, OPEN_FAMILY_WARNING,
  OPEN_WITHOUT_REASON_ERROR, OPTION_ERASED_ERROR, OPTION_NIL_CHECK_ERROR, OpenFamilyCount, OpenWithoutReasonHit,
  REMOVED_USER_VARIADIC_ERROR, RUNTIME_TYPE_PREDICATE_ERROR, RUNTIME_TYPE_PREDICATE_WARNING, SchemaSlotStep, check_code_type_syntax,
  check_quoted_compound_types, check_removed_0_37_spellings, collect_broad_type_hits, collect_fn_rest_spelling_hits,
  collect_open_family_count, collect_open_without_reason_hits, find_forbidden_nil_in_type, find_legacy_any_in_type,
  render_cirru_inline, schema_uses_intrinsic_reason,
};
pub use self::loader_and_changes::{
  ChangesDict, DefinitionChange, FileChangeInfo, UNBOUND_TYPE_SLOT_ERROR, code_declares_defexternal, code_declares_defexternal_union,
  collect_type_slot_spelling_hits, create_file_from_snippet, gen_meta_ns, is_generated_namespace, type_slot_value_edn,
  validate_defexternal_shorthand, validate_incremental_macro_schemas,
};
pub use self::schema_validation::{
  PRIMITIVE_SCHEMA_TAGS, VALID_SCHEMA_FIELDS, conservative_macro_schema, parse_schema_annotation_for_write, parse_schema_data,
  reject_legacy_schema_input, schema_cirru_to_edn, schema_edn_to_cirru, validate_schema_for_write,
};
pub use self::type_syntax::{
  LegacyQuotedDeclarationHit, canonical_defimpl_key_for_defs, canonicalize_snapshot_defimpl_keys, canonicalize_snapshot_hint_fn,
  canonicalize_snapshot_require_lists, canonicalize_snapshot_type_syntax, collect_legacy_quoted_declaration_hits,
  data_definition_clause_count, defimpl_type_and_trait_symbols, is_opaque_defimpl_key, load_historical_snapshot_data,
  migrate_data_definition_clauses, migrate_decoder_type_argument, preserve_existing_shebang, render_file_entry_content,
  render_snapshot_content, save_snapshot_to_file, shorten_option_constructors, shorten_snapshot_option_constructors,
  shorten_snapshot_type_names, snapshot_references_def_key, unquote_assertion_type_names, unquote_compound_types,
  unquote_declaration_types,
};

/// Named declaration heads accepted by the structured definition editor.
pub const DEFINITION_HEADS: &[&str] = &[
  "def",
  "defn",
  "defmacro",
  "defstruct",
  "defenum",
  "defunion",
  "deftrait",
  "defimpl",
  "defref",
  "defexternal",
  "defexternal-union",
  "defwasm-export",
  "defwasm-import",
];

/// Reject a named declaration used as the operator of a Snapshot root call.
/// Do not inspect bodies, quoted data, anonymous functions or ordinary calls.
pub fn validate_definition_root(code: &Cirru, owner: &str) -> Result<(), String> {
  let Cirru::List(items) = code else { return Ok(()) };
  let mut operator = items.first();
  while let Some(Cirru::List(nested)) = operator {
    if let Some(Cirru::Leaf(head)) = nested.first()
      && DEFINITION_HEADS.contains(&head.as_ref())
    {
      return Err(format!(
        "{owner}: wrapped top-level definition `{head}` would be called during initialization; put the named declaration directly at the definition root, without an extra list"
      ));
    }
    operator = nested.first();
  }
  Ok(())
}

const SNAPSHOT_ABOUT_MESSAGE: &str = "Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`.";

fn default_version() -> String {
  "0.0.0".to_owned()
}

pub const DEFAULT_ENTRY_NAME: &str = "default";

fn default_active_entry() -> String {
  DEFAULT_ENTRY_NAME.to_owned()
}

fn format_edn_preview(value: &Edn) -> String {
  format_edn_display(value)
}

pub fn parse_snapshot_identifier_key(value: &Edn, owner: &str) -> Result<String, String> {
  match value {
    Edn::Str(text) | Edn::Symbol(text) if !text.is_empty() => Ok(text.to_string()),
    Edn::Str(_) | Edn::Symbol(_) => Err(format!("{owner}: snapshot identifier key cannot be empty")),
    other => Err(format!(
      "{owner}: snapshot identifier key must be a String or Symbol, got {}",
      format_edn_preview(other)
    )),
  }
}

pub fn insert_snapshot_identifier<T>(target: &mut HashMap<String, T>, name: String, value: T, owner: &str) -> Result<(), String> {
  if target.insert(name.clone(), value).is_some() {
    return Err(format!(
      "{owner}: duplicate snapshot identifier `{name}` after normalizing String/Symbol keys"
    ));
  }
  Ok(())
}

fn schema_path_label(path: &[String]) -> String {
  if path.is_empty() { "<root>".to_owned() } else { path.join("") }
}

fn map_key_path_segment(key: &Edn) -> String {
  match key {
    Edn::Tag(tag) => format!(".{}", tag.ref_str()),
    Edn::Str(text) => format!(".{text}"),
    Edn::Symbol(text) => format!(".{text}"),
    _ => ".<key>".to_owned(),
  }
}

fn canonical_schema_field_name(text: &str) -> Option<&'static str> {
  match text.trim_start_matches(':') {
    "kind" => Some("kind"),
    "args" => Some("args"),
    "return" => Some("return"),
    "required" => Some("required"),
    "optional" => Some("optional"),
    "expansion" => Some("expansion"),
    "rest" => Some("rest"),
    "generics" => Some("generics"),
    "where" => Some("where"),
    "features" => Some("features"),
    "async" => Some("async"),
    "open" => Some("open"),
    "guard" => Some("guard"),
    "capabilities" => Some("capabilities"),
    _ => None,
  }
}

fn canonical_schema_kind_name(text: &str) -> Option<&'static str> {
  match text.trim_start_matches(':') {
    "fn" => Some("fn"),
    "macro" => Some("macro"),
    _ => None,
  }
}

fn is_callable_schema_wrapper_variant(value: &str) -> bool {
  matches!(value, "fn" | "macro" | "Fn" | "Macro")
}

fn is_macro_schema_wrapper_variant(value: &str) -> bool {
  matches!(value, "macro" | "Macro")
}

fn normalize_schema_map(map: &EdnMapView) -> EdnMapView {
  let mut normalized = EdnMapView::default();

  for (key, value) in map.0.iter() {
    let normalized_key = match key {
      Edn::Tag(tag) => Edn::tag(tag.ref_str()),
      Edn::Str(text) | Edn::Symbol(text) => canonical_schema_field_name(text)
        .map(Edn::tag)
        .or_else(|| text.strip_prefix('\'').map(|name| Edn::Symbol(Arc::from(name))))
        .unwrap_or_else(|| key.clone()),
      _ => key.clone(),
    };

    let normalized_value = match (&normalized_key, value) {
      (Edn::Tag(tag), Edn::Str(text)) | (Edn::Tag(tag), Edn::Symbol(text)) if tag.ref_str() == "kind" => {
        canonical_schema_kind_name(text).map(Edn::tag).unwrap_or_else(|| value.clone())
      }
      _ => normalize_schema_value(value),
    };

    normalized.insert(normalized_key, normalized_value);
  }

  normalized
}

fn normalize_schema_value(value: &Edn) -> Edn {
  match value {
    Edn::Map(map) => Edn::Map(normalize_schema_map(map)),
    Edn::List(items) => Edn::List(EdnListView(items.0.iter().map(normalize_schema_value).collect())),
    Edn::Enum(view) => {
      let mut normalized = view.clone();
      normalized.extra = view.extra.iter().map(normalize_schema_value).collect();
      Edn::Enum(normalized)
    }
    _ => value.clone(),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotRunMode {
  Native,
  Js,
}

impl SnapshotRunMode {
  pub fn as_str(self) -> &'static str {
    match self {
      SnapshotRunMode::Native => "native",
      SnapshotRunMode::Js => "js",
    }
  }
}

impl std::fmt::Display for SnapshotRunMode {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Host target selected by an entry. This stays separate from the execution
/// mode because Node.js code is emitted by the JavaScript backend too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotTarget {
  Browser,
  Node,
  Native,
  Wasm,
}

impl SnapshotTarget {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Browser => "browser",
      Self::Node => "node",
      Self::Native => "native",
      Self::Wasm => "wasm",
    }
  }

  /// Infer the legacy `:mode` implied by this `:target` when `:mode` is omitted on read.
  pub fn default_run_mode(self) -> SnapshotRunMode {
    match self {
      Self::Browser | Self::Node => SnapshotRunMode::Js,
      Self::Native | Self::Wasm => SnapshotRunMode::Native,
    }
  }
}

/// Read one field from definition-level `:ffi` metadata.
pub fn ffi_metadata_value<'a>(ffi: &'a Edn, key: &str) -> Option<&'a Edn> {
  match ffi {
    Edn::Struct(value) => value.pairs.iter().find(|(field, _)| field.ref_str() == key).map(|(_, value)| value),
    Edn::Map(value) => value.get(&Edn::tag(key)),
    _ => None,
  }
}

/// Optional WIT interface / symbol / ownership binding declared under `:ffi` -> `:wasm` on a `defwasm-export`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WasmExportBinding {
  pub interface: Option<String>,
  pub symbol: Option<String>,
  pub own_params: Vec<usize>,
}

/// Optional ownership binding declared under `:ffi` -> `:wasm` on a `defwasm-import`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WasmImportBinding {
  pub own_params: Vec<usize>,
}

/// Imported WIT resource binding declared under `:ffi` -> `:wasm` on a zero-field `defstruct`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WasmResourceBinding {
  pub interface: String,
  pub resource: String,
}

fn is_valid_wit_resource_name(name: &str) -> bool {
  !name.is_empty()
    && !name.chars().any(char::is_whitespace)
    && !name.contains('#')
    && !name.contains('[')
    && !name.contains(']')
    && !name.contains(':')
    && !name.contains('/')
    && !name.contains('@')
}

fn parse_wasm_own_params(value: &Edn, owner: &str) -> Result<Vec<usize>, String> {
  let Edn::List(items) = value else {
    return Err(format!(
      "{owner}: expected `:ffi` `:wasm` `:own-params` to be a list of parameter indices, got `{value}`"
    ));
  };
  let mut out = Vec::with_capacity(items.0.len());
  for item in &items.0 {
    let Edn::Number(n) = item else {
      return Err(format!(
        "{owner}: expected `:ffi` `:wasm` `:own-params` entries to be non-negative integers, got `{item}`"
      ));
    };
    if !n.is_finite() || *n < 0.0 || n.fract() != 0.0 || *n > (usize::MAX as f64) {
      return Err(format!("{owner}: invalid parameter index `{n}` in `:ffi` `:wasm` `:own-params`"));
    }
    let idx = *n as usize;
    if !out.contains(&idx) {
      out.push(idx);
    }
  }
  Ok(out)
}

fn is_valid_wit_interface_path(iface: &str) -> bool {
  if iface.is_empty() || iface.chars().any(char::is_whitespace) || iface.contains('#') || iface.contains('[') || iface.contains(']') {
    return false;
  }
  let base = match iface.split_once('@') {
    Some((base, version)) => {
      if version.is_empty() || version.contains('@') || version.contains(':') || version.contains('/') {
        return false;
      }
      base
    }
    None => iface,
  };
  let Some((ns_pkg, iface_name)) = base.split_once('/') else {
    return false;
  };
  if iface_name.is_empty() || iface_name.contains('/') || iface_name.contains(':') {
    return false;
  }
  let Some((ns, pkg)) = ns_pkg.split_once(':') else {
    return false;
  };
  !ns.is_empty() && !pkg.is_empty() && !pkg.contains(':')
}

/// Parse optional `:ffi` -> `:wasm` metadata for a `defwasm-export` definition.
///
/// Expected shape: `{} (:wasm $ {} (:interface |ns:pkg/iface@0.1.0) (:symbol |wit-fn-name))`
/// where both `:interface` and `:symbol` are optional non-empty strings.
pub fn parse_wasm_export_binding(ffi: &Edn, owner: &str) -> Result<Option<WasmExportBinding>, String> {
  let Some(wasm_meta) = ffi_metadata_value(ffi, "wasm") else {
    return Ok(None);
  };
  let Edn::Map(map) = wasm_meta else {
    return Err(format!("{owner}: expected `:ffi` `:wasm` metadata to be a map, got `{wasm_meta}`"));
  };
  let mut binding = WasmExportBinding::default();
  for (key, value) in map.0.iter() {
    let Edn::Tag(tag) = key else {
      return Err(format!("{owner}: expected `:ffi` `:wasm` keys to be tags, got `{key}`"));
    };
    match tag.ref_str() {
      "interface" => {
        let Edn::Str(text) = value else {
          return Err(format!(
            "{owner}: expected `:ffi` `:wasm` `:interface` to be a string, got `{value}`"
          ));
        };
        let iface = text.as_ref();
        if !is_valid_wit_interface_path(iface) {
          return Err(format!(
            "{owner}: invalid WIT interface `{iface}` in `:ffi` `:wasm` `:interface`; expected `namespace:package/interface[@version]`"
          ));
        }
        binding.interface = Some(iface.to_owned());
      }
      "symbol" => {
        let Edn::Str(text) = value else {
          return Err(format!("{owner}: expected `:ffi` `:wasm` `:symbol` to be a string, got `{value}`"));
        };
        let sym = text.as_ref();
        if sym.is_empty() || sym.chars().any(char::is_whitespace) || sym.contains('#') || sym.contains('[') || sym.contains(']') {
          return Err(format!("{owner}: invalid export symbol `{sym}` in `:ffi` `:wasm` `:symbol`"));
        }
        binding.symbol = Some(sym.to_owned());
      }
      "own-params" => {
        binding.own_params = parse_wasm_own_params(value, owner)?;
      }
      other => {
        return Err(format!(
          "{owner}: unknown key `:{other}` in `:ffi` `:wasm` metadata; expected `:interface`, `:symbol`, or `:own-params`"
        ));
      }
    }
  }
  Ok(Some(binding))
}

/// Parse optional `:ffi` -> `:wasm` metadata for a `defwasm-import` definition.
///
/// Expected shape: `{} (:wasm $ {} (:own-params $ [] 0))`
/// where `:own-params` lists 0-based parameter indices that transfer WIT resource ownership (`own<T>`)
/// instead of borrowing (`borrow<T>`).
pub fn parse_wasm_import_binding(ffi: &Edn, owner: &str) -> Result<Option<WasmImportBinding>, String> {
  let Some(wasm_meta) = ffi_metadata_value(ffi, "wasm") else {
    return Ok(None);
  };
  let Edn::Map(map) = wasm_meta else {
    return Err(format!("{owner}: expected `:ffi` `:wasm` metadata to be a map, got `{wasm_meta}`"));
  };
  let mut binding = WasmImportBinding::default();
  for (key, value) in map.0.iter() {
    let Edn::Tag(tag) = key else {
      return Err(format!("{owner}: expected `:ffi` `:wasm` keys to be tags, got `{key}`"));
    };
    match tag.ref_str() {
      "own-params" => {
        binding.own_params = parse_wasm_own_params(value, owner)?;
      }
      other => {
        return Err(format!(
          "{owner}: unknown key `:{other}` in `defwasm-import` `:ffi` `:wasm` metadata; expected `:own-params`"
        ));
      }
    }
  }
  Ok(Some(binding))
}

/// Parse optional `:ffi` -> `:wasm` WIT resource metadata for a zero-field `defstruct`.
///
/// Expected shape: `{} (:wasm $ {} (:interface |ns:pkg/iface@0.1.0) (:resource |bucket))`.
pub fn parse_wasm_resource_binding(ffi: &Edn, owner: &str) -> Result<Option<WasmResourceBinding>, String> {
  let Some(wasm_meta) = ffi_metadata_value(ffi, "wasm") else {
    return Ok(None);
  };
  let Edn::Map(map) = wasm_meta else {
    return Err(format!("{owner}: expected `:ffi` `:wasm` metadata to be a map, got `{wasm_meta}`"));
  };
  let mut interface: Option<String> = None;
  let mut resource: Option<String> = None;
  for (key, value) in map.0.iter() {
    let Edn::Tag(tag) = key else {
      return Err(format!("{owner}: expected `:ffi` `:wasm` keys to be tags, got `{key}`"));
    };
    match tag.ref_str() {
      "interface" => {
        let Edn::Str(text) = value else {
          return Err(format!(
            "{owner}: expected `:ffi` `:wasm` `:interface` to be a string, got `{value}`"
          ));
        };
        let iface = text.as_ref();
        if !is_valid_wit_interface_path(iface) {
          return Err(format!(
            "{owner}: invalid WIT interface `{iface}` in `:ffi` `:wasm` `:interface`; expected `namespace:package/interface[@version]`"
          ));
        }
        interface = Some(iface.to_owned());
      }
      "resource" => {
        let Edn::Str(text) = value else {
          return Err(format!(
            "{owner}: expected `:ffi` `:wasm` `:resource` to be a string, got `{value}`"
          ));
        };
        let res = text.as_ref();
        if !is_valid_wit_resource_name(res) {
          return Err(format!("{owner}: invalid WIT resource name `{res}` in `:ffi` `:wasm` `:resource`"));
        }
        resource = Some(res.to_owned());
      }
      other => {
        return Err(format!(
          "{owner}: unknown key `:{other}` in WIT resource `:ffi` `:wasm` metadata; expected `:interface` and `:resource`"
        ));
      }
    }
  }
  match (interface, resource) {
    (Some(interface), Some(resource)) => Ok(Some(WasmResourceBinding { interface, resource })),
    (None, None) => Ok(None),
    _ => Err(format!(
      "{owner}: WIT resource `:ffi` `:wasm` metadata requires both `:interface` and `:resource`"
    )),
  }
}

/// Whether definition-level `:ffi` metadata marks an external-object host trait.
pub fn ffi_metadata_is_external_object(ffi: &Edn) -> bool {
  matches!(ffi_metadata_value(ffi, "kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "external-object")
}

/// Whether definition-level `:ffi` metadata marks an external host input union (`defexternal-union`).
pub fn ffi_metadata_is_external_union(ffi: &Edn) -> bool {
  matches!(ffi_metadata_value(ffi, "kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "external-union")
}

/// Read the optional host target from definition-level `:ffi` metadata.
///
/// Definitions without a target are shared across entry targets. Callers that
/// implement fail-closed checks should surface the returned error instead of
/// treating malformed target metadata as shared.
pub fn parse_ffi_target(ffi: &Edn) -> Result<Option<SnapshotTarget>, String> {
  match ffi {
    Edn::Struct(_) => {}
    Edn::Map(value) => {
      if let Some(key) = value.0.keys().find(|key| !matches!(key, Edn::Tag(_))) {
        return Err(format!("expected definition :ffi map keys to be tags, got `{key}`"));
      }
    }
    _ => return Err(format!("expected definition :ffi metadata to be a map or struct, got `{ffi}`")),
  }
  let value = ffi_metadata_value(ffi, "target");
  let Some(value) = value else {
    return Ok(None);
  };
  let name = match value {
    Edn::Tag(tag) => tag.ref_str(),
    Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':'),
    _ => return Err(format!("expected :ffi :target to be a tag, string, or symbol, got `{value}`")),
  };
  match name {
    "browser" => Ok(Some(SnapshotTarget::Browser)),
    "node" => Ok(Some(SnapshotTarget::Node)),
    "native" => Ok(Some(SnapshotTarget::Native)),
    "wasm" => Ok(Some(SnapshotTarget::Wasm)),
    _ => Err(format!("unknown :ffi :target `{name}`; expected browser, node, native, or wasm")),
  }
}

/// Per-entry capability policy. Features remain implementation metadata; this
/// policy only controls the diagnostics emitted when a body uses a capability
/// without declaring it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FeaturePolicy {
  #[default]
  Allow,
  Warn,
  Error,
}

impl FeaturePolicy {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Allow => "allow",
      Self::Warn => "warn",
      Self::Error => "error",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
  pub mode: SnapshotRunMode,
  #[serde(rename = "init-fn")]
  pub init_fn: String,
  #[serde(rename = "reload-fn")]
  pub reload_fn: String,
  /// Human-oriented semantic context for this entry.
  #[serde(default)]
  pub description: String,
  #[serde(default)]
  pub modules: Vec<String>,
  #[serde(default, rename = "type-slots")]
  pub type_slots: HashMap<String, String>,
  #[serde(default, rename = "feature-policy")]
  pub feature_policy: HashMap<String, FeaturePolicy>,
  /// Optional host target. Omitting it preserves old projects and disables
  /// target-specific FFI validation for that entry.
  #[serde(default)]
  pub target: Option<SnapshotTarget>,
}

pub const VERIFICATION_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerificationCheckKind {
  Strict,
}

impl VerificationCheckKind {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Strict => "strict",
    }
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerificationFailurePolicy {
  #[default]
  Stop,
  Continue,
}

impl VerificationFailurePolicy {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Stop => "stop",
      Self::Continue => "continue",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationProfile {
  pub entries: Vec<String>,
  pub checks: Vec<VerificationCheckKind>,
  #[serde(default, rename = "on-failure")]
  pub on_failure: VerificationFailurePolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationConfig {
  #[serde(rename = "schema-version")]
  pub schema_version: u32,
  pub profiles: HashMap<String, VerificationProfile>,
  #[serde(default, rename = "host-requirements")]
  pub host_requirements: HashMap<String, String>,
  #[serde(default, rename = "external-gates")]
  pub external_gates: Vec<String>,
}

impl Default for VerificationConfig {
  fn default() -> Self {
    Self {
      schema_version: VERIFICATION_SCHEMA_VERSION,
      profiles: HashMap::new(),
      host_requirements: HashMap::new(),
      external_gates: Vec::new(),
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NsEntry {
  #[serde(default)]
  pub doc: String,
  pub code: Cirru,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInSnapShot {
  pub ns: NsEntry,
  pub defs: HashMap<String, CodeEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawCodeEntry {
  #[serde(default)]
  pub doc: String,
  #[serde(default)]
  pub examples: Vec<Cirru>,
  #[serde(default)]
  pub tests: Vec<RawTestEntry>,
  #[serde(default)]
  pub tags: Vec<String>,
  pub code: Cirru,
  #[serde(default)]
  pub schema: Option<Edn>,
  #[serde(default)]
  pub ffi: Option<Edn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawTestEntry {
  pub name: String,
  pub code: Cirru,
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default, rename = "expect-trap")]
  pub expect_trap: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawFileInSnapShot {
  pub ns: NsEntry,
  pub defs: HashMap<String, RawCodeEntry>,
}

pub const MODULE_TARGET_INCOMPATIBLE_ERROR: &str = "E_TARGET_MISMATCH";

/// Declared execution target or WASI world supported by a Calcit module snapshot (`:targets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ModuleTarget {
  #[serde(rename = "browser")]
  Browser,
  #[serde(rename = "node")]
  Node,
  #[serde(rename = "native")]
  Native,
  #[serde(rename = "wasm")]
  Wasm,
  #[serde(rename = "wasi/command")]
  WasiCommand,
  #[serde(rename = "wasi/http")]
  WasiHttp,
  #[serde(rename = "wasi/realtime")]
  WasiRealtime,
  #[serde(rename = "wasi/component")]
  WasiComponent,
}

impl ModuleTarget {
  pub const ALL_NAMES: &'static [&'static str] = &[
    "browser",
    "node",
    "native",
    "wasm",
    "wasi/command",
    "wasi/http",
    "wasi/realtime",
    "wasi/component",
  ];

  pub fn as_str(self) -> &'static str {
    match self {
      Self::Browser => "browser",
      Self::Node => "node",
      Self::Native => "native",
      Self::Wasm => "wasm",
      Self::WasiCommand => "wasi/command",
      Self::WasiHttp => "wasi/http",
      Self::WasiRealtime => "wasi/realtime",
      Self::WasiComponent => "wasi/component",
    }
  }

  pub fn parse(value: &str) -> Option<Self> {
    match value {
      "browser" => Some(Self::Browser),
      "node" => Some(Self::Node),
      "native" => Some(Self::Native),
      "wasm" => Some(Self::Wasm),
      "wasi/command" => Some(Self::WasiCommand),
      "wasi/http" => Some(Self::WasiHttp),
      "wasi/realtime" => Some(Self::WasiRealtime),
      "wasi/component" => Some(Self::WasiComponent),
      _ => None,
    }
  }

  pub fn from_snapshot_target(target: SnapshotTarget) -> Self {
    match target {
      SnapshotTarget::Browser => Self::Browser,
      SnapshotTarget::Node => Self::Node,
      SnapshotTarget::Native => Self::Native,
      SnapshotTarget::Wasm => Self::Wasm,
    }
  }

  pub fn from_wasi_world(world: &str) -> Option<Self> {
    match world {
      "command" => Some(Self::WasiCommand),
      "http" => Some(Self::WasiHttp),
      "realtime" => Some(Self::WasiRealtime),
      "component" => Some(Self::WasiComponent),
      _ => None,
    }
  }

  /// Empty `:targets` keeps legacy modules unrestricted. Portable `:wasm` also satisfies WASI worlds.
  pub fn supports(declared: &[Self], required: Self) -> bool {
    if declared.is_empty() {
      return true;
    }
    declared.contains(&required)
      || (matches!(
        required,
        Self::WasiCommand | Self::WasiHttp | Self::WasiRealtime | Self::WasiComponent
      ) && declared.contains(&Self::Wasm))
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawSnapshot {
  pub package: String,
  pub about: Option<String>,
  #[serde(default = "default_version")]
  pub version: String,
  #[serde(default)]
  pub targets: Vec<ModuleTarget>,
  pub entries: HashMap<String, SnapshotEntry>,
  pub files: HashMap<String, RawFileInSnapShot>,
  #[serde(default)]
  pub verification: VerificationConfig,
}

impl RawCodeEntry {
  fn into_code_entry(self, owner: &str) -> Result<CodeEntry, String> {
    let schema = match self.schema {
      None | Some(Edn::Nil) => DYNAMIC_TYPE.clone(),
      Some(value) => with_type_annotation_warning_context(owner.to_owned(), || parse_loaded_schema_annotation(&value, owner))?,
    };

    let tests = self
      .tests
      .into_iter()
      .map(|test| TestEntry {
        name: test.name,
        code: test.code,
        tags: tags_vec_to_set(test.tags),
        expect_trap: test.expect_trap,
      })
      .collect::<Vec<_>>();
    validate_test_entries(&tests, owner)?;
    let (code, ffi) = normalize_entry_external(self.code, self.ffi, owner)?;
    // Match the text loader: a definition-kind schema stored as Dynamic must
    // become the canonical marker, including for `defexternal`-lowered
    // `deftrait` entries.
    let schema = normalize_schema_for_code(&code, &schema);

    Ok(CodeEntry {
      doc: self.doc,
      examples: self.examples,
      tests,
      tags: tags_vec_to_set(self.tags),
      code,
      schema,
      ffi,
    })
  }
}

pub fn decode_binary_snapshot(bytes: &[u8]) -> Result<Snapshot, String> {
  let raw: RawSnapshot = rmp_serde::from_slice(bytes).map_err(|e| e.to_string())?;
  let mut files: HashMap<String, FileInSnapShot> = HashMap::with_capacity(raw.files.len());

  for (file_name, raw_file) in raw.files {
    let ns = raw_file.ns;
    let mut defs: HashMap<String, CodeEntry> = HashMap::with_capacity(raw_file.defs.len());

    for (def_name, raw_entry) in raw_file.defs {
      let owner = format!("{file_name}/{def_name}");
      defs.insert(def_name, raw_entry.into_code_entry(&owner)?);
    }

    files.insert(file_name, FileInSnapShot { ns, defs });
  }

  Ok(Snapshot {
    package: raw.package,
    about: raw.about,
    version: raw.version,
    targets: raw.targets,
    entries: raw.entries,
    verification: raw.verification,
    files,
    active_entry: default_active_entry(),
  })
}

impl From<&FileInSnapShot> for Edn {
  fn from(data: &FileInSnapShot) -> Edn {
    let mut defs_map = EdnMapView::default();
    for (k, v) in &data.defs {
      defs_map.insert(Edn::Symbol(k.as_str().into()), Edn::from(v));
    }
    Edn::Struct(EdnStructView {
      name: Arc::from("FileEntry"),
      pairs: vec![("defs".into(), Edn::from(defs_map)), ("ns".into(), Edn::from(&data.ns))], // TODO
    })
  }
}

impl TryFrom<&Edn> for FileInSnapShot {
  type Error = String;
  fn try_from(data: &Edn) -> Result<Self, String> {
    parse_file_in_snapshot_with_context(data, "<file>")
  }
}

impl TryFrom<Edn> for FileInSnapShot {
  type Error = String;
  fn try_from(data: Edn) -> Result<Self, String> {
    parse_file_in_snapshot_with_context(&data, "<file>")
  }
}

impl From<FileInSnapShot> for Edn {
  fn from(data: FileInSnapShot) -> Edn {
    let mut defs_map = EdnMapView::default();
    for (k, v) in data.defs {
      defs_map.insert(Edn::Symbol(k.as_str().into()), Edn::from(v));
    }
    Edn::map_from_iter([("defs".into(), Edn::from(defs_map)), ("ns".into(), data.ns.into())])
  }
}

fn parse_edn_string_field(value: &Edn, field: &str) -> Result<String, String> {
  match value {
    Edn::Str(text) => Ok(text.to_string()),
    _ => from_edn(value.to_owned()).map_err(|e| format!("failed to parse {field}: {}", format_deserialize_error(&e, value))),
  }
}

fn parse_edn_cirru_field(value: &Edn, field: &str) -> Result<Cirru, String> {
  match value {
    Edn::Quote(cirru) => Ok(cirru.clone()),
    _ => from_edn(value.to_owned()).map_err(|e| format!("failed to parse {field}: {}", format_deserialize_error(&e, value))),
  }
}

fn parse_edn_cirru_list_field(value: &Edn, field: &str) -> Result<Vec<Cirru>, String> {
  if let Edn::List(items) = value {
    let mut out = Vec::with_capacity(items.0.len());
    let mut all_quotes = true;
    for item in &items.0 {
      if let Edn::Quote(cirru) = item {
        out.push(cirru.clone());
      } else {
        all_quotes = false;
        break;
      }
    }
    if all_quotes {
      return Ok(out);
    }
  }
  from_edn(value.to_owned()).map_err(|e| format!("failed to parse {field}: {}", format_deserialize_error(&e, value)))
}

impl TryFrom<&Edn> for NsEntry {
  type Error = String;
  fn try_from(data: &Edn) -> Result<Self, String> {
    let mut doc = String::new();
    let mut code: Option<Cirru> = None;

    match data {
      Edn::Struct(struct_value) => {
        for (key, value) in &struct_value.pairs {
          match key.arc_str().as_ref() {
            "doc" => {
              doc = parse_edn_string_field(value, "NsEntry.doc")?;
            }
            "code" => {
              code = Some(parse_edn_cirru_field(value, "NsEntry.code")?);
            }
            _ => {}
          }
        }
      }
      Edn::Map(map) => {
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("doc"))) {
          doc = parse_edn_string_field(value, "NsEntry.doc")?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("code"))) {
          code = Some(parse_edn_cirru_field(value, "NsEntry.code")?);
        }
      }
      other => {
        return Err(format!(
          "failed to parse NsEntry: expected struct/map, got: {}",
          format_edn_display(other)
        ));
      }
    }

    Ok(NsEntry {
      doc,
      code: code.ok_or_else(|| "failed to parse NsEntry: missing code field".to_owned())?,
    })
  }
}

impl TryFrom<Edn> for NsEntry {
  type Error = String;
  fn try_from(data: Edn) -> Result<Self, String> {
    Self::try_from(&data)
  }
}

impl From<NsEntry> for Edn {
  fn from(data: NsEntry) -> Self {
    let mut pairs = Vec::with_capacity(2);
    if !data.doc.is_empty() {
      pairs.push(("doc".into(), data.doc.into()));
    }
    pairs.push(("code".into(), data.code.into()));
    Edn::struct_from_pairs("NsEntry", &pairs)
  }
}

impl From<&NsEntry> for Edn {
  fn from(data: &NsEntry) -> Self {
    let mut pairs = Vec::with_capacity(2);
    if !data.doc.is_empty() {
      pairs.push(("doc".into(), data.doc.to_owned().into()));
    }
    pairs.push(("code".into(), data.code.to_owned().into()));
    Edn::struct_from_pairs("NsEntry", &pairs)
  }
}

/// Custom serde for `CodeEntry::schema`.
/// The binary RMP format stores schemas as `Option<Edn>` (compatible with `build.rs`);
/// at runtime we keep a parsed `Arc<CalcitTypeAnnotation>` for direct use.
mod schema_serde {
  use super::*;

  pub fn default_schema() -> Arc<CalcitTypeAnnotation> {
    DYNAMIC_TYPE.clone()
  }

  pub fn serialize<S>(schema: &Arc<CalcitTypeAnnotation>, s: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    let edn: Option<Edn> = match schema.as_ref() {
      CalcitTypeAnnotation::Dynamic if schema_annotation_is_missing(schema) => None,
      CalcitTypeAnnotation::Dynamic => Some(schema_annotation_to_edn(schema.as_ref())),
      // Keep the binary snapshot representation of function schemas stable:
      // build.rs and older runtimes expect the direct map form here. Value
      // annotations use their ordinary type-expression representation.
      CalcitTypeAnnotation::Fn(fn_annot) => Some(fn_annot.to_schema_edn()),
      annotation => Some(schema_annotation_to_edn(annotation)),
    };
    edn.serialize(s)
  }

  pub fn deserialize<'de, D>(d: D) -> Result<Arc<CalcitTypeAnnotation>, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    let opt = Option::<Edn>::deserialize(d)?;
    Ok(match opt {
      None | Some(Edn::Nil) => DYNAMIC_TYPE.clone(),
      Some(v) => parse_loaded_schema_annotation(&v, "CodeEntry.schema").map_err(serde::de::Error::custom)?,
    })
  }
}

/// Missing schemas use the shared Dynamic singleton. An explicitly declared
/// `:: Dynamic` is parsed into its own Arc so analysis and binary snapshots can
/// preserve the difference between omitted and intentionally untyped schemas.
pub fn schema_annotation_is_missing(schema: &Arc<CalcitTypeAnnotation>) -> bool {
  matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) && Arc::ptr_eq(schema, &DYNAMIC_TYPE)
}

mod tags_serde {
  use super::*;

  pub fn serialize<S>(tags: &HashSet<EdnTag>, s: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    tags_set_to_vec(tags).serialize(s)
  }

  pub fn deserialize<'de, D>(d: D) -> Result<HashSet<EdnTag>, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    let tags = Vec::<String>::deserialize(d)?;
    Ok(tags_vec_to_set(tags))
  }
}

/// `Tuple` used to name Enum; it is now the positional type and needs element types.
const BARE_TUPLE_SCHEMA_ERROR: &str = "`Tuple` needs its element types, such as `Tuple Number String`.";

fn parse_loaded_schema_annotation(value: &Edn, owner: &str) -> Result<Arc<CalcitTypeAnnotation>, String> {
  if let Some(hit) = find_legacy_any_in_schema_edn(value) {
    return Err(format!(
      "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} uses retired `:any` type alias in `{hit}`; write `Dynamic` (or a concrete type / `:generics` type variable) instead."
    ));
  }
  if let Some(spelling) = find_removed_anonymous_enum_in_schema_edn(value) {
    return Err(format!(
      "{owner}: {}",
      crate::calcit::type_expr::removed_anonymous_enum_message(&spelling)
    ));
  }
  if let Some(is_ref) = find_removed_open_cache_in_schema_edn(value) {
    let message = if is_ref {
      crate::calcit::type_expr::removed_open_cache_ref_message()
    } else {
      crate::calcit::type_expr::removed_open_cache_fn_message()
    };
    return Err(format!("{owner}: {message}"));
  }
  let annotation = parse_loaded_schema_annotation_form(value, owner)?;
  match crate::calcit::decode_boundary_shape_error(&annotation) {
    Some(reason) => Err(format!("[E_CODEC_DERIVE] {owner}: {reason}")),
    None => Ok(annotation),
  }
}

/// Returns the offending spelling if a loaded schema EDN uses retired `AnyEnum` / bare `Enum` / `:enum` / `:tuple`.
fn find_removed_anonymous_enum_in_schema_edn(value: &Edn) -> Option<String> {
  match value {
    Edn::Symbol(sym) if matches!(sym.as_ref(), "AnyEnum" | "Enum") => Some(sym.to_string()),
    Edn::Tag(tag) if matches!(tag.ref_str(), "enum" | "tuple") => Some(format!(":{}", tag.ref_str())),
    Edn::Quote(code) => find_removed_anonymous_enum_in_cirru(code),
    Edn::List(items) => items.0.iter().find_map(find_removed_anonymous_enum_in_schema_edn),
    Edn::Set(items) => items.0.iter().find_map(find_removed_anonymous_enum_in_schema_edn),
    Edn::Enum(enum_value) => {
      if enum_value.type_name.is_none() && matches!(enum_value.variant.as_ref(), "AnyEnum" | "Enum" | "enum" | "tuple") {
        Some(enum_value.variant.to_string())
      } else {
        enum_value.extra.iter().find_map(find_removed_anonymous_enum_in_schema_edn)
      }
    }
    Edn::Map(map) => map.0.iter().find_map(|(key, val)| {
      if matches!(key, Edn::Tag(tag) if matches!(tag.ref_str(), "features" | "kind" | "open")) {
        None
      } else {
        find_removed_anonymous_enum_in_schema_edn(val)
      }
    }),
    _ => None,
  }
}

fn find_removed_anonymous_enum_in_cirru(node: &Cirru) -> Option<String> {
  match node {
    Cirru::Leaf(s) => {
      let bare = s.trim_start_matches('\'');
      if matches!(bare, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
        Some(bare.to_owned())
      } else {
        None
      }
    }
    Cirru::List(items) => {
      if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), ":features" | ":kind" | ":open")) {
        return None;
      }
      items.iter().find_map(find_removed_anonymous_enum_in_cirru)
    }
  }
}

/// Returns `Some(true)` if an unquoted canonical EDN schema uses `(:open :cache)` on `Ref`,
/// or `Some(false)` if it uses `(:open :cache)` on `Fn`.
fn find_removed_open_cache_in_schema_edn(value: &Edn) -> Option<bool> {
  match value {
    Edn::Enum(enum_value) => {
      if enum_value.type_name.is_none()
        && enum_value.variant.as_ref().eq_ignore_ascii_case("Ref")
        && let Some(Edn::Map(meta)) = enum_value.extra.get(1)
        && matches!(meta.tag_get("open"), Some(Edn::Tag(tag)) if tag.ref_str() == "cache")
      {
        return Some(true);
      }
      enum_value.extra.iter().find_map(find_removed_open_cache_in_schema_edn)
    }
    Edn::Map(map) => {
      if matches!(map.tag_get("open"), Some(Edn::Tag(tag)) if tag.ref_str() == "cache") {
        return Some(false);
      }
      map.0.iter().find_map(|(_, val)| find_removed_open_cache_in_schema_edn(val))
    }
    Edn::List(items) => items.0.iter().find_map(find_removed_open_cache_in_schema_edn),
    Edn::Set(items) => items.0.iter().find_map(find_removed_open_cache_in_schema_edn),
    _ => None,
  }
}

fn find_legacy_any_in_schema_edn(value: &Edn) -> Option<String> {
  match value {
    Edn::Tag(tag) if tag.ref_str() == "any" => Some(":any".to_owned()),
    Edn::Quote(code) => find_legacy_any_in_type(code).map(render_cirru_inline),
    Edn::List(items) => items.0.iter().find_map(find_legacy_any_in_schema_edn),
    Edn::Set(items) => items.0.iter().find_map(find_legacy_any_in_schema_edn),
    Edn::Enum(enum_value) => enum_value.extra.iter().find_map(find_legacy_any_in_schema_edn),
    Edn::Map(map) => map.0.iter().find_map(|(key, val)| {
      if matches!(key, Edn::Tag(tag) if tag.ref_str() == "features") {
        None
      } else {
        find_legacy_any_in_schema_edn(val)
      }
    }),
    _ => None,
  }
}

fn find_forbidden_nil_in_schema_edn(value: &Edn) -> Option<String> {
  match value {
    Edn::Nil => None,
    Edn::Tag(tag) if tag.ref_str() == "nil" => Some(":nil".to_owned()),
    Edn::Symbol(sym) if matches!(sym.as_ref(), "Nil" | "nil") => Some(sym.to_string()),
    Edn::Quote(code) => find_forbidden_nil_in_type(code).map(render_cirru_inline),
    Edn::List(items) => items.0.iter().find_map(find_forbidden_nil_in_schema_edn),
    Edn::Set(items) => items.0.iter().find_map(find_forbidden_nil_in_schema_edn),
    Edn::Enum(enum_value) => {
      if enum_value.extra.is_empty() && matches!(enum_value.variant.as_ref(), "Nil" | "nil") {
        Some(enum_value.variant.to_string())
      } else {
        enum_value.extra.iter().find_map(find_forbidden_nil_in_schema_edn)
      }
    }
    Edn::Map(map) => map.0.iter().find_map(|(key, val)| {
      if matches!(key, Edn::Tag(tag) if matches!(tag.ref_str(), "features" | "open" | "kind" | "rest" | "guard" | "optional")) {
        None
      } else {
        find_forbidden_nil_in_schema_edn(val)
      }
    }),
    _ => None,
  }
}

fn parse_loaded_schema_annotation_form(value: &Edn, owner: &str) -> Result<Arc<CalcitTypeAnnotation>, String> {
  if matches!(value, Edn::Nil) {
    return Ok(DYNAMIC_TYPE.clone());
  }

  // A top-level quoted symbol is rendered by Cirru EDN as `'String` (rather
  // than as a list context such as `[] 'String`) and parses back as `Quote`.
  // Treat that one-node quote as the canonical nominal type spelling while
  // keeping all older tag spellings accepted below.
  // Compact storage `quote $ Fn Number (-> String)` goes through the same
  // desugaring as `edit schema` input.
  if let Edn::Quote(payload @ Cirru::List(_)) = value {
    if !crate::calcit::type_expr::is_compact_payload(payload) {
      return Err(format!(
        "{owner} quotes a non-compact schema; write it as `quote $ Fn ...` or `quote $ Macro ...`"
      ));
    }
    return self::schema_validation::parse_schema_annotation_for_load(payload).map_err(|e| format!("failed to parse {owner}: {e}"));
  }

  if let Edn::Quote(leaf @ Cirru::Leaf(symbol)) = value {
    if symbol.as_ref() == "Tuple" {
      return Err(format!("{owner}: {BARE_TUPLE_SCHEMA_ERROR}"));
    }
    let annotation = CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::Symbol(symbol.clone()));
    if CalcitTypeAnnotation::canonical_type_symbol_name(symbol).is_some() {
      return Ok(annotation);
    }
    // `quote app.main/Person` names a nominal type in compact storage.
    if let Ok(quoted) = crate::calcit::type_expr::desugar_type_expr(leaf) {
      return self::schema_validation::parse_schema_annotation_for_load(&quoted).map_err(|e| format!("failed to parse {owner}: {e}"));
    }
  }

  // Snapshot writers wrap standalone type symbols as zero-payload EDN enums
  // (`:: 'String`, `:: 'StructDef`, ...). Decode those wrappers back through
  // the canonical symbol parser. Otherwise a second unrelated Snapshot write
  // would interpret definition-kind markers as anonymous Enum values and
  // silently serialize `StructDef`/`EnumDef` as `Enum`.
  if let Edn::Enum(view) = value
    && view.extra.is_empty()
    && view.variant.as_ref() == "Tuple"
  {
    return Err(format!("{owner}: {BARE_TUPLE_SCHEMA_ERROR}"));
  }
  if let Some(annotation) = parse_zero_payload_schema_wrapper(value) {
    return Ok(annotation);
  }

  // Primitive type tag stored as a plain EDN tag (e.g. :string, :number).
  if let Edn::Tag(tag) = value {
    let tag_name = tag.ref_str();
    if tag_name == "any" {
      return Err(format!(
        "[{LEGACY_TYPE_SYNTAX_CODE}] {owner} uses retired `:any` type alias; write `quote Dynamic` (or a concrete type / `:generics` type variable) instead."
      ));
    }
    if PRIMITIVE_SCHEMA_TAGS.contains(&tag_name) {
      return Ok(Arc::new(CalcitTypeAnnotation::from_tag_name(tag_name)));
    }
    return Err(format!(
      "unknown primitive schema tag `:{tag_name}` in {owner}; valid tags: {}",
      PRIMITIVE_SCHEMA_TAGS.join(", ")
    ));
  }

  if let Ok(normalized) = normalize_schema_edn(value) {
    let schema_cirru = parse_schema_cirru_from_edn(&normalized).map_err(|e| {
      format!(
        "failed to convert {owner} into Cirru: {e}; schema={}",
        format_edn_preview(&normalized)
      )
    })?;
    parse_schema_data(&schema_cirru)
      .map_err(|e| format!("failed to validate {owner}: {e}; schema={}", format_edn_preview(&normalized)))?;

    if let Some(signature) = CalcitTypeAnnotation::parse_macro_signature_from_edn(&normalized) {
      return Ok(Arc::new(CalcitTypeAnnotation::Macro(Arc::new(signature))));
    }
    return CalcitTypeAnnotation::parse_fn_schema_from_edn(&normalized)
      .map(|s| Arc::new(CalcitTypeAnnotation::Fn(Arc::new(s))))
      .ok_or_else(|| {
        format!(
          "failed to parse {owner} as function schema after normalization; schema={}",
          format_edn_preview(&normalized)
        )
      });
  }

  let schema_cirru = parse_schema_cirru_from_edn(value)
    .map_err(|e| format!("failed to convert {owner} into Cirru: {e}; schema={}", format_edn_preview(value)))?;
  parse_schema_data(&schema_cirru).map_err(|e| format!("failed to validate {owner}: {e}; schema={}", format_edn_preview(value)))?;

  let annotation = CalcitTypeAnnotation::parse_type_annotation_from_edn(value);
  if matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Err(format!(
      "failed to parse {owner} as a standalone type annotation; schema={}",
      format_edn_preview(value)
    ));
  }
  Ok(annotation)
}

fn parse_zero_payload_schema_wrapper(value: &Edn) -> Option<Arc<CalcitTypeAnnotation>> {
  let Edn::Enum(view) = value else { return None };
  if !view.extra.is_empty() {
    return None;
  }
  if let Some(open) = CalcitTypeAnnotation::open_family_type(&view.variant) {
    return Some(open);
  }
  let canonical = CalcitTypeAnnotation::canonical_type_symbol_name(&view.variant)?;
  if matches!(canonical, "JsNullish" | "Variadic" | "Dyn") {
    return None;
  }
  Some(CalcitTypeAnnotation::parse_type_annotation_from_edn(&Edn::Symbol(Arc::from(
    canonical,
  ))))
}

fn tags_vec_to_set(tags: Vec<String>) -> HashSet<EdnTag> {
  tags.into_iter().map(|tag| EdnTag::new(tag.trim_start_matches(':'))).collect()
}

fn tags_set_to_vec(tags: &HashSet<EdnTag>) -> Vec<String> {
  let mut items: Vec<String> = tags.iter().map(|tag| format!(":{}", tag.ref_str())).collect();
  items.sort();
  items
}

pub fn parse_code_entry_tags_from_edn(value: &Edn) -> Result<HashSet<EdnTag>, String> {
  match value {
    Edn::Set(set) => {
      let mut tags = HashSet::with_capacity(set.0.len());
      for item in &set.0 {
        match item {
          Edn::Tag(tag) => {
            tags.insert(tag.clone());
          }
          other => {
            return Err(format!("CodeEntry.tags expects tag items, got: {}", format_edn_preview(other)));
          }
        }
      }
      Ok(tags)
    }
    other => Err(format!("CodeEntry.tags expects a hashset, got: {}", format_edn_preview(other))),
  }
}

fn tags_to_edn(tags: &HashSet<EdnTag>) -> Edn {
  #[allow(clippy::mutable_key_type)]
  let items: HashSet<Edn> = tags.iter().map(|tag| Edn::Tag(tag.clone())).collect();
  Edn::Set(EdnSetView(items))
}

/// Convert a loaded definition schema annotation into snapshot-style EDN.
pub fn schema_annotation_to_edn(schema: &CalcitTypeAnnotation) -> Edn {
  // Checked before the `Custom` arm, which would write `AnyStruct` as `Struct`.
  let expression = if let Some(name) = schema.open_family_name() {
    Edn::Symbol(Arc::from(name))
  } else {
    match schema {
      CalcitTypeAnnotation::Dynamic => Edn::Symbol(Arc::from("Dynamic")),
      CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.to_wrapped_schema_edn(),
      CalcitTypeAnnotation::Macro(signature) => signature.to_wrapped_schema_edn(),
      // Runtime-resolved nominal types are intentionally persisted as their
      // broad schema kinds. Their concrete definitions belong to source code,
      // and serializing only a local name would lose namespace identity.
      CalcitTypeAnnotation::OpenFamily(family) => family
        .symbol_name()
        .map(|name| Edn::Symbol(Arc::from(name)))
        .unwrap_or_else(|| Edn::Symbol(Arc::from("Dynamic"))),
      CalcitTypeAnnotation::TraitDef(_) => Edn::Symbol(Arc::from("Trait")),
      CalcitTypeAnnotation::ImplDef(_) => Edn::Symbol(Arc::from("Impl")),
      CalcitTypeAnnotation::Union(_) => Edn::Symbol(Arc::from("Dynamic")),
      CalcitTypeAnnotation::Struct(..) => Edn::Symbol(Arc::from("Struct")),
      CalcitTypeAnnotation::Enum(..) => Edn::Symbol(Arc::from("Enum")),
      CalcitTypeAnnotation::TraitSet(_) => Edn::Symbol(Arc::from("Trait")),
      other => other.to_type_edn(),
    }
  };
  // A lone EDN symbol in a struct field is parsed as a Cirru quote. Wrap it
  // as a zero-argument type expression so Snapshot serialization remains
  // structurally unambiguous while rendering source-level `:: 'String`.
  match expression {
    Edn::Symbol(name) => Edn::enum_value(name, vec![]),
    other => other,
  }
}

/// Snapshot spelling of a definition schema: the compact `quote $ Fn ...`
/// form when it round-trips exactly, otherwise the canonical EDN.
pub fn schema_annotation_to_storage_edn(schema: &CalcitTypeAnnotation) -> Edn {
  let canonical = schema_annotation_to_edn(schema);
  match compact_type_spelling(&canonical) {
    Some(compact) => Edn::Quote(compact),
    None => canonical,
  }
}

/// Compact spelling (the payload of `quote $ ...`) of a definition schema when
/// it round-trips exactly.
pub fn compact_type_spelling(canonical: &Edn) -> Option<Cirru> {
  let compact = match canonical {
    Edn::Enum(view) if view.type_name.is_none() && (!view.extra.is_empty() || matches!(view.variant.as_ref(), "Fn" | "Macro")) => {
      crate::calcit::type_expr::print_type_compact(canonical).ok()
    }
    Edn::Enum(view) if view.type_name.is_none() && view.extra.is_empty() => Some(Cirru::Leaf(view.variant.clone())),
    _ => None,
  }?;
  round_trip_compact(compact, canonical)
}

/// Compact spelling of any type EDN for display (`query type`, `query schema`),
/// including bare names and `::` type lists; `None` when no exact spelling exists.
pub fn compact_type_display(canonical: &Edn) -> Option<Cirru> {
  match canonical {
    Edn::Symbol(_) | Edn::List(_) => {
      let compact = crate::calcit::type_expr::print_type_compact(canonical).ok()?;
      round_trip_compact(compact, canonical)
    }
    _ => compact_type_spelling(canonical),
  }
}

fn round_trip_compact(compact: Cirru, canonical: &Edn) -> Option<Cirru> {
  if let Cirru::Leaf(name) = &compact
    && CalcitTypeAnnotation::canonical_type_symbol_name(name) == Some(name.as_ref())
  {
    return Some(compact);
  }
  // Compare spellings structurally rather than by re-parsing: parsing resolves
  // nominal names against whatever the program registry holds at this moment,
  // which made the stored form depend on load order.
  match crate::calcit::type_expr::desugar_type_expr(&compact) {
    Ok(back) if normalize_type_edn(&schema_cirru_to_edn(back.clone())) == normalize_type_edn(canonical) => Some(compact),
    _ => None,
  }
}

/// Folds equivalent encodings of one type: a zero-payload `:: 'Name` is the
/// symbol `Name`, and a type-ref vector `[] ':: 'Name args…` is `:: 'Name args…`.
fn normalize_type_edn(edn: &Edn) -> Edn {
  match edn {
    Edn::Enum(view) if view.type_name.is_none() && view.extra.is_empty() => Edn::Symbol(view.variant.clone()),
    Edn::Enum(view) => Edn::Enum(cirru_edn::EdnEnumView {
      variant: view.variant.clone(),
      type_name: view.type_name.clone(),
      extra: view.extra.iter().map(normalize_type_edn).collect(),
    }),
    Edn::List(EdnListView(items)) => match items.as_slice() {
      [Edn::Symbol(head), Edn::Symbol(name), rest @ ..] if head.as_ref() == "::" => {
        normalize_type_edn(&Edn::enum_value(name.clone(), rest.to_vec()))
      }
      _ => Edn::List(EdnListView(items.iter().map(normalize_type_edn).collect())),
    },
    Edn::Map(EdnMapView(map)) => Edn::Map(EdnMapView(map.iter().map(|(k, v)| (k.clone(), normalize_type_edn(v))).collect())),
    other => other.clone(),
  }
}

fn code_entry_edn_pairs(data: &CodeEntry) -> Vec<(EdnTag, Edn)> {
  let schema = normalize_schema_for_code(&data.code, &data.schema);
  let mut pairs = Vec::new();
  if !data.doc.is_empty() {
    pairs.push(("doc".into(), data.doc.to_owned().into()));
  }
  if !data.examples.is_empty() {
    pairs.push(("examples".into(), data.examples.to_owned().into()));
  }
  if !data.tags.is_empty() {
    pairs.push(("tags".into(), tags_to_edn(&data.tags)));
  }
  if !data.tests.is_empty() {
    pairs.push(("tests".into(), Edn::List(EdnListView(data.tests.iter().map(Edn::from).collect()))));
  }
  pairs.push(("code".into(), data.code.to_owned().into()));
  // Absence is an inference hole, not an explicit open boundary. Preserve
  // that distinction through every structural edit and format round trip.
  if !schema_annotation_is_missing(&schema) {
    pairs.push(("schema".into(), schema_annotation_to_storage_edn(schema.as_ref())));
  }
  if let Some(ffi) = &data.ffi {
    pairs.push(("ffi".into(), ffi.clone()));
  }
  pairs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestEntry {
  pub name: String,
  pub code: Cirru,
  #[serde(default, with = "tags_serde")]
  pub tags: HashSet<EdnTag>,
  #[serde(default, rename = "expect-trap", skip_serializing_if = "Option::is_none")]
  pub expect_trap: Option<String>,
}

pub fn validate_test_names<'a>(names: impl IntoIterator<Item = &'a str>, owner: &str) -> Result<(), String> {
  let mut seen = HashSet::new();
  for name in names {
    if name.trim().is_empty() {
      return Err(format!("{owner}: test name must not be empty"));
    }
    if name != name.trim() {
      return Err(format!("{owner}: test name must not have leading or trailing whitespace: `{name}`"));
    }
    if !seen.insert(name) {
      return Err(format!("{owner}: duplicate test name `{name}`"));
    }
  }
  Ok(())
}

fn validate_test_entries(tests: &[TestEntry], owner: &str) -> Result<(), String> {
  validate_test_names(tests.iter().map(|test| test.name.as_str()), owner)
}

impl TryFrom<&Edn> for TestEntry {
  type Error = String;

  fn try_from(data: &Edn) -> Result<Self, Self::Error> {
    let mut name = None;
    let mut code = None;
    let mut tags = HashSet::new();
    let mut expect_trap = None;

    let mut visit_field = |key: &EdnTag, value: &Edn| -> Result<(), String> {
      match key.ref_str() {
        "name" => {
          name = Some(parse_edn_string_field(value, "TestEntry.name")?);
        }
        "code" => {
          code = Some(parse_edn_cirru_field(value, "TestEntry.code")?);
        }
        "tags" => tags = parse_code_entry_tags_from_edn(value)?,
        "expect-trap" => match value {
          Edn::Nil | Edn::Bool(false) => expect_trap = None,
          Edn::Bool(true) => expect_trap = Some(String::new()),
          Edn::Str(text) => expect_trap = Some(text.to_string()),
          other => {
            return Err(format!(
              "failed to parse TestEntry.expect-trap: expected string or bool, got: {other}"
            ));
          }
        },
        _ => {}
      }
      Ok(())
    };

    match data {
      Edn::Struct(value) => {
        for (key, value) in &value.pairs {
          visit_field(key, value)?;
        }
      }
      Edn::Map(value) => {
        for (key, value) in &value.0 {
          let Edn::Tag(key) = key else {
            return Err(format!("TestEntry field must use a tag key, got: {key}"));
          };
          visit_field(key, value)?;
        }
      }
      other => return Err(format!("failed to parse TestEntry: expected struct/map, got: {other}")),
    }

    let name: String = name.ok_or_else(|| "failed to parse TestEntry: missing name field".to_owned())?;
    validate_test_names([name.as_str()], "TestEntry").map_err(|error| format!("failed to parse {error}"))?;
    let code = code.ok_or_else(|| "failed to parse TestEntry: missing code field".to_owned())?;
    Ok(TestEntry {
      name,
      code,
      tags,
      expect_trap,
    })
  }
}

impl TryFrom<Edn> for TestEntry {
  type Error = String;

  fn try_from(data: Edn) -> Result<Self, Self::Error> {
    Self::try_from(&data)
  }
}

impl From<&TestEntry> for Edn {
  fn from(data: &TestEntry) -> Self {
    let mut pairs = vec![
      (EdnTag::new("name"), Edn::Str(data.name.clone().into())),
      (EdnTag::new("code"), data.code.clone().into()),
    ];
    if !data.tags.is_empty() {
      pairs.push((EdnTag::new("tags"), tags_to_edn(&data.tags)));
    }
    if let Some(expect_trap) = &data.expect_trap {
      let value = if expect_trap.is_empty() {
        Edn::Bool(true)
      } else {
        Edn::Str(expect_trap.clone().into())
      };
      pairs.push((EdnTag::new("expect-trap"), value));
    }
    Edn::struct_from_pairs("TestEntry", &pairs)
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeEntry {
  #[serde(default)]
  pub doc: String,
  #[serde(default)]
  pub examples: Vec<Cirru>,
  #[serde(default)]
  pub tests: Vec<TestEntry>,
  #[serde(default, with = "tags_serde")]
  pub tags: HashSet<EdnTag>,
  pub code: Cirru,
  #[serde(default = "schema_serde::default_schema", with = "schema_serde")]
  pub schema: Arc<CalcitTypeAnnotation>,
  #[serde(default)]
  pub ffi: Option<Edn>,
}

/// Return an opaque, deterministic revision for one definition.
///
/// The revision covers every persisted `CodeEntry` field and deliberately
/// sorts set-like metadata before hashing. It can therefore be used as a
/// read-only identity or as a future stale-edit precondition without depending
/// on map iteration order, file timestamps, or the definition's position in a
/// snapshot.
pub fn definition_revision(entry: &CodeEntry) -> Result<String, String> {
  fn update_part(hasher: &mut Md5, label: &str, content: &[u8]) {
    hasher.update(label.as_bytes());
    hasher.update([0]);
    hasher.update((content.len() as u64).to_le_bytes());
    hasher.update(content);
  }

  fn render_cirru_node_for_revision(node: &Cirru, label: &str) -> Result<Vec<u8>, String> {
    match node {
      // `cirru_parser::format` accepts top-level expressions, not a standalone
      // leaf. Examples and definition-attached tests intentionally allow both.
      Cirru::Leaf(value) => {
        let mut rendered = b"leaf\0".to_vec();
        rendered.extend_from_slice(value.as_bytes());
        Ok(rendered)
      }
      Cirru::List(_) => cirru_parser::format(std::slice::from_ref(node), true.into())
        .map(String::into_bytes)
        .map_err(|error| format!("Failed to format definition {label} for revision: {error}")),
    }
  }

  let mut hasher = Md5::new();
  update_part(&mut hasher, "doc", entry.doc.as_bytes());

  let mut tags = entry.tags.iter().map(|tag| tag.ref_str()).collect::<Vec<_>>();
  tags.sort_unstable();
  for tag in tags {
    update_part(&mut hasher, "tag", tag.as_bytes());
  }

  let schema = cirru_edn::format(&schema_annotation_to_edn(entry.schema.as_ref()), true)
    .map_err(|error| format!("Failed to format definition schema for revision: {error}"))?;
  update_part(&mut hasher, "schema", schema.as_bytes());
  if schema_annotation_is_missing(&entry.schema) {
    update_part(&mut hasher, "schema-presence", b"missing");
  }

  let code = render_cirru_node_for_revision(&entry.code, "code")?;
  update_part(&mut hasher, "code", &code);

  for example in &entry.examples {
    let rendered = render_cirru_node_for_revision(example, "example")?;
    update_part(&mut hasher, "example", &rendered);
  }

  for test in &entry.tests {
    update_part(&mut hasher, "test-name", test.name.as_bytes());
    let mut tags = test.tags.iter().map(|tag| tag.ref_str()).collect::<Vec<_>>();
    tags.sort_unstable();
    for tag in tags {
      update_part(&mut hasher, "test-tag", tag.as_bytes());
    }
    let rendered = render_cirru_node_for_revision(&test.code, "test")?;
    update_part(&mut hasher, "test-code", &rendered);
  }

  if let Some(ffi) = &entry.ffi {
    let rendered =
      cirru_edn::format(ffi, true).map_err(|error| format!("Failed to format definition FFI metadata for revision: {error}"))?;
    update_part(&mut hasher, "ffi", rendered.as_bytes());
  }

  Ok(format!("md5:{}", hex::encode(hasher.finalize())))
}

impl TryFrom<&Edn> for CodeEntry {
  type Error = String;
  fn try_from(data: &Edn) -> Result<Self, String> {
    let mut doc = String::new();
    let mut examples: Vec<Cirru> = vec![];
    let mut tests: Vec<TestEntry> = vec![];
    let mut tags: HashSet<EdnTag> = HashSet::new();
    let mut code: Option<Cirru> = None;
    let mut schema: Arc<CalcitTypeAnnotation> = DYNAMIC_TYPE.clone();
    let mut ffi: Option<Edn> = None;

    match data {
      Edn::Struct(struct_value) => {
        for (key, value) in &struct_value.pairs {
          match key.arc_str().as_ref() {
            "doc" => {
              doc = parse_edn_string_field(value, "CodeEntry.doc")?;
            }
            "examples" => {
              examples = parse_edn_cirru_list_field(value, "CodeEntry.examples")?;
            }
            "tests" => {
              let Edn::List(items) = value else {
                return Err(format!("failed to parse CodeEntry.tests: expected list, got: {value}"));
              };
              tests = items.0.iter().map(TestEntry::try_from).collect::<Result<Vec<_>, _>>()?;
            }
            "tags" => {
              tags = parse_code_entry_tags_from_edn(value)?;
            }
            "code" => {
              code = Some(parse_edn_cirru_field(value, "CodeEntry.code")?);
            }
            "schema" if !matches!(value, Edn::Nil) => {
              schema = parse_loaded_schema_annotation(value, "CodeEntry.schema")?;
            }
            "ffi" if !matches!(value, Edn::Nil) => {
              parse_ffi_target(value).map_err(|e| format!("failed to parse CodeEntry.ffi: {e}"))?;
              ffi = Some(value.to_owned());
            }
            _ => {}
          }
        }
      }
      Edn::Map(map) => {
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("doc"))) {
          doc = parse_edn_string_field(value, "CodeEntry.doc")?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("examples"))) {
          examples = parse_edn_cirru_list_field(value, "CodeEntry.examples")?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("tests"))) {
          let Edn::List(items) = value else {
            return Err(format!("failed to parse CodeEntry.tests: expected list, got: {value}"));
          };
          tests = items.0.iter().map(TestEntry::try_from).collect::<Result<Vec<_>, _>>()?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("tags"))) {
          tags = parse_code_entry_tags_from_edn(value)?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("code"))) {
          code = Some(parse_edn_cirru_field(value, "CodeEntry.code")?);
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("schema")))
          && !matches!(value, Edn::Nil)
        {
          schema = parse_loaded_schema_annotation(value, "CodeEntry.schema")?;
        }
        if let Some(value) = map.get(&Edn::Tag(EdnTag::new("ffi")))
          && !matches!(value, Edn::Nil)
        {
          parse_ffi_target(value).map_err(|e| format!("failed to parse CodeEntry.ffi: {e}"))?;
          ffi = Some(value.to_owned());
        }
      }
      other => {
        return Err(format!(
          "failed to parse CodeEntry: expected struct/map, got: {}",
          format_edn_display(other)
        ));
      }
    }

    let code = code.ok_or_else(|| "failed to parse CodeEntry: missing code field".to_owned())?;
    let (code, ffi) = normalize_entry_external(code, ffi, "CodeEntry")?;
    validate_test_entries(&tests, "CodeEntry.tests")?;
    let schema = normalize_schema_for_code(&code, &schema);

    Ok(CodeEntry {
      doc,
      examples,
      tests,
      tags,
      code,
      schema,
      ffi,
    })
  }
}

impl TryFrom<Edn> for CodeEntry {
  type Error = String;
  fn try_from(data: Edn) -> Result<Self, String> {
    Self::try_from(&data)
  }
}

/// structure of canonical runtime snapshot files such as `calcit.cirru`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
  pub package: String,
  pub about: Option<String>,
  pub version: String,
  #[serde(default)]
  pub targets: Vec<ModuleTarget>,
  pub entries: HashMap<String, SnapshotEntry>,
  pub files: HashMap<String, FileInSnapShot>,
  #[serde(default)]
  pub verification: VerificationConfig,
  #[serde(skip, default = "default_active_entry")]
  #[doc(hidden)]
  pub active_entry: String,
}

/// One-shot legacy conversions performed exclusively by `calcit edit format`.
/// Runtime loading stays strict so canonical snapshots cannot depend on these
/// compatibility branches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotFormatMigration {
  pub direct_quote_namespaces: usize,
  pub direct_quote_definitions: usize,
  pub legacy_configs: bool,
}

impl SnapshotFormatMigration {
  pub fn happened(self) -> bool {
    self.legacy_configs || self.direct_quote_namespaces > 0 || self.direct_quote_definitions > 0
  }
}

impl Snapshot {
  pub fn active_entry_name(&self) -> &str {
    &self.active_entry
  }

  pub fn active_entry(&self) -> Result<&SnapshotEntry, String> {
    self
      .entries
      .get(&self.active_entry)
      .ok_or_else(|| format!("Snapshot is missing active entry '{}'", self.active_entry))
  }

  pub fn select_entry(&mut self, entry: Option<&str>) -> Result<(), String> {
    let name = entry.unwrap_or(DEFAULT_ENTRY_NAME);
    if self.entries.contains_key(name) {
      name.clone_into(&mut self.active_entry);
      Ok(())
    } else {
      let mut available = self.entries.keys().cloned().collect::<Vec<_>>();
      available.sort();
      Err(format!("Unknown entry `{name}`. Available entries: {}", available.join(", ")))
    }
  }
}

#[cfg(test)]
mod tests;
