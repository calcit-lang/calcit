use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::cli_args::VerifyCommand;
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::snapshot::{self, VerificationCheckKind, VerificationFailurePolicy};
use calcit_core::{ProgramEntries, program, runner, util};
use md5::{Digest, Md5};
use serde::Serialize;

use crate::cli_handlers::{StructuredOutputFormat, format_json_value_as_edn};
use crate::{apply_strict_feature_policy_defaults, attach_missing_core_namespaces};

const VERIFY_OUTPUT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize)]
struct VerifyDiagnostic {
  code: String,
  phase: String,
  severity: String,
  message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
struct VerifyCheckResult {
  check: String,
  entry: String,
  target: String,
  revision: String,
  status: String,
  diagnostics: Vec<VerifyDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
struct PreflightSnapshot {
  path: String,
  format: &'static str,
  revision: String,
  active_entries: Vec<String>,
  targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct PreflightToolEvidence {
  tool: String,
  declared: Option<String>,
  observed: Option<String>,
  sources: Vec<String>,
  status: String,
  next: String,
}

#[derive(Debug, Clone, Serialize)]
struct PreflightExternalGate {
  name: String,
  status: &'static str,
  executed: bool,
  next: &'static str,
}

#[derive(Debug)]
struct ProcsEvidence {
  declared: String,
  installed: Option<String>,
  locked: Option<String>,
  sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PreflightReport {
  status: String,
  snapshot: PreflightSnapshot,
  tools: Vec<PreflightToolEvidence>,
  external_gates: Vec<PreflightExternalGate>,
  diagnostics: Vec<VerifyDiagnostic>,
}

impl PreflightReport {
  pub(crate) fn summary(&self) -> serde_json::Value {
    serde_json::json!({ "status": self.status, "diagnostics": self.diagnostics })
  }

