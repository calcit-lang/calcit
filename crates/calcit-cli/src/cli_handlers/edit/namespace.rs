use crate::cli_args::{
  EditAddImportCommand, EditAddNsCommand, EditImportsCommand, EditRmImportCommand, EditRmNsCommand, SyntaxInputFormat,
};
use calcit_core::program::validate_import_rules;
use calcit_core::snapshot::{FileInSnapShot, NsEntry};
use cirru_parser::Cirru;
use colored::Colorize;
use std::collections::HashMap;
use std::sync::Arc;

use super::super::common::{decode_mutation_syntax_input, parse_input_to_cirru, read_code_input};
use super::{check_ns_editable, load_snapshot, save_snapshot};

pub(super) fn handle_add_ns(opts: &EditAddNsCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;

  // Check if namespace can be edited (must be under current package)
  check_ns_editable(&snapshot, &opts.namespace)?;

  if snapshot.files.contains_key(&opts.namespace) {
    return Err(format!("Namespace '{}' already exists", opts.namespace));
  }

  // Create ns code
  let ns_code = if let Some(raw) = read_code_input(&opts.file, &opts.code)? {
    let code = decode_mutation_syntax_input(&raw, opts.input_format)?;
    // Validate: if input looks like a `ns` expression, the name inside must match
    if let Cirru::List(ref items) = code
      && let Some(Cirru::Leaf(kw)) = items.first()
      && kw.as_ref() == "ns"
      && let Some(Cirru::Leaf(ns_in_expr)) = items.get(1)
      && ns_in_expr.as_ref() != opts.namespace.as_str()
    {
      return Err(format!(
        "Namespace name mismatch: positional argument is '{}' but ns expression contains '{}'. They must be identical.",
        opts.namespace, ns_in_expr
      ));
    }
    code
  } else {
    // Default minimal ns declaration: (ns namespace-name)
    Cirru::List(vec![Cirru::Leaf(Arc::from("ns")), Cirru::Leaf(Arc::from(opts.namespace.as_str()))])
  };

  let file_entry = FileInSnapShot {
    ns: NsEntry {
      doc: String::new(),
      code: ns_code,
    },
    defs: HashMap::new(),
  };

  snapshot.files.insert(opts.namespace.clone(), file_entry);

  save_snapshot(&snapshot, snapshot_file)?;

  println!("{} Created namespace '{}'", "✓".green(), opts.namespace.cyan());

  Ok(())
}

pub(super) fn handle_rm_ns(opts: &EditRmNsCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;

  // Check if namespace can be edited
  check_ns_editable(&snapshot, &opts.namespace)?;

  if snapshot.files.remove(&opts.namespace).is_none() {
    return Err(format!("Namespace '{}' not found", opts.namespace));
  }

  save_snapshot(&snapshot, snapshot_file)?;

  println!("{} Deleted namespace '{}'", "✓".green(), opts.namespace.cyan());

  Ok(())
}

pub(super) fn handle_imports(opts: &EditImportsCommand, snapshot_file: &str) -> Result<(), String> {
  let raw = read_code_input(&opts.file, &opts.code)?.ok_or("Imports input required: use --file, --code, or pipe via stdin")?;

  let mut snapshot = load_snapshot(snapshot_file)?;

  // Check if namespace can be edited
  check_ns_editable(&snapshot, &opts.namespace)?;

  let file_data = snapshot
    .files
    .get_mut(&opts.namespace)
    .ok_or_else(|| format!("Namespace '{}' not found", opts.namespace))?;

  // Build new ns code with imports.
  // Always use build_ns_code to produce the correct nested structure:
  //   ["ns", "namespace", [":require", rule1, rule2, ...]]
  let ns_name = &opts.namespace;
  let rules = parse_import_rules_input(&raw, opts.input_format)?;

  for warning in validate_import_rules(&rules)? {
    eprintln!("{} in namespace '{}': {warning}", "Warning:".yellow(), opts.namespace);
  }

  // Extract old imports for comparison
  let old_imports = extract_require_list(&file_data.ns.code);

  file_data.ns.code = build_ns_code(ns_name, &rules);

  // Extract new imports
  let new_imports = extract_require_list(&file_data.ns.code);

  save_snapshot(&snapshot, snapshot_file)?;

  // Show what changed
  println!("{} Updated imports for namespace '{}'", "✓".green(), opts.namespace.cyan());

  // Show removed imports
  let removed: Vec<_> = old_imports.iter().filter(|old| !new_imports.contains(old)).collect();
  if !removed.is_empty() {
    println!("  {} Removed:", "-".red());
    for import in removed {
      println!("    {}", import.dimmed());
    }
  }

  // Show added imports
  let added: Vec<_> = new_imports.iter().filter(|new| !old_imports.contains(new)).collect();
  let mut added_namespaces = Vec::new();
  if !added.is_empty() {
    println!("  {} Added:", "+".green());
    for import in &added {
      println!("    {import}");
      // Extract namespace from import (first token before :refer or :as)
      if let Some(first_token) = import.split_whitespace().next() {
        let ns = first_token.strip_prefix('(').unwrap_or(first_token);
        added_namespaces.push(ns.to_owned());
      }
    }
  }

  // Show unchanged count if there are any
  let unchanged_count = old_imports.iter().filter(|old| new_imports.contains(old)).count();
  if unchanged_count > 0 {
    println!("  {} {} unchanged", "·".dimmed(), format!("{unchanged_count}").dimmed());
  }

  // Show detailed tips for newly added imports
  if !added.is_empty() {
    println!();
    println!("{}", "Usage tips for new imports:".dimmed());

    // Parse each added import string to provide tips
    for added_str in &added {
      // Parse the import string back to Cirru to analyze it
      if let Ok(parsed) = cirru_parser::parse(added_str)
        && let Some(rule) = parsed.first()
        && let Some(source_ns) = get_require_source_ns(rule)
      {
        print_import_usage_tips(rule, &source_ns);
      }
    }
  }

  Ok(())
}

