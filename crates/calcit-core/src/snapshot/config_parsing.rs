use super::*;

impl TryFrom<Edn> for SnapshotEntry {
  type Error = String;
  fn try_from(data: Edn) -> Result<SnapshotEntry, String> {
    parse_snapshot_entry_with_context(data, "entry", true)
  }
}

pub(super) fn parse_snapshot_config_string_field(data: &EdnMapView, key: &str, owner: &str) -> Result<String, String> {
  let value = data.get(&Edn::tag(key)).ok_or_else(|| format!("{owner}: missing `:{key}` field"))?;

  let text: Arc<str> = value
    .to_owned()
    .try_into()
    .map_err(|e| format!("{owner}.{key}: {e}; got {}", format_edn_preview(value)))?;

  if key == "version" && (text.trim().is_empty() || text.as_ref() == "|") {
    return Err(format!(
      "{owner}.version cannot be empty; check the project `:version`; got {}",
      format_edn_preview(value)
    ));
  }

  Ok(text.to_string())
}

/// Entry functions identify Calcit definitions, not text values. Both strings
/// and symbols remain readable for compatibility, while writers use symbols.
pub(super) fn parse_snapshot_ns_def_field(data: &EdnMapView, key: &str, owner: &str) -> Result<String, String> {
  let value = data.get(&Edn::tag(key)).ok_or_else(|| format!("{owner}: missing `:{key}` field"))?;
  match value {
    Edn::Str(text) | Edn::Symbol(text) => Ok(text.to_string()),
    _ => Err(format!(
      "{owner}.{key}: expected a namespace/definition string or symbol; got {}",
      format_edn_preview(value)
    )),
  }
}

pub(super) fn parse_optional_snapshot_config_string_field(data: &EdnMapView, key: &str, owner: &str) -> Result<String, String> {
  match data.get(&Edn::tag(key)) {
    Some(_) => parse_snapshot_config_string_field(data, key, owner),
    None => Ok(String::new()),
  }
}

pub(super) fn parse_snapshot_run_mode(
  data: &EdnMapView,
  target: Option<SnapshotTarget>,
  owner: &str,
  require_mode: bool,
) -> Result<SnapshotRunMode, String> {
  let Some(value) = data.get(&Edn::tag("mode")) else {
    if let Some(target) = target {
      return Ok(target.default_run_mode());
    }
    return if require_mode {
      Err(format!("{owner}: missing `:mode` field; expected `:native` or `:js`"))
    } else {
      Ok(SnapshotRunMode::Native)
    };
  };
  let mode = match value {
    Edn::Tag(tag) => tag.ref_str(),
    Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':'),
    _ => {
      return Err(format!(
        "{owner}.mode: expected `:native` or `:js`, got {}",
        format_edn_preview(value)
      ));
    }
  };
  match mode {
    "native" => Ok(SnapshotRunMode::Native),
    "js" => Ok(SnapshotRunMode::Js),
    _ => Err(format!("{owner}.mode: expected `:native` or `:js`, got `{mode}`")),
  }
}

pub(super) fn parse_snapshot_entry_with_context(data: Edn, owner: &str, require_mode: bool) -> Result<SnapshotEntry, String> {
  let data = data
    .view_map()
    .map_err(|e| format!("{owner}: failed to parse entry map: {e}; got {}", format_edn_preview(&data)))?;

  let target = match data.get(&Edn::tag("target")) {
    Some(value) => Some(parse_snapshot_target(value, owner)?),
    None => None,
  };
  let mode = parse_snapshot_run_mode(&data, target, owner, require_mode)?;
  let init_fn = parse_snapshot_ns_def_field(&data, "init-fn", owner)?;
  let reload_fn = parse_snapshot_ns_def_field(&data, "reload-fn", owner)?;
  let description = parse_optional_snapshot_config_string_field(&data, "description", owner)?;

  let modules = match data.get(&Edn::tag("modules")) {
    Some(value) => from_edn(value.to_owned()).map_err(|e| format!("{owner}.modules: {e}; got {}", format_edn_preview(value)))?,
    None => Vec::new(),
  };

  let type_slots = match data.get(&Edn::tag("type-slots")) {
    Some(value) => parse_snapshot_type_slots(value, owner)?,
    None => HashMap::new(),
  };
  let feature_policy = match data.get(&Edn::tag("feature-policy")) {
    Some(value) => parse_snapshot_feature_policy(value, owner)?,
    None => HashMap::new(),
  };

  Ok(SnapshotEntry {
    mode,
    init_fn,
    reload_fn,
    description,
    modules,
    type_slots,
    feature_policy,
    target,
  })
}