  pub(crate) fn is_failed(&self) -> bool {
    self.status == "failed"
  }
}

#[derive(Debug, Clone)]
struct EntryInference {
  warnings: Vec<LocatedWarning>,
  error: Option<VerifyDiagnostic>,
}

fn content_revision(content: &str) -> String {
  let mut hasher = Md5::new();
  hasher.update(content.as_bytes());
  format!("md5:{}", hex::encode(hasher.finalize()))
}

fn parse_version_text(output: &str) -> Option<semver::Version> {
  output
    .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+')))
    .filter(|part| !part.is_empty())
    .map(|part| part.strip_prefix('v').unwrap_or(part))
    .find_map(|part| semver::Version::parse(part).ok())
}

fn observe_tool_version(tool: &str) -> Result<String, String> {
  let executable = if tool == "rustc" { "rustc" } else { tool };
  let output = Command::new(executable)
    .arg("--version")
    .output()
    .map_err(|error| format!("failed to execute `{executable} --version`: {error}"))?;
  if !output.status.success() {
    return Err(format!(
      "`{executable} --version` exited with status {}: {}",
      output.status,
      String::from_utf8_lossy(&output.stderr).trim()
    ));
  }
  let stdout = String::from_utf8_lossy(&output.stdout);
  parse_version_text(&stdout).map(|version| version.to_string()).ok_or_else(|| {
    format!(
      "could not parse a semantic version from `{executable} --version`: {}",
      stdout.trim()
    )
  })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CalcitVersionConstraint {
  Exact(semver::Version),
  Req(semver::VersionReq),
}

impl CalcitVersionConstraint {
  pub(crate) fn parse(declared: &str) -> Result<Self, semver::Error> {
    if let Ok(exact) = semver::Version::parse(declared) {
      Ok(Self::Exact(exact))
    } else {
      semver::VersionReq::parse(declared).map(Self::Req)
    }
  }

  pub(crate) fn matches(&self, current: &semver::Version) -> bool {
    match self {
      Self::Exact(expected) => expected == current,
      Self::Req(req) => req.matches(current),
    }
  }
}

fn read_declared_calcit_version(base_dir: &Path) -> Result<Option<(String, CalcitVersionConstraint, String)>, String> {
  let path = base_dir.join("deps.cirru");
  if !path.is_file() {
    return Ok(None);
  }
  let content = fs::read_to_string(&path).map_err(|error| format!("Failed to read '{}': {error}", path.display()))?;
  let data = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse '{}': {error}", path.display()))?;
  let deps = data
    .view_map()
    .map_err(|error| format!("Invalid dependency manifest '{}': {error}", path.display()))?;
  let value = deps.get_or_nil("calcit-version");
  if matches!(value, cirru_edn::Edn::Nil) {
    return Ok(None);
  }
  let declared = match value {
    cirru_edn::Edn::Str(value) | cirru_edn::Edn::Symbol(value) => value.to_string(),
    _ => {
      return Err(format!(
        "Invalid :calcit-version in '{}': expected a string, got {value}",
        path.display()
      ));
    }
  };
  let constraint = CalcitVersionConstraint::parse(&declared)
    .map_err(|error| format!("Invalid :calcit-version '{declared}' in '{}': {error}", path.display()))?;
  Ok(Some((declared, constraint, path.display().to_string())))
}

fn is_procs_specifier(raw: &str) -> bool {
  let trimmed = raw.strip_prefix('|').or_else(|| raw.strip_prefix('\'')).unwrap_or(raw);
  trimmed == "@calcit/procs" || trimmed.starts_with("@calcit/procs/")
}

fn ns_code_imports_procs(ns_code: &cirru_parser::Cirru) -> bool {
  let cirru_parser::Cirru::List(xs) = ns_code else {
    return false;
  };
  let [head, _, cirru_parser::Cirru::List(require_nodes)] = xs.as_slice() else {
    return false;
  };
  if !head.eq_leaf("ns") || require_nodes.first().is_none_or(|n| !n.eq_leaf(":require")) {
    return false;
  }
  for rule_node in &require_nodes[1..] {
    if let Ok(pairs) = program::extract_import_rule(rule_node) {
      for (_, rule) in pairs {
        let target_ns = match rule.as_ref() {
          program::ImportRule::NsAs(ns) | program::ImportRule::NsReferDef(ns, _) | program::ImportRule::NsDefault(ns) => ns.as_ref(),
        };
        if is_procs_specifier(target_ns) {
          return true;
        }
      }
    } else if let cirru_parser::Cirru::List(items) = rule_node {
      let head_leaf = match items.as_slice() {
        [first, sec, ..] if first.eq_leaf("[]") => Some(sec),
        [first, ..] => Some(first),
        [] => None,
      };
      if let Some(cirru_parser::Cirru::Leaf(spec)) = head_leaf
        && is_procs_specifier(spec)
      {
        return true;
      }
    }
  }
  false
}

fn ffi_metadata_imports_procs(ffi: &cirru_edn::Edn) -> bool {
  if let Ok(Some(js_impl)) = calcit_core::js_ffi_source::parse_js_source(ffi) {
    return js_impl.modules.iter().any(|(_, spec)| is_procs_specifier(spec));
  }
  let Some(js) = snapshot::ffi_metadata_value(ffi, "js") else {
    return false;
  };
  let Some(modules) = snapshot::ffi_metadata_value(js, "modules") else {
    return false;
  };
  match modules {
    cirru_edn::Edn::Map(entries) => entries.0.values().any(|v| match v {
      cirru_edn::Edn::Str(s) | cirru_edn::Edn::Symbol(s) => is_procs_specifier(s),
      _ => false,
    }),
    cirru_edn::Edn::Struct(rec) => rec.pairs.iter().any(|(_, v)| match v {
      cirru_edn::Edn::Str(s) | cirru_edn::Edn::Symbol(s) => is_procs_specifier(s),
      _ => false,
    }),
    _ => false,
  }
}

fn js_source_imports_procs(src: &str) -> bool {
  #[derive(Clone, Copy, PartialEq, Eq)]
  enum SpecState {
    Idle,
    SawImportOrFrom,
    SawRequireIdent,
    ExpectCallArg,
  }

  let bytes = src.as_bytes();
  let mut i = 0;
  let mut state = SpecState::Idle;
  while i < bytes.len() {
    let b = bytes[i];
    if b.is_ascii_whitespace() {
      i += 1;
      continue;
    }
    if b == b'/' && i + 1 < bytes.len() {
      if bytes[i + 1] == b'/' {
        i += 2;
        while i < bytes.len() && bytes[i] != b'\n' {
          i += 1;
        }
        continue;
      }
      if bytes[i + 1] == b'*' {
        i += 2;
        while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
          i += 1;
        }
        i = (i + 2).min(bytes.len());
        continue;
      }
    }
    if b == b'"' || b == b'\'' || b == b'`' {
      let quote = b;
      let start = i + 1;
      i += 1;
      let mut has_interp = false;
      while i < bytes.len() {
        if bytes[i] == b'\\' {
          i = (i + 2).min(bytes.len());
          continue;
        }
        if quote == b'`' && bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
          has_interp = true;
        }
        if bytes[i] == quote {
          break;
        }
        i += 1;
      }
      let spec = &src[start..i.min(bytes.len())];
      if i < bytes.len() {
        i += 1;
      }
      if !has_interp
        && matches!(state, SpecState::SawImportOrFrom | SpecState::ExpectCallArg)
        && (spec == "@calcit/procs" || spec.starts_with("@calcit/procs/"))
      {
        return true;
      }
      state = SpecState::Idle;
      continue;
    }
    if b == b'(' {
      state = match state {
        SpecState::SawImportOrFrom | SpecState::SawRequireIdent => SpecState::ExpectCallArg,
        _ => SpecState::Idle,
      };
      i += 1;
      continue;
    }
    if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
      let prev_dot = i > 0 && bytes[i - 1] == b'.';
      let start = i;
      i += 1;
      while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
        i += 1;
      }
      let ident = &src[start..i];
      state = if prev_dot {
        SpecState::Idle
      } else {
        match ident {
          "from" | "import" => SpecState::SawImportOrFrom,
          "require" => SpecState::SawRequireIdent,
          _ => SpecState::Idle,
        }
      };
      continue;
    }
    state = SpecState::Idle;
    i += 1;
  }
  false
}

fn workspace_host_js_imports_procs(dir: &Path) -> bool {
  const MAX_HOST_JS_BYTES: u64 = 4 * 1024 * 1024;
  let Ok(entries) = fs::read_dir(dir) else {
    return false;
  };
  for entry in entries.flatten() {
    let Ok(ft) = entry.file_type() else {
      continue;
    };
    let path = entry.path();
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
      continue;
    };
    if ft.is_dir() {
      if name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "build" | "js-out" | "coverage") {
        continue;
      }
      if workspace_host_js_imports_procs(&path) {
        return true;
      }
    } else if ft.is_file() {
      let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        continue;
      };
      if !matches!(ext, "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" | "jsx" | "tsx") {
        continue;
      }
      if entry.metadata().is_ok_and(|m| m.len() <= MAX_HOST_JS_BYTES)
        && let Ok(src) = fs::read_to_string(&path)
        && !src.starts_with("// namespace: ")
        && js_source_imports_procs(&src)
      {
        return true;
      }
    }
  }
  false
}

