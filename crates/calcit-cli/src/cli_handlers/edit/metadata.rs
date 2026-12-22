use crate::cli_args::{EditAddTestCommand, EditFfiCommand, EditMetaCommand, EditSchemaCommand, SyntaxInputFormat};
use calcit_core::calcit::{CalcitTypeAnnotation, DYNAMIC_TYPE};
use calcit_core::snapshot::{self, Snapshot, TestEntry};
use calcit_core::util::string::strip_shebang;
use cirru_edn::{Edn, EdnMapView, EdnStructView, EdnTag};
use cirru_parser::Cirru;
use colored::Colorize;
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use super::super::common::{
  ERR_CODE_INPUT_REQUIRED, decode_mutation_syntax_input, parse_quoted_cirru_nodes, read_code_input, resolve_definition_lookup,
};
use super::super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use super::transaction::snapshot_content_revision;
use super::{check_ns_editable, get_code_entry_mut, load_snapshot, load_snapshot_for_metadata, parse_target, save_snapshot};

fn edn_key_matches(value: &Edn, expected: &str) -> bool {
  match value {
    Edn::Tag(tag) => tag.ref_str() == expected,
    Edn::Str(text) | Edn::Symbol(text) => text.as_ref() == expected,
    _ => false,
  }
}

#[derive(Serialize)]
struct MetaReport {
  schema_version: u32,
  command: &'static str,
  target: String,
  dry_run: bool,
  revision: String,
  original_revision: String,
  new_revision: String,
  doc: String,
  tags: Vec<String>,
  examples_count: usize,
  tests_count: usize,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  removed_tests: Vec<String>,
}

fn sorted_tag_strings(tags: &HashSet<EdnTag>) -> Vec<String> {
  let mut items: Vec<String> = tags.iter().map(|tag| format!(":{}", tag.ref_str())).collect();
  items.sort();
  items
}

