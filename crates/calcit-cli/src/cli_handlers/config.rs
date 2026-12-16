//! Config command handler — top-level `calcit config` shortcut
//!
//! Consolidates project/entry display and safe mutations for modules, versions, and type slots.

use crate::cli_args::{
  ConfigAddEntryCommand, ConfigAddModuleCommand, ConfigCommand, ConfigModulesCommand, ConfigRmModuleCommand, ConfigRmTypeSlotCommand,
  ConfigSetCommand, ConfigSetTypeSlotCommand, ConfigShowCommand, ConfigSubcommand, ConfigTypeSlotsCommand, ConfigUnsetCommand,
};
use calcit_core::snapshot;
use calcit_core::util::string::strip_shebang;
use cirru_edn::{Edn, EdnMapView};
use colored::Colorize;
use md5::{Digest, Md5};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use super::common::{deps_path_for_snapshot, guard_snapshot_mutation_toolchain, package_version_for_snapshot};
use super::edit::{find_edn_map_value_mut, load_snapshot, save_snapshot};
use super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};

const CONFIG_JSON_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
struct ConfigDiagnostic {
  code: &'static str,
  message: String,
}

#[derive(Debug, Serialize)]
struct ConfigJsonEnvelope<T> {
  schema_version: u32,
  command: &'static str,
  data: Option<T>,
  diagnostics: Vec<ConfigDiagnostic>,
  revision: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct EntryConfigJson {
  name: String,
  mode: &'static str,
  target: Option<&'static str>,
  init_fn: String,
  reload_fn: String,
  description: String,
  modules: Vec<String>,
  type_slots: BTreeMap<String, String>,
  feature_policy: BTreeMap<String, &'static str>,
}

#[derive(Debug, Serialize)]
struct ConfigShowJson {
  package: String,
  /// Read from the adjacent `deps.cirru`, not from the Snapshot (#2595).
  version: Option<String>,
  /// Declared module-level supported targets/worlds (`:targets`), empty when unrestricted.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  targets: Vec<&'static str>,
  /// Identity of the manifest that `version` came from. The envelope
  /// `revision` covers only the Snapshot bytes.
  manifest: Option<ManifestIdentityJson>,
  selected_entry: Option<String>,
  entries: Vec<EntryConfigJson>,
  verification_schema_version: u32,
  verification_profiles: Vec<VerificationProfileJson>,
}

#[derive(Debug, Serialize)]
struct ManifestIdentityJson {
  file: &'static str,
  revision: String,
}

#[derive(Debug, Serialize)]
struct VerificationProfileJson {
  name: String,
  entries: Vec<String>,
  checks: Vec<&'static str>,
  on_failure: &'static str,
}

#[derive(Debug, Serialize)]
struct ModuleConfigJson {
  path: String,
  package: Option<String>,
  status: &'static str,
}

#[derive(Debug, Serialize)]
struct ConfigModulesJson {
  package: String,
  entry: EntryConfigJson,
  modules: Vec<ModuleConfigJson>,
}

#[derive(Debug, Serialize)]
struct ConfigTypeSlotsJson {
  package: String,
  entry: EntryConfigJson,
  type_slots: BTreeMap<String, String>,
}

fn entry_config_json(name: &str, entry: &snapshot::SnapshotEntry) -> EntryConfigJson {
  EntryConfigJson {
    name: name.to_owned(),
    mode: entry.mode.as_str(),
    target: entry.target.map(snapshot::SnapshotTarget::as_str),
    init_fn: entry.init_fn.clone(),
    reload_fn: entry.reload_fn.clone(),
    description: entry.description.clone(),
    modules: entry.modules.clone(),
    type_slots: entry.type_slots.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
    feature_policy: entry
      .feature_policy
      .iter()
      .map(|(feature, policy)| (feature.clone(), policy.as_str()))
      .collect(),
  }
}

fn available_entry_names(snapshot: &snapshot::Snapshot) -> String {
  let mut names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
  names.sort();
  names.join(", ")
}

fn missing_entry_error(snapshot: &snapshot::Snapshot, name: &str) -> String {
  format!("Entry '{name}' not found. Available: {}", available_entry_names(snapshot))
}

fn config_show_json(
  snapshot: &snapshot::Snapshot,
  selected_entry: Option<&str>,
  version: Option<String>,
) -> Result<ConfigShowJson, String> {
  let mut names = match selected_entry {
    Some(name) => {
      if !snapshot.entries.contains_key(name) {
        return Err(missing_entry_error(snapshot, name));
      }
      vec![name.to_owned()]
    }
    None => snapshot.entries.keys().cloned().collect::<Vec<_>>(),
  };
  names.sort();
  let entries = names
    .iter()
    .map(|name| {
      let entry = snapshot
        .entries
        .get(name)
        .ok_or_else(|| format!("Missing entry config for '{name}'"))?;
      Ok(entry_config_json(name, entry))
    })
    .collect::<Result<Vec<_>, String>>()?;
  let mut profile_names = snapshot.verification.profiles.keys().cloned().collect::<Vec<_>>();
  profile_names.sort();
  let verification_profiles = profile_names
    .into_iter()
    .map(|name| {
      let profile = &snapshot.verification.profiles[&name];
      VerificationProfileJson {
        name,
        entries: profile.entries.clone(),
        checks: profile.checks.iter().map(|check| check.as_str()).collect(),
        on_failure: profile.on_failure.as_str(),
      }
    })
    .collect();
  Ok(ConfigShowJson {
    package: snapshot.package.clone(),
    version,
    targets: snapshot.targets.iter().map(|t| t.as_str()).collect(),
    manifest: None,
    selected_entry: selected_entry.map(str::to_owned),
    entries,
    verification_schema_version: snapshot.verification.schema_version,
    verification_profiles,
  })
}

fn snapshot_content_revision(content: &[u8]) -> String {
  let mut hasher = Md5::new();
  hasher.update(content);
  format!("md5:{}", hex::encode(hasher.finalize()))
}

/// The manifest bytes are hashed like the Snapshot, so a consumer caching
/// `config show` can tell when only `deps.cirru` changed.
fn manifest_identity(input_path: &str) -> Result<Option<ManifestIdentityJson>, String> {
  let deps_path = deps_path_for_snapshot(input_path);
  match fs::read(&deps_path) {
    Ok(content) => Ok(Some(ManifestIdentityJson {
      file: "deps.cirru",
      revision: snapshot_content_revision(&content),
    })),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(error) => Err(format!("Failed to read {deps_path}: {error}")),
  }
}

fn config_error_code(error: &str) -> &'static str {
  if error.starts_with("Entry '") && error.contains(" not found") {
    "E_CONFIG_ENTRY_NOT_FOUND"
  } else if error.ends_with(" does not exist") {
    "E_CONFIG_SNAPSHOT_NOT_FOUND"
  } else {
    "E_CONFIG_SNAPSHOT_INVALID"
  }
}

