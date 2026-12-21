//! Project-wide semantic reference query (`calcit query refs`).
//!
//! Locates semantic references to top-level definitions, nominal types,
//! `defstruct` fields, `defenum` variants, and `deftrait` methods using
//! preprocessed AST type evidence and namespace-aware symbol resolution.

use super::schema::query_schema_cirru;
use super::type_query::{
  find_preprocessed_node_at_path, is_nominal_or_alias_type_entry, is_trait_definition_entry, is_type_alias_definition_entry,
  prepare_program_for_type_query, resolve_definition_type_query, semantic_code_path,
};
use super::usages::target_reference_symbols;
use super::{
  QueryRenderFormat, SemanticQueryEnvelope, emit_query_structured, is_core_namespace, load_snapshot_with_entry, namespace_source,
  parse_query_render_format, preview_node_oneline, semantic_revision,
};
use crate::cli_args::QueryRefsCommand;
use crate::cli_handlers::common::resolve_definition_lookup;
use crate::cli_handlers::edit::navigate_to_path;
use crate::cli_handlers::fix::{SOURCE_SCOPE_HEADS, source_reference_paths};
use crate::cli_handlers::stdout::cli_print as print;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, CalcitEnumDef, CalcitStructDef, CalcitSyntax, CalcitTrait, LocatedWarning, MethodKind};
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum RefKind {
  Call,
  TypeRef,
  FieldAccess,
  VariantConstruct,
  VariantMatch,
  TraitImpl,
  MethodCall,
}

impl RefKind {
  fn as_str(self) -> &'static str {
    match self {
      Self::Call => "call",
      Self::TypeRef => "type-ref",
      Self::FieldAccess => "field-access",
      Self::VariantConstruct => "variant-construct",
      Self::VariantMatch => "variant-match",
      Self::TraitImpl => "trait-impl",
      Self::MethodCall => "method-call",
    }
  }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RefItem {
  pub(super) id: String,
  pub(super) namespace: String,
  pub(super) definition: String,
  pub(super) source: &'static str,
  pub(super) path: String,
  pub(super) kind: RefKind,
  pub(super) expression: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RefDefinitionSummary {
  pub(super) id: String,
  pub(super) namespace: String,
  pub(super) definition: String,
  pub(super) count: usize,
  pub(super) kinds: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RefsTargetInfo {
  pub(super) canonical: String,
  pub(super) namespace: String,
  pub(super) definition: String,
  pub(super) target_kind: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) member: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RefsFilters {
  pub(super) ns: Option<String>,
  pub(super) deps: bool,
  pub(super) limit: usize,
  pub(super) summary_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) transitive: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) max_depth: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct TransitiveRefItem {
  pub(super) definition: String,
  pub(super) depth: usize,
  pub(super) via: String,
  pub(super) affected_tests_count: usize,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) affected_tests: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RefsQueryData {
  pub(super) target: RefsTargetInfo,
  pub(super) filters: RefsFilters,
  pub(super) total: usize,
  pub(super) returned: usize,
  pub(super) truncated: bool,
  pub(super) by_kind: BTreeMap<String, usize>,
  pub(super) definitions: Vec<RefDefinitionSummary>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) items: Option<Vec<RefItem>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) transitive: Option<Vec<TransitiveRefItem>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) transitive_total: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) transitive_truncated: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) affected_entries: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) affected_tests_total: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) enum ResolvedRefTarget {
  Definition {
    ns: String,
    def: String,
    target_kind: &'static str,
  },
  StructField {
    ns: String,
    def: String,
    field: String,
  },
  EnumVariant {
    ns: String,
    def: String,
    variant: String,
  },
  TraitMethod {
    ns: String,
    def: String,
    method: String,
  },
}

impl ResolvedRefTarget {
  pub(crate) fn ns(&self) -> &str {
    match self {
      Self::Definition { ns, .. } | Self::StructField { ns, .. } | Self::EnumVariant { ns, .. } | Self::TraitMethod { ns, .. } => ns,
    }
  }

  pub(crate) fn def(&self) -> &str {
    match self {
      Self::Definition { def, .. } | Self::StructField { def, .. } | Self::EnumVariant { def, .. } | Self::TraitMethod { def, .. } => {
        def
      }
    }
  }

  pub(crate) fn canonical_def(&self) -> String {
    format!("{}/{}", self.ns(), self.def())
  }

