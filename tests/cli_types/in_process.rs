//! Shared helpers for running pure type-check and evaluation tests in-process
//! via `calcit::test_support` instead of spawning cold `calcit` subprocesses.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Once;

use calcit::test_support::{CheckOptions, CheckOutcome, EvalOutcome};
use cirru_edn::{Edn, EdnListView, EdnMapView, EdnStructView, EdnTag};
use cirru_parser::Cirru;

static INIT_PLATFORM_APIS: Once = Once::new();

fn ensure_platform_apis() {
  INIT_PLATFORM_APIS.call_once(|| {
    calcit_cli::injection::inject_platform_apis();
  });
}

/// Run an in-process check over every definition in all project namespaces of a Cirru EDN snapshot.
pub fn check_all_defs_edn(edn_source: &str) -> CheckOutcome {
  ensure_platform_apis();
  calcit::test_support::check_snapshot_edn(edn_source, &CheckOptions::new().with_all_defs(true))
    .expect("snapshot EDN should parse and check in-process")
}

/// Run an in-process check over the active entry of a Cirru EDN snapshot.
pub fn check_default_edn(edn_source: &str) -> CheckOutcome {
  ensure_platform_apis();
  calcit::test_support::check_snapshot_edn(edn_source, &CheckOptions::new()).expect("snapshot EDN should parse and check in-process")
}

/// Run an in-process check over a Cirru EDN snapshot with custom [`CheckOptions`].
#[allow(dead_code)]
pub fn check_edn_with(edn_source: &str, options: &CheckOptions) -> CheckOutcome {
  ensure_platform_apis();
  calcit::test_support::check_snapshot_edn(edn_source, options).expect("snapshot EDN should parse and check in-process")
}

/// Run an in-process check over a Cirru snippet.
pub fn check_snippet(snippet: &str) -> CheckOutcome {
  ensure_platform_apis();
  calcit::test_support::check_snippet(snippet).expect("snippet should parse and check in-process")
}

/// Run an in-process check and evaluation over a Cirru snippet.
pub fn eval_snippet(snippet: &str) -> EvalOutcome {
  ensure_platform_apis();
  calcit::test_support::eval_snippet(snippet).expect("snippet should parse and evaluate in-process")
}

/// Format all diagnostics (error with optional location/hint, warnings, blocking advisories) into a single string.
pub fn format_check_diagnostics(outcome: &CheckOutcome) -> String {
  let mut lines = outcome.all_diagnostics();
  if let Some(err) = &outcome.error {
    if let Some(loc) = &err.location {
      lines.push(format!("@{loc}"));
    }
    if let Some(hint) = &err.hint {
      lines.push(format!("hint: {hint}"));
    }
  }
  lines.join("\n")
}

/// Format all diagnostics from an [`EvalOutcome`] into a single string.
pub fn format_eval_diagnostics(outcome: &EvalOutcome) -> String {
  let mut lines = Vec::new();
  if let Err(err) = &outcome.value {
    if let Some(code) = &err.code {
      lines.push(format!("[{code}] {}", err.msg));
    } else {
      lines.push(err.msg.clone());
    }
    if let Some(loc) = &err.location {
      lines.push(format!("@{loc}"));
    }
    if let Some(hint) = &err.hint {
      lines.push(format!("hint: {hint}"));
    }
  }
  for warning in outcome.warnings.iter().chain(outcome.blocking_advisories.iter()) {
    lines.push(warning.to_string());
  }
  lines.join("\n")
}

/// Return `true` if `outcome` has any warning, blocking advisory, or fatal error located at `ns/def`.
pub fn has_diagnostic_for_def(outcome: &CheckOutcome, ns: &str, def: &str) -> bool {
  let in_warnings = outcome
    .warnings
    .iter()
    .chain(outcome.blocking_advisories.iter())
    .any(|w| w.location().ns.as_ref() == ns && w.location().def.as_ref() == def);
  let in_error = outcome
    .error
    .as_ref()
    .and_then(|err| err.location.as_ref())
    .is_some_and(|loc| loc.ns.as_ref() == ns && loc.def.as_ref() == def);
  in_warnings || in_error
}