/// Update definition metadata (`:doc`, `:tags`, `:examples`, or test removal) in one command.
pub(super) fn handle_meta(opts: &EditMetaCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&opts.format, "edit meta")?;
  let _structured_guard = super::super::common::StructuredMutationOutputGuard::new(output_format != StructuredOutputFormat::Human);

  let has_doc = opts.doc.is_some();
  let has_tags_replace = opts.tags.is_some();
  let has_tags_delta = !opts.add_tags.is_empty() || !opts.rm_tags.is_empty();
  let has_tags_clear = opts.clear_tags;
  if (has_tags_replace as u8 + has_tags_delta as u8 + has_tags_clear as u8) > 1 {
    return Err("Tag flags conflict: use either --tags, --clear-tags, or --add-tag/--rm-tag".to_owned());
  }

  let has_examples_replace = opts.examples;
  let has_examples_add = opts.add_example;
  let has_examples_clear = opts.clear_examples;
  if (has_examples_replace as u8 + has_examples_add as u8 + has_examples_clear as u8) > 1 {
    return Err("Example flags conflict: use at most one of --examples, --add-example, or --clear-examples".to_owned());
  }
  if opts.at.is_some() && !has_examples_add {
    return Err("`--at` can only be used with `--add-example`".to_owned());
  }
  if (opts.file.is_some() || opts.code.is_some()) && !has_examples_replace && !has_examples_add {
    return Err("`--file` and `--code` require `--examples` or `--add-example`".to_owned());
  }

  let has_rm_test = !opts.rm_tests.is_empty();
  if !has_doc
    && !has_tags_replace
    && !has_tags_delta
    && !has_tags_clear
    && !has_examples_replace
    && !has_examples_add
    && !has_examples_clear
    && !has_rm_test
  {
    return Err(
      "No metadata changes requested. Pass --doc, --tags/--add-tag/--rm-tag/--clear-tags, --examples/--add-example/--clear-examples, or --rm-test."
        .to_owned(),
    );
  }

  let (namespace, definition) = parse_target(&opts.target)?;
  let original_content =
    fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to read snapshot '{snapshot_file}': {error}"))?;
  let before_revision = snapshot_content_revision(&original_content);
  let mut snapshot = load_snapshot(snapshot_file)?;

  let mut guarded_units: Option<BTreeSet<String>> = None;
  if let Some(expected) = opts.expect_revision.as_deref() {
    if super::super::snapshot_scope::is_scoped_revision(expected) {
      let units = super::super::snapshot_scope::snapshot_units(&snapshot)?;
      guarded_units = Some(super::super::snapshot_scope::check_scoped_revision(expected, &units)?);
    } else if expected != before_revision {
      return Err(format!(
        "Snapshot revision mismatch: expected '{expected}', current revision is '{before_revision}'. Re-run `query` and retry `edit meta`."
      ));
    }
  }

  let code_input = if has_examples_replace || has_examples_add {
    read_code_input(&opts.file, &opts.code)?
  } else {
    None
  };

  let (resolved_definition, code_entry) = get_code_entry_mut(&mut snapshot, namespace, definition)?;
  let target_name = format!("{namespace}/{resolved_definition}");
  if let Some(guarded) = &guarded_units {
    let target_unit = format!("def:{target_name}");
    if !guarded.contains(&target_unit) {
      return Err(format!(
        "Definition conflict: `edit meta` targets {target_unit}, which the scoped revision does not cover. Re-run the dry-run and review the new plan."
      ));
    }
  }

  if let Some(doc) = &opts.doc {
    code_entry.doc.clone_from(doc);
  }

  if has_tags_clear {
    code_entry.tags.clear();
  } else if let Some(raw_tags) = &opts.tags {
    code_entry.tags = parse_tags_csv(raw_tags)?;
  } else if has_tags_delta {
    for raw in &opts.add_tags {
      for tag in parse_tags_csv(raw)? {
        code_entry.tags.insert(tag);
      }
    }
    for raw in &opts.rm_tags {
      for tag in parse_tags_csv(raw)? {
        code_entry.tags.remove(&tag);
      }
    }
  }

  if has_examples_clear {
    code_entry.examples.clear();
  } else if has_examples_replace {
    let raw = code_input
      .as_deref()
      .ok_or("Examples input required: use --file, --code, or pipe input via stdin")?;
    code_entry.examples = parse_examples_input(raw)?;
  } else if has_examples_add {
    let raw = code_input
      .as_deref()
      .ok_or("Example input required: use --file, --code, or pipe via stdin")?;
    let example = decode_mutation_syntax_input(raw, opts.input_format)?;
    let position = opts.at.unwrap_or(code_entry.examples.len());
    if position > code_entry.examples.len() {
      return Err(format!("Position {} out of range (max: {})", position, code_entry.examples.len()));
    }
    code_entry.examples.insert(position, example);
  }

  let mut removed_tests = Vec::new();
  for test_name in &opts.rm_tests {
    let Some(index) = code_entry.tests.iter().position(|test| test.name == *test_name) else {
      let mut available = code_entry.tests.iter().map(|test| test.name.as_str()).collect::<Vec<_>>();
      available.sort_unstable();
      return Err(format!(
        "Test `{test_name}` not found on `{target_name}`{}",
        if available.is_empty() {
          String::new()
        } else {
          format!("; available tests: {}", available.join(", "))
        }
      ));
    };
    code_entry.tests.remove(index);
    removed_tests.push(test_name.clone());
  }

  let doc_snapshot = code_entry.doc.clone();
  let tags_snapshot = sorted_tag_strings(&code_entry.tags);
  let examples_count = code_entry.examples.len();
  let tests_count = code_entry.tests.len();

  let new_revision = if opts.dry_run {
    before_revision.clone()
  } else {
    save_snapshot(&snapshot, snapshot_file)?;
    let updated_content =
      fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to read snapshot '{snapshot_file}': {error}"))?;
    snapshot_content_revision(&updated_content)
  };

  if let Some(doc) = &opts.doc
    && doc.starts_with('|')
  {
    eprintln!(
      "{} Documentation is stored verbatim, so the leading `|` is kept as text; pass the plain text without the Cirru string prefix.",
      "⚠".yellow()
    );
  }

  let report = MetaReport {
    schema_version: 1,
    command: "edit.meta",
    target: target_name,
    dry_run: opts.dry_run,
    revision: before_revision.clone(),
    original_revision: before_revision,
    new_revision,
    doc: doc_snapshot,
    tags: tags_snapshot.clone(),
    examples_count,
    tests_count,
    removed_tests,
  };

  match output_format {
    StructuredOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string(&report).map_err(|error| format!("Failed to serialize edit meta result: {error}"))?
      );
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(&report).map_err(|error| format!("Failed to encode edit meta result: {error}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      let tags_display = if tags_snapshot.is_empty() {
        "none".to_owned()
      } else {
        tags_snapshot.join(",")
      };
      if opts.dry_run {
        println!(
          "{} [dry-run] Would update metadata for '{}' in namespace '{}' (tags: {}, examples: {}, tests: {})",
          "✓".green(),
          resolved_definition.cyan(),
          namespace,
          tags_display,
          examples_count,
          tests_count
        );
      } else {
        println!(
          "{} Updated metadata for '{}' in namespace '{}' (tags: {}, examples: {}, tests: {})",
          "✓".green(),
          resolved_definition.cyan(),
          namespace,
          tags_display,
          examples_count,
          tests_count
        );
      }
    }
  }

  Ok(())
}

