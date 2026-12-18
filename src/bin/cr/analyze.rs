use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use calcit::calcit::LocatedWarning;
use calcit::call_stack::CallStackList;
use calcit::cli_args::{
  CallGraphCommand, CheckPublicCommand, CheckTypesCommand, CountCallsCommand, DeprecatedCommand, DynamicMethodsCommand,
  EffectsGraphCommand, WeakTypesCommand,
};
use calcit::{ProgramEntries, runner, snapshot, util};
use calcit_cli::{
  ProgramOutputGuard, analysis_cache, cli_handlers, deprecated_api, preprocess_dynamic_method_entries, public_api_check, type_coverage,
};
use colored::Colorize;

fn add_cache_metadata(report: String, stats: &analysis_cache::CacheStats) -> Result<String, String> {
  let mut value: serde_json::Value =
    serde_json::from_str(&report).map_err(|error| format!("Failed to parse analysis envelope for cache metadata: {error}"))?;
  value["data"]["cache"] = stats.as_json();
  serde_json::to_string_pretty(&value).map_err(|error| format!("Failed to encode analysis envelope with cache metadata: {error}"))
}

pub(crate) fn run_check_types(
  options: &CheckTypesCommand,
  snapshot: &snapshot::Snapshot,
  snapshot_file: &str,
  input_cache: Option<analysis_cache::InputCacheStats>,
) -> Result<(), String> {
  let effective =
    type_coverage::with_proven_helper_contracts(snapshot, options.ns.as_deref(), options.ns_prefix.as_deref(), options.deps)?;
  let snapshot = effective.as_ref();
  let cached = options
    .incremental
    .then(|| analysis_cache::collect_check_types(options, snapshot, snapshot_file))
    .transpose()?
    .map(|(rows, mut stats)| {
      stats.input = input_cache;
      (rows, stats)
    });
  match options.format.as_str() {
    "human" | "text" => {
      if let Some((rows, stats)) = cached.as_ref() {
        print!("{}", type_coverage::format_check_types_with_rows(options, rows)?);
        print!("{}", stats.human_line());
      } else {
        print!("{}", type_coverage::format_check_types(options, snapshot)?);
      }
    }
    format @ ("json" | "edn") => {
      let report = if let Some((rows, stats)) = cached.as_ref() {
        let report = type_coverage::format_check_types_json_with_rows(options, snapshot, rows)?;
        add_cache_metadata(report, stats)?
      } else {
        type_coverage::format_check_types_json(options, snapshot)?
      };
      print_structured_report(&report, format)?;
    }
    other => {
      return Err(format!(
        "Unknown check-types output format `{other}`. Expected `human`, `edn`, or `json`."
      ));
    }
  }
  Ok(())
}

/// Static analyses read type slots through the same validated entry bindings
/// as `--check-only` (#2634): a binding to a missing definition is rejected
/// instead of counting the slot as resolved.
fn configure_analysis_entry_type_slots(snapshot: &snapshot::Snapshot) -> Result<(), String> {
  calcit::program::configure_active_entry_type_slots(snapshot)
}