fn snapshot_requires_calcit_procs(snapshot: &snapshot::Snapshot, base_dir: &Path, active_entries: &[String]) -> bool {
  if snapshot
    .verification
    .external_gates
    .iter()
    .any(|gate| gate.contains("@calcit/procs") || gate == "procs-sync")
  {
    return true;
  }
  let files_mention_procs = |snap: &snapshot::Snapshot| -> bool {
    snap.files.values().any(|file| {
      ns_code_imports_procs(&file.ns.code)
        || file
          .defs
          .values()
          .any(|def| def.ffi.as_ref().is_some_and(ffi_metadata_imports_procs))
    })
  };
  if files_mention_procs(snapshot) {
    return true;
  }
  let module_folder = calcit_core::project_module_folder(base_dir);
  let mut checked_modules = HashSet::new();
  for entry_name in active_entries {
    if let Some(entry) = snapshot.entries.get(entry_name)
      && let Ok(module_paths) = calcit_core::resolve_effective_module_paths(&entry.modules, base_dir, &module_folder, false)
    {
      for module_path in module_paths {
        if checked_modules.insert(module_path.clone())
          && let Ok(loaded) = calcit_core::load_module(&module_path, base_dir, &module_folder)
          && files_mention_procs(&loaded)
        {
          return true;
        }
      }
    }
  }
  workspace_host_js_imports_procs(base_dir)
}

fn package_requirement(value: &serde_json::Value) -> Option<String> {
  ["dependencies", "devDependencies"]
    .iter()
    .find_map(|group| value.get(group)?.get("@calcit/procs")?.as_str().map(ToOwned::to_owned))
}

fn read_procs_evidence(base_dir: &Path) -> Result<Option<ProcsEvidence>, String> {
  let package_path = base_dir.join("package.json");
  if !package_path.is_file() {
    return Ok(None);
  }
  let content = fs::read_to_string(&package_path).map_err(|error| format!("Failed to read '{}': {error}", package_path.display()))?;
  let package: serde_json::Value =
    serde_json::from_str(&content).map_err(|error| format!("Failed to parse '{}': {error}", package_path.display()))?;
  let Some(mut declared) = package_requirement(&package) else {
    return Ok(None);
  };
  if declared == "workspace:."
    && let Some(version) = package.get("version").and_then(serde_json::Value::as_str)
  {
    version.clone_into(&mut declared);
  }
  let mut sources = vec![package_path.display().to_string()];
  let installed_path = base_dir.join("node_modules/@calcit/procs/package.json");
  let installed = if installed_path.is_file() {
    let content =
      fs::read_to_string(&installed_path).map_err(|error| format!("Failed to read '{}': {error}", installed_path.display()))?;
    let value: serde_json::Value =
      serde_json::from_str(&content).map_err(|error| format!("Failed to parse '{}': {error}", installed_path.display()))?;
    sources.push(installed_path.display().to_string());
    value.get("version").and_then(serde_json::Value::as_str).map(ToOwned::to_owned)
  } else {
    None
  };
  let lock_path = base_dir.join("yarn.lock");
  let locked = if lock_path.is_file() {
    let content = fs::read_to_string(&lock_path).map_err(|error| format!("Failed to read '{}': {error}", lock_path.display()))?;
    let mut in_procs = false;
    let mut found = None;
    for line in content.lines() {
      if !line.starts_with(' ') {
        in_procs = line.contains("@calcit/procs@");
      } else if in_procs && (line.trim_start().starts_with("version:") || line.trim_start().starts_with("resolution:")) {
        found = parse_version_text(line).map(|version| version.to_string());
        if found.is_some() {
          break;
        }
      }
    }
    sources.push(lock_path.display().to_string());
    found
  } else {
    None
  };
  Ok(Some(ProcsEvidence {
    declared,
    installed,
    locked,
    sources,
  }))
}