fn import_rules_from_json(value: &serde_json::Value) -> Result<Vec<Cirru>, String> {
  use super::super::common::json_value_to_cirru;

  let serde_json::Value::Array(elems) = value else {
    return Err("Imports must be a Cirru EDN list or JSON array of import rules.".to_string());
  };
  if elems.is_empty() {
    return Ok(vec![]);
  }

  // Detect: array-of-arrays => multiple rules; array-of-strings => single flat rule.
  if elems.first().is_some_and(serde_json::Value::is_array) {
    return elems.iter().map(json_value_to_cirru).collect::<Result<Vec<_>, _>>();
  }

  // Guard: user may have accidentally included ':require' prefix.
  if let Some(serde_json::Value::String(first_str)) = elems.first()
    && first_str == ":require"
  {
    return Err(
      "Do not include ':require' as a prefix in the imports input. \
       Pass rules directly, e.g. --code 'src-ns :refer $ sym' or use --file for multiple rules."
        .to_string(),
    );
  }
  Ok(vec![json_value_to_cirru(value)?])
}

/// Validate one decoded imports-vector syntax node and return its rule expressions.
fn import_rules_from_syntax_node(node: &Cirru, selected_format: SyntaxInputFormat) -> Result<Vec<Cirru>, String> {
  let Cirru::List(items) = node else {
    return Err(format!(
      "Imports input format `{selected_format}` expected an imports vector node headed by `[]`, received a leaf."
    ));
  };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if &**head == "[]") {
    return Err(format!(
      "Imports input format `{selected_format}` expected an imports vector node headed by `[]`."
    ));
  }

  items
    .iter()
    .skip(1)
    .enumerate()
    .map(|(index, rule)| {
      if !matches!(rule, Cirru::List(_)) {
        return Err(format!("Import rule {} inside the `[]` node must be an expression.", index + 1));
      }
      Ok(rule.clone())
    })
    .collect()
}

/// Decode bulk imports through the explicit syntax contract or the legacy auto-compatible path.
pub(super) fn parse_import_rules_input(raw: &str, requested_format: SyntaxInputFormat) -> Result<Vec<Cirru>, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(
      "Imports input is empty. Provide one imports vector node as quoted Cirru or JSON AST; use --input-format to select the transport."
        .to_string(),
    );
  }

  if requested_format != SyntaxInputFormat::Auto {
    let node = super::super::common::decode_mutation_syntax_input(trimmed, requested_format)?;
    return import_rules_from_syntax_node(&node, requested_format);
  }

  if trimmed.starts_with('[') {
    let value = serde_json::from_str(trimmed).map_err(|error| format!("Failed to parse imports JSON: {error}"))?;
    return import_rules_from_json(&value);
  }
  let cirru_node = parse_input_to_cirru(trimmed)?;
  import_rules_from_syntax_node(&cirru_node, SyntaxInputFormat::Cirru)
}