  pub(super) fn info(&self) -> RefsTargetInfo {
    match self {
      Self::Definition { ns, def, target_kind } => RefsTargetInfo {
        canonical: format!("{ns}/{def}"),
        namespace: ns.clone(),
        definition: def.clone(),
        target_kind,
        member: None,
      },
      Self::StructField { ns, def, field } => RefsTargetInfo {
        canonical: format!("{ns}/{def}:{field}"),
        namespace: ns.clone(),
        definition: def.clone(),
        target_kind: "struct-field",
        member: Some(format!(":{field}")),
      },
      Self::EnumVariant { ns, def, variant } => RefsTargetInfo {
        canonical: format!("{ns}/{def}:{variant}"),
        namespace: ns.clone(),
        definition: def.clone(),
        target_kind: "enum-variant",
        member: Some(format!(":{variant}")),
      },
      Self::TraitMethod { ns, def, method } => RefsTargetInfo {
        canonical: format!("{ns}/{def}:.{method}"),
        namespace: ns.clone(),
        definition: def.clone(),
        target_kind: "trait-method",
        member: Some(format!(".{method}")),
      },
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberFlagKind {
  Field,
  Variant,
  Method,
}

fn parse_explicit_member_flags(
  field: Option<&str>,
  variant: Option<&str>,
  method: Option<&str>,
) -> Result<Option<(MemberFlagKind, String)>, String> {
  let mut selected: Option<(MemberFlagKind, String)> = None;
  for (kind, raw) in [
    (MemberFlagKind::Field, field),
    (MemberFlagKind::Variant, variant),
    (MemberFlagKind::Method, method),
  ] {
    if let Some(value) = raw {
      if selected.is_some() {
        return Err("Pass at most one of `--field`, `--variant`, or `--method`.".to_owned());
      }
      let trimmed = value.trim();
      let normalized = match kind {
        MemberFlagKind::Field | MemberFlagKind::Variant => trimmed.trim_start_matches(':'),
        MemberFlagKind::Method => trimmed.trim_start_matches('.'),
      };
      if normalized.is_empty() {
        return Err(format!("Member name `{value}` cannot be empty."));
      }
      selected = Some((kind, normalized.to_owned()));
    }
  }
  Ok(selected)
}

fn resolve_base_definition(snapshot: &snapshot::Snapshot, raw_base: &str, prefer_nominal: bool) -> Result<(String, String), String> {
  let trimmed = raw_base.trim();
  if trimmed.is_empty() {
    return Err("Reference query target cannot be empty.".to_owned());
  }

  if let Some((ns, requested_def)) = trimmed.split_once('/') {
    if ns.is_empty() || requested_def.is_empty() {
      return Err(format!(
        "Invalid target format: '{trimmed}'. Expected 'namespace/definition' or a uniquely resolved name."
      ));
    }
    let file = snapshot.files.get(ns).ok_or_else(|| format!("Namespace '{ns}' not found"))?;
    let lookup = resolve_definition_lookup(ns, requested_def, file.defs.keys().map(String::as_str), false)?;
    return Ok((ns.to_owned(), lookup.resolved));
  }

  // Bare identifier: search project namespaces first, preferring nominal types when requested.
  let mut project_nominal = Vec::new();
  let mut project_any = Vec::new();
  for (ns_name, file) in &snapshot.files {
    if is_core_namespace(ns_name) || ns_name == "calcit.$meta" {
      continue;
    }
    if let Some(entry) = file.defs.get(trimmed) {
      if is_nominal_or_alias_type_entry(entry) {
        project_nominal.push((ns_name.clone(), trimmed.to_owned()));
      }
      project_any.push((ns_name.clone(), trimmed.to_owned()));
    }
  }
  project_nominal.sort();
  project_any.sort();

  let candidates = if prefer_nominal && !project_nominal.is_empty() {
    &project_nominal
  } else if !project_any.is_empty() {
    &project_any
  } else {
    &project_nominal
  };

  match candidates.as_slice() {
    [(ns, def)] => return Ok((ns.clone(), def.clone())),
    [] => {}
    many => {
      let rendered = many.iter().map(|(ns, def)| format!("`{ns}/{def}`")).collect::<Vec<_>>().join(", ");
      return Err(format!(
        "Ambiguous target `{trimmed}`. Multiple matching definitions found: {rendered}. Specify a qualified `namespace/definition`."
      ));
    }
  }

  // Fallback to calcit.core for bare core names such as `Option` or `Show`.
  if snapshot
    .files
    .get(calcit_core::calcit::CORE_NS)
    .is_some_and(|file| file.defs.contains_key(trimmed))
  {
    return Ok((calcit_core::calcit::CORE_NS.to_owned(), trimmed.to_owned()));
  }

  Err(format!(
    "Definition `{trimmed}` not found. Specify a qualified `namespace/definition`."
  ))
}

fn exact_definition_exists(snapshot: &snapshot::Snapshot, target: &str) -> bool {
  if let Some((ns, def)) = target.split_once('/') {
    return snapshot.files.get(ns).is_some_and(|file| file.defs.contains_key(def));
  }
  snapshot
    .files
    .iter()
    .any(|(ns, file)| ns != "calcit.$meta" && file.defs.contains_key(target))
}

fn split_inline_member<'a>(snapshot: &snapshot::Snapshot, raw_target: &'a str) -> Option<(&'a str, &'a str)> {
  // Preserve real definition names that contain `:` (e.g. `calcit.core/option:some?`).
  if exact_definition_exists(snapshot, raw_target) {
    return None;
  }
  let (base, member) = raw_target.rsplit_once(':')?;
  if base.is_empty() || member.is_empty() {
    return None;
  }
  // Ensure the `:` is not inside the namespace segment before `/`.
  if let Some(slash_idx) = raw_target.find('/')
    && base.len() <= slash_idx
  {
    return None;
  }
  Some((base, member))
}

fn classify_definition_target_kind(entry: &snapshot::CodeEntry, annotation: Option<&CalcitTypeAnnotation>) -> &'static str {
  if is_trait_definition_entry(entry) {
    return "trait";
  }
  if is_type_alias_definition_entry(entry) {
    return "type-alias";
  }
  if let Some(ann) = annotation {
    if ann.resolve_to_struct().is_some() {
      return "struct";
    }
    if ann.resolve_to_enum().is_some() {
      return "enum";
    }
    if matches!(ann, CalcitTypeAnnotation::Union(_)) || ann.resolve_to_union().is_some() {
      return "union";
    }
    if matches!(ann, CalcitTypeAnnotation::DynTrait(_) | CalcitTypeAnnotation::TraitSet(_)) {
      return "trait";
    }
  }
  if let Cirru::List(items) = &entry.code
    && let Some(Cirru::Leaf(head)) = items.first()
  {
    match head.as_ref() {
      "defstruct" => return "struct",
      "defenum" => return "enum",
      "defunion" | "defexternal-union" => return "union",
      "deftrait" | "defexternal" => return "trait",
      "deftype" => return "type-alias",
      _ => {}
    }
  }
  "definition"
}

fn resolve_refs_target(snapshot: &snapshot::Snapshot, opts: &QueryRefsCommand) -> Result<ResolvedRefTarget, String> {
  resolve_refs_target_parts(
    snapshot,
    &opts.target,
    opts.field.as_deref(),
    opts.variant.as_deref(),
    opts.method.as_deref(),
  )
}

pub(crate) fn resolve_refs_target_parts(
  snapshot: &snapshot::Snapshot,
  raw_target_arg: &str,
  field: Option<&str>,
  variant: Option<&str>,
  method: Option<&str>,
) -> Result<ResolvedRefTarget, String> {
  let raw_target = raw_target_arg.trim();
  let explicit_flag = parse_explicit_member_flags(field, variant, method)?;
  let inline_member = split_inline_member(snapshot, raw_target);

  if explicit_flag.is_some() && inline_member.is_some() {
    return Err(format!(
      "Target `{raw_target}` already specifies a member; omit `--field`/`--variant`/`--method` or pass only the base type."
    ));
  }

  let prefer_nominal = explicit_flag.is_some() || inline_member.is_some();
  let (base_raw, member_spec) = match (explicit_flag, inline_member) {
    (Some((kind, name)), None) => (raw_target, Some((Some(kind), name))),
    (None, Some((base, member))) => {
      if let Some(method_name) = member.strip_prefix('.') {
        if method_name.is_empty() {
          return Err(format!("Empty method name in target `{raw_target}`."));
        }
        (base, Some((Some(MemberFlagKind::Method), method_name.to_owned())))
      } else {
        (base, Some((None, member.to_owned())))
      }
    }
    (None, None) => (raw_target, None),
    (Some(_), Some(_)) => unreachable!(),
  };

  let (ns, def) = resolve_base_definition(snapshot, base_raw, prefer_nominal)?;
  let entry = snapshot
    .files
    .get(&ns)
    .and_then(|file| file.defs.get(&def))
    .ok_or_else(|| format!("Definition `{ns}/{def}` not found"))?;
  let resolved_type = resolve_definition_type_query(snapshot, &ns, &def).ok().map(|(ann, _)| ann);

  let Some((expected_kind, member_name)) = member_spec else {
    let target_kind = classify_definition_target_kind(entry, resolved_type.as_deref());
    return Ok(ResolvedRefTarget::Definition { ns, def, target_kind });
  };

  // Resolve nominal struct / enum / trait metadata to validate the requested member.
  let struct_def = resolved_type.as_deref().and_then(CalcitTypeAnnotation::resolve_to_struct);
  let enum_def = resolved_type.as_deref().and_then(CalcitTypeAnnotation::resolve_to_enum);
  let trait_def = runner::preprocess::lookup_source_backed_trait_def(&ns, &def).or_else(|| {
    resolved_type.as_deref().and_then(|ann| match ann {
      CalcitTypeAnnotation::DynTrait(t) => Some(t.as_ref().clone()),
      CalcitTypeAnnotation::TraitSet(ts) => ts.first().map(|t| t.as_ref().clone()),
      _ => None,
    })
  });

  match expected_kind {
    Some(MemberFlagKind::Field) => {
      let Some(struct_def) = struct_def else {
        return Err(format!(
          "Definition `{ns}/{def}` is not a `defstruct`, cannot query `--field :{member_name}`."
        ));
      };
      if !struct_def.fields.iter().any(|f| f.ref_str() == member_name) {
        let available = struct_def
          .fields
          .iter()
          .map(|f| format!(":{}", f.ref_str()))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Struct `{ns}/{def}` has no field `:{member_name}` (available fields: {available})."
        ));
      }
      Ok(ResolvedRefTarget::StructField {
        ns,
        def,
        field: member_name,
      })
    }
    Some(MemberFlagKind::Variant) => {
      let Some(enum_def) = enum_def else {
        return Err(format!(
          "Definition `{ns}/{def}` is not a `defenum`, cannot query `--variant :{member_name}`."
        ));
      };
      if !enum_def.variants().iter().any(|v| v.tag.ref_str() == member_name) {
        let available = enum_def
          .variants()
          .iter()
          .map(|v| format!(":{}", v.tag.ref_str()))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Enum `{ns}/{def}` has no variant `:{member_name}` (available variants: {available})."
        ));
      }
      Ok(ResolvedRefTarget::EnumVariant {
        ns,
        def,
        variant: member_name,
      })
    }
    Some(MemberFlagKind::Method) => {
      let Some(trait_def) = trait_def else {
        return Err(format!(
          "Definition `{ns}/{def}` is not a `deftrait`, cannot query method `.{member_name}`."
        ));
      };
      if !trait_has_method(&trait_def, &member_name) {
        let available = trait_def
          .methods
          .iter()
          .map(|m| format!(".{}", m.ref_str().trim_start_matches('.')))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Trait `{ns}/{def}` has no method `.{member_name}` (available methods: {available})."
        ));
      }
      Ok(ResolvedRefTarget::TraitMethod {
        ns,
        def,
        method: member_name,
      })
    }
    None => {
      if let Some(struct_def) = struct_def {
        if struct_def.fields.iter().any(|f| f.ref_str() == member_name) {
          return Ok(ResolvedRefTarget::StructField {
            ns,
            def,
            field: member_name,
          });
        }
        let available = struct_def
          .fields
          .iter()
          .map(|f| format!(":{}", f.ref_str()))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Struct `{ns}/{def}` has no field `:{member_name}` (available fields: {available})."
        ));
      }
      if let Some(enum_def) = enum_def {
        if enum_def.variants().iter().any(|v| v.tag.ref_str() == member_name) {
          return Ok(ResolvedRefTarget::EnumVariant {
            ns,
            def,
            variant: member_name,
          });
        }
        let available = enum_def
          .variants()
          .iter()
          .map(|v| format!(":{}", v.tag.ref_str()))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Enum `{ns}/{def}` has no variant `:{member_name}` (available variants: {available})."
        ));
      }
      if let Some(trait_def) = trait_def {
        if trait_has_method(&trait_def, &member_name) {
          return Ok(ResolvedRefTarget::TraitMethod {
            ns,
            def,
            method: member_name,
          });
        }
        let available = trait_def
          .methods
          .iter()
          .map(|m| format!(".{}", m.ref_str().trim_start_matches('.')))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "Trait `{ns}/{def}` has no method `.{member_name}` (available methods: {available})."
        ));
      }
      Err(format!(
        "Definition `{ns}/{def}` is not a struct, enum, or trait; cannot resolve member `:{member_name}`."
      ))
    }
  }
}