fn preflight_diagnostic(code: &str, message: String, detail: serde_json::Value) -> VerifyDiagnostic {
  VerifyDiagnostic {
    code: code.to_owned(),
    phase: "preflight".to_owned(),
    severity: "error".to_owned(),
    message,
    detail: Some(detail),
  }
}

pub(crate) fn collect_preflight(
  snapshot: &snapshot::Snapshot,
  snapshot_file: &str,
  revision: &str,
  active_entries: &[String],
) -> Result<PreflightReport, String> {
  let input_path = PathBuf::from(snapshot_file);
  let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
  let mut diagnostics = Vec::new();
  let mut tools = Vec::new();

  let declared_calcit = read_declared_calcit_version(base_dir)?;
  let current_calcit = env!("CARGO_PKG_VERSION").to_owned();
  let current_version = semver::Version::parse(&current_calcit).expect("crate version should be semantic");
  let calcit_matches = declared_calcit
    .as_ref()
    .is_none_or(|(_, constraint, _)| constraint.matches(&current_version));
  if !calcit_matches {
    let (declared, _, source) = declared_calcit.as_ref().expect("mismatched declaration should exist");
    diagnostics.push(preflight_diagnostic(
      "E_PREFLIGHT_MISMATCH",
      format!("Declared Calcit {declared} does not match the running Calcit {current_calcit}."),
      serde_json::json!({ "tool": "calcit", "declared": declared, "observed": current_calcit, "source": source }),
    ));
  }
  tools.push(PreflightToolEvidence {
    tool: "calcit".to_owned(),
    declared: declared_calcit.as_ref().map(|(version, _, _)| version.clone()),
    observed: Some(current_calcit.clone()),
    sources: declared_calcit.iter().map(|(_, _, path)| path.clone()).collect(),
    status: if declared_calcit.is_none() {
      "observed"
    } else if calcit_matches {
      "matched"
    } else {
      "mismatch"
    }
    .to_owned(),
    next: if calcit_matches {
      "No action required.".to_owned()
    } else {
      "Use the declared Calcit version or explicitly upgrade deps.cirru first.".to_owned()
    },
  });

  let procs_required = snapshot_requires_calcit_procs(snapshot, base_dir, active_entries);
  match read_procs_evidence(base_dir)? {
    Some(ProcsEvidence {
      declared,
      installed,
      locked,
      sources,
    }) => {
      let exact_declared = semver::Version::parse(declared.strip_prefix("npm:").unwrap_or(&declared)).ok();
      let installed_version = installed.as_deref().and_then(|value| semver::Version::parse(value).ok());
      let locked_version = locked.as_deref().and_then(|value| semver::Version::parse(value).ok());
      let calcit_version = semver::Version::parse(&current_calcit).expect("crate version should be semantic");
      let matched = exact_declared.as_ref() == Some(&calcit_version)
        && installed_version.as_ref().is_none_or(|version| version == &calcit_version)
        && locked_version.as_ref().is_none_or(|version| version == &calcit_version);
      if !matched && procs_required {
        diagnostics.push(preflight_diagnostic(
          "E_PREFLIGHT_MISMATCH",
          format!("@calcit/procs must resolve exactly to the running Calcit version {current_calcit}."),
          serde_json::json!({
            "tool": "@calcit/procs",
            "declared": declared,
            "installed": installed,
            "locked": locked,
            "calcit": current_calcit
          }),
        ));
      }
      tools.push(PreflightToolEvidence {
        tool: "@calcit/procs".to_owned(),
        declared: Some(declared),
        observed: installed.or(locked),
        sources,
        status: if matched {
          "matched"
        } else if procs_required {
          "mismatch"
        } else {
          "unused"
        }
        .to_owned(),
        next: if matched {
          "No action required.".to_owned()
        } else if procs_required {
          format!("Pin @calcit/procs to {current_calcit}, refresh the lockfile, and install dependencies.")
        } else {
          format!(
            "Typed Core JS emits a self-contained $runtime.mjs without @calcit/procs; remove the unused @calcit/procs dependency from package.json, or pin it to {current_calcit} if kept for `caps verify --toolchain`."
          )
        },
      });
    }
    None if procs_required && base_dir.join("package.json").is_file() => {
      let pkg_source = base_dir.join("package.json").display().to_string();
      diagnostics.push(preflight_diagnostic(
        "E_PREFLIGHT_MISMATCH",
        format!("Snapshot imports @calcit/procs, which must be pinned to {current_calcit} in package.json."),
        serde_json::json!({
          "tool": "@calcit/procs",
          "declared": serde_json::Value::Null,
          "installed": serde_json::Value::Null,
          "locked": serde_json::Value::Null,
          "calcit": current_calcit
        }),
      ));
      tools.push(PreflightToolEvidence {
        tool: "@calcit/procs".to_owned(),
        declared: None,
        observed: None,
        sources: vec![pkg_source],
        status: "mismatch".to_owned(),
        next: format!(
          "Add @calcit/procs pinned to {current_calcit} in package.json, or migrate to Typed Core JS without @calcit/procs."
        ),
      });
    }
    None => {}
  }

  let declared_hosts = snapshot
    .verification
    .host_requirements
    .iter()
    .map(|(tool, requirement)| (tool.clone(), requirement.clone()))
    .collect::<BTreeMap<_, _>>();
  for (tool, requirement) in declared_hosts {
    let observed = observe_tool_version(&tool).ok();
    let matched = observed.as_deref().is_some_and(|version| {
      let req = semver::VersionReq::parse(&requirement).expect("host requirements are validated while loading");
      semver::Version::parse(version).is_ok_and(|parsed| req.matches(&parsed))
    });
    if !matched {
      diagnostics.push(preflight_diagnostic(
        "E_PREFLIGHT_MISMATCH",
        format!(
          "Declared {tool} requirement {requirement} is not satisfied by {}.",
          observed.as_deref().unwrap_or("the current PATH")
        ),
        serde_json::json!({ "tool": tool, "declared": requirement, "observed": observed }),
      ));
    }
    tools.push(PreflightToolEvidence {
      tool: tool.clone(),
      declared: Some(requirement.clone()),
      observed,
      sources: vec![format!("verification.host-requirements.{tool}")],
      status: if matched { "matched" } else { "mismatch" }.to_owned(),
      next: if matched {
        "No action required.".to_owned()
      } else {
        format!("Install a {tool} version satisfying {requirement} before running external gates.")
      },
    });
  }
  tools.sort_by(|left, right| left.tool.cmp(&right.tool));

  let targets = active_entries
    .iter()
    .filter_map(|name| snapshot.entries.get(name).map(|entry| format!("{name}:{}", target_label(entry))))
    .collect::<Vec<_>>();
  let external_gates = snapshot
    .verification
    .external_gates
    .iter()
    .map(|name| PreflightExternalGate {
      name: name.clone(),
      status: "caller-required",
      executed: false,
      next: "Run this gate in the project CI or invoking workflow; Calcit does not execute it.",
    })
    .collect();

  Ok(PreflightReport {
    status: if diagnostics.is_empty() { "passed" } else { "failed" }.to_owned(),
    snapshot: PreflightSnapshot {
      path: snapshot_file.to_owned(),
      format: "cirru-edn",
      revision: revision.to_owned(),
      active_entries: active_entries.to_vec(),
      targets,
    },
    tools,
    external_gates,
    diagnostics,
  })
}