/// Extract formatted import list from ns code for comparison
pub(super) fn extract_require_list(ns_code: &Cirru) -> Vec<String> {
  let mut imports = Vec::new();

  if let Cirru::List(items) = ns_code {
    let mut in_require = false;
    for item in items {
      if let Cirru::Leaf(s) = item
        && s.as_ref() == ":require"
      {
        in_require = true;
        continue;
      }
      if in_require {
        // Format each import as one-liner
        if let Ok(formatted) = item.format_one_liner() {
          imports.push(formatted);
        }
      }
    }
  }

  imports
}

/// Extract the source namespace from a require rule
/// Accept the same optional legacy `[]` prefix as the program import parser.
fn get_require_source_ns(rule: &Cirru) -> Option<String> {
  match rule {
    Cirru::List(items) => {
      let items = match items.first() {
        Some(head) if head.eq_leaf("[]") => &items[1..],
        _ => items.as_slice(),
      };
      match items.first() {
        Some(Cirru::Leaf(source)) => Some(source.to_string()),
        _ => None,
      }
    }
    _ => None,
  }
}

/// Extract existing require rules from ns code
/// Handles structure: ["ns", "namespace", [":require", rule1, rule2, ...]]
pub(crate) fn extract_require_rules(ns_code: &Cirru) -> Vec<Cirru> {
  let mut rules = vec![];
  if let Cirru::List(items) = ns_code {
    for item in items.iter().skip(2) {
      // skip "ns" and namespace name
      if let Cirru::List(inner) = item
        && let Some(Cirru::Leaf(first)) = inner.first()
        && first.as_ref() == ":require"
      {
        // Found [:require rule1 rule2 ...]
        rules.extend(inner.iter().skip(1).cloned());
        break;
      }
    }
  }
  rules
}

/// Build ns code from namespace name and require rules
/// Produces structure: ["ns", "namespace", [":require", rule1, rule2, ...]]
pub(super) fn build_ns_code(ns_name: &str, rules: &[Cirru]) -> Cirru {
  let mut items = vec![Cirru::Leaf(Arc::from("ns")), Cirru::Leaf(Arc::from(ns_name))];

  if !rules.is_empty() {
    let mut require_list = vec![Cirru::Leaf(Arc::from(":require"))];
    require_list.extend(rules.iter().cloned());
    items.push(Cirru::List(require_list));
  }

  Cirru::List(items)
}

pub(super) fn handle_add_import(opts: &EditAddImportCommand, snapshot_file: &str) -> Result<(), String> {
  let raw = read_code_input(&opts.file, &opts.code)?.ok_or("Import rule input required: use --file, --code, or pipe via stdin")?;

  let new_rule = decode_mutation_syntax_input(&raw, opts.input_format)?;

  let _ = validate_import_rules(std::slice::from_ref(&new_rule))?;

  // Validate that the rule has a source namespace
  let new_source_ns =
    get_require_source_ns(&new_rule).ok_or("Invalid require rule: first element must be a namespace name (e.g. 'calcit.core')")?;

  let mut snapshot = load_snapshot(snapshot_file)?;

  // Check if namespace can be edited
  check_ns_editable(&snapshot, &opts.namespace)?;

  let file_data = snapshot
    .files
    .get_mut(&opts.namespace)
    .ok_or_else(|| format!("Namespace '{}' not found", opts.namespace))?;

  // Extract existing rules
  let mut rules = extract_require_rules(&file_data.ns.code);

  // Check if rule for this source namespace already exists
  let existing_idx = rules
    .iter()
    .position(|r| get_require_source_ns(r).as_deref() == Some(&new_source_ns));

  let replaced = if let Some(idx) = existing_idx {
    if opts.overwrite {
      rules[idx] = new_rule.clone();
      true
    } else {
      return Err(format!(
        "Require rule for '{}' already exists in namespace '{}'. Use --overwrite to replace.",
        new_source_ns, opts.namespace
      ));
    }
  } else {
    rules.push(new_rule.clone());
    false
  };

  for warning in validate_import_rules(&rules)? {
    eprintln!("{} in namespace '{}': {warning}", "Warning:".yellow(), opts.namespace);
  }

  if replaced {
    println!(
      "{} Replaced require rule for '{}' in namespace '{}'",
      "✓".green(),
      new_source_ns.cyan(),
      opts.namespace
    );
  } else {
    println!(
      "{} Added require rule for '{}' in namespace '{}'",
      "✓".green(),
      new_source_ns.cyan(),
      opts.namespace
    );
  }

  // Rebuild ns code
  file_data.ns.code = build_ns_code(&opts.namespace, &rules);

  save_snapshot(&snapshot, snapshot_file)?;

  // Show usage tips based on import type
  print_import_usage_tips(&new_rule, &new_source_ns);

  Ok(())
}

