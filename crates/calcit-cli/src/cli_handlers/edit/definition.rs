use crate::cli_args::{EditDefCommand, EditMvDefCommand, EditRmDefCommand, EditSplitDefCommand};
use crate::program_diff::{CirruEditStrategy, analyze_cirru_edit_advice};
use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot::{self, CodeEntry, FileInSnapShot, Snapshot};
use cirru_parser::Cirru;
use colored::Colorize;
use std::path::Path;
use std::sync::Arc;

use super::super::common::{
  ERR_CODE_INPUT_REQUIRED, decode_mutation_syntax_input, guard_snapshot_mutation_toolchain, parse_path, print_cli_warning_block,
  read_code_input, resolve_definition_lookup, resolve_scoped_test_and_path,
};
use super::super::cursor::maintain_cursor_after_node_move;
use super::super::tips::{Tips, command_guidance_enabled};
use super::super::tree_mutation::{TreeOperation, adjusted_source_path_after_insertion, path_is_strict_descendant};
use super::apply_verify::{
  ApplyVerifyOptions, format_human_verification_lines, format_verification_rollback_error, verify_staged_snapshot,
};
use super::tree_ops::{apply_operation_at_path, navigate_to_path};
use super::{check_ns_editable, load_snapshot, parse_target, save_snapshot};

fn source_declares_macro(entry: &CodeEntry) -> bool {
  matches!(&entry.code, Cirru::List(items) if items.first().is_some_and(|head| head.eq_leaf("defmacro")))
}

pub(crate) fn definition_head_is_macro(snapshot_file: &str, snapshot: &Snapshot, namespace: &str, head: &str) -> Result<bool, String> {
  definition_head_macro_code(snapshot_file, snapshot, namespace, head).map(|found| found.is_some())
}

/// Resolve a call head like `definition_head_is_macro`, returning the `defmacro` source and its
/// defining namespace file when it is one.
pub(crate) fn definition_head_macro_code(
  snapshot_file: &str,
  snapshot: &Snapshot,
  namespace: &str,
  head: &str,
) -> Result<Option<(Cirru, FileInSnapShot)>, String> {
  let macro_code = |file: &FileInSnapShot, name: &str| {
    file
      .defs
      .get(name)
      .filter(|entry| source_declares_macro(entry))
      .map(|entry| (entry.code.clone(), file.clone()))
  };
  let file = &snapshot.files[namespace];
  let imports = calcit_core::program::extract_import_map(&file.ns.code, namespace)?;
  let (source_ns, source_def) = if let Some((prefix, name)) = head.split_once('/') {
    let source_ns = match imports.get(prefix).map(|rule| rule.as_ref()) {
      Some(calcit_core::program::ImportRule::NsAs(target)) => target.as_ref(),
      Some(_) => return Ok(None),
      None => prefix,
    };
    (source_ns, name)
  } else if file.defs.contains_key(head) {
    (namespace, head)
  } else if let Some(rule) = imports.get(head) {
    match rule.as_ref() {
      calcit_core::program::ImportRule::NsReferDef(target, name) => (target.as_ref(), name.as_ref()),
      _ => return Ok(None),
    }
  } else {
    (calcit_core::calcit::CORE_NS, head)
  };
  if let Some(file) = snapshot.files.get(source_ns) {
    return Ok(macro_code(file, source_def));
  }
  if source_ns == calcit_core::calcit::CORE_NS {
    let core = calcit_core::core_snapshot()?;
    return Ok(macro_code(&core.files[source_ns], source_def));
  }
  // Read source only, across all configured entries; do not expand macros or
  // activate unrelated definitions while validating a mutation.
  let base_dir = Path::new(snapshot_file).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let modules = calcit_core::resolve_all_entries_effective_module_paths(snapshot, base_dir, &module_folder, false)?;
  let mut load_errors = Vec::new();
  for module in &modules {
    match super::super::load_module_with_sources_silent(module, base_dir, &module_folder) {
      Ok(loaded) => {
        if let Some(file) = loaded.snapshot.files.get(source_ns) {
          return Ok(macro_code(file, source_def));
        }
      }
      Err(error) => load_errors.push(format!("{module}: {error}")),
    }
  }
  if !load_errors.is_empty() {
    return Err(format!(
      "Unrecognized definition head '{head}': cannot resolve namespace '{source_ns}'; module load failures:\n{}\nRepair the dependency sources and retry this edit.",
      load_errors.join("\n")
    ));
  }
  Ok(None)
}