fn emit_config_structured<T: Serialize>(
  command: &'static str,
  revision: Option<String>,
  result: Result<T, String>,
  format: StructuredOutputFormat,
) -> Result<(), String> {
  match result {
    Ok(data) => {
      let envelope = ConfigJsonEnvelope {
        schema_version: CONFIG_JSON_SCHEMA_VERSION,
        command,
        data: Some(data),
        diagnostics: vec![],
        revision,
      };
      emit_config_envelope(&envelope, format)?;
      Ok(())
    }
    Err(error) => {
      let envelope = ConfigJsonEnvelope::<serde_json::Value> {
        schema_version: CONFIG_JSON_SCHEMA_VERSION,
        command,
        data: None,
        diagnostics: vec![ConfigDiagnostic {
          code: config_error_code(&error),
          message: error.clone(),
        }],
        revision,
      };
      emit_config_envelope(&envelope, format)?;
      Err(error)
    }
  }
}

fn emit_config_envelope<T: Serialize>(envelope: &ConfigJsonEnvelope<T>, format: StructuredOutputFormat) -> Result<(), String> {
  let rendered = match format {
    StructuredOutputFormat::Json => {
      serde_json::to_string_pretty(envelope).map_err(|error| format!("Failed to serialize config JSON: {error}"))?
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(envelope).map_err(|error| format!("Failed to serialize config EDN: {error}"))?;
      format_json_value_as_edn(&value)?
    }
    StructuredOutputFormat::Human => return Err("Cannot emit human config as structured output".to_owned()),
  };
  println!("{rendered}");
  Ok(())
}

fn config_output_format(format: &str) -> Result<StructuredOutputFormat, String> {
  StructuredOutputFormat::parse(format, "config output")
}

fn read_snapshot_content(input_path: &str) -> Result<Vec<u8>, String> {
  if !Path::new(input_path).exists() {
    return Err(format!("{input_path} does not exist"));
  }
  fs::read(input_path).map_err(|e| format!("Failed to read file: {e}"))
}

fn parse_snapshot_content(content: Vec<u8>, input_path: &str) -> Result<snapshot::Snapshot, String> {
  let mut content = String::from_utf8(content).map_err(|e| format!("Failed to read file: {e}"))?;
  strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse file '{input_path}':");
    eprintln!("{e}");
    format!("Failed to parse file '{input_path}'")
  })?;
  snapshot::load_snapshot_data_for_source_tools(&data, input_path)
}

fn load_snapshot_for_display(input_path: &str) -> Result<snapshot::Snapshot, String> {
  parse_snapshot_content(read_snapshot_content(input_path)?, input_path)
}

fn config_json_query<T>(
  input_path: &str,
  query: impl FnOnce(snapshot::Snapshot) -> Result<T, String>,
) -> (Option<String>, Result<T, String>) {
  match read_snapshot_content(input_path) {
    Ok(content) => {
      let revision = Some(snapshot_content_revision(&content));
      let result = parse_snapshot_content(content, input_path).and_then(query);
      (revision, result)
    }
    Err(error) => (None, Err(error)),
  }
}

pub fn handle_config_command(cmd: &ConfigCommand, snapshot_file: &str) -> Result<(), String> {
  let mutates_snapshot = match &cmd.subcommand {
    ConfigSubcommand::Show(_) | ConfigSubcommand::Modules(_) | ConfigSubcommand::TypeSlots(_) => false,
    ConfigSubcommand::Set(opts) => opts.key != "version",
    _ => true,
  };
  let _writer = if mutates_snapshot {
    Some(calcit_core::util::atomic_write::SnapshotWriteGuard::acquire(snapshot_file)?)
  } else {
    None
  };
  if mutates_snapshot {
    guard_snapshot_mutation_toolchain(snapshot_file)?;
  }
  match &cmd.subcommand {
    ConfigSubcommand::Show(opts) => handle_show(opts, snapshot_file),
    ConfigSubcommand::Modules(opts) => handle_modules(opts, snapshot_file),
    ConfigSubcommand::TypeSlots(opts) => handle_type_slots(opts, snapshot_file),
    ConfigSubcommand::Set(opts) => handle_set(opts, snapshot_file),
    ConfigSubcommand::Unset(opts) => handle_unset(opts, snapshot_file),
    ConfigSubcommand::AddEntry(opts) => handle_add_entry(opts, snapshot_file),
    ConfigSubcommand::AddModule(opts) => handle_add_module(opts, snapshot_file),
    ConfigSubcommand::RmModule(opts) => handle_rm_module(opts, snapshot_file),
    ConfigSubcommand::SetTypeSlot(opts) => handle_set_type_slot(opts, snapshot_file),
    ConfigSubcommand::RmTypeSlot(opts) => handle_rm_type_slot(opts, snapshot_file),
  }
}

fn format_type_slots(type_slots: &std::collections::HashMap<String, String>) -> String {
  let mut pairs: Vec<String> = type_slots
    .iter()
    .map(|(slot, type_path)| format!(":{slot} -> {type_path}"))
    .collect();
  pairs.sort();
  format!("{{{}}}", pairs.join(", "))
}

fn format_feature_policy(feature_policy: &HashMap<String, snapshot::FeaturePolicy>) -> String {
  let mut pairs = feature_policy
    .iter()
    .map(|(feature, policy)| format!(":{feature} -> :{}", policy.as_str()))
    .collect::<Vec<_>>();
  pairs.sort();
  format!("{{{}}}", pairs.join(", "))
}

fn format_target(target: Option<snapshot::SnapshotTarget>) -> &'static str {
  target.map(snapshot::SnapshotTarget::as_str).unwrap_or("(none)")
}