pub(super) fn handle_rm_import(opts: &EditRmImportCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;

  // Check if namespace can be edited
  check_ns_editable(&snapshot, &opts.namespace)?;

  let file_data = snapshot
    .files
    .get_mut(&opts.namespace)
    .ok_or_else(|| format!("Namespace '{}' not found", opts.namespace))?;

  // Extract existing rules
  let mut rules = extract_require_rules(&file_data.ns.code);

  // Find and remove the rule for the specified source namespace
  let original_len = rules.len();
  rules.retain(|r| get_require_source_ns(r).as_deref() != Some(&opts.source_ns));

  if rules.len() == original_len {
    return Err(format!(
      "No require rule found for '{}' in namespace '{}'",
      opts.source_ns, opts.namespace
    ));
  }

  // Rebuild ns code
  file_data.ns.code = build_ns_code(&opts.namespace, &rules);

  save_snapshot(&snapshot, snapshot_file)?;

  println!(
    "{} Removed require rule for '{}' from namespace '{}'",
    "✓".green(),
    opts.source_ns.cyan(),
    opts.namespace
  );

  Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════

fn print_import_usage_tips(rule: &Cirru, source_ns: &str) {
  // Analyze the import rule to determine its type
  if let Cirru::List(items) = rule {
    let mut import_type = None;
    let mut symbols = Vec::new();
    let mut alias = None;

    // Parse the import rule: (namespace :refer [symbols...]) or (namespace :as alias) or (namespace :default symbol)
    let mut i = 1; // Skip the namespace (first element)
    while i < items.len() {
      if let Cirru::Leaf(tag) = &items[i] {
        match tag.as_ref() {
          ":refer" => {
            import_type = Some("refer");
            // Next item should be a list of symbols or a single symbol
            if i + 1 < items.len() {
              match &items[i + 1] {
                Cirru::List(syms) => {
                  for sym in syms {
                    if let Cirru::Leaf(s) = sym {
                      symbols.push(s.to_string());
                    }
                  }
                }
                Cirru::Leaf(s) => symbols.push(s.to_string()),
              }
            }
            break;
          }
          ":as" => {
            import_type = Some("as");
            if i + 1 < items.len()
              && let Cirru::Leaf(a) = &items[i + 1]
            {
              alias = Some(a.to_string());
            }
            break;
          }
          ":default" => {
            import_type = Some("default");
            if i + 1 < items.len()
              && let Cirru::Leaf(s) = &items[i + 1]
            {
              symbols.push(s.to_string());
            }
            break;
          }
          _ => {}
        }
      }
      i += 1;
    }

    // Print tips based on import type
    println!();
    println!("{}", "Usage tips:".dimmed());

    match import_type {
      Some("refer") => {
        if symbols.is_empty() {
          println!(
            "  {} Use imported symbols directly: {}",
            "·".dimmed(),
            "(symbol-name ...)".to_string().cyan()
          );
        } else {
          println!("  {} Use imported symbols directly:", "·".dimmed());
          for symbol in symbols.iter().take(3) {
            println!("    {}", format!("({symbol} ...)").cyan());
          }
          if symbols.len() > 3 {
            println!("    {}", format!("... and {} more", symbols.len() - 3).dimmed());
          }
        }
      }
      Some("as") => {
        if let Some(a) = alias {
          println!("  {} Use with alias: {}", "·".dimmed(), format!("({a}/symbol-name ...)").cyan());
          println!(
            "  {} List definitions: {}",
            "·".dimmed(),
            format!("calcit query defs {source_ns}").cyan()
          );
        }
      }
      Some("default") => {
        if !symbols.is_empty() {
          println!(
            "  {} Default import available as: {}",
            "·".dimmed(),
            format!("({} ...)", symbols[0]).cyan()
          );
        }
      }
      None => {
        // Plain import without :refer/:as/:default
        println!(
          "  {} Use with full namespace: {}",
          "·".dimmed(),
          format!("({source_ns}/symbol-name ...)").cyan()
        );
        println!(
          "  {} List definitions: {}",
          "·".dimmed(),
          format!("calcit query defs {source_ns}").cyan()
        );
      }
      _ => {
        // Unknown import type
        println!(
          "  {} Use with full namespace: {}",
          "·".dimmed(),
          format!("({source_ns}/symbol-name ...)").cyan()
        );
      }
    }
  }
}