/// Replace a definition's code and apply the metadata rules that follow from it.
/// `derived_macro_schema` comes from `snapshot::conservative_macro_schema` on the new code.
fn replace_definition_code(entry: &mut CodeEntry, code: Cirru, derived_macro_schema: Option<Arc<CalcitTypeAnnotation>>) {
  entry.code = code;
  // The shorthand fully determines external-object metadata, and the loader
  // regenerates it. Carrying a retained `:ffi` would write an invalid
  // `defexternal` + explicit `:ffi` pair that the next load rejects.
  if snapshot::code_declares_defexternal(&entry.code) || snapshot::code_declares_defexternal_union(&entry.code) {
    entry.ffi = None;
  }
  // A macro gets a conservative schema unless it already declares a Macro contract.
  if let Some(schema) = derived_macro_schema
    && !matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Macro(_))
  {
    entry.schema = schema;
  }
}

fn is_core_defimpl(snapshot_file: &str, snapshot: &Snapshot, namespace: &str, head: &str) -> Result<bool, String> {
  if head != "defimpl" && !head.ends_with("/defimpl") {
    return Ok(false);
  }
  Ok(
    definition_head_macro_code(snapshot_file, snapshot, namespace, head)?.is_some_and(|(_, source)| {
      matches!(&source.ns.code, Cirru::List(items)
      if items.get(1).is_some_and(|name| name.eq_leaf(calcit_core::calcit::CORE_NS)))
    }),
  )
}

pub(crate) fn validate_definition_shape(
  snapshot_file: &str,
  snapshot: &Snapshot,
  namespace: &str,
  definition: &str,
  code: &Cirru,
  allow_unknown_head: bool,
) -> Result<(), String> {
  snapshot::validate_definition_root(code, &format!("{namespace}/{definition}"))?;
  let Cirru::List(items) = code else {
    return Err(format!(
      "Definition '{namespace}/{definition}' must be a named definition expression, not a leaf."
    ));
  };
  // A top-level anonymous function is named by the Snapshot definition key,
  // not by a second leaf in its source expression.
  if items.first().is_some_and(|head| head.eq_leaf("fn")) {
    return if matches!(items.get(1), Some(Cirru::List(_))) && items.len() >= 3 {
      Ok(())
    } else {
      Err(format!(
        "Definition '{namespace}/{definition}': fn requires a parameter list and a body."
      ))
    };
  }
  // Type slots carry an independent slot name, not the Snapshot key.
  if items.first().is_some_and(|head| head.eq_leaf("deftype-slot")) {
    return if items.len() == 2 && matches!(&items[1], Cirru::Leaf(name) if name.starts_with(':') || name.starts_with('|')) {
      Ok(())
    } else {
      Err(format!(
        "Definition '{namespace}/{definition}': deftype-slot requires exactly one tag or string slot name."
      ))
    };
  }
  // A core defimpl names the receiver and trait, while the CodeEntry key
  // identifies the implementation independently of either declaration.
  if let Some(Cirru::Leaf(head)) = items.first()
    && is_core_defimpl(snapshot_file, snapshot, namespace, head)?
  {
    let is_symbol = |index| {
      matches!(items.get(index), Some(node @ Cirru::Leaf(_))
        if matches!(calcit_core::data::cirru::code_to_calcit(node, namespace, definition, vec![]), Ok(calcit_core::Calcit::Symbol { .. })))
    };
    return if is_symbol(1) && is_symbol(2) {
      Ok(())
    } else {
      Err(format!(
        "Definition '{namespace}/{definition}': defimpl requires a receiver type symbol and a trait symbol."
      ))
    };
  }
  let (Some(Cirru::Leaf(head)), Some(Cirru::Leaf(name))) = (items.first(), items.get(1)) else {
    return Err(format!(
      "Definition '{namespace}/{definition}' requires a definition head and a symbol name."
    ));
  };
  // Preserve an unchanged historical expression; this cannot introduce a new
  // name mismatch, and avoids renaming nominal types during a source round-trip.
  let unchanged = snapshot.files[namespace]
    .defs
    .get(definition)
    .is_some_and(|entry| &entry.code == code);
  if name.as_ref() != definition && !unchanged {
    return Err(format!(
      "Definition name mismatch: expected '{definition}', got '{name}' in '{namespace}/{definition}'."
    ));
  }
  if !allow_unknown_head
    && !snapshot::DEFINITION_HEADS.contains(&head.as_ref())
    && !definition_head_is_macro(snapshot_file, snapshot, namespace, head)?
  {
    return Err(format!(
      "Unrecognized definition head '{head}' for '{namespace}/{definition}'. Expected {}, or a source-declared macro from this namespace, imports or core. Use --allow-unknown-head only for an intentional custom definition form.",
      snapshot::DEFINITION_HEADS.join(", ")
    ));
  }
  Ok(())
}