fn trait_has_method(trait_def: &CalcitTrait, method_name: &str) -> bool {
  let needle = method_name.trim_start_matches('.');
  trait_def.methods.iter().any(|m| m.ref_str().trim_start_matches('.') == needle)
}

pub(crate) fn struct_matches_target(struct_def: &CalcitStructDef, target_ns: &str, target_def: &str) -> bool {
  let canonical = format!("{target_ns}/{target_def}");
  match struct_def.definition_ref.as_deref() {
    Some(def_ref) => def_ref == canonical,
    None => target_ns == calcit_core::calcit::CORE_NS && struct_def.name.ref_str() == target_def,
  }
}

pub(crate) fn enum_matches_target(enum_def: &CalcitEnumDef, target_ns: &str, target_def: &str) -> bool {
  let canonical = format!("{target_ns}/{target_def}");
  match enum_def.definition_ref().map(|s| s.as_ref()) {
    Some(def_ref) => def_ref == canonical,
    None => target_ns == calcit_core::calcit::CORE_NS && enum_def.name().ref_str() == target_def,
  }
}

fn trait_matches_target(trait_def: &CalcitTrait, canonical_trait: &str) -> bool {
  if trait_def.definition_ref.as_deref() == Some(canonical_trait) || trait_def.origin_label() == canonical_trait {
    return true;
  }
  trait_def.requires.iter().any(|req| trait_matches_target(req, canonical_trait))
}

pub(crate) fn build_core_heads(ns_name: &str, file_data: &snapshot::FileInSnapShot) -> Result<BTreeMap<String, String>, String> {
  let mut core_heads = BTreeMap::new();
  for head in SOURCE_SCOPE_HEADS {
    let mut spellings = target_reference_symbols(
      ns_name,
      &file_data.ns.code,
      file_data.defs.contains_key(*head),
      calcit_core::calcit::CORE_NS,
      head,
    )?;
    if CalcitSyntax::is_valid(head) {
      spellings.push((*head).to_owned());
    }
    for spelling in spellings {
      core_heads.insert(spelling, (*head).to_owned());
    }
  }
  Ok(core_heads)
}

fn schema_path(path: &[usize]) -> String {
  if path.is_empty() {
    "schema".to_owned()
  } else {
    format!("schema@{}", path.iter().map(usize::to_string).collect::<Vec<_>>().join("."))
  }
}

fn expression_preview(code: &Cirru, path: &[usize]) -> String {
  let node = navigate_to_path(code, path).unwrap_or_else(|_| code.clone());
  let display_node = if matches!(node, Cirru::Leaf(_)) && !path.is_empty() {
    navigate_to_path(code, &path[..path.len() - 1]).unwrap_or(node)
  } else {
    node
  };
  let (preview, truncated) = preview_node_oneline(&display_node, 110);
  if truncated { format!("{preview}…") } else { preview }
}

fn strip_schema_quotes(code: &Cirru) -> Cirru {
  match code {
    Cirru::Leaf(s) => match s.strip_prefix('\'') {
      Some(name) if !name.is_empty() => Cirru::Leaf(Arc::from(name)),
      _ => code.clone(),
    },
    Cirru::List(items) => Cirru::List(items.iter().map(strip_schema_quotes).collect()),
  }
}

fn find_exact_leaf_paths(node: &Cirru, symbols: &HashSet<String>, current_path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
  match node {
    Cirru::Leaf(s) => {
      if symbols.contains(s.as_ref()) {
        out.push(current_path.clone());
      }
    }
    Cirru::List(items) => {
      for (idx, item) in items.iter().enumerate() {
        current_path.push(idx);
        find_exact_leaf_paths(item, symbols, current_path, out);
        current_path.pop();
      }
    }
  }
}

/// Infer the static type of a source expression at `expr_path` using the preprocessed AST.
pub(crate) fn infer_receiver_type(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  ns: &str,
  def: &str,
  expr_path: &[usize],
) -> Option<Arc<CalcitTypeAnnotation>> {
  let node = navigate_to_path(&entry.code, expr_path).ok()?;
  let is_list = matches!(node, Cirru::List(_));

  if let Some(root) = processed_root
    && let Some(processed) = find_preprocessed_node_at_path(root, &entry.code, ns, def, expr_path, is_list)
    && let Some(inferred) = runner::preprocess::infer_static_type_from_expr(processed)
    && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return Some(inferred);
  }

  // Fallback for lowered expressions where the parent call retains the receiver at index 1.
  if let Some((&child_idx, parent_path)) = expr_path.split_last()
    && let Some(root) = processed_root
    && let Some(Calcit::List(parent_items)) = find_preprocessed_node_at_path(root, &entry.code, ns, def, parent_path, true)
  {
    let candidate = match parent_items.first() {
      Some(Calcit::Proc(
        calcit_core::CalcitProc::NativeStructNth
        | calcit_core::CalcitProc::NativeStructGet
        | calcit_core::CalcitProc::NativeStructAssoc
        | calcit_core::CalcitProc::NativeStructAssocAt
        | calcit_core::CalcitProc::NativeStructWith
        | calcit_core::CalcitProc::NativeStructWithAt
        | calcit_core::CalcitProc::NativeStructContains,
      ))
      | Some(Calcit::Syntax(CalcitSyntax::Match, _))
      | Some(Calcit::Method(_, _)) => parent_items.get(1),
      _ => parent_items.get(child_idx),
    };
    if let Some(processed_child) = candidate
      && let Some(inferred) = runner::preprocess::infer_static_type_from_expr(processed_child)
      && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      return Some(inferred);
    }
  }

  // Fallback for top-level imported/same-file defs whose Import node carries no source coordinate.
  if let Cirru::Leaf(sym) = &node
    && !sym.starts_with([':', '|', '\'', '"', '.'])
    && let Ok(calcit_sym) = code_to_calcit(&node, ns, def, vec![])
    && let Some(inferred) = runner::preprocess::infer_static_type_from_expr(&calcit_sym)
    && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return Some(inferred);
  }

  None
}