fn handle_show(opts: &ConfigShowCommand, input_path: &str) -> Result<(), String> {
  let format = config_output_format(&opts.format)?;
  if format != StructuredOutputFormat::Human {
    let (revision, result) = config_json_query(input_path, |snapshot| {
      let manifest = manifest_identity(input_path)?;
      let mut json = config_show_json(&snapshot, opts.entry.as_deref(), package_version_for_snapshot(input_path)?)?;
      json.manifest = manifest;
      Ok(json)
    });
    return emit_config_structured("config.show", revision, result, format);
  }
  let snapshot = load_snapshot_for_display(input_path)?;

  if let Some(name) = &opts.entry {
    let entry = snapshot.entries.get(name).ok_or_else(|| missing_entry_error(&snapshot, name))?;
    println!("{}", format!("Entry '{name}':").bold());
    println!("  {}: {}", "mode".cyan(), entry.mode);
    println!("  {}: {}", "target".cyan(), format_target(entry.target));
    println!("  {}: {}", "init_fn".cyan(), entry.init_fn);
    println!("  {}: {}", "reload_fn".cyan(), entry.reload_fn);
    println!("  {}: {}", "description".cyan(), entry.description);
    println!("  {}: {:?}", "modules".cyan(), entry.modules);
    println!("  {}: {}", "type_slots".cyan(), format_type_slots(&entry.type_slots));
    println!("  {}: {}", "feature_policy".cyan(), format_feature_policy(&entry.feature_policy));
    return Ok(());
  }

  println!("{}", "Project Config:".bold());
  let deps_path = deps_path_for_snapshot(input_path);
  println!("  {}: managed in deps.cirru (use `caps version get {deps_path}`)", "version".cyan());
  if !snapshot.targets.is_empty() {
    let rendered = snapshot
      .targets
      .iter()
      .map(|t| format!(":{}", t.as_str()))
      .collect::<Vec<_>>()
      .join(", ");
    println!("  {}: [{rendered}]", "targets".cyan());
  }
  println!("\n{}", "Snapshot Entries:".bold());

  let mut names: Vec<&String> = snapshot.entries.keys().collect();
  names.sort();

  for name in names {
    let entry = snapshot
      .entries
      .get(name)
      .ok_or_else(|| format!("Missing entry config for '{name}'"))?;

    println!("  {}", name.cyan());
    println!("    {}: {}", "mode".cyan(), entry.mode);
    println!("    {}: {}", "target".cyan(), format_target(entry.target));
    println!("    {}: {}", "init_fn".cyan(), entry.init_fn);
    println!("    {}: {}", "reload_fn".cyan(), entry.reload_fn);
    println!("    {}: {}", "description".cyan(), entry.description);
    println!("    {}: {:?}", "modules".cyan(), entry.modules);
    println!("    {}: {}", "type_slots".cyan(), format_type_slots(&entry.type_slots));
    println!("    {}: {}", "feature_policy".cyan(), format_feature_policy(&entry.feature_policy));
  }

  println!("\n{}", "Verification Profiles:".bold());
  if snapshot.verification.profiles.is_empty() {
    println!("  {}", "(none)".dimmed());
  } else {
    let mut profile_names = snapshot.verification.profiles.keys().collect::<Vec<_>>();
    profile_names.sort();
    for name in profile_names {
      let profile = &snapshot.verification.profiles[name];
      let checks = profile.checks.iter().map(|check| check.as_str()).collect::<Vec<_>>().join(", ");
      println!("  {}", name.cyan());
      println!("    {}: {:?}", "entries".cyan(), profile.entries);
      println!("    {}: [{}]", "checks".cyan(), checks);
      println!("    {}: {}", "on_failure".cyan(), profile.on_failure.as_str());
    }
  }

  Ok(())
}

fn handle_type_slots(opts: &ConfigTypeSlotsCommand, input_path: &str) -> Result<(), String> {
  let format = config_output_format(&opts.format)?;
  if format != StructuredOutputFormat::Human {
    let (revision, result) = config_json_query(input_path, |snapshot| {
      let name = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
      let entry = snapshot.entries.get(name).ok_or_else(|| missing_entry_error(&snapshot, name))?;
      let entry = entry_config_json(name, entry);
      Ok(ConfigTypeSlotsJson {
        package: snapshot.package,
        type_slots: entry.type_slots.clone(),
        entry,
      })
    });
    return emit_config_structured("config.type-slots", revision, result, format);
  }
  let snapshot = load_snapshot_for_display(input_path)?;
  let name = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let (label, type_slots) = {
    let entry = snapshot.entries.get(name).ok_or_else(|| missing_entry_error(&snapshot, name))?;
    (format!("Type slots in entry '{name}':"), &entry.type_slots)
  };

  println!("{}", label.bold());
  if type_slots.is_empty() {
    println!("  {}", "(none)".dimmed());
  } else {
    let mut slots: Vec<(&String, &String)> = type_slots.iter().collect();
    slots.sort_by_key(|(slot, _)| *slot);
    for (slot, type_path) in slots {
      println!("  {} -> {}", format!(":{slot}").cyan(), type_path);
    }
  }
  Ok(())
}

fn handle_modules(opts: &ConfigModulesCommand, input_path: &str) -> Result<(), String> {
  let format = config_output_format(&opts.format)?;
  if format != StructuredOutputFormat::Human {
    let (revision, result) = config_json_query(input_path, |snapshot| {
      let base_dir = Path::new(input_path).parent().unwrap_or_else(|| Path::new("."));
      let module_folder = calcit_core::project_module_folder(base_dir);
      let name = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
      let entry = snapshot.entries.get(name).ok_or_else(|| missing_entry_error(&snapshot, name))?;
      let modules = entry
        .modules
        .iter()
        .map(|module_path| match load_module_silent(module_path, base_dir, &module_folder) {
          Ok(module_snapshot) => ModuleConfigJson {
            path: module_path.clone(),
            package: Some(module_snapshot.package),
            status: "loaded",
          },
          Err(_) => ModuleConfigJson {
            path: module_path.clone(),
            package: None,
            status: "failed",
          },
        })
        .collect();
      Ok(ConfigModulesJson {
        package: snapshot.package,
        entry: entry_config_json(name, entry),
        modules,
      })
    });
    return emit_config_structured("config.modules", revision, result, format);
  }
  let snapshot = load_snapshot_for_display(input_path)?;

  let base_dir = Path::new(input_path).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);

  let name = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let (label, modules) = {
    let entry = snapshot.entries.get(name).ok_or_else(|| missing_entry_error(&snapshot, name))?;
    (format!("Modules in entry '{name}':"), entry.modules.clone())
  };

  println!("{}", label.bold());
  if opts.entry.is_none() {
    println!("  {} {}", snapshot.package.cyan(), "(main)".dimmed());
  }

  for module_path in &modules {
    match load_module_silent(module_path, base_dir, &module_folder) {
      Ok(module_snapshot) => {
        println!("  {} {}", module_snapshot.package.cyan(), format!("({module_path})").dimmed());
      }
      Err(_) => {
        println!("  {} {}", module_path.yellow(), "(failed)".red());
      }
    }
  }

  if opts.entry.is_none() && !snapshot.entries.is_empty() {
    println!("\n{}", "Entries:".bold());
    for name in snapshot.entries.keys() {
      println!("  {}", name.cyan());
    }
  }

  Ok(())
}

fn load_module_silent(module_path: &str, base_dir: &Path, module_folder: &Path) -> Result<snapshot::Snapshot, String> {
  let mut last_error = None;
  for (_, candidate, _) in calcit_core::resolve_module_snapshot_candidates(module_path, base_dir, module_folder) {
    if candidate.exists() {
      let mut content = match fs::read_to_string(&candidate) {
        Ok(content) => content,
        Err(error) => {
          last_error = Some(format!("Failed to read {}: {error}", candidate.display()));
          continue;
        }
      };
      strip_shebang(&mut content);
      let data = match cirru_edn::parse(&content) {
        Ok(data) => data,
        Err(error) => {
          last_error = Some(format!("Failed to parse {}: {error}", candidate.display()));
          continue;
        }
      };
      match snapshot::load_snapshot_data_for_source_tools(&data, &candidate.to_string_lossy()) {
        Ok(snapshot) => return Ok(snapshot),
        Err(error) => last_error = Some(format!("Failed to load {}: {error}", candidate.display())),
      }
    }
  }

  Err(last_error.unwrap_or_else(|| format!("Module not found: {module_path}")))
}