fn target_label(entry: &snapshot::SnapshotEntry) -> String {
  entry
    .target
    .map(|target| target.as_str().to_owned())
    .unwrap_or_else(|| entry.mode.as_str().to_owned())
}

fn program_entries(snapshot: &snapshot::Snapshot) -> Result<ProgramEntries, String> {
  let entry = snapshot.active_entry()?;
  let (init_ns, init_def) = util::string::extract_ns_def(&entry.init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(&entry.reload_fn)?;
  Ok(ProgramEntries {
    init_fn: Arc::from(entry.init_fn.as_str()),
    reload_fn: Arc::from(entry.reload_fn.as_str()),
    init_ns: Arc::from(init_ns),
    init_def: Arc::from(init_def),
    reload_ns: Arc::from(reload_ns),
    reload_def: Arc::from(reload_def),
  })
}

fn prepare_entry_snapshot(
  base_snapshot: &snapshot::Snapshot,
  entry_name: &str,
  base_dir: &Path,
  module_folder: &Path,
  module_cache: &mut HashMap<String, snapshot::Snapshot>,
  core_snapshot: &snapshot::Snapshot,
) -> Result<snapshot::Snapshot, String> {
  let mut selected = base_snapshot.clone();
  selected.select_entry(Some(entry_name))?;
  let module_paths = calcit_core::resolve_effective_module_paths(&selected.active_entry()?.modules, base_dir, module_folder, false)?;
  for module_path in module_paths {
    if !module_cache.contains_key(&module_path) {
      let loaded = calcit_core::load_module(&module_path, base_dir, module_folder)?;
      module_cache.insert(module_path.clone(), loaded);
    }
    calcit_core::merge_project_module_files(
      &mut selected,
      module_cache.get(&module_path).expect("module inserted in cache"),
      &module_path,
    )?;
  }
  apply_strict_feature_policy_defaults(&mut selected)?;
  attach_missing_core_namespaces(&mut selected, core_snapshot.clone());
  Ok(selected)
}

fn infer_entry(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>, base_dir: &Path) -> EntryInference {
  let result = (|| {
    let entries = program_entries(snapshot)?;
    program::clear_runtime_caches_for_reload(entries.init_ns.clone(), entries.reload_ns.clone(), true)?;
    runner::preprocess::set_project_namespaces(project_namespaces);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().map_err(|_| "open program data".to_owned())?;
      *data = program::extract_program_data(snapshot)?;
    }
    let cache_dir = calcit_core::disk_cache::cache_directory_for_base(base_dir);
    calcit_core::disk_cache::configure_preprocess_cache_for_snapshot(snapshot, project_namespaces, Some(cache_dir));
    let _disk_cache_flusher = calcit_core::disk_cache::DiskPreprocessCacheFlusher::new();
    let builtin_warnings = RefCell::new(Vec::new());
    runner::preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &builtin_warnings,
      &CallStackList::default(),
    )?;
    let warnings = RefCell::new(Vec::new());
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, &warnings, &CallStackList::default())?;
    runner::preprocess::ensure_ns_def_compiled(&entries.reload_ns, &entries.reload_def, &warnings, &CallStackList::default())?;
    Ok::<Vec<LocatedWarning>, calcit_core::calcit::CalcitErr>(warnings.into_inner())
  })();

  match result {
    Ok(warnings) => EntryInference { warnings, error: None },
    Err(error) => EntryInference {
      warnings: (*error.warnings).clone(),
      error: Some(VerifyDiagnostic {
        code: error.code.unwrap_or_else(|| "E_PREPROCESS".to_owned()),
        phase: "preprocess".to_owned(),
        severity: "error".to_owned(),
        message: error.msg,
        detail: error
          .location
          .map(|location| serde_json::json!({ "location": location.to_string() })),
      }),
    },
  }
}