fn receiver_has_trait_method(
  receiver_type: &CalcitTypeAnnotation,
  canonical_trait: &str,
  method_name: &str,
  entry_schema: &CalcitTypeAnnotation,
) -> bool {
  let needle = method_name.trim_start_matches('.');

  // 1. Direct trait object or trait set receiver.
  match receiver_type {
    CalcitTypeAnnotation::DynTrait(trait_def) => {
      if trait_matches_target(trait_def, canonical_trait) && trait_has_method_transitively(trait_def, needle) {
        return true;
      }
    }
    CalcitTypeAnnotation::TraitSet(traits) => {
      if traits
        .iter()
        .any(|t| trait_matches_target(t, canonical_trait) && trait_has_method_transitively(t, needle))
      {
        return true;
      }
    }
    CalcitTypeAnnotation::TypeVar(var_name) => {
      if let CalcitTypeAnnotation::Fn(fn_sig) = entry_schema {
        for bound in fn_sig.where_bounds.iter() {
          if bound.name.as_ref() == var_name.as_ref()
            && bound
              .traits
              .iter()
              .any(|t| trait_matches_target(t, canonical_trait) && trait_has_method_transitively(t, needle))
          {
            return true;
          }
        }
      }
    }
    _ => {}
  }

  // 2. Concrete nominal / builtin type with statically resolved method descriptors.
  if let Some(descriptors) = runner::preprocess::static_method_descriptors(receiver_type) {
    for desc in descriptors {
      if desc.name.trim_start_matches('.') == needle && desc.origin == canonical_trait {
        return true;
      }
    }
  }

  false
}

fn trait_has_method_transitively(trait_def: &CalcitTrait, method_name: &str) -> bool {
  if trait_has_method(trait_def, method_name) {
    return true;
  }
  trait_def.requires.iter().any(|req| trait_has_method_transitively(req, method_name))
}

pub(crate) fn is_declaration_name_path(code: &Cirru, path: &[usize], is_self_def: bool) -> bool {
  if !is_self_def || path != [1] {
    return false;
  }
  let Cirru::List(items) = code else {
    return false;
  };
  matches!(
    items.first(),
    Some(Cirru::Leaf(head))
      if matches!(
        head.as_ref(),
        "defn" | "defmacro" | "def" | "defstruct" | "defenum" | "defunion" | "defexternal-union" | "deftrait" | "defexternal" | "defimpl" | "deftype" | "defref" | "defcomp"
      )
  )
}

fn is_type_position_head(head: &str) -> bool {
  matches!(
    head,
    "defstruct"
      | "defenum"
      | "defunion"
      | "defexternal-union"
      | "deftrait"
      | "defexternal"
      | "deftype"
      | "fn-type"
      | "Fn"
      | "Dyn"
      | "List"
      | "Map"
      | "Set"
      | "Tuple"
      | "Ref"
      | "BufList"
      | "Optional"
      | "JsNullish"
      | "Variadic"
      | ":where"
      | ":requires"
  )
}

fn is_type_arg_call_head(head: &str) -> Option<usize> {
  match head {
    "assert-type" | "js-cast" | "try-js-cast" | "decode-json-as" | "decode-edn-as" | "decode-map-as" | "as-dyn" | "unsafe-coerce" => {
      Some(2)
    }
    "fn-type" => Some(1),
    _ => None,
  }
}

/// Classify a resolved symbol reference inside `code` into `:trait-impl`, `:type-ref`, or `:call`.
fn classify_definition_ref_kind(code: &Cirru, path: &[usize], target_kind: &'static str) -> RefKind {
  // Check top-level / enclosing forms from outermost to innermost.
  for depth in 0..path.len() {
    let ancestor_path = &path[..depth];
    let child_index = path[depth];
    let Ok(Cirru::List(items)) = navigate_to_path(code, ancestor_path) else {
      continue;
    };
    let Some(Cirru::Leaf(head)) = items.first() else {
      continue;
    };
    match head.as_ref() {
      "defimpl" => {
        if depth + 1 == path.len() && (child_index == 1 || child_index == 2) {
          return RefKind::TraitImpl;
        }
        // Inside a defimpl method body (child_index >= 3), fall through to classify normally.
      }
      "impl-traits" => {
        if child_index >= 1 {
          return RefKind::TraitImpl;
        }
      }
      ":impls" => {
        if child_index >= 1 {
          return RefKind::TraitImpl;
        }
      }
      other if is_type_arg_call_head(other).is_some_and(|type_idx| child_index == type_idx) => {
        return RefKind::TypeRef;
      }
      other if is_type_position_head(other) => {
        // Inside `defstruct`, `defenum`, `defunion`, `deftrait`, `deftype`, etc.
        if !(other == "defstruct" && child_index == 1)
          && !(other == "defenum" && child_index == 1)
          && !(matches!(other, "defunion" | "defexternal-union") && child_index == 1)
          && !(other == "deftrait" && child_index == 1)
          && !(other == "deftype" && child_index == 1)
        {
          return RefKind::TypeRef;
        }
      }
      _ => {}
    }
  }

  // If the symbol is a trait or union or type-alias referenced directly in a non-call position, treat as type-ref.
  if matches!(target_kind, "trait" | "union" | "type-alias") {
    return RefKind::TypeRef;
  }

  RefKind::Call
}

