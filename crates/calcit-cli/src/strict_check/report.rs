use std::collections::BTreeMap;

use calcit_core::program;

use super::types::{
  CheckData, CompactCheckData, CompactCheckDiagnostic, CompactDefinitionResult, DefinitionResult, RootCauseGroup, RootCauseLocation,
  SchemaContextEntry,
};

fn print_root_cause_groups(groups: &[RootCauseGroup]) {
  if groups.is_empty() {
    return;
  }
  println!("\n## Root cause groups\n");
  for group in groups {
    let code = group.code.as_deref().unwrap_or("unclassified");
    let message = condense_compact_text(&group.message);
    let locations = group
      .locations
      .iter()
      .map(|loc| {
        if loc.path.is_empty() {
          format!("`{}`", loc.definition)
        } else {
          format!("`{}`@{}", loc.definition, format_path(&loc.path))
        }
      })
      .collect::<Vec<_>>()
      .join(", ");
    let mut line = if message.is_empty() {
      format!("- `{code}` ({}x) — {locations}", group.count)
    } else {
      format!("- `{code}` ({}x): {message} — {locations}", group.count)
    };
    if let Some(hint) = group.hint.as_deref().map(condense_compact_text).filter(|text| !text.is_empty()) {
      line.push_str(&format!(" (hint: {hint})"));
    }
    println!("{line}");
  }
}

pub(super) fn render_diagnostic_snippet(definition: &str, path: &[u16]) -> Option<String> {
  if path.is_empty() {
    return None;
  }
  let (ns, def) = definition.split_once('/')?;
  let code = program::lookup_def_cirru(ns, def)?;
  calcit_core::data::cirru_snippet::render_cirru_coord_snippet(&code, path)
}

fn print_schemas_section(schemas: &[SchemaContextEntry]) {
  if schemas.is_empty() {
    return;
  }
  println!("\n## Schemas\n");
  for entry in schemas {
    println!("- `{}`: `{}`", entry.symbol, entry.schema);
  }
}

pub(super) fn print_human(data: &CheckData) {
  println!("# Strict check\n");
  println!("- status: **{}**", data.status.to_uppercase());
  println!("- scope: {}", data.scope);
  if data.root_cause_only {
    println!(
      "- root-cause-only: true (suppressed {} downstream blocked/cascaded definition(s); rerun without --root-cause-only to see them)",
      data.suppressed_downstream.unwrap_or(0)
    );
  }
  if data.include_schemas {
    println!("- include-schemas: true");
  }
  if data.include_tests {
    println!("- include-tests: true");
  }
  println!(
    "- entries: {}",
    data.entries.iter().map(|entry| format!("`{entry}`")).collect::<Vec<_>>().join(", ")
  );
  println!("- definitions: {}", data.summary.total);
  println!("- failed: {}", data.summary.failed);
  println!("- blocked: {}", data.summary.blocked);
  println!("- cascaded: {}", data.summary.cascaded);
  if data.root_cause_only {
    print_root_cause_groups(&data.root_cause_groups);
  }
  for result in &data.definitions {
    println!("\n## `{}`\n", result.definition);
    println!("- status: **{}**", result.status.to_uppercase());
    if !result.blocked_by.is_empty() {
      println!(
        "- blocked by: {}",
        result
          .blocked_by
          .iter()
          .map(|item| format!("`{item}`"))
          .collect::<Vec<_>>()
          .join(", ")
      );
    }
    for diagnostic in &result.diagnostics {
      let code = diagnostic.code.as_deref().unwrap_or("unclassified");
      println!("- {} `{code}`", diagnostic.severity);
      println!("\n```text\n{}\n```", diagnostic.message);
      if let Some(snippet) = diagnostic
        .snippet
        .clone()
        .or_else(|| render_diagnostic_snippet(&diagnostic.definition, &diagnostic.path))
      {
        println!("\n```cirru\n{snippet}\n```");
      }
      if let Some(caller) = &diagnostic.caller {
        println!("\n- caller: `{caller}`");
      }
      if let Some(callee) = &diagnostic.callee {
        println!("- callee: `{callee}`");
      }
      if let Some(expected) = &diagnostic.expected {
        println!("\n- expected: `{expected}`");
      }
      if let Some(actual) = &diagnostic.actual {
        println!("- actual: `{actual}`");
      }
      if let Some(hint) = &diagnostic.hint {
        println!("\n> {hint}");
      }
    }
  }
  print_schemas_section(&data.schemas);
  if data.root_cause_only && (data.suppressed_downstream.unwrap_or(0) > 0 || !data.definitions.is_empty()) {
    println!("\n- next: rerun without `--root-cause-only` to see full dependency chains and downstream diagnostics.");
  }
}

