use std::cell::RefCell;
#[allow(unused_imports)]
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;
use std::time::Instant;

#[cfg(not(target_arch = "wasm32"))]
use calcit_cli::injection;

#[cfg(test)]
use calcit_cli::{GLOBAL_TEST_LOCK, cached_core_snapshot};
use calcit_cli::{
  ProgramOutputGuard, analysis_cache, apply_strict_feature_policy_defaults, attach_missing_core_namespaces, cli_handlers,
  deprecated_api, preprocess_dynamic_method_entries, public_api_check, strict_check, type_coverage, verification,
};

#[cfg(test)]
#[path = "cr_tests/type_fail.rs"]
mod cr_type_fail_tests;

#[cfg(test)]
#[path = "cr_tests/cirru_suite.rs"]
mod cr_cirru_suite_tests;

use calcit::calcit::{CalcitErr, CalcitFnTypeAnnotation, CalcitTypeAnnotation, LocatedWarning, SchemaKind};
use calcit::call_stack::CallStackList;
use calcit::cli_args::{
  AnalyzeSubcommand, CalcitCommand, CallGraphCommand, CheckTypesCommand, CountCallsCommand, DeprecatedCommand, DynamicMethodsCommand,
  EffectsGraphCommand, TestCommand, ToplevelCalcit, WeakTypesCommand,
};
use calcit::codegen::gen_ir::IrEmitOptions;
use calcit::js_ffi_source::{JsFfiSource, parse_js_source};
use calcit::snapshot::ChangesDict;
use calcit::util::string::strip_shebang;
use cli_handlers::AnalyzeView;
use colored::Colorize;
use notify::RecursiveMode;
use notify_debouncer_mini::new_debouncer;

use calcit::{ProgramEntries, builtins, call_stack, cli_args, codegen, codegen::COMPILE_ERRORS_FILE, program, runner, snapshot, util};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;

fn add_cache_metadata(report: String, stats: &analysis_cache::CacheStats) -> Result<String, String> {
  let mut value: serde_json::Value =
    serde_json::from_str(&report).map_err(|error| format!("Failed to parse analysis envelope for cache metadata: {error}"))?;
  value["data"]["cache"] = stats.as_json();
  serde_json::to_string_pretty(&value).map_err(|error| format!("Failed to encode analysis envelope with cache metadata: {error}"))
}

fn run_check_types(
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

fn run_weak_types(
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
    struct StrictTypesGuard(bool);
    impl Drop for StrictTypesGuard {
      fn drop(&mut self) {
        runner::preprocess::set_strict_types(self.0);
      }
    }
    let guard = StrictTypesGuard(runner::preprocess::is_strict_types_enabled());
    runner::preprocess::set_strict_types(false);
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

fn run_deprecated(options: &DeprecatedCommand, snapshot: &snapshot::Snapshot) -> Result<(), String> {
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

fn collect_dynamic_method_findings(
  warnings: Vec<LocatedWarning>,
  include_dependencies: bool,
  project_namespaces: &HashSet<String>,
) -> Vec<LocatedWarning> {
  let mut unique = BTreeMap::new();
  for (occurrence_index, warning) in warnings.into_iter().enumerate() {
    if !matches!(warning.code(), Some("P_DYNAMIC_METHOD_DISPATCH" | "P_DYNAMIC_POSTFIX_METHOD")) {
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

fn run_dynamic_methods(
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

fn analysis_program_entries(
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

/// Stack size of the codegen thread, see the note where it is spawned.
const CODEGEN_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Stack size of the thread that runs the CLI; on macOS `build.rs` reserves the same size for the main thread.
const CLI_STACK_SIZE: usize = 32 * 1024 * 1024;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
  // AppKit event loops must be created and driven on the process main thread.
  // The macOS binary reserves the same 32 MiB stack in build.rs, so running
  // the CLI here preserves both the GUI contract and preprocessing headroom.
  run_cli()
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), String> {
  let worker = std::thread::Builder::new()
    .name("calcit-cli".to_owned())
    .stack_size(CLI_STACK_SIZE)
    .spawn(run_cli)
    .map_err(|error| format!("Failed to start Calcit CLI worker: {error}"))?;

  match worker.join() {
    Ok(result) => result,
    Err(payload) => std::panic::resume_unwind(payload),
  }
}

#[cfg(feature = "wasm")]
#[allow(clippy::too_many_arguments)]
fn resolve_public_wasm_options(
  cli_args: &ToplevelCalcit,
  explicit_top_emit_path: bool,
  input: Option<&str>,
  emit_path: Option<&str>,
  output: Option<&str>,
  init_fn: Option<&str>,
  reload_fn: Option<&str>,
  entry: Option<&str>,
  check_only: bool,
) -> Result<calcit::wasm::WasmCliOptions, String> {
  if (emit_path.is_some() || explicit_top_emit_path) && output.is_some() {
    return Err("Choose either `--emit-path <dir>` or `--output <file.wasm>`, not both".to_owned());
  }
  Ok(calcit::wasm::WasmCliOptions {
    input: input.unwrap_or(&cli_args.input).to_owned(),
    emit_path: emit_path.unwrap_or(&cli_args.emit_path).to_owned(),
    output_file: output.map(str::to_owned),
    init_fn: init_fn.or(cli_args.init_fn.as_deref()).map(str::to_owned),
    reload_fn: reload_fn.or(cli_args.reload_fn.as_deref()).map(str::to_owned),
    entry: entry.or(cli_args.entry.as_deref()).map(str::to_owned),
    check_only: check_only || cli_args.check_only,
    boundary: calcit::wasm::WasmBoundary::Native,
    world: calcit::wasm::WasiWorld::Command,
    emit_core: false,
  })
}

#[cfg(feature = "wasm")]
fn expand_perceus_type_aliases_in_ns_with_visited(
  ty: &Arc<calcit::CalcitTypeAnnotation>,
  ns: &str,
  visited: &HashSet<String>,
) -> Arc<calcit::CalcitTypeAnnotation> {
  use calcit::CalcitTypeAnnotation;

  calcit::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
    let raw_key = name.as_ref().to_owned();
    let candidate = Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args.clone()));
    if !visited.contains(&raw_key) {
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&candidate);
      if !Arc::ptr_eq(&expanded, &candidate) && expanded.as_ref() != candidate.as_ref() {
        let mut next_visited = visited.clone();
        next_visited.insert(raw_key);
        return expand_perceus_type_aliases_in_ns_with_visited(&expanded, ns, &next_visited);
      }
    }
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if !stripped.contains('/') && !matches!(stripped, "Option" | "Result" | "Self") {
      let q_name = format!("{ns}/{stripped}");
      if !visited.contains(&q_name) {
        let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(q_name.as_str()), args));
        let q_exp = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
        if !Arc::ptr_eq(&q_exp, &qualified) && q_exp.as_ref() != qualified.as_ref() {
          let mut next_visited = visited.clone();
          next_visited.insert(raw_key);
          next_visited.insert(q_name);
          return expand_perceus_type_aliases_in_ns_with_visited(&q_exp, ns, &next_visited);
        }
      }
    }
    candidate
  })
}

#[cfg(feature = "wasm")]
fn expand_perceus_type_aliases_in_ns(ty: &Arc<calcit::CalcitTypeAnnotation>, ns: &str) -> Arc<calcit::CalcitTypeAnnotation> {
  let visited = HashSet::new();
  expand_perceus_type_aliases_in_ns_with_visited(ty, ns, &visited)
}

#[cfg(feature = "wasm")]
fn substitute_self_type_in_ann(
  ty: &Arc<calcit::CalcitTypeAnnotation>,
  concrete_self: &Arc<calcit::CalcitTypeAnnotation>,
) -> Arc<calcit::CalcitTypeAnnotation> {
  use calcit::CalcitTypeAnnotation;

  let mut sub = std::collections::HashMap::new();
  sub.insert(Arc::from("Self"), concrete_self.clone());
  let step = ty.substitute_type_vars(&sub);
  calcit::calcit::type_refs::map_type_references(step, &|name, args| {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if stripped == "Self" && args.is_empty() {
      concrete_self.clone()
    } else {
      Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args))
    }
  })
}

#[cfg(feature = "wasm")]
fn find_concrete_local_type_in_expr(
  expr: &calcit::typed_ir::TypedExpr,
  target_sym: &str,
  target_idx: u16,
) -> Option<Arc<calcit::CalcitTypeAnnotation>> {
  use calcit::CalcitTypeAnnotation;
  use calcit::typed_ir::TypedExprKind;

  let is_self_or_unresolved = |t: &CalcitTypeAnnotation| match t {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  };

  match &expr.kind {
    TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx && !is_self_or_unresolved(&expr.ty) => {
      Some(expr.ty.clone())
    }
    TypedExprKind::Let { binding, init, body } => find_concrete_local_type_in_expr(init, target_sym, target_idx).or_else(|| {
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        None
      } else {
        body
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }
    }),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => find_concrete_local_type_in_expr(cond, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(then_branch, target_sym, target_idx))
      .or_else(|| find_concrete_local_type_in_expr(else_branch, target_sym, target_idx)),
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. } => items
      .iter()
      .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args
      .iter()
      .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDynamic { callee, args } => find_concrete_local_type_in_expr(callee, target_sym, target_idx).or_else(|| {
      args
        .iter()
        .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
    }),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      find_concrete_local_type_in_expr(receiver, target_sym, target_idx).or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      })
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => find_concrete_local_type_in_expr(trait_ref, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(receiver, target_sym, target_idx))
      .or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }),
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      find_concrete_local_type_in_expr(target, target_sym, target_idx)
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      find_concrete_local_type_in_expr(target, target_sym, target_idx).or_else(|| {
        updates
          .iter()
          .find_map(|u| find_concrete_local_type_in_expr(&u.value, target_sym, target_idx))
      })
    }
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter()
      .find_map(|(_, v)| find_concrete_local_type_in_expr(v, target_sym, target_idx)),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads
      .iter()
      .find_map(|p| find_concrete_local_type_in_expr(p, target_sym, target_idx)),
    TypedExprKind::Match { scrutinee, arms, .. } => find_concrete_local_type_in_expr(scrutinee, target_sym, target_idx).or_else(|| {
      arms.iter().find_map(|a| {
        let shadowed = matches!(
          &a.pattern,
          calcit::typed_ir::TypedMatchPattern::Variant { bindings, .. }
            if bindings.iter().any(|b| b.sym.as_ref() == target_sym && b.idx == target_idx)
        );
        if shadowed {
          None
        } else {
          find_concrete_local_type_in_expr(&a.body, target_sym, target_idx)
        }
      })
    }),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().find_map(|(k, v)| {
      find_concrete_local_type_in_expr(k, target_sym, target_idx)
        .or_else(|| find_concrete_local_type_in_expr(v, target_sym, target_idx))
    }),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      find_concrete_local_type_in_expr(value, target_sym, target_idx)
    }
    TypedExprKind::AnyDowncast { boxed, .. } => find_concrete_local_type_in_expr(boxed, target_sym, target_idx),
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx)
        || f
          .rest_param
          .as_ref()
          .is_some_and(|rp| rp.sym.as_ref() == target_sym && rp.idx == target_idx);
      if shadowed {
        None
      } else {
        f.body
          .iter()
          .find_map(|e| find_concrete_local_type_in_expr(e, target_sym, target_idx))
      }
    }
    TypedExprKind::ResetRef { target, value } => find_concrete_local_type_in_expr(target, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_expr(value, target_sym, target_idx)),
    _ => None,
  }
}

#[cfg(feature = "wasm")]
fn normalize_perceus_typed_fn(f: &mut calcit::typed_ir::TypedFn, ns: &str) {
  for p in &mut f.params {
    p.ty = expand_perceus_type_aliases_in_ns(&p.ty, ns);
  }
  if let Some(rp) = &mut f.rest_param {
    rp.ty = expand_perceus_type_aliases_in_ns(&rp.ty, ns);
  }
  f.return_ty = expand_perceus_type_aliases_in_ns(&f.return_ty, ns);
  for e in &mut f.body {
    normalize_perceus_typed_expr(e, ns);
  }
}