fn handle_set(opts: &ConfigSetCommand, snapshot_file: &str) -> Result<(), String> {
  if opts.key == "version" {
    let replacement = version_command_replacement(&opts.value, snapshot_file);
    return Err(format!("Project version is stored in deps.cirru; run {replacement}"));
  }

  if opts.key == "package" {
    if opts.entry.is_some() {
      return Err("Package is project-level; omit --entry when setting package".to_owned());
    }
    if opts.value.split('.').any(|segment| {
      segment.is_empty()
        || segment.starts_with(|c: char| c.is_ascii_digit())
        || !segment
          .chars()
          .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '?' | '!' | '*'))
    }) {
      return Err("Package must be a namespace prefix with nonempty symbol segments separated by dots".to_owned());
    }
    save_package_preserving_snapshot(snapshot_file, &opts.value)?;
    println!("{} Set package = '{}'", "✓".green(), opts.value);
    return Ok(());
  }

  let mut snapshot = load_snapshot(snapshot_file)?;
  let entry_label = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let entry = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;

  let message = match opts.key.as_str() {
    "mode" => {
      entry.mode = parse_run_mode(&opts.value)?;
      format!("{} Set [{entry_label}] mode = '{}'", "✓".green(), entry.mode)
    }
    "target" => {
      entry.target = Some(parse_entry_target(&opts.value)?);
      format!("{} Set [{entry_label}] target = '{}'", "✓".green(), format_target(entry.target))
    }
    "init-fn" | "init_fn" => {
      entry.init_fn.clone_from(&opts.value);
      format!("{} Set [{entry_label}] '{}' = '{}'", "✓".green(), opts.key.cyan(), opts.value)
    }
    "reload-fn" | "reload_fn" => {
      entry.reload_fn.clone_from(&opts.value);
      format!("{} Set [{entry_label}] '{}' = '{}'", "✓".green(), opts.key.cyan(), opts.value)
    }
    "description" => {
      entry.description.clone_from(&opts.value);
      format!("{} Set [{entry_label}] description = '{}'", "✓".green(), opts.value)
    }
    key if key.starts_with("feature-policy.") => {
      let feature = key.trim_start_matches("feature-policy.").trim().trim_start_matches(':');
      if feature.is_empty() {
        return Err("Feature policy key must name a feature, for example `feature-policy.js-ffi`".to_owned());
      }
      let policy = match opts.value.trim().trim_start_matches(':') {
        "allow" => snapshot::FeaturePolicy::Allow,
        "warn" => snapshot::FeaturePolicy::Warn,
        "error" => snapshot::FeaturePolicy::Error,
        value => return Err(format!("Unknown feature policy '{value}'. Valid policies: allow, warn, error")),
      };
      entry.feature_policy.insert(feature.to_owned(), policy);
      format!(
        "{} Set [{entry_label}] feature policy ':{}' = ':{}'",
        "✓".green(),
        feature.cyan(),
        policy.as_str()
      )
    }
    _ => {
      return Err(format!(
        "Unknown config key '{}'. Valid keys: package, mode, target, init-fn, reload-fn, description, feature-policy.<name>; project version is managed by caps version",
        opts.key
      ));
    }
  };

  save_snapshot(&snapshot, snapshot_file)?;
  println!("{message}");
  Ok(())
}

/// Update root metadata without canonicalizing unrelated legacy source forms.
fn save_package_preserving_snapshot(snapshot_file: &str, package: &str) -> Result<(), String> {
  let original = fs::read_to_string(snapshot_file).map_err(|e| format!("Failed to read {snapshot_file}: {e}"))?;
  let shebang = original.lines().next().filter(|line| line.starts_with("#!")).map(str::to_owned);
  let mut content = original;
  strip_shebang(&mut content);
  let mut data = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse EDN: {e}"))?;
  let Edn::Map(root) = &mut data else {
    return Err("Snapshot root must be an EDN map".to_owned());
  };
  if let Some(value) = find_edn_map_value_mut(root, "package") {
    *value = Edn::Str(package.into());
  } else {
    root.insert_key("package", Edn::Str(package.into()));
  }
  snapshot::load_snapshot_data_for_metadata(&data, snapshot_file, None)
    .map_err(|e| format!("Package update would make the Snapshot source invalid; nothing was written: {e}"))?;
  let formatted = cirru_edn::format(&data, true).map_err(|e| format!("Failed to format Snapshot EDN: {e}"))?;
  let output = match shebang {
    Some(line) => format!("{line}\n{formatted}"),
    None => formatted,
  };
  calcit_core::util::atomic_write::write_snapshot(snapshot_file, output.as_bytes())
}

fn parse_run_mode(value: &str) -> Result<snapshot::SnapshotRunMode, String> {
  match value.trim().trim_start_matches(':') {
    "native" => Ok(snapshot::SnapshotRunMode::Native),
    "js" => Ok(snapshot::SnapshotRunMode::Js),
    _ => Err(format!("Unknown run mode '{value}'. Valid modes: native, js")),
  }
}

fn parse_entry_target(value: &str) -> Result<snapshot::SnapshotTarget, String> {
  match value.trim().trim_start_matches(':') {
    "browser" => Ok(snapshot::SnapshotTarget::Browser),
    "node" => Ok(snapshot::SnapshotTarget::Node),
    "native" => Ok(snapshot::SnapshotTarget::Native),
    "wasm" => Ok(snapshot::SnapshotTarget::Wasm),
    value => Err(format!(
      "Unknown entry target '{value}'. Valid targets: browser, node, native, wasm"
    )),
  }
}

/// Entry functions must be `namespace/definition` paths; definitions in the
/// project's own namespaces must already exist so the entry is runnable.
fn validate_entry_fn(snapshot: &snapshot::Snapshot, key: &str, value: &str) -> Result<String, String> {
  let value = value.trim().trim_start_matches('\'');
  let Some((namespace, definition)) = value.split_once('/') else {
    return Err(format!("{key} must be a full namespace/definition path, got '{value}'"));
  };
  if namespace.is_empty() || definition.is_empty() {
    return Err(format!("{key} must be a full namespace/definition path, got '{value}'"));
  }
  if let Some(file) = snapshot.files.get(namespace)
    && !file.defs.contains_key(definition)
  {
    return Err(format!(
      "{key} '{value}' does not exist: namespace '{namespace}' has no definition '{definition}'"
    ));
  }
  Ok(value.to_owned())
}