fn compact_hint(hint: Option<&str>) -> Option<String> {
  hint.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn normalize_group_message(message: &str, definition: &str) -> String {
  if definition.is_empty() {
    message.to_owned()
  } else {
    message.replace(definition, "<definition>")
  }
}

fn build_root_cause_groups(definitions: &[DefinitionResult]) -> Vec<RootCauseGroup> {
  type GroupKey = (Option<String>, String, Option<String>);
  let mut grouped: BTreeMap<GroupKey, (String, Vec<RootCauseLocation>)> = BTreeMap::new();
  for result in definitions {
    for diag in &result.diagnostics {
      let normalized = normalize_group_message(&diag.message, &diag.definition);
      let key = (diag.code.clone(), normalized, compact_hint(diag.hint.as_deref()));
      let location = RootCauseLocation {
        definition: diag.definition.clone(),
        path: diag.path.clone(),
      };
      let (_, locations) = grouped.entry(key).or_insert_with(|| (diag.message.clone(), Vec::new()));
      if !locations.contains(&location) {
        locations.push(location);
      }
    }
  }
  let mut groups: Vec<RootCauseGroup> = grouped
    .into_iter()
    .map(|((code, normalized_message, hint), (first_message, locations))| {
      let count = locations.len();
      let message = if count > 1 { normalized_message } else { first_message };
      RootCauseGroup {
        code,
        message,
        hint,
        count,
        locations,
      }
    })
    .collect();
  groups.sort_by(|a, b| {
    b.count
      .cmp(&a.count)
      .then_with(|| a.code.cmp(&b.code))
      .then_with(|| a.message.cmp(&b.message))
  });
  groups
}

pub(super) fn apply_root_cause_filter(mut data: CheckData) -> CheckData {
  let has_failed = data.summary.failed > 0;
  let suppressed = if has_failed {
    data.summary.blocked + data.summary.cascaded
  } else {
    data.summary.blocked
  };
  data.definitions.retain(|result| {
    if has_failed {
      result.status == "failed"
    } else {
      result.status == "cascaded"
    }
  });
  data.root_cause_groups = build_root_cause_groups(&data.definitions);
  data.root_cause_only = true;
  data.suppressed_downstream = Some(suppressed);
  data
}

pub(super) fn compact_check_data(data: &CheckData, failures_only: bool) -> CompactCheckData {
  let definitions = data
    .definitions
    .iter()
    .filter(|result| result.status != "passed" && (!failures_only || result.status != "blocked"))
    .map(|result| CompactDefinitionResult {
      definition: result.definition.clone(),
      status: result.status,
      blocked_by: result.blocked_by.clone(),
      diagnostics: result
        .diagnostics
        .iter()
        .map(|diag| CompactCheckDiagnostic {
          severity: diag.severity,
          code: diag.code.clone(),
          message: diag.message.clone(),
          definition: (diag.definition != result.definition).then(|| diag.definition.clone()),
          path: diag.path.clone(),
          hint: compact_hint(diag.hint.as_deref()),
          snippet: diag.snippet.clone(),
          caller: diag.caller.clone(),
          callee: diag.callee.clone(),
        })
        .collect(),
    })
    .collect();

  let advisories = data
    .advisories
    .iter()
    .map(|advisory| CompactCheckDiagnostic {
      severity: advisory.severity,
      code: advisory.code.clone(),
      message: advisory.message.clone(),
      definition: Some(advisory.definition.clone()),
      path: advisory.path.clone(),
      hint: compact_hint(advisory.hint.as_deref()),
      snippet: advisory.snippet.clone(),
      caller: advisory.caller.clone(),
      callee: advisory.callee.clone(),
    })
    .collect();

  CompactCheckData {
    status: data.status,
    scope: data.scope,
    summary_only: true,
    failures_only,
    root_cause_only: data.root_cause_only,
    include_schemas: data.include_schemas,
    include_tests: data.include_tests,
    suppressed_downstream: data.suppressed_downstream,
    entries: data.entries.clone(),
    summary: data.summary.clone(),
    root_cause_groups: data.root_cause_groups.clone(),
    definitions,
    schemas: data.schemas.clone(),
    advisories,
  }
}

fn format_path(path: &[u16]) -> String {
  path.iter().map(u16::to_string).collect::<Vec<_>>().join(".")
}

fn condense_compact_text(text: &str) -> String {
  text
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join(" | ")
}

pub(super) fn format_compact_diagnostic(diag: &CompactCheckDiagnostic) -> String {
  let code = diag.code.as_deref().unwrap_or("unclassified");
  let owner = diag.definition.as_ref().map(|name| format!(" in `{name}`")).unwrap_or_default();
  let coord = if diag.path.is_empty() {
    String::new()
  } else {
    format!(" @{}", format_path(&diag.path))
  };
  let message = condense_compact_text(&diag.message);
  let mut line = if message.is_empty() {
    format!("{} `{code}`{owner}{coord}", diag.severity)
  } else {
    format!("{} `{code}`{owner}{coord}: {message}", diag.severity)
  };
  if let Some(hint) = diag.hint.as_deref().map(condense_compact_text).filter(|text| !text.is_empty()) {
    line.push_str(&format!(" (hint: {hint})"));
  }
  if diag.caller.is_some() || diag.callee.is_some() {
    let mut refs = Vec::new();
    if let Some(caller) = &diag.caller {
      refs.push(format!("caller: `{caller}`"));
    }
    if let Some(callee) = &diag.callee {
      refs.push(format!("callee: `{callee}`"));
    }
    line.push_str(&format!(" [{}]", refs.join(", ")));
  }
  line
}

pub(super) fn print_human_compact(data: &CompactCheckData) {
  println!("# Strict check\n");
  println!("- status: **{}**", data.status.to_uppercase());
  println!("- scope: {}", data.scope);
  println!("- summary-only: true");
  if data.failures_only {
    println!("- failures-only: true (blocked details omitted; rerun without --failures-only to see them)");
  }
  if data.root_cause_only {
    println!(
      "- root-cause-only: true (suppressed {} downstream blocked/cascaded definition(s); rerun without --root-cause-only to see them)",
      data.suppressed_downstream.unwrap_or(0)
    );
  }
  if data.include_schemas {
    println!("- include-schemas: true");
  }
  if data.include_tests {
    println!("- include-tests: true");
  }
  println!(
    "- entries: {}",
    data.entries.iter().map(|entry| format!("`{entry}`")).collect::<Vec<_>>().join(", ")
  );
  println!("- definitions: {}", data.summary.total);
  println!("- passed: {}", data.summary.passed);
  println!("- failed: {}", data.summary.failed);
  println!("- blocked: {}", data.summary.blocked);
  println!("- cascaded: {}", data.summary.cascaded);
  if data.root_cause_only {
    print_root_cause_groups(&data.root_cause_groups);
  }

  let failing: Vec<_> = data
    .definitions
    .iter()
    .filter(|result| result.status == "failed" || result.status == "cascaded")
    .collect();
  if !failing.is_empty() {
    println!("\n## Failed\n");
    for result in failing {
      if result.diagnostics.is_empty() {
        println!("- `{}` (**{}**)", result.definition, result.status.to_uppercase());
      } else if result.diagnostics.len() == 1 {
        println!(
          "- `{}` (**{}**): {}",
          result.definition,
          result.status.to_uppercase(),
          format_compact_diagnostic(&result.diagnostics[0])
        );
        if let Some(snippet) = &result.diagnostics[0].snippet {
          println!("\n```cirru\n{snippet}\n```");
        }
      } else {
        println!("- `{}` (**{}**)", result.definition, result.status.to_uppercase());
        for diagnostic in &result.diagnostics {
          println!("  - {}", format_compact_diagnostic(diagnostic));
          if let Some(snippet) = &diagnostic.snippet {
            println!("\n```cirru\n{snippet}\n```");
          }
        }
      }
    }
  }

  let blocked: Vec<_> = data.definitions.iter().filter(|result| result.status == "blocked").collect();
  if !blocked.is_empty() {
    println!("\n## Blocked\n");
    for result in blocked {
      let blockers = result
        .blocked_by
        .iter()
        .map(|item| format!("`{item}`"))
        .collect::<Vec<_>>()
        .join(", ");
      println!("- `{}` — blocked by {blockers}", result.definition);
    }
  }

  print_schemas_section(&data.schemas);

  if !data.definitions.is_empty() {
    if data.root_cause_only && data.failures_only {
      println!(
        "\n- next: rerun without `--summary-only`, `--failures-only`, and `--root-cause-only` (or run `--check-only --ns <ns>`) for full provenance, dependency chains, and type details."
      );
    } else if data.root_cause_only {
      println!(
        "\n- next: rerun without `--summary-only` and `--root-cause-only` (or run `--check-only --ns <ns>`) for full provenance, dependency chains, and type details."
      );
    } else if data.failures_only {
      println!(
        "\n- next: rerun without `--summary-only` and `--failures-only` (or run `--check-only --ns <ns>`) for full provenance and type details."
      );
    } else {
      println!("\n- next: rerun without `--summary-only` (or run `--check-only --ns <ns>`) for full provenance and type details.");
    }
  }
}