#[allow(clippy::too_many_arguments)]
fn collect_definition_refs_in_entry(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  target_ns: &str,
  target_def: &str,
  target_kind: &'static str,
  symbols: &[String],
  core_heads: &BTreeMap<String, String>,
  out: &mut Vec<RefItem>,
) {
  let is_self_def = ns_name == target_ns && def_name == target_def;
  let id = format!("{ns_name}/{def_name}");

  // 1. Source code references (namespace-aware, respects local shadowing).
  let mut code_paths = Vec::new();
  for symbol in symbols {
    code_paths.extend(source_reference_paths(&entry.code, symbol, core_heads));
  }
  code_paths.sort();
  code_paths.dedup();

  for path in code_paths {
    if is_declaration_name_path(&entry.code, &path, is_self_def) {
      continue;
    }
    let kind = classify_definition_ref_kind(&entry.code, &path, target_kind);
    out.push(RefItem {
      id: id.clone(),
      namespace: ns_name.to_owned(),
      definition: def_name.to_owned(),
      source: "code",
      path: semantic_code_path(&path),
      kind,
      expression: expression_preview(&entry.code, &path),
    });
  }

  // 2. Schema references.
  if let Ok(Some(schema_cirru)) = query_schema_cirru(entry.schema.as_ref(), false) {
    let stripped = strip_schema_quotes(&schema_cirru);
    let sym_set: HashSet<String> = symbols.iter().cloned().collect();
    let mut schema_paths = Vec::new();
    let mut current = Vec::new();
    find_exact_leaf_paths(&stripped, &sym_set, &mut current, &mut schema_paths);
    schema_paths.sort();
    schema_paths.dedup();
    for path in schema_paths {
      out.push(RefItem {
        id: id.clone(),
        namespace: ns_name.to_owned(),
        definition: def_name.to_owned(),
        source: "schema",
        path: schema_path(&path),
        kind: RefKind::TypeRef,
        expression: expression_preview(&schema_cirru, &path),
      });
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn collect_struct_field_refs_in_node(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  node: &Cirru,
  path: &mut Vec<usize>,
  target_ns: &str,
  target_def: &str,
  target_field: &str,
  struct_symbols: &HashSet<String>,
  out: &mut Vec<RefItem>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let field_tag = format!(":{target_field}");
  let postfix_field = format!(".{field_tag}");
  let id = format!("{ns_name}/{def_name}");

  if let Some(first) = items.first() {
    match first {
      // `(:field receiver)`
      Cirru::Leaf(head) if head.as_ref() == field_tag && items.len() == 2 => {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
          && recv_type
            .resolve_to_struct()
            .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
        {
          out.push(RefItem {
            id: id.clone(),
            namespace: ns_name.to_owned(),
            definition: def_name.to_owned(),
            source: "code",
            path: semantic_code_path(path),
            kind: RefKind::FieldAccess,
            expression: expression_preview(&entry.code, path),
          });
        }
      }
      // `(&struct:get receiver :field)` / `(get receiver :field)` / `(contains-field? receiver :field)`
      // `(assoc receiver :field val)` / `(update receiver :field f)` / `(&struct:assoc receiver :field val)`
      Cirru::Leaf(head)
        if matches!(
          head.as_ref(),
          "&struct:get" | "get" | "assoc" | "&struct:assoc" | "update" | "contains-field?" | "&struct:contains?"
        ) && items.len() >= 3
          && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == field_tag) =>
      {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
          && recv_type
            .resolve_to_struct()
            .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
        {
          out.push(RefItem {
            id: id.clone(),
            namespace: ns_name.to_owned(),
            definition: def_name.to_owned(),
            source: "code",
            path: semantic_code_path(path),
            kind: RefKind::FieldAccess,
            expression: expression_preview(&entry.code, path),
          });
        }
      }
      // `(with receiver :field val ...)` / `(&struct:with receiver :field val ...)`
      Cirru::Leaf(head) if matches!(head.as_ref(), "with" | "&struct:with") && items.len() >= 4 => {
        let mut recv_path = path.clone();
        recv_path.push(1);
        if let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
          && recv_type
            .resolve_to_struct()
            .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
        {
          for idx in (2..items.len()).step_by(2) {
            if matches!(items.get(idx), Some(Cirru::Leaf(tag)) if tag.as_ref() == field_tag) {
              let mut field_path = path.clone();
              field_path.push(idx);
              out.push(RefItem {
                id: id.clone(),
                namespace: ns_name.to_owned(),
                definition: def_name.to_owned(),
                source: "code",
                path: semantic_code_path(&field_path),
                kind: RefKind::FieldAccess,
                expression: expression_preview(&entry.code, path),
              });
            }
          }
        }
      }
      // Direct struct constructor `(User :email v ...)`
      Cirru::Leaf(head) if struct_symbols.contains(head.as_ref()) && items.len() >= 3 => {
        // Ensure this is not a postfix method call `(User .method ...)`
        if !matches!(items.get(1), Some(Cirru::Leaf(s)) if s.starts_with('.')) {
          for idx in (1..items.len()).step_by(2) {
            if matches!(items.get(idx), Some(Cirru::Leaf(tag)) if tag.as_ref() == field_tag) {
              let mut field_path = path.clone();
              field_path.push(idx);
              out.push(RefItem {
                id: id.clone(),
                namespace: ns_name.to_owned(),
                definition: def_name.to_owned(),
                source: "code",
                path: semantic_code_path(&field_path),
                kind: RefKind::FieldAccess,
                expression: expression_preview(&entry.code, path),
              });
            }
          }
        }
      }
      // Legacy `(%{} User (:email v) ...)`
      Cirru::Leaf(head)
        if head.as_ref() == "%{}"
          && items.len() >= 3
          && matches!(items.get(1), Some(Cirru::Leaf(s)) if struct_symbols.contains(s.as_ref())) =>
      {
        for (idx, pair) in items.iter().enumerate().skip(2) {
          if let Cirru::List(pair_items) = pair
            && matches!(pair_items.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == field_tag)
          {
            let mut pair_path = path.clone();
            pair_path.push(idx);
            out.push(RefItem {
              id: id.clone(),
              namespace: ns_name.to_owned(),
              definition: def_name.to_owned(),
              source: "code",
              path: semantic_code_path(&pair_path),
              kind: RefKind::FieldAccess,
              expression: expression_preview(&entry.code, &pair_path),
            });
          }
        }
      }
      _ => {}
    }

    // Postfix field access `(receiver .:field)` or `(receiver .assoc :field val)`
    if let Some(Cirru::Leaf(method)) = items.get(1) {
      if method.as_ref() == postfix_field && items.len() == 2 {
        let mut recv_path = path.clone();
        recv_path.push(0);
        if let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
          && recv_type
            .resolve_to_struct()
            .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
        {
          out.push(RefItem {
            id,
            namespace: ns_name.to_owned(),
            definition: def_name.to_owned(),
            source: "code",
            path: semantic_code_path(path),
            kind: RefKind::FieldAccess,
            expression: expression_preview(&entry.code, path),
          });
        }
      } else if matches!(method.as_ref(), ".assoc" | ".with" | ".update")
        && items.len() >= 3
        && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == field_tag)
      {
        let mut recv_path = path.clone();
        recv_path.push(0);
        if let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
          && recv_type
            .resolve_to_struct()
            .is_some_and(|sd| struct_matches_target(&sd, target_ns, target_def))
        {
          out.push(RefItem {
            id,
            namespace: ns_name.to_owned(),
            definition: def_name.to_owned(),
            source: "code",
            path: semantic_code_path(path),
            kind: RefKind::FieldAccess,
            expression: expression_preview(&entry.code, path),
          });
        }
      }
    }
  }

  for (idx, child) in items.iter().enumerate() {
    path.push(idx);
    collect_struct_field_refs_in_node(
      ns_name,
      def_name,
      entry,
      processed_root,
      child,
      path,
      target_ns,
      target_def,
      target_field,
      struct_symbols,
      out,
    );
    path.pop();
  }
}

pub(crate) fn match_node_enum_def(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  ns_name: &str,
  def_name: &str,
  match_path: &[usize],
) -> Option<CalcitEnumDef> {
  if let Some(root) = processed_root
    && let Some(Calcit::List(items)) = find_preprocessed_node_at_path(root, &entry.code, ns_name, def_name, match_path, true)
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _)))
  {
    // Indexed match embeds the resolved CalcitEnumDef at index 2.
    if let Some(Calcit::EnumDef(enum_def)) = items.get(2) {
      return Some(enum_def.as_ref().clone());
    }
    if let Some(scrutinee) = items.get(1)
      && let Some(scrutinee_type) = runner::preprocess::infer_static_type_from_expr(scrutinee)
      && let Some(enum_def) = scrutinee_type.resolve_to_enum()
    {
      return Some(enum_def);
    }
  }

  let mut scrutinee_path = match_path.to_vec();
  scrutinee_path.push(1);
  infer_receiver_type(entry, processed_root, ns_name, def_name, &scrutinee_path).and_then(|ann| ann.resolve_to_enum())
}

