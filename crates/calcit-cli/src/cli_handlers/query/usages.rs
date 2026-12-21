//! Symbol finding, fuzzy lookup, and definition usage analysis for `calcit query`.

use super::schema::query_schema_cirru;
use super::{
  DETAILED_RESULTS_WINDOW, detailed_window, in_detail_window, load_snapshot, print_detail_window_hint, truncate_chars_with_dots,
};
use crate::cli_handlers::common::{emit_cli_output, format_path, print_cli_warning_block, resolve_definition_lookup};
use crate::cli_handlers::edit::navigate_to_path;
use crate::cli_handlers::fix::{SOURCE_SCOPE_HEADS, source_reference_paths};
use crate::cli_handlers::stdout::cli_println as println;
use crate::cli_handlers::tips::command_guidance_enabled;
use calcit_core::calcit::CalcitSyntax;
use calcit_core::program;
use calcit_core::snapshot;
use cirru_parser::Cirru;
use colored::Colorize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

/// Type alias for reference results: (namespace, definition, context, coordinate-path, source-label)
pub(super) type RefResults = Vec<(String, String, String, Vec<Vec<usize>>, &'static str)>;

/// Find symbol across all namespaces
pub(super) fn handle_find(
  input_path: &str,
  symbol: &str,
  include_deps: bool,
  detail_offset: usize,
  entry: Option<&str>,
) -> Result<(), String> {
  let snapshot = load_snapshot(input_path, entry)?;

  let mut found_definitions: Vec<(String, String)> = vec![];
  let mut found_references: RefResults = vec![]; // (ns, def, context, coords, source)

  for (ns_name, file_data) in &snapshot.files {
    let is_core = ns_name.starts_with("calcit.") || ns_name.starts_with("calcit-test.");

    // Always search for definitions in all namespaces (including core)
    if file_data.defs.contains_key(symbol) {
      found_definitions.push((ns_name.clone(), symbol.to_string()));
    }

    // Search for references only in project namespaces (unless --deps)
    if !include_deps && is_core {
      continue;
    }

    // Search for references in all definitions
    for (def_name, code_entry) in &file_data.defs {
      if find_symbol_in_cirru(&code_entry.code, symbol) {
        let coords = find_symbol_coords(&code_entry.code, symbol);
        found_references.push((
          ns_name.clone(),
          def_name.clone(),
          get_symbol_context_cirru(&code_entry.code, symbol),
          coords,
          "code",
        ));
      }

      if let Ok(Some(schema)) = query_schema_cirru(code_entry.schema.as_ref(), false)
        && find_symbol_in_cirru(&schema, symbol)
      {
        let coords = find_symbol_coords(&schema, symbol);
        found_references.push((
          ns_name.clone(),
          def_name.clone(),
          get_symbol_context_cirru(&schema, symbol),
          coords,
          "schema",
        ));
      }
    }
  }

  // Print summary
  println!(
    "{} {} definition(s), {} reference(s)\n",
    "Matches:".bold(),
    found_definitions.len(),
    found_references.len().saturating_sub(found_definitions.len())
  );

  // Print definitions
  if !found_definitions.is_empty() {
    println!("{}", "Defined in:".bold().green());
    print_detail_window_hint(found_definitions.len(), detail_offset, "definitions");
    for (idx, (ns, def)) in found_definitions.iter().enumerate() {
      if in_detail_window(idx, found_definitions.len(), detail_offset) {
        println!("  {}/{}", ns.cyan(), def.green());
      } else {
        println!("  ⋯ {}/{}", ns.dimmed(), def.dimmed());
      }
    }
    println!();
  }

  // Print references (excluding the definition itself)
  let references: Vec<_> = found_references
    .iter()
    .filter(|(ns, def, _, _, _)| !found_definitions.iter().any(|(dns, ddef)| dns == ns && ddef == def))
    .collect();

  if !references.is_empty() {
    println!("{}", "Referenced in:".bold());
    print_detail_window_hint(references.len(), detail_offset, "references");
    for (idx, (ns, def, context, coords, source)) in references.iter().enumerate() {
      if !in_detail_window(idx, references.len(), detail_offset) {
        println!(
          "  ⋯ {}/{} [{}] ({} path{})",
          ns.dimmed(),
          def.dimmed(),
          source.dimmed(),
          coords.len(),
          if coords.len() == 1 { "" } else { "s" }
        );
        continue;
      }

      // Show main line
      if !context.is_empty() {
        println!("  {}/{} [{}]  {}", ns.cyan(), def, source.dimmed(), context.dimmed());
      } else {
        println!("  {}/{} [{}]", ns.cyan(), def, source.dimmed());
      }

      // Show coordinates on one line with "and" separator
      if !coords.is_empty() {
        let coords_parts: Vec<String> = coords
          .iter()
          .map(|path| {
            let coord_str = format_path(path);
            format!("[{coord_str}]")
          })
          .collect();
        println!("    {}", format!("at {}", coords_parts.join(" and ")).dimmed());
      }
    }
  }

  if found_definitions.is_empty() && references.is_empty() {
    println!("{}", "No matches found.".yellow());
  }

  Ok(())
}

pub(super) fn collect_usages_from_snapshot(
  snapshot: &snapshot::Snapshot,
  target_ns: &str,
  target_def: &str,
  include_deps: bool,
) -> Result<RefResults, String> {
  let mut usages: RefResults = vec![]; // (ns, def, context, coords, source)

  for (ns_name, file_data) in &snapshot.files {
    if !include_deps && (ns_name.starts_with("calcit.") || ns_name.starts_with("calcit-test.")) {
      continue;
    }

    let defines_target_name = ns_name != target_ns && file_data.defs.contains_key(target_def);
    let symbols = target_reference_symbols(ns_name, &file_data.ns.code, defines_target_name, target_ns, target_def)?;
    let mut core_heads = BTreeMap::new();
    for head in SOURCE_SCOPE_HEADS {
      let mut spellings = target_reference_symbols(
        ns_name,
        &file_data.ns.code,
        file_data.defs.contains_key(*head),
        calcit_core::calcit::CORE_NS,
        head,
      )?;
      // Intrinsic syntax precedes module imports/defs, but not locals.
      if CalcitSyntax::is_valid(head) {
        spellings.push((*head).to_owned());
      }
      for spelling in spellings {
        core_heads.insert(spelling, (*head).to_owned());
      }
    }

    for (def_name, code_entry) in &file_data.defs {
      if ns_name == target_ns && def_name == target_def {
        continue;
      }

      if let Some((context, coords)) = find_reference_symbols(&code_entry.code, &symbols, Some(&core_heads)) {
        usages.push((ns_name.clone(), def_name.clone(), context, coords, "code"));
      }

      for test in &code_entry.tests {
        if let Some((expression, coords)) = find_reference_symbols(&test.code, &symbols, Some(&core_heads)) {
          let context = if expression.is_empty() {
            format!("#{}", test.name)
          } else {
            format!("#{}  {expression}", test.name)
          };
          usages.push((ns_name.clone(), def_name.clone(), context, coords, "tests"));
        }
      }

      if let Ok(Some(schema)) = query_schema_cirru(code_entry.schema.as_ref(), false)
        && let Some((context, coords)) = find_reference_symbols(&strip_schema_quotes(&schema), &symbols, None)
      {
        usages.push((ns_name.clone(), def_name.clone(), context, coords, "schema"));
      }
    }
  }

  usages.sort_by(|left, right| (&left.0, &left.1, left.4).cmp(&(&right.0, &right.1, right.4)));
  Ok(usages)
}

/// Find usages of a specific definition
pub(super) fn handle_usages(
  input_path: &str,
  target_ns: &str,
  target_def: &str,
  include_deps: bool,
  detail_offset: usize,
  entry: Option<&str>,
) -> Result<(), String> {
  let snapshot = load_snapshot(input_path, entry)?;

  let target_file = snapshot
    .files
    .get(target_ns)
    .ok_or_else(|| format!("Namespace '{target_ns}' not found"))?;
  let lookup = resolve_definition_lookup(target_ns, target_def, target_file.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_target_def = lookup.resolved;

  let _ = target_file
    .defs
    .get(resolved_target_def.as_str())
    .expect("resolved definition exists");

  let usages = collect_usages_from_snapshot(&snapshot, target_ns, &resolved_target_def, include_deps)?;

  let mut out = String::new();
  let _ = writeln!(&mut out, "{} {}", "Usages:".bold(), usages.len());
  let _ = writeln!(
    &mut out,
    "{}",
    "Source-reference candidates: unexpanded macros can introduce bindings or references; zero usages is not proof of non-use."
      .dimmed()
  );

  if usages.is_empty() {
    let _ = writeln!(
      &mut out,
      "\n{}",
      "No usages found. This definition may be unused or only called externally.".yellow()
    );
  } else {
    let _ = writeln!(&mut out);
    if usages.len() > DETAILED_RESULTS_WINDOW {
      let (start, end) = detailed_window(detail_offset, usages.len());
      let _ = writeln!(
        &mut out,
        "{}",
        format!("Detail window for usages: [{start}, {end}) (detail-offset={detail_offset}), other entries are compressed.").dimmed()
      );
    }
    for (idx, (ns, def, context, coords, source)) in usages.iter().enumerate() {
      if !in_detail_window(idx, usages.len(), detail_offset) {
        let _ = writeln!(
          &mut out,
          "  ⋯ {}/{} [{}] ({} path{})",
          ns.dimmed(),
          def.dimmed(),
          source.dimmed(),
          coords.len(),
          if coords.len() == 1 { "" } else { "s" }
        );
        continue;
      }

      if !context.is_empty() {
        let _ = writeln!(
          &mut out,
          "  {}/{} [{}]  {}",
          ns.cyan(),
          def.green(),
          source.dimmed(),
          context.dimmed()
        );
      } else {
        let _ = writeln!(&mut out, "  {}/{} [{}]", ns.cyan(), def.green(), source.dimmed());
      }

      if !coords.is_empty() {
        let coords_parts: Vec<String> = coords
          .iter()
          .map(|path| {
            let coord_str = format_path(path);
            format!("[{coord_str}]")
          })
          .collect();
        let _ = writeln!(&mut out, "    {}", format!("at {}", coords_parts.join(" and ")).dimmed());
      }
    }
  }

  if !usages.is_empty() && command_guidance_enabled() {
    let _ = writeln!(
      &mut out,
      "\n{}",
      "Tip: Modifying this definition may affect the above locations.".dimmed()
    );
  }

  emit_cli_output(&out, render_to_stderr);
  Ok(())
}

// Helper: find all coordinates where symbol appears in Cirru tree
fn find_symbol_coords(code: &Cirru, symbol: &str) -> Vec<Vec<usize>> {
  fn search_recursive(node: &Cirru, symbol: &str, current_path: &[usize], results: &mut Vec<Vec<usize>>) {
    match node {
      Cirru::Leaf(s) if s.as_ref() == symbol => {
        results.push(current_path.to_vec());
      }
      Cirru::List(items) => {
        for (i, item) in items.iter().enumerate() {
          let mut new_path = current_path.to_vec();
          new_path.push(i);
          search_recursive(item, symbol, &new_path, results);
        }
      }
      _ => {}
    }
  }

  let mut results = Vec::new();
  search_recursive(code, symbol, &[], &mut results);
  results
}

// Helper: recursively search for symbol in Cirru tree
fn find_symbol_in_cirru(code: &Cirru, symbol: &str) -> bool {
  match code {
    Cirru::Leaf(s) => s.as_ref() == symbol,
    Cirru::List(items) => items.iter().any(|item| find_symbol_in_cirru(item, symbol)),
  }
}

// Helper: get context around symbol usage in Cirru format (compact)
// Returns the smallest expression containing the symbol
fn get_symbol_context_cirru(code: &Cirru, symbol: &str) -> String {
  fn find_smallest_containing(node: &Cirru, symbol: &str) -> Option<Cirru> {
    match node {
      Cirru::Leaf(s) if s.as_ref() == symbol => Some(node.clone()),
      Cirru::List(items) => {
        for item in items {
          if let Some(found) = find_smallest_containing(item, symbol) {
            if matches!(found, Cirru::Leaf(_)) {
              return Some(node.clone());
            }
            return Some(found);
          }
        }
        None
      }
      _ => None,
    }
  }

  if let Some(context_node) = find_smallest_containing(code, symbol) {
    let cirru_str = context_node.format_one_liner().unwrap_or_default();
    let trimmed = cirru_str.trim();
    return truncate_chars_with_dots(trimmed, 50);
  }
  String::new()
}

/// Spellings that name `target_ns/target_def` inside `ns_name`, following the `:require` rules
/// (a later rule rebinds an earlier one):
/// - the fully qualified name, unless the caller binds `target_ns` itself as an alias of another namespace;
/// - `alias/def` for every `:as` alias of the target namespace;
/// - the bare name inside the target namespace, when it is `:refer`-ed from the target namespace,
///   or for `calcit.core` when no import rule or local definition (`defines_target_name`) rebinds it.
pub(crate) fn target_reference_symbols(
  ns_name: &str,
  ns_code: &Cirru,
  defines_target_name: bool,
  target_ns: &str,
  target_def: &str,
) -> Result<Vec<String>, String> {
  let mut bindings: BTreeMap<Arc<str>, Arc<program::ImportRule>> = BTreeMap::new();
  for (index, rule) in crate::cli_handlers::edit::extract_require_rules(ns_code).into_iter().enumerate() {
    let pairs =
      program::extract_import_rule(&rule).map_err(|error| format!("in namespace '{ns_name}' import rule {}: {error}", index + 1))?;
    bindings.extend(pairs);
  }
  let mut symbols = vec![];
  let qualified_is_rebound = bindings
    .get(target_ns)
    .is_some_and(|rule| !matches!(rule.as_ref(), program::ImportRule::NsAs(source) if source.as_ref() == target_ns));
  if !qualified_is_rebound {
    symbols.push(format!("{target_ns}/{target_def}"));
  }
  for (binding, rule) in &bindings {
    if let program::ImportRule::NsAs(source) = rule.as_ref()
      && source.as_ref() == target_ns
    {
      symbols.push(format!("{binding}/{target_def}"));
    }
  }
  let bare_refers_target = if ns_name == target_ns {
    true
  } else if let Some(rule) = bindings.get(target_def) {
    matches!(rule.as_ref(), program::ImportRule::NsReferDef(source, def) if source.as_ref() == target_ns && def.as_ref() == target_def)
  } else {
    target_ns == calcit_core::calcit::CORE_NS && !defines_target_name
  };
  if bare_refers_target {
    symbols.push(target_def.to_owned());
  }
  symbols.sort();
  symbols.dedup();
  Ok(symbols)
}

/// Schema leaves name types as quoted symbols (`'Story`, `'schema/Story`); compare them unquoted.
fn strip_schema_quotes(code: &Cirru) -> Cirru {
  match code {
    Cirru::Leaf(s) => match s.strip_prefix('\'') {
      Some(name) if !name.is_empty() => Cirru::Leaf(Arc::from(name)),
      _ => code.clone(),
    },
    Cirru::List(items) => Cirru::List(items.iter().map(strip_schema_quotes).collect()),
  }
}

/// Locate namespace-resolved spellings, using the shared lexical walker for
/// executable source and plain leaves for the separately parsed schema tree.
pub(super) fn find_reference_symbols(
  code: &Cirru,
  symbols: &[String],
  core_heads: Option<&BTreeMap<String, String>>,
) -> Option<(String, Vec<Vec<usize>>)> {
  let mut coords = vec![];
  for symbol in symbols {
    let found = match core_heads {
      Some(heads) => source_reference_paths(code, symbol, heads),
      None => find_symbol_coords(code, symbol),
    };
    coords.extend(found);
  }
  coords.sort();
  coords.dedup();
  let first = coords.first()?;
  let parent = first.get(..first.len().saturating_sub(1)).unwrap_or_default();
  let node = navigate_to_path(code, parent).unwrap_or_else(|_| code.clone());
  let text = node.format_one_liner().unwrap_or_default();
  Some((truncate_chars_with_dots(text.trim(), 50), coords))
}

/// Fuzzy search for namespace/definition by pattern
/// Searches for `<pattern>` in qualified names like `namespace/definition`
pub(super) fn handle_fuzzy_search(
  input_path: &str,
  pattern: &str,
  include_deps: bool,
  limit: usize,
  detail_offset: usize,
  entry: Option<&str>,
) -> Result<(), String> {
  let snapshot = load_snapshot(input_path, entry)?;

  let pattern_lower = pattern.to_lowercase();
  let mut results: Vec<(String, String, bool)> = Vec::new(); // (namespace, def, is_core)

  // Search in all files
  for (ns_name, file_data) in &snapshot.files {
    // Mark core namespaces as "dep" for display
    let is_core = ns_name.starts_with("calcit.") || ns_name.starts_with("calcit-test.");

    // Skip core namespaces unless deps is requested
    if !include_deps && is_core {
      continue;
    }

    for def_name in file_data.defs.keys() {
      let qualified = format!("{ns_name}/{def_name}");
      let qualified_lower = qualified.to_lowercase();

      // Fuzzy match: check if pattern appears in qualified name
      if fuzzy_match(&qualified_lower, &pattern_lower) {
        results.push((ns_name.clone(), def_name.clone(), is_core));
      }
    }
  }

  // Sort results by relevance (exact prefix match first, then alphabetically)
  results.sort_by(|(ns_a, def_a, _), (ns_b, def_b, _)| {
    let qualified_a = format!("{ns_a}/{def_a}").to_lowercase();
    let qualified_b = format!("{ns_b}/{def_b}").to_lowercase();

    // Prioritize exact prefix matches
    let a_prefix = qualified_a.starts_with(&pattern_lower);
    let b_prefix = qualified_b.starts_with(&pattern_lower);

    match (a_prefix, b_prefix) {
      (true, false) => std::cmp::Ordering::Less,
      (false, true) => std::cmp::Ordering::Greater,
      _ => qualified_a.cmp(&qualified_b),
    }
  });

  // Limit results
  let total = results.len();
  let displayed: Vec<_> = results.into_iter().take(limit).collect();

  println!("{} {} results", "Search:".bold(), total);

  if displayed.is_empty() {
    println!("  {}", "No matches found".dimmed());
    if command_guidance_enabled() {
      println!(
        "\n{}",
        "Tip: Try a broader pattern, or add --deps to include core namespaces.".dimmed()
      );
    }
    return Ok(());
  }

  print_detail_window_hint(displayed.len(), detail_offset, "search results");

  for (idx, (ns, def, is_core)) in displayed.iter().enumerate() {
    if !in_detail_window(idx, displayed.len(), detail_offset) {
      println!("  ⋯ {}/{}", ns.dimmed(), def.dimmed());
      continue;
    }

    let qualified = format!("{}/{}", ns.cyan(), def.green());
    if *is_core {
      println!("  {} {}", qualified, "(core)".dimmed());
    } else {
      println!("  {qualified}");
    }
  }

  if total > limit {
    println!("  ⋯ {} more results...", total - limit);
  }

  if command_guidance_enabled() {
    println!("\n{}", "Tip: Use `query def <ns/def>` to view definition content.".dimmed());
  }

  Ok(())
}

/// Simple fuzzy matching: check if all characters of pattern appear in order in text
pub(super) fn fuzzy_match(text: &str, pattern: &str) -> bool {
  // Support multiple match styles:
  // 1. Substring match: "map" matches "hash-map"
  // 2. Character sequence match: "hm" matches "hash-map"

  // First try substring match (fast path)
  if text.contains(pattern) {
    return true;
  }

  // Then try character sequence match
  let mut text_chars = text.chars().peekable();
  for pattern_char in pattern.chars() {
    loop {
      match text_chars.next() {
        Some(c) if c == pattern_char => break,
        Some(_) => continue,
        None => return false,
      }
    }
  }
  true
}