#[cfg(feature = "wasm")]
fn normalize_perceus_typed_expr(expr: &mut calcit::typed_ir::TypedExpr, ns: &str) {
  use calcit::CalcitTypeAnnotation;
  use calcit::typed_ir::TypedExprKind;

  expr.ty = expand_perceus_type_aliases_in_ns(&expr.ty, ns);
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = expand_perceus_type_aliases_in_ns(&binding.ty, ns);
      normalize_perceus_typed_expr(init, ns);
      if binding.sym.as_ref() == "_"
        && matches!(binding.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        binding.ty = init.ty.clone();
      }
      for e in body {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      normalize_perceus_typed_expr(cond, ns);
      normalize_perceus_typed_expr(then_branch, ns);
      normalize_perceus_typed_expr(else_branch, ns);
    }
    TypedExprKind::Recur(items) | TypedExprKind::Do(items) | TypedExprKind::TupleLiteral { elements: items } => {
      for e in items {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = expand_perceus_type_aliases_in_ns(elem_ty, ns);
      for e in elements {
        normalize_perceus_typed_expr(e, ns);
      }
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = expand_perceus_type_aliases_in_ns(key_ty, ns);
      *val_ty = expand_perceus_type_aliases_in_ns(val_ty, ns);
      for (k, v) in entries {
        normalize_perceus_typed_expr(k, ns);
        normalize_perceus_typed_expr(v, ns);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      normalize_perceus_typed_expr(callee, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      normalize_perceus_typed_expr(receiver, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      normalize_perceus_typed_expr(trait_ref, ns);
      normalize_perceus_typed_expr(receiver, ns);
      for a in args {
        normalize_perceus_typed_expr(a, ns);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(s) = struct_def {
        let mut cloned = (**s).clone();
        cloned.field_types = Arc::new(
          cloned
            .field_types
            .iter()
            .map(|ft| expand_perceus_type_aliases_in_ns(ft, ns))
            .collect(),
        );
        *s = Arc::new(cloned);
      }
      for (_, v) in fields {
        normalize_perceus_typed_expr(v, ns);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      normalize_perceus_typed_expr(target, ns);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      normalize_perceus_typed_expr(target, ns);
      for u in updates {
        normalize_perceus_typed_expr(&mut u.value, ns);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        normalize_perceus_typed_expr(p, ns);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      normalize_perceus_typed_expr(scrutinee, ns);
      for arm in arms {
        if let calcit::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = expand_perceus_type_aliases_in_ns(&b.ty, ns);
          }
        }
        normalize_perceus_typed_expr(&mut arm.body, ns);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      normalize_perceus_typed_expr(value, ns);
    }
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      *target_ty = expand_perceus_type_aliases_in_ns(target_ty, ns);
      normalize_perceus_typed_expr(boxed, ns);
    }
    TypedExprKind::Lambda(f) => normalize_perceus_typed_fn(f, ns),
    TypedExprKind::ResetRef { target, value } => {
      normalize_perceus_typed_expr(target, ns);
      normalize_perceus_typed_expr(value, ns);
    }
    _ => {}
  }
}

#[cfg(feature = "wasm")]
fn substitute_self_in_typed_fn(f: &mut calcit::typed_ir::TypedFn, concrete_self: &Arc<calcit::CalcitTypeAnnotation>) {
  for p in &mut f.params {
    p.ty = substitute_self_type_in_ann(&p.ty, concrete_self);
  }
  if let Some(rp) = &mut f.rest_param {
    rp.ty = substitute_self_type_in_ann(&rp.ty, concrete_self);
  }
  f.return_ty = substitute_self_type_in_ann(&f.return_ty, concrete_self);
  for e in &mut f.body {
    substitute_self_in_typed_expr(e, concrete_self);
  }
}

#[cfg(feature = "wasm")]
fn substitute_self_in_typed_expr(expr: &mut calcit::typed_ir::TypedExpr, concrete_self: &Arc<calcit::CalcitTypeAnnotation>) {
  use calcit::typed_ir::TypedExprKind;

  expr.ty = substitute_self_type_in_ann(&expr.ty, concrete_self);
  match &mut expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      binding.ty = substitute_self_type_in_ann(&binding.ty, concrete_self);
      substitute_self_in_typed_expr(init, concrete_self);
      for e in body {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      substitute_self_in_typed_expr(cond, concrete_self);
      substitute_self_in_typed_expr(then_branch, concrete_self);
      substitute_self_in_typed_expr(else_branch, concrete_self);
    }
    TypedExprKind::Recur(items) | TypedExprKind::Do(items) | TypedExprKind::TupleLiteral { elements: items } => {
      for e in items {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      *elem_ty = substitute_self_type_in_ann(elem_ty, concrete_self);
      for e in elements {
        substitute_self_in_typed_expr(e, concrete_self);
      }
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      *key_ty = substitute_self_type_in_ann(key_ty, concrete_self);
      *val_ty = substitute_self_type_in_ann(val_ty, concrete_self);
      for (k, v) in entries {
        substitute_self_in_typed_expr(k, concrete_self);
        substitute_self_in_typed_expr(v, concrete_self);
      }
    }
    TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. } => {
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      substitute_self_in_typed_expr(callee, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      substitute_self_in_typed_expr(receiver, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      substitute_self_in_typed_expr(trait_ref, concrete_self);
      substitute_self_in_typed_expr(receiver, concrete_self);
      for a in args {
        substitute_self_in_typed_expr(a, concrete_self);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        substitute_self_in_typed_expr(v, concrete_self);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      substitute_self_in_typed_expr(target, concrete_self);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      substitute_self_in_typed_expr(target, concrete_self);
      for u in updates {
        substitute_self_in_typed_expr(&mut u.value, concrete_self);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      substitute_self_in_typed_expr(scrutinee, concrete_self);
      for arm in arms {
        if let calcit::typed_ir::TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings {
            b.ty = substitute_self_type_in_ann(&b.ty, concrete_self);
          }
        }
        substitute_self_in_typed_expr(&mut arm.body, concrete_self);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      substitute_self_in_typed_expr(value, concrete_self);
    }
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      *target_ty = substitute_self_type_in_ann(target_ty, concrete_self);
      substitute_self_in_typed_expr(boxed, concrete_self);
    }
    TypedExprKind::Lambda(f) => substitute_self_in_typed_fn(f, concrete_self),
    TypedExprKind::ResetRef { target, value } => {
      substitute_self_in_typed_expr(target, concrete_self);
      substitute_self_in_typed_expr(value, concrete_self);
    }
    _ => {}
  }
}

#[cfg(feature = "wasm")]
fn resolve_impl_receiver_type_in_ns(
  def_name: &str,
  ns: &str,
  named_structs: &std::collections::HashMap<String, Arc<calcit::calcit::CalcitStructDef>>,
  named_enums: &std::collections::HashMap<String, Arc<calcit::calcit::CalcitEnumDef>>,
) -> Option<Arc<calcit::CalcitTypeAnnotation>> {
  use calcit::CalcitTypeAnnotation;

  let (type_short, _) = def_name.split_once(':')?;
  match type_short {
    "Number" => return Some(Arc::new(CalcitTypeAnnotation::Number)),
    "String" => return Some(Arc::new(CalcitTypeAnnotation::String)),
    "Bool" => return Some(Arc::new(CalcitTypeAnnotation::Bool)),
    "Tag" => return Some(Arc::new(CalcitTypeAnnotation::Tag)),
    "Nil" => return Some(Arc::new(CalcitTypeAnnotation::Nil)),
    "Unit" => return Some(Arc::new(CalcitTypeAnnotation::Unit)),
    _ => {
      if let Some(num_ty) = calcit::calcit::CalcitNumericRefinement::from_name(type_short) {
        return Some(Arc::new(CalcitTypeAnnotation::Numeric(num_ty)));
      }
    }
  }
  let qualified = format!("{ns}/{type_short}");
  if let Some(s) = named_structs.get(&qualified) {
    return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
  }
  if let Some(e) = named_enums.get(&qualified) {
    return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
  }
  if let Some((target_ns, target_def)) = calcit::program::resolve_type_name_in_ns(ns, type_short) {
    let imported_q = format!("{target_ns}/{target_def}");
    if let Some(s) = named_structs.get(&imported_q) {
      return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
    }
    if let Some(e) = named_enums.get(&imported_q) {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
    }
    let imported_cand = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(imported_q.as_str()), Arc::new(Vec::new())));
    let imported_exp = expand_perceus_type_aliases_in_ns(&imported_cand, &target_ns);
    if !Arc::ptr_eq(&imported_exp, &imported_cand) && imported_exp.as_ref() != imported_cand.as_ref() {
      return Some(imported_exp);
    }
  }
  let cand = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(Vec::new())));
  let expanded = expand_perceus_type_aliases_in_ns(&cand, ns);
  if !Arc::ptr_eq(&expanded, &cand) && expanded.as_ref() != cand.as_ref() {
    return Some(expanded);
  }
  None
}

#[cfg(feature = "wasm")]
fn is_self_type_ann(ty: &calcit::CalcitTypeAnnotation) -> bool {
  use calcit::CalcitTypeAnnotation;
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => v.as_ref() == "Self",
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  }
}

#[cfg(feature = "wasm")]
fn infer_self_from_method_fn(
  f: &calcit::typed_ir::TypedFn,
  def_recv_fallback: Option<Arc<calcit::CalcitTypeAnnotation>>,
) -> Option<Arc<calcit::CalcitTypeAnnotation>> {
  let p0 = f.params.first()?;
  if !is_self_type_ann(p0.ty.as_ref())
    && !matches!(
      p0.ty.as_ref(),
      calcit::CalcitTypeAnnotation::Dynamic | calcit::CalcitTypeAnnotation::Never
    )
  {
    return Some(p0.ty.clone());
  }
  f.body
    .iter()
    .find_map(|e| find_concrete_local_type_in_expr(e, &p0.sym, p0.idx))
    .or(def_recv_fallback)
}

#[cfg(feature = "wasm")]
fn normalize_typed_program_for_perceus(program: &mut calcit::typed_ir::TypedProgram) {
  use calcit::typed_ir::{TypedDefKind, TypedExprKind};

  let mut named_structs = std::collections::HashMap::new();
  let mut named_enums = std::collections::HashMap::new();
  for (ns_arc, module) in &program.modules {
    let ns = ns_arc.as_ref();
    for (def_name, def) in &module.defs {
      match &def.kind {
        TypedDefKind::StructDef(s) => {
          named_structs.insert(format!("{ns}/{def_name}"), s.clone());
        }
        TypedDefKind::EnumDef(e) => {
          named_enums.insert(format!("{ns}/{def_name}"), e.clone());
        }
        _ => {}
      }
    }
  }

  for (ns_arc, module) in &mut program.modules {
    let ns = ns_arc.as_ref();
    for (def_name, def) in &mut module.defs {
      def.schema = expand_perceus_type_aliases_in_ns(&def.schema, ns);
      match &mut def.kind {
        TypedDefKind::Function(f) => {
          normalize_perceus_typed_fn(f, ns);
          if def_name.contains(":impl-") {
            let def_recv = resolve_impl_receiver_type_in_ns(def_name, ns, &named_structs, &named_enums);
            if let Some(concrete_self) = infer_self_from_method_fn(f, def_recv) {
              substitute_self_in_typed_fn(f, &concrete_self);
              def.schema = substitute_self_type_in_ann(&def.schema, &concrete_self);
            }
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          *value_ty = expand_perceus_type_aliases_in_ns(value_ty, ns);
          normalize_perceus_typed_expr(init, ns);
        }
        TypedDefKind::StructDef(s) => {
          let mut cloned = (**s).clone();
          cloned.field_types = Arc::new(
            cloned
              .field_types
              .iter()
              .map(|ft| expand_perceus_type_aliases_in_ns(ft, ns))
              .collect(),
          );
          *s = Arc::new(cloned);
        }
        TypedDefKind::ImplDef(imp) => {
          let def_recv = resolve_impl_receiver_type_in_ns(def_name, ns, &named_structs, &named_enums);
          for (_, m_expr) in &mut imp.methods {
            normalize_perceus_typed_expr(m_expr, ns);
            if let TypedExprKind::Lambda(f) = &mut m_expr.kind
              && let Some(concrete_self) = infer_self_from_method_fn(f, def_recv.clone())
            {
              substitute_self_in_typed_fn(f, &concrete_self);
              m_expr.ty = substitute_self_type_in_ann(&m_expr.ty, &concrete_self);
            }
          }
        }
        TypedDefKind::Const(e) => normalize_perceus_typed_expr(e, ns),
        TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
}

#[cfg(feature = "wasm")]
fn run_perceus_wasm_cli(options: &calcit::wasm::WasmCliOptions, is_wasi: bool) -> Result<(), String> {
  let cmd_label = if is_wasi { "calcit wasi" } else { "calcit wasm" };
  if is_wasi {
    if options.world == calcit::wasm::WasiWorld::Realtime && options.boundary != calcit::wasm::WasmBoundary::Component {
      return Err(
        "E_WASI_WORLD: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world".to_owned(),
      );
    }
    if options.world == calcit::wasm::WasiWorld::Http && options.boundary != calcit::wasm::WasmBoundary::Component {
      return Err("E_WASI_WORLD: `--world http` requires `--boundary component`; WASI Preview 1 has no HTTP proxy world".to_owned());
    }
    if options.emit_core && options.boundary != calcit::wasm::WasmBoundary::Component {
      return Err("E_WASI_EMIT_CORE: `--emit-core` requires `--boundary component`".to_owned());
    }
  } else if options.emit_core {
    return Err("E_WASI_EMIT_CORE: `--emit-core` is only supported for `calcit wasi`".to_owned());
  }
  if let Some(output_file) = options.output_file.as_deref()
    && (output_file.trim().is_empty()
      || output_file.ends_with('/')
      || output_file.ends_with('\\')
      || std::path::Path::new(output_file).is_dir())
  {
    return Err(format!(
      "E_WASM_OUTPUT_PATH: `--output` expects a file path such as `build/program.wasm`, got `{output_file}`; use `--emit-path` for a directory"
    ));
  }

  let started_time = Instant::now();
  let core_snapshot = calcit::load_core_snapshot()?;
  let input_path = PathBuf::from(&options.input);
  calcit::validate_snapshot_path(&input_path)?;
  if !input_path.exists() {
    return Err(format!("{} does not exist", input_path.display()));
  }

  let mut content = fs::read_to_string(&input_path).map_err(|e| format!("Failed to read '{}': {e}", input_path.display()))?;
  strip_shebang(&mut content);
  let input_path_str = input_path.to_string_lossy().to_string();
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse entry file '{}':", input_path.display());
    eprintln!("{e}");
    format!("Failed to parse entry file '{}'", input_path.display())
  })?;
  let mut snapshot = snapshot::load_snapshot_data(&data, &input_path_str)?;
  let project_namespaces: HashSet<String> = snapshot.files.keys().cloned().collect();
  let mut target_namespaces: HashSet<String> = project_namespaces.iter().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();

  snapshot.select_entry(options.entry.as_deref())?;
  if options.entry.is_some() && !calcit::quiet_tool_output() {
    println!("running entry: {}", snapshot.active_entry_name());
  }

  let base_dir = input_path.parent().unwrap_or_else(|| std::path::Path::new("."));
  let module_folder = calcit::project_module_folder(base_dir);
  let required_module_target = if is_wasi {
    match options.world {
      calcit::wasm::WasiWorld::Command => snapshot::ModuleTarget::WasiCommand,
      calcit::wasm::WasiWorld::Http => snapshot::ModuleTarget::WasiHttp,
      calcit::wasm::WasiWorld::Realtime => snapshot::ModuleTarget::WasiRealtime,
    }
  } else {
    snapshot::ModuleTarget::Wasm
  };
  let module_paths = snapshot.active_entry()?.modules.clone();
  let mut loaded_module_namespace_sets: Vec<HashSet<String>> = Vec::with_capacity(module_paths.len());
  for module_path in &module_paths {
    let loaded = calcit::load_module(module_path, base_dir, &module_folder)?;
    if !snapshot::ModuleTarget::supports(&loaded.targets, required_module_target) {
      let declared = loaded
        .targets
        .iter()
        .map(|target| format!(":{}", target.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
      return Err(format!(
        "[{}] module `{}` ({module_path}) declares `:targets` [{declared}], which does not support `:{}`",
        snapshot::MODULE_TARGET_INCOMPATIBLE_ERROR,
        loaded.package,
        required_module_target.as_str()
      ));
    }
    let module_namespaces: HashSet<String> = loaded.files.keys().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();
    target_namespaces.extend(module_namespaces.iter().cloned());
    loaded_module_namespace_sets.push(module_namespaces);
    calcit::merge_project_module_files(&mut snapshot, &loaded, module_path)?;
  }

  apply_strict_feature_policy_defaults(&mut snapshot)?;
  let selected_entry = snapshot.active_entry()?.clone();
  let init_fn = options.init_fn.as_deref().unwrap_or(&selected_entry.init_fn);
  let reload_fn = options.reload_fn.as_deref().unwrap_or(&selected_entry.reload_fn);
  let (init_ns, init_def) = util::string::extract_ns_def(init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(reload_fn)?;

  attach_missing_core_namespaces(&mut snapshot, core_snapshot);
  runner::preprocess::set_project_namespaces(&project_namespaces);
  drop(runner::preprocess::take_advisories());
  push_snapshot_level_advisories(&snapshot, &project_namespaces);
  reject_legacy_quoted_declarations(&snapshot, &project_namespaces)?;

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *prgm = program::extract_program_data(&snapshot)?;
  }

  codegen::set_codegen_mode(true);
  let _perceus_ref_safe_guard = runner::preprocess::PerceusRefSafeModeGuard::enabled();
  let bootstrap_warnings = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();
  runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    &bootstrap_warnings,
    &call_stack,
  )
  .map_err(|e| e.msg)?;

  let code_head_is = |code: &cirru_parser::Cirru, heads: &[&str]| -> bool {
    let inner = match code {
      cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(h)) if h.as_ref() == "quote") => {
        items.get(1).unwrap_or(code)
      }
      other => other,
    };
    matches!(
      inner,
      cirru_parser::Cirru::List(items)
        if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if heads.contains(&head.as_ref()))
    )
  };

  let is_realtime_wasi = is_wasi && options.world == calcit::wasm::WasiWorld::Realtime;
  let is_freestanding_component = !is_wasi && options.boundary == calcit::wasm::WasmBoundary::Component;
  let entry_package_namespaces: HashSet<String> = if project_namespaces.contains(&init_ns) {
    project_namespaces
      .iter()
      .filter(|ns| !ns.ends_with(".$meta") && ns.split('.').next() == init_ns.split('.').next())
      .cloned()
      .collect()
  } else if let Some(module_namespaces) = loaded_module_namespace_sets.iter().find(|set| set.contains(&init_ns)) {
    module_namespaces
      .iter()
      .filter(|ns| ns.split('.').next() == init_ns.split('.').next())
      .cloned()
      .collect()
  } else {
    HashSet::from([init_ns.clone()])
  };
  let is_entry_pkg_ns = |ns: &str| -> bool { entry_package_namespaces.contains(ns) };

  // Compute transitively imported project/module namespaces reachable from `init_ns` and `reload_ns`,
  // skipping unimported negative-test or unrelated namespaces in multi-namespace snapshots.
  let mut reachable_namespaces: HashSet<String> = HashSet::new();
  let mut ns_queue: Vec<String> = Vec::new();
  for seed_ns in [&init_ns, &reload_ns] {
    if target_namespaces.contains(seed_ns.as_str()) && reachable_namespaces.insert(seed_ns.to_string()) {
      ns_queue.push(seed_ns.to_string());
    }
  }
  let is_http_wasi = is_wasi && options.world == calcit::wasm::WasiWorld::Http;
  let is_component_wasi = is_wasi && options.boundary == calcit::wasm::WasmBoundary::Component;
  if is_realtime_wasi || is_http_wasi || is_freestanding_component {
    let seed_heads: &[&str] = if is_realtime_wasi {
      &["defwasm-export", "defwasm-import"]
    } else if is_http_wasi {
      &["defwasm-import"]
    } else {
      &["defwasm-export"]
    };
    for ns in &target_namespaces {
      if is_entry_pkg_ns(ns)
        && let Some(file) = snapshot.files.get(ns)
        && file.defs.values().any(|entry| code_head_is(&entry.code, seed_heads))
        && reachable_namespaces.insert(ns.clone())
      {
        ns_queue.push(ns.clone());
      }
    }
  }
  while let Some(cur_ns) = ns_queue.pop() {
    if let Some(file) = snapshot.files.get(&cur_ns)
      && let Ok(imports) = program::extract_import_map(&file.ns.code, &cur_ns)
    {
      for rule in imports.values() {
        let imported_ns = match rule.as_ref() {
          program::ImportRule::NsAs(ns) | program::ImportRule::NsReferDef(ns, _) | program::ImportRule::NsDefault(ns) => ns.as_ref(),
        };
        if target_namespaces.contains(imported_ns) && reachable_namespaces.insert(imported_ns.to_owned()) {
          ns_queue.push(imported_ns.to_owned());
        }
      }
    }
  }

  let export_all_entry_ns = !is_wasi && options.boundary == calcit::wasm::WasmBoundary::Native;
  let check_warnings = RefCell::new(Vec::new());
  type Pass1Deferred = (Vec<(String, String)>, Vec<(String, String)>, Vec<(String, String, Option<String>)>);
  let (preprocess_res, mut visited_defs) = runner::preprocess::with_visited_defs_trace(|| -> Result<Pass1Deferred, String> {
    runner::preprocess::ensure_ns_def_compiled(&init_ns, &init_def, &check_warnings, &call_stack).map_err(|failure| {
      let headline = failure.headline();
      let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
      format!("WASM preprocessing failed for {init_ns}/{init_def}: {headline}")
    })?;
    if export_all_entry_ns {
      runner::preprocess::ensure_ns_def_compiled(&reload_ns, &reload_def, &check_warnings, &call_stack).map_err(|failure| {
        let headline = failure.headline();
        let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
        format!("WASM preprocessing failed for {reload_ns}/{reload_def}: {headline}")
      })?;
    }

    // Pass 1: preprocess `init_fn`, `reload_fn` (when native), and explicit export/import roots.
    let mut pass1_roots: Vec<(String, String)> = Vec::new();
    let mut deferred_nominals: Vec<(String, String)> = Vec::new();
    let mut deferred_impls: Vec<(String, String, Option<String>)> = Vec::new();
    let mut ordered_namespaces: Vec<&String> = reachable_namespaces.iter().collect();
    ordered_namespaces.sort();
    for ns in &ordered_namespaces {
      let is_entry_ns = ns.as_str() == init_ns.as_str();
      let allow_export_root = (!is_realtime_wasi && !is_freestanding_component) || is_entry_pkg_ns(ns);
      let allow_import_root = is_component_wasi && is_entry_pkg_ns(ns);
      let mut def_names = program::list_source_def_names(ns);
      def_names.sort();
      for def_name in &def_names {
        let entry_opt = snapshot.files.get(ns.as_str()).and_then(|f| {
          let key: &str = def_name;
          f.defs.get(key)
        });
        if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["deftype"])) {
          continue;
        }
        if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["defimpl"])) {
          let target_sym = match entry_opt.map(|e| &e.code) {
            Some(cirru_parser::Cirru::List(items)) => match items.get(1) {
              Some(cirru_parser::Cirru::Leaf(s)) => Some(s.to_string()),
              _ => None,
            },
            _ => None,
          };
          deferred_impls.push((ns.to_string(), def_name.to_string(), target_sym));
          continue;
        }
        // Only freestanding `calcit wasm --boundary native` exports every `defn` in `init_ns`.
        // WASI (`command`, `http`, `realtime`) and Component builds trace from `init_fn`
        // and explicit `defwasm-export` / Component entry-package `defwasm-import` roots.
        let should_preprocess_root = (export_all_entry_ns && is_entry_ns)
          || entry_opt.is_some_and(|entry| {
            (allow_export_root && code_head_is(&entry.code, &["defwasm-export"]))
              || (allow_import_root && code_head_is(&entry.code, &["defwasm-import"]))
          });
        if !should_preprocess_root {
          if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["defstruct", "defenum", "deftrait"])) {
            deferred_nominals.push((ns.to_string(), def_name.to_string()));
          }
          continue;
        }
        pass1_roots.push((ns.to_string(), def_name.to_string()));
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
          let headline = failure.headline();
          let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
          format!("WASM preprocessing failed for {ns}/{def_name}: {headline}")
        })?;
      }
    }
    Ok((pass1_roots, deferred_nominals, deferred_impls))
  });
  let (pass1_roots, deferred_nominals, deferred_impls) = preprocess_res?;
  visited_defs.insert(format!("{init_ns}/{init_def}"));
  for (ns, def_name) in pass1_roots {
    visited_defs.insert(format!("{ns}/{def_name}"));
  }
  // Pass 2: fixed-point preprocess nominal `defstruct`/`defenum`/`deftrait` definitions referenced
  // in the schema or body of any visited definition (e.g. parameter-only structs on `defwasm-export`
  // boundaries), and `defimpl` blocks whose target type is already visited (or a core type),
  // avoiding pulling unreachable `defenum`/`defstruct` definitions (e.g. negative test fixtures) into Typed Core IR.
  fn collect_cirru_leaf_syms(node: &cirru_parser::Cirru, out: &mut HashSet<String>) {
    match node {
      cirru_parser::Cirru::Leaf(s) => {
        out.insert(s.to_string());
      }
      cirru_parser::Cirru::List(items) => {
        for item in items {
          collect_cirru_leaf_syms(item, out);
        }
      }
    }
  }
  fn collect_type_annotation_syms(ann: &calcit::calcit::CalcitTypeAnnotation, out: &mut HashSet<String>) {
    use calcit::calcit::CalcitTypeAnnotation;
    match ann {
      CalcitTypeAnnotation::TypeRef(name, args) => {
        out.insert(name.to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::List(t)
      | CalcitTypeAnnotation::Set(t)
      | CalcitTypeAnnotation::Ref(t, _)
      | CalcitTypeAnnotation::Variadic(t)
      | CalcitTypeAnnotation::Nullable(t, _) => collect_type_annotation_syms(t, out),
      CalcitTypeAnnotation::Map(k, v) => {
        collect_type_annotation_syms(k, out);
        collect_type_annotation_syms(v, out);
      }
      CalcitTypeAnnotation::Tuple(ts) => {
        for t in ts.iter() {
          collect_type_annotation_syms(t, out);
        }
      }
      CalcitTypeAnnotation::Fn(fn_ann) => {
        for a in &fn_ann.arg_types {
          collect_type_annotation_syms(a, out);
        }
        if let Some(rest) = &fn_ann.rest_type {
          collect_type_annotation_syms(rest, out);
        }
        collect_type_annotation_syms(&fn_ann.return_type, out);
      }
      CalcitTypeAnnotation::Struct(s, args) => {
        out.insert(s.name.to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::Enum(e, args) => {
        out.insert(e.name().to_string());
        for a in args.iter() {
          collect_type_annotation_syms(a, out);
        }
      }
      CalcitTypeAnnotation::StructValue(s) | CalcitTypeAnnotation::StructDef(s) => {
        out.insert(s.name.to_string());
      }
      CalcitTypeAnnotation::EnumValue(e) | CalcitTypeAnnotation::EnumDef(e) => {
        out.insert(e.name().to_string());
      }
      CalcitTypeAnnotation::Trait(tr) | CalcitTypeAnnotation::DynTrait(tr) => {
        out.insert(tr.name.to_string());
      }
      CalcitTypeAnnotation::TraitSet(trs) => {
        for tr in trs.iter() {
          out.insert(tr.name.to_string());
        }
      }
      _ => {}
    }
  }
  let mut scanned_for_nominals: HashSet<String> = HashSet::new();
  let mut referenced_type_syms: HashSet<String> = HashSet::new();
  let mut pending_nominals = deferred_nominals;
  let mut pending_impls = deferred_impls;
  loop {
    for fqn in &visited_defs {
      if !scanned_for_nominals.insert(fqn.clone()) {
        continue;
      }
      if let Some((ns, def_name)) = fqn.rsplit_once('/')
        && let Some(entry) = snapshot.files.get(ns).and_then(|f| f.defs.get(def_name))
      {
        collect_type_annotation_syms(entry.schema.as_ref(), &mut referenced_type_syms);
        collect_cirru_leaf_syms(&entry.code, &mut referenced_type_syms);
      }
    }

    let mut ready_defs: Vec<(String, String)> = Vec::new();
    let mut still_pending_nominals: Vec<(String, String)> = Vec::new();
    for (ns, def_name) in pending_nominals {
      let fqn = format!("{ns}/{def_name}");
      if visited_defs.contains(&fqn) {
        continue;
      }
      let is_referenced = referenced_type_syms.contains(&fqn)
        || referenced_type_syms.contains(&def_name)
        || referenced_type_syms
          .iter()
          .any(|sym| sym.rsplit_once('/').is_some_and(|(_, d)| d == def_name));
      if is_referenced {
        ready_defs.push((ns, def_name));
      } else {
        still_pending_nominals.push((ns, def_name));
      }
    }

    let mut still_pending_impls: Vec<(String, String, Option<String>)> = Vec::new();
    for (ns, def_name, target_sym) in pending_impls {
      let is_target_reachable = match target_sym.as_deref() {
        None => true,
        Some(sym) => {
          matches!(
            sym,
            "Number"
              | "String"
              | "Bool"
              | "Tag"
              | "Nil"
              | "Unit"
              | "List"
              | "Map"
              | "Set"
              | "Tuple"
              | "Buffer"
              | "Option"
              | "Result"
              | "FsPath"
          ) || visited_defs.contains(sym)
            || visited_defs.contains(&format!("{ns}/{sym}"))
            || visited_defs.iter().any(|fqn| fqn.rsplit_once('/').is_some_and(|(_, d)| d == sym))
        }
      };
      if is_target_reachable {
        ready_defs.push((ns, def_name));
      } else {
        still_pending_impls.push((ns, def_name, target_sym));
      }
    }
    if ready_defs.is_empty() {
      break;
    }
    let (pass2_res, newly_visited) = runner::preprocess::with_visited_defs_trace(|| -> Result<(), String> {
      for (ns, def_name) in &ready_defs {
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
          let headline = failure.headline();
          let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
          format!("WASM preprocessing failed for {ns}/{def_name}: {headline}")
        })?;
      }
      Ok(())
    });
    pass2_res?;
    for (ns, def_name) in ready_defs {
      visited_defs.insert(format!("{ns}/{def_name}"));
    }
    visited_defs.extend(newly_visited);
    pending_nominals = still_pending_nominals;
    pending_impls = still_pending_impls;
  }
  if export_all_entry_ns {
    visited_defs.insert(format!("{reload_ns}/{reload_def}"));
  } else {
    // Preprocess `reload_fn` and remaining uncompiled definitions in `init_ns` AFTER tracing
    // `visited_defs` so unreachable sibling `defn`s still receive ordinary preprocessing checks
    // without polluting `visited_defs` or short-circuiting `with_visited_defs_trace` caching.
    runner::preprocess::ensure_ns_def_compiled(&reload_ns, &reload_def, &check_warnings, &call_stack).map_err(|failure| {
      let headline = failure.headline();
      let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
      format!("Failed to preprocess `{reload_ns}/{reload_def}`: {headline}")
    })?;
    let mut entry_def_names = program::list_source_def_names(&init_ns);
    entry_def_names.sort();
    for def_name in &entry_def_names {
      let entry_opt = snapshot.files.get(&init_ns).and_then(|f| {
        let key: &str = def_name;
        f.defs.get(key)
      });
      if entry_opt.is_some_and(|entry| code_head_is(&entry.code, &["deftype"])) {
        continue;
      }
      runner::preprocess::ensure_ns_def_compiled(&init_ns, def_name, &check_warnings, &call_stack).map_err(|failure| {
        let headline = failure.headline();
        let _ = call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref());
        format!("Failed to preprocess `{init_ns}/{def_name}`: {headline}")
      })?;
    }
  }

  // Also include any project namespace reached only after macro expansion.
  for fqn in &visited_defs {
    if let Some((ns, _)) = fqn.rsplit_once('/')
      && target_namespaces.contains(ns)
    {
      reachable_namespaces.insert(ns.to_owned());
    }
  }

  let include_core = project_namespaces.contains(calcit::calcit::CORE_NS);
  let (blocking_advisories, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  check_warnings.borrow_mut().extend(blocking_advisories);
  let warnings: Vec<LocatedWarning> = check_warnings
    .into_inner()
    .into_iter()
    .filter(|w| include_core || w.location().ns.as_ref() != calcit::calcit::CORE_NS)
    .collect();
  if !warnings.is_empty() {
    eprintln!("\n{} ({} errors)", "Errors:".red(), warnings.len());
    LocatedWarning::print_list(&warnings);
    return Err(format!("Found {} error(s) during preprocessing", warnings.len()));
  }
  let advisories: Vec<LocatedWarning> = advisories
    .into_iter()
    .filter(|w| include_core || w.location().ns.as_ref() != calcit::calcit::CORE_NS)
    .collect();
  if !advisories.is_empty() {
    eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
    LocatedWarning::print_list(&advisories);
  }

  let compiled = program::clone_reachable_compiled_program_snapshot()?;
  let retained_defs_filter = if export_all_entry_ns { None } else { Some(&visited_defs) };
  calcit_wasm::validate_perceus_target_in_program(
    &compiled,
    &reachable_namespaces,
    retained_defs_filter,
    &init_ns,
    &init_def,
    is_wasi,
  )?;
  let mut typed_program = calcit::typed_ir::lower_compiled_program(&compiled, Some(&reachable_namespaces))?;
  for (ns, module) in &mut typed_program.modules {
    let is_entry_ns = ns.as_ref() == init_ns.as_str();
    let allow_import_retain = is_component_wasi && is_entry_pkg_ns(ns.as_ref());
    let file_opt = snapshot.files.get(ns.as_ref());
    module.defs.retain(|def_name, _| {
      if file_opt
        .and_then(|file| file.defs.get(def_name.as_ref()))
        .is_some_and(|e| code_head_is(&e.code, &["deftype", "defmacro"]))
      {
        return false;
      }
      if (export_all_entry_ns && is_entry_ns) || def_name.contains(":impl-") {
        return true;
      }
      let fqn = format!("{ns}/{def_name}");
      if visited_defs.contains(&fqn) {
        return true;
      }
      file_opt.and_then(|file| file.defs.get(def_name.as_ref())).is_some_and(|e| {
        code_head_is(&e.code, &["defwasm-export"]) || (allow_import_retain && code_head_is(&e.code, &["defwasm-import"]))
      })
    });
  }
  normalize_typed_program_for_perceus(&mut typed_program);

  let wasi_dep_prefix = if is_wasi && options.world == calcit::wasm::WasiWorld::Command {
    "E_WASI_COMMAND_DEPENDENCY: "
  } else {
    ""
  };
  let (_lint_report, lint_errors) = calcit_core::typed_ir_lint::lint_typed_program(&typed_program);
  if !lint_errors.is_empty() {
    let details = lint_errors
      .iter()
      .map(|err| format!("{} [{}]: {}", err.owner, err.kind, err.message))
      .collect::<Vec<_>>()
      .join("\n  - ");
    return Err(format!(
      "{wasi_dep_prefix}{cmd_label} rejected unsupported host or untyped construct(s) in Typed Core IR ({} error(s)):\n  - {}",
      lint_errors.len(),
      details
    ));
  }

  let audit = calcit::typed_ir::audit_static_core_ir(&typed_program);
  if !audit.is_clean_static_core() {
    let mut details = Vec::new();
    for item in &audit.js_host_boundary_expressions {
      details.push(format!("{item} [js-host-boundary]: JS/host boundary construct"));
    }
    for item in &audit.opaque_expressions {
      details.push(format!("{item} [opaque-node]: unsupported opaque construct"));
    }
    for item in &audit.dynamic_expressions {
      details.push(format!("{item} [dynamic-leakage]: untyped Dynamic expression"));
    }
    return Err(format!(
      "{wasi_dep_prefix}{cmd_label} requires portable Static Core IR ({} unsupported construct(s)):\n  - {}",
      details.len(),
      details.join("\n  - ")
    ));
  }

  let wasm_bytes = calcit_wasm::emit_perceus_wasm_module(
    &typed_program,
    &calcit_wasm::PerceusWasmOptions {
      entry: Some((init_ns, init_def)),
      wasi: is_wasi,
      boundary: options.boundary,
      world: options.world,
      emit_core: options.emit_core,
      entry_package_namespaces: Some(entry_package_namespaces),
      ..Default::default()
    },
  )
  .map_err(|err| format!("{cmd_label} failed: {err}"))?;

  let duration_ms = Instant::now().duration_since(started_time).as_micros() as f64 / 1000.0;
  if options.check_only {
    println!("\n{} {}", "✓ Check passed".green().bold(), format!("({duration_ms}ms)").dimmed());
    return Ok(());
  }

  let out_path = if let Some(output_file) = options.output_file.as_deref() {
    let path = PathBuf::from(output_file);
    if let Some(parent) = path.parent()
      && !parent.as_os_str().is_empty()
    {
      fs::create_dir_all(parent).map_err(|e| format!("Failed to create output directory '{}': {e}", parent.display()))?;
    }
    path
  } else {
    let dir = PathBuf::from(&options.emit_path);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create emit directory '{}': {e}", dir.display()))?;
    dir.join("program.wasm")
  };
  fs::write(&out_path, &wasm_bytes).map_err(|e| format!("Failed to write WebAssembly module '{}': {e}", out_path.display()))?;
  println!("emitted: {} ({} bytes, {duration_ms}ms)", out_path.display(), wasm_bytes.len());
  Ok(())
}

/// The public-definition check that `--check-only --ns` runs.
fn run_public_check(
  options: &cli_args::CheckPublicCommand,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<(), String> {
  let emit_preflight_output = options.format == "human" || options.format == "text";
  // Both entry preflight and selected definitions may expand logging macros.
  let _output_guard = ProgramOutputGuard::new(!emit_preflight_output, false);
  public_api_check::run(options, snapshot, project_namespaces)
}

fn run_cli() -> Result<(), String> {
  calcit_cli::set_embedded_agents_doc(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/CalcitAgent.md")));
  // deep non-tail recursion should surface as a Calcit error, not a native stack overflow abort
  calcit::runner::arm_stack_guard(CLI_STACK_SIZE);
  // `args_os` never panics; a non-UTF-8 argument is still reported by argh below.
  let raw_args = std::env::args_os()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect::<Vec<_>>();
  if let Some(error) = cli_handlers::removed_command_error(&raw_args) {
    return Err(error);
  }
  let cli_args: ToplevelCalcit = argh::from_env();
  let active_input = match &cli_args.subcommand {
    Some(CalcitCommand::EmitWasm(command)) => command.input.as_deref().unwrap_or(&cli_args.input),
    Some(CalcitCommand::EmitWasi(command)) => command.input.as_deref().unwrap_or(&cli_args.input),
    _ => &cli_args.input,
  };
  cli_handlers::warn_on_global_temp_snapshot_path(active_input);
  calcit::project_state::set_active_project_directory_from_snapshot(active_input);

  cli_handlers::set_cursor_after_mode(&cli_args.cursor_after)?;

  if cli_args.version {
    println!("{}", cli_args::CALCIT_VERSION);
    return Ok(());
  }

  if let Some(level) = cli_args.tips_level.as_deref() {
    cli_handlers::set_tips_level(level)?;
  }

  if cli_args.tips {
    cli_handlers::set_tips_level("full")?;
  }

  // `CALCIT_PROOF_AUDIT=0` is the same switch for a whole run of fixture
  // programs, such as the repository's check-all in CI.
  let proof_audit_env_off = std::env::var("CALCIT_PROOF_AUDIT").is_ok_and(|value| value == "0");
  runner::preprocess::set_default_proof_audit(!(cli_args.no_proof_audit || proof_audit_env_off));
  let deny_migration_env = std::env::var("CALCIT_DENY_MIGRATION_WARNINGS").is_ok_and(|value| value == "1");
  runner::preprocess::set_deny_migration_warnings(cli_args.deny_migration_warnings || deny_migration_env);

  if cli_args.keep_going && !cli_args.check_only {
    return Err("`--keep-going` requires `--check-only`.".to_owned());
  }
  if cli_args.all_defs && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("`--all-defs` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.all_defs && cli_args.incremental {
    return Err(
      "`--check-only --all-defs` does not support `--incremental`; the all-definitions scope is always checked cold.".to_owned(),
    );
  }
  // all-defs reports per definition, so it always uses the structured keep-going pass
  let keep_going = cli_args.keep_going || cli_args.all_defs;
  if cli_args.incremental && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--incremental` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.incremental && cli_args.keep_going {
    return Err(
      "`--check-only --incremental` does not support `--keep-going`; use the uncached structured diagnostic pass.".to_owned(),
    );
  }
  // `--check-only --ns` checks every definition of the selected public namespaces.
  let public_check_scope = !cli_args.ns.is_empty();
  if public_check_scope && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--ns` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.deps && !public_check_scope {
    return Err("Top-level `--deps` requires `--check-only --ns <ns>`.".to_owned());
  }
  if cli_args.summary_only && !public_check_scope && !keep_going {
    return Err(
      "Top-level `--summary-only` requires `--check-only --ns <ns>`, `--check-only --keep-going`, or `--check-only --all-defs`."
        .to_owned(),
    );
  }
  if cli_args.failures_only
    && (!cli_args.check_only || !cli_args.summary_only || !keep_going || public_check_scope || cli_args.subcommand.is_some())
  {
    return Err("`--failures-only` requires direct `--check-only --summary-only` with `--all-defs` or `--keep-going`.".to_owned());
  }
  if public_check_scope && (keep_going || cli_args.incremental) {
    return Err(
      "`--check-only --ns` checks the selected namespaces cold and reports every definition; drop `--keep-going`, `--all-defs`, and `--incremental`."
        .to_owned(),
    );
  }
  if cli_args.static_core && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--static-core` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.static_core && cli_args.incremental {
    return Err(
      "`--check-only --static-core` does not support `--incremental`; portable Static Core checking always runs cold.".to_owned(),
    );
  }
  if cli_args.format != "human" && !(cli_args.check_only && (keep_going || public_check_scope)) {
    return Err(
      "Top-level `--format` is only available with `--check-only --keep-going` or `--check-only --ns`; for a subcommand, put `--format` after the subcommand (for example `calcit query def <target> --format edn`)."
        .to_owned(),
    );
  }

  // Query/analyze commands may run preprocessing before the normal program-loading path.
  // Strict diagnostics are always on; `--strict-types` only restates them.
  runner::preprocess::set_warn_dyn_method(true);
  runner::preprocess::set_strict_types(true);
  runner::preprocess::set_verbose_preprocess(cli_args.verbose);
  cli_handlers::set_verbose_mutation_output(cli_args.verbose);
  let _macro_metrics_report = runner::macro_metrics::ReportOnDrop::new(cli_args.macro_metrics);
  #[cfg(not(target_arch = "wasm32"))]
  let _ffi_metrics_report = injection::FfiMetricsReportOnDrop::new(cli_args.ffi_metrics);
  let macro_cache_enabled = cli_args.watch
    || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(options)) if options.watch)
    || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitIr(options)) if options.watch);
  runner::macro_cache::reset(macro_cache_enabled);

  if cli_handlers::should_echo_command(&cli_args) {
    cli_handlers::suppress_command_guidance();
    calcit::set_quiet_tool_output(true);
    cli_handlers::print_command_echo(&cli_args);
  }
  if cli_args.check_only && (keep_going || public_check_scope) {
    cli_handlers::suppress_command_guidance();
    calcit::set_quiet_tool_output(true);
  }
  // The echo above shows what the user typed; dispatch then uses the analyzer that owns the view.
  let (cli_args, analyze_view) = cli_handlers::normalize_consolidated_views(cli_args)?;
  // The dynamic-method report lists every dispatch that strict checking would
  // reject at its first occurrence, so it preprocesses without strict promotion.
  // It is a read-only migration report and never decides whether code passes.
  let _scan_context =
    matches!(analyze_view, Some(AnalyzeView::DynamicMethods(_))).then(runner::preprocess::dynamic_method_report_context);

  builtins::effects::init_effects_states();

  #[cfg(not(target_arch = "wasm32"))]
  {
    injection::init_async_runtime()?;
    injection::inject_platform_apis();
  }

  if cli_args.check_only && cli_args.incremental {
    if cli_args.strict_typed_ir || calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
      return Err(
        "`--check-only --incremental` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; run `calcit --check-only --strict-typed-ir` instead."
          .to_owned(),
      );
    }
    let (mut snapshot, input_cache, project_namespaces) =
      analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
    input_cache.ensure_complete()?;
    apply_strict_feature_policy_defaults(&mut snapshot)?;
    let entries = analysis_program_entries(&snapshot, cli_args.init_fn.as_deref(), cli_args.reload_fn.as_deref())?;
    reject_legacy_quoted_declarations(&snapshot, &project_namespaces)?;
    // The cold check reports the same snapshot-level diagnostics as a plain
    // `--check-only`, so `--incremental` cannot pass a bare broad type (#2504).
    push_snapshot_level_advisories(&snapshot, &project_namespaces);
    let stats = analysis_cache::run_incremental_strict_check(&snapshot, &cli_args.input, &entries, input_cache, || {
      *program::PROGRAM_CODE_DATA.write().expect("open program data for strict check") = program::extract_program_data(&snapshot)?;
      let builtin_warnings = RefCell::new(Vec::new());
      runner::preprocess::ensure_ns_def_compiled(
        calcit::calcit::CORE_NS,
        calcit::calcit::BUILTIN_IMPLS_ENTRY,
        &builtin_warnings,
        &CallStackList::default(),
      )
      .map_err(|failure| failure.msg)?;
      run_check_only(&entries)
    })?;
    if stats.preprocessing_cached {
      // A warm cache skips compiling, but the snapshot-level diagnostics
      // queued above may come from definitions outside the cached closure.
      let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
      report_broad_type_errors(broad_type_errors)?;
      if !advisories.is_empty() {
        eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
        LocatedWarning::print_list(&advisories);
      }
      eprintln!("{}", "Check-only mode: validating code...".dimmed());
      println!(
        "  {} {}",
        "✓".green(),
        format!("{} preprocessed (cached)", entries.init_fn).dimmed()
      );
      println!(
        "  {} {}",
        "✓".green(),
        format!("{} preprocessed (cached)", entries.reload_fn).dimmed()
      );
      println!("\n{}", "✓ Check passed (cached)".green().bold());
    }
    print_open_family_summary();
    print!("{}", stats.human_line());
    return Ok(());
  }

  // Handle standalone commands that don't need full program loading
  match &cli_args.subcommand {
    #[cfg(feature = "wasm")]
    Some(CalcitCommand::EmitWasm(command)) => {
      let explicit_top_emit_path = raw_args
        .iter()
        .skip(1)
        .take_while(|arg| arg.as_str() != "wasm")
        .any(|arg| arg == "--emit-path" || arg.starts_with("--emit-path="));
      let mut options = resolve_public_wasm_options(
        &cli_args,
        explicit_top_emit_path,
        command.input.as_deref(),
        command.emit_path.as_deref(),
        command.output.as_deref(),
        command.init_fn.as_deref(),
        command.reload_fn.as_deref(),
        command.entry.as_deref(),
        command.check_only,
      )?;
      options.boundary = command.boundary.parse()?;
      if command.perceus && command.legacy_wasm {
        return Err("cannot combine `--perceus` with `--legacy-wasm` on `calcit wasm`".to_owned());
      }
      let use_legacy = command.legacy_wasm
        || (!command.perceus && std::env::var("CALCIT_LEGACY_WASM").is_ok_and(|v| matches!(v.trim(), "1" | "true")));
      if use_legacy {
        return calcit::wasm::run(&options, calcit::wasm::WasmTarget::Core);
      }
      return run_perceus_wasm_cli(&options, false);
    }
    #[cfg(feature = "wasm")]
    Some(CalcitCommand::EmitWasi(command)) => {
      let explicit_top_emit_path = raw_args
        .iter()
        .skip(1)
        .take_while(|arg| arg.as_str() != "wasi")
        .any(|arg| arg == "--emit-path" || arg.starts_with("--emit-path="));
      let mut options = resolve_public_wasm_options(
        &cli_args,
        explicit_top_emit_path,
        command.input.as_deref(),
        command.emit_path.as_deref(),
        command.output.as_deref(),
        command.init_fn.as_deref(),
        command.reload_fn.as_deref(),
        command.entry.as_deref(),
        command.check_only,
      )?;
      options.world = command.world.parse()?;
      options.emit_core = command.emit_core;
      options.boundary = command.boundary.parse()?;
      if command.perceus && command.legacy_wasm {
        return Err("cannot combine `--perceus` with `--legacy-wasm` on `calcit wasi`".to_owned());
      }
      let use_legacy = command.legacy_wasm
        || (!command.perceus && std::env::var("CALCIT_LEGACY_WASM").is_ok_and(|v| matches!(v.trim(), "1" | "true")));
      if use_legacy {
        return calcit::wasm::run(&options, calcit::wasm::WasmTarget::Wasi);
      }
      return run_perceus_wasm_cli(&options, true);
    }
    #[cfg(not(feature = "wasm"))]
    Some(CalcitCommand::EmitWasm(_)) | Some(CalcitCommand::EmitWasi(_)) => {
      return Err("WASM and WASI code generation are disabled in this Calcit build; install a WASM-enabled release or build with `--features wasm`.".to_owned());
    }
    Some(CalcitCommand::Query(query_cmd)) => {
      return cli_handlers::handle_query_command(query_cmd, &cli_args.input, cli_args.entry.as_deref());
    }
    Some(CalcitCommand::Docs(docs_cmd)) => {
      return cli_handlers::handle_docs_command(docs_cmd);
    }
    Some(CalcitCommand::Cirru(cirru_cmd)) => {
      return cli_handlers::handle_cirru_command(cirru_cmd);
    }
    Some(CalcitCommand::Edit(edit_cmd)) => {
      return cli_handlers::handle_edit_command(edit_cmd, &cli_args.input);
    }
    Some(CalcitCommand::Tree(tree_cmd)) => {
      return cli_handlers::handle_tree_command(tree_cmd, &cli_args.input);
    }
    Some(CalcitCommand::Cursor(cursor_cmd)) => {
      return cli_handlers::handle_cursor_command(cursor_cmd, &cli_args.input);
    }
    Some(CalcitCommand::Config(config_cmd)) => {
      return cli_handlers::handle_config_command(config_cmd, &cli_args.input);
    }
    Some(CalcitCommand::Ffi(ffi_cmd)) => {
      return cli_handlers::handle_ffi_command(ffi_cmd, &cli_args.input);
    }
    Some(CalcitCommand::Analyze(_)) if analyze_view.is_some() => match analyze_view.as_ref().expect("checked above") {
      AnalyzeView::Coverage(options) => {
        let (mut snapshot, input_cache) = if options.incremental {
          let (snapshot, stats, _) =
            analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
          (snapshot, Some(stats))
        } else {
          (
            cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?,
            None,
          )
        };
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        return run_check_types(options, &snapshot, &cli_args.input, input_cache);
      }
      AnalyzeView::CallGraphDiff(diff_cmd) => {
        return cli_handlers::handle_call_graph_diff_command(diff_cmd, &cli_args.input);
      }
      AnalyzeView::DynamicMethods(options) if options.incremental => {
        let (mut snapshot, input_cache, project_namespaces) =
          analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
        input_cache.ensure_complete()?;
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        let entries = analysis_program_entries(&snapshot, cli_args.init_fn.as_deref(), cli_args.reload_fn.as_deref())?;
        return run_dynamic_methods(
          options,
          &entries,
          &snapshot,
          &project_namespaces,
          &cli_args.input,
          Some(input_cache),
        );
      }
      AnalyzeView::DeprecatedCalls(options) => {
        let mut snapshot = cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?;
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        return run_deprecated(options, &snapshot);
      }
      AnalyzeView::DynamicMethods(_) | AnalyzeView::CountCalls(_) | AnalyzeView::EffectsGraph(_) => {}
    },
    Some(CalcitCommand::Analyze(analyze_cmd)) => match &analyze_cmd.subcommand {
      AnalyzeSubcommand::ProgramDiff(diff_cmd) => {
        return cli_handlers::handle_program_diff_command(diff_cmd, &cli_args.input);
      }
      AnalyzeSubcommand::WeakTypes(options) => {
        if !options.schema_evidence {
          let (mut snapshot, input_cache) = if options.incremental {
            let (snapshot, stats, _) =
              analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
            (snapshot, Some(stats))
          } else {
            (
              cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?,
              None,
            )
          };
          apply_strict_feature_policy_defaults(&mut snapshot)?;
          if options.ffi_evidence {
            let program_data = program::extract_program_data_silent(&snapshot)?;
            *program::PROGRAM_CODE_DATA.write().expect("open program data for FFI evidence") = program_data;
          }
          return run_weak_types(options, &snapshot, &cli_args.input, input_cache);
        }
      }
      AnalyzeSubcommand::Verify(options) => {
        return verification::run(options, &cli_args.input);
      }
      _ => {}
    },
    _ => {}
  }

  let mut eval_once = false;
  let is_eval_mode = matches!(&cli_args.subcommand, Some(CalcitCommand::Eval(_)));
  let assets_watch = cli_args.watch_dir.to_owned();

  if !calcit::quiet_tool_output() {
    eprintln!("{}", format!("calcit version: {}", cli_args::CALCIT_VERSION).dimmed());
  }

  // get dirty functions injected
  #[cfg(not(target_arch = "wasm32"))]
  injection::set_trace_ffi(cli_args.trace_ffi);

  let core_snapshot = calcit::load_core_snapshot()?;

  let mut snapshot = snapshot::Snapshot::default(); // placeholder data
  let mut project_namespaces: HashSet<String> = HashSet::new();

  if cli_args.disable_stack {
    call_stack::set_using_stack(false);
    if !calcit::quiet_tool_output() {
      println!("stack trace disabled.")
    }
  }

  // Fix consumes compiled evidence, so serialize before loading that evidence.
  let _fix_writer = if matches!(&cli_args.subcommand, Some(CalcitCommand::Fix(options)) if options.apply) {
    Some(calcit::util::atomic_write::SnapshotWriteGuard::acquire(&cli_args.input)?)
  } else {
    None
  };
  let input_path = PathBuf::from(&cli_args.input);
  let input_path_str = input_path.to_string_lossy().to_string();
  let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit::project_module_folder(base_dir);
  let mut js_namespace_sources: HashMap<String, calcit::JsNamespaceSource> = HashMap::new();
  if !calcit::quiet_tool_output() {
    eprintln!("{}", format!("project module folder: {}", module_folder.display()).dimmed());
  }

  if let Some(CalcitCommand::Eval(ref command)) = cli_args.subcommand {
    eval_once = true;
    let snippet = match (&command.snippet, command.stdin) {
      (Some(_), true) => return Err("Choose either a positional snippet or `calcit eval --stdin`, not both.".to_string()),
      (Some(snippet), false) => snippet.clone(),
      (None, true) => {
        let mut snippet = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut snippet).map_err(|e| format!("Failed to read from stdin: {e}"))?;
        if snippet.trim().is_empty() {
          return Err("No snippet read from stdin for `calcit eval --stdin`.".to_string());
        }
        snippet
      }
      (None, false) => return Err("No snippet provided. Pass a positional snippet or use `calcit eval --stdin`.".to_string()),
    };
    let mut main_file = snapshot::create_file_from_snippet(&snippet)?;
    // Explicit eval dependencies have no authoritative project package to filter
    // or prefer. Merge their namespaces strictly before installing the snippet.
    let snippet_package = std::mem::take(&mut snapshot.package);
    let mut eval_module_paths = HashSet::new();
    let mut inherited_type_slots: HashMap<String, (String, String)> = HashMap::new();

    for module_path in &command.dep {
      // Reuse equivalent directory aliases without changing the first source.
      // A file-only symlink can have a different JS resource directory, so
      // canonicalize the containing directory rather than the Snapshot file.
      let (_, module_snapshot_path, _) = calcit::resolve_module_snapshot_path(module_path, base_dir, &module_folder);
      let module_identity = module_snapshot_path
        .parent()
        .and_then(|parent| parent.join(".").canonicalize().ok())
        .zip(module_snapshot_path.file_name())
        .map(|(parent, name)| parent.join(name));
      if module_identity.as_ref().is_some_and(|path| !eval_module_paths.insert(path.clone())) {
        continue;
      }
      let loaded = calcit::load_module_with_sources(module_path, base_dir, &module_folder)?;
      for (namespace, source) in loaded.namespace_sources {
        if let Some(previous) = js_namespace_sources.insert(namespace.clone(), source.clone())
          && previous != source
        {
          return Err(format!(
            "namespace `{namespace}` has conflicting JS FFI source owners: {previous:?} and {source:?}"
          ));
        }
      }
      calcit::merge_module_files(&mut snapshot, &loaded.snapshot, module_path)?;
      if let Some(dep_entry) = loaded.snapshot.entries.get(snapshot::DEFAULT_ENTRY_NAME) {
        inherit_eval_dep_type_slots(&mut inherited_type_slots, &dep_entry.type_slots, module_path)?;
      }
    }
    snapshot.package = snippet_package;
    // Keep the historical namespace when available, without replacing a loaded
    // application's app.main (or any other existing namespace).
    let mut eval_namespace = String::from("app.main");
    let mut suffix = 0;
    while snapshot.files.contains_key(&eval_namespace) {
      eval_namespace = format!("app.__calcit_eval_{suffix}__");
      suffix += 1;
    }
    if let Cirru::List(items) = &mut main_file.ns.code {
      items[1] = Cirru::leaf(eval_namespace.as_str());
    }
    let entry = snapshot.entries.get_mut(snapshot::DEFAULT_ENTRY_NAME).expect("default eval entry");
    for (slot, (binding, _)) in inherited_type_slots {
      entry.type_slots.entry(slot).or_insert(binding);
    }
    entry.init_fn = format!("{eval_namespace}/main!");
    entry.reload_fn = format!("{eval_namespace}/reload!");
    snapshot.files.insert(eval_namespace.clone(), main_file);
    project_namespaces.insert(eval_namespace);
  } else {
    calcit::validate_snapshot_path(&input_path)?;
    if !input_path.exists() {
      return Err(format!("{} does not exist", input_path.display()));
    }
    // load entry file
    let mut content = fs::read_to_string(&input_path).unwrap_or_else(|_| panic!("expected Cirru snapshot: {}", input_path.display()));
    strip_shebang(&mut content);
    let data = cirru_edn::parse(&content).map_err(|e| {
      eprintln!("\nFailed to parse entry file '{}':", input_path.display());
      eprintln!("{e}");
      format!("Failed to parse entry file '{}'", input_path.display())
    })?;
    // println!("reading: {}", content);
    snapshot = snapshot::load_snapshot_data(&data, &input_path_str)?;
    project_namespaces.extend(snapshot.files.keys().cloned());

    snapshot.select_entry(cli_args.entry.as_deref())?;
    if cli_args.entry.is_some() && !calcit::quiet_tool_output() {
      println!("running entry: {}", snapshot.active_entry_name());
    }

    // Project-wide checks and fixes visit definitions outside the selected entry.
    let active_entry_modules = snapshot.active_entry()?.modules.clone();
    let required_module_target = match &cli_args.subcommand {
      Some(CalcitCommand::EmitWasi(options)) => snapshot::ModuleTarget::from_wasi_world(&options.world),
      Some(CalcitCommand::EmitWasm(_)) => Some(snapshot::ModuleTarget::Wasm),
      _ => snapshot.active_entry()?.target.map(snapshot::ModuleTarget::from_snapshot_target),
    };
    let mut module_paths = active_entry_modules.clone();
    if cli_args.all_defs
      || matches!(&cli_args.subcommand, Some(CalcitCommand::Fix(options)) if options.ns.is_none())
      || matches!(
        &cli_args.subcommand,
        Some(CalcitCommand::Analyze(analyze_cmd)) if matches!(analyze_cmd.subcommand, AnalyzeSubcommand::TypedIr(_))
      )
    {
      let mut entry_names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
      entry_names.sort();
      for name in entry_names {
        let entry = snapshot.entries.get(&name).expect("entry name came from snapshot");
        for module_path in &entry.modules {
          if !module_paths.contains(module_path) {
            module_paths.push(module_path.clone());
          }
        }
      }
    }
    for module_path in &module_paths {
      let loaded = calcit::load_module_with_sources(module_path, base_dir, &module_folder)?;
      if active_entry_modules.contains(module_path)
        && let Some(required) = required_module_target
        && !snapshot::ModuleTarget::supports(&loaded.snapshot.targets, required)
      {
        let declared = loaded
          .snapshot
          .targets
          .iter()
          .map(|target| format!(":{}", target.as_str()))
          .collect::<Vec<_>>()
          .join(", ");
        return Err(format!(
          "[{}] module `{}` ({module_path}) declares `:targets` [{declared}], which does not support `:{}`",
          snapshot::MODULE_TARGET_INCOMPATIBLE_ERROR,
          loaded.snapshot.package,
          required.as_str()
        ));
      }
      for (namespace, source) in loaded.namespace_sources {
        if let Some(previous) = js_namespace_sources.insert(namespace.clone(), source.clone())
          && previous != source
        {
          return Err(format!(
            "namespace `{namespace}` has conflicting JS FFI source owners: {previous:?} and {source:?}"
          ));
        }
      }
      calcit::merge_project_module_files(&mut snapshot, &loaded.snapshot, module_path)?;
    }
  }
  for namespace in &project_namespaces {
    if !snapshot.files.get(namespace).is_some_and(|file| {
      file.defs.values().any(|entry| {
        entry
          .ffi
          .as_ref()
          .is_some_and(|ffi| calcit::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
      })
    }) {
      continue;
    }
    js_namespace_sources.insert(
      namespace.clone(),
      calcit::JsNamespaceSource {
        module: snapshot.package.clone(),
        version: calcit::module_manifest_version(base_dir)?.unwrap_or_else(|| snapshot.version.clone()),
        root: if base_dir.as_os_str().is_empty() {
          PathBuf::from(".")
        } else {
          base_dir.to_path_buf()
        },
      },
    );
  }
  apply_strict_feature_policy_defaults(&mut snapshot)?;
  let selected_entry = snapshot.active_entry()?.clone();
  let configured_run_mode = selected_entry.mode;
  let watch_js = should_emit_js(&cli_args.subcommand, configured_run_mode)
    && match &cli_args.subcommand {
      Some(CalcitCommand::EmitJs(options)) => options.watch,
      _ => cli_args.watch,
    };
  let js_ffi_watch_files = if watch_js {
    collect_js_ffi_watch_files(&snapshot, &js_namespace_sources)?
  } else {
    HashSet::new()
  };
  codegen::emit_js::configure_js_namespace_sources(js_namespace_sources)?;
  let config_init = selected_entry.init_fn;
  let config_reload = selected_entry.reload_fn;
  let init_fn = cli_args.init_fn.as_deref().unwrap_or(&config_init);
  let reload_fn = cli_args.reload_fn.as_deref().unwrap_or(&config_reload);
  let (init_ns, init_def) = util::string::extract_ns_def(init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(reload_fn)?;
  let entries: ProgramEntries = ProgramEntries {
    init_fn: Arc::from(init_fn),
    reload_fn: Arc::from(reload_fn),
    init_def: init_def.into(),
    init_ns: init_ns.into(),
    reload_ns: reload_ns.into(),
    reload_def: reload_def.into(),
  };

  // Attach built-in core namespaces without replacing a source Snapshot's own
  // calcit.core entries. This matters when developing and testing calcit-core.cirru
  // with an older globally installed `calcit` binary.
  attach_missing_core_namespaces(&mut snapshot, core_snapshot);
  runner::preprocess::set_project_namespaces(&project_namespaces);
  push_snapshot_level_advisories(&snapshot, &project_namespaces);
  reject_legacy_quoted_declarations(&snapshot, &project_namespaces)?;
  if matches!(&cli_args.subcommand, Some(CalcitCommand::EmitIr(_))) {
    codegen::ir_sources::install_ir_sources(&snapshot, &cli_args.input, &project_namespaces);
  }

  // now global states
  {
    let mut prgm = { program::PROGRAM_CODE_DATA.write().expect("open program data") };
    *prgm = program::extract_program_data(&snapshot)?;
  }

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  // make sure builtin classes are touched
  runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    check_warnings,
    &CallStackList::default(),
  )
  .map_err(|e| e.msg)?;

  // Check-only mode: just preprocess/validate without execution or codegen
  let check_only = cli_args.check_only || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(js_opts)) if js_opts.check_only);

  if check_only {
    eval_once = true;
  }

  if is_eval_mode && !check_only {
    run_check_only_without_proof(&entries, true)?;
  }

  let use_configured_js_mode = should_emit_js(&cli_args.subcommand, configured_run_mode);
  let js_emit_path = resolved_js_emit_path(&cli_args);

  if !check_only && !is_eval_mode && (cli_args.subcommand.is_none() || use_configured_js_mode) {
    run_entry_proof_preflight(&entries, use_configured_js_mode.then_some(js_emit_path))?;
  }

  let _static_core = (check_only && cli_args.static_core).then(runner::preprocess::StaticCoreModeGuard::enabled);
  let _native_typed_ir = (cli_args.strict_typed_ir || calcit::typed_ir_eval::native_typed_ir_mode_enabled())
    .then(|| calcit::typed_ir_eval::NativeTypedIrGuard::enabled_with_eval_wrapper(is_eval_mode));

  let task = if check_only && public_check_scope {
    if calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
      return Err(
        "`--check-only --ns` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; use `calcit --check-only --strict-typed-ir` for entry verification or `calcit analyze typed-ir --strict --ns <ns>` for namespace-wide Typed Core verification."
          .to_owned(),
      );
    }
    let options = cli_args::CheckPublicCommand {
      ns: cli_args.ns.clone(),
      format: cli_args.format.clone(),
      deps: cli_args.deps,
      summary_only: cli_args.summary_only,
      static_core: cli_args.static_core,
    };
    run_public_check(&options, &snapshot, &project_namespaces)
  } else if check_only {
    if cli_args.keep_going || cli_args.all_defs {
      if calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
        return Err(
          "`--check-only --keep-going` / `--all-defs` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; use `calcit --check-only --strict-typed-ir` or `calcit analyze typed-ir --strict`."
            .to_owned(),
        );
      }
      let all_defs_scope = cli_args
        .all_defs
        .then(|| strict_check::AllDefsScope::from_snapshot(&snapshot, &project_namespaces, &entries))
        .transpose()?;
      strict_check::run(
        &entries,
        &cli_args.format,
        all_defs_scope.as_ref(),
        cli_args.summary_only,
        cli_args.failures_only,
      )
    } else if matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(_))) {
      run_js_check_only(&entries).inspect(|_| print_open_family_summary())
    } else if calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
      run_strict_typed_ir_check_only(&entries).inspect(|_| print_open_family_summary())
    } else {
      // Only the plain check-only report carries the open-type summary.
      run_check_only(&entries).inspect(|_| print_open_family_summary())
    }
  } else if let Some(CalcitCommand::Fix(fix_options)) = &cli_args.subcommand {
    eval_once = true;
    cli_handlers::handle_fix_command(fix_options, &snapshot, &project_namespaces, &cli_args.input)
  } else if let Some(CalcitCommand::Test(test_options)) = &cli_args.subcommand {
    eval_once = true;
    run_tests(test_options, &snapshot, &project_namespaces)
  } else if use_configured_js_mode || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(_))) {
    let watch = match &cli_args.subcommand {
      Some(CalcitCommand::EmitJs(options)) => options.watch,
      _ => cli_args.watch,
    };
    if !watch {
      // `calcit js` defaults to once mode; use --watch/-w to keep watching
      eval_once = true;
    }
    if cli_args.skip_arity_check {
      codegen::set_code_gen_skip_arity_check(true);
    }
    run_codegen_with_timeout(
      &entries,
      js_emit_path,
      js_codegen_target(&cli_args.subcommand),
      cli_args.timeout,
      cli_args.verbose,
    )
  } else if let Some(CalcitCommand::EmitIr(ir_options)) = &cli_args.subcommand {
    if !ir_options.watch {
      // `calcit ir` defaults to once mode; use --watch/-w to keep watching
      eval_once = true;
    }
    run_codegen_with_timeout(
      &entries,
      &cli_args.emit_path,
      CodegenTarget::Ir(ir_emit_options(ir_options)),
      cli_args.timeout,
      cli_args.verbose,
    )
  } else if let Some(view) = analyze_view
    .as_ref()
    .filter(|_| matches!(&cli_args.subcommand, Some(CalcitCommand::Analyze(_))))
  {
    eval_once = true;
    match view {
      AnalyzeView::CountCalls(count_call_options) => run_count_calls(&entries, count_call_options),
      AnalyzeView::EffectsGraph(effects_graph_options) => run_effects_graph(&entries, effects_graph_options),
      AnalyzeView::DynamicMethods(options) => {
        run_dynamic_methods(options, &entries, &snapshot, &project_namespaces, &cli_args.input, None)
      }
      AnalyzeView::CallGraphDiff(_) | AnalyzeView::DeprecatedCalls(_) | AnalyzeView::Coverage(_) => {
        unreachable!("call-graph --diff and weak-types --only deprecated-call|coverage return before the snapshot loads")
      }
    }
  } else if let Some(CalcitCommand::Analyze(analyze_cmd)) = &cli_args.subcommand {
    eval_once = true;
    match &analyze_cmd.subcommand {
      AnalyzeSubcommand::CallGraph(call_graph_options) => run_call_graph(&entries, call_graph_options, &snapshot),
      AnalyzeSubcommand::ProgramDiff(diff_options) => cli_handlers::handle_program_diff_command(diff_options, &cli_args.input),
      AnalyzeSubcommand::CheckExamples(check_options) => run_check_examples(
        &check_options.ns,
        check_options.definition.as_deref(),
        check_options.js,
        &cli_args.emit_path,
        &snapshot,
      ),
      AnalyzeSubcommand::WeakTypes(weak_type_options) => run_weak_types(
        weak_type_options,
        &snapshot,
        &cli_args.input,
        weak_type_options
          .incremental
          .then(|| analysis_cache::InputCacheStats::bypassed("schema-evidence-requires-preprocessing")),
      ),
      AnalyzeSubcommand::Verify(options) => verification::run(options, &cli_args.input),
      AnalyzeSubcommand::TypedIr(options) => calcit_cli::typed_ir_audit::run(options, &snapshot, &project_namespaces),
    }
  } else {
    if !cli_args.watch {
      // direct run defaults to once mode; use --watch/-w to keep watching
      eval_once = true;
    }
    let started_time = Instant::now();

    calcit::run_program_with_docs(entries.init_ns.to_owned(), entries.init_def.to_owned(), &[])
      .map_err(|e| {
        LocatedWarning::print_list(&e.warnings);
        e.msg
      })
      .map(|v| {
        let duration = Instant::now().duration_since(started_time);
        let timing = format!("took {}ms: ", duration.as_micros() as f64 / 1000.0);
        if is_eval_mode {
          // eval explicitly queries a value; preserve its existing result output.
          println!("{}{}", timing.dimmed(), v);
        } else {
          eprintln!("{}{}", timing.dimmed(), v);
        }
      })
  };

  let task_result = if eval_once {
    if task.is_err() {
      // Evaluation failures can leave native tasks behind. Enter the same
      // bounded cleanup path used by Ctrl-C before returning the error.
      runner::track::request_shutdown();
    }
    task
  } else {
    // error are only printed in watch mode
    match task {
      Ok(_) => {}
      Err(e) => {
        eprintln!("\nfailed to run, {e}");
      }
    }
    Ok(())
  };

  if !eval_once {
    runner::track::track_task_add();
    let args = cli_args.clone();
    std::thread::spawn(move || watch_files(entries, args, assets_watch, js_ffi_watch_files, configured_run_mode));
  }
  #[cfg(not(target_arch = "wasm32"))]
  {
    let async_result = injection::exit_when_async_cleared(eval_once);
    if task_result.is_err()
      && let Err(error) = &async_result
    {
      eprintln!("[Error] async shutdown failed: {error}");
    }
    task_result.and(async_result)
  }
  #[cfg(target_arch = "wasm32")]
  {
    runner::track::exit_when_cleared();
    task_result
  }
}

#[derive(Debug, Clone)]
struct RunnableTest {
  namespace: String,
  definition: String,
  name: String,
  synthetic_definition: String,
  code: Cirru,
}

impl RunnableTest {
  fn id(&self) -> String {
    format!("{}/{}#{}", self.namespace, self.definition, self.name)
  }
}

#[derive(Debug, serde::Serialize)]
struct TestReportRow {
  id: String,
  status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  duration_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
}

#[derive(Debug, serde::Serialize)]
struct TestReport {
  schema_version: u32,
  command: &'static str,
  mode: &'static str,
  detail: &'static str,
  selected: usize,
  executed: usize,
  passed: usize,
  failed: usize,
  duration_ms: f64,
  tests: Vec<TestReportRow>,
}

fn emit_test_report(format: cli_handlers::StructuredOutputFormat, report: &TestReport) {
  let json = serde_json::to_string(report).expect("test report should serialize");
  if let Err(error) = format.print_json_text(&json) {
    eprintln!("{error}");
  }
}

fn make_test_report(
  mode: &'static str,
  tests: &[RunnableTest],
  passed: usize,
  failed: usize,
  duration_ms: f64,
  summary_only: bool,
  rows: Vec<TestReportRow>,
) -> TestReport {
  TestReport {
    schema_version: 1,
    command: "test",
    mode,
    detail: if summary_only { "summary" } else { "full" },
    selected: tests.len(),
    executed: passed + failed,
    passed,
    failed,
    duration_ms,
    tests: rows,
  }
}

fn run_tests(options: &TestCommand, snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse(&options.format, "test")?;
  let json_mode = output_format != cli_handlers::StructuredOutputFormat::Human;
  let _output_guard = ProgramOutputGuard::new(json_mode, options.summary_only);
  let scope = options.target.as_deref().map(parse_test_scope).transpose()?;
  if let Some((namespace, definition)) = &scope {
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Test namespace `{namespace}` not found"))?;
    if let Some(definition) = definition
      && !file.defs.contains_key(definition)
    {
      return Err(format!("Test definition `{namespace}/{definition}` not found"));
    }
  }
  let affected_ids = if options.affected.is_empty() {
    None
  } else {
    Some(resolve_affected_definition_ids(&options.affected, snapshot)?)
  };
  let required_tags = options.tag.iter().map(|tag| tag.trim_start_matches(':')).collect::<HashSet<_>>();
  let excluded_tags = options
    .exclude_tag
    .iter()
    .map(|tag| tag.trim_start_matches(':'))
    .collect::<HashSet<_>>();
  let mut tests = Vec::new();

  let mut namespaces = snapshot.files.keys().collect::<Vec<_>>();
  namespaces.sort();
  for namespace in namespaces {
    if scope.is_none() && !project_namespaces.contains(namespace) {
      continue;
    }
    if let Some((scope_ns, _)) = &scope
      && namespace != scope_ns
    {
      continue;
    }
    let file = snapshot.files.get(namespace).expect("namespace key should exist");
    let mut definitions = file.defs.keys().collect::<Vec<_>>();
    definitions.sort();
    for definition in definitions {
      if let Some((_, Some(scope_def))) = &scope
        && definition != scope_def
      {
        continue;
      }
      let entry = file.defs.get(definition).expect("definition key should exist");
      for test in &entry.tests {
        if options.name.as_ref().is_some_and(|name| name != &test.name) {
          continue;
        }
        if !required_tags.iter().all(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          continue;
        }
        if excluded_tags.iter().any(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          continue;
        }
        tests.push(RunnableTest {
          namespace: namespace.clone(),
          definition: definition.clone(),
          name: test.name.clone(),
          synthetic_definition: String::new(),
          code: test.code.clone(),
        });
      }
    }
  }

  tests.sort_by_key(RunnableTest::id);
  if options.list && options.affected.is_empty() {
    if json_mode {
      let rows = if options.summary_only {
        vec![]
      } else {
        tests
          .iter()
          .map(|test| TestReportRow {
            id: test.id(),
            status: "selected",
            duration_ms: None,
            error: None,
          })
          .collect()
      };
      emit_test_report(
        output_format,
        &make_test_report("list", &tests, 0, 0, 0.0, options.summary_only, rows),
      );
    } else if !options.summary_only {
      for test in &tests {
        println!("{}", test.id());
      }
      println!("{} test(s)", tests.len());
    }
    return Ok(());
  }
  if tests.is_empty() {
    if json_mode {
      emit_test_report(
        output_format,
        &make_test_report(
          if options.list { "list" } else { "run" },
          &tests,
          0,
          0,
          0.0,
          options.summary_only,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    }
    if !json_mode {
      println!("No tests matched.");
    }
    return Ok(());
  }

  let mut temp_snapshot = snapshot.clone();
  for (index, test) in tests.iter_mut().enumerate() {
    let file = temp_snapshot
      .files
      .get_mut(&test.namespace)
      .expect("test namespace should exist in temporary snapshot");
    let mut synthetic = format!("&calcit:test:{index}");
    while file.defs.contains_key(&synthetic) {
      synthetic.push('_');
    }
    let code = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::Leaf(Arc::from(synthetic.as_str())),
      Cirru::List(vec![]),
      test.code.clone(),
    ]);
    let mut entry = snapshot::CodeEntry::from_code(code);
    entry.schema = generated_zero_arg_fn_schema(calcit::calcit::DYNAMIC_TYPE.clone(), HashSet::new());
    file.defs.insert(synthetic.clone(), entry);
    test.synthetic_definition = synthetic;
  }

  {
    let mut program_data = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *program_data = program::extract_program_data(&temp_snapshot)?;
  }

  // Diagnostics from loading belong to `--check-only`; set them aside so the
  // blocking ones a test's own compilation raises are told apart (0.37.0).
  let load_advisories = runner::preprocess::take_advisories();
  let mut compile_errors = std::collections::HashMap::new();
  if let Some(affected_ids) = &affected_ids {
    // `--affected` needs every candidate's static dependency graph. Ordinary
    // test runs compile lazily through `run_program_with_docs` below, so a
    // fail-fast run does not preprocess tests it will never execute.
    for test in &tests {
      // A failed compilation can cache dependencies before reporting errors.
      // Discard those new cache entries so later roots cannot silently reuse them.
      let checkpoint = program::checkpoint_compiled_program();
      let warnings = RefCell::new(Vec::new());
      let compiled =
        runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
      // Drain this test's blocking advisories even when it failed to compile,
      // so they are not charged to the next test.
      let blocking = take_blocking_test_advisories();
      if let Err(failure) = compiled {
        compile_errors.insert(test.id(), join_test_errors(failure.headline(), blocking));
      } else if let Some(error) = blocking {
        compile_errors.insert(test.id(), error);
      } else if !warnings.borrow().is_empty() {
        let warnings = warnings.borrow();
        compile_errors.insert(
          test.id(),
          format!(
            "Found {} errors, test blocked: {}",
            warnings.len(),
            warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
          ),
        );
      } else {
        checkpoint.commit();
      }
    }
    let compiled = program::clone_existing_compiled_program();
    let compiled_by_id = compiled
      .values()
      .flat_map(|file| file.defs.values())
      .map(|definition| (definition.def_id, definition))
      .collect::<std::collections::HashMap<_, _>>();
    tests.retain(|test| {
      compile_errors.contains_key(&test.id())
        || options
          .affected
          .iter()
          .any(|target| target == &format!("{}/{}", test.namespace, test.definition))
        || compiled_test_depends_on(&compiled, &compiled_by_id, test, affected_ids)
    });
  }

  if tests.is_empty() || options.list {
    for advisory in load_advisories.iter().cloned() {
      runner::preprocess::push_advisory(advisory);
    }
  }
  if tests.is_empty() {
    if json_mode {
      emit_test_report(
        output_format,
        &make_test_report(
          if options.list { "list" } else { "run" },
          &tests,
          0,
          0,
          0.0,
          options.summary_only,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    } else if !json_mode {
      println!("No tests are affected.");
    }
    return Ok(());
  }

  if options.list {
    if json_mode {
      let rows = if options.summary_only {
        vec![]
      } else {
        tests
          .iter()
          .map(|test| TestReportRow {
            id: test.id(),
            status: "selected",
            duration_ms: None,
            error: None,
          })
          .collect()
      };
      emit_test_report(
        output_format,
        &make_test_report("list", &tests, 0, 0, 0.0, options.summary_only, rows),
      );
    } else if !options.summary_only {
      for test in &tests {
        println!("{}", test.id());
      }
      println!("{} test(s)", tests.len());
    }
    return Ok(());
  }

  if !json_mode {
    println!("Running {} test(s)...", tests.len());
  }
  let started = Instant::now();
  let mut passed = 0usize;
  let mut failures = Vec::new();
  let mut rows = Vec::new();
  for test in &tests {
    let id = test.id();
    let test_started = Instant::now();
    let result = if let Some(error) = compile_errors.remove(&id) {
      Err(error)
    } else {
      // Keep runtime state intact; only roll back compiled entries if this test fails.
      let checkpoint = program::checkpoint_compiled_program();
      let run = calcit::run_program_with_docs(
        Arc::from(test.namespace.as_str()),
        Arc::from(test.synthetic_definition.as_str()),
        &[],
      )
      .map(|_| ())
      .map_err(|failure| {
        LocatedWarning::print_list(&failure.warnings);
        failure.msg
      });
      let result = match (run, take_blocking_test_advisories()) {
        (run, None) => run,
        (Ok(()), Some(error)) => Err(error),
        (Err(message), blocking) => Err(join_test_errors(message, blocking)),
      };
      if result.is_ok() {
        checkpoint.commit();
      }
      result
    };
    // Synthetic test roots are never reused after this iteration. Removing
    // them keeps later checkpoints from copying an ever-growing cache.
    program::remove_compiled_def(&test.namespace, &test.synthetic_definition);
    match result {
      Ok(()) => {
        passed += 1;
        if !json_mode && !options.summary_only {
          println!("  {} {id}", "PASS".green());
        }
        if !options.summary_only {
          rows.push(TestReportRow {
            id,
            status: "passed",
            duration_ms: Some(test_started.elapsed().as_secs_f64() * 1000.0),
            error: None,
          });
        }
      }
      Err(error) => {
        if !json_mode {
          println!("  {} {id}: {error}", "FAIL".red());
        }
        failures.push((id.clone(), error.clone()));
        if !options.summary_only {
          rows.push(TestReportRow {
            id,
            status: "failed",
            duration_ms: Some(test_started.elapsed().as_secs_f64() * 1000.0),
            error: Some(error),
          });
        }
        if options.fail_fast {
          break;
        }
      }
    }
  }

  for advisory in load_advisories {
    runner::preprocess::push_advisory(advisory);
  }
  let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
  if json_mode {
    emit_test_report(
      output_format,
      &make_test_report("run", &tests, passed, failures.len(), duration_ms, options.summary_only, rows),
    );
  } else {
    println!(
      "Test result: {} passed; {} failed; {:.2}ms",
      passed.to_string().green(),
      failures.len().to_string().red(),
      duration_ms
    );
  }
  if failures.is_empty() {
    Ok(())
  } else {
    Err(format!("{} test(s) failed", failures.len()))
  }
}

/// Blocking diagnostics (such as `E_UNBOUND_TYPE_SLOT`) raised while a test
/// compiled fail that test; the other advisories stay queued.
/// A test fails on an open type slot (#2627). Bare broad types and Options
/// erased to nil stay advisories here, so tests can still replay them.
fn take_blocking_test_advisories() -> Option<String> {
  let (blocking, advisories): (Vec<_>, Vec<_>) = runner::preprocess::take_advisories()
    .into_iter()
    .partition(|advisory| advisory.code() == Some(snapshot::UNBOUND_TYPE_SLOT_ERROR));
  for advisory in advisories {
    runner::preprocess::push_advisory(advisory);
  }
  if blocking.is_empty() {
    return None;
  }
  LocatedWarning::print_list(&blocking);
  Some(blocking.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))
}

fn join_test_errors(message: String, blocking: Option<String>) -> String {
  match blocking {
    Some(blocking) => format!("{message}; {blocking}"),
    None => message,
  }
}

fn no_tests_matched_error(options: &TestCommand) -> Option<String> {
  options
    .name
    .as_ref()
    .map(|name| format!("Test named `{name}` was not found in the selected scope"))
    .or_else(|| options.require_match.then(|| "No tests matched the requested selection".to_owned()))
}

fn parse_test_scope(target: &str) -> Result<(String, Option<String>), String> {
  if target.contains('/') {
    let (namespace, definition) = util::string::extract_ns_def(target)?;
    Ok((namespace, Some(definition)))
  } else if target.trim().is_empty() {
    Err("Test scope must be a namespace or namespace/definition".to_owned())
  } else {
    Ok((target.to_owned(), None))
  }
}

fn resolve_affected_definition_ids(targets: &[String], snapshot: &snapshot::Snapshot) -> Result<HashSet<program::DefId>, String> {
  let mut ids = HashSet::with_capacity(targets.len());
  for target in targets {
    let (namespace, definition) = util::string::extract_ns_def(target)?;
    if !snapshot
      .files
      .get(&namespace)
      .is_some_and(|file| file.defs.contains_key(&definition))
    {
      return Err(format!("Affected definition `{target}` not found"));
    }
    ids.insert(program::ensure_def_id(&namespace, &definition));
  }
  Ok(ids)
}

fn compiled_test_depends_on(
  compiled: &program::CompiledProgram,
  compiled_by_id: &std::collections::HashMap<program::DefId, &program::CompiledDef>,
  test: &RunnableTest,
  affected_ids: &HashSet<program::DefId>,
) -> bool {
  let Some(root) = compiled
    .get(test.namespace.as_str())
    .and_then(|file| file.get(&test.synthetic_definition))
  else {
    return true;
  };
  let mut pending = root.deps.clone();
  let mut visited = HashSet::new();
  while let Some(def_id) = pending.pop() {
    if affected_ids.contains(&def_id) {
      return true;
    }
    if visited.insert(def_id)
      && let Some(definition) = compiled_by_id.get(&def_id)
    {
      pending.extend(definition.deps.iter().copied());
    }
  }
  false
}

fn should_emit_js(subcommand: &Option<CalcitCommand>, configured_run_mode: snapshot::SnapshotRunMode) -> bool {
  matches!(subcommand, Some(CalcitCommand::EmitJs(_))) || (subcommand.is_none() && configured_run_mode == snapshot::SnapshotRunMode::Js)
}

fn collect_js_ffi_watch_files(
  snapshot: &snapshot::Snapshot,
  sources: &HashMap<String, calcit::JsNamespaceSource>,
) -> Result<HashSet<PathBuf>, String> {
  let mut paths = HashSet::new();
  for (namespace, owner) in sources {
    let root = owner
      .root
      .canonicalize()
      .map_err(|error| format!("{namespace}: cannot resolve JS FFI module root: {error}"))?;
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("{namespace}: missing JS FFI namespace in loaded Snapshot"))?;
    for (definition, entry) in &file.defs {
      let Some(ffi) = &entry.ffi else { continue };
      let Some(implementation) = parse_js_source(ffi).map_err(|error| format!("{namespace}/{definition}: {error}"))? else {
        continue;
      };
      let JsFfiSource::File { path } = implementation.source else {
        continue;
      };
      let source = owner
        .root
        .join(&path)
        .canonicalize()
        .map_err(|error| format!("{namespace}/{definition}: cannot resolve JS FFI source `{path}`: {error}"))?;
      if !source.starts_with(&root) || !source.is_file() {
        return Err(format!(
          "{namespace}/{definition}: JS FFI source `{path}` escapes its module root or is not a file"
        ));
      }
      paths.insert(source);
    }
  }
  Ok(paths)
}

pub fn watch_files(
  entries: ProgramEntries,
  settings: ToplevelCalcit,
  assets_watch: Option<String>,
  js_ffi_files: HashSet<PathBuf>,
  configured_run_mode: snapshot::SnapshotRunMode,
) {
  println!("\nRunning: in watch mode...\n");
  let (tx, rx) = channel();
  let mut debouncer = new_debouncer(Duration::from_millis(200), tx).expect("create watcher");
  let config = notify::Config::default();
  debouncer
    .watcher()
    .configure(config.with_compare_contents(true))
    .expect("config watcher");

  let inc_path = Path::new(&settings.input)
    .parent()
    .unwrap_or_else(|| Path::new("."))
    .join(".compact-inc.cirru");
  if !inc_path.exists()
    && let Err(e) = fs::write(&inc_path, "").map_err(|e| -> String { e.to_string() })
  {
    eprintln!("file writing error: {e}");
  }

  debouncer.watcher().watch(&inc_path, RecursiveMode::NonRecursive).expect("watch");

  let js_ffi_folders: HashSet<PathBuf> = js_ffi_files
    .iter()
    .filter_map(|path| path.parent().map(Path::to_path_buf))
    .collect();
  for folder in js_ffi_folders {
    debouncer
      .watcher()
      .watch(&folder, RecursiveMode::NonRecursive)
      .expect("watch JS FFI source folder");
    println!("JS FFI sources to watch: {}", folder.display());
  }

  if let Some(assets_folder) = assets_watch.as_ref() {
    match debouncer.watcher().watch(Path::new(assets_folder), RecursiveMode::Recursive) {
      Ok(_) => {
        println!("assets to watch: {assets_folder}");
      }
      Err(e) => println!("failed to watch path `{assets_folder}`: {e}"),
    }
  };

  while !injection::shutdown_requested() {
    match rx.recv_timeout(Duration::from_millis(100)) {
      Ok(Ok(events)) => {
        if injection::shutdown_requested() {
          break;
        }
        if settings.verbose {
          eprintln!("watch events: {events:?}");
        }
        let js_ffi_changed = events
          .iter()
          .any(|event| js_ffi_files.contains(&event.path) || event.path.canonicalize().is_ok_and(|path| js_ffi_files.contains(&path)));
        let inc_changed = events.iter().any(|event| event.path == inc_path);
        if js_ffi_changed && !inc_changed && should_emit_js(&settings.subcommand, configured_run_mode) {
          if let Err(error) = run_codegen_with_timeout(
            &entries,
            resolved_js_emit_path(&settings),
            js_codegen_target(&settings.subcommand),
            settings.timeout,
            settings.verbose,
          ) {
            eprintln!("failed to recompile JS FFI source: {error}");
          }
          continue;
        }
        // load new program code
        let mut content = match fs::read_to_string(&inc_path) {
          Ok(content) => content,
          Err(error) => {
            eprintln!("failed reading inc file {}: {error}", inc_path.display());
            continue;
          }
        };
        strip_shebang(&mut content);
        if content.trim().is_empty() {
          eprintln!("failed re-compiling, got empty inc file");
          continue;
        }
        if let Err(e) = recall_program(&content, &entries, &settings, configured_run_mode) {
          eprintln!("error: {e}");
        };
      }
      Ok(Err(e)) => println!("watch error: {e:?}"),
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => {
        eprintln!("watch error: channel disconnected");
        break;
      }
    }
  }
  runner::track::track_task_release();
}

// overwrite previous state

fn recall_program(
  content: &str,
  entries: &ProgramEntries,
  settings: &ToplevelCalcit,
  configured_run_mode: snapshot::SnapshotRunMode,
) -> Result<(), String> {
  ensure_host_running("reload")?;
  println!("\n-------- file change --------\n");

  // Steps:
  // 1. load changes file, and patch to program_code
  // 2. clears runtime caches, gensym counter
  // 3. rerun program, and catch error

  let data = cirru_edn::parse(content).map_err(|e| {
    eprintln!("\nFailed to parse changes file:");
    eprintln!("{e}");
    "Failed to parse changes file".to_string()
  })?;
  // println!("\ndata: {}", &data);
  let changes: ChangesDict = data.try_into()?;
  ensure_host_running("reload")?;

  // Print change summary
  println!("{} Incremental changes detected:", "→".cyan());
  if !changes.added.is_empty() {
    println!(
      "  {} Added namespaces: {}",
      "+".green(),
      changes.added.keys().map(|k| k.as_ref()).collect::<Vec<_>>().join(", ")
    );
  }
  if !changes.removed.is_empty() {
    println!(
      "  {} Removed namespaces: {}",
      "-".red(),
      changes.removed.iter().map(|k| k.as_ref()).collect::<Vec<_>>().join(", ")
    );
  }
  if !changes.changed.is_empty() {
    for (ns, file_changes) in &changes.changed {
      let mut changes_desc = Vec::new();
      if file_changes.ns.is_some() {
        changes_desc.push("ns".to_string());
      }
      if !file_changes.added_defs.is_empty() {
        changes_desc.push(format!("+{} defs", file_changes.added_defs.len()));
      }
      if !file_changes.changed_defs.is_empty() {
        changes_desc.push(format!("~{} defs", file_changes.changed_defs.len()));
      }
      if !file_changes.removed_defs.is_empty() {
        changes_desc.push(format!("-{} defs", file_changes.removed_defs.len()));
      }
      println!("  {} {}: {}", "~".yellow(), ns, changes_desc.join(", "));
    }
    let code_only = changes.changed.values().map(|info| info.code_only_def_count()).sum::<usize>();
    if code_only > 0 {
      println!(
        "  {} {code_only} code-only definition entries: only code is replaced (changed defs keep loaded metadata, added defs start without schema/doc/examples/ffi/tags); send CodeEntry records to apply metadata",
        "!".yellow()
      );
    }
  }

  program::apply_code_changes(&changes)?;
  if matches!(&settings.subcommand, Some(CalcitCommand::EmitIr(_))) {
    codegen::ir_sources::apply_ir_source_changes(&changes);
  }
  ensure_host_running("reload")?;
  println!("{} Changes applied to program", "✓".green());

  // clear invalidated runtime cache entries
  program::clear_runtime_caches_for_changes(&changes, settings.reload_libs)?;
  builtins::meta::force_reset_gensym_index()?;
  ensure_host_running("reload")?;
  println!("cleared runtime caches and reset gensym index.");

  // Create a minimal snapshot for documentation lookup during incremental updates
  // In practice, this could be enhanced to maintain documentation state

  let emits_js = should_emit_js(&settings.subcommand, configured_run_mode);
  let js_emit_path = resolved_js_emit_path(settings);
  // A reload is audited like startup, so it cannot run or emit what startup rejects.
  let preflight = if settings.subcommand.is_none() || emits_js {
    run_entry_proof_preflight(entries, emits_js.then_some(js_emit_path))
  } else {
    Ok(())
  };
  let task = if let Err(error) = preflight {
    Err(error)
  } else if emits_js {
    run_codegen_with_timeout(
      entries,
      js_emit_path,
      js_codegen_target(&settings.subcommand),
      settings.timeout,
      settings.verbose,
    )
  } else if let Some(CalcitCommand::EmitIr(ir_options)) = &settings.subcommand {
    run_codegen_with_timeout(
      entries,
      &settings.emit_path,
      CodegenTarget::Ir(ir_emit_options(ir_options)),
      settings.timeout,
      settings.verbose,
    )
  } else {
    // run from `reload_fn` after reload
    let started_time = Instant::now();
    let task_size = runner::track::count_pending_tasks();
    println!("checking pending tasks: {task_size}");
    if task_size > 1 {
      // when there's services, make sure their code get preprocessed too
      let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);
      if let Err(e) =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default())
      {
        return Err(e.to_string());
      }

      let warnings = check_warnings.borrow();
      throw_on_warnings(&warnings)?;
    }
    let v = calcit::run_program_with_docs(entries.reload_ns.to_owned(), entries.reload_def.to_owned(), &[]).map_err(|e| {
      LocatedWarning::print_list(&e.warnings);
      e.msg
    })?;
    let duration = Instant::now().duration_since(started_time);
    eprintln!("{}{}", format!("took {}ms: ", duration.as_micros() as f64 / 1000.0).dimmed(), v);
    Ok(())
  };

  match task {
    Ok(_) => {}
    Err(e) => {
      eprintln!("\nfailed to reload, {e}")
    }
  }

  Ok(())
}

fn ensure_host_running(operation: &str) -> Result<(), String> {
  if injection::shutdown_requested() {
    Err(format!("{operation} interrupted by host shutdown"))
  } else {
    Ok(())
  }
}

/// Check-only mode: preprocess init_fn and reload_fn to validate code without execution
fn run_check_only(entries: &ProgramEntries) -> Result<(), String> {
  run_check_only_with_output(entries, true)
}

fn run_check_only_with_output(entries: &ProgramEntries, emit_output: bool) -> Result<(), String> {
  check_entries(entries, emit_output, true)
}

/// Eval snippets and the public-definition preflight keep ordinary checking;
/// the default proof covers check-only, run, test and js (#2121).
fn run_check_only_without_proof(entries: &ProgramEntries, emit_output: bool) -> Result<(), String> {
  check_entries(entries, emit_output, false)
}

type EntryResults = (Result<(), CalcitErr>, Option<Result<(), CalcitErr>>);

fn compile_entries(entries: &ProgramEntries, check_warnings: &RefCell<Vec<LocatedWarning>>) -> EntryResults {
  let init_result =
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default());
  let reload_result = init_result.is_ok().then(|| {
    runner::preprocess::ensure_ns_def_compiled(&entries.reload_ns, &entries.reload_def, check_warnings, &CallStackList::default())
  });
  (init_result, reload_result)
}

fn entries_passed(
  init_result: &Result<(), CalcitErr>,
  reload_result: &Option<Result<(), CalcitErr>>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> bool {
  init_result.is_ok() && matches!(reload_result, Some(Ok(()))) && check_warnings.borrow().is_empty()
}

/// One proof audit covers both entries, so shared dependencies are proved once.
fn prove_entries(entries: &ProgramEntries, check_warnings: &RefCell<Vec<LocatedWarning>>) -> EntryResults {
  runner::preprocess::check_with_default_proof(check_warnings, || compile_entries(entries, check_warnings))
}

/// The default proof preflight before a native run or JS codegen. A JS
/// rejection also writes the build-error artifact, as a failed codegen does.
fn run_entry_proof_preflight(entries: &ProgramEntries, js_emit_path: Option<&str>) -> Result<(), String> {
  let preflight = if runner::preprocess::default_proof_enabled() {
    run_default_proof_preflight(entries)
  } else {
    run_blocking_advisory_preflight(entries)
  };
  preflight.inspect_err(|error| {
    if let Some(emit_path) = js_emit_path {
      let js_file_path = Path::new(emit_path).join(format!("{COMPILE_ERRORS_FILE}.mjs"));
      let written = fs::create_dir_all(emit_path).and_then(|_| {
        fs::write(
          &js_file_path,
          format!("export default \"Preprocessing failed:\\n{}\";", error.trim().escape_default()),
        )
      });
      if let Err(write_error) = written {
        eprintln!("failed to write diagnostic artifact {}: {write_error}", js_file_path.display());
      }
    }
  })
}

/// Queue bare `Enum`/`Struct`/`Trait`/`Fn` types in project definitions; the
/// check reports them as errors (#2504). They are not rewritten: only the
/// author knows the concrete type.
fn push_broad_type_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  for hit in snapshot::collect_broad_type_hits(snapshot, project_namespaces) {
    // Coordinates of examples and tests do not point into the definition code.
    let coord = if hit.place.is_empty() { hit.coord.clone() } else { vec![] };
    // Checked call sites may name the concrete type of a `:schema` slot.
    let slot = hit.schema_slot.as_deref().map(|path| (hit.ns.as_str(), hit.def.as_str(), path));
    runner::preprocess::push_broad_type_advisory(
      LocatedWarning::new_with_detail(
        hit.message(),
        calcit::calcit::NodeLocation::new(Arc::from(hit.ns.as_str()), Arc::from(hit.def.as_str()), Arc::new(coord)),
        Some(hit.code().to_owned()),
        None,
      ),
      slot,
    );
  }
}

/// Open families in an unreasoned `Fn` schema (#2635) are queued with the
/// other load-time schema errors.
fn push_open_without_reason_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  for hit in snapshot::collect_open_without_reason_hits(snapshot, project_namespaces) {
    runner::preprocess::push_broad_type_advisory(
      LocatedWarning::new_with_detail(
        hit.message(),
        calcit::calcit::NodeLocation::new(Arc::from(hit.ns.as_str()), Arc::from(hit.def.as_str()), Arc::new(vec![])),
        Some(snapshot::OPEN_WITHOUT_REASON_ERROR.to_owned()),
        None,
      ),
      None,
    );
  }
}

/// Snapshot-level diagnostics that are not tied to compiling one definition.
/// Every check path that loads a project snapshot queues them the same way.
fn push_snapshot_level_advisories(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  push_broad_type_advisories(snapshot, project_namespaces);
  push_open_without_reason_advisories(snapshot, project_namespaces);
  record_open_family_summary(snapshot, project_namespaces);
}

/// The `W_OPEN_FAMILY` summary for the loaded project, printed once after a
/// plain `--check-only` passes. It is not an advisory, so it never changes
/// note counts or structured reports.
static OPEN_FAMILY_SUMMARY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn record_open_family_summary(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) {
  let count = snapshot::collect_open_family_count(snapshot, project_namespaces);
  let summary = count.first.as_ref().map(|(ns, def)| {
    format!(
      "[{}] {} (first at {ns}/{def})\n  hint: write a concrete type, or mark a reviewed signature with `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      snapshot::OPEN_FAMILY_WARNING,
      count.message()
    )
  });
  *OPEN_FAMILY_SUMMARY.lock().expect("lock open family summary") = summary;
}