pub(crate) fn run_weak_types(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
  snapshot_file: &str,
  input_cache: Option<analysis_cache::InputCacheStats>,
) -> Result<(), String> {
  configure_analysis_entry_type_slots(snapshot)?;
  if options.only.as_deref().map(str::trim) == Some(cli_handlers::VIEW_LEGACY_MIGRATION) {
    let _output_guard = ProgramOutputGuard::new(true, false);
    return type_coverage::legacy_migration::run(options, snapshot);
  }
  if options.only.as_deref().map(str::trim) == Some(cli_handlers::VIEW_OPTION_NIL_ROUNDTRIP) {
    let _output_guard = ProgramOutputGuard::new(true, false);
    return type_coverage::option_nil_roundtrip::run(options, snapshot);
  }
  let effective =
    type_coverage::with_proven_helper_contracts(snapshot, options.ns.as_deref(), options.ns_prefix.as_deref(), options.deps)?;
  let snapshot = effective.as_ref();
  if options.only.as_deref().map(str::trim) == Some(cli_handlers::VIEW_INFERRED_DYNAMIC) {
    // Compile against the same proven helper contracts as the other views, so
    // an unannotated helper does not leave a Dynamic the effective snapshot lacks.
    let _output_guard = ProgramOutputGuard::new(true, false);
    return type_coverage::inferred_dynamic::run(options, snapshot);
  }
  if options.schema_evidence {
    let guard = calcit_cli::StrictTypesGuard::new(false);
    let package_prefix = format!("{}.", snapshot.package);
    let warnings = RefCell::new(Vec::new());
    let mut definitions = snapshot
      .files
      .iter()
      .filter(|(namespace, _)| options.deps || namespace.as_str() == snapshot.package || namespace.starts_with(&package_prefix))
      .filter(|(namespace, _)| !namespace.ends_with(".$meta"))
      .flat_map(|(namespace, file)| file.defs.keys().map(|definition| (namespace.clone(), definition.clone())))
      .collect::<Vec<_>>();
    definitions.sort();
    for (namespace, definition) in definitions {
      let _ = runner::preprocess::ensure_ns_def_compiled(&namespace, &definition, &warnings, &CallStackList::default());
    }
    drop(guard);
  }
  let cached = options
    .incremental
    .then(|| analysis_cache::collect_weak_types(options, snapshot, snapshot_file))
    .transpose()?
    .map(|(rows, mut stats)| {
      stats.input = input_cache;
      (rows, stats)
    });
  match options.format.as_str() {
    "human" | "text" => {
      if let Some((rows, stats)) = cached.as_ref() {
        print!("{}", type_coverage::format_weak_types_with_rows(options, snapshot, rows)?);
        print!("{}", stats.human_line());
      } else {
        print!("{}", type_coverage::format_weak_types(options, snapshot)?);
      }
    }
    "edn" => {
      let report = if let Some((rows, stats)) = cached.as_ref() {
        add_cache_metadata(type_coverage::format_weak_types_json_with_rows(options, snapshot, rows)?, stats)?
      } else {
        type_coverage::format_weak_types_json(options, snapshot)?
      };
      let value =
        serde_json::from_str(&report).map_err(|error| format!("Failed to parse weak-types envelope for Cirru EDN output: {error}"))?;
      println!("{}", cli_handlers::format_json_value_as_edn(&value)?);
    }
    "json" => {
      if let Some((rows, stats)) = cached.as_ref() {
        let report = type_coverage::format_weak_types_json_with_rows(options, snapshot, rows)?;
        println!("{}", add_cache_metadata(report, stats)?);
      } else {
        println!("{}", type_coverage::format_weak_types_json(options, snapshot)?);
      }
    }
    other => {
      return Err(format!(
        "Unknown weak-types output format `{other}`. Expected `human`, `edn`, or `json`."
      ));
    }
  }
  Ok(())
}

/// Prints a JSON analyzer envelope as-is, or as the equivalent Cirru EDN document.
fn print_structured_report(report: &str, format: &str) -> Result<(), String> {
  if format == "edn" {
    let value =
      serde_json::from_str(report).map_err(|error| format!("Failed to parse analysis envelope for Cirru EDN output: {error}"))?;
    println!("{}", cli_handlers::format_json_value_as_edn(&value)?);
  } else {
    println!("{report}");
  }
  Ok(())
}

pub(crate) fn run_deprecated(options: &DeprecatedCommand, snapshot: &snapshot::Snapshot) -> Result<(), String> {
  let _output_guard = ProgramOutputGuard::new(true, false);
  match options.format.as_str() {
    "human" | "text" => print!("{}", deprecated_api::format_deprecated_api_report(options, snapshot)?),
    format @ ("json" | "edn") => print_structured_report(&deprecated_api::format_deprecated_api_json(options, snapshot)?, format)?,
    other => {
      return Err(format!(
        "Unknown `analyze weak-types --only deprecated-call` output format `{other}`. Expected `human`, `edn`, or `json`."
      ));
    }
  }
  Ok(())
}

pub(crate) fn collect_dynamic_method_findings(
  warnings: Vec<LocatedWarning>,
  include_dependencies: bool,
  project_namespaces: &HashSet<String>,
) -> Vec<LocatedWarning> {
  let mut unique = BTreeMap::new();
  for (occurrence_index, warning) in warnings.into_iter().enumerate() {
    if warning.code() != Some("P_DYNAMIC_METHOD_DISPATCH") {
      continue;
    }
    let location = warning.location();
    if !include_dependencies && !project_namespaces.contains(location.ns.as_ref()) {
      continue;
    }
    // A precise Snapshot coordinate identifies one call and can be de-duplicated
    // when init/reload reach the same definition. Generated macro forms may only
    // carry `coord=[]`; retain each of those occurrences to avoid undercounting
    // repeated identical calls at an imprecise fallback location.
    let occurrence_key = if location.coord.is_empty() { occurrence_index + 1 } else { 0 };
    let key = (
      location.ns.to_string(),
      location.def.to_string(),
      location.coord.to_vec(),
      warning.code().unwrap_or_default().to_owned(),
      warning.message().to_owned(),
      occurrence_key,
    );
    unique.entry(key).or_insert(warning);
  }
  unique.into_values().collect()
}