/// Apply a definition creation or overwrite in memory without saving to disk.
/// Returns `Ok((updated, stored_definition))` where `updated` is `true` if an existing
/// definition was updated and `stored_definition` is the final key stored in `:defs`
/// (which may be canonicalized for opaque `defimpl` keys).
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_def_in_memory(
  snapshot: &mut Snapshot,
  snapshot_file: &str,
  namespace: &str,
  definition: &str,
  syntax_tree: Cirru,
  overwrite: bool,
  allow_unknown_head: bool,
  emit_advice: bool,
) -> Result<(bool, String), String> {
  let derived_macro_schema = snapshot::conservative_macro_schema(&syntax_tree, &format!("definition '{namespace}/{definition}'"))?;
  snapshot::validate_defexternal_shorthand(&syntax_tree, &format!("{namespace}/{definition}"))?;

  check_ns_editable(snapshot, namespace)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  // Creation addresses the exact requested name; nearby shell-sensitive names may coexist.
  // Keep typo resolution for lookups and update-only commands, never redirect a write here.
  let resolved_definition = definition;

  let exists = file_data.defs.contains_key(resolved_definition);
  let previous_entry = if exists {
    file_data.defs.get(resolved_definition).cloned()
  } else {
    None
  };
  validate_definition_shape(
    snapshot_file,
    snapshot,
    namespace,
    resolved_definition,
    &syntax_tree,
    allow_unknown_head,
  )?;

  if emit_advice {
    let existing_edit_advice = previous_entry
      .as_ref()
      .and_then(|entry| format_existing_definition_advice(namespace, resolved_definition, &entry.code, &syntax_tree));
    if let Some(advice) = existing_edit_advice.as_deref() {
      print_cli_warning_block(advice);
    }
  }

  if exists && !overwrite {
    return Err(format!(
      "Definition '{resolved_definition}' already exists in namespace '{namespace}'.\n\
       Use --overwrite to replace it. For full-definition rewrites, prefer: calcit edit def {namespace}/{resolved_definition} --overwrite --file <file>"
    ));
  }

  // Canonicalize opaque generated `defimpl <Type> <Trait>` keys (e.g. `%A`, `%r`)
  // to deterministic `'TypeName:TraitName` keys on write, unless the existing key
  // is explicitly referenced elsewhere in the snapshot.
  let stored_definition = if snapshot::is_opaque_defimpl_key(resolved_definition)
    && (!exists || !snapshot::snapshot_references_def_key(snapshot, namespace, resolved_definition))
    && let Cirru::List(items) = &syntax_tree
    && let Some(Cirru::Leaf(head)) = items.first()
    && is_core_defimpl(snapshot_file, snapshot, namespace, head)?
    && let Some((raw_type, raw_trait)) = snapshot::defimpl_type_and_trait_symbols(&syntax_tree)
  {
    snapshot::canonical_defimpl_key_for_defs(
      &snapshot.files[namespace].defs,
      exists.then_some(resolved_definition),
      raw_type,
      raw_trait,
    )
  } else {
    resolved_definition.to_string()
  };

  // Create or overwrite definition.
  // For overwrite, preserve existing metadata (doc/examples/schema) and only replace code.
  let mut code_entry = previous_entry.unwrap_or_else(|| CodeEntry::from_code(syntax_tree.clone()));
  replace_definition_code(&mut code_entry, syntax_tree, derived_macro_schema);
  let defs = &mut snapshot.files.get_mut(namespace).expect("validated local namespace").defs;
  if exists && stored_definition != resolved_definition {
    defs.remove(resolved_definition);
  }
  defs.insert(stored_definition.clone(), code_entry);

  Ok((exists, stored_definition))
}