fn print_open_family_summary() {
  if let Some(summary) = OPEN_FAMILY_SUMMARY.lock().expect("lock open family summary").as_ref() {
    eprintln!("\n{} {summary}", "Open types:".dimmed());
  }
  print_redundant_hint_summary();
}

/// `W_REDUNDANT_HINT_FN` (#2636): one line after a passing plain check, like
/// `W_OPEN_FAMILY`; it is not an advisory and never changes the result.
fn print_redundant_hint_summary() {
  let sites = runner::preprocess::redundant_hint_sites();
  let Some(first) = sites.first() else {
    return;
  };
  eprintln!(
    "\n{} [W_REDUNDANT_HINT_FN] {} `hint-fn` repeat the signature their callback context already gives (first at {}/{})\n  hint: preview `calcit fix --rule redundant-hint-fn-v1`, then apply it to remove them",
    "Redundant hints:".dimmed(),
    sites.len(),
    first.ns,
    first.def
  );
}

/// Quoted type names in `defstruct` / `defenum` / `defunion` were removed in
/// 0.35.0 (#2516). Loading a Snapshot file already rejects them; this covers
/// code that skips that check, such as `eval` snippets.
/// Quoted compound types in type-only positions follow in 0.37.0 (#2583).
fn reject_legacy_quoted_declarations(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Result<(), String> {
  if let Some(hit) = snapshot::collect_legacy_quoted_declaration_hits(snapshot, project_namespaces).first() {
    return Err(hit.message());
  }
  let mut names: Vec<&String> = project_namespaces
    .iter()
    .filter(|ns| ns.as_str() != calcit::calcit::CORE_NS && snapshot.files.contains_key(*ns))
    .collect();
  names.sort();
  for ns in names {
    let file = &snapshot.files[ns];
    let mut defs: Vec<&String> = file.defs.keys().collect();
    defs.sort();
    for def in defs {
      let entry = &file.defs[def];
      let owner = format!("{ns}/{def}");
      snapshot::check_quoted_compound_types(&entry.code, &owner, "<snapshot>")?;
      for example in &entry.examples {
        snapshot::check_quoted_compound_types(example, &format!("{owner} example"), "<snapshot>")?;
      }
      for test in &entry.tests {
        snapshot::check_quoted_compound_types(&test.code, &format!("{owner} test `{}`", test.name), "<snapshot>")?;
      }
    }
  }
  Ok(())
}

/// Native runs and JS codegen prove the entries before compiling them
/// ordinarily (#2121). An ordinary failure is left to the run or codegen that
/// follows, which reports it as before (including JS build-error artifacts).
fn run_default_proof_preflight(entries: &ProgramEntries) -> Result<(), String> {
  runner::preprocess::with_restored_compiled_program(|| {
    let check_warnings = RefCell::new(vec![]);
    let (init_result, reload_result) = compile_entries(entries, &check_warnings);
    if !entries_passed(&init_result, &reload_result, &check_warnings) {
      // A native run starts from `init_fn` alone, so once it compiles a bare
      // broad type must not slip through behind warnings or a failed
      // `reload_fn` (#2504).
      let (broad_type_errors, _) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
      if init_result.is_ok() {
        report_broad_type_errors(broad_type_errors)?;
      }
      return Ok(());
    }
    // The ordinary entries are compiled now, so the check below only adds the audit.
    check_entries(entries, false, true)
  })
}

/// With the proof audit off, the entries still have to clear the blocking
/// advisories (bare broad types, undeclared effects under an `:error`
/// policy, …) before a native run, as type errors do (#2723). Ordinary
/// failures are left to the run, which reports them itself.
fn run_blocking_advisory_preflight(entries: &ProgramEntries) -> Result<(), String> {
  runner::preprocess::with_restored_compiled_program(|| {
    let check_warnings = RefCell::new(vec![]);
    let (init_result, _reload_result) = compile_entries(entries, &check_warnings);
    let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    // The run compiles again and queues the notes itself.
    drop(rest);
    // A native run compiles only `init_fn`, so warnings from `reload_fn`
    // must not hide its blocking advisories.
    if init_result.is_ok() {
      report_broad_type_errors(blocking)?;
    }
    Ok(())
  })
}

/// Bare broad types (#2504) and Options erased to nil (#2124) are errors
/// since 0.36.0; open type slots since 0.37.0; undeclared effects when the
/// entry policy says `:error` (#2710).
fn report_broad_type_errors(blocking: Vec<LocatedWarning>) -> Result<(), String> {
  if blocking.is_empty() {
    return Ok(());
  }
  let (slots, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::UNBOUND_TYPE_SLOT_ERROR));
  let (unreasoned, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::OPEN_WITHOUT_REASON_ERROR));
  let (nil_checks, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::OPTION_NIL_CHECK_ERROR));
  let (legacy_nil, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::LEGACY_NIL_USAGE_ERROR));
  let (legacy_dynamic, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::LEGACY_DYNAMIC_STYLE_ERROR));
  let (runtime_predicate_errors, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::RUNTIME_TYPE_PREDICATE_ERROR));
  let (runtime_predicates, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::RUNTIME_TYPE_PREDICATE_WARNING));
  let (effects, blocking): (Vec<_>, Vec<_>) = blocking.into_iter().partition(|error| {
    matches!(
      error.code(),
      Some(runner::preprocess::STATE_FEATURE_ERROR | runner::preprocess::IO_FEATURE_ERROR | runner::preprocess::DBG_IN_ENTRY_ERROR)
    )
  });
  let (dynamic_boundaries, blocking): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(runner::preprocess::DYNAMIC_BOUNDARY_ERROR));
  let (broad, erased): (Vec<_>, Vec<_>) = blocking
    .into_iter()
    .partition(|error| error.code() == Some(snapshot::BROAD_TYPE_ERROR));
  let mut summaries = vec![];
  if !nil_checks.is_empty() {
    eprintln!("\n{} ({} nil checks on Options)", "Errors:".red(), nil_checks.len());
    LocatedWarning::print_list(&nil_checks);
    summaries.push(format!(
      "[{}] Found {} nil-based test(s) on Option values; use `.some?` / `.none?`, `if-let` / `match`, or `.unwrap-or`",
      snapshot::OPTION_NIL_CHECK_ERROR,
      nil_checks.len()
    ));
  }
  if !legacy_nil.is_empty() {
    eprintln!("\n{} ({} legacy nil usages)", "Errors:".red(), legacy_nil.len());
    LocatedWarning::print_list(&legacy_nil);
    summaries.push(format!(
      "[{}] Found {} legacy nil usage(s) or dead non-nullable nil checks; replace with `&unit`, `Option<T>` (`match`/`if-let`/`.unwrap-or`), or remove the dead nil check",
      snapshot::LEGACY_NIL_USAGE_ERROR,
      legacy_nil.len()
    ));
  }
  if !legacy_dynamic.is_empty() {
    eprintln!("\n{} ({} legacy dynamic style errors)", "Errors:".red(), legacy_dynamic.len());
    LocatedWarning::print_list(&legacy_dynamic);
    summaries.push(format!(
      "[{}] Found {} legacy dynamic style usage(s) (`%{{}} _`); declare top-level `defstruct`/`defenum` with `(:impls …)` + `defimpl`, use `(Dyn Trait)` / `dyn:box`, or `::` for anonymous enums",
      snapshot::LEGACY_DYNAMIC_STYLE_ERROR,
      legacy_dynamic.len()
    ));
  }
  if !runtime_predicate_errors.is_empty() {
    eprintln!(
      "\n{} ({} runtime type predicate errors)",
      "Errors:".red(),
      runtime_predicate_errors.len()
    );
    LocatedWarning::print_list(&runtime_predicate_errors);
    summaries.push(format!(
      "[{}] Found {} runtime type predicate error(s); prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match` or `Any`/`(Dyn Trait)`, or declare `(:open :reflect)`/`(:open :decode)` on intentional open boundaries",
      snapshot::RUNTIME_TYPE_PREDICATE_ERROR,
      runtime_predicate_errors.len()
    ));
  }
  if !runtime_predicates.is_empty() {
    eprintln!(
      "\n{} ({} runtime type predicate warnings denied)",
      "Errors:".red(),
      runtime_predicates.len()
    );
    LocatedWarning::print_list(&runtime_predicates);
    summaries.push(format!(
      "[{}] Found {} runtime type predicate warning(s) on open boundaries denied by `--deny-migration-warnings`; prefer closed nominal `defenum`/`defstruct`/`EdnValue`/`JsonValue` with `match` or `Any`/`(Dyn Trait)`",
      snapshot::RUNTIME_TYPE_PREDICATE_WARNING,
      runtime_predicates.len()
    ));
  }
  if !broad.is_empty() {
    eprintln!("\n{} ({} bare broad types)", "Errors:".red(), broad.len());
    LocatedWarning::print_list(&broad);
    summaries.push(format!(
      "Found {} bare broad type(s); write the concrete type, or AnyFn / AnyStruct / AnyEnum where any member is intended",
      broad.len()
    ));
  }
  if !erased.is_empty() {
    eprintln!("\n{} ({} Options erased to nil)", "Errors:".red(), erased.len());
    LocatedWarning::print_list(&erased);
    summaries.push(format!(
      "[{}] Found {} Option(s) turned back into nil; keep the Option, `match` both variants, or choose a concrete default",
      snapshot::OPTION_ERASED_ERROR,
      erased.len()
    ));
  }
  if !effects.is_empty() {
    eprintln!("\n{} ({} undeclared effects)", "Errors:".red(), effects.len());
    LocatedWarning::print_list(&effects);
    summaries.push(format!(
      "Found {} function(s) whose effects are not declared or not allowed by the entry `:feature-policy`; declare `:state` / `:io` in the `Fn` schema, or remove the debug output",
      effects.len()
    ));
  }
  if !dynamic_boundaries.is_empty() {
    eprintln!(
      "\n{} ({} unisolated weak-type definitions)",
      "Errors:".red(),
      dynamic_boundaries.len()
    );
    LocatedWarning::print_list(&dynamic_boundaries);
    summaries.push(format!(
      "[{}] Found {} definition(s) using weak/open types outside an FFI or `(:open …)` boundary under `:feature-policy (:dynamic :error)`",
      runner::preprocess::DYNAMIC_BOUNDARY_ERROR,
      dynamic_boundaries.len()
    ));
  }
  if !unreasoned.is_empty() {
    eprintln!("\n{} ({} open signatures without a reason)", "Errors:".red(), unreasoned.len());
    LocatedWarning::print_list(&unreasoned);
    summaries.push(format!(
      "[{}] Found {} definition(s) using AnyEnum / AnyFn / AnyStruct in a `Fn` schema without `(:open …)`; write the concrete type or add `(:open :reflect)`, `(:open :decode)` or `(:open :host)`",
      snapshot::OPEN_WITHOUT_REASON_ERROR,
      unreasoned.len()
    ));
  }
  if !slots.is_empty() {
    eprintln!("\n{} ({} open type slots)", "Errors:".red(), slots.len());
    LocatedWarning::print_list(&slots);
    summaries.push(format!(
      "[{}] Found {} use(s) of type slots that the selected entry leaves unbound or binds to Dynamic; bind each with `calcit config set-type-slot :slot namespace/definition`",
      snapshot::UNBOUND_TYPE_SLOT_ERROR,
      slots.len()
    ));
  }
  Err(summaries.join("; "))
}