pub(super) fn parse_snapshot_target(value: &Edn, owner: &str) -> Result<SnapshotTarget, String> {
  let target = match value {
    Edn::Tag(tag) => tag.ref_str(),
    Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':'),
    _ => {
      return Err(format!(
        "{owner}.target: expected :browser, :node, :native, or :wasm, got {}",
        format_edn_preview(value)
      ));
    }
  };
  match target {
    "browser" => Ok(SnapshotTarget::Browser),
    "node" => Ok(SnapshotTarget::Node),
    "native" => Ok(SnapshotTarget::Native),
    "wasm" => Ok(SnapshotTarget::Wasm),
    _ => Err(format!(
      "{owner}.target: expected :browser, :node, :native, or :wasm, got `{target}`"
    )),
  }
}

pub(super) fn parse_snapshot_feature_policy(data: &Edn, owner: &str) -> Result<HashMap<String, FeaturePolicy>, String> {
  let policies = data
    .view_map()
    .map_err(|e| format!("{owner}.feature-policy: expected a map: {e}; got {}", format_edn_preview(data)))?;
  let mut result = HashMap::with_capacity(policies.0.len());
  for (raw_feature, raw_policy) in policies.0.iter() {
    let feature = match raw_feature {
      Edn::Tag(tag) => tag.ref_str().to_owned(),
      Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':').to_owned(),
      _ => {
        return Err(format!(
          "{owner}.feature-policy: feature name must be a tag, string, or symbol; got {}",
          format_edn_preview(raw_feature)
        ));
      }
    };
    if feature.trim().is_empty() {
      return Err(format!("{owner}.feature-policy: feature name cannot be empty"));
    }
    let policy_name = match raw_policy {
      Edn::Tag(tag) => tag.ref_str(),
      Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':'),
      _ => {
        return Err(format!(
          "{owner}.feature-policy.{feature}: expected :allow, :warn, or :error; got {}",
          format_edn_preview(raw_policy)
        ));
      }
    };
    let policy = match policy_name {
      "allow" => FeaturePolicy::Allow,
      "warn" => FeaturePolicy::Warn,
      "error" => FeaturePolicy::Error,
      _ => {
        return Err(format!(
          "{owner}.feature-policy.{feature}: expected :allow, :warn, or :error, got `{policy_name}`"
        ));
      }
    };
    if result.insert(feature.clone(), policy).is_some() {
      return Err(format!("{owner}.feature-policy: duplicate feature `:{feature}`"));
    }
  }
  Ok(result)
}

pub(super) fn parse_snapshot_type_slots(data: &Edn, owner: &str) -> Result<HashMap<String, String>, String> {
  let slots = data
    .view_map()
    .map_err(|e| format!("{owner}.type-slots: expected a map: {e}; got {}", format_edn_preview(data)))?;
  let mut result = HashMap::with_capacity(slots.0.len());

  for (raw_slot, raw_type) in slots.0.iter() {
    let slot = match raw_slot {
      Edn::Tag(tag) => tag.ref_str().to_owned(),
      Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':').to_owned(),
      _ => {
        return Err(format!(
          "{owner}.type-slots: slot name must be a tag, string, or symbol; got {}",
          format_edn_preview(raw_slot)
        ));
      }
    };
    if slot.is_empty() {
      return Err(format!("{owner}.type-slots: slot name cannot be empty"));
    }

    let type_path = match raw_type {
      Edn::Str(text) | Edn::Symbol(text) if text.as_ref() == "Dynamic" => ":dynamic".to_owned(),
      Edn::Str(text) | Edn::Symbol(text) => text.to_string(),
      Edn::Tag(tag) if tag.ref_str() == "dynamic" => ":dynamic".to_owned(),
      _ => {
        return Err(format!(
          "{owner}.type-slots.{slot}: type must be a full `namespace/definition` symbol or `Dynamic`; got {}",
          format_edn_preview(raw_type)
        ));
      }
    };
    if result.insert(slot.clone(), type_path).is_some() {
      return Err(format!("{owner}.type-slots: duplicate slot name `:{slot}`"));
    }
  }

  Ok(result)
}