pub(super) fn parse_schema_input(raw: &str, input_format: SyntaxInputFormat) -> Result<Cirru, String> {
  decode_mutation_syntax_input(raw, input_format)
    .map_err(|error| format!("Failed to parse schema code input: {error}\nSchema examples: `quote String` or `quote $ Ref Bool`."))
}

fn strip_name_field_from_schema(schema: Cirru) -> Cirru {
  match schema {
    Cirru::List(items) => {
      if items.is_empty() {
        return Cirru::List(items);
      }

      if let Some(Cirru::Leaf(head)) = items.first() {
        if &**head == ":optional" && items.len() == 2 {
          return Cirru::List(vec![items[0].clone(), strip_name_field_from_schema(items[1].clone())]);
        }
        if &**head == "::" && items.len() == 3 && matches!(items.get(1), Some(Cirru::Leaf(tag)) if &**tag == ":optional") {
          return Cirru::List(vec![
            items[0].clone(),
            items[1].clone(),
            strip_name_field_from_schema(items[2].clone()),
          ]);
        }

        if &**head == "{}" {
          let mut next_items = vec![items[0].clone()];
          for pair in items.iter().skip(1) {
            if let Cirru::List(xs) = pair
              && xs.len() == 2
              && matches!(xs.first(), Some(Cirru::Leaf(key)) if &**key == ":name")
            {
              continue;
            }
            next_items.push(pair.clone());
          }
          return Cirru::List(next_items);
        }

        if &**head == "&{}" {
          let mut next_items = vec![items[0].clone()];
          let mut idx = 1usize;
          while idx < items.len() {
            if idx + 1 < items.len() && matches!(&items[idx], Cirru::Leaf(key) if &**key == ":name") {
              idx += 2;
              continue;
            }
            next_items.push(items[idx].clone());
            idx += 1;
          }
          return Cirru::List(next_items);
        }
      }

      Cirru::List(items)
    }
    other => other,
  }
}

pub(super) fn handle_ffi(opts: &EditFfiCommand, snapshot_file: &str) -> Result<(), String> {
  let (namespace, definition) = parse_target(&opts.target)?;
  let snapshot = load_snapshot(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;

  let ffi = if opts.clear {
    None
  } else {
    let raw = read_code_input(&opts.file, &opts.code)?.ok_or(ERR_CODE_INPUT_REQUIRED)?;
    let value = cirru_edn::parse(&raw).map_err(|error| format!("FFI metadata must be valid Cirru EDN: {error}"))?;
    if !matches!(value, Edn::Map(_) | Edn::Struct(_)) {
      return Err("FFI metadata must be an EDN map (for example `{}` with :backend/:kind entries)".to_owned());
    }
    Some(value)
  };

  save_ffi_preserving_snapshot(snapshot_file, namespace, &resolved_definition, ffi)?;
  if opts.clear {
    println!(
      "{} Cleared FFI metadata for '{}' in namespace '{}'",
      "✓".green(),
      resolved_definition.cyan(),
      namespace
    );
  } else {
    println!(
      "{} Updated FFI metadata for '{}' in namespace '{}'",
      "✓".green(),
      resolved_definition.cyan(),
      namespace
    );
  }
  Ok(())
}

/// A bare nominal value schema such as `Point` resolves in the definition's
/// namespace (#2677). Check that it names something there, so a typo is not
/// stored as a new nominal type: a local definition, a `:refer` import, or a
/// `calcit.core` definition.
fn reject_unresolved_bare_value_schema(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  schema: &CalcitTypeAnnotation,
) -> Result<(), String> {
  let CalcitTypeAnnotation::TypeRef(name, args) = schema else {
    return Ok(());
  };
  let bare = name.trim_start_matches('\'');
  if !args.is_empty() || bare.contains('/') {
    return Ok(());
  }
  let Some(file) = snapshot.files.get(namespace) else {
    return Ok(());
  };
  if file.defs.contains_key(bare) {
    return Ok(());
  }
  let referred = calcit_core::program::extract_import_map(&file.ns.code, namespace)
    .ok()
    .and_then(|imports| imports.get(bare).cloned())
    .is_some_and(|rule| matches!(rule.as_ref(), calcit_core::program::ImportRule::NsReferDef(..)));
  let in_core = calcit_core::core_snapshot()
    .ok()
    .and_then(|core| {
      core
        .files
        .get(calcit_core::calcit::CORE_NS)
        .map(|file| file.defs.contains_key(bare))
    })
    .unwrap_or(false);
  if referred || in_core {
    return Ok(());
  }
  Err(format!(
    "Schema validation failed: `{bare}` is not defined in `{namespace}` and not brought in with `:refer`; define it, add `(target.ns :refer $ {bare})` to the ns form, or write `alias/{bare}` / `target.ns/{bare}`"
  ))
}

/// Validate and parse a schema Cirru node against the target namespace.
pub(super) fn validate_and_parse_schema(
  snapshot: &Snapshot,
  namespace: &str,
  resolved_definition: &str,
  schema_code: Cirru,
) -> Result<Arc<CalcitTypeAnnotation>, String> {
  let schema_payload = strip_name_field_from_schema(schema_code);

  // The retired spelling is still accepted as input and stored compactly;
  // the note teaches the spelling a Snapshot keeps.
  if let Err(note) = snapshot::reject_legacy_schema_input(&schema_payload) {
    eprintln!(
      "⚠️  {}",
      note.replace(snapshot::LEGACY_TYPE_SYNTAX_CODE, snapshot::LEGACY_TYPE_SYNTAX_WARNING)
    );
  }
  let schema = snapshot::parse_schema_annotation_for_write(&schema_payload).map_err(|e| format!("Schema validation failed: {e}"))?;
  reject_unresolved_bare_value_schema(snapshot, namespace, &schema)?;
  // Only calcit.core may rely on a checker built-in rule; `--check-only`
  // would reject the saved schema with E_BROAD_TYPE.
  if !calcit_core::calcit::is_bundled_core_ns(namespace) && snapshot::schema_uses_intrinsic_reason(&schema) {
    let hit = snapshot::OpenWithoutReasonHit {
      ns: namespace.to_owned(),
      def: resolved_definition.to_owned(),
      families: vec![],
      reserved_intrinsic: true,
    };
    return Err(format!(
      "Schema validation failed ({}): {}",
      snapshot::OPEN_WITHOUT_REASON_ERROR,
      hit.message()
    ));
  }
  Ok(schema)
}

/// Add a feature tag to an existing structured `Fn` schema. Returns `Ok(None)` if already present.
pub(super) fn apply_schema_add_feature(
  existing: &CalcitTypeAnnotation,
  namespace: &str,
  resolved_definition: &str,
  feature: &str,
) -> Result<Option<Arc<CalcitTypeAnnotation>>, String> {
  if !matches!(feature, "js-ffi" | "erased-cache" | "state" | "io") {
    return Err(format!(
      "Unsupported schema feature `{feature}`; --add-feature supports `js-ffi`, `erased-cache`, `state` and `io`"
    ));
  }
  let CalcitTypeAnnotation::Fn(signature) = existing else {
    return Err(format!(
      "`{namespace}/{resolved_definition}` needs a structured Fn schema before `--add-feature {feature}`; declare its arguments and return type with `calcit edit schema`, then add the feature. `calcit edit ffi` changes export metadata, not lexical feature permission."
    ));
  };
  if signature.features.iter().any(|item| item.ref_str() == feature) {
    return Ok(None);
  }
  let mut updated = signature.as_ref().clone();
  let mut features = updated.features.as_ref().clone();
  features.insert(EdnTag::new(feature));
  updated.features = Arc::new(features);
  Ok(Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)))))
}