#[allow(clippy::too_many_arguments)]
fn collect_enum_variant_refs_in_node(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  node: &Cirru,
  path: &mut Vec<usize>,
  target_ns: &str,
  target_def: &str,
  target_variant: &str,
  enum_symbols: &HashSet<String>,
  out: &mut Vec<RefItem>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let variant_tag = format!(":{target_variant}");
  let id = format!("{ns_name}/{def_name}");

  if let Some(Cirru::Leaf(head)) = items.first() {
    // 1. Direct enum constructor `(Action :submit ...)` or legacy `(%:: Action :submit ...)`
    let is_direct_construct = enum_symbols.contains(head.as_ref())
      && items.len() >= 2
      && matches!(items.get(1), Some(Cirru::Leaf(tag)) if tag.as_ref() == variant_tag);
    let is_legacy_construct = head.as_ref() == "%::"
      && items.len() >= 3
      && matches!(items.get(1), Some(Cirru::Leaf(s)) if enum_symbols.contains(s.as_ref()))
      && matches!(items.get(2), Some(Cirru::Leaf(tag)) if tag.as_ref() == variant_tag);
    if is_direct_construct || is_legacy_construct {
      out.push(RefItem {
        id,
        namespace: ns_name.to_owned(),
        definition: def_name.to_owned(),
        source: "code",
        path: semantic_code_path(path),
        kind: RefKind::VariantConstruct,
        expression: expression_preview(&entry.code, path),
      });
    }
    // 2. `match` expression on an enum value of `target_ns/target_def`
    else if head.as_ref() == "match"
      && items.len() >= 3
      && let Some(enum_def) = match_node_enum_def(entry, processed_root, ns_name, def_name, path)
      && enum_matches_target(&enum_def, target_ns, target_def)
    {
      for (branch_idx, branch) in items.iter().enumerate().skip(2) {
        if let Cirru::List(branch_items) = branch
          && let Some(Cirru::List(pattern_items)) = branch_items.first()
          && matches!(pattern_items.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == variant_tag)
        {
          let mut branch_path = path.clone();
          branch_path.push(branch_idx);
          out.push(RefItem {
            id: id.clone(),
            namespace: ns_name.to_owned(),
            definition: def_name.to_owned(),
            source: "code",
            path: semantic_code_path(&branch_path),
            kind: RefKind::VariantMatch,
            expression: expression_preview(&entry.code, &branch_path),
          });
        }
      }
    }
  }

  for (idx, child) in items.iter().enumerate() {
    path.push(idx);
    collect_enum_variant_refs_in_node(
      ns_name,
      def_name,
      entry,
      processed_root,
      child,
      path,
      target_ns,
      target_def,
      target_variant,
      enum_symbols,
      out,
    );
    path.pop();
  }
}

#[allow(clippy::too_many_arguments)]
fn collect_trait_method_refs_in_node(
  ns_name: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  node: &Cirru,
  path: &mut Vec<usize>,
  canonical_trait: &str,
  target_method: &str,
  trait_symbols: &HashSet<String>,
  out: &mut Vec<RefItem>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let dot_method = format!(".{target_method}");
  let id = format!("{ns_name}/{def_name}");

  // 1. `defimpl TargetType TargetTrait (.method (fn ...))`
  if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defimpl")
    && items.len() >= 4
    && matches!(items.get(2), Some(Cirru::Leaf(trait_sym)) if trait_symbols.contains(trait_sym.as_ref()))
  {
    for (idx, member) in items.iter().enumerate().skip(3) {
      if let Cirru::List(member_items) = member
        && matches!(member_items.first(), Some(Cirru::Leaf(name)) if name.as_ref() == dot_method)
      {
        let mut member_path = path.clone();
        member_path.push(idx);
        out.push(RefItem {
          id: id.clone(),
          namespace: ns_name.to_owned(),
          definition: def_name.to_owned(),
          source: "code",
          path: semantic_code_path(&member_path),
          kind: RefKind::TraitImpl,
          expression: expression_preview(&entry.code, &member_path),
        });
      }
    }
  }

  // 2. Method call: postfix `(receiver .method args...)` or prefix `(.method receiver args...)`
  let call_receiver_index = if matches!(items.get(1), Some(Cirru::Leaf(m)) if m.as_ref() == dot_method) {
    Some(0usize)
  } else if matches!(items.first(), Some(Cirru::Leaf(m)) if m.as_ref() == dot_method) && items.len() >= 2 {
    // Skip `(.method (fn ...))` inside a `defimpl` or `deftrait` declaration header.
    let is_decl_member = path
      .split_last()
      .and_then(|(_, parent)| navigate_to_path(&entry.code, parent).ok())
      .is_some_and(|parent_node| {
        matches!(
          parent_node,
          Cirru::List(p_items) if matches!(p_items.first(), Some(Cirru::Leaf(h)) if matches!(h.as_ref(), "defimpl" | "deftrait" | "defexternal"))
        )
      });
    if is_decl_member { None } else { Some(1usize) }
  } else {
    None
  };

  if let Some(recv_idx) = call_receiver_index {
    let mut recv_path = path.clone();
    recv_path.push(recv_idx);

    let mut matched = false;
    // Check preprocessed Method node receiver hint if it remained as MethodKind::Invoke.
    if let Some(root) = processed_root
      && let Some(Calcit::List(proc_items)) = find_preprocessed_node_at_path(root, &entry.code, ns_name, def_name, path, true)
      && let Some(Calcit::Method(m_name, MethodKind::Invoke(recv_hint) | MethodKind::ExternalInvoke(recv_hint))) = proc_items.first()
      && m_name.trim_start_matches('.') == target_method
      && receiver_has_trait_method(recv_hint.as_ref(), canonical_trait, target_method, entry.schema.as_ref())
    {
      matched = true;
    }

    if !matched
      && let Some(recv_type) = infer_receiver_type(entry, processed_root, ns_name, def_name, &recv_path)
      && receiver_has_trait_method(recv_type.as_ref(), canonical_trait, target_method, entry.schema.as_ref())
    {
      matched = true;
    }

    if matched {
      out.push(RefItem {
        id,
        namespace: ns_name.to_owned(),
        definition: def_name.to_owned(),
        source: "code",
        path: semantic_code_path(path),
        kind: RefKind::MethodCall,
        expression: expression_preview(&entry.code, path),
      });
    }
  }

  for (idx, child) in items.iter().enumerate() {
    path.push(idx);
    collect_trait_method_refs_in_node(
      ns_name,
      def_name,
      entry,
      processed_root,
      child,
      path,
      canonical_trait,
      target_method,
      trait_symbols,
      out,
    );
    path.pop();
  }
}

fn should_scan_namespace(snapshot: &snapshot::Snapshot, ns_name: &str, filter_ns: Option<&str>, include_deps: bool) -> bool {
  if ns_name == "calcit.$meta" {
    return false;
  }
  if let Some(target_ns) = filter_ns {
    return ns_name == target_ns;
  }
  if include_deps {
    return true;
  }
  namespace_source(snapshot, ns_name) == "project"
}

fn definition_tests_summary(snapshot: &snapshot::Snapshot, id: &str) -> (usize, Vec<String>) {
  let Some((ns, def)) = id.split_once('/') else {
    return (0, vec![]);
  };
  let Some(entry) = snapshot.files.get(ns).and_then(|file| file.defs.get(def)) else {
    return (0, vec![]);
  };
  let mut names: Vec<String> = entry.tests.iter().map(|t| t.name.clone()).collect();
  names.sort();
  (names.len(), names)
}

struct TransitiveImpactResult {
  items: Vec<TransitiveRefItem>,
  truncated: bool,
  affected_entries: Vec<String>,
  affected_tests_total: usize,
}