fn warning_diagnostics(warnings: &[LocatedWarning]) -> Vec<VerifyDiagnostic> {
  warnings
    .iter()
    .map(|warning| {
      // Collected `E_` (or uncoded `[Error]`) diagnostics block the check, so report them as errors.
      let is_error = warning
        .code()
        .map_or_else(|| warning.message().starts_with("[Error]"), |code| code.starts_with("E_"));
      let fallback_code = if is_error { "E_PREPROCESS" } else { "W_PREPROCESS" };
      VerifyDiagnostic {
        code: warning.code().unwrap_or(fallback_code).to_owned(),
        phase: "preprocess".to_owned(),
        severity: if is_error { "error" } else { "warning" }.to_owned(),
        message: warning.message().to_owned(),
        detail: Some(warning.as_json()),
      }
    })
    .collect()
}

fn evaluate_check(
  check: VerificationCheckKind,
  entry_name: &str,
  target: &str,
  revision: &str,
  inference: &EntryInference,
) -> VerifyCheckResult {
  let mut diagnostics = Vec::new();
  match check {
    VerificationCheckKind::Strict => {
      if let Some(error) = &inference.error {
        diagnostics.push(error.clone());
      }
      diagnostics.extend(warning_diagnostics(&inference.warnings));
    }
  }
  VerifyCheckResult {
    check: check.as_str().to_owned(),
    entry: entry_name.to_owned(),
    target: target.to_owned(),
    revision: revision.to_owned(),
    status: if diagnostics.is_empty() { "passed" } else { "failed" }.to_owned(),
    diagnostics,
  }
}

fn output_value(
  profile: &str,
  revision: Option<&str>,
  policy: Option<VerificationFailurePolicy>,
  results: &[VerifyCheckResult],
  preflight: Option<&PreflightReport>,
  error: Option<&str>,
) -> serde_json::Value {
  let passed =
    error.is_none() && results.iter().all(|result| result.status == "passed") && preflight.is_none_or(|report| !report.is_failed());
  let diagnostics = error
    .map(|message| {
      vec![serde_json::json!({
        "code": "E_CONFIG_INVALID",
        "phase": "configuration",
        "severity": "error",
        "message": message,
      })]
    })
    .unwrap_or_default();
  serde_json::json!({
    "schema_version": VERIFY_OUTPUT_SCHEMA_VERSION,
    "command": "analyze.verify",
    "revision": revision,
    "data": {
      "profile": profile,
      "on_failure": policy.map(VerificationFailurePolicy::as_str),
      "status": if passed { "passed" } else { "failed" },
      "preflight": preflight,
      "checks": results,
    },
    "diagnostics": diagnostics,
  })
}