/// Update, clear, or add a feature to a definition's schema in memory.
pub(super) fn apply_schema_in_memory(
  snapshot: &mut Snapshot,
  namespace: &str,
  definition: &str,
  schema_code: Option<Cirru>,
  clear: bool,
  add_feature: Option<&str>,
) -> Result<(String, String), String> {
  check_ns_editable(snapshot, namespace)?;
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;

  if let Some(feature) = add_feature {
    if clear || schema_code.is_some() {
      return Err("`set-schema` with `add-feature` cannot be combined with `clear` or `schema`/`code`".to_owned());
    }
    let existing = file_data.defs[&resolved_definition].schema.clone();
    let summary = match apply_schema_add_feature(existing.as_ref(), namespace, &resolved_definition, feature)? {
      Some(updated) => {
        snapshot
          .files
          .get_mut(namespace)
          .expect("validated namespace")
          .defs
          .get_mut(&resolved_definition)
          .expect("validated definition")
          .schema = updated;
        format!("Added schema feature :{feature} to '{namespace}/{resolved_definition}'")
      }
      None => format!("Schema feature :{feature} already present on '{namespace}/{resolved_definition}'"),
    };
    return Ok((resolved_definition, summary));
  }

  let (new_schema, summary) = if clear {
    (
      DYNAMIC_TYPE.clone(),
      format!("Cleared schema for '{namespace}/{resolved_definition}'"),
    )
  } else {
    let code = schema_code.ok_or("`set-schema` requires `schema`/`code`, `clear: true`, or `add-feature`")?;
    let parsed = validate_and_parse_schema(snapshot, namespace, &resolved_definition, code)?;
    (parsed, format!("Updated schema for '{namespace}/{resolved_definition}'"))
  };

  snapshot
    .files
    .get_mut(namespace)
    .expect("validated namespace")
    .defs
    .get_mut(&resolved_definition)
    .expect("validated definition")
    .schema = new_schema;
  Ok((resolved_definition, summary))
}