pub(super) fn parse_entries_with_context(data: &Edn, require_mode: bool) -> Result<HashMap<String, SnapshotEntry>, String> {
  let entries_map = data
    .view_map()
    .map_err(|e| format!("entries: failed to parse entries map: {e}; got {}", format_edn_preview(data)))?;

  let mut unknown_entries = Vec::new();
  if !require_mode {
    for (entry_key, entry_value) in &entries_map.0 {
      let entry_name: String = from_edn(entry_key.to_owned())
        .map_err(|e| format!("entries: failed to parse entry name: {e}; got {}", format_edn_preview(entry_key)))?;
      let owner = format!("entries.{entry_name}");
      let entry_map = entry_value
        .view_map()
        .map_err(|e| format!("{owner}: expected a map: {e}; got {}", format_edn_preview(entry_value)))?;
      let unknown = unknown_format_config_keys(&entry_map, &owner, SNAPSHOT_ENTRY_FIELDS)?;
      if !unknown.is_empty() {
        unknown_entries.push((entry_name, unknown));
      }
    }
    if !unknown_entries.is_empty() {
      unknown_entries.sort();
      let diagnostics = unknown_entries
        .iter()
        .map(|(entry, fields)| format!("entries.{entry}: unknown field {}", format_unknown_config_fields(fields)))
        .collect::<Vec<_>>()
        .join("; ");
      let flags = unknown_entries
        .iter()
        .flat_map(|(entry, fields)| fields.iter().map(move |field| format!("--drop-legacy-entry-field {entry}.{field}")))
        .collect::<Vec<_>>()
        .join(" ");
      return Err(format!(
        "{diagnostics}; review the values, then rerun `calcit <snapshot> edit format {flags}`"
      ));
    }
  }

  let mut entries = HashMap::with_capacity(entries_map.0.len());
  for (entry_key, entry_value) in entries_map.0.iter() {
    let entry_name: String = from_edn(entry_key.to_owned())
      .map_err(|e| format!("entries: failed to parse entry name: {e}; got {}", format_edn_preview(entry_key)))?;
    let owner = format!("entries.{entry_name}");
    let entry = parse_snapshot_entry_with_context(entry_value.to_owned(), &owner, require_mode)?;
    entries.insert(entry_name, entry);
  }

  Ok(entries)
}

pub(super) fn parse_verification_name(value: &Edn, owner: &str) -> Result<String, String> {
  let name = match value {
    Edn::Tag(tag) => tag.ref_str().to_owned(),
    Edn::Str(text) | Edn::Symbol(text) => text.trim_start_matches(':').to_owned(),
    _ => {
      return Err(format!(
        "{owner}: expected a tag, string, or symbol; got {}",
        format_edn_preview(value)
      ));
    }
  };
  if name.is_empty() {
    Err(format!("{owner}: name cannot be empty"))
  } else {
    Ok(name)
  }
}

pub(super) fn reject_unknown_verification_fields(map: &EdnMapView, owner: &str, allowed: &[&str]) -> Result<(), String> {
  for key in map.0.keys() {
    let name = parse_verification_name(key, owner)?;
    if !allowed.contains(&name.as_str()) {
      return Err(format!("{owner}: unknown field `:{name}`"));
    }
  }
  Ok(())
}