fn check_entries(entries: &ProgramEntries, emit_output: bool, prove: bool) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, emit_output, prove)?;
  if emit_output {
    print_check_passed_banner(started_time);
  }
  Ok(())
}

fn print_check_passed_banner(started_time: Instant) {
  let duration = Instant::now().duration_since(started_time);
  println!(
    "\n{} {}",
    "✓ Check passed".green().bold(),
    format!("({}ms)", duration.as_micros() as f64 / 1000.0).dimmed()
  );
}

fn run_strict_typed_ir_check_only(entries: &ProgramEntries) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, true, true)?;
  calcit::typed_ir_eval::lower_and_verify_native_entry(&entries.init_ns, &entries.init_def).map_err(|err| err.headline())?;
  if entries.reload_ns != entries.init_ns || entries.reload_def != entries.init_def {
    calcit::typed_ir_eval::lower_and_verify_native_entry(&entries.reload_ns, &entries.reload_def).map_err(|err| err.headline())?;
  }
  print_check_passed_banner(started_time);
  Ok(())
}

fn run_js_check_only(entries: &ProgramEntries) -> Result<(), String> {
  codegen::set_codegen_mode(true);
  builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Js)?;
  let started_time = check_entries_before_banner(entries, true, true)?;
  validate_typed_js_check_only(entries)?;
  print_check_passed_banner(started_time);
  Ok(())
}