pub(super) fn handle_schema(opts: &EditSchemaCommand, snapshot_file: &str) -> Result<(), String> {
  let (namespace, definition) = parse_target(&opts.target)?;

  let snapshot = load_snapshot_for_metadata(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;

  if let Some(feature) = &opts.add_feature {
    if opts.clear || opts.file.is_some() || opts.code.is_some() {
      return Err("`edit schema --add-feature` cannot be combined with --clear, --file, or --code".to_owned());
    }
    let existing = &file_data.defs[&resolved_definition].schema;
    let Some(updated) = apply_schema_add_feature(existing.as_ref(), namespace, &resolved_definition, feature)? else {
      println!(
        "{} Schema feature :{feature} is already present for '{namespace}/{resolved_definition}'",
        "✓".green()
      );
      return Ok(());
    };
    save_schema_preserving_snapshot(snapshot_file, namespace, &resolved_definition, Some(updated.as_ref()))?;
    println!(
      "{} Added schema feature :{feature} to '{namespace}/{resolved_definition}'",
      "✓".green()
    );
    return Ok(());
  }

  let schema = if opts.clear {
    DYNAMIC_TYPE.clone()
  } else {
    let raw = read_code_input(&opts.file, &opts.code)?.ok_or(ERR_CODE_INPUT_REQUIRED)?;
    let parsed_code = parse_schema_input(&raw, opts.input_format)?;
    validate_and_parse_schema(&snapshot, namespace, &resolved_definition, parsed_code)?
  };

  save_schema_preserving_snapshot(
    snapshot_file,
    namespace,
    &resolved_definition,
    (!opts.clear).then_some(schema.as_ref()),
  )?;

  if opts.clear {
    println!(
      "{} Cleared schema for '{}' in namespace '{}'",
      "✓".green(),
      resolved_definition.cyan(),
      namespace
    );
    return Ok(());
  }

  println!(
    "{} Updated schema for '{}' in namespace '{}'",
    "✓".green(),
    resolved_definition.cyan(),
    namespace
  );

  Ok(())
}

pub(crate) fn find_edn_map_value_mut<'a>(map: &'a mut EdnMapView, expected: &str) -> Option<&'a mut Edn> {
  map
    .0
    .iter_mut()
    .find_map(|(key, value)| edn_key_matches(key, expected).then_some(value))
}

fn find_edn_struct_value_mut<'a>(struct_value: &'a mut EdnStructView, expected: &str) -> Option<&'a mut Edn> {
  struct_value
    .pairs
    .iter_mut()
    .find_map(|(key, value)| (key.ref_str() == expected).then_some(value))
}

fn snapshot_file_form<'a>(root: &'a mut Edn, namespace: &str) -> Option<&'a mut Edn> {
  let Edn::Map(root) = root else { return None };
  let Edn::Map(files) = find_edn_map_value_mut(root, "files")? else {
    return None;
  };
  find_edn_map_value_mut(files, namespace)
}

fn snapshot_schema_form(root: &mut Edn, namespace: &str, definition: &str) -> Option<Option<Edn>> {
  let Edn::Struct(file) = snapshot_file_form(root, namespace)? else {
    return None;
  };
  let Edn::Map(defs) = find_edn_struct_value_mut(file, "defs")? else {
    return None;
  };
  let Edn::Struct(entry) = find_edn_map_value_mut(defs, definition)? else {
    return None;
  };
  Some(find_edn_struct_value_mut(entry, "schema").cloned())
}

fn replace_snapshot_schema_form(root: &mut Edn, namespace: &str, definition: &str, schema: Option<Edn>) -> Result<(), String> {
  let Edn::Map(root) = root else {
    return Err("Staged Snapshot root must be an EDN map".to_owned());
  };
  let Edn::Map(files) = find_edn_map_value_mut(root, "files").ok_or("Staged Snapshot is missing :files")? else {
    return Err("Staged Snapshot :files must be an EDN map".to_owned());
  };
  let Edn::Struct(file) =
    find_edn_map_value_mut(files, namespace).ok_or_else(|| format!("Staged namespace '{namespace}' not found"))?
  else {
    return Err(format!("Staged namespace '{namespace}' must be a FileEntry struct"));
  };
  let Edn::Map(defs) =
    find_edn_struct_value_mut(file, "defs").ok_or_else(|| format!("Staged namespace '{namespace}' is missing :defs"))?
  else {
    return Err(format!("Staged namespace '{namespace}' :defs must be an EDN map"));
  };
  let Edn::Struct(entry) =
    find_edn_map_value_mut(defs, definition).ok_or_else(|| format!("Staged definition '{namespace}/{definition}' not found"))?
  else {
    return Err(format!("Staged definition '{namespace}/{definition}' must be a CodeEntry struct"));
  };
  if let Some(schema) = schema {
    if let Some(value) = find_edn_struct_value_mut(entry, "schema") {
      *value = schema;
    } else {
      entry.pairs.push((EdnTag::new("schema"), schema));
    }
  } else {
    entry.pairs.retain(|(key, _)| key.ref_str() != "schema");
  }
  Ok(())
}