pub(super) fn parse_verification(data: &Edn, entries: &HashMap<String, SnapshotEntry>) -> Result<VerificationConfig, String> {
  if matches!(data, Edn::Nil) {
    return Ok(VerificationConfig::default());
  }
  let map = data
    .view_map()
    .map_err(|e| format!("verification: expected a map: {e}; got {}", format_edn_preview(data)))?;
  reject_unknown_verification_fields(
    &map,
    "verification",
    &["schema-version", "host-requirements", "external-gates", "profiles"],
  )?;
  let raw_version = map
    .get(&Edn::tag("schema-version"))
    .ok_or_else(|| "verification: missing `:schema-version` field".to_owned())?;
  let schema_version = match raw_version {
    Edn::Number(value) if *value == VERIFICATION_SCHEMA_VERSION as f64 => VERIFICATION_SCHEMA_VERSION,
    Edn::Number(value) => {
      return Err(format!(
        "verification.schema-version: unsupported version {value}; expected {VERIFICATION_SCHEMA_VERSION}"
      ));
    }
    _ => {
      return Err(format!(
        "verification.schema-version: expected number {VERIFICATION_SCHEMA_VERSION}; got {}",
        format_edn_preview(raw_version)
      ));
    }
  };
  let raw_profiles = map
    .get(&Edn::tag("profiles"))
    .ok_or_else(|| "verification: missing `:profiles` field".to_owned())?;
  let profiles_map = raw_profiles.view_map().map_err(|e| {
    format!(
      "verification.profiles: expected a map: {e}; got {}",
      format_edn_preview(raw_profiles)
    )
  })?;
  let mut host_requirements = HashMap::new();
  if let Some(raw_requirements) = map.get(&Edn::tag("host-requirements")) {
    let requirements = raw_requirements.view_map().map_err(|e| {
      format!(
        "verification.host-requirements: expected a map: {e}; got {}",
        format_edn_preview(raw_requirements)
      )
    })?;
    for (raw_tool, raw_requirement) in &requirements.0 {
      let tool = parse_verification_name(raw_tool, "verification.host-requirements")?;
      if !matches!(tool.as_str(), "node" | "yarn" | "rustc" | "caps") {
        return Err(format!(
          "verification.host-requirements: unsupported tool `{tool}`; expected node, yarn, rustc, or caps"
        ));
      }
      let requirement = match raw_requirement {
        Edn::Str(value) | Edn::Symbol(value) => value.to_string(),
        _ => {
          return Err(format!(
            "verification.host-requirements.{tool}: expected a version requirement string; got {}",
            format_edn_preview(raw_requirement)
          ));
        }
      };
      semver::VersionReq::parse(&requirement).map_err(|error| {
        format!("verification.host-requirements.{tool}: invalid semantic version requirement `{requirement}`: {error}")
      })?;
      if host_requirements.insert(tool.clone(), requirement).is_some() {
        return Err(format!("verification.host-requirements: duplicate tool `{tool}`"));
      }
    }
  }
  let mut external_gates = Vec::new();
  if let Some(raw_gates) = map.get(&Edn::tag("external-gates")) {
    let gates = raw_gates.view_list().map_err(|e| {
      format!(
        "verification.external-gates: expected a list: {e}; got {}",
        format_edn_preview(raw_gates)
      )
    })?;
    for raw_gate in &gates.0 {
      let gate = match raw_gate {
        Edn::Str(value) | Edn::Symbol(value) => value.to_string(),
        _ => {
          return Err(format!(
            "verification.external-gates: expected strings; got {}",
            format_edn_preview(raw_gate)
          ));
        }
      };
      if gate.trim().is_empty() {
        return Err("verification.external-gates: gate description cannot be empty".to_owned());
      }
      external_gates.push(gate);
    }
  }
  let mut profiles = HashMap::with_capacity(profiles_map.0.len());
  for (raw_name, raw_profile) in &profiles_map.0 {
    let name = parse_verification_name(raw_name, "verification.profiles")?;
    let owner = format!("verification.profiles.{name}");
    let profile_map = raw_profile
      .view_map()
      .map_err(|e| format!("{owner}: expected a map: {e}; got {}", format_edn_preview(raw_profile)))?;
    reject_unknown_verification_fields(&profile_map, &owner, &["entries", "checks", "on-failure"])?;
    let raw_entries = profile_map
      .get(&Edn::tag("entries"))
      .ok_or_else(|| format!("{owner}: missing `:entries` field"))?;
    let entry_list = raw_entries
      .view_list()
      .map_err(|e| format!("{owner}.entries: expected a list: {e}; got {}", format_edn_preview(raw_entries)))?;
    let mut selected_entries = Vec::with_capacity(entry_list.0.len());
    let mut seen_entries = HashSet::new();
    for raw_entry in &entry_list.0 {
      let entry = parse_verification_name(raw_entry, &format!("{owner}.entries"))?;
      if !entries.contains_key(&entry) {
        return Err(format!("{owner}.entries: unknown entry `{entry}`"));
      }
      if !seen_entries.insert(entry.clone()) {
        return Err(format!("{owner}.entries: duplicate entry `{entry}`"));
      }
      selected_entries.push(entry);
    }
    if selected_entries.is_empty() {
      return Err(format!("{owner}.entries: at least one entry is required"));
    }

    let raw_checks = profile_map
      .get(&Edn::tag("checks"))
      .ok_or_else(|| format!("{owner}: missing `:checks` field"))?;
    let check_list = raw_checks
      .view_list()
      .map_err(|e| format!("{owner}.checks: expected a list: {e}; got {}", format_edn_preview(raw_checks)))?;
    let mut checks = Vec::with_capacity(check_list.0.len());
    let mut seen_checks = HashSet::new();
    for raw_check in &check_list.0 {
      let check_name = parse_verification_name(raw_check, &format!("{owner}.checks"))?;
      let check = match check_name.as_str() {
        "strict" => VerificationCheckKind::Strict,
        "quality" => {
          return Err(format!(
            "{owner}.checks: `quality` was removed; replace it with `strict` and behavior tests"
          ));
        }
        "dynamic-methods" => {
          return Err(format!(
            "{owner}.checks: `dynamic-methods` was removed; replace it with `strict` and behavior tests; use `analyze weak-types --only dynamic-method` for a read-only migration report"
          ));
        }
        _ => return Err(format!("{owner}.checks: unknown check `{check_name}`; expected strict")),
      };
      if !seen_checks.insert(check) {
        return Err(format!("{owner}.checks: duplicate check `{check_name}`"));
      }
      checks.push(check);
    }
    if checks.is_empty() {
      return Err(format!("{owner}.checks: at least one check is required"));
    }

    let on_failure = match profile_map.get(&Edn::tag("on-failure")) {
      None => VerificationFailurePolicy::Stop,
      Some(raw_policy) => match parse_verification_name(raw_policy, &format!("{owner}.on-failure"))?.as_str() {
        "stop" => VerificationFailurePolicy::Stop,
        "continue" => VerificationFailurePolicy::Continue,
        policy => return Err(format!("{owner}.on-failure: unknown policy `{policy}`; expected stop or continue")),
      },
    };
    if profiles
      .insert(
        name.clone(),
        VerificationProfile {
          entries: selected_entries,
          checks,
          on_failure,
        },
      )
      .is_some()
    {
      return Err(format!("verification.profiles: duplicate profile `{name}`"));
    }
  }

  Ok(VerificationConfig {
    schema_version,
    host_requirements,
    external_gates,
    profiles,
  })
}