pub(super) fn handle_def(opts: &EditDefCommand, snapshot_file: &str) -> Result<String, String> {
  let (namespace, definition) = parse_target(&opts.target)?;

  let raw = read_code_input(&opts.file, &opts.code)?.ok_or(ERR_CODE_INPUT_REQUIRED)?;

  let syntax_tree = decode_mutation_syntax_input(&raw, opts.input_format)?;

  let mut snapshot = load_snapshot(snapshot_file)?;
  let (exists, stored_definition) = apply_def_in_memory(
    &mut snapshot,
    snapshot_file,
    namespace,
    definition,
    syntax_tree,
    opts.overwrite,
    opts.allow_unknown_head,
    true,
  )?;

  let verification = if opts.verify {
    let touched = vec![format!("def:{namespace}/{stored_definition}")];
    let report = verify_staged_snapshot(
      &snapshot,
      snapshot_file,
      &touched,
      ApplyVerifyOptions {
        verify: true,
        verify_tests: false,
      },
    )?;
    if !report.passed() {
      return Err(format_verification_rollback_error(snapshot_file, &report));
    }
    Some(report)
  } else {
    None
  };

  save_snapshot(&snapshot, snapshot_file)?;

  let resolved_definition = stored_definition.as_str();
  let action_label = if exists { "Updated" } else { "Created" };

  println!(
    "{} {} definition '{}' in namespace '{}'",
    "✓".green(),
    action_label,
    resolved_definition.cyan(),
    namespace
  );
  if let Some(report) = &verification {
    println!("{}", format_human_verification_lines(report).trim_end());
  }
  if command_guidance_enabled() {
    println!();
    println!("{}", "Next steps:".blue().bold());
    println!(
      "  • View definition: {} '{}/{}'",
      "calcit query def".cyan(),
      namespace,
      resolved_definition
    );
    println!("  • Check errors: {}", "calcit query error".cyan());
    println!(
      "  • Find usages: {} '{}/{}'",
      "calcit query usages".cyan(),
      namespace,
      resolved_definition
    );
    println!(
      "  • Add to imports: {} <target-ns> '{}' --refer '{}'",
      "calcit edit add-import".cyan(),
      namespace,
      resolved_definition
    );
    println!();
    let mut tips = Tips::new();
    tips.add(format!(
      "Use single quotes around '{namespace}/{resolved_definition}' to avoid shell escaping issues."
    ));
    tips.add(format!("Example: calcit tree show '{namespace}/{resolved_definition}'"));
    tips.print();
  }
  Ok(format!("{namespace}/{stored_definition}"))
}

pub(super) fn format_existing_definition_advice(
  namespace: &str,
  definition: &str,
  existing: &Cirru,
  incoming: &Cirru,
) -> Option<String> {
  let advice = analyze_cirru_edit_advice(existing, incoming)?;
  let changed_nodes = advice.stats.added + advice.stats.removed + advice.stats.modified;
  let target = format!("{namespace}/{definition}");
  let mut lines = vec![format!(
    "Incoming code is {:.0}% structurally similar to the existing definition (changed nodes: ~{} +{} -{}).",
    advice.similarity * 100.0,
    advice.stats.modified,
    advice.stats.added,
    advice.stats.removed,
  )];

  match advice.strategy {
    CirruEditStrategy::Identical => {
      lines.push("The incoming definition is identical. Prefer skipping the write and inspect the current code first.".to_string());
      lines.push(format!("Inspect: calcit query def '{target}'"));
    }
    CirruEditStrategy::Replace => {
      lines.push("Most differences are replacements. Prefer a local tree edit instead of a full overwrite.".to_string());
      lines.push(format!(
        "Try: calcit tree search-replace '{target}' --pattern '<leaf>' --code '(quote |<new-leaf>')"
      ));
      lines.push(format!(
        "Or: calcit tree replace '{target}' --path '<path>' --code '(quote |<code>)'"
      ));
    }
    CirruEditStrategy::Insert => {
      lines.push("Most differences are additive. Prefer inserting nodes into the existing tree.".to_string());
      lines.push(format!(
        "Try: calcit tree insert '{target}' --at before --path '<path>' --code '<node>'"
      ));
      lines.push(format!(
        "Or: calcit tree insert '{target}' --at after --path '<path>' --code '<node>' / calcit tree insert '{target}' --at append-child --path '<path>' --code '<node>'"
      ));
    }
    CirruEditStrategy::Delete => {
      lines.push("Most differences are removals. Prefer deleting or lifting nodes from the existing tree.".to_string());
      lines.push(format!("Try: calcit tree delete '{target}' --path '<path>'"));
      lines.push(format!("Or: calcit tree raise '{target}' --path '<child-path>'"));
    }
    CirruEditStrategy::Rewrite => {
      lines.push("The trees are still close, but the change mixes insert/remove/replace. Prefer a structural rewrite over a blind full overwrite.".to_string());
      lines.push(format!(
        "Try: calcit tree rewrite '{target}' --path '<path>' --with self=. --code '<code>'"
      ));
      lines.push(format!("Or: calcit tree replace '{target}' --path '<path>' --code '<code>'"));
    }
  }

  if advice.strategy != CirruEditStrategy::Identical || changed_nodes > 0 {
    lines.push(format!(
      "Locate the smallest path first: calcit query search '<keyword>' --filter '{target}' && calcit tree show '{target}' --path '<path>'"
    ));
  }

  Some(lines.join("\n"))
}