/// Assert that `ns/def` produced zero diagnostics in `outcome`.
pub fn assert_def_passed(outcome: &CheckOutcome, ns: &str, def: &str) {
  assert!(
    !has_diagnostic_for_def(outcome, ns, def),
    "expected {ns}/{def} to pass, but got diagnostics:\n{}",
    format_check_diagnostics(outcome)
  );
}

/// Assert that `ns/def` produced at least one diagnostic in `outcome`.
pub fn assert_def_failed(outcome: &CheckOutcome, ns: &str, def: &str) {
  assert!(
    has_diagnostic_for_def(outcome, ns, def),
    "expected {ns}/{def} to report a diagnostic, got:\n{}",
    format_check_diagnostics(outcome)
  );
}

/// Parse a `quote $ ...` (or plain Cirru) string into a single `Cirru` syntax node,
/// matching the `--code` argument syntax used by `calcit edit def` / `calcit edit schema`.
pub fn parse_quoted_cirru(code: &str) -> Cirru {
  let nodes = cirru_parser::parse(code).unwrap_or_else(|e| panic!("failed to parse Cirru `{code}`: {e}"));
  assert_eq!(nodes.len(), 1, "expected 1 top-level Cirru expression in `{code}`, got {nodes:?}");
  match &nodes[0] {
    Cirru::List(items) if items.len() == 2 && matches!(&items[0], Cirru::Leaf(head) if head.as_ref() == "quote") => items[1].clone(),
    other => other.clone(),
  }
}

fn find_key<'a>(map: &'a mut EdnMapView, name: &str) -> Option<&'a mut Edn> {
  if map.0.contains_key(&Edn::Symbol(name.into())) {
    map.0.get_mut(&Edn::Symbol(name.into()))
  } else if map.0.contains_key(&Edn::Str(name.into())) {
    map.0.get_mut(&Edn::Str(name.into()))
  } else {
    None
  }
}

fn struct_field_mut<'a>(rec: &'a mut EdnStructView, field: &str) -> Option<&'a mut Edn> {
  rec.pairs.iter_mut().find(|(k, _)| k.arc_str().as_ref() == field).map(|(_, v)| v)
}

fn set_struct_field(rec: &mut EdnStructView, field: &str, value: Edn) {
  if let Some(slot) = struct_field_mut(rec, field) {
    *slot = value;
  } else {
    rec.pairs.push((EdnTag::new(field), value));
    rec.pairs.sort_by_key(|(a, _)| a.arc_str());
  }
}

fn files_map_mut(root: &mut Edn) -> &mut EdnMapView {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let files = map.0.get_mut(&Edn::tag("files")).expect("snapshot missing :files");
  let Edn::Map(files_map) = files else {
    panic!(":files must be an EDN map");
  };
  files_map
}

/// Override `:init-fn` and `:reload-fn` on the `:default` entry of a snapshot EDN document.
pub fn set_edn_default_entry_fns(root: &mut Edn, init_fn: &str, reload_fn: &str) {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let entries = map.0.get_mut(&Edn::tag("entries")).expect("snapshot missing :entries");
  let Edn::Map(entries_map) = entries else {
    panic!(":entries must be an EDN map");
  };
  let default_entry = entries_map.0.get_mut(&Edn::tag("default")).expect("missing :default entry");
  let Edn::Map(entry_map) = default_entry else {
    panic!(":default entry must be an EDN map");
  };
  entry_map.0.insert(Edn::tag("init-fn"), Edn::Symbol(init_fn.into()));
  entry_map.0.insert(Edn::tag("reload-fn"), Edn::Symbol(reload_fn.into()));
}

/// Set `:target` on the `:default` entry of a snapshot EDN document (e.g. `"native"`).
pub fn set_edn_default_entry_target(root: &mut Edn, target: &str) {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let entries = map.0.get_mut(&Edn::tag("entries")).expect("snapshot missing :entries");
  let Edn::Map(entries_map) = entries else {
    panic!(":entries must be an EDN map");
  };
  let default_entry = entries_map.0.get_mut(&Edn::tag("default")).expect("missing :default entry");
  let Edn::Map(entry_map) = default_entry else {
    panic!(":default entry must be an EDN map");
  };
  entry_map.0.insert(Edn::tag("target"), Edn::tag(target));
}