pub(super) fn legacy_snapshot_recovery_hint(path: &str) -> Option<String> {
  let snapshot_path = Path::new(path);
  let compact_path = snapshot_path.parent()?.join("compact.cirru");
  if snapshot_path.file_name()?.to_str()? == "calcit.cirru" && compact_path.is_file() {
    Some(format!(
      "A sibling `{}` exists. If it is the last runnable compact Snapshot, back up this `calcit.cirru`, copy `compact.cirru` over it, then run `calcit calcit.cirru edit format` before `calcit calcit.cirru --check-only`.",
      compact_path.display()
    ))
  } else {
    None
  }
}

/// Build migration guidance when `path` uses the retired snapshot filename.
pub fn retired_snapshot_migration_error(path: &Path) -> Option<String> {
  if path.file_name().and_then(|name| name.to_str()) != Some(crate::LEGACY_SNAPSHOT_FILE) {
    return None;
  }

  let canonical_path = path.with_file_name(crate::DEFAULT_SNAPSHOT_FILE);
  Some(format!(
    "Snapshot filename `{}` is retired. Copy or rename the last runnable snapshot to `{}`, then run `calcit {} edit format` and `calcit {} --check-only`. The published Calcit 0.13.48 release is the final release that accepts the old filename.",
    crate::LEGACY_SNAPSHOT_FILE,
    canonical_path.display(),
    canonical_path.display(),
    canonical_path.display()
  ))
}

/// Build migration guidance for the retired top-level `:configs` shape.
pub fn retired_snapshot_configs_error(path: &str) -> String {
  let path_arg = format!("'{}'", path.replace('\'', "'\"'\"'"));
  format!(
    "Top-level `:configs` is retired in Snapshot `{path}`. Run `calcit {path_arg} edit format` with the current Calcit to perform the isolated one-way migration, review the generated `:entries.default` with `calcit {path_arg} config show`, then retry `calcit {path_arg} --check-only`. Runtime loading remains strict outside `edit format`."
  )
}