/// Preserve untouched file/schema forms and metadata after typed staged edits.
pub(super) fn restore_untouched_schema_forms(
  original_content: &str,
  rendered_content: &str,
  staged_snapshot: &Snapshot,
  staged_path: &str,
  operations: &[Vec<String>],
) -> Result<String, String> {
  let mut original_source = original_content.to_owned();
  strip_shebang(&mut original_source);
  let mut original_edn =
    cirru_edn::parse(&original_source).map_err(|error| format!("Failed to parse original Snapshot EDN: {error}"))?;
  let original_snapshot = snapshot::load_snapshot_data_for_metadata(&original_edn, "staged original", None)
    .map_err(|error| format!("Failed to load original Snapshot for schema preservation: {error}"))?;
  let mut rendered_source = rendered_content.to_owned();
  let shebang = original_content
    .lines()
    .next()
    .filter(|line| line.starts_with("#!"))
    .map(str::to_owned);
  strip_shebang(&mut rendered_source);
  let mut rendered_edn = cirru_edn::parse(&rendered_source).map_err(|error| format!("Failed to parse staged Snapshot EDN: {error}"))?;

  // Rendering inserts a canonical hint, but preservation must retain metadata
  // from the staged source rather than turn that hint into an unrelated edit.
  if let Edn::Map(root) = &mut rendered_edn {
    root.0.retain(|key, _| !edn_key_matches(key, "about"));
    if let Some(about) = &staged_snapshot.about {
      root.insert_key("about", Edn::Str(about.as_str().into()));
    }
  }

  for (namespace, file) in &original_snapshot.files {
    let Some(staged_file) = staged_snapshot.files.get(namespace) else {
      continue;
    };
    if file.ns != staged_file.ns {
      continue;
    }
    // A metadata-only transaction must retain the entire untouched file form.
    // Explicit schema edits still request canonicalization even if types match.
    if file == staged_file
      && !operations.iter().any(|operation| {
        operation.first().is_some_and(|group| group == "edit")
          && operation.get(1).is_some_and(|name| name == "schema")
          && operation
            .get(2)
            .is_some_and(|target| target.split_once('/').is_some_and(|(ns, _)| ns == namespace))
      })
    {
      if let (Edn::Map(original_root), Edn::Map(rendered_root)) = (&mut original_edn, &mut rendered_edn)
        && let Some(Edn::Map(original_files)) = find_edn_map_value_mut(original_root, "files")
        && let Some(Edn::Map(rendered_files)) = find_edn_map_value_mut(rendered_root, "files")
        && let Some((key, value)) = original_files.0.iter().find(|(key, _)| edn_key_matches(key, namespace))
      {
        rendered_files.0.retain(|key, _| !edn_key_matches(key, namespace));
        rendered_files.insert(key.clone(), value.clone());
      }
      continue;
    }
    for (definition, entry) in &file.defs {
      let Some(staged_entry) = staged_file.defs.get(definition) else {
        continue;
      };
      if entry.schema != staged_entry.schema
        || operations.iter().any(|operation| {
          operation.first().is_some_and(|group| group == "edit")
            && operation.get(1).is_some_and(|name| name == "schema")
            && operation
              .get(2)
              .is_some_and(|target| target == &format!("{namespace}/{definition}"))
        })
      {
        continue;
      }
      if let Some(original_schema) = snapshot_schema_form(&mut original_edn, namespace, definition) {
        replace_snapshot_schema_form(&mut rendered_edn, namespace, definition, original_schema)?;
      }
    }
  }

  let restored_snapshot = snapshot::load_snapshot_data_for_source_tools(&rendered_edn, staged_path)
    .map_err(|error| format!("Failed to reload schema-preserving staged Snapshot: {error}"))?;
  if &restored_snapshot != staged_snapshot {
    return Err("Restoring unselected schema forms changed the staged Snapshot semantics; no changes were written.".to_owned());
  }
  let formatted = cirru_edn::format(&rendered_edn, true).map_err(|error| format!("Failed to format staged Snapshot EDN: {error}"))?;
  Ok(match shebang {
    Some(line) => format!("{line}\n{formatted}"),
    None => formatted,
  })
}