fn check_entries_before_banner(entries: &ProgramEntries, emit_output: bool, prove: bool) -> Result<Instant, String> {
  let started_time = Instant::now();
  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  if emit_output {
    eprintln!("{}", "Check-only mode: validating code...".dimmed());
  }

  let (mut init_result, mut reload_result) = compile_entries(entries, check_warnings);
  let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  // The proof audit runs only after the ordinary check passes, so ordinary
  // rejections keep their own diagnostics and the audit adds the rest (#2121).
  if prove && runner::preprocess::default_proof_enabled() && entries_passed(&init_result, &reload_result, check_warnings) {
    (init_result, reload_result) = prove_entries(entries, check_warnings);
    // The audit re-preprocesses the same code; its advisories repeat the ordinary ones.
    drop(runner::preprocess::take_advisories());
  }

  // preprocess init_fn
  match init_result {
    Ok(_) => {
      if emit_output {
        println!("  {} {}", "✓".green(), format!("{} preprocessed", entries.init_fn).dimmed());
      }
    }
    Err(failure) => {
      eprintln!("\n{} preprocessing init_fn", "✗".red());
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }

  // preprocess reload_fn
  match reload_result.expect("reload_fn is checked once init_fn passes") {
    Ok(_) => {
      if emit_output {
        println!("  {} {}", "✓".green(), format!("{} preprocessed", entries.reload_fn).dimmed());
      }
    }
    Err(failure) => {
      eprintln!("\n{} preprocessing reload_fn", "✗".red());
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }

  // Report warnings
  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    eprintln!("\n{} ({} errors)", "Errors:".red(), warnings.len());
    LocatedWarning::print_list(&warnings);
    let warning_summary = format!("Found {} errors during preprocessing", warnings.len());
    // Blocking errors are printed too, so warnings do not hide them.
    if let Err(errors) = report_broad_type_errors(broad_type_errors) {
      return Err(format!("{errors}; {warning_summary}"));
    }
    return Err(warning_summary);
  }

  report_broad_type_errors(broad_type_errors)?;

  // Advisories never fail the check; they only point at calls that still work.
  if emit_output && !advisories.is_empty() {
    eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
    LocatedWarning::print_list(&advisories);
  }

  Ok(started_time)
}

/// `calcit eval --dep` has no project entry of its own, so the eval entry takes
/// the type-slot bindings each dependency declares on its default entry. Two
/// dependencies that bind the same slot to different types are rejected rather
/// than resolved by load order.
fn inherit_eval_dep_type_slots(
  inherited: &mut HashMap<String, (String, String)>,
  dep_slots: &HashMap<String, String>,
  module_path: &str,
) -> Result<(), String> {
  let mut slots: Vec<(&String, &String)> = dep_slots.iter().collect();
  slots.sort();
  for (slot, binding) in slots {
    match inherited.get(slot) {
      Some((existing, owner)) if existing != binding => {
        return Err(format!(
          "type slot `:{slot}` is bound to `{existing}` by `{owner}` but to `{binding}` by `{module_path}`; `calcit eval --dep` cannot pick one"
        ));
      }
      Some(_) => {}
      None => {
        inherited.insert(slot.clone(), (binding.clone(), module_path.to_owned()));
      }
    }
  }
  Ok(())
}

fn ir_emit_options(options: &cli_args::EmitIrCommand) -> IrEmitOptions {
  IrEmitOptions {
    sources_only: options.sources_only,
  }
}

#[derive(Clone, Copy, Debug)]
enum CodegenTarget {
  Js,
  Ir(IrEmitOptions),
}

fn js_codegen_target(_subcommand: &Option<CalcitCommand>) -> CodegenTarget {
  CodegenTarget::Js
}

fn validate_typed_js_check_only(entries: &ProgramEntries) -> Result<(), String> {
  let compiled = program::clone_reachable_compiled_program_snapshot()?;
  let typed_program = calcit::typed_ir::lower_compiled_program(&compiled, None)?;
  let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
    reload_fn: Some(entries.reload_fn.to_string()),
    ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
  };
  codegen::typed_ir_codegen::check_typed_js_emission(&typed_program, &entries.init_ns, &entries.init_def, &emit_options).map_err(
    |errors| {
      format!(
        "JavaScript target check failed ({} error(s)):\n  - {}",
        errors.len(),
        errors.join("\n  - ")
      )
    },
  )
}