fn print_structured(
  format: StructuredOutputFormat,
  profile: &str,
  revision: Option<&str>,
  policy: Option<VerificationFailurePolicy>,
  results: &[VerifyCheckResult],
  preflight: Option<&PreflightReport>,
  error: Option<&str>,
) -> Result<(), String> {
  let value = output_value(profile, revision, policy, results, preflight, error);
  match format {
    StructuredOutputFormat::Edn => println!("{}", format_json_value_as_edn(&value)?),
    StructuredOutputFormat::Json => println!("{value}"),
    StructuredOutputFormat::Human => unreachable!("human verification output is rendered separately"),
  }
  Ok(())
}

fn print_human(
  profile: &str,
  revision: &str,
  policy: VerificationFailurePolicy,
  results: &[VerifyCheckResult],
  preflight: &PreflightReport,
) {
  println!("# Verification `{profile}`\n");
  println!("- revision: `{revision}`");
  println!("- on failure: `{}`", policy.as_str());
  println!(
    "- status: **{}**",
    if results.iter().all(|result| result.status == "passed") && !preflight.is_failed() {
      "PASS"
    } else {
      "FAIL"
    }
  );
  println!("\n## Preflight\n");
  println!("- status: **{}**", preflight.status.to_uppercase());
  for tool in &preflight.tools {
    println!(
      "- `{}`: {} (declared: `{}`, observed: `{}`)",
      tool.tool,
      tool.status,
      tool.declared.as_deref().unwrap_or("not declared"),
      tool.observed.as_deref().unwrap_or("not found")
    );
  }
  for gate in &preflight.external_gates {
    println!("- external gate `{}`: caller must run it", gate.name);
  }
  for result in results {
    println!("\n## `{}` · `{}`\n", result.entry, result.check);
    println!("- target: `{}`", result.target);
    println!("- status: **{}**", result.status.to_uppercase());
    for diagnostic in &result.diagnostics {
      println!("- `{}`: {}", diagnostic.code, diagnostic.message);
    }
  }
}

fn run_inner(options: &VerifyCommand, output_format: StructuredOutputFormat, snapshot_file: &str) -> Result<(), String> {
  let input_path = PathBuf::from(snapshot_file);
  calcit_core::validate_snapshot_path(&input_path)?;
  let mut content =
    fs::read_to_string(&input_path).map_err(|error| format!("Failed to read Snapshot '{}': {error}", input_path.display()))?;
  util::string::strip_shebang(&mut content);
  let revision = content_revision(&content);
  let data = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse Snapshot '{}': {error}", input_path.display()))?;
  let base_snapshot = snapshot::load_snapshot_data(&data, snapshot_file)?;
  let profile = base_snapshot.verification.profiles.get(&options.profile).cloned().ok_or_else(|| {
    let mut available = base_snapshot.verification.profiles.keys().cloned().collect::<Vec<_>>();
    available.sort();
    format!(
      "Unknown verification profile `{}`. Available profiles: {}",
      options.profile,
      if available.is_empty() {
        "<none>".to_owned()
      } else {
        available.join(", ")
      }
    )
  })?;
  let preflight = collect_preflight(&base_snapshot, snapshot_file, &revision, &profile.entries)?;

  let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let core_snapshot = calcit_core::core_snapshot()?;
  let project_namespaces = base_snapshot.files.keys().cloned().collect::<HashSet<_>>();
  let mut module_cache = HashMap::new();
  let mut results = Vec::new();
  let mut stopped = false;

  for entry_name in &profile.entries {
    let selected = prepare_entry_snapshot(
      &base_snapshot,
      entry_name,
      base_dir,
      &module_folder,
      &mut module_cache,
      core_snapshot,
    )?;
    let entry = selected.active_entry()?;
    let target = target_label(entry);
    let inference = infer_entry(&selected, &project_namespaces, base_dir);
    for check in &profile.checks {
      let result = evaluate_check(*check, entry_name, &target, &revision, &inference);
      let failed = result.status == "failed";
      results.push(result);
      if failed && profile.on_failure == VerificationFailurePolicy::Stop {
        stopped = true;
        break;
      }
    }
    if stopped {
      break;
    }
  }

  match output_format {
    StructuredOutputFormat::Human => print_human(&options.profile, &revision, profile.on_failure, &results, &preflight),
    StructuredOutputFormat::Edn | StructuredOutputFormat::Json => print_structured(
      output_format,
      &options.profile,
      Some(&revision),
      Some(profile.on_failure),
      &results,
      Some(&preflight),
      None,
    )?,
  }
  if results.iter().all(|result| result.status == "passed") && !preflight.is_failed() {
    Ok(())
  } else {
    Err(format!("Verification profile `{}` failed", options.profile))
  }
}