// ═══════════════════════════════════════════════════════════════════════════════
// AST node copy / move helpers
// ═══════════════════════════════════════════════════════════════════════════════

fn map_at_to_operation(at: &str) -> Result<TreeOperation, String> {
  TreeOperation::from_insert_position(at)
    .ok_or_else(|| format!("Unsupported position '{at}'. Use: before, after, prepend-child, append-child, replace"))
}

/// Move one AST node inside a definition (or named attached test); used by `cursor apply` paredit rewrites.
pub(crate) fn move_node(target: &str, from: &str, path: &str, at: &str, snapshot_file: &str) -> Result<(), String> {
  guard_snapshot_mutation_toolchain(snapshot_file)?;
  let (namespace, definition) = parse_target(target)?;
  let (from_test, from_path) = resolve_scoped_test_and_path(None, from)?;
  let (to_test, to_path) = resolve_scoped_test_and_path(from_test.as_deref(), path)?;
  let effective_test = from_test.or(to_test);

  if from_path.is_empty() {
    return Err("Cannot move root node".to_string());
  }
  if from_path == to_path {
    return Err("Source and destination paths are identical; nothing to move.".to_string());
  }
  if path_is_strict_descendant(&from_path, &to_path) {
    return Err(format!("Cannot move node at [{from}] into its own subtree at [{path}]"));
  }

  let operation = map_at_to_operation(at)?;

  let mut snapshot = load_snapshot(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;

  let file_data = snapshot
    .files
    .get_mut(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;

  let code_entry = file_data
    .defs
    .get_mut(resolved_definition.as_str())
    .expect("resolved definition exists");

  let target_tree = match effective_test.as_deref() {
    None => &code_entry.code,
    Some(name) => code_entry
      .tests
      .iter()
      .find(|t| t.name == name)
      .map(|t| &t.code)
      .ok_or_else(|| format!("Test '{name}' not found on '{namespace}/{resolved_definition}'"))?,
  };

  let source_node = navigate_to_path(target_tree, &from_path)?;
  let append_index = if operation == TreeOperation::AppendChild {
    match navigate_to_path(target_tree, &to_path)? {
      Cirru::List(children) => children.len(),
      Cirru::Leaf(_) => 0,
    }
  } else {
    0
  };

  let after_insert = apply_operation_at_path(target_tree, &to_path, operation, Some(&source_node))?;
  let adjusted_from = adjusted_source_path_after_insertion(&from_path, &to_path, operation);
  let final_code = apply_operation_at_path(&after_insert, &adjusted_from, TreeOperation::Delete, None)?;
  match effective_test.as_deref() {
    None => code_entry.code = final_code,
    Some(name) => {
      code_entry
        .tests
        .iter_mut()
        .find(|t| t.name == name)
        .expect("resolved test exists")
        .code = final_code;
    }
  }

  save_snapshot(&snapshot, snapshot_file)?;

  maintain_cursor_after_node_move(
    snapshot_file,
    &format!("{namespace}/{resolved_definition}"),
    effective_test.as_deref(),
    &from_path,
    &to_path,
    operation,
    append_index,
  )?;

  println!(
    "{} Moved node from [{}] to [{}] ({}) in '{}/{}'",
    "✓".green(),
    from,
    path,
    at,
    namespace,
    resolved_definition
  );
  Ok(())
}

pub(crate) fn rename_definition_declaration(
  snapshot_file: &str,
  snapshot: &Snapshot,
  namespace: &str,
  code: &Cirru,
  old_name: &str,
  new_name: &str,
) -> Result<(Cirru, bool), String> {
  let Cirru::List(items) = code else {
    return Ok((code.clone(), false));
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return Ok((code.clone(), false));
  };
  if is_core_defimpl(snapshot_file, snapshot, namespace, head)? {
    return Ok((code.clone(), false));
  }
  if !head.starts_with("def") {
    return Ok((code.clone(), false));
  }

  let Some(name_node) = items.get(1) else {
    return Err(format!("Definition form `{head}` has no declaration name"));
  };
  let Cirru::Leaf(declared_name) = name_node else {
    return Err(format!("Definition form `{head}` has a non-leaf declaration name"));
  };
  if declared_name.as_ref() != old_name {
    return Err(format!(
      "Definition key `{old_name}` does not match declaration name `{declared_name}`. Repair the mismatch before renaming."
    ));
  }

  let mut next_items = items.clone();
  next_items[1] = Cirru::Leaf(Arc::from(new_name));
  Ok((Cirru::List(next_items), true))
}

pub(super) fn handle_split_def(opts: &EditSplitDefCommand, snapshot_file: &str) -> Result<(), String> {
  let (namespace, definition) = parse_target(&opts.target)?;
  let path = parse_path(&opts.path)?;
  let new_name = opts.new_name.trim();

  if path.is_empty() {
    return Err(
      "Cannot split at the root path: the root IS the definition. Use 'calcit edit def' to create a new definition from scratch."
        .to_string(),
    );
  }
  if new_name.is_empty() {
    return Err("New definition name cannot be empty".to_string());
  }

  let mut snapshot = load_snapshot(snapshot_file)?;
  check_ns_editable(&snapshot, namespace)?;

  let file_data = snapshot
    .files
    .get_mut(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;
  if file_data.defs.contains_key(new_name) {
    return Err(format!(
      "Definition '{new_name}' already exists in namespace '{namespace}'. Choose a different name or remove the existing one first."
    ));
  }

  // Extract the sub-expression at path
  let extracted = navigate_to_path(&file_data.defs[resolved_definition.as_str()].code, &path)?;

  // Replace the path in the original definition with the new name (a leaf)
  let new_ref = Cirru::Leaf(Arc::from(new_name));
  let updated_code = apply_operation_at_path(
    &file_data.defs[resolved_definition.as_str()].code,
    &path,
    TreeOperation::Replace,
    Some(&new_ref),
  )?;

  // Write updated code back to original definition
  file_data
    .defs
    .get_mut(resolved_definition.as_str())
    .expect("resolved definition exists")
    .code = updated_code;

  // Create the new definition with the extracted sub-expression as its body
  let new_entry = CodeEntry::from_code(extracted);
  file_data.defs.insert(new_name.to_string(), new_entry);

  save_snapshot(&snapshot, snapshot_file)?;

  println!(
    "{} Extracted node at [{}] from '{}/{}' → new definition '{}'",
    "✓".green(),
    opts.path,
    namespace,
    resolved_definition.cyan(),
    new_name.cyan()
  );
  if command_guidance_enabled() {
    println!();
    println!("{}", "Next steps:".blue().bold());
    println!("  • Inspect new def:  {} '{}/{}'", "calcit query def".cyan(), namespace, new_name);
    println!(
      "  • Inspect source:   {} '{}/{}'",
      "calcit query def".cyan(),
      namespace,
      resolved_definition
    );
    println!(
      "  • Wrap in defn:     {} '{}/{}' --path '' --code 'quote (defn {} ...)'",
      "calcit tree replace".cyan(),
      namespace,
      new_name,
      new_name
    );
  }
  Ok(())
}

/// Remove a definition from the in-memory Snapshot without saving to disk.
pub(super) fn apply_rm_def_in_memory(snapshot: &mut Snapshot, namespace: &str, definition: &str) -> Result<String, String> {
  check_ns_editable(snapshot, namespace)?;

  let file_data = snapshot
    .files
    .get_mut(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  let resolved_definition =
    resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), false)?.resolved;
  file_data
    .defs
    .remove(resolved_definition.as_str())
    .expect("resolved definition exists");

  Ok(resolved_definition)
}

pub(super) fn handle_rm_def(opts: &EditRmDefCommand, snapshot_file: &str) -> Result<(), String> {
  let (namespace, definition) = parse_target(&opts.target)?;

  let mut snapshot = load_snapshot(snapshot_file)?;
  let resolved_definition = apply_rm_def_in_memory(&mut snapshot, namespace, definition)?;

  save_snapshot(&snapshot, snapshot_file)?;

  println!(
    "{} Deleted definition '{}' from namespace '{}'",
    "✓".green(),
    resolved_definition.cyan(),
    namespace
  );

  Ok(())
}

pub(super) fn check_defimpl_destination(
  snapshot_file: &str,
  before: &Snapshot,
  staged: &Snapshot,
  source_ns: &str,
  target_ns: &str,
  code: &Cirru,
) -> Result<(), String> {
  let Cirru::List(items) = code else { return Ok(()) };
  let Some(Cirru::Leaf(head)) = items.first() else { return Ok(()) };
  if !is_core_defimpl(snapshot_file, before, source_ns, head)? {
    return Ok(());
  }
  let (Some(Cirru::Leaf(receiver)), Some(Cirru::Leaf(trait_name))) = (items.get(1), items.get(2)) else {
    return Err("A core defimpl must name its receiver and trait before it can be moved.".to_owned());
  };

  let source_file = &before.files[source_ns];
  let target_file = &staged.files[target_ns];
  let source_imports = calcit_core::program::extract_import_map(&source_file.ns.code, source_ns)?;
  let target_imports = calcit_core::program::extract_import_map(&target_file.ns.code, target_ns)?;
  let resolve =
    |file: &FileInSnapShot, imports: &_, namespace: &str, symbol: &str| resolve_defimpl_symbol(file, imports, namespace, symbol);
  let receiver_key = resolve(source_file, &source_imports, source_ns, receiver);
  let trait_key = resolve(source_file, &source_imports, source_ns, trait_name);
  if source_ns != target_ns && target_ns != receiver_key.0 && target_ns != trait_key.0 {
    return Err(format!(
      "Cannot move this defimpl to '{target_ns}': its receiver and trait are declared in '{}' and '{}'.",
      receiver_key.0, trait_key.0
    ));
  }
  if !is_core_defimpl(snapshot_file, staged, target_ns, head)? {
    return Err(format!(
      "Cannot change the definition key: '{head}' would no longer resolve to the core defimpl in '{target_ns}'."
    ));
  }

  // Compare source symbols conservatively. A symbol under a local binding or a
  // macro may need qualification before the move if its global binding changes.
  for node in items.iter().skip(1) {
    let expression = calcit_core::data::cirru::code_to_calcit(node, source_ns, "", vec![])?;
    check_defimpl_references(&expression, &|sym| {
      if resolve(source_file, &source_imports, source_ns, sym) != resolve(target_file, &target_imports, target_ns, sym) {
        return Err(format!(
          "Cannot move or rename this defimpl in '{target_ns}': symbol '{sym}' would resolve differently. Qualify the reference before editing."
        ));
      }
      Ok(())
    })?;
  }
  Ok(())
}

fn check_defimpl_references(expression: &calcit_core::Calcit, check: &impl Fn(&str) -> Result<(), String>) -> Result<(), String> {
  match expression {
    calcit_core::Calcit::Symbol { sym, .. } => check(sym),
    calcit_core::Calcit::List(items) => items.traverse_result(&mut |item| check_defimpl_references(item, check)),
    _ => Ok(()),
  }
}

fn resolve_defimpl_symbol(
  file: &FileInSnapShot,
  imports: &std::collections::HashMap<Arc<str>, Arc<calcit_core::program::ImportRule>>,
  namespace: &str,
  symbol: &str,
) -> (String, String) {
  use calcit_core::program::ImportRule;
  if let Some((prefix, name)) = symbol.split_once('/') {
    let owner = match imports.get(prefix).map(AsRef::as_ref) {
      Some(ImportRule::NsAs(target)) => target.as_ref(),
      _ => prefix,
    };
    return (owner.to_owned(), name.to_owned());
  }
  if file.defs.contains_key(symbol) {
    return (namespace.to_owned(), symbol.to_owned());
  }
  match imports.get(symbol).map(AsRef::as_ref) {
    Some(ImportRule::NsReferDef(owner, name)) => (owner.to_string(), name.to_string()),
    Some(ImportRule::NsDefault(module)) => (module.to_string(), "default".to_owned()),
    _ => (calcit_core::calcit::CORE_NS.to_owned(), symbol.to_owned()),
  }
}

pub(super) fn defimpl_edit_baseline(
  snapshot_file: &str,
  snapshot: &Snapshot,
  namespace: &str,
  code: &Cirru,
) -> Result<Option<Snapshot>, String> {
  if let Cirru::List(items) = code
    && let Some(Cirru::Leaf(head)) = items.first()
    && is_core_defimpl(snapshot_file, snapshot, namespace, head)?
  {
    return Ok(Some(snapshot.clone()));
  }
  Ok(None)
}

/// Move or rename a definition in the in-memory Snapshot without saving to disk.
pub(super) fn apply_mv_def_in_memory(
  snapshot: &mut Snapshot,
  snapshot_file: &str,
  source_ns: &str,
  source_def: &str,
  target_ns: &str,
  target_def: &str,
) -> Result<String, String> {
  check_ns_editable(snapshot, source_ns)?;
  check_ns_editable(snapshot, target_ns)?;

  let source_file = snapshot
    .files
    .get(source_ns)
    .ok_or_else(|| format!("Namespace '{source_ns}' not found"))?;
  let resolved_source_def =
    resolve_definition_lookup(source_ns, source_def, source_file.defs.keys().map(|name| name.as_str()), false)?.resolved;
  if source_ns == target_ns && resolved_source_def == target_def {
    return Err("Source and target are identical; nothing to move.".to_string());
  }

  let target_file = snapshot
    .files
    .get(target_ns)
    .ok_or_else(|| format!("Namespace '{target_ns}' not found"))?;
  if target_file.defs.contains_key(target_def) {
    return Err(format!("Definition '{target_def}' already exists in namespace '{target_ns}'"));
  }

  let code = &source_file.defs[resolved_source_def.as_str()].code;
  let before = defimpl_edit_baseline(snapshot_file, snapshot, source_ns, code)?;
  let (renamed_code, _) = rename_definition_declaration(snapshot_file, snapshot, source_ns, code, &resolved_source_def, target_def)?;
  let mut entry = snapshot
    .files
    .get_mut(source_ns)
    .expect("resolved namespace exists")
    .defs
    .remove(resolved_source_def.as_str())
    .expect("resolved definition exists");
  entry.code = renamed_code;
  snapshot
    .files
    .get_mut(target_ns)
    .expect("resolved namespace exists")
    .defs
    .insert(target_def.to_string(), entry);

  if let Some(before) = before {
    check_defimpl_destination(
      snapshot_file,
      &before,
      snapshot,
      source_ns,
      target_ns,
      &snapshot.files[target_ns].defs[target_def].code,
    )?;
  }
  Ok(resolved_source_def)
}

pub(super) fn handle_mv_def(opts: &EditMvDefCommand, snapshot_file: &str) -> Result<(), String> {
  let (source_ns, source_def) = parse_target(&opts.source)?;
  let (target_ns, target_def) = parse_target(&opts.target)?;

  let mut snapshot = load_snapshot(snapshot_file)?;
  let resolved_source_def = apply_mv_def_in_memory(&mut snapshot, snapshot_file, source_ns, source_def, target_ns, target_def)?;
  save_snapshot(&snapshot, snapshot_file)?;

  println!(
    "{} Moved definition '{}' from '{}' to '{}'",
    "✓".green(),
    resolved_source_def.cyan(),
    source_ns.cyan(),
    format!("{target_ns}/{target_def}").cyan()
  );

  Ok(())
}