/// Set `:mode` on the `:default` entry of a snapshot EDN document (e.g. `"js"`).
#[allow(dead_code)]
pub fn set_edn_default_entry_mode(root: &mut Edn, mode: &str) {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let entries = map.0.get_mut(&Edn::tag("entries")).expect("snapshot missing :entries");
  let Edn::Map(entries_map) = entries else {
    panic!(":entries must be an EDN map");
  };
  let default_entry = entries_map.0.get_mut(&Edn::tag("default")).expect("missing :default entry");
  let Edn::Map(entry_map) = default_entry else {
    panic!(":default entry must be an EDN map");
  };
  entry_map.0.insert(Edn::tag("mode"), Edn::tag(mode));
}

/// Set a `:feature-policy` key on the `:default` entry of a snapshot EDN document (e.g. `("dynamic", "allow")`).
pub fn set_edn_default_entry_feature_policy(root: &mut Edn, key: &str, value: &str) {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let entries = map.0.get_mut(&Edn::tag("entries")).expect("snapshot missing :entries");
  let Edn::Map(entries_map) = entries else {
    panic!(":entries must be an EDN map");
  };
  let default_entry = entries_map.0.get_mut(&Edn::tag("default")).expect("missing :default entry");
  let Edn::Map(entry_map) = default_entry else {
    panic!(":default entry must be an EDN map");
  };
  let policy = entry_map
    .0
    .entry(Edn::tag("feature-policy"))
    .or_insert_with(|| Edn::Map(EdnMapView::default()));
  let Edn::Map(policy_map) = policy else {
    panic!(":feature-policy must be an EDN map");
  };
  policy_map.0.insert(Edn::tag(key), Edn::tag(value));
}

/// Check an already-parsed snapshot EDN document in-process using the active entry.
pub fn check_default_edn_doc(root: &Edn) -> CheckOutcome {
  check_edn_doc_with(root, &CheckOptions::new())
}

/// Check an already-parsed snapshot EDN document in-process with custom [`CheckOptions`].
#[allow(dead_code)]
pub fn check_edn_doc_with(root: &Edn, options: &CheckOptions) -> CheckOutcome {
  ensure_platform_apis();
  // Acquire `InProcessSession` before `load_snapshot_data` so schema parsing does not
  // race with another test thread's populated `PROGRAM_CODE_DATA` registry.
  let mut session = calcit::test_support::InProcessSession::new();
  let snapshot = calcit::snapshot::load_snapshot_data(root, "<in-process-test>").expect("snapshot EDN should load");
  session
    .check_snapshot(&snapshot, options)
    .expect("snapshot should check in-process")
}

/// Check an already-parsed snapshot EDN document in-process, merging library namespaces
/// from `lib_docs` while holding [`calcit::test_support::InProcessSession`].
#[allow(dead_code)]
pub fn check_edn_doc_with_libraries(root: &Edn, lib_docs: &[&Edn], options: &CheckOptions) -> CheckOutcome {
  ensure_platform_apis();
  let mut session = calcit::test_support::InProcessSession::new();
  let mut opts = options.clone();
  for lib_doc in lib_docs {
    let lib_snapshot = calcit::snapshot::load_snapshot_data(lib_doc, "<in-process-lib>").expect("library EDN should load");
    for (ns, file) in lib_snapshot.files {
      opts = opts.with_library(ns, file);
    }
  }
  let snapshot = calcit::snapshot::load_snapshot_data(root, "<in-process-test>").expect("snapshot EDN should load");
  session.check_snapshot(&snapshot, &opts).expect("snapshot should check in-process")
}

/// Check an already-parsed snapshot EDN document in-process over all project definitions.
#[allow(dead_code)]
pub fn check_all_defs_edn_doc(root: &Edn) -> CheckOutcome {
  check_edn_doc_with(root, &CheckOptions::new().with_all_defs(true))
}

/// Check and evaluate an already-parsed snapshot EDN document in-process.
#[allow(dead_code)]
pub fn eval_default_edn_doc(root: &Edn, options: &CheckOptions) -> EvalOutcome {
  ensure_platform_apis();
  let mut session = calcit::test_support::InProcessSession::new();
  let snapshot = calcit::snapshot::load_snapshot_data(root, "<in-process-eval>").expect("snapshot EDN should load");
  session
    .eval_snapshot(&snapshot, options)
    .expect("snapshot should evaluate in-process")
}