/// Parse a Snapshot while preserving the source path in deserialization errors.
pub fn load_snapshot_data(data: &Edn, path: &str) -> Result<Snapshot, String> {
  if let Some(error) = retired_snapshot_migration_error(Path::new(path)) {
    return Err(error);
  }
  load_snapshot_data_inner(data, path, true, true).map_err(|error| {
    let mut message = format!("Failed to load Snapshot `{path}`: {error}");
    if let Some(hint) = legacy_snapshot_recovery_hint(path) {
      message.push_str("\nLegacy Snapshot recovery: ");
      message.push_str(&hint);
    }
    message
  })
}

/// Parse a Snapshot for source inspection and structured editing tools
/// (`query`, `edit`, `tree`, `cursor`, `fix`, `config`) without rejecting
/// legacy `Nil` / `:nil` type annotations at load time, so users and agents
/// can inspect and migrate legacy snapshots before running compilation checks.
pub fn load_snapshot_data_for_source_tools(data: &Edn, path: &str) -> Result<Snapshot, String> {
  if let Some(error) = retired_snapshot_migration_error(Path::new(path)) {
    return Err(error);
  }
  load_snapshot_data_inner(data, path, true, false).map_err(|error| {
    let mut message = format!("Failed to load Snapshot `{path}`: {error}");
    if let Some(hint) = legacy_snapshot_recovery_hint(path) {
      message.push_str("\nLegacy Snapshot recovery: ");
      message.push_str(&hint);
    }
    message
  })
}

/// Inspect canonical source for an explicit package/schema repair, not execution.
/// Existing macro contracts may need repair, but the selected schema must be
/// valid after its edit. Structural parsing and entry validation remain strict.
pub fn load_snapshot_data_for_metadata(data: &Edn, path: &str, edited_schema: Option<(&str, &str)>) -> Result<Snapshot, String> {
  if let Some(error) = retired_snapshot_migration_error(Path::new(path)) {
    return Err(error);
  }
  let snapshot = load_snapshot_data_inner(data, path, false, false)?;
  if let Some((namespace, definition)) = edited_schema {
    let entry = snapshot
      .files
      .get(namespace)
      .and_then(|file| file.defs.get(definition))
      .ok_or_else(|| format!("Definition '{namespace}/{definition}' not found"))?;
    validate_strict_macro_schema(entry, namespace, definition, path)?;
  }
  Ok(snapshot)
}

/// Parse a Snapshot for canonical formatting, including the constrained
/// direct-quote/configs shape used by early compact snapshots.
///
/// This is intentionally separate from [`load_snapshot_data`]: callers other
/// than `edit format` must not gain an implicit legacy runtime path.
pub fn load_snapshot_data_for_format(data: &Edn, path: &str) -> Result<(Snapshot, SnapshotFormatMigration), String> {
  if let Some(error) = retired_snapshot_migration_error(Path::new(path)) {
    return Err(error);
  }
  load_snapshot_data_for_format_inner(data, path).map_err(|error| format!("Failed to load Snapshot `{path}` for formatting: {error}"))
}