pub(crate) fn run_dynamic_methods(
  options: &DynamicMethodsCommand,
  entries: &ProgramEntries,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  snapshot_file: &str,
  input_cache: Option<analysis_cache::InputCacheStats>,
) -> Result<(), String> {
  // Macros may print while reachable definitions are preprocessed; keep stdout for the report.
  let _output_guard = ProgramOutputGuard::new(true, false);
  if !matches!(options.format.as_str(), "human" | "text" | "edn" | "json") {
    return Err(format!(
      "Unknown `analyze weak-types --only dynamic-method` output format `{}`. Expected `human`, `edn`, or `json`.",
      options.format
    ));
  }

  let cached = options
    .incremental
    .then(|| {
      analysis_cache::collect_dynamic_methods(
        snapshot,
        snapshot_file,
        entries,
        input_cache.expect("incremental dynamic analysis requires input cache evidence"),
      )
    })
    .transpose()?;

  let collected = if let Some((findings, _)) = &cached {
    findings.clone()
  } else {
    preprocess_dynamic_method_entries(entries)?
  };

  let findings = collect_dynamic_method_findings(collected, options.deps, project_namespaces);
  let finding_count = findings.len();
  let revision_ids = snapshot
    .files
    .iter()
    .filter(|(namespace, _)| options.deps || project_namespaces.contains(namespace.as_str()))
    .flat_map(|(namespace, file)| file.defs.keys().map(|definition| (namespace.clone(), definition.clone())))
    .collect::<Vec<_>>();
  let revision = type_coverage::analysis_revision(snapshot, &revision_ids)?;

  match options.format.as_str() {
    "human" | "text" => {
      println!("Dynamic method dispatch analysis");
      println!("- scope: {}", if options.deps { "project+dependencies" } else { "project" });
      println!("- revision: {revision}");
      println!("- findings: {finding_count}");
      if let Some((_, stats)) = &cached {
        print!("{}", stats.human_line());
      }
      if !options.summary_only {
        for warning in &findings {
          println!("- {warning}");
        }
      }
    }
    format @ ("json" | "edn") => {
      let rows = if options.summary_only {
        Vec::new()
      } else {
        findings.iter().map(LocatedWarning::as_json).collect::<Vec<_>>()
      };
      let mut report = serde_json::json!({
        "schema_version": 1,
        "command": "analyze.dynamic-methods",
        "revision": revision,
        "data": {
          "filters": {
            "include_dependencies": options.deps,
            "summary_only": options.summary_only,
            "incremental": options.incremental,
          },
          "summary": {
            "findings": finding_count,
          },
          "findings": rows,
        },
        "diagnostics": [],
      });
      if let Some((_, stats)) = &cached {
        report["data"]["cache"] = stats.as_json();
      }
      if format == "edn" {
        println!("{}", cli_handlers::format_json_value_as_edn(&report)?);
      } else {
        println!("{report}");
      }
    }
    _ => unreachable!("dynamic-methods output format was validated before analysis"),
  }

  Ok(())
}