/// Trace and proof-audit a list of `(ns, def)` targets in a single [`calcit::test_support::InProcessSession`],
/// matching `calcit fix --rule *-proof-v1 --ns <ns> --def <def>` without spawning subprocesses.
#[allow(dead_code)]
pub fn check_proof_targets_edn_doc(root: &Edn, lib_docs: &[&Edn], targets: &[(&str, &str)]) -> Vec<(String, CheckOutcome)> {
  ensure_platform_apis();
  let _session = calcit::test_support::InProcessSession::new();
  let mut snapshot = calcit::snapshot::load_snapshot_data(root, "<in-process-proof>").expect("snapshot EDN should load");
  let project_namespaces: HashSet<String> = snapshot.files.keys().cloned().collect();
  for lib_doc in lib_docs {
    let lib_snapshot = calcit::snapshot::load_snapshot_data(lib_doc, "<in-process-lib>").expect("library EDN should load");
    for (ns, file) in lib_snapshot.files {
      snapshot.files.insert(ns, file);
    }
  }

  calcit::runner::preprocess::set_strict_types(true);
  calcit::runner::preprocess::set_default_proof_audit(true);
  calcit::runner::preprocess::set_project_namespaces(&project_namespaces);
  let _ = calcit::runner::preprocess::take_advisories();

  let program_data = calcit::program::extract_program_data_with_core(&snapshot, true).expect("program data should extract in-process");
  {
    let mut prgm = calcit::program::PROGRAM_CODE_DATA.write().expect("write program code data");
    *prgm = program_data;
  }

  let selected_entry = snapshot.active_entry().expect("active entry");
  let (init_ns_str, _) = calcit::util::string::extract_ns_def(&selected_entry.init_fn).expect("init-fn");
  let (reload_ns_str, _) = calcit::util::string::extract_ns_def(&selected_entry.reload_fn).expect("reload-fn");
  calcit::program::clear_runtime_caches_for_reload(init_ns_str.into(), reload_ns_str.into(), true)
    .expect("runtime caches should reset");

  let builtin_warnings = RefCell::new(calcit::calcit::LocatedWarning::default_list());
  calcit::runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    &builtin_warnings,
    &calcit::call_stack::CallStackList::default(),
  )
  .expect("builtin impls should compile");

  let include_core = project_namespaces.contains(calcit::calcit::CORE_NS);
  let mut results = Vec::with_capacity(targets.len());
  for (ns, def) in targets {
    let _ = calcit::runner::preprocess::take_advisories();
    let warnings = RefCell::new(calcit::calcit::LocatedWarning::default_list());
    let res = calcit::runner::preprocess::with_assertion_proof(|| {
      calcit::runner::preprocess::trace_definition_source_expressions(ns, def, &warnings, &calcit::call_stack::CallStackList::default())
    });
    let (blocking_advisories, advisories) =
      calcit::runner::preprocess::split_blocking_advisories(calcit::runner::preprocess::take_advisories());
    let keep_warning = |w: &calcit::calcit::LocatedWarning| -> bool {
      let loc = w.location();
      if !include_core && loc.ns.as_ref() == calcit::calcit::CORE_NS {
        return false;
      }
      !matches!(
        calcit::program::lookup_def_schema(&loc.ns, &loc.def).as_ref(),
        calcit::CalcitTypeAnnotation::Macro(_)
      )
    };
    let filtered_warnings = warnings.into_inner().into_iter().filter(keep_warning).collect();
    let filtered_blocking = blocking_advisories
      .into_iter()
      .filter(|w| keep_warning(w) && (w.location().ns.as_ref() == *ns && w.location().def.as_ref() == *def))
      .collect();
    let outcome = CheckOutcome {
      warnings: filtered_warnings,
      blocking_advisories: filtered_blocking,
      advisories,
      error: res.err(),
    };
    results.push((format!("{ns}/{def}"), outcome));
  }
  results
}