pub fn run(options: &VerifyCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&options.format, "verify")?;
  let _output_guard = crate::ProgramOutputGuard::new(output_format != StructuredOutputFormat::Human, false);
  match run_inner(options, output_format, snapshot_file) {
    Ok(()) => Ok(()),
    Err(message) => {
      if matches!(output_format, StructuredOutputFormat::Edn | StructuredOutputFormat::Json)
        && !message.starts_with("Verification profile `")
      {
        let revision = fs::read_to_string(snapshot_file).ok().map(|content| content_revision(&content));
        print_structured(
          output_format,
          &options.profile,
          revision.as_deref(),
          None,
          &[],
          None,
          Some(&message),
        )?;
      }
      Err(message)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::tempdir;

  #[test]
  fn calcit_version_constraint_preserves_exact_bare_version_and_supports_semver_reqs() {
    let v0790 = semver::Version::parse("0.79.0").unwrap();
    let v0791 = semver::Version::parse("0.79.1").unwrap();
    let v0800 = semver::Version::parse("0.80.0").unwrap();
    let v0789 = semver::Version::parse("0.78.9").unwrap();

    // Bare version string preserves exact-match semantics (does not widen to caret).
    let exact = CalcitVersionConstraint::parse("0.79.0").unwrap();
    assert!(exact.matches(&v0790));
    assert!(!exact.matches(&v0791));
    assert!(!exact.matches(&v0800));

    // SemVer comparator ranges work via semver::VersionReq.
    let gte = CalcitVersionConstraint::parse(">=0.79.0").unwrap();
    assert!(gte.matches(&v0790));
    assert!(gte.matches(&v0791));
    assert!(gte.matches(&v0800));
    assert!(!gte.matches(&v0789));

    let caret = CalcitVersionConstraint::parse("^0.79.0").unwrap();
    assert!(caret.matches(&v0790));
    assert!(caret.matches(&v0791));
    assert!(!caret.matches(&v0800));

    let bounded = CalcitVersionConstraint::parse(">=0.78.0, <0.81.0").unwrap();
    assert!(bounded.matches(&v0789));
    assert!(bounded.matches(&v0790));
    assert!(bounded.matches(&v0800));
    assert!(!bounded.matches(&semver::Version::parse("0.81.0").unwrap()));

    assert!(CalcitVersionConstraint::parse("not-a-version").is_err());
    assert!(CalcitVersionConstraint::parse("latest").is_err());
  }

  fn preflight_for_deps(deps_content: &str) -> Result<PreflightReport, String> {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("deps.cirru"), deps_content).expect("write deps.cirru");
    let snapshot_path = dir.path().join("calcit.cirru");
    let snapshot = snapshot::Snapshot::default();
    collect_preflight(&snapshot, snapshot_path.to_str().unwrap(), "rev0", &[])
  }

  #[test]
  fn collect_preflight_accepts_exact_and_semver_calcit_version_and_reports_mismatch_or_invalid() {
    let current = env!("CARGO_PKG_VERSION");

    // Exact bare version matching current release.
    let exact = preflight_for_deps(&format!("{{}} (:calcit-version |{current})\n")).expect("exact version should parse");
    assert!(!exact.is_failed(), "expected exact version to pass: {exact:?}");
    assert_eq!(exact.tools[0].status, "matched");

    // SemVer comparator >= current release.
    let gte = preflight_for_deps(&format!("{{}} (:calcit-version |>={current})\n")).expect(">= req should parse");
    assert!(!gte.is_failed(), "expected >= req to pass: {gte:?}");
    assert_eq!(gte.tools[0].status, "matched");

    // SemVer caret ^ current release.
    let caret = preflight_for_deps(&format!("{{}} (:calcit-version |^{current})\n")).expect("^ req should parse");
    assert!(!caret.is_failed(), "expected ^ req to pass: {caret:?}");
    assert_eq!(caret.tools[0].status, "matched");

    // SemVer requirement mismatch produces E_PREFLIGHT_MISMATCH.
    let mismatch = preflight_for_deps("{} (:calcit-version |>=99.0.0)\n").expect("valid req should parse");
    assert!(mismatch.is_failed());
    assert_eq!(mismatch.tools[0].status, "mismatch");
    assert!(mismatch.diagnostics.iter().any(|d| d.code == "E_PREFLIGHT_MISMATCH"));

    // Invalid version string fails with Invalid :calcit-version error.
    let invalid = preflight_for_deps("{} (:calcit-version |not-a-version)\n").unwrap_err();
    assert!(
      invalid.contains("Invalid :calcit-version 'not-a-version'"),
      "unexpected error: {invalid}"
    );
  }
}