fn resolved_js_emit_path(cli_args: &ToplevelCalcit) -> &str {
  match &cli_args.subcommand {
    Some(CalcitCommand::EmitJs(options)) => options.emit_path.as_deref().unwrap_or(&cli_args.emit_path),
    _ => cli_args.emit_path.as_str(),
  }
}

fn run_codegen_with_timeout(
  entries: &ProgramEntries,
  emit_path: &str,
  target: CodegenTarget,
  timeout_secs: u64,
  verbose: bool,
) -> Result<(), String> {
  let entries = entries.clone();
  let emit_path = emit_path.to_owned();
  let entry_type_slots = calcit::calcit::entry_type_slots();
  let (tx, rx) = channel();
  std::thread::Builder::new()
    .name("calcit-codegen".into())
    // Macro/type preprocessing follows transitive definition dependencies and
    // can be deeply recursive in real module graphs (for example UI ->
    // Markdown -> math parser helpers). Keep this above the ordinary Rust
    // thread default so the CLI returns diagnostics instead of aborting.
    .stack_size(CODEGEN_STACK_SIZE)
    .spawn(move || {
      calcit::runner::arm_stack_guard(CODEGEN_STACK_SIZE);
      calcit::calcit::install_entry_type_slots(entry_type_slots);
      let result = run_codegen(&entries, &emit_path, target, verbose);
      let _ = tx.send(result);
    })
    .map_err(|err| format!("failed to start codegen thread: {err}"))?;

  let started_at = Instant::now();
  let timeout = (timeout_secs > 0).then(|| Duration::from_secs(timeout_secs));
  loop {
    ensure_host_running("codegen")?;
    let wait = timeout
      .map(|limit| limit.saturating_sub(started_at.elapsed()).min(Duration::from_millis(40)))
      .unwrap_or(Duration::from_millis(40));
    if timeout.is_some() && wait.is_zero() {
      return Err(format!(
        "codegen timed out after {timeout_secs}s; re-run with --verbose or --timeout 0 for diagnosis"
      ));
    }
    match rx.recv_timeout(wait) {
      Ok(result) => return result,
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => return Err("codegen thread terminated without returning a result".into()),
    }
  }
}

fn run_codegen(entries: &ProgramEntries, emit_path: &str, target: CodegenTarget, verbose: bool) -> Result<(), String> {
  ensure_host_running("codegen")?;
  let started_time = Instant::now();
  let phase = |name: &str| {
    if verbose {
      eprintln!("[verbose] {name} (+{}ms)", started_time.elapsed().as_millis());
    }
  };
  phase("codegen started");
  codegen::set_codegen_mode(true);

  if matches!(target, CodegenTarget::Ir(_)) {
    builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Ir)?;
  } else {
    builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Js)?;
  }

  let code_emit_path = Path::new(emit_path);
  fs::create_dir_all(code_emit_path).map_err(|e| format!("failed to prepare output directory {}: {e}", code_emit_path.display()))?;

  let js_file_path = code_emit_path.join(format!("{COMPILE_ERRORS_FILE}.mjs"));

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  // preprocess to init
  phase("preprocessing init entry");
  match runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default()) {
    Ok(_) => (),
    Err(failure) => {
      eprintln!("\nfailed preprocessing, {failure}");
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;

      if let Err(write_error) = fs::write(
        &js_file_path,
        format!("export default \"Preprocessing failed:\\n{}\";", headline.trim().escape_default()),
      ) {
        return Err(format!(
          "{headline}; failed to write diagnostic artifact {}: {write_error}",
          js_file_path.display()
        ));
      }
      return Err(headline);
    }
  }
  ensure_host_running("codegen")?;

  // preprocess to reload
  phase("preprocessing reload entry");
  match runner::preprocess::ensure_ns_def_compiled(&entries.reload_ns, &entries.reload_def, check_warnings, &CallStackList::default()) {
    Ok(_) => (),
    Err(failure) => {
      eprintln!("\nfailed preprocessing, {failure}");
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }
  ensure_host_running("codegen")?;

  // `--no-proof-audit` skips the preflight, so the
  // blocking advisories still have to stop the emit here. They go into the
  // same diagnostic artifact as ordinary warnings, so neither hides the other.
  let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  for advisory in rest {
    runner::preprocess::push_advisory(advisory);
  }
  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    let all = warnings.iter().cloned().chain(blocking).collect::<Vec<_>>();
    throw_on_js_warnings(&all, &js_file_path)?;
    unreachable!("non-empty warnings always block codegen");
  }
  if let Err(message) = report_broad_type_errors(blocking) {
    fs::write(&js_file_path, format!("export default \"{}\";", message.trim().escape_default()))
      .map_err(|e| format!("{message}; failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
    return Err(message);
  }

  // clear if there are no errors
  let no_error_code = String::from("export default null;");
  if !(js_file_path.exists()
    && fs::read_to_string(&js_file_path).map_err(|e| format!("failed to read diagnostic artifact {}: {e}", js_file_path.display()))?
      == no_error_code)
  {
    fs::write(&js_file_path, no_error_code)
      .map_err(|e| format!("failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
  }

  match target {
    CodegenTarget::Ir(ir_options) => {
      ensure_host_running("codegen")?;
      phase("emitting IR");
      match codegen::gen_ir::emit_ir(&entries.init_fn, &entries.reload_fn, emit_path, ir_options) {
        Ok(_) => (),
        Err(failure) => {
          call_stack::display_stack_with_docs(&failure, &CallStackList::default(), None, None)?;
          return Err(failure);
        }
      }
    }
    CodegenTarget::Js => {
      ensure_host_running("codegen")?;
      phase("lowering to Typed Core IR");
      let compiled = program::clone_reachable_compiled_program_snapshot()?;
      let typed_program = calcit::typed_ir::lower_compiled_program(&compiled, None).inspect_err(|failure| {
        let _ = fs::write(&js_file_path, format!("export default \"{}\";", failure.trim().escape_default()));
      })?;
      ensure_host_running("codegen")?;
      phase("emitting Typed Core IR JavaScript");
      let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
        reload_fn: Some(entries.reload_fn.to_string()),
        ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
      };
      let written = codegen::typed_ir_codegen::emit_typed_js_to_dir(
        &typed_program,
        &entries.init_ns,
        &entries.init_def,
        code_emit_path,
        &emit_options,
      )
      .map_err(|errors| {
        let message = format!(
          "typed-ir JS codegen failed ({} error(s)):\n  - {}",
          errors.len(),
          errors.join("\n  - ")
        );
        let _ = fs::write(&js_file_path, format!("export default \"{}\";", message.trim().escape_default()));
        message
      })?;
      for path in written {
        println!("emitted: {}", path.display());
      }
    }
  }
  let duration = Instant::now().duration_since(started_time);
  println!("{}", format!("took {}ms", duration.as_micros() as f64 / 1000.0).dimmed());
  Ok(())
}

fn throw_on_js_warnings(warnings: &[LocatedWarning], js_file_path: &Path) -> Result<(), String> {
  if !warnings.is_empty() {
    let mut content: String = String::from("");
    for warn in warnings {
      println!("{warn}");
      content = format!("{content}\n{warn}");
    }

    fs::write(js_file_path, format!("export default \"{}\";", content.trim().escape_default()))
      .map_err(|e| format!("failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
    Err(format!(
      "Found {} errors, codegen blocked. errors in {}.mjs",
      warnings.len(),
      COMPILE_ERRORS_FILE,
    ))
  } else {
    Ok(())
  }
}

fn throw_on_warnings(warnings: &[LocatedWarning]) -> Result<(), String> {
  if !warnings.is_empty() {
    let mut content: String = String::from("");
    for warn in warnings {
      println!("{warn}");
      content = format!("{content}\n{warn}");
    }

    Err(format!("Found {} errors in preprocessing, re-run blocked.", warnings.len()))
  } else {
    Ok(())
  }
}

fn run_check_examples(
  target_ns: &str,
  target_def: Option<&str>,
  js_mode: bool,
  emit_path: &str,
  snapshot: &snapshot::Snapshot,
) -> Result<(), String> {
  match (js_mode, target_def) {
    (true, Some(definition)) => println!("Checking JavaScript examples for definition: {target_ns}/{definition}"),
    (true, None) => println!("Checking JavaScript examples in namespace: {target_ns}"),
    (false, Some(definition)) => println!("Checking examples for definition: {target_ns}/{definition}"),
    (false, None) => println!("Checking examples in namespace: {target_ns}"),
  }

  // Find the target namespace
  let file_data = snapshot
    .files
    .get(target_ns)
    .ok_or_else(|| format!("Namespace '{target_ns}' not found"))?;

  if let Some(definition) = target_def
    && !file_data.defs.contains_key(definition)
  {
    return Err(format!("Definition '{target_ns}/{definition}' not found"));
  }

  // Collect all functions with examples
  let mut functions_with_examples = Vec::new();
  let mut functions_without_examples = Vec::new();
  let mut total_examples = 0;

  for (def_name, code_entry) in &file_data.defs {
    if target_def.is_some_and(|target| target != def_name) {
      continue;
    }
    if !code_entry.examples.is_empty() {
      functions_with_examples.push((def_name.clone(), code_entry.examples.len()));
      total_examples += code_entry.examples.len();
    } else {
      functions_without_examples.push(def_name.clone());
    }
  }

  if functions_with_examples.is_empty() {
    println!("No functions with examples found in namespace '{target_ns}'");
    return Ok(());
  }

  // Create a synthetic function that runs all examples
  let mut example_calls = Vec::new();

  for (def_name, code_entry) in &file_data.defs {
    if target_def.is_some_and(|target| target != def_name) {
      continue;
    }
    if !code_entry.examples.is_empty() {
      // Add println before examples: println $ str &newline "|-- run examples for: " def "| --"
      example_calls.push(Cirru::List(vec![
        Cirru::Leaf(Arc::from("println")),
        Cirru::List(vec![
          Cirru::Leaf(Arc::from("str")),
          Cirru::Leaf(Arc::from("&newline")),
          Cirru::Leaf(Arc::from("|-- run examples for: ")),
          Cirru::Leaf(Arc::from(format!("|{def_name}"))),
          Cirru::Leaf(Arc::from("| --")),
        ]),
      ]));
    }
    for example in &code_entry.examples {
      example_calls.push(example.clone());
    }
  }

  // Create the check function as a function definition
  let check_function_code = if example_calls.is_empty() {
    Cirru::List(vec![
      Cirru::Leaf(Arc::from("defn")),
      Cirru::Leaf(Arc::from("&calcit:check-examples")),
      Cirru::List(vec![]), // empty parameter list
      Cirru::Leaf(Arc::from("&unit")),
    ])
  } else {
    let mut fn_body = vec![Cirru::Leaf(Arc::from("do"))];
    fn_body.extend(example_calls);
    fn_body.push(Cirru::Leaf(Arc::from("&unit")));

    Cirru::List(vec![
      Cirru::Leaf(Arc::from("defn")),
      Cirru::Leaf(Arc::from("&calcit:check-examples")),
      Cirru::List(vec![]), // empty parameter list
      Cirru::List(fn_body),
    ])
  };

  // Create a temporary snapshot with the check function
  let mut temp_snapshot = snapshot.clone();
  let check_fn_name = "&calcit:check-examples".to_string();

  if let Some(file_data) = temp_snapshot.files.get_mut(target_ns) {
    file_data.defs.insert(
      check_fn_name.clone(),
      snapshot::CodeEntry {
        doc: "Generated function to check all examples in this namespace".to_string(),
        examples: Vec::new(),
        tests: Vec::new(),
        tags: std::collections::HashSet::new(),
        code: check_function_code,
        schema: check_examples_schema(),
        ffi: None,
      },
    );
  }

  // Update program data
  {
    let mut prgm = { program::PROGRAM_CODE_DATA.write().expect("open program data") };
    *prgm = program::extract_program_data(&temp_snapshot)?;
  }

  // Run the check function
  let started_time = Instant::now();
  println!("Running {total_examples} examples...");

  let result = if js_mode {
    run_js_examples(target_ns, &check_fn_name, emit_path)
  } else {
    calcit::run_program_with_docs(Arc::from(target_ns), Arc::from(check_fn_name.as_str()), &[])
      .map(|_| ())
      .map_err(|err| {
        LocatedWarning::print_list(&err.warnings);
        err.msg
      })
  };

  let duration = Instant::now().duration_since(started_time);

  match result {
    Ok(()) => {
      println!("{}", format!("took {}ms: ok", duration.as_micros() as f64 / 1000.0).dimmed());

      // Print summary
      println!("\n{}", "=== Examples Check Summary ===".bold());
      println!("Namespace: {}", target_ns.cyan());
      if let Some(definition) = target_def {
        println!("Definition: {}", definition.cyan());
      }
      println!("Functions with examples: {}", functions_with_examples.len().to_string().green());
      println!("Total examples run: {}", total_examples.to_string().green());
      println!(
        "Functions without examples: {}",
        functions_without_examples.len().to_string().yellow()
      );

      if !functions_with_examples.is_empty() {
        println!("\n{}", "Functions with examples:".bold());
        for (name, count) in &functions_with_examples {
          println!("  {} ({} examples)", name.green(), count.to_string().cyan());
        }
      }

      if !functions_without_examples.is_empty() {
        println!("\n{}", "Functions without examples:".bold());
        let display_count = std::cmp::min(functions_without_examples.len(), 32);
        let names_to_show: Vec<String> = functions_without_examples
          .iter()
          .take(display_count)
          .map(|name| name.yellow().to_string())
          .collect();

        let display_text = if functions_without_examples.len() > 32 {
          format!("  {} ...", names_to_show.join(" "))
        } else {
          format!("  {}", names_to_show.join(" "))
        };

        println!("{display_text}");
      }

      Ok(())
    }
    Err(e) => Err(format!("Failed to run examples: {e}")),
  }
}

fn run_js_examples(target_ns: &str, check_fn_name: &str, emit_path: &str) -> Result<(), String> {
  let check_fn_path = format!("{target_ns}/{check_fn_name}");
  let entries = ProgramEntries {
    init_fn: Arc::from(check_fn_path.clone()),
    reload_fn: Arc::from(check_fn_path),
    init_def: Arc::from(check_fn_name),
    init_ns: Arc::from(target_ns),
    reload_ns: Arc::from(target_ns),
    reload_def: Arc::from(check_fn_name),
  };
  run_codegen(&entries, emit_path, CodegenTarget::Js, false)?;

  let runner_path = Path::new(emit_path).join(format!(".calcit-check-examples-{}.mjs", std::process::id()));
  fs::write(&runner_path, js_examples_runner_source(target_ns, check_fn_name))
    .map_err(|err| format!("Failed to write JavaScript examples runner at {}: {err}", runner_path.display()))?;

  let status = std::process::Command::new("node")
    .arg(&runner_path)
    .status()
    .map_err(|err| format!("Failed to start Node.js for JavaScript examples: {err}"));
  let _ = fs::remove_file(&runner_path);

  match status {
    Ok(status) if status.success() => Ok(()),
    Ok(status) => Err(format!("JavaScript examples exited with status {status}")),
    Err(err) => Err(err),
  }
}

fn js_examples_runner_source(target_ns: &str, check_fn_name: &str) -> String {
  let module_path = serde_json::to_string(&format!("./{target_ns}.mjs")).expect("JavaScript module path should serialize");
  let check_fn = codegen::emit_js::escape_symbol_for_js(check_fn_name);
  format!("import * as examples from {module_path};\nexamples.{check_fn}();\n")
}

fn generated_zero_arg_fn_schema(return_type: Arc<CalcitTypeAnnotation>, features: HashSet<EdnTag>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(features),
  })))
}

fn check_examples_schema() -> Arc<CalcitTypeAnnotation> {
  // The generated runner prints a heading before each definition's examples.
  generated_zero_arg_fn_schema(
    Arc::new(CalcitTypeAnnotation::Unit),
    HashSet::from([EdnTag::from("io"), EdnTag::from("js-ffi")]),
  )
}