/// Run the full `calcit wasm --check-only` or `calcit wasi --check-only` pipeline in-process
/// inside [`calcit::test_support::InProcessSession`], returning any preprocessing, validation,
/// Typed Core IR lint/static-core audit, or Perceus WASM emission error text.
#[cfg(feature = "wasm")]
#[allow(dead_code)]
pub fn check_wasm_edn_doc(root: &Edn, is_wasi: bool, boundary: calcit::wasm::WasmBoundary) -> Result<(), String> {
  ensure_platform_apis();
  let mut session = calcit::test_support::InProcessSession::new();
  let snapshot = calcit::snapshot::load_snapshot_data(root, "<in-process-wasm>").expect("snapshot EDN should load");
  let precheck = session
    .check_snapshot(&snapshot, &CheckOptions::new().with_all_defs(true))
    .expect("in-process precheck should run");
  if !precheck.is_ok() {
    return Err(format_check_diagnostics(&precheck));
  }

  let dir = tempfile::tempdir().expect("tempdir for in-process wasm check");
  let snap_path = dir.path().join("calcit.cirru");
  let formatted = cirru_edn::format(root, true).expect("format wasm test snapshot");
  fs::write(&snap_path, formatted).expect("write wasm test snapshot");

  calcit::runner::preprocess::set_strict_types(true);
  calcit::runner::preprocess::set_default_proof_audit(false);
  let target = if is_wasi {
    calcit::wasm::WasmTarget::Wasi
  } else {
    calcit::wasm::WasmTarget::Core
  };
  let opts = calcit::wasm::WasmCliOptions {
    input: snap_path.to_string_lossy().into_owned(),
    emit_path: dir.path().join("out").to_string_lossy().into_owned(),
    output_file: None,
    init_fn: None,
    reload_fn: None,
    entry: None,
    check_only: true,
    boundary,
    world: calcit::wasm::WasiWorld::Command,
    wasi_version: None,
    emit_core: false,
  };
  calcit::wasm::run(&opts, target)
}

/// Remove a definition from `ns` inside a snapshot EDN document if present.
#[allow(dead_code)]
pub fn remove_edn_def(root: &mut Edn, ns: &str, name: &str) {
  let files = files_map_mut(root);
  if let Some(Edn::Struct(file_rec)) = find_key(files, ns)
    && let Some(Edn::Map(defs_map)) = struct_field_mut(file_rec, "defs")
  {
    defs_map.0.remove(&Edn::Symbol(name.into()));
    defs_map.0.remove(&Edn::Str(name.into()));
  }
}

/// Mutate a snapshot EDN file on disk in-process, avoiding a cold `calcit edit` subprocess spawn.
#[allow(dead_code)]
pub fn mutate_snapshot_edn_file(path: &Path, f: impl FnOnce(&mut Edn)) {
  let content = fs::read_to_string(path).unwrap_or_else(|e| panic!("read snapshot {}: {e}", path.display()));
  let mut edn = cirru_edn::parse(&content).unwrap_or_else(|e| panic!("parse snapshot EDN {}: {e}", path.display()));
  f(&mut edn);
  let formatted = cirru_edn::format(&edn, true).unwrap_or_else(|e| panic!("format snapshot EDN {}: {e}", path.display()));
  fs::write(path, formatted).unwrap_or_else(|e| panic!("write snapshot {}: {e}", path.display()));
}