pub(super) fn load_snapshot_data_for_format_inner(data: &Edn, path: &str) -> Result<(Snapshot, SnapshotFormatMigration), String> {
  let data = data.view_map()?;
  let mut migration = SnapshotFormatMigration::default();
  let pkg: Arc<str> = data.get_or_nil("package").try_into()?;
  legacy_optional_type_error(&collect_raw_legacy_optional_hits(&data.get_or_nil("files")), path)?;
  legacy_any_type_error(&collect_raw_legacy_any_hits(&data.get_or_nil("files")), path)?;
  let mut files = parse_files_for_format_with_context(&data.get_or_nil("files"), &mut migration)?;

  // Direct-quote macros receive a conservative strict contract while they are
  // decoded. Existing modern entries remain subject to the ordinary strict
  // loader policy even when the same Snapshot also contains legacy quotes.
  validate_strict_macro_schemas(&files, path)?;

  let about = match data.get_or_nil("about") {
    Edn::Nil => None,
    value => {
      let s: Arc<str> = value.try_into()?;
      Some(s.to_string())
    }
  };
  let meta_ns = format!("{pkg}.$meta");
  files.insert(meta_ns.to_owned(), gen_meta_ns(&meta_ns, path));

  let legacy_configs = data.get(&Edn::tag("configs")).or_else(|| data.get(&Edn::str("configs")));
  let entries_value = data.get_or_nil("entries");
  let mut entries = if matches!(entries_value, Edn::Nil) {
    HashMap::new()
  } else {
    // Historical named entries shared the legacy configs' native default.
    // Only the isolated format loader restores it; modern entries stay strict.
    parse_entries_with_context(&entries_value, legacy_configs.is_none())?
  };
  let mut legacy_version = None;
  if let Some(configs) = legacy_configs {
    if entries.contains_key(DEFAULT_ENTRY_NAME) {
      return Err("legacy `:configs` conflicts with existing `:entries.default`; remove the ambiguity before formatting".to_owned());
    }
    let (entry, version) = parse_legacy_configs_for_format(configs)?;
    entries.insert(DEFAULT_ENTRY_NAME.to_owned(), entry);
    legacy_version = version;
    migration.legacy_configs = true;
  }

  if !entries.contains_key(DEFAULT_ENTRY_NAME) {
    return Err("Snapshot `:entries` must contain a `:default` entry".to_owned());
  }
  let version = match data.get(&Edn::tag("version")).or_else(|| data.get(&Edn::str("version"))) {
    Some(_) => parse_snapshot_config_string_field(&data, "version", "snapshot")?,
    None => legacy_version.unwrap_or_else(default_version),
  };
  let targets = parse_module_targets(&data.get_or_nil("targets"))?;
  let verification = parse_verification(&data.get_or_nil("verification"), &entries)?;

  Ok((
    Snapshot {
      package: pkg.to_string(),
      about,
      version,
      targets,
      entries,
      verification,
      files,
      active_entry: default_active_entry(),
    },
    migration,
  ))
}

pub(super) fn parse_module_targets(data: &Edn) -> Result<Vec<ModuleTarget>, String> {
  if matches!(data, Edn::Nil) {
    return Ok(Vec::new());
  }
  let list = data.view_list().map_err(|e| {
    format!(
      "snapshot `:targets`: expected a list of target tags: {e}; got {}",
      format_edn_preview(data)
    )
  })?;
  if list.is_empty() {
    return Err("snapshot `:targets`: list cannot be empty; omit `:targets` for unrestricted modules".to_owned());
  }
  let mut targets = Vec::with_capacity(list.len());
  for item in list.iter() {
    let tag = match item {
      Edn::Tag(tag) => tag.ref_str(),
      other => {
        return Err(format!(
          "snapshot `:targets`: expected target tag (one of {}), got {}",
          ModuleTarget::ALL_NAMES.join(", "),
          format_edn_preview(other)
        ));
      }
    };
    let parsed = ModuleTarget::parse(tag).ok_or_else(|| {
      format!(
        "snapshot `:targets`: unsupported target `:{tag}`; expected one of {}",
        ModuleTarget::ALL_NAMES.join(", ")
      )
    })?;
    if targets.contains(&parsed) {
      return Err(format!("snapshot `:targets`: duplicate target `:{tag}`"));
    }
    targets.push(parsed);
  }
  Ok(targets)
}

/// Fields a Snapshot entry may declare.
pub(super) const SNAPSHOT_ENTRY_FIELDS: &[&str] = &[
  "mode",
  "init-fn",
  "reload-fn",
  "description",
  "modules",
  "type-slots",
  "feature-policy",
  "target",
];