pub(crate) fn analysis_program_entries(
  snapshot: &snapshot::Snapshot,
  init_override: Option<&str>,
  reload_override: Option<&str>,
) -> Result<ProgramEntries, String> {
  let selected_entry = snapshot.active_entry()?;
  let init_fn = init_override.unwrap_or(&selected_entry.init_fn);
  let reload_fn = reload_override.unwrap_or(&selected_entry.reload_fn);
  let (init_ns, init_def) = util::string::extract_ns_def(init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(reload_fn)?;
  Ok(ProgramEntries {
    init_fn: Arc::from(init_fn),
    reload_fn: Arc::from(reload_fn),
    init_def: init_def.into(),
    init_ns: init_ns.into(),
    reload_ns: reload_ns.into(),
    reload_def: reload_def.into(),
  })
}

/// The public-definition check that `--check-only --ns` runs.
pub(crate) fn run_public_check(
  options: &CheckPublicCommand,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<(), String> {
  let emit_preflight_output = options.format == "human" || options.format == "text";
  // Both entry preflight and selected definitions may expand logging macros.
  let _output_guard = ProgramOutputGuard::new(!emit_preflight_output, false);
  public_api_check::run(options, snapshot, project_namespaces)
}

pub(crate) fn run_call_graph(
  entries: &ProgramEntries,
  options: &CallGraphCommand,
  _snapshot: &snapshot::Snapshot,
) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse_graph(&options.format, "call-graph")?;
  // Determine entry point: use --root if provided, otherwise use init_fn from config
  let (entry_ns, entry_def) = if let Some(ref def_path) = options.root {
    util::string::extract_ns_def(def_path)?
  } else {
    (entries.init_ns.to_string(), entries.init_def.to_string())
  };

  // Structured stdout must be exactly one document, so the status line goes to stderr there.
  let header = format!("Analyzing call tree from: {entry_ns}/{entry_def}").cyan();
  if output_format != cli_handlers::StructuredOutputFormat::Human {
    eprintln!("{header}");
  } else {
    println!("{header}");
  }

  // Analyze call tree
  let result = calcit::call_tree::analyze_call_graph(
    &entry_ns,
    &entry_def,
    options.include_core,
    options.max_depth.unwrap_or(0),
    options.show_unused,
    None, // TODO: could extract package name from snapshot
    options.ns_prefix.clone(),
  )?;

  // Output result
  if output_format != cli_handlers::StructuredOutputFormat::Human {
    output_format.print_json_text(&calcit::call_tree::format_as_json(&result)?)?;
  } else {
    println!("{}", calcit::call_tree::format_for_llm(&result));
  }

  Ok(())
}

pub(crate) fn run_effects_graph(entries: &ProgramEntries, options: &EffectsGraphCommand) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse_graph(&options.format, "call-graph --effects")?;
  let (entry_ns, entry_def) = if let Some(ref def_path) = options.root {
    util::string::extract_ns_def(def_path)?
  } else {
    (entries.init_ns.to_string(), entries.init_def.to_string())
  };

  eprintln!(
    "{}",
    format!(
      "Analyzing effects graph from: {}",
      calcit::effects_graph::format_entry_label(&entry_ns, &entry_def, options.ns_prefix.as_deref())
    )
    .cyan()
  );

  let detail = match options.detail.as_str() {
    "full" => calcit::effects_graph::EffectsGraphDetail::Full,
    "minimal" => calcit::effects_graph::EffectsGraphDetail::Minimal,
    _ => calcit::effects_graph::EffectsGraphDetail::Summary,
  };

  let result = calcit::effects_graph::analyze_effects_graph(
    &entry_ns,
    &entry_def,
    options.include_core,
    options.max_depth,
    options.ns_prefix.clone(),
    detail,
  )?;

  if output_format != cli_handlers::StructuredOutputFormat::Human {
    output_format.print_json_text(&calcit::effects_graph::format_as_json(&result)?)?;
  } else {
    println!("{}", calcit::effects_graph::format_as_ste_tree(&result, options.color));
  }

  Ok(())
}

pub(crate) fn run_count_calls(entries: &ProgramEntries, options: &CountCallsCommand) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse_graph(&options.format, "call-graph --counts")?;
  let sort = calcit::call_tree::CallCountSort::parse(&options.sort)?;
  // Determine entry point: use --root if provided, otherwise use init_fn from config
  let (entry_ns, entry_def) = if let Some(ref def_path) = options.root {
    util::string::extract_ns_def(def_path)?
  } else {
    (entries.init_ns.to_string(), entries.init_def.to_string())
  };

  // Structured stdout must be exactly one document, so the status line goes to stderr there.
  let header = format!("Counting calls from: {entry_ns}/{entry_def}").cyan();
  if output_format != cli_handlers::StructuredOutputFormat::Human {
    eprintln!("{header}");
  } else {
    println!("{header}");
  }

  // Count calls
  let result = calcit::call_tree::count_calls(&entry_ns, &entry_def, options.include_core, options.ns_prefix.clone())?;

  // Output result
  if output_format != cli_handlers::StructuredOutputFormat::Human {
    output_format.print_json_text(&calcit::call_tree::format_count_as_json(&result, sort)?)?;
  } else {
    println!("{}", calcit::call_tree::format_count_for_display(&result, sort));
  }

  Ok(())
}