/// Read `(code, schema)` as `Cirru` from `ns/name` inside a snapshot EDN document.
#[allow(dead_code)]
pub fn get_edn_def_entry_cirru(root: &Edn, ns: &str, name: &str) -> (Cirru, Cirru) {
  let Edn::Map(map) = root else {
    panic!("snapshot root must be an EDN map");
  };
  let Edn::Map(files_map) = map.0.get(&Edn::tag("files")).expect("snapshot missing :files") else {
    panic!(":files must be an EDN map");
  };
  let file = files_map
    .0
    .get(&Edn::Symbol(ns.into()))
    .or_else(|| files_map.0.get(&Edn::Str(ns.into())))
    .unwrap_or_else(|| panic!("namespace `{ns}` not found in snapshot"));
  let Edn::Struct(file_rec) = file else {
    panic!("file entry `{ns}` must be an EDN struct");
  };
  let defs = file_rec
    .pairs
    .iter()
    .find(|(k, _)| k.arc_str().as_ref() == "defs")
    .map(|(_, v)| v)
    .expect("file entry missing :defs");
  let Edn::Map(defs_map) = defs else {
    panic!(":defs must be an EDN map");
  };
  let entry = defs_map
    .0
    .get(&Edn::Symbol(name.into()))
    .or_else(|| defs_map.0.get(&Edn::Str(name.into())))
    .unwrap_or_else(|| panic!("definition `{ns}/{name}` not found in snapshot"));
  let Edn::Struct(entry_rec) = entry else {
    panic!("code entry `{ns}/{name}` must be an EDN struct");
  };
  let code = entry_rec
    .pairs
    .iter()
    .find(|(k, _)| k.arc_str().as_ref() == "code")
    .map(|(_, v)| v)
    .expect("code entry missing :code");
  let Edn::Quote(code_cirru) = code else {
    panic!(":code must be a quoted Cirru node");
  };
  let schema = entry_rec
    .pairs
    .iter()
    .find(|(k, _)| k.arc_str().as_ref() == "schema")
    .map(|(_, v)| v)
    .expect("code entry missing :schema");
  let Edn::Quote(schema_cirru) = schema else {
    panic!(":schema must be a quoted Cirru node");
  };
  (code_cirru.clone(), schema_cirru.clone())
}

/// Insert or overwrite a definition in `ns/name` inside a snapshot EDN document from a `Cirru` node.
#[allow(dead_code)]
pub fn set_edn_def_cirru(root: &mut Edn, ns: &str, name: &str, parsed_cirru: Cirru, overwrite: bool) {
  let files = files_map_mut(root);
  let file = find_key(files, ns).unwrap_or_else(|| panic!("namespace `{ns}` not found in snapshot"));
  let Edn::Struct(file_rec) = file else {
    panic!("file entry `{ns}` must be an EDN struct");
  };
  let defs = struct_field_mut(file_rec, "defs").expect("file entry missing :defs");
  let Edn::Map(defs_map) = defs else {
    panic!(":defs must be an EDN map");
  };
  let default_schema = match &parsed_cirru {
    Cirru::List(items) => match items.first() {
      Some(Cirru::Leaf(head)) => match head.as_ref() {
        "defmacro" => {
          let mut macro_sig = vec![Cirru::leaf("Macro")];
          if let Some(Cirru::List(params)) = items.get(2) {
            for p in params {
              if let Cirru::Leaf(s) = p {
                if s.as_ref() == "&" {
                  macro_sig.push(Cirru::leaf("&"));
                } else {
                  macro_sig.push(Cirru::leaf("Syntax"));
                }
              }
            }
          }
          macro_sig.push(Cirru::List(vec![
            Cirru::leaf("->"),
            Cirru::List(vec![Cirru::leaf("Expr"), Cirru::leaf("Dynamic")]),
          ]));
          Edn::Quote(Cirru::List(macro_sig))
        }
        "defstruct" => Edn::Quote(Cirru::leaf("StructDef")),
        "defenum" => Edn::Quote(Cirru::leaf("EnumDef")),
        "defunion" => Edn::Quote(Cirru::leaf("UnionDef")),
        "deftrait" => Edn::Quote(Cirru::leaf("Trait")),
        "defimpl" => Edn::Quote(Cirru::leaf("Impl")),
        "deftype" => Edn::Nil,
        _ => Edn::Quote(Cirru::leaf("Dynamic")),
      },
      _ => Edn::Quote(Cirru::leaf("Dynamic")),
    },
    _ => Edn::Quote(Cirru::leaf("Dynamic")),
  };
  let parsed = Edn::Quote(parsed_cirru);
  if let Some(existing) = find_key(defs_map, name) {
    assert!(overwrite, "definition `{ns}/{name}` already exists (overwrite=false)");
    let Edn::Struct(entry_rec) = existing else {
      panic!("code entry `{ns}/{name}` must be an EDN struct");
    };
    set_struct_field(entry_rec, "code", parsed);
  } else {
    let mut entry = EdnStructView::new("CodeEntry");
    set_struct_field(&mut entry, "doc", Edn::Str("".into()));
    set_struct_field(&mut entry, "code", parsed);
    set_struct_field(&mut entry, "examples", Edn::List(EdnListView(Vec::new())));
    set_struct_field(&mut entry, "schema", default_schema);
    defs_map.0.insert(Edn::Symbol(name.into()), Edn::Struct(entry));
  }
}