fn handle_add_entry(opts: &ConfigAddEntryCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;
  let name = opts.name.trim();
  if name.is_empty() {
    return Err("Entry name cannot be empty".to_owned());
  }
  if snapshot.entries.contains_key(name) {
    return Err(format!(
      "Entry '{name}' already exists; update it with `calcit config set --entry {name} <key> <value>`"
    ));
  }

  let mut entry = match &opts.from {
    Some(source) => snapshot
      .entries
      .get(source)
      .cloned()
      .ok_or_else(|| missing_entry_error(&snapshot, source))?,
    None => {
      // A named entry is a complete configuration, so its runtime fields must be explicit.
      let missing = [
        ("--mode", &opts.mode),
        ("--init-fn", &opts.init_fn),
        ("--reload-fn", &opts.reload_fn),
      ]
      .iter()
      .filter(|(_, value)| value.is_none())
      .map(|(flag, _)| *flag)
      .collect::<Vec<_>>();
      if !missing.is_empty() {
        return Err(format!(
          "Entry '{name}' needs {} (or --from <entry> to copy an existing entry); named entries do not inherit the default entry",
          missing.join(", ")
        ));
      }
      snapshot::SnapshotEntry {
        mode: snapshot::SnapshotRunMode::Native,
        init_fn: String::new(),
        reload_fn: String::new(),
        description: String::new(),
        modules: vec![],
        type_slots: HashMap::new(),
        // Fresh entries default to strict static-core dynamic policy; cloned entries
        // (`--from`) preserve the source entry's existing policy instead.
        feature_policy: HashMap::from([("dynamic".to_owned(), snapshot::FeaturePolicy::Error)]),
        target: None,
      }
    }
  };
  if let Some(mode) = &opts.mode {
    entry.mode = parse_run_mode(mode)?;
  }
  if let Some(target) = &opts.target {
    entry.target = Some(parse_entry_target(target)?);
  }
  if let Some(init_fn) = &opts.init_fn {
    entry.init_fn = validate_entry_fn(&snapshot, "init-fn", init_fn)?;
  }
  if let Some(reload_fn) = &opts.reload_fn {
    entry.reload_fn = validate_entry_fn(&snapshot, "reload-fn", reload_fn)?;
  }
  if let Some(description) = &opts.description {
    entry.description.clone_from(description);
  }

  snapshot.entries.insert(name.to_owned(), entry);
  save_snapshot(&snapshot, snapshot_file)?;
  match &opts.from {
    Some(source) => println!("{} Added entry [{}] copied from [{source}]", "✓".green(), name.cyan()),
    None => println!("{} Added entry [{}]", "✓".green(), name.cyan()),
  }
  Ok(())
}

fn handle_unset(opts: &ConfigUnsetCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;
  if opts.key == "entry" {
    let name = opts
      .entry
      .as_deref()
      .ok_or("Removing an entry requires an explicit --entry <name>; the default entry cannot be removed")?;
    if name == snapshot::DEFAULT_ENTRY_NAME {
      return Err("The default entry cannot be removed".to_owned());
    }
    if !snapshot.entries.contains_key(name) {
      return Err(missing_entry_error(&snapshot, name));
    }
    let mut referencing_profiles = snapshot
      .verification
      .profiles
      .iter()
      .filter(|(_, profile)| profile.entries.iter().any(|entry| entry == name))
      .map(|(profile, _)| profile.as_str())
      .collect::<Vec<_>>();
    if !referencing_profiles.is_empty() {
      referencing_profiles.sort_unstable();
      return Err(format!(
        "Cannot remove entry '{name}': it is referenced by verification profiles: {}",
        referencing_profiles.join(", ")
      ));
    }
    snapshot.entries.remove(name);
    save_snapshot(&snapshot, snapshot_file)?;
    println!("{} Removed entry [{}]", "✓".green(), name.cyan());
    return Ok(());
  }
  let entry_label = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let entry = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;

  let message = match opts.key.as_str() {
    "target" => {
      if entry.target.is_none() {
        format!("{} [{entry_label}] target is already unset", "✓".green())
      } else {
        entry.target = None;
        format!("{} Unset [{entry_label}] target", "✓".green())
      }
    }
    _ => {
      return Err(format!("Unknown config key '{}' for unset. Valid keys: target, entry", opts.key));
    }
  };

  save_snapshot(&snapshot, snapshot_file)?;
  println!("{message}");
  Ok(())
}

fn version_command_replacement(value: &str, snapshot_file: &str) -> String {
  let deps_path = deps_path_for_snapshot(snapshot_file);
  match value {
    v @ ("patch" | "minor" | "major") => format!("`caps {deps_path} version bump {v}`"),
    v => format!("`caps {deps_path} version set {v}`"),
  }
}

fn handle_add_module(opts: &ConfigAddModuleCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;

  if let Some(name) = &opts.entry
    && !snapshot.entries.contains_key(name)
  {
    return Err(missing_entry_error(&snapshot, name));
  }

  let configs = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;

  if configs.modules.contains(&opts.module_path) {
    return Err(format!("Module '{}' already exists", opts.module_path));
  }

  configs.modules.push(opts.module_path.clone());
  save_snapshot(&snapshot, snapshot_file)?;

  let scope = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  println!("{} Added module '{}' to [{scope}]", "✓".green(), opts.module_path.cyan());
  Ok(())
}

fn handle_rm_module(opts: &ConfigRmModuleCommand, snapshot_file: &str) -> Result<(), String> {
  let mut snapshot = load_snapshot(snapshot_file)?;

  if let Some(name) = &opts.entry
    && !snapshot.entries.contains_key(name)
  {
    return Err(missing_entry_error(&snapshot, name));
  }

  let configs = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;

  let original_len = configs.modules.len();
  configs.modules.retain(|m| m != &opts.module_path);

  if configs.modules.len() == original_len {
    return Err(format!("Module '{}' not found", opts.module_path));
  }

  save_snapshot(&snapshot, snapshot_file)?;
  let scope = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  println!("{} Removed module '{}' from [{scope}]", "✓".green(), opts.module_path.cyan());
  Ok(())
}

fn normalize_type_slot_name(raw: &str) -> Result<String, String> {
  let slot = raw.trim().trim_start_matches(':');
  if slot.is_empty() {
    Err("Type slot name cannot be empty".to_owned())
  } else {
    Ok(slot.to_owned())
  }
}

fn select_entry_mut<'a>(snapshot: &'a mut snapshot::Snapshot, entry: Option<&str>) -> Result<&'a mut snapshot::SnapshotEntry, String> {
  let name = entry.unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let available = available_entry_names(snapshot);
  snapshot
    .entries
    .get_mut(name)
    .ok_or_else(|| format!("Entry '{name}' not found. Available: {available}"))
}

fn find_map_value_mut<'a>(map: &'a mut EdnMapView, key: &str) -> Option<&'a mut Edn> {
  let tag_key = Edn::tag(key);
  if map.0.contains_key(&tag_key) {
    return map.0.get_mut(&tag_key);
  }
  map.0.get_mut(&Edn::str(key))
}