/// Remove explicitly named unknown legacy fields (`<entry>.<field>`) from `:entries`
/// before the isolated format loader runs. Each target must exist and must not be a
/// current entry field, so nothing is dropped implicitly. Returns each removed field
/// with a preview of its value for the migration report.
pub fn drop_legacy_entry_fields(data: &mut Edn, targets: &[String]) -> Result<Vec<(String, String)>, String> {
  let mut dropped = Vec::with_capacity(targets.len());
  if targets.is_empty() {
    return Ok(dropped);
  }
  let Edn::Map(root) = data else {
    return Err("Snapshot root must be a map".to_owned());
  };
  let entries = [Edn::tag("entries"), Edn::str("entries")]
    .into_iter()
    .find(|key| root.0.contains_key(key))
    .and_then(|key| root.0.get_mut(&key))
    .ok_or_else(|| "Snapshot has no `:entries` map to migrate".to_owned())?;
  let Edn::Map(entries) = entries else {
    return Err("Snapshot `:entries` must be a map".to_owned());
  };
  for target in targets {
    let (entry_name, field) = target
      .rsplit_once('.')
      .filter(|(entry, field)| !entry.is_empty() && !field.trim_start_matches(':').is_empty())
      .ok_or_else(|| {
        format!("`--drop-legacy-entry-field {target}` must be `<entry>.<field>` (split at the last dot; neither part may be empty)")
      })?;
    let field = field.trim_start_matches(':');
    if SNAPSHOT_ENTRY_FIELDS.contains(&field) {
      return Err(format!(
        "`--drop-legacy-entry-field {target}`: `:{field}` is a current entry field; edit it with `calcit config` instead"
      ));
    }
    let entry_key = [Edn::str(entry_name), Edn::tag(entry_name)]
      .into_iter()
      .find(|key| entries.0.contains_key(key))
      .ok_or_else(|| format!("`--drop-legacy-entry-field {target}`: entry `{entry_name}` does not exist"))?;
    let Some(Edn::Map(entry)) = entries.0.get_mut(&entry_key) else {
      return Err(format!("`--drop-legacy-entry-field {target}`: entry `{entry_name}` is not a map"));
    };
    let mut keys = entry
      .0
      .keys()
      .filter(|key| format_config_key_name(key) == Some(field))
      .cloned()
      .collect::<Vec<_>>();
    if keys.is_empty() {
      return Err(format!(
        "`--drop-legacy-entry-field {target}`: entry `{entry_name}` has no `:{field}` field"
      ));
    }
    // All aliases denote the explicitly reviewed field; report every removed value.
    keys.sort_by_key(format_edn_preview);
    for key in keys {
      let value = entry.0.remove(&key).expect("collected field key exists");
      dropped.push((format!("{entry_name}.{field}"), format_edn_preview(&value)));
    }
  }
  Ok(dropped)
}

/// Normalize field names identically for format validation and explicit removal.
pub(super) fn format_config_key_name(key: &Edn) -> Option<&str> {
  match key {
    Edn::Tag(tag) => Some(tag.ref_str()),
    Edn::Str(text) | Edn::Symbol(text) => Some(text.trim_start_matches(':')),
    _ => None,
  }
}

/// Collect unknown fields without stopping at the first named entry.
pub(super) fn unknown_format_config_keys(data: &EdnMapView, owner: &str, allowed: &[&str]) -> Result<Vec<String>, String> {
  let mut unknown = vec![];
  for key in data.0.keys() {
    let name = format_config_key_name(key).ok_or_else(|| {
      format!(
        "{owner}: field name must be a tag, string, or symbol; got {}",
        format_edn_preview(key)
      )
    })?;
    if !allowed.contains(&name) {
      unknown.push(name.to_owned());
    }
  }
  unknown.sort();
  unknown.dedup();
  Ok(unknown)
}

/// Render normalized field names in deterministic diagnostics.
pub(super) fn format_unknown_config_fields(fields: &[String]) -> String {
  fields.iter().map(|name| format!("`:{name}`")).collect::<Vec<_>>().join(", ")
}

pub(super) fn validate_format_config_keys(data: &EdnMapView, owner: &str, allowed: &[&str]) -> Result<(), String> {
  let unknown = unknown_format_config_keys(data, owner, allowed)?;
  if unknown.is_empty() {
    Ok(())
  } else {
    Err(format!(
      "{owner}: unknown field {}; migrate it explicitly before formatting",
      format_unknown_config_fields(&unknown)
    ))
  }
}

pub(super) fn parse_legacy_configs_for_format(data: &Edn) -> Result<(SnapshotEntry, Option<String>), String> {
  let configs = data
    .view_map()
    .map_err(|e| format!("legacy configs: expected a map: {e}; got {}", format_edn_preview(data)))?;
  validate_format_config_keys(&configs, "legacy configs", &["init-fn", "reload-fn", "modules", "version", "mode"])?;
  let entry = parse_snapshot_entry_with_context(data.to_owned(), "legacy configs", false)?;
  let version = match configs.get(&Edn::tag("version")).or_else(|| configs.get(&Edn::str("version"))) {
    Some(Edn::Nil) => None,
    Some(_) => Some(parse_snapshot_config_string_field(&configs, "version", "legacy configs")?),
    None => None,
  };
  Ok((entry, version))
}