fn compute_transitive_impact(
  snapshot: &snapshot::Snapshot,
  target_def_id: &str,
  target_canonical: &str,
  direct_definitions: &[RefDefinitionSummary],
  referenced_by: &HashMap<String, BTreeSet<String>>,
  max_depth: Option<usize>,
) -> TransitiveImpactResult {
  let mut visited: HashSet<String> = HashSet::new();
  visited.insert(target_def_id.to_owned());

  let mut items: Vec<TransitiveRefItem> = Vec::new();
  let mut current_level: Vec<String> = Vec::new();

  for summary in direct_definitions {
    if visited.insert(summary.id.clone()) {
      let (affected_tests_count, affected_tests) = definition_tests_summary(snapshot, &summary.id);
      items.push(TransitiveRefItem {
        definition: summary.id.clone(),
        depth: 1,
        via: target_canonical.to_owned(),
        affected_tests_count,
        affected_tests,
      });
      current_level.push(summary.id.clone());
    }
  }

  let mut current_depth: usize = 1;
  let mut truncated = false;

  while !current_level.is_empty() {
    current_level.sort();
    let next_depth = current_depth + 1;
    let within_limit = max_depth.is_none_or(|limit| next_depth <= limit);
    let mut next_level: Vec<String> = Vec::new();

    for parent in &current_level {
      if let Some(referencers) = referenced_by.get(parent) {
        for caller in referencers {
          if visited.insert(caller.clone()) {
            if within_limit {
              let (affected_tests_count, affected_tests) = definition_tests_summary(snapshot, caller);
              items.push(TransitiveRefItem {
                definition: caller.clone(),
                depth: next_depth,
                via: parent.clone(),
                affected_tests_count,
                affected_tests,
              });
            } else {
              truncated = true;
            }
            next_level.push(caller.clone());
          }
        }
      }
    }

    current_level = next_level;
    current_depth = next_depth;
  }

  items.sort_by(|a, b| (a.depth, a.definition.as_str()).cmp(&(b.depth, b.definition.as_str())));

  let mut affected_entries: Vec<String> = snapshot
    .entries
    .iter()
    .filter(|(_, entry)| {
      (!entry.init_fn.is_empty() && visited.contains(&entry.init_fn))
        || (!entry.reload_fn.is_empty() && visited.contains(&entry.reload_fn))
    })
    .map(|(name, _)| name.clone())
    .collect();
  affected_entries.sort();

  let affected_tests_total = items.iter().map(|item| item.affected_tests_count).sum();

  TransitiveImpactResult {
    items,
    truncated,
    affected_entries,
    affected_tests_total,
  }
}

pub(super) fn build_refs_query_envelope(
  snapshot: &snapshot::Snapshot,
  opts: &QueryRefsCommand,
) -> Result<SemanticQueryEnvelope<RefsQueryData>, String> {
  if opts.max_depth.is_some() && !opts.transitive {
    return Err("`--max-depth` requires `--transitive`.".to_owned());
  }
  if opts.max_depth == Some(0) {
    return Err("`--max-depth` must be at least 1 (omit `--max-depth` for unlimited traversal).".to_owned());
  }
  if let Some(filter_ns) = opts.ns.as_deref()
    && !snapshot.files.contains_key(filter_ns)
  {
    return Err(format!("Namespace '{filter_ns}' not found"));
  }

  prepare_program_for_type_query(snapshot)?;
  let resolved_target = resolve_refs_target(snapshot, opts)?;
  let target_ns = resolved_target.ns().to_owned();
  let target_def = resolved_target.def().to_owned();
  let canonical_def = resolved_target.canonical_def();

  let needs_preprocess = matches!(
    resolved_target,
    ResolvedRefTarget::StructField { .. } | ResolvedRefTarget::EnumVariant { .. } | ResolvedRefTarget::TraitMethod { .. }
  );
  let should_compile = needs_preprocess || opts.transitive;

  let mut namespaces: Vec<&String> = snapshot
    .files
    .keys()
    .filter(|ns_name| should_scan_namespace(snapshot, ns_name, opts.ns.as_deref(), opts.deps))
    .collect();
  namespaces.sort();

  let mut items: Vec<RefItem> = Vec::new();
  let mut referenced_by: HashMap<String, BTreeSet<String>> = HashMap::new();
  let warnings = RefCell::<Vec<LocatedWarning>>::new(vec![]);

  for ns_name in namespaces {
    let file_data = &snapshot.files[ns_name];
    let defines_target_name = ns_name != &target_ns && file_data.defs.contains_key(&target_def);
    let symbols = target_reference_symbols(ns_name, &file_data.ns.code, defines_target_name, &target_ns, &target_def)?;
    let symbol_set: HashSet<String> = symbols.iter().cloned().collect();
    let core_heads = build_core_heads(ns_name, file_data)?;

    let mut def_names: Vec<&String> = file_data.defs.keys().collect();
    def_names.sort();

    for def_name in def_names {
      let entry = &file_data.defs[def_name];

      let compiled = if should_compile {
        let _ = runner::preprocess::compile_source_def_for_snapshot(ns_name, def_name, &warnings, &CallStackList::default());
        program::lookup_compiled_def(ns_name, def_name)
      } else {
        None
      };

      if opts.transitive {
        let declared = program::lookup_def_schema(ns_name, def_name);
        let edges = calcit_core::codegen::ir_sources::collect_def_edges(ns_name, def_name, entry, compiled.as_ref(), &declared);
        let self_id = format!("{ns_name}/{def_name}");
        for dep in edges.deps {
          referenced_by.entry(dep).or_default().insert(self_id.clone());
        }
      }

      // Skip the nominal declaration itself when searching for its own member references.
      let is_target_decl = ns_name == &target_ns && def_name == &target_def;
      if is_target_decl && needs_preprocess {
        continue;
      }

      let processed_root = compiled.as_ref().map(|c| &c.preprocessed_code);

      match &resolved_target {
        ResolvedRefTarget::Definition { target_kind, .. } => {
          collect_definition_refs_in_entry(
            ns_name,
            def_name,
            entry,
            &target_ns,
            &target_def,
            target_kind,
            &symbols,
            &core_heads,
            &mut items,
          );
        }
        ResolvedRefTarget::StructField { field, .. } => {
          let mut path = Vec::new();
          collect_struct_field_refs_in_node(
            ns_name,
            def_name,
            entry,
            processed_root,
            &entry.code,
            &mut path,
            &target_ns,
            &target_def,
            field,
            &symbol_set,
            &mut items,
          );
        }
        ResolvedRefTarget::EnumVariant { variant, .. } => {
          let mut path = Vec::new();
          collect_enum_variant_refs_in_node(
            ns_name,
            def_name,
            entry,
            processed_root,
            &entry.code,
            &mut path,
            &target_ns,
            &target_def,
            variant,
            &symbol_set,
            &mut items,
          );
        }
        ResolvedRefTarget::TraitMethod { method, .. } => {
          let mut path = Vec::new();
          collect_trait_method_refs_in_node(
            ns_name,
            def_name,
            entry,
            processed_root,
            &entry.code,
            &mut path,
            &canonical_def,
            method,
            &symbol_set,
            &mut items,
          );
        }
      }
    }
  }

  // Deterministic ordering and deduplication.
  items.sort_by(|a, b| {
    (&a.namespace, &a.definition, a.source, &a.path, a.kind).cmp(&(&b.namespace, &b.definition, b.source, &b.path, b.kind))
  });
  items.dedup_by(|a, b| {
    a.namespace == b.namespace && a.definition == b.definition && a.source == b.source && a.path == b.path && a.kind == b.kind
  });

  let total = items.len();
  let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
  let mut def_map: BTreeMap<(String, String), (usize, BTreeMap<String, usize>)> = BTreeMap::new();
  for item in &items {
    *by_kind.entry(item.kind.as_str().to_owned()).or_insert(0) += 1;
    let entry = def_map
      .entry((item.namespace.clone(), item.definition.clone()))
      .or_insert_with(|| (0, BTreeMap::new()));
    entry.0 += 1;
    *entry.1.entry(item.kind.as_str().to_owned()).or_insert(0) += 1;
  }

  let definitions: Vec<RefDefinitionSummary> = def_map
    .into_iter()
    .map(|((namespace, definition), (count, kinds))| RefDefinitionSummary {
      id: format!("{namespace}/{definition}"),
      namespace,
      definition,
      count,
      kinds,
    })
    .collect();

  let (returned, truncated, output_items) = if opts.summary_only {
    (0, false, None)
  } else if opts.limit > 0 && items.len() > opts.limit {
    let limited: Vec<RefItem> = items.into_iter().take(opts.limit).collect();
    (limited.len(), true, Some(limited))
  } else {
    let len = items.len();
    (len, false, Some(items))
  };

  let target_info = resolved_target.info();
  let transitive_result = if opts.transitive {
    Some(compute_transitive_impact(
      snapshot,
      &canonical_def,
      &target_info.canonical,
      &definitions,
      &referenced_by,
      opts.max_depth,
    ))
  } else {
    None
  };

  let mut rev_parts = vec![
    "query.refs".to_owned(),
    target_info.canonical.clone(),
    opts.ns.clone().unwrap_or_default(),
    opts.deps.to_string(),
    opts.limit.to_string(),
    opts.summary_only.to_string(),
  ];
  let mut rev_defs: BTreeSet<(String, String)> = BTreeSet::new();
  rev_defs.insert((target_ns.clone(), target_def.clone()));
  for def_summary in &definitions {
    rev_defs.insert((def_summary.namespace.clone(), def_summary.definition.clone()));
  }
  if let Some(tr) = &transitive_result {
    rev_parts.push("transitive".to_owned());
    rev_parts.push(opts.max_depth.map(|d| d.to_string()).unwrap_or_default());
    for entry_name in &tr.affected_entries {
      rev_parts.push(format!("entry:{entry_name}"));
    }
    for item in &tr.items {
      if let Some((ns, def)) = item.definition.split_once('/') {
        rev_defs.insert((ns.to_owned(), def.to_owned()));
      }
    }
  }
  for (ns, def) in rev_defs {
    if let Some(entry) = snapshot.files.get(&ns).and_then(|file| file.defs.get(&def)) {
      rev_parts.push(format!("{ns}/{def}:{}", snapshot::definition_revision(entry)?));
    }
  }
  let rev_refs: Vec<&str> = rev_parts.iter().map(String::as_str).collect();
  let revision = semantic_revision(&rev_refs);

  let (transitive, transitive_total, transitive_truncated, affected_entries, affected_tests_total) = match transitive_result {
    Some(tr) => (
      Some(tr.items.clone()),
      Some(tr.items.len()),
      Some(tr.truncated),
      Some(tr.affected_entries),
      Some(tr.affected_tests_total),
    ),
    None => (None, None, None, None, None),
  };

  let data = RefsQueryData {
    target: target_info,
    filters: RefsFilters {
      ns: opts.ns.clone(),
      deps: opts.deps,
      limit: opts.limit,
      summary_only: opts.summary_only,
      transitive: opts.transitive,
      max_depth: opts.max_depth,
    },
    total,
    returned,
    truncated,
    by_kind,
    definitions,
    items: output_items,
    transitive,
    transitive_total,
    transitive_truncated,
    affected_entries,
    affected_tests_total,
  };

  Ok(SemanticQueryEnvelope {
    schema_version: 1,
    command: "query.refs",
    revision,
    data,
    diagnostics: vec![],
    next: vec![],
  })
}