fn type_slots_as_edn(type_slots: &HashMap<String, String>) -> Edn {
  let mut slots = EdnMapView::default();
  for (slot, type_path) in type_slots {
    slots.insert_key(slot.as_str(), snapshot::type_slot_value_edn(type_path));
  }
  slots.into()
}

/// Save only a type-slot map against the original EDN tree. Going through the
/// typed Snapshot renderer would also canonicalize unrelated legacy schemas.
fn save_type_slots_preserving_snapshot(
  snapshot_file: &str,
  entry: Option<&str>,
  type_slots: &HashMap<String, String>,
) -> Result<(), String> {
  let original = fs::read_to_string(snapshot_file).map_err(|e| format!("Failed to read {snapshot_file}: {e}"))?;
  let shebang = original.lines().next().filter(|line| line.starts_with("#!")).map(str::to_owned);
  let mut content = original;
  strip_shebang(&mut content);
  let mut data = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse EDN: {e}"))?;
  let Edn::Map(root) = &mut data else {
    return Err("Snapshot root must be an EDN map".to_owned());
  };
  let entry_name = entry.unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let entries_value = find_map_value_mut(root, "entries").ok_or_else(|| "Snapshot is missing :entries".to_owned())?;
  let Edn::Map(entries) = entries_value else {
    return Err("Snapshot :entries must be an EDN map".to_owned());
  };
  let entry_value = find_map_value_mut(entries, entry_name).ok_or_else(|| format!("Entry '{entry_name}' not found"))?;
  let Edn::Map(configs) = entry_value else {
    return Err(format!("Entry '{entry_name}' config must be an EDN map"));
  };

  configs.insert_key("type-slots", type_slots_as_edn(type_slots));
  let formatted = cirru_edn::format(&data, true).map_err(|e| format!("Failed to format snapshot EDN: {e}"))?;
  let output = match shebang {
    Some(line) => format!("{line}\n{formatted}"),
    None => formatted,
  };
  calcit_core::util::atomic_write::write_snapshot(snapshot_file, output.as_bytes())
}

fn handle_set_type_slot(opts: &ConfigSetTypeSlotCommand, snapshot_file: &str) -> Result<(), String> {
  let slot = normalize_type_slot_name(&opts.slot)?;
  let type_path = opts.type_path.trim();
  let is_dynamic = matches!(type_path, ":dynamic" | "dynamic" | "Dynamic");
  if !is_dynamic {
    let Some((ns, def)) = type_path.rsplit_once('/') else {
      return Err(format!(
        "Type slot binding must use a full `namespace/definition` path or `Dynamic`, got `{type_path}`"
      ));
    };
    if ns.is_empty() || def.is_empty() {
      return Err(format!(
        "Type slot binding must use a full `namespace/definition` path or `Dynamic`, got `{type_path}`"
      ));
    }
  }

  let mut snapshot = load_snapshot(snapshot_file)?;
  let scope = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let configs = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;
  let normalized_type = if is_dynamic { ":dynamic" } else { type_path };
  let previous = configs.type_slots.insert(slot.clone(), normalized_type.to_owned());
  save_type_slots_preserving_snapshot(snapshot_file, opts.entry.as_deref(), &configs.type_slots)?;

  if let Some(previous) = previous {
    println!(
      "{} Updated type slot ':{}' in [{scope}]: {} -> {}",
      "✓".green(),
      slot.cyan(),
      previous.yellow(),
      normalized_type.green()
    );
  } else {
    println!(
      "{} Bound type slot ':{}' to '{}' in [{scope}]",
      "✓".green(),
      slot.cyan(),
      normalized_type.green()
    );
  }
  if is_dynamic {
    eprintln!(
      "{} type slot ':{slot}' bound to Dynamic still counts as unbound ({}); bind it to a named type",
      "warning:".yellow(),
      snapshot::UNBOUND_TYPE_SLOT_ERROR
    );
  }
  Ok(())
}