/// Save only one CodeEntry field (`schema` or `ffi`) against the original EDN tree.
/// Rendering the typed Snapshot would otherwise canonicalize unrelated legacy schemas.
fn save_code_entry_field_preserving_snapshot(
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  field_name: &str,
  field_value: Option<Edn>,
  format_validation_error: impl FnOnce(String) -> String,
) -> Result<(), String> {
  let original = fs::read_to_string(snapshot_file).map_err(|e| format!("Failed to read {snapshot_file}: {e}"))?;
  let shebang = original.lines().next().filter(|line| line.starts_with("#!")).map(str::to_owned);
  let mut content = original;
  strip_shebang(&mut content);
  let mut data = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse EDN: {e}"))?;
  let Edn::Map(root) = &mut data else {
    return Err("Snapshot root must be an EDN map".to_owned());
  };
  let files_value = find_edn_map_value_mut(root, "files").ok_or_else(|| "Snapshot is missing :files".to_owned())?;
  let Edn::Map(files) = files_value else {
    return Err("Snapshot :files must be an EDN map".to_owned());
  };
  let file_value = find_edn_map_value_mut(files, namespace).ok_or_else(|| format!("Namespace '{namespace}' not found"))?;
  let Edn::Struct(file) = file_value else {
    return Err(format!("Namespace '{namespace}' must be a FileEntry struct"));
  };
  let defs_value = find_edn_struct_value_mut(file, "defs").ok_or_else(|| format!("Namespace '{namespace}' is missing :defs"))?;
  let Edn::Map(defs) = defs_value else {
    return Err(format!("Namespace '{namespace}' :defs must be an EDN map"));
  };
  let definition_value =
    find_edn_map_value_mut(&mut *defs, definition).ok_or_else(|| format!("Definition '{namespace}/{definition}' not found"))?;
  let Edn::Struct(entry) = definition_value else {
    return Err(format!("Definition '{namespace}/{definition}' must be a CodeEntry struct"));
  };
  if let Some(value) = field_value {
    if let Some(existing) = find_edn_struct_value_mut(entry, field_name) {
      *existing = value;
    } else {
      entry.pairs.push((EdnTag::new(field_name), value));
    }
  } else {
    entry.pairs.retain(|(key, _)| key.ref_str() != field_name);
  }

  // Validate the selected contract before saving; other source contracts can
  // still need explicit repairs. Execution and transaction completion stay strict.
  let checked =
    snapshot::load_snapshot_data_for_metadata(&data, snapshot_file, Some((namespace, definition))).map_err(format_validation_error)?;
  validate_selected_js_ffi(&checked, snapshot_file, namespace, definition)?;

  let formatted = cirru_edn::format(&data, true).map_err(|e| format!("Failed to format snapshot EDN: {e}"))?;
  let output = match shebang {
    Some(line) => format!("{line}\n{formatted}"),
    None => formatted,
  };
  calcit_core::util::atomic_write::write_snapshot(snapshot_file, output.as_bytes())
}

pub(super) fn save_schema_preserving_snapshot(
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  schema: Option<&calcit_core::calcit::CalcitTypeAnnotation>,
) -> Result<(), String> {
  save_code_entry_field_preserving_snapshot(
    snapshot_file,
    namespace,
    definition,
    "schema",
    schema.map(snapshot::schema_annotation_to_storage_edn),
    |e| format!("Schema validation failed: `{namespace}/{definition}` would make the snapshot unloadable, nothing was written: {e}"),
  )
}

fn save_ffi_preserving_snapshot(snapshot_file: &str, namespace: &str, definition: &str, ffi: Option<Edn>) -> Result<(), String> {
  save_code_entry_field_preserving_snapshot(snapshot_file, namespace, definition, "ffi", ffi, |e| e)
}