/// Insert or overwrite a definition in `ns/name` inside a snapshot EDN document.
#[allow(dead_code)]
pub fn set_edn_def(root: &mut Edn, ns: &str, name: &str, code: &str, overwrite: bool) {
  set_edn_def_cirru(root, ns, name, parse_quoted_cirru(code), overwrite);
}

/// Set the `:schema` of `ns/name` inside a snapshot EDN document from a `Cirru` node.
#[allow(dead_code)]
pub fn set_edn_schema_cirru(root: &mut Edn, ns: &str, name: &str, parsed_schema: Cirru) {
  let files = files_map_mut(root);
  let file = find_key(files, ns).unwrap_or_else(|| panic!("namespace `{ns}` not found in snapshot"));
  let Edn::Struct(file_rec) = file else {
    panic!("file entry `{ns}` must be an EDN struct");
  };
  let defs = struct_field_mut(file_rec, "defs").expect("file entry missing :defs");
  let Edn::Map(defs_map) = defs else {
    panic!(":defs must be an EDN map");
  };
  let existing = find_key(defs_map, name).unwrap_or_else(|| panic!("definition `{ns}/{name}` not found in snapshot"));
  let Edn::Struct(entry_rec) = existing else {
    panic!("code entry `{ns}/{name}` must be an EDN struct");
  };
  set_struct_field(entry_rec, "schema", Edn::Quote(parsed_schema));
}

/// Set the `:schema` of `ns/name` inside a snapshot EDN document.
#[allow(dead_code)]
pub fn set_edn_schema(root: &mut Edn, ns: &str, name: &str, schema_code: &str) {
  set_edn_schema_cirru(root, ns, name, parse_quoted_cirru(schema_code));
}

/// Add a new empty namespace `ns` to a snapshot EDN document.
#[allow(dead_code)]
pub fn add_edn_ns(root: &mut Edn, ns: &str) {
  let files = files_map_mut(root);
  assert!(find_key(files, ns).is_none(), "namespace `{ns}` already exists");
  let mut ns_rec = EdnStructView::new("NsEntry");
  set_struct_field(&mut ns_rec, "doc", Edn::Str("".into()));
  set_struct_field(
    &mut ns_rec,
    "code",
    Edn::Quote(Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf(ns)])),
  );
  let mut file_rec = EdnStructView::new("FileEntry");
  set_struct_field(&mut file_rec, "ns", Edn::Struct(ns_rec));
  set_struct_field(&mut file_rec, "defs", Edn::Map(EdnMapView::default()));
  files.0.insert(Edn::Symbol(ns.into()), Edn::Struct(file_rec));
}

/// Append a `:require` import rule to `ns` inside a snapshot EDN document.
#[allow(dead_code)]
pub fn add_edn_import(root: &mut Edn, ns: &str, rule_code: &str) {
  let files = files_map_mut(root);
  let file = find_key(files, ns).unwrap_or_else(|| panic!("namespace `{ns}` not found in snapshot"));
  let Edn::Struct(file_rec) = file else {
    panic!("file entry `{ns}` must be an EDN struct");
  };
  let ns_entry = struct_field_mut(file_rec, "ns").expect("file entry missing :ns");
  let Edn::Struct(ns_rec) = ns_entry else {
    panic!(":ns must be an EDN struct");
  };
  let ns_code = struct_field_mut(ns_rec, "code").expect(":ns missing :code");
  let Edn::Quote(Cirru::List(ns_items)) = ns_code else {
    panic!(":ns :code must be a quoted Cirru list");
  };
  let rule = parse_quoted_cirru(rule_code);
  if let Some(Cirru::List(req_items)) = ns_items
    .iter_mut()
    .find(|item| matches!(item, Cirru::List(xs) if matches!(xs.first(), Some(Cirru::Leaf(k)) if k.as_ref() == ":require")))
  {
    req_items.push(rule);
  } else {
    ns_items.push(Cirru::List(vec![Cirru::leaf(":require"), rule]));
  }
}