fn handle_rm_type_slot(opts: &ConfigRmTypeSlotCommand, snapshot_file: &str) -> Result<(), String> {
  let slot = normalize_type_slot_name(&opts.slot)?;
  let mut snapshot = load_snapshot(snapshot_file)?;
  let scope = opts.entry.as_deref().unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
  let configs = select_entry_mut(&mut snapshot, opts.entry.as_deref())?;
  let Some(previous) = configs.type_slots.remove(&slot) else {
    return Err(format!("Type slot ':{slot}' is not bound in [{scope}]"));
  };
  save_type_slots_preserving_snapshot(snapshot_file, opts.entry.as_deref(), &configs.type_slots)?;
  println!(
    "{} Removed type slot ':{}' ({}) from [{scope}]",
    "✓".green(),
    slot.cyan(),
    previous.yellow()
  );
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn config_module_lookup_prefers_project_module_view() {
    let root = std::env::temp_dir().join(format!("calcit-config-module-view-{}", std::process::id()));
    let project = root.join("project");
    let global = root.join("global");
    fs::create_dir_all(project.join(".calcit/modules/demo")).unwrap();
    fs::create_dir_all(global.join("demo")).unwrap();
    let snapshot = |package: &str| {
      format!(
        "{{}} (:package |{package})\n  :entries $ {{}}\n    :default $ {{}} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!)\n      :modules $ []\n  :files $ {{}}\n"
      )
    };
    fs::write(project.join(".calcit/modules/demo/compact.cirru"), "invalid snapshot").unwrap();
    fs::write(project.join(".calcit/modules/demo/calcit.cirru"), snapshot("project-demo")).unwrap();
    fs::write(global.join("demo/calcit.cirru"), snapshot("global-demo")).unwrap();

    let loaded = load_module_silent("demo/", &project, &calcit_core::project_module_folder(&project)).unwrap();
    assert_eq!(loaded.package, "project-demo");
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn deprecated_version_set_does_not_load_snapshot_before_migration_error() {
    let opts = ConfigSetCommand {
      entry: Some("missing-entry".to_owned()),
      key: "version".to_owned(),
      value: "patch".to_owned(),
    };
    let err = handle_set(&opts, "/missing-project/calcit.cirru").expect_err("version migration should always fail explicitly");
    assert!(
      err.contains("caps /missing-project/deps.cirru version bump patch"),
      "unexpected error: {err}"
    );
    let set_opts = ConfigSetCommand {
      entry: None,
      key: "version".to_owned(),
      value: "2.0.0".to_owned(),
    };
    let err = handle_set(&set_opts, "/missing-project/calcit.cirru").expect_err("version migration should always fail explicitly");
    assert!(
      err.contains("caps /missing-project/deps.cirru version set 2.0.0"),
      "unexpected error: {err}"
    );
  }

  #[test]
  fn config_set_feature_policy_validates_and_persists_the_selected_entry() {
    let source = "{} (:package |demo)\n  :entries $ {}\n    :default $ {} (:mode :js) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!)\n      :modules $ []\n      :feature-policy $ {}\n  :files $ {}\n";
    let temp_path = std::env::temp_dir().join(format!("calcit-feature-policy-{}.cirru", std::process::id()));
    fs::write(&temp_path, source).expect("write fixture");
    let path = temp_path.to_string_lossy();

    handle_set(
      &ConfigSetCommand {
        entry: None,
        key: "feature-policy.js-ffi".to_owned(),
        value: ":warn".to_owned(),
      },
      &path,
    )
    .expect("set JS FFI policy");
    let saved = load_snapshot_for_display(&path).expect("reload configured snapshot");
    assert_eq!(
      saved.active_entry().unwrap().feature_policy.get("js-ffi"),
      Some(&snapshot::FeaturePolicy::Warn)
    );

    let before_invalid = fs::read_to_string(&temp_path).expect("read configured fixture");
    let error = handle_set(
      &ConfigSetCommand {
        entry: None,
        key: "feature-policy.js-ffi".to_owned(),
        value: "maybe".to_owned(),
      },
      &path,
    )
    .expect_err("unknown policy should fail before writing");
    assert!(error.contains("Valid policies: allow, warn, error"));
    assert_eq!(fs::read_to_string(&temp_path).expect("read unchanged fixture"), before_invalid);

    fs::remove_file(temp_path).expect("remove fixture");
  }

  #[test]
  fn config_set_target_validates_and_persists_default_and_named_entries() {
    let source = "{} (:package |demo)\n  :entries $ {}\n    :default $ {} (:mode :js) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!)\n      :modules $ []\n    :server $ {} (:mode :native) (:init-fn |app.server/main!) (:reload-fn |app.server/reload!)\n      :modules $ []\n  :files $ {}\n";
    let temp_path = std::env::temp_dir().join(format!("calcit-entry-target-{}.cirru", std::process::id()));
    fs::write(&temp_path, source).expect("write fixture");
    let path = temp_path.to_string_lossy();

    for (entry_name, value, expected) in [
      (None, ":browser", snapshot::SnapshotTarget::Browser),
      (None, "node", snapshot::SnapshotTarget::Node),
      (Some("server"), ":native", snapshot::SnapshotTarget::Native),
      (Some("server"), "wasm", snapshot::SnapshotTarget::Wasm),
    ] {
      handle_set(
        &ConfigSetCommand {
          entry: entry_name.map(str::to_owned),
          key: "target".to_owned(),
          value: value.to_owned(),
        },
        &path,
      )
      .expect("set entry target");
      let saved = load_snapshot_for_display(&path).expect("reload configured snapshot");
      let name = entry_name.unwrap_or(snapshot::DEFAULT_ENTRY_NAME);
      assert_eq!(saved.entries[name].target, Some(expected));
    }

    let before_invalid = fs::read_to_string(&temp_path).expect("read configured fixture");
    let error = handle_set(
      &ConfigSetCommand {
        entry: Some("server".to_owned()),
        key: "target".to_owned(),
        value: "desktop".to_owned(),
      },
      &path,
    )
    .expect_err("unknown target should fail before writing");
    assert_eq!(error, "Unknown entry target 'desktop'. Valid targets: browser, node, native, wasm");
    assert_eq!(fs::read_to_string(&temp_path).expect("read unchanged fixture"), before_invalid);

    fs::remove_file(temp_path).expect("remove fixture");
  }

  #[test]
  fn config_unset_target_round_trips_and_is_idempotent() {
    let source = "{} (:package |demo)\n  :entries $ {}\n    :default $ {} (:mode :js) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!) (:target :browser)\n      :modules $ []\n  :files $ {}\n";
    let temp_path = std::env::temp_dir().join(format!("calcit-entry-target-unset-{}.cirru", std::process::id()));
    fs::write(&temp_path, source).expect("write fixture");
    let path = temp_path.to_string_lossy();

    handle_unset(
      &ConfigUnsetCommand {
        entry: None,
        key: "target".to_owned(),
      },
      &path,
    )
    .expect("unset entry target");
    let saved = load_snapshot_for_display(&path).expect("reload configured snapshot");
    assert_eq!(saved.entries[snapshot::DEFAULT_ENTRY_NAME].target, None);

    // A repeated unset must be stable and leave the snapshot byte-identical.
    let after_first = fs::read_to_string(&temp_path).expect("read unset fixture");
    handle_unset(
      &ConfigUnsetCommand {
        entry: None,
        key: "target".to_owned(),
      },
      &path,
    )
    .expect("repeat unset entry target");
    assert_eq!(fs::read_to_string(&temp_path).expect("read repeat fixture"), after_first);

    let before_invalid = fs::read_to_string(&temp_path).expect("read configured fixture");
    let error = handle_unset(
      &ConfigUnsetCommand {
        entry: None,
        key: "mode".to_owned(),
      },
      &path,
    )
    .expect_err("unsupported key should fail before writing");
    assert_eq!(error, "Unknown config key 'mode' for unset. Valid keys: target, entry");
    assert_eq!(fs::read_to_string(&temp_path).expect("read unchanged fixture"), before_invalid);

    fs::remove_file(temp_path).expect("remove fixture");
  }

  #[test]
  fn entry_target_display_marks_unset_values() {
    assert_eq!(format_target(Some(snapshot::SnapshotTarget::Node)), "node");
    assert_eq!(format_target(None), "(none)");
  }

  #[test]
  fn config_json_round_trips_targets_and_orders_entries_and_maps() {
    let make_entry = |target| snapshot::SnapshotEntry {
      mode: snapshot::SnapshotRunMode::Js,
      init_fn: "app.main/main!".to_owned(),
      reload_fn: "app.main/reload!".to_owned(),
      description: "demo".to_owned(),
      modules: vec!["z/".to_owned(), "a/".to_owned()],
      type_slots: HashMap::from([
        ("z-slot".to_owned(), "app.schema/Z".to_owned()),
        ("a-slot".to_owned(), "app.schema/A".to_owned()),
      ]),
      feature_policy: HashMap::from([
        ("z-feature".to_owned(), snapshot::FeaturePolicy::Warn),
        ("js-ffi".to_owned(), snapshot::FeaturePolicy::Error),
      ]),
      target,
    };
    for (target, expected) in [
      (Some(snapshot::SnapshotTarget::Browser), Some("browser")),
      (Some(snapshot::SnapshotTarget::Node), Some("node")),
      (Some(snapshot::SnapshotTarget::Native), Some("native")),
      (Some(snapshot::SnapshotTarget::Wasm), Some("wasm")),
      (None, None),
    ] {
      let entry = entry_config_json("default", &make_entry(target));
      assert_eq!(entry.target, expected);
      assert_eq!(entry.type_slots.keys().cloned().collect::<Vec<_>>(), ["a-slot", "z-slot"]);
      assert_eq!(entry.feature_policy.keys().cloned().collect::<Vec<_>>(), ["js-ffi", "z-feature"]);
      assert_eq!(
        entry.modules,
        ["z/", "a/"],
        "module declaration order is semantic and must be preserved"
      );
    }

    let snapshot = snapshot::Snapshot {
      package: "demo".to_owned(),
      about: None,
      version: "0.0.1".to_owned(),
      targets: Vec::new(),
      entries: HashMap::from([
        ("zeta".to_owned(), make_entry(Some(snapshot::SnapshotTarget::Wasm))),
        ("default".to_owned(), make_entry(Some(snapshot::SnapshotTarget::Native))),
        ("alpha".to_owned(), make_entry(Some(snapshot::SnapshotTarget::Browser))),
      ]),
      verification: snapshot::VerificationConfig::default(),
      files: HashMap::new(),
      active_entry: snapshot::DEFAULT_ENTRY_NAME.to_owned(),
    };
    let all = config_show_json(&snapshot, None, Some("1.2.3".to_owned())).expect("all entries");
    assert_eq!(
      all.entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(),
      ["alpha", "default", "zeta"]
    );
    assert_eq!(all.version.as_deref(), Some("1.2.3"));
    let selected = config_show_json(&snapshot, Some("zeta"), None).expect("selected entry");
    assert_eq!(selected.entries.len(), 1);
    assert_eq!(selected.entries[0].target, Some("wasm"));
    assert_eq!(selected.selected_entry.as_deref(), Some("zeta"));
    assert_eq!(
      config_show_json(&snapshot, Some("missing"), None).expect_err("missing entry"),
      "Entry 'missing' not found. Available: alpha, default, zeta"
    );
  }

  #[test]
  fn config_json_error_codes_are_stable() {
    assert_eq!(
      config_error_code("Entry 'missing' not found. Available: default"),
      "E_CONFIG_ENTRY_NOT_FOUND"
    );
    assert_eq!(config_error_code("missing.cirru does not exist"), "E_CONFIG_SNAPSHOT_NOT_FOUND");
    assert_eq!(
      config_error_code("Failed to parse file 'calcit.cirru'"),
      "E_CONFIG_SNAPSHOT_INVALID"
    );
  }

  #[test]
  fn feature_policy_display_is_deterministic() {
    let policies = HashMap::from([
      ("zeta".to_owned(), snapshot::FeaturePolicy::Warn),
      ("js-ffi".to_owned(), snapshot::FeaturePolicy::Error),
    ]);
    assert_eq!(format_feature_policy(&policies), "{:js-ffi -> :error, :zeta -> :warn}");
  }

  #[test]
  fn type_slot_edn_mutation_preserves_unrelated_snapshot_data() {
    let source = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |app.main/main!) (:reload-fn |app.main/reload!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |f $ %{} :CodeEntry (:schema $ quote $ Fn (& Dynamic) (-> $ List Dynamic))
          :code $ quote (defn f (x) x)
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.main)
"#;
    let before = cirru_edn::parse(source).expect("source snapshot");
    let temp_path = std::env::temp_dir().join(format!("calcit-type-slots-preserve-{}.cirru", std::process::id()));
    fs::write(&temp_path, source).expect("write fixture");

    let slots = HashMap::from([("dispatch-op".to_owned(), "app.schema/Op".to_owned())]);
    save_type_slots_preserving_snapshot(&temp_path.to_string_lossy(), None, &slots).expect("save type slots");
    let after_text = fs::read_to_string(&temp_path).expect("read output");
    let after = cirru_edn::parse(&after_text).expect("output snapshot");
    fs::remove_file(&temp_path).expect("remove fixture");

    let Edn::Map(before_root) = before else { panic!("before root") };
    let Edn::Map(after_root) = after else { panic!("after root") };
    let read_definition_field = |root: &EdnMapView, field: &str| {
      let Edn::Map(files) = root.get_or_nil("files") else {
        panic!("files")
      };
      let Edn::Struct(file) = files.get_or_nil("app.main") else {
        panic!("app.main")
      };
      let Edn::Map(defs) = file["defs"].clone() else { panic!("defs") };
      let Edn::Struct(definition) = defs.get_or_nil("f") else {
        panic!("f")
      };
      definition[field].clone()
    };
    assert_eq!(
      read_definition_field(&before_root, "code"),
      read_definition_field(&after_root, "code")
    );
    assert_eq!(
      read_definition_field(&before_root, "schema"),
      read_definition_field(&after_root, "schema")
    );
    let Edn::Map(entries) = after_root.get_or_nil("entries") else {
      panic!("entries")
    };
    let Edn::Map(configs) = entries.get_or_nil(snapshot::DEFAULT_ENTRY_NAME) else {
      panic!("entries.default")
    };
    let Edn::Map(saved_slots) = configs.get_or_nil("type-slots") else {
      panic!("type slots")
    };
    assert_eq!(saved_slots.get_or_nil("dispatch-op"), Edn::Symbol("app.schema/Op".into()));
  }

  #[test]
  fn config_add_entry_defaults_to_dynamic_error_and_preserves_cloned_policy() {
    let source = r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn 'app.main/main!) (:reload-fn 'app.main/reload!)
      :modules $ []
  :files $ {}
    |app.main $ %{} :FileEntry
      :defs $ {}
        |main! $ %{} :CodeEntry (:schema $ quote $ Fn (-> Unit))
          :code $ quote (defn main! () &unit)
        |reload! $ %{} :CodeEntry (:schema $ quote $ Fn (-> Unit))
          :code $ quote (defn reload! () &unit)
      :ns $ %{} :CodeEntry (:code $ quote $ ns app.main)
"#;
    let temp_path = std::env::temp_dir().join(format!("calcit-add-entry-dynamic-default-{}.cirru", std::process::id()));
    fs::write(&temp_path, source).expect("write fixture");
    let path = temp_path.to_string_lossy();

    handle_add_entry(
      &ConfigAddEntryCommand {
        name: "fresh".to_owned(),
        from: None,
        mode: Some("native".to_owned()),
        target: None,
        init_fn: Some("app.main/main!".to_owned()),
        reload_fn: Some("app.main/reload!".to_owned()),
        description: Some("Fresh strict entry".to_owned()),
      },
      &path,
    )
    .expect("add fresh entry");

    handle_add_entry(
      &ConfigAddEntryCommand {
        name: "cloned".to_owned(),
        from: Some("default".to_owned()),
        mode: None,
        target: None,
        init_fn: None,
        reload_fn: None,
        description: None,
      },
      &path,
    )
    .expect("clone default entry");

    let saved = load_snapshot_for_display(&path).expect("reload snapshot");
    assert_eq!(
      saved.entries["fresh"].feature_policy.get("dynamic"),
      Some(&snapshot::FeaturePolicy::Error),
      "fresh entries must default to :dynamic :error"
    );
    assert_eq!(
      saved.entries["cloned"].feature_policy.get("dynamic"),
      None,
      "cloned entries must preserve the source entry policy"
    );

    fs::remove_file(temp_path).expect("remove fixture");
  }
}