fn format_kinds_breakdown(kinds: &BTreeMap<String, usize>) -> String {
  kinds
    .iter()
    .map(|(kind, count)| format!("`:{kind}` {count}"))
    .collect::<Vec<_>>()
    .join(", ")
}

pub(super) fn render_refs_human(envelope: &SemanticQueryEnvelope<RefsQueryData>) -> String {
  let data = &envelope.data;
  let mut out = String::new();
  let _ = writeln!(
    &mut out,
    "# References to `{}` (`{}`)\n",
    data.target.canonical, data.target.target_kind
  );
  let _ = writeln!(
    &mut out,
    "- Total: {} reference(s) across {} definition(s)",
    data.total,
    data.definitions.len()
  );
  if !data.by_kind.is_empty() {
    let _ = writeln!(&mut out, "- By kind: {}", format_kinds_breakdown(&data.by_kind));
  }
  if let Some(filter_ns) = data.filters.ns.as_deref() {
    let _ = writeln!(&mut out, "- Namespace filter: `{filter_ns}`");
  }
  if let Some(transitive_items) = &data.transitive {
    let mut line = format!("- Transitive impact: {} definition(s)", transitive_items.len());
    if data.transitive_truncated == Some(true)
      && let Some(max_depth) = data.filters.max_depth
    {
      line.push_str(&format!(" (truncated at `--max-depth {max_depth}`)"));
    }
    let _ = writeln!(&mut out, "{line}");
    if let Some(entries) = &data.affected_entries {
      if entries.is_empty() {
        let _ = writeln!(&mut out, "- Affected entries: _none_");
      } else {
        let rendered = entries.iter().map(|e| format!("`{e}`")).collect::<Vec<_>>().join(", ");
        let _ = writeln!(&mut out, "- Affected entries: {rendered}");
      }
    }
    if let Some(tests_total) = data.affected_tests_total {
      let _ = writeln!(&mut out, "- Affected tests: {tests_total}");
    }
  }
  let _ = writeln!(&mut out, "- Revision: `{}`", envelope.revision);

  if data.total == 0 {
    let _ = writeln!(&mut out, "\n_No semantic references found._");
    return out;
  }

  if data.filters.summary_only {
    let _ = writeln!(&mut out, "\n## Definitions\n");
    for summary in &data.definitions {
      let _ = writeln!(
        &mut out,
        "- `{}`: {} ({})",
        summary.id,
        summary.count,
        format_kinds_breakdown(&summary.kinds)
      );
    }
  } else if let Some(items) = &data.items {
    let _ = writeln!(&mut out, "\n## Matches\n");
    for item in items {
      let _ = writeln!(
        &mut out,
        "- `{}` `{}` `:{}` — `{}`",
        item.id,
        item.path,
        item.kind.as_str(),
        item.expression
      );
    }
    if data.truncated {
      let _ = writeln!(
        &mut out,
        "\n_Showing {} of {} reference(s); increase `--limit` or pass `--limit 0` for all matches._",
        data.returned, data.total
      );
    }
  }

  if let Some(transitive_items) = &data.transitive {
    let _ = writeln!(&mut out, "\n## Transitive Impact\n");
    if transitive_items.is_empty() {
      let _ = writeln!(&mut out, "_No transitive callers found._");
    } else {
      for item in transitive_items {
        if item.affected_tests_count > 0 {
          let test_names = item
            .affected_tests
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
          let _ = writeln!(
            &mut out,
            "- depth {}: `{}` (via `{}`, tests: {}: {})",
            item.depth, item.definition, item.via, item.affected_tests_count, test_names
          );
        } else {
          let _ = writeln!(&mut out, "- depth {}: `{}` (via `{}`)", item.depth, item.definition, item.via);
        }
      }
      if data.transitive_truncated == Some(true)
        && let Some(max_depth) = data.filters.max_depth
      {
        let _ = writeln!(
          &mut out,
          "\n_Transitive traversal truncated at `--max-depth {max_depth}`; increase or omit `--max-depth` for full impact._"
        );
      }
    }
  }

  out
}

pub(super) fn handle_refs(input_path: &str, opts: &QueryRefsCommand, selected_entry: Option<&str>) -> Result<(), String> {
  let format = parse_query_render_format(&opts.format)?;
  let snapshot = load_snapshot_with_entry(input_path, selected_entry)?;
  let envelope = build_refs_query_envelope(&snapshot, opts)?;
  match format {
    QueryRenderFormat::Human => {
      print!("{}", render_refs_human(&envelope));
      Ok(())
    }
    QueryRenderFormat::Edn | QueryRenderFormat::Json => emit_query_structured(&envelope, format, "refs query"),
  }
}