fn validate_selected_js_ffi(snapshot: &Snapshot, snapshot_file: &str, namespace: &str, definition: &str) -> Result<(), String> {
  let base_dir = Path::new(snapshot_file).parent().unwrap_or_else(|| Path::new("."));
  let dependencies = std::cell::OnceCell::new();
  let entry = &snapshot.files[namespace].defs[definition];
  if entry.ffi.is_none() {
    return Ok(());
  }
  let imports = calcit_core::program::extract_import_map(&snapshot.files[namespace].ns.code, namespace)?;
  let load = || {
    dependencies.get_or_init(|| {
      let folder = calcit_core::project_module_folder(base_dir);
      let mut modules = Vec::new();
      let mut errors = Vec::new();
      let module_paths = match calcit_core::resolve_all_entries_effective_module_paths(snapshot, base_dir, &folder, false) {
        Ok(paths) => paths,
        Err(error) => {
          errors.push(error);
          snapshot
            .entries
            .values()
            .flat_map(|entry| entry.modules.iter().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
        }
      };
      for path in &module_paths {
        match super::super::load_module_with_sources_silent(path, base_dir, &folder) {
          Ok(module) => modules.push(module),
          Err(error) => errors.push(format!("{path}: {error}")),
        }
      }
      (modules, errors)
    })
  };
  let resolve = |ty: &calcit_core::calcit::CalcitTypeAnnotation, target, position: calcit_core::js_ffi_source::JsAbiPosition| {
    let has_def = |ns: &str, def: &str| {
      if let Some(file) = snapshot.files.get(ns) {
        return file.defs.contains_key(def);
      }
      load()
        .0
        .iter()
        .any(|module| module.snapshot.files.get(ns).is_some_and(|file| file.defs.contains_key(def)))
    };
    if calcit_core::js_ffi_source::is_core_js_callable_type_in(ty, namespace, &imports, has_def) {
      return true;
    }
    let Some((ns, def)) = calcit_core::js_ffi_source::ffi_host_type_path(ty, namespace, &imports, has_def) else {
      return false;
    };
    let is_host = |file: &snapshot::FileInSnapShot| {
      file.defs.get(def).is_some_and(|host| match position {
        calcit_core::js_ffi_source::JsAbiPosition::Input => calcit_core::js_ffi_source::is_ffi_host_input_entry(host, target),
        calcit_core::js_ffi_source::JsAbiPosition::Output => calcit_core::js_ffi_source::is_ffi_host_entry(host, target),
      })
    };
    if let Some(file) = snapshot.files.get(ns) {
      return is_host(file);
    }
    let loaded = load();
    let mut owners = loaded.0.iter().filter_map(|module| module.snapshot.files.get(ns));
    owners
      .next()
      .is_some_and(|first| is_host(first) && owners.all(|other| other == first))
  };
  calcit_core::js_ffi_source::validate_js_definition_with(&snapshot.files[namespace].defs[definition], &resolve).map_err(|error| {
    match dependencies.get() {
      Some((_, errors)) if !errors.is_empty() => {
        let detail = errors.join("\n");
        format!("{namespace}/{definition}: {error}; failed to resolve declared modules: {detail}; no changes were written")
      }
      _ => format!("{namespace}/{definition}: {error}; no changes were written"),
    }
  })?;
  Ok(())
}

pub(super) fn parse_examples_input(raw: &str) -> Result<Vec<Cirru>, String> {
  parse_quoted_cirru_nodes(raw).map_err(|error| {
    format!(
      "Failed to parse examples: {error}\nEach top-level example needs its own `quote`, so both leaves and expressions remain representable."
    )
  })
}

fn parse_tag_token(raw: &str) -> Result<EdnTag, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err("empty tag".to_string());
  }
  let name = trimmed.strip_prefix(':').unwrap_or(trimmed);
  if name.is_empty() {
    return Err(format!("invalid tag: {raw}"));
  }
  Ok(EdnTag::new(name))
}

pub(super) fn parse_tags_csv(raw: &str) -> Result<HashSet<EdnTag>, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Ok(HashSet::new());
  }
  let mut tags = HashSet::new();
  for token in trimmed.split(',') {
    let piece = token.trim();
    if piece.is_empty() {
      return Err("tags must be comma-separated without empty items".to_string());
    }
    tags.insert(parse_tag_token(piece)?);
  }
  Ok(tags)
}

pub(super) fn handle_add_test(opts: &EditAddTestCommand, snapshot_file: &str) -> Result<(), String> {
  let (namespace, definition) = parse_target(&opts.target)?;
  snapshot::validate_test_names([opts.name.as_str()], "Test")?;
  let code_input = read_code_input(&opts.file, &opts.code)?;
  let raw = code_input
    .as_deref()
    .ok_or("Test input required: use --file, --code, or pipe via stdin")?;
  let code = decode_mutation_syntax_input(raw, opts.input_format)?;
  let tags = parse_tags_csv(opts.tags.as_deref().unwrap_or(""))?;

  let mut snapshot = load_snapshot(snapshot_file)?;
  let (resolved_definition, entry) = get_code_entry_mut(&mut snapshot, namespace, definition)?;
  let new_test = TestEntry {
    name: opts.name.clone(),
    code,
    tags,
    expect_trap: opts.expect_trap.clone(),
  };
  if let Some(index) = entry.tests.iter().position(|test| test.name == opts.name) {
    if !opts.overwrite {
      return Err(format!(
        "Test `{}` already exists on `{namespace}/{resolved_definition}`; pass --overwrite to replace it explicitly",
        opts.name
      ));
    }
    entry.tests[index] = new_test;
  } else {
    entry.tests.push(new_test);
  }
  save_snapshot(&snapshot, snapshot_file)?;
  println!(
    "{} Added test '{}' to '{}/{}'",
    "✓".green(),
    opts.name.cyan(),
    namespace,
    resolved_definition
  );
  Ok(())
}