fn run_call_graph(entries: &ProgramEntries, options: &CallGraphCommand, _snapshot: &snapshot::Snapshot) -> Result<(), String> {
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

fn run_effects_graph(entries: &ProgramEntries, options: &EffectsGraphCommand) -> Result<(), String> {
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

fn run_count_calls(entries: &ProgramEntries, options: &CountCallsCommand) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
  use super::*;
  use calcit::calcit::{CalcitTypeAnnotation, SchemaKind};
  use std::collections::BTreeSet;
  use std::fs;

  #[test]
  fn attaching_core_preserves_source_namespaces_and_fills_missing_ones() {
    let mut project = snapshot::Snapshot::default();
    let mut local_core = snapshot::gen_meta_ns("calcit.core", "source");
    local_core.ns.doc = "source core".to_owned();
    project.files.insert("calcit.core".to_owned(), local_core);

    let mut embedded = snapshot::Snapshot::default();
    let mut embedded_core = snapshot::gen_meta_ns("calcit.core", "embedded");
    embedded_core.ns.doc = "embedded core".to_owned();
    embedded.files.insert("calcit.core".to_owned(), embedded_core);
    embedded
      .files
      .insert("calcit.internal".to_owned(), snapshot::gen_meta_ns("calcit.internal", "embedded"));

    attach_missing_core_namespaces(&mut project, embedded);

    assert_eq!(project.files["calcit.core"].ns.doc, "source core");
    assert!(project.files.contains_key("calcit.internal"));
  }

  #[test]
  fn dynamic_method_findings_are_scoped_deduplicated_and_code_filtered() {
    fn warning(namespace: &str, code: &str, coord: Vec<u16>) -> LocatedWarning {
      LocatedWarning::new_with_detail(
        format!("warning {code}"),
        calcit::calcit::NodeLocation::new(Arc::from(namespace), Arc::from("run"), Arc::from(coord)),
        Some(code.to_owned()),
        None,
      )
    }

    let project_namespaces = HashSet::from(["app.main".to_owned()]);
    let warnings = vec![
      warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![1]),
      warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![1]),
      warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![]),
      warning("app.main", "P_DYNAMIC_METHOD_DISPATCH", vec![]),
      warning("app.main", "W_JS_FFI_UNTYPED_ACCESS", vec![2]),
      warning("dep.lib", "P_DYNAMIC_POSTFIX_METHOD", vec![3]),
    ];

    let project_only = collect_dynamic_method_findings(warnings.clone(), false, &project_namespaces);
    assert_eq!(
      project_only.len(),
      3,
      "precise duplicates collapse but fallback occurrences remain distinct"
    );
    assert_eq!(project_only[0].location().ns.as_ref(), "app.main");

    let with_dependencies = collect_dynamic_method_findings(warnings, true, &project_namespaces);
    assert_eq!(with_dependencies.len(), 4);
    assert_eq!(with_dependencies[0].location().ns.as_ref(), "app.main");
    assert_eq!(with_dependencies[3].location().ns.as_ref(), "dep.lib");
  }

  #[test]
  fn configured_js_entry_controls_bare_invocation() {
    assert!(should_emit_js(&None, snapshot::SnapshotRunMode::Js));
    assert!(!should_emit_js(&None, snapshot::SnapshotRunMode::Native));
    assert!(!should_emit_js(
      &Some(CalcitCommand::Eval(cli_args::EvalCommand {
        snippet: Some("1".to_owned()),
        stdin: false,
        dep: vec![],
      })),
      snapshot::SnapshotRunMode::Js,
    ));
  }

  #[test]
  fn strict_diagnostics_default_missing_js_ffi_policy_to_error_without_overriding_explicit_choices() {
    let mut strict_default = snapshot::Snapshot::default();
    apply_strict_feature_policy_defaults(&mut strict_default).expect("strict policy");
    assert_eq!(
      strict_default.active_entry().unwrap().feature_policy.get("js-ffi"),
      Some(&snapshot::FeaturePolicy::Error)
    );

    for policy in [
      snapshot::FeaturePolicy::Allow,
      snapshot::FeaturePolicy::Warn,
      snapshot::FeaturePolicy::Error,
    ] {
      let mut configured = snapshot::Snapshot::default();
      configured
        .entries
        .get_mut(snapshot::DEFAULT_ENTRY_NAME)
        .unwrap()
        .feature_policy
        .insert("js-ffi".to_owned(), policy);
      apply_strict_feature_policy_defaults(&mut configured).expect("explicit policy");
      assert_eq!(configured.active_entry().unwrap().feature_policy.get("js-ffi"), Some(&policy));
    }
  }

  #[test]
  fn js_examples_runner_calls_the_escaped_generated_entry() {
    let check_fn = "&calcit:check-examples";
    let source = js_examples_runner_source("demo.main", check_fn);

    assert!(source.contains("import * as examples from \"./demo.main.mjs\";"));
    assert!(source.contains(&format!("examples.{}();", codegen::emit_js::escape_symbol_for_js(check_fn))));
  }

  #[test]
  fn examples_schema_declares_runner_output_and_js_ffi() {
    let generated_schema = check_examples_schema();
    let CalcitTypeAnnotation::Fn(schema) = generated_schema.as_ref() else {
      panic!("generated examples should use a function schema");
    };

    assert_eq!(schema.arg_types, Vec::<Arc<CalcitTypeAnnotation>>::new());
    assert!(matches!(schema.return_type.as_ref(), CalcitTypeAnnotation::Unit));
    assert!(schema.features.contains(&EdnTag::from("io")));
    assert!(schema.features.contains(&EdnTag::from("js-ffi")));
  }

  fn leaf(text: &str) -> Cirru {
    Cirru::Leaf(Arc::from(text))
  }

  fn list(items: Vec<Cirru>) -> Cirru {
    Cirru::List(items)
  }

  fn schema_with_rest(rest: Cirru) -> Cirru {
    list(vec![
      leaf("{}"),
      list(vec![leaf(":kind"), leaf(":fn")]),
      list(vec![leaf(":args"), list(vec![leaf("[]")])]),
      list(vec![leaf(":rest"), rest]),
      list(vec![leaf(":return"), leaf(":dynamic")]),
    ])
  }

  #[test]
  fn schema_rest_shorthand_normalizes_to_list_annotation() {
    let schema = schema_with_rest(leaf(":number"));
    let (_, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

    assert_eq!(param_annotations.get("rest"), Some(&vec![":: :list :number".to_owned()]));
  }

  #[test]
  fn schema_rest_explicit_list_keeps_default_name() {
    let schema = schema_with_rest(list(vec![leaf("::"), leaf(":list"), leaf(":number")]));
    let (params, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

    assert_eq!(params, vec!["rest".to_owned()]);
    assert_eq!(param_annotations.get("rest"), Some(&vec!["(:: :list :number)".to_owned()]));
    assert!(!param_annotations.contains_key(":list"));
  }

  #[test]
  fn schema_rest_named_enum_is_treated_as_type_only() {
    let schema = schema_with_rest(list(vec![leaf("::"), leaf("'ys"), leaf(":number")]));
    let (params, param_annotations, _, _) = type_coverage::extract_fn_schema_hints(&schema).expect("schema should parse");

    assert_eq!(params, vec!["rest".to_owned()]);
    assert_eq!(param_annotations.get("rest"), Some(&vec![":: :list :number".to_owned()]));
  }

  // --- validate_def_vs_schema tests ---

  fn fn_schema_annotation(kind: SchemaKind, arg_count: usize, has_rest: bool) -> CalcitTypeAnnotation {
    let arg_types = vec![calcit::calcit::DYNAMIC_TYPE.clone(); arg_count];
    let rest_type = if has_rest {
      Some(calcit::calcit::DYNAMIC_TYPE.clone())
    } else {
      None
    };
    CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: kind,
      rest_type,
      features: Arc::new(HashSet::new()),
    }))
  }

  fn defn_code(param_names: &[&str], has_rest: bool) -> Cirru {
    let mut params: Vec<Cirru> = param_names.iter().map(|n| leaf(n)).collect();
    if has_rest {
      params.push(leaf("&"));
      params.push(leaf("rest"));
    }
    list(vec![leaf("defn"), leaf("test-fn"), list(params), leaf("nil")])
  }

  fn defmacro_code(param_names: &[&str]) -> Cirru {
    let params: Vec<Cirru> = param_names.iter().map(|n| leaf(n)).collect();
    list(vec![leaf("defmacro"), leaf("test-macro"), list(params), leaf("nil")])
  }

  fn macro_schema_with_optional(required: usize, optional: usize, has_rest: bool) -> CalcitTypeAnnotation {
    let mut arg_types = vec![calcit::calcit::DYNAMIC_TYPE.clone(); required];
    arg_types.extend((0..optional).map(|_| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("Option"),
        Arc::new(vec![calcit::calcit::DYNAMIC_TYPE.clone()]),
      ))
    }));
    CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Macro,
      rest_type: has_rest.then(|| calcit::calcit::DYNAMIC_TYPE.clone()),
      features: Arc::new(HashSet::new()),
    }))
  }

  fn code_entry(code: Cirru, schema: CalcitTypeAnnotation) -> snapshot::CodeEntry {
    snapshot::CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code,
      schema: Arc::new(schema),
      ffi: None,
    }
  }

  #[test]
  fn type_coverage_uses_schema_for_fn_value_payloads() {
    let schema = CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }));
    let entry = code_entry(list(vec![leaf("fn"), list(vec![leaf("value")]), leaf("|ok")]), schema);

    let row = type_coverage::analyze_code_entry("app.main", "render", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Fn);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.params, vec!["arg0"]);
    assert_eq!(row.return_type_hints, vec!["'String"]);
  }

  #[test]
  fn type_coverage_does_not_mark_unknown_payload_as_full() {
    let entry = code_entry(leaf("unknown-value"), CalcitTypeAnnotation::Dynamic);

    let row = type_coverage::analyze_code_entry("app.main", "unknown", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Other);
    assert_eq!(row.level, type_coverage::CoverageLevel::None);
  }

  #[test]
  fn type_coverage_does_not_mark_whole_dynamic_macros_as_full() {
    let entry = code_entry(defmacro_code(&["form"]), CalcitTypeAnnotation::Dynamic);
    let row = type_coverage::analyze_code_entry("app.main", "expand-form", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Macro);
    assert_eq!(row.level, type_coverage::CoverageLevel::None);
    assert!(row.schema_issues.iter().any(|issue| issue.starts_with("[W_MACRO_SCHEMA_DYNAMIC]")));

    let mut missing = code_entry(defmacro_code(&["form"]), CalcitTypeAnnotation::Dynamic);
    missing.schema = calcit::calcit::DYNAMIC_TYPE.clone();
    let row = type_coverage::analyze_code_entry("app.main", "missing-schema", &missing);
    assert!(row.schema_issues.iter().any(|issue| issue.starts_with("[W_SCHEMA_MISSING]")));

    let partially_typed = code_entry(defmacro_code(&["form"]), fn_schema_annotation(SchemaKind::Macro, 1, false));
    let row = type_coverage::analyze_code_entry("app.main", "expand-form", &partially_typed);
    assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
    assert!(row.schema_issues.iter().any(|issue| issue.contains("W_SCHEMA_DYNAMIC")));
  }

  #[test]
  fn type_coverage_does_not_mark_unknown_data_as_full() {
    let entry = code_entry(
      list(vec![leaf("def"), leaf("remote-value"), leaf("load-remote-value")]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "remote-value", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::None);
    assert_eq!(row.data_type, None);
  }

  #[test]
  fn type_coverage_recognizes_literal_data() {
    let entry = code_entry(list(vec![leaf("def"), leaf("answer"), leaf("42")]), CalcitTypeAnnotation::Dynamic);

    let row = type_coverage::analyze_code_entry("app.main", "answer", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.data_type.as_deref(), Some("number"));
  }

  #[test]
  fn type_coverage_uses_explicit_data_schema() {
    let entry = code_entry(
      list(vec![leaf("def"), leaf("answer"), leaf("load-answer")]),
      CalcitTypeAnnotation::Number,
    );

    let row = type_coverage::analyze_code_entry("app.main", "answer", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.data_type.as_deref(), Some("number"));
  }

  #[test]
  fn type_coverage_recognizes_embedded_struct_field_types() {
    let entry = code_entry(
      list(vec![
        leaf("defstruct"),
        leaf("Point"),
        list(vec![leaf(":x"), leaf(":number")]),
        list(vec![leaf(":label"), leaf(":string")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "Point", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.data_type.as_deref(), Some("struct"));
    assert!(
      type_coverage::analyze_weak_types_entry("app.main", "Point", &entry, &type_coverage::WeakTypeKind::all()).is_none(),
      "defstruct should not receive a false schema-dynamic hit"
    );
  }

  #[test]
  fn type_coverage_recognizes_union_members_without_a_separate_schema() {
    let closed = code_entry(
      list(vec![
        leaf("defunion"),
        leaf("GridKey"),
        leaf("String"),
        list(vec![leaf("List"), leaf("GridKey")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );
    let row = type_coverage::analyze_code_entry("app.main", "GridKey", &closed);
    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.data_type.as_deref(), Some("union"));
    assert!(type_coverage::analyze_weak_types_entry("app.main", "GridKey", &closed, &type_coverage::WeakTypeKind::all()).is_none());

    let open = code_entry(
      list(vec![
        leaf("defunion"),
        leaf("Open"),
        leaf("String"),
        list(vec![leaf("List"), leaf("Dynamic")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );
    let row = type_coverage::analyze_code_entry("app.main", "Open", &open);
    assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
    let kinds =
      std::collections::BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic, type_coverage::WeakTypeKind::DataDynamic]);
    let weak = type_coverage::analyze_weak_types_entry("app.main", "Open", &open, &kinds).expect("open union member");
    assert_eq!(weak.occurrences.len(), 2);
    assert_eq!(weak.occurrences[0].detail, "schema-dynamic:root");
    assert_eq!(weak.occurrences[1].detail, "data-dynamic:union-member:1");
    assert_eq!(weak.occurrences[1].path, "code@3.1");
  }

  #[test]
  fn weak_types_data_dynamic_reports_declaration_members_only_when_selected() {
    let data_only = std::collections::BTreeSet::from([type_coverage::WeakTypeKind::DataDynamic]);
    let details = |entry: &snapshot::CodeEntry| -> Vec<(String, String)> {
      type_coverage::analyze_weak_types_entry("app.main", "Decl", entry, &data_only)
        .map(|row| row.occurrences.into_iter().map(|o| (o.detail, o.path)).collect())
        .unwrap_or_default()
    };

    let record = code_entry(
      list(vec![
        leaf("defstruct"),
        leaf("Box"),
        list(vec![leaf("[]"), leaf("T")]),
        list(vec![leaf(":value"), leaf("T")]),
        list(vec![leaf(":meta"), list(vec![leaf("Map"), leaf("Tag"), leaf("Dynamic")])]),
        list(vec![leaf(":name"), leaf("String")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );
    assert_eq!(
      details(&record),
      vec![("data-dynamic:struct-field:meta".to_owned(), "code@4.1.2".to_owned())]
    );
    assert!(
      type_coverage::analyze_weak_types_entry("app.main", "Box", &record, &type_coverage::WeakTypeKind::all()).is_none(),
      "data-dynamic must stay out of the default report"
    );

    let sum = code_entry(
      list(vec![
        leaf("defenum"),
        leaf("Msg"),
        list(vec![leaf(":none")]),
        list(vec![leaf(":raw"), leaf("Number"), leaf("Dynamic")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );
    assert_eq!(
      details(&sum),
      vec![("data-dynamic:enum-payload:raw".to_owned(), "code@3.2".to_owned())]
    );

    let union = code_entry(
      list(vec![
        leaf("defunion"),
        leaf("Cell"),
        leaf("Number"),
        list(vec![leaf("List"), leaf("Dynamic")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );
    assert_eq!(
      details(&union),
      vec![("data-dynamic:union-member:1".to_owned(), "code@3.1".to_owned())]
    );

    let function = code_entry(
      list(vec![leaf("defn"), leaf("f"), list(vec![leaf("x")]), leaf("Dynamic")]),
      CalcitTypeAnnotation::Dynamic,
    );
    assert!(details(&function).is_empty(), "only data declarations are scanned");
    assert!(type_coverage::parse_weak_type_kinds("data-dynamic").is_ok());

    // The collector behind the CLI must record the opt-in kind, and leave it
    // out when `--only` does not name it.
    let mut snapshot = snapshot::Snapshot {
      package: "app".to_owned(),
      ..snapshot::Snapshot::default()
    };
    snapshot.files.insert(
      "app.main".to_owned(),
      snapshot::FileInSnapShot {
        ns: snapshot::NsEntry {
          doc: String::new(),
          code: list(vec![leaf("ns"), leaf("app.main")]),
        },
        defs: std::collections::HashMap::from([("Box".to_owned(), record)]),
      },
    );
    let options = |only: Option<&str>| WeakTypesCommand {
      ns: Some("app.main".to_owned()),
      ns_prefix: None,
      only: only.map(str::to_owned),
      coverage_level: None,
      intent: None,
      format: "human".to_owned(),
      deps: false,
      ffi_evidence: false,
      schema_evidence: false,
      summary_only: false,
      incremental: false,
    };
    let rows = type_coverage::collect_weak_type_rows(&options(Some("data-dynamic")), &snapshot).expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].occurrences[0].detail, "data-dynamic:struct-field:meta");
    let default_rows = type_coverage::collect_weak_type_rows(&options(None), &snapshot).expect("rows");
    assert!(default_rows.is_empty(), "default rows: {default_rows:?}");

    // Legacy `:dynamic` keeps its default `code-dynamic` count and is also listed by data-dynamic.
    let legacy = code_entry(
      list(vec![leaf("defstruct"), leaf("Old"), list(vec![leaf(":a"), leaf(":dynamic")])]),
      CalcitTypeAnnotation::Dynamic,
    );
    let default_kinds = type_coverage::analyze_weak_types_entry("app.main", "Old", &legacy, &type_coverage::WeakTypeKind::all())
      .map(|row| row.occurrences.into_iter().map(|o| o.kind).collect::<Vec<_>>())
      .unwrap_or_default();
    assert_eq!(default_kinds, vec![type_coverage::WeakTypeKind::CodeDynamic]);
    assert_eq!(
      details(&legacy),
      vec![("data-dynamic:struct-field:a".to_owned(), "code@2.1".to_owned())]
    );
  }

  #[test]
  fn type_coverage_skips_generic_and_where_declarations_as_struct_fields() {
    let entry = code_entry(
      list(vec![
        leaf("defstruct"),
        leaf("ShownBox"),
        list(vec![leaf("'T")]),
        list(vec![list(vec![leaf("{}"), list(vec![leaf("'T"), leaf("Show")])])]),
        list(vec![list(vec![leaf(":value"), leaf("'T")])]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "ShownBox", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert_eq!(row.generics, vec!["'T"]);
    assert_eq!(row.where_bounds, vec!["('T Show)"]);
  }

  #[test]
  fn type_coverage_does_not_treat_defimpl_root_schema_as_dynamic_debt() {
    let entry = code_entry(
      list(vec![
        leaf("defimpl"),
        leaf("ShowImpl"),
        leaf("Show"),
        list(vec![leaf(".show"), leaf("nil")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "ShowImpl", &entry);
    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    let selected = std::collections::BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic]);
    assert!(type_coverage::analyze_weak_types_entry("app.main", "ShowImpl", &entry, &selected).is_none());
  }

  #[test]
  fn analyze_weak_types_distinguishes_tag_names_from_legacy_type_aliases() {
    let cases = [
      ("trait field name", "deftrait MobileInfo (:any 'Bool)", vec![]),
      ("struct field name", "defstruct Settings (:dynamic 'Bool)", vec![]),
      ("enum variant name", "defenum Mode (:any 'Number)", vec![]),
      ("ordinary tag data", "def settings $ {} (:any :dynamic)", vec![]),
      ("ordinary enum data", "def value $ :: :any :dynamic", vec![]),
      ("legacy field type", "defstruct Envelope (:payload :dynamic)", vec!["code@2.1"]),
      (
        "wrapped generic field type",
        "defstruct Envelope ((:any (:: :list :dynamic)))",
        vec!["code@2.0.1.2"],
      ),
      (
        "function schema types, not feature names",
        "defn demo (value)\n  hint-fn $ {} (:args $ [] :dynamic) (:return $ :: :list :dynamic) (:features $ #{} :any)\n  , value",
        vec!["code@3.1.1.1.1", "code@3.1.2.1.2"],
      ),
    ];
    for (label, source, expected_paths) in cases {
      let mut forms = cirru_parser::parse(source).expect("source fixture should parse");
      assert_eq!(forms.len(), 1, "{label}: one source definition");
      let entry = code_entry(forms.remove(0), CalcitTypeAnnotation::Dynamic);
      let row = type_coverage::analyze_weak_types_entry(
        "app.main",
        "fixture",
        &entry,
        &BTreeSet::from([type_coverage::WeakTypeKind::CodeDynamic]),
      );
      let paths = row
        .as_ref()
        .map(|row| row.occurrences.iter().map(|item| item.path.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
      assert_eq!(paths, expected_paths, "{label}: {row:?}");
    }
  }

  #[test]
  fn type_coverage_treats_dynamic_tag_not_any_tag_as_dynamic_debt() {
    let entry = code_entry(
      list(vec![leaf("defstruct"), leaf("Envelope"), list(vec![leaf(":any"), leaf("String")])]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "Envelope", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Full);
    assert!(
      type_coverage::analyze_weak_types_entry("app.main", "Envelope", &entry, &type_coverage::WeakTypeKind::all()).is_none(),
      "struct field named :any with String type is not dynamic debt"
    );
  }

  #[test]
  fn type_coverage_marks_dynamic_struct_fields_as_partial() {
    let entry = code_entry(
      list(vec![
        leaf("defstruct"),
        leaf("Boxed"),
        list(vec![list(vec![leaf(":value"), leaf(":dynamic")])]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_code_entry("app.main", "Boxed", &entry);

    assert_eq!(row.kind, type_coverage::DefKind::Data);
    assert_eq!(row.level, type_coverage::CoverageLevel::Partial);
  }

  #[test]
  fn type_coverage_recognizes_ref_value_schemas() {
    let dynamic_ref = code_entry(
      list(vec![leaf("defref"), leaf("*cache"), list(vec![leaf("{}")])]),
      CalcitTypeAnnotation::Ref(calcit::calcit::DYNAMIC_TYPE.clone(), Default::default()),
    );
    let typed_ref = code_entry(
      list(vec![leaf("defref"), leaf("*enabled?"), leaf("false")]),
      CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Bool), Default::default()),
    );

    let dynamic_row = type_coverage::analyze_code_entry("app.main", "*cache", &dynamic_ref);
    let typed_row = type_coverage::analyze_code_entry("app.main", "*enabled?", &typed_ref);

    assert_eq!(dynamic_row.kind, type_coverage::DefKind::Data);
    assert_eq!(dynamic_row.level, type_coverage::CoverageLevel::Partial);
    assert!(
      dynamic_row
        .schema_issues
        .iter()
        .any(|issue| issue.contains("[W_SCHEMA_DYNAMIC]") && issue.contains("schema.item") && issue.contains("quote $ Ref T")),
      "dynamic ref should carry an actionable issue: {:?}",
      dynamic_row.schema_issues
    );
    assert_eq!(typed_row.kind, type_coverage::DefKind::Data);
    assert_eq!(typed_row.level, type_coverage::CoverageLevel::Full);
    assert!(typed_row.schema_issues.is_empty(), "typed ref should not carry issues");
  }

  #[test]
  fn validate_runtime_impl_is_skipped() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 2, false);
    let code = Cirru::Leaf(Arc::from("&runtime-implementation"));
    let issues = type_coverage::validate_def_vs_schema("calcit.core", "some-proc", &code, &schema);
    assert!(issues.is_empty(), "runtime-implementation should be skipped: {issues:?}");
  }

  #[test]
  fn validate_correct_defn_no_issues() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 2, false);
    let code = defn_code(&["a", "b"], false);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
    assert!(issues.is_empty(), "correct defn should have no issues: {issues:?}");
  }

  #[test]
  fn validate_correct_defn_with_rest_no_issues() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 1, true);
    let code = defn_code(&["a"], true);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
    assert!(issues.is_empty(), "correct defn with rest should have no issues: {issues:?}");
  }

  #[test]
  fn validate_kind_mismatch_fn_vs_defmacro() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 1, false);
    let code = defmacro_code(&["a"]);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
    assert!(!issues.is_empty(), "kind mismatch fn/defmacro should be detected");
    assert!(issues[0].contains(":fn") && issues[0].contains("defmacro"), "issue: {}", issues[0]);
  }

  #[test]
  fn validate_kind_mismatch_macro_vs_defn() {
    let schema = fn_schema_annotation(SchemaKind::Macro, 1, false);
    let code = defn_code(&["a"], false);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
    assert!(!issues.is_empty(), "kind mismatch macro/defn should be detected");
    assert!(issues[0].contains(":macro") && issues[0].contains("defn"), "issue: {}", issues[0]);
  }

  #[test]
  fn validate_macro_required_arity_mismatch_is_reported() {
    let schema = fn_schema_annotation(SchemaKind::Macro, 1, false);
    let code = defmacro_code(&["a", "b"]);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
    assert!(
      issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
      "{issues:?}"
    );
  }

  #[test]
  fn strict_macro_requires_declared_parameter_shape() {
    let schema = macro_schema_with_optional(0, 0, false);
    let code = defmacro_code(&["a", "b"]);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
    assert!(
      issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
      "strict macro schema must constrain parameters: {issues:?}"
    );
  }

  #[test]
  fn validate_macro_optional_and_rest_shapes() {
    let legacy_code = list(vec![
      leaf("defmacro"),
      leaf("test-macro"),
      list(vec![leaf("a"), leaf("?"), leaf("b"), leaf("&"), leaf("xs")]),
      leaf("nil"),
    ]);
    let schema = macro_schema_with_optional(1, 0, true);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &legacy_code, &schema);
    assert!(issues.iter().any(|issue| issue.starts_with("[E_DEF_PARAM_SHAPE]")), "{issues:?}");

    let code = list(vec![
      leaf("defmacro"),
      leaf("test-macro"),
      list(vec![leaf("a"), leaf("&"), leaf("xs")]),
      leaf("nil"),
    ]);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &schema);
    assert!(issues.is_empty(), "well-formed rest macro should pass: {issues:?}");

    let mismatch = macro_schema_with_optional(2, 1, false);
    let issues = type_coverage::validate_def_vs_schema("myns", "my-macro", &code, &mismatch);
    assert!(
      issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REQUIRED_ARGS]")),
      "{issues:?}"
    );
    assert!(
      issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_OPTIONAL_ARGS]")),
      "{issues:?}"
    );
    assert!(issues.iter().any(|issue| issue.starts_with("[E_SCHEMA_REST_ARGS]")), "{issues:?}");
  }

  #[test]
  fn validate_arity_mismatch_detected() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 3, false); // schema expects 3 args
    let code = defn_code(&["a", "b"], false); // code has 2
    let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
    assert!(!issues.is_empty(), "arity mismatch should be detected");
    assert!(issues.iter().any(|i| i.contains("3") && i.contains("2")), "issues: {issues:?}");
  }

  #[test]
  fn validate_rest_mismatch_schema_has_rest_code_does_not() {
    let schema = fn_schema_annotation(SchemaKind::Fn, 1, true); // schema has rest
    let code = defn_code(&["a"], false); // code has no rest
    let issues = type_coverage::validate_def_vs_schema("myns", "my-fn", &code, &schema);
    assert!(!issues.is_empty(), "rest mismatch should be detected");
    assert!(issues.iter().any(|i| i.contains(":rest")), "issues: {issues:?}");
  }

  #[test]
  fn analyze_param_arity_basic() {
    // ([] a b c)
    let args = list(vec![leaf("[]"), leaf("a"), leaf("b"), leaf("c")]);
    let (req, rest) = type_coverage::analyze_param_arity(Some(&args));
    assert_eq!(req, 3);
    assert!(!rest);
  }

  #[test]
  fn analyze_param_arity_with_rest() {
    // ([] a & xs)
    let args = list(vec![leaf("[]"), leaf("a"), leaf("&"), leaf("xs")]);
    let (req, rest) = type_coverage::analyze_param_arity(Some(&args));
    assert_eq!(req, 1);
    assert!(rest);
  }

  #[test]
  fn validate_core_include_schema_matches_code() {
    let core_file_content = fs::read_to_string("crates/calcit-core/cirru/calcit-core.cirru").expect("Failed to read calcit-core.cirru");
    let edn_data = cirru_edn::parse(&core_file_content).expect("Failed to parse cirru content as EDN");
    let snapshot =
      snapshot::load_snapshot_data(&edn_data, "crates/calcit-core/cirru/calcit-core.cirru").expect("Failed to parse snapshot");
    let core_file = snapshot.files.get("calcit.core").expect("calcit.core file should exist");
    let entry = core_file.defs.get("include").expect("include should exist");

    let issues = type_coverage::validate_def_vs_schema("calcit.core", "include", &entry.code, &entry.schema);
    assert!(
      issues.is_empty(),
      "include schema should match code: {issues:?}; code={:?}",
      entry.code
    );
  }

  #[test]
  fn parse_weak_type_kinds_rejects_unknown_values() {
    let err = type_coverage::parse_weak_type_kinds("schema-dynamic,unknown").expect_err("unknown filters should fail");
    assert!(err.contains("unknown"), "err: {err}");
    assert!(type_coverage::parse_weak_type_kinds("unresolved-type-slot").is_ok());
    assert!(type_coverage::parse_weak_type_kinds("unsafe-coerce").is_ok());
  }

  #[test]
  fn analyze_weak_types_surfaces_only_unbound_type_slots() {
    calcit::calcit::clear_type_slots();
    let slot: Arc<str> = Arc::from("dispatch-op");
    let entry = code_entry(
      list(vec![leaf("defn"), leaf("dispatch!"), list(vec![leaf("op")]), leaf("op")]),
      CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeSlot(slot.clone()))],
        return_type: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeSlot(slot)))),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })),
    );

    let selected = BTreeSet::from([type_coverage::WeakTypeKind::UnresolvedTypeSlot]);
    let row =
      type_coverage::analyze_weak_types_entry("app.main", "dispatch!", &entry, &selected).expect("unbound slots should be reported");
    assert_eq!(row.occurrences.len(), 2);
    assert!(
      row
        .occurrences
        .iter()
        .all(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::UnresolvedTypeSlot)
    );
    assert!(row.occurrences.iter().any(|occurrence| occurrence.path == "schema.args.0"));
    assert!(row.occurrences.iter().any(|occurrence| occurrence.path == "schema.return.item"));

    let coverage = type_coverage::analyze_code_entry("app.main", "dispatch!", &entry);
    assert_eq!(coverage.level, type_coverage::CoverageLevel::Partial);
    assert!(coverage.schema_issues.iter().any(|issue| issue.contains("W_UNRESOLVED_TYPE_SLOT")));

    calcit::calcit::configure_entry_type_slots(&std::collections::HashMap::from([(
      "dispatch-op".to_owned(),
      "app.schema/Op".to_owned(),
    )]))
    .expect("configure slot binding");
    assert!(type_coverage::analyze_weak_types_entry("app.main", "dispatch!", &entry, &selected).is_none());

    calcit::calcit::configure_entry_type_slots(&std::collections::HashMap::from([(
      "dispatch-op".to_owned(),
      ":dynamic".to_owned(),
    )]))
    .expect("configure explicit dynamic slot binding");
    let dynamic_slot = type_coverage::analyze_weak_types_entry(
      "app.main",
      "dispatch!",
      &entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::SchemaDynamic]),
    )
    .expect("explicit Dynamic slot binding should remain visible");
    assert!(
      dynamic_slot
        .occurrences
        .iter()
        .all(|occurrence| { occurrence.intent == type_coverage::WeakTypeIntent::IntentionalTypeSlotDynamic })
    );
    calcit::calcit::clear_type_slots();
  }

  #[test]
  fn parse_weak_type_intents_rejects_unknown_values() {
    let err = type_coverage::parse_weak_type_intents("unresolved,guessed").expect_err("unknown intents should fail");
    assert!(err.contains("guessed"), "err: {err}");
    assert!(type_coverage::parse_weak_type_intents("declared-unit").is_ok());
    let retired = type_coverage::parse_weak_type_intents("declared-optional").expect_err("retired intent should fail");
    assert!(retired.contains("0.33.0"), "err: {retired}");
    assert!(type_coverage::parse_weak_type_intents("explicit-unsafe").is_ok());
  }

  #[test]
  fn analyze_weak_types_inventories_unsafe_coerce_with_target_and_path() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("load-id"),
        list(vec![]),
        list(vec![leaf("unsafe-coerce"), leaf("js/nanoid"), leaf("'String")]),
      ]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::String),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::from([cirru_edn::EdnTag::new("js-ffi")])),
      }))
      .into(),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry(
      "js-ffi.raw.ids",
      "load-id",
      &entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::UnsafeCoerce]),
    )
    .expect("unsafe coercion should be inventoried");
    assert_eq!(row.occurrences.len(), 1);
    let occurrence = &row.occurrences[0];
    assert_eq!(occurrence.kind, type_coverage::WeakTypeKind::UnsafeCoerce);
    assert_eq!(occurrence.intent, type_coverage::WeakTypeIntent::ExplicitUnsafe);
    assert_eq!(occurrence.path, "code@3");
    assert_eq!(occurrence.detail, "unsafe-coerce:target='String");
    assert_eq!(
      occurrence.unsafe_evidence,
      Some(type_coverage::UnsafeCoerceEvidence {
        source_form: "raw-js-value".to_owned(),
        target_schema: "'String".to_owned(),
        js_ffi_feature: true,
        raw_adapter_namespace: true,
      })
    );

    let mut snapshot = snapshot::Snapshot {
      package: "js-ffi".to_owned(),
      ..snapshot::Snapshot::default()
    };
    snapshot.files.insert(
      "js-ffi.raw.ids".to_owned(),
      snapshot::FileInSnapShot {
        ns: snapshot::NsEntry {
          doc: String::new(),
          code: list(vec![leaf("ns"), leaf("js-ffi.raw.ids")]),
        },
        defs: std::collections::HashMap::from([("load-id".to_owned(), entry)]),
      },
    );
    let options = WeakTypesCommand {
      ns: Some("js-ffi.raw.ids".to_owned()),
      ns_prefix: None,
      only: Some("unsafe-coerce".to_owned()),
      coverage_level: None,
      intent: None,
      format: "json".to_owned(),
      deps: false,
      ffi_evidence: false,
      schema_evidence: false,
      summary_only: false,
      incremental: false,
    };
    let json = type_coverage::format_weak_types_json(&options, &snapshot).expect("unsafe evidence JSON should format");
    let value: serde_json::Value = serde_json::from_str(&json).expect("unsafe evidence JSON should parse");
    assert_eq!(value["schema_version"], 9);
    assert_eq!(
      value["data"]["definitions"][0]["occurrences"][0]["evidence"]["source_form"],
      "raw-js-value"
    );
    assert_eq!(
      value["data"]["definitions"][0]["occurrences"][0]["evidence"]["js_ffi_feature"],
      true
    );
    assert_eq!(
      value["data"]["definitions"][0]["occurrences"][0]["evidence"]["raw_adapter_namespace"],
      true
    );
  }

  #[test]
  fn analyze_weak_types_skips_nested_quoted_unsafe_coerce_but_keeps_unquote() {
    let unsafe_coerce = || list(vec![leaf("unsafe-coerce"), leaf("value"), leaf("String")]);
    let entry = code_entry(
      list(vec![
        leaf("defn"),
        leaf("template"),
        list(vec![]),
        list(vec![leaf("quote"), list(vec![leaf("do"), unsafe_coerce()])]),
        list(vec![leaf("quasiquote"), list(vec![leaf("do"), unsafe_coerce()])]),
        list(vec![
          leaf("quasiquote"),
          list(vec![leaf("do"), list(vec![leaf("~"), unsafe_coerce()])]),
        ]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_weak_types_entry(
      "app.macro",
      "template",
      &entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::UnsafeCoerce]),
    )
    .expect("the quasiquote unquote should remain executable");

    assert_eq!(row.occurrences.len(), 1, "occurrences: {:?}", row.occurrences);
    assert_eq!(row.occurrences[0].path, "code@5.1.1.1");
    assert_eq!(
      row.occurrences[0]
        .unsafe_evidence
        .as_ref()
        .map(|evidence| evidence.source_form.as_str()),
      Some("value")
    );
  }

  #[test]
  fn analyze_weak_types_skips_quoted_dynamic_but_keeps_unquoted_schema() {
    let entry = code_entry(
      list(vec![
        leaf("defn"),
        leaf("template"),
        list(vec![]),
        list(vec![
          leaf("quote"),
          list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
        ]),
        list(vec![
          leaf("quasiquote"),
          list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
        ]),
        list(vec![
          leaf("quasiquote"),
          list(vec![leaf("assert-type"), leaf("value"), list(vec![leaf("~"), leaf(":dynamic")])]),
        ]),
        list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
      ]),
      CalcitTypeAnnotation::Dynamic,
    );

    let row = type_coverage::analyze_weak_types_entry(
      "app.macro",
      "template",
      &entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeDynamic]),
    )
    .expect("unquoted Dynamic positions should remain visible");

    let paths = row.occurrences.iter().map(|item| item.path.as_str()).collect::<Vec<_>>();
    assert_eq!(paths, vec!["code@5.1.2.1", "code@6.2"]);
  }

  #[test]
  fn analyze_weak_types_marks_decode_boundary_inputs() {
    let fn_schema = |return_type: Arc<CalcitTypeAnnotation>| {
      CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::from([cirru_edn::EdnTag::new(calcit::calcit::DECODE_BOUNDARY_FEATURE)])),
      }))
    };
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("read-n"),
        list(vec![leaf("x")]),
        list(vec![leaf("if"), list(vec![leaf("number?"), leaf("x")]), leaf("x"), leaf("0")]),
      ]),
      schema: fn_schema(Arc::new(CalcitTypeAnnotation::Number)).into(),
      ffi: None,
    };
    let row = type_coverage::analyze_weak_types_entry("app.main", "read-n", &entry, &type_coverage::WeakTypeKind::all())
      .expect("the Dynamic input stays visible");
    let input = row
      .occurrences
      .iter()
      .find(|occurrence| occurrence.path == "schema.args.0")
      .expect("schema.args.0 is reported");
    assert_eq!(input.intent, type_coverage::WeakTypeIntent::IntentionalDecode);
    assert!(
      row
        .occurrences
        .iter()
        .all(|occurrence| occurrence.intent != type_coverage::WeakTypeIntent::Unresolved),
      "{:?}",
      row.occurrences
    );

    // The marker never applies to a function that still returns Dynamic.
    let shape = fn_schema(calcit::calcit::DYNAMIC_TYPE.clone());
    let reason = calcit::calcit::decode_boundary_shape_error(&shape).expect("Dynamic return is rejected");
    assert!(reason.contains("concrete return type"), "{reason}");
  }

  #[test]
  fn analyze_weak_types_marks_dynamic_ffi_boundaries_as_intentional() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("ffi-wrapper"),
        list(vec![leaf("value"), leaf("state")]),
        list(vec![leaf("assert-type"), leaf("value"), leaf(":dynamic")]),
        list(vec![
          leaf("&let"),
          list(vec![leaf("target"), leaf("value")]),
          list(vec![leaf(".!focus"), leaf("target")]),
        ]),
        list(vec![leaf("println"), leaf("state")]),
        leaf("nil"),
      ]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone(), calcit::calcit::DYNAMIC_TYPE.clone()],
        return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::from([cirru_edn::EdnTag::new("js-ffi")])),
      }))
      .into(),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry("app.main", "ffi-wrapper", &entry, &type_coverage::WeakTypeKind::all())
      .expect("should find weak types");

    // `value` reaches `.!focus` through `target`; `state` and the `nil` return
    // stay on the Calcit side of the adapter.
    let intent_at = |kind: type_coverage::WeakTypeKind, path: &str| {
      row
        .occurrences
        .iter()
        .find(|occurrence| occurrence.kind == kind && occurrence.path == path)
        .map(|occurrence| occurrence.intent)
    };
    let schema = type_coverage::WeakTypeKind::SchemaDynamic;
    assert_eq!(
      intent_at(schema, "schema.args.0"),
      Some(type_coverage::WeakTypeIntent::IntentionalJsFfi)
    );
    assert_eq!(
      intent_at(schema, "schema.args.1"),
      Some(type_coverage::WeakTypeIntent::JsFfiNonHost)
    );
    assert_eq!(
      intent_at(schema, "schema.return"),
      Some(type_coverage::WeakTypeIntent::JsFfiNonHost)
    );
    for occurrence in row
      .occurrences
      .iter()
      .filter(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::CodeDynamic)
    {
      assert_eq!(
        occurrence.intent,
        type_coverage::WeakTypeIntent::IntentionalJsFfi,
        "occurrence: {occurrence:?}"
      );
    }
    assert!(
      row
        .occurrences
        .iter()
        .any(|occurrence| occurrence.kind == type_coverage::WeakTypeKind::CodeNil
          && occurrence.intent == type_coverage::WeakTypeIntent::Unresolved),
      "nil should remain unresolved: {:?}",
      row.occurrences
    );
  }

  #[test]
  fn analysis_json_envelopes_preserve_filters_and_definition_paths() {
    let entry = snapshot::CodeEntry {
      doc: "demo".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![leaf("defn"), leaf("demo"), list(vec![leaf("value")]), leaf("nil")]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
        return_type: calcit::calcit::DYNAMIC_TYPE.clone(),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))
      .into(),
      ffi: None,
    };
    let mut snapshot = snapshot::Snapshot {
      package: "app".to_owned(),
      ..snapshot::Snapshot::default()
    };
    snapshot.files.insert(
      "app.main".to_owned(),
      snapshot::FileInSnapShot {
        ns: snapshot::NsEntry {
          doc: String::new(),
          code: list(vec![leaf("ns"), leaf("app.main")]),
        },
        defs: std::collections::HashMap::from([("demo".to_owned(), entry)]),
      },
    );

    let check_options = CheckTypesCommand {
      ns: Some("app.main".to_owned()),
      ns_prefix: None,
      only: None,
      format: "json".to_owned(),
      deps: false,
      summary_only: false,
      incremental: false,
    };
    let check_json = type_coverage::format_check_types_json(&check_options, &snapshot).expect("coverage JSON should format");
    let check_value: serde_json::Value = serde_json::from_str(&check_json).expect("coverage JSON should parse");
    assert_eq!(check_value["command"], "analyze.check-types");
    assert_eq!(check_value["data"]["definitions"][0]["id"], "app.main/demo");

    let weak_options = WeakTypesCommand {
      ns: Some("app.main".to_owned()),
      ns_prefix: None,
      only: None,
      coverage_level: None,
      intent: Some("unresolved".to_owned()),
      format: "json".to_owned(),
      deps: false,
      ffi_evidence: false,
      schema_evidence: false,
      summary_only: false,
      incremental: false,
    };
    let weak_json = type_coverage::format_weak_types_json(&weak_options, &snapshot).expect("weak type JSON should format");
    let weak_value: serde_json::Value = serde_json::from_str(&weak_json).expect("weak type JSON should parse");
    assert_eq!(weak_value["schema_version"], 9);
    assert_eq!(weak_value["command"], "analyze.weak-types");
    assert_eq!(weak_value["data"]["filters"]["intent"], "unresolved");
    assert_eq!(weak_value["data"]["definitions"][0]["occurrences"][0]["path"], "schema.args.0");
    assert!(weak_value["data"]["definitions"][0]["occurrences"][0]["suggestion"].is_string());
    assert_eq!(weak_value["diagnostics"][0]["code"], "W_DYNAMIC_TYPE_DEBT");
    assert!(
      weak_value["diagnostics"]
        .as_array()
        .expect("diagnostics should be an array")
        .iter()
        .any(|diagnostic| diagnostic["code"] == "W_NIL_TYPE_DEBT")
    );
    assert_eq!(weak_value["data"]["summary"]["intents"]["declared-unit"], 0);
    assert!(weak_value["data"]["summary"].get("dynamic_usage").is_none());
    assert_eq!(weak_value["data"]["summary"]["hits"], 3);
    assert_eq!(check_value["diagnostics"][0]["code"], "W_TYPE_COVERAGE_GAPS");

    let mut check_summary_options = check_options;
    check_summary_options.summary_only = true;
    let check_summary_json =
      type_coverage::format_check_types_json(&check_summary_options, &snapshot).expect("coverage summary JSON should format");
    let check_summary: serde_json::Value = serde_json::from_str(&check_summary_json).expect("coverage summary JSON should parse");
    assert_eq!(check_summary["data"]["summary"]["definitions"], 1);
    assert_eq!(check_summary["data"]["definitions"], serde_json::json!([]));

    let mut weak_summary_options = weak_options;
    weak_summary_options.summary_only = true;
    let weak_summary_json =
      type_coverage::format_weak_types_json(&weak_summary_options, &snapshot).expect("weak summary JSON should format");
    let weak_summary: serde_json::Value = serde_json::from_str(&weak_summary_json).expect("weak summary JSON should parse");
    assert_eq!(weak_summary["data"]["summary"]["definitions"], 1);
    assert_eq!(weak_summary["data"]["definitions"], serde_json::json!([]));
  }

  #[test]
  fn analyze_weak_types_entry_finds_schema_and_code_hits() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: std::collections::HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("demo"),
        list(vec![]),
        list(vec![leaf("assert-type"), leaf("x"), leaf(":dynamic")]),
        leaf("nil"),
      ]),
      schema: fn_schema_annotation(SchemaKind::Fn, 1, false).into(),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry("app.main", "demo", &entry, &type_coverage::WeakTypeKind::all())
      .expect("should find hits");
    let kinds = row.occurrences.iter().map(|item| item.kind).collect::<Vec<_>>();
    let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

    assert!(kinds.contains(&type_coverage::WeakTypeKind::SchemaDynamic), "kinds: {kinds:?}");
    assert!(kinds.contains(&type_coverage::WeakTypeKind::CodeDynamic), "kinds: {kinds:?}");
    assert!(kinds.contains(&type_coverage::WeakTypeKind::CodeNil), "kinds: {kinds:?}");
    assert!(details.contains(&"schema-dynamic:arg"), "details: {details:?}");
    assert!(details.contains(&"schema-dynamic:return"), "details: {details:?}");
    assert!(details.contains(&"code-dynamic:assert-type"), "details: {details:?}");
    assert!(details.contains(&"code-nil:literal"), "details: {details:?}");
  }

  #[test]
  fn analyze_weak_types_entry_classifies_nil_branches_and_schema_rest() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: std::collections::HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("branchy"),
        list(vec![]),
        list(vec![leaf("if"), leaf("flag"), leaf("nil"), leaf("nil")]),
      ]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
        return_type: Arc::new(CalcitTypeAnnotation::Bool),
        fn_kind: SchemaKind::Fn,
        rest_type: Some(calcit::calcit::DYNAMIC_TYPE.clone()),
        features: Arc::new(HashSet::new()),
      }))
      .into(),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry("app.main", "branchy", &entry, &type_coverage::WeakTypeKind::all())
      .expect("should find hits");
    let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

    assert!(details.contains(&"schema-dynamic:rest"), "details: {details:?}");
    assert!(details.contains(&"code-nil:if-then"), "details: {details:?}");
    assert!(details.contains(&"code-nil:if-else"), "details: {details:?}");
  }

  #[test]
  fn analyze_weak_types_classifies_only_returned_nil_as_declared_unit_debt() {
    let unit_entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("unit-step"),
        list(vec![]),
        list(vec![leaf("do"), leaf("nil"), leaf("nil")]),
      ]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::Unit),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))
      .into(),
      ffi: None,
    };
    let unit_row = type_coverage::analyze_weak_types_entry(
      "app.main",
      "unit-step",
      &unit_entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
    )
    .expect("unit nil occurrences");
    assert_eq!(
      unit_row.occurrences[0].intent,
      type_coverage::WeakTypeIntent::Unresolved,
      "an intermediate Nil does not inherit the function return contract"
    );
    assert_eq!(
      unit_row.occurrences[1].intent,
      type_coverage::WeakTypeIntent::DeclaredUnit,
      "the returned Nil is identified as violating the Unit contract"
    );

    let single_do_entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("single-unit-step"),
        list(vec![]),
        list(vec![leaf("do"), leaf("nil")]),
      ]),
      schema: unit_entry.schema.clone(),
      ffi: None,
    };
    let single_do_row = type_coverage::analyze_weak_types_entry(
      "app.main",
      "single-unit-step",
      &single_do_entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
    )
    .expect("single-expression do nil occurrence");
    assert_eq!(
      single_do_row.occurrences[0].intent,
      type_coverage::WeakTypeIntent::DeclaredUnit,
      "the sole expression in do is its return position"
    );

    let unit_macro_entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![leaf("defn"), leaf("explicit-unit"), list(vec![]), list(vec![leaf(";nil")])]),
      schema: unit_entry.schema.clone(),
      ffi: None,
    };
    let unit_macro_row = type_coverage::analyze_weak_types_entry(
      "app.main",
      "explicit-unit",
      &unit_macro_entry,
      &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
    )
    .expect("explicit ;nil occurrence");
    assert_eq!(unit_macro_row.occurrences[0].detail, "code-nil:nil-macro:literal");
    assert_eq!(unit_macro_row.occurrences[0].intent, type_coverage::WeakTypeIntent::DeclaredUnit);

    let quoted_nil_entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![
        leaf("defn"),
        leaf("nil-code"),
        list(vec![]),
        list(vec![leaf("quote"), leaf("nil")]),
      ]),
      schema: unit_entry.schema.clone(),
      ffi: None,
    };
    assert!(
      type_coverage::analyze_weak_types_entry(
        "app.main",
        "nil-code",
        &quoted_nil_entry,
        &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
      )
      .is_none(),
      "quoted Nil is code data rather than a runtime nil value"
    );

    let empty_unit_entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: list(vec![leaf("defn"), leaf("implicit-unit"), list(vec![])]),
      schema: unit_entry.schema,
      ffi: None,
    };
    assert!(
      type_coverage::analyze_weak_types_entry(
        "app.main",
        "implicit-unit",
        &empty_unit_entry,
        &BTreeSet::from([type_coverage::WeakTypeKind::CodeNil]),
      )
      .is_none(),
      "an empty Unit function should not need an explicit nil form"
    );
  }

  #[test]
  fn analyze_weak_types_entry_classifies_nested_schema_dynamic_shapes() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: std::collections::HashSet::new(),
      code: list(vec![leaf("defn"), leaf("nested"), list(vec![]), leaf("x")]),
      schema: CalcitTypeAnnotation::Fn(Arc::new(calcit::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::List(calcit::calcit::DYNAMIC_TYPE.clone()))],
        return_type: Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          calcit::calcit::DYNAMIC_TYPE.clone(),
        )),
        fn_kind: SchemaKind::Fn,
        rest_type: Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(
          calcit::calcit::CalcitFnTypeAnnotation {
            open_reason: Default::default(),
            cases: Default::default(),
            guard: None,
            runtime_arity: None,
            generics: Arc::new(vec![]),
            where_bounds: Arc::new(vec![]),
            arg_types: vec![calcit::calcit::DYNAMIC_TYPE.clone()],
            return_type: Arc::new(CalcitTypeAnnotation::Bool),
            fn_kind: SchemaKind::Fn,
            rest_type: None,
            features: Arc::new(HashSet::new()),
          },
        )))),
        features: Arc::new(HashSet::new()),
      }))
      .into(),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry("app.main", "nested", &entry, &type_coverage::WeakTypeKind::all())
      .expect("should find hits");
    let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

    assert!(details.contains(&"schema-dynamic:arg:list-item"), "details: {details:?}");
    assert!(details.contains(&"schema-dynamic:return:map-value"), "details: {details:?}");
    assert!(details.contains(&"schema-dynamic:rest:fn-arg"), "details: {details:?}");
  }

  #[test]
  fn analyze_weak_types_entry_classifies_non_fn_composite_root_shapes() {
    let entry = snapshot::CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: std::collections::HashSet::new(),
      code: leaf("demo"),
      schema: Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::List(calcit::calcit::DYNAMIC_TYPE.clone())),
      )),
      ffi: None,
    };

    let row = type_coverage::analyze_weak_types_entry("app.main", "map-root", &entry, &type_coverage::WeakTypeKind::all())
      .expect("should find hits");
    let details = row.occurrences.iter().map(|item| item.detail.as_str()).collect::<Vec<_>>();

    assert!(details.contains(&"schema-dynamic:root:map-value:list-item"), "details: {details:?}");
  }

  #[test]
  fn affected_test_selection_uses_transitive_compiled_dependencies() {
    let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    builtins::effects::init_effects_states();
    injection::inject_platform_apis();

    let namespace = format!("app.test-metadata-{}", std::process::id());
    let snippet = format!("ns {namespace}\n\ndefn add (a b)\n  + a b\n\ndefn consumer ()\n  add 1 2\n\ndefn unrelated () nil");
    let mut project = snapshot::Snapshot::default();
    project.files.insert(
      namespace.clone(),
      snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
    );
    let file = project.files.get_mut(&namespace).expect("test namespace should exist");
    file.defs.get_mut("add").expect("add should exist").tests.push(snapshot::TestEntry {
      name: "direct".to_owned(),
      code: list(vec![leaf("assert="), leaf("3"), list(vec![leaf("add"), leaf("1"), leaf("2")])]),
      tags: HashSet::new(),
    });
    file
      .defs
      .get_mut("consumer")
      .expect("consumer should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "transitive".to_owned(),
        code: list(vec![leaf("assert="), leaf("3"), list(vec![leaf("consumer")])]),
        tags: HashSet::new(),
      });
    file
      .defs
      .get_mut("unrelated")
      .expect("unrelated should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "must-not-run".to_owned(),
        code: list(vec![leaf("raise"), leaf("|unrelated-test-ran")]),
        tags: HashSet::new(),
      });
    for (core_ns, core_file) in &cached_core_snapshot().files {
      project.files.insert(core_ns.clone(), core_file.clone());
    }

    let options = TestCommand {
      target: None,
      name: None,
      tag: vec![],
      exclude_tag: vec![],
      affected: vec![format!("{namespace}/add")],
      list: false,
      fail_fast: false,
      require_match: false,
      summary_only: false,
      format: "human".to_owned(),
    };
    let project_namespaces = HashSet::from([namespace]);
    run_tests(&options, &project, &project_namespaces).expect("only direct and transitive tests should run");
  }

  #[test]
  fn default_test_scope_excludes_core_and_dependency_namespaces() {
    let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    builtins::effects::init_effects_states();
    injection::inject_platform_apis();

    let namespace = format!("app.default-test-scope-{}", std::process::id());
    let snippet = format!("ns {namespace}\n\ndefn local () nil");
    let mut project = snapshot::Snapshot::default();
    project.files.insert(
      namespace.clone(),
      snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
    );
    project
      .files
      .get_mut(&namespace)
      .expect("project namespace should exist")
      .defs
      .get_mut("local")
      .expect("local should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "project-test".to_owned(),
        code: leaf("true"),
        tags: HashSet::new(),
      });

    let mut core = cached_core_snapshot().clone();
    core
      .files
      .get_mut("calcit.core")
      .expect("calcit.core should exist")
      .defs
      .get_mut("assert")
      .expect("calcit.core/assert should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "must-not-run-by-default".to_owned(),
        code: list(vec![leaf("raise"), leaf("|core-test-ran")]),
        tags: HashSet::new(),
      });
    for (core_ns, core_file) in core.files {
      project.files.insert(core_ns, core_file);
    }

    let default_options = TestCommand {
      target: None,
      name: None,
      tag: vec![],
      exclude_tag: vec![],
      affected: vec![],
      list: false,
      fail_fast: false,
      require_match: false,
      summary_only: false,
      format: "human".to_owned(),
    };
    let project_namespaces = HashSet::from([namespace]);
    run_tests(&default_options, &project, &project_namespaces).expect("default scope should run only the project test");

    let explicit_core_options = TestCommand {
      target: Some("calcit.core/assert".to_owned()),
      name: Some("must-not-run-by-default".to_owned()),
      ..default_options
    };
    let error =
      run_tests(&explicit_core_options, &project, &project_namespaces).expect_err("an explicitly scoped core test should still run");
    assert!(error.contains("1 test(s) failed"), "unexpected error: {error}");
  }

  #[test]
  fn test_filters_can_exclude_tags_and_require_a_match() {
    let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    builtins::effects::init_effects_states();
    injection::inject_platform_apis();

    let namespace = format!("app.test-filter-{}", std::process::id());
    let snippet = format!("ns {namespace}\n\ndefn fast () true\n\ndefn slow () true");
    let mut project = snapshot::Snapshot::default();
    project.files.insert(
      namespace.clone(),
      snapshot::create_file_from_snippet(&snippet).expect("test project should parse"),
    );
    let file = project.files.get_mut(&namespace).expect("test namespace should exist");
    file
      .defs
      .get_mut("fast")
      .expect("fast should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "fast-guard".to_owned(),
        code: leaf("true"),
        tags: HashSet::from([EdnTag::new("fast")]),
      });
    file
      .defs
      .get_mut("slow")
      .expect("slow should exist")
      .tests
      .push(snapshot::TestEntry {
        name: "slow-guard".to_owned(),
        code: list(vec![leaf("raise"), leaf("|slow-test-ran")]),
        tags: HashSet::from([EdnTag::new("slow")]),
      });
    for (core_ns, core_file) in &cached_core_snapshot().files {
      project.files.insert(core_ns.clone(), core_file.clone());
    }

    let options = TestCommand {
      target: None,
      name: None,
      tag: vec![],
      exclude_tag: vec!["slow".to_owned()],
      affected: vec![],
      list: false,
      fail_fast: false,
      require_match: false,
      summary_only: false,
      format: "human".to_owned(),
    };
    let project_namespaces = HashSet::from([namespace]);
    run_tests(&options, &project, &project_namespaces).expect("excluded slow test should not run");

    let missing_options = TestCommand {
      tag: vec!["missing".to_owned()],
      require_match: true,
      ..options
    };
    let error = run_tests(&missing_options, &project, &project_namespaces).expect_err("missing selection should fail when required");
    assert_eq!(error, "No tests matched the requested selection");
  }

  #[test]
  fn summary_test_report_omits_rows_and_tracks_executed_count() {
    let tests = vec![RunnableTest {
      namespace: "app.main".to_owned(),
      definition: "demo".to_owned(),
      name: "guard".to_owned(),
      synthetic_definition: "&calcit:test:0".to_owned(),
      code: leaf("true"),
    }];
    let report = make_test_report("run", &tests, 1, 0, 1.5, true, vec![]);
    assert_eq!(report.detail, "summary");
    assert_eq!(report.selected, 1);
    assert_eq!(report.executed, 1);
    assert!(report.tests.is_empty());
  }
}
