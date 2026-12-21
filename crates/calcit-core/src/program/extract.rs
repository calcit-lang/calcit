use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use cirru_parser::Cirru;

use crate::calcit::{self, Calcit, CalcitTypeAnnotation, DYNAMIC_TYPE};
use crate::data::cirru::code_to_calcit;
use crate::snapshot::{self, Snapshot};

use super::*;

/// Diagnostic code for retired `[]` list markers in `:require` / `:refer` rules.
pub const LEGACY_REQUIRE_LIST_ERROR: &str = "E_LEGACY_SYNTAX";

/// Parse one `:require` rule into its local bindings without printing warnings.
pub fn extract_import_rule(nodes: &Cirru) -> Result<Vec<ImportMapPair>, String> {
  match nodes {
    Cirru::Leaf(_) => Err(format!(
      "expected an import rule list, got {nodes}; expected `(namespace :as alias)`, `(namespace :refer (definition ...))`, or `(module :default alias)`"
    )),
    Cirru::List(rule_nodes) => {
      if rule_nodes.first().is_some_and(|head| head.eq_leaf(";")) {
        return Ok(vec![]);
      }
      if rule_nodes.first().is_some_and(|head| head.eq_leaf("[]")) {
        return Err(format!(
          "[{LEGACY_REQUIRE_LIST_ERROR}] legacy `[]` prefix in :require rule `{nodes}`; import rules are already syntax lists, write `respo.cursor :as cursor` or `respo.core :refer $ render! clear-cache!` without `[]`, or run `calcit <snapshot> edit format` to migrate"
        ));
      }
      let xs = rule_nodes.as_slice();
      if xs.len() != 3 {
        return Err(format!(
          "expected import rule to contain exactly 3 items, got {} in {nodes}; expected `(namespace :as alias)`, `(namespace :refer (definition ...))`, or `(module :default alias)`",
          xs.len()
        ));
      }
      match (&xs[0], &xs[1], &xs[2]) {
        (Cirru::Leaf(ns), x, Cirru::Leaf(alias)) if x.eq_leaf(":as") => Ok(vec![(
          (*alias.to_owned()).into(),
          Arc::new(ImportRule::NsAs((*ns.to_owned()).into())),
        )]),
        (Cirru::Leaf(ns), x, Cirru::Leaf(alias)) if x.eq_leaf(":default") => Ok(vec![(
          (*alias.to_owned()).into(),
          Arc::new(ImportRule::NsDefault((*ns.to_owned()).into())),
        )]),
        (Cirru::Leaf(ns), x, Cirru::List(ys)) if x.eq_leaf(":refer") => {
          let mut rules: Vec<(Arc<str>, Arc<ImportRule>)> = Vec::with_capacity(ys.len());
          for y in ys {
            match y {
              Cirru::Leaf(s) if &**s == "[]" => {
                return Err(format!(
                  "[{LEGACY_REQUIRE_LIST_ERROR}] legacy `[]` in :refer list of `{nodes}`; :refer names are already a syntax list, write `respo.core :refer $ render! clear-cache!` without `[]`, or run `calcit <snapshot> edit format` to migrate"
                ));
              }
              Cirru::Leaf(s) => rules.push((
                (*s.to_owned()).into(),
                Arc::new(ImportRule::NsReferDef((*ns.to_owned()).into(), (*s.to_owned()).into())),
              )),
              Cirru::List(_defs) => return Err(format!("invalid refer values, {y}")),
            }
          }
          Ok(rules)
        }
        (_, x, _) if x.eq_leaf(":as") => Err(format!("invalid `:as` import rule: {nodes}; namespace and alias must be symbols")),
        (_, x, _) if x.eq_leaf(":default") => Err(format!("invalid `:default` import rule: {nodes}; module and alias must be symbols")),
        (_, x, _) if x.eq_leaf(":refer") => Err(format!(
          "invalid `:refer` import rule: {nodes}; namespace must be a symbol and referred definitions must be a list"
        )),
        (_, Cirru::Leaf(kind), _) => Err(format!(
          "unknown import rule kind `{kind}` in {nodes}; expected `:as`, `:refer`, or `:default`"
        )),
        _ => Err(format!("invalid import rule: {nodes}; rule kind must be a symbol")),
      }
    }
  }
}

/// Validate import rules before they are persisted or loaded into a program.
/// Malformed rules and legacy `[]` markers return an error; duplicate bindings return advisory warnings.
pub fn validate_import_rules(rules: &[Cirru]) -> Result<Vec<String>, String> {
  let mut bindings: HashMap<Arc<str>, usize> = HashMap::new();
  let mut warnings = vec![];
  for (index, rule) in rules.iter().enumerate() {
    let imports = extract_import_rule(rule).map_err(|error| format!("import rule {}: {error}", index + 1))?;
    for (binding, _) in imports {
      if let Some(previous_index) = bindings.insert(binding.clone(), index) {
        if previous_index == index {
          warnings.push(format!(
            "duplicate import binding `{binding}` within rule {}; the later `:refer` entry takes precedence",
            index + 1
          ));
        } else {
          warnings.push(format!(
            "duplicate import binding `{binding}` in rules {} and {}; rule {} takes precedence",
            previous_index + 1,
            index + 1,
            index + 1
          ));
        }
      }
    }
  }
  Ok(warnings)
}

/// Parse source imports without activating definitions or evaluating code.
pub fn extract_import_map(nodes: &Cirru, ns_name: &str) -> Result<HashMap<Arc<str>, Arc<ImportRule>>, String> {
  extract_import_map_with_advisories(nodes, ns_name, true)
}

pub(super) fn extract_import_map_with_advisories(
  nodes: &Cirru,
  ns_name: &str,
  emit_advisories: bool,
) -> Result<HashMap<Arc<str>, Arc<ImportRule>>, String> {
  match nodes {
    Cirru::List(xs) => {
      if xs.first().is_some_and(|head| head.eq_leaf(":ns")) {
        return Err(format!(
          "legacy `:ns` in namespace '{ns_name}' is no longer supported; replace the namespace form with `ns {ns_name}` and preserve its `:require` rules"
        ));
      }
      if xs
        .iter()
        .skip(2)
        .any(|node| matches!(node, Cirru::List(items) if items.first().is_some_and(|head| head.eq_leaf(":require-macros"))))
      {
        return Err(format!(
          "legacy `:require-macros` in namespace '{ns_name}' is no longer supported; move macro imports into the ordinary `:require` clause, for example `foo.macros :refer $ macro-name` (macros and values now share import rules)"
        ));
      }

      match xs.as_slice() {
        [head, Cirru::Leaf(_declared_ns)] if head.eq_leaf("ns") => Ok(HashMap::new()),
        [head, Cirru::Leaf(_declared_ns), Cirru::List(require_nodes)] if head.eq_leaf("ns") => {
          if require_nodes.first().is_none_or(|node| !node.eq_leaf(":require")) {
            return Err(format!(
              "invalid ns clause in namespace '{ns_name}': expected `:require`, got {}",
              Cirru::List(require_nodes.clone())
            ));
          }

          let rules = &require_nodes[1..];
          let warnings = validate_import_rules(rules).map_err(|e| format!("in namespace '{ns_name}': {e}"))?;
          if emit_advisories {
            for warning in warnings {
              eprintln!("[Warn] in namespace '{ns_name}': {warning}");
            }
          }
          let mut import_map: HashMap<Arc<str>, Arc<ImportRule>> = HashMap::with_capacity(rules.len());
          for rule_node in rules {
            for (target, rule) in extract_import_rule(rule_node).map_err(|e| format!("in namespace '{ns_name}': {e}"))? {
              import_map.insert(target, rule);
            }
          }
          Ok(import_map)
        }
        _ => {
          let preview = cirru_parser::format(std::slice::from_ref(nodes), true.into()).unwrap_or_else(|_| format!("{nodes:?}"));
          let preview_short = if preview.chars().count() > 200 {
            format!("{}...", preview.chars().take(200).collect::<String>())
          } else {
            preview
          };
          Err(format!("invalid ns form in '{ns_name}':\n{preview_short}"))
        }
      }
    }
    Cirru::Leaf(_) => Err(format!(
      "invalid ns form in '{ns_name}': expected `(ns {ns_name})` with an optional `:require` clause, got {nodes}"
    )),
  }
}

pub(super) fn extract_file_data(file: &snapshot::FileInSnapShot, ns: Arc<str>) -> Result<ProgramFileData, String> {
  extract_file_data_with_advisories(file, ns, true)
}

pub(super) fn extract_file_data_with_advisories(
  file: &snapshot::FileInSnapShot,
  ns: Arc<str>,
  emit_advisories: bool,
) -> Result<ProgramFileData, String> {
  let import_map = extract_import_map_with_advisories(&file.ns.code, &ns, emit_advisories)?;
  let mut defs: HashMap<Arc<str>, ProgramDefEntry> = HashMap::with_capacity(file.defs.len());
  for (def, entry) in &file.defs {
    defs.insert(def.to_owned().into(), program_def_entry_from_code_entry(entry, &ns, def)?);
  }
  Ok(ProgramFileData { import_map, defs })
}

/// Build the runtime definition entry for one Snapshot `CodeEntry`.
///
/// Cold start and incremental reload of full `CodeEntry` records share this
/// conversion, so both paths carry the same schema, doc, examples, FFI and tags.
pub(super) fn program_def_entry_from_code_entry(entry: &snapshot::CodeEntry, ns: &str, def: &str) -> Result<ProgramDefEntry, String> {
  let code = code_to_calcit(&entry.code, ns, def, vec![])?;
  Ok(ProgramDefEntry {
    tags: entry.tags.clone(),
    code,
    schema: entry.schema.clone(),
    doc: Arc::from(entry.doc.as_str()),
    examples: entry.examples.clone(),
    ffi: entry.ffi.clone(),
  })
}

/// Build the runtime entry for one incremental definition change.
///
/// A full `CodeEntry` replaces code and metadata exactly like a cold start.
/// Legacy bare code only replaces code: it keeps `previous` metadata when the
/// definition is already loaded, otherwise it starts with empty metadata.
pub(super) fn program_def_entry_from_change(
  change: &snapshot::DefinitionChange,
  previous: Option<&ProgramDefEntry>,
  ns: &str,
  def: &str,
) -> Result<ProgramDefEntry, String> {
  match change {
    snapshot::DefinitionChange::Entry(entry) => program_def_entry_from_code_entry(entry, ns, def),
    snapshot::DefinitionChange::Code(code) => {
      let code = code_to_calcit(code, ns, def, vec![])?;
      Ok(match previous {
        Some(existing) => ProgramDefEntry { code, ..existing.clone() },
        None => ProgramDefEntry {
          tags: Default::default(),
          code,
          schema: DYNAMIC_TYPE.clone(),
          doc: Arc::from(""),
          examples: vec![],
          ffi: None,
        },
      })
    }
  }
}

/// Validates the active entry's `:type-slots` against the loaded definitions
/// and installs them, so checks and static analyses resolve slots alike.
pub fn configure_active_entry_type_slots(s: &Snapshot) -> Result<(), String> {
  let entry = s.active_entry()?;
  let entry_owner = format!("entries.{}", s.active_entry_name());
  for (slot, type_path) in &entry.type_slots {
    if matches!(type_path.as_str(), ":dynamic" | "dynamic") {
      continue;
    }
    let Some((ns, def)) = type_path.rsplit_once('/') else {
      return Err(format!(
        "{entry_owner}.type-slots.{slot}: expected a full `namespace/definition` type path, got `{type_path}`"
      ));
    };
    if !s.files.get(ns).is_some_and(|file| file.defs.contains_key(def)) {
      return Err(format!(
        "{entry_owner}.type-slots.{slot}: unknown type definition `{type_path}`; load its module and use a full `namespace/definition` path"
      ));
    }
  }
  calcit::configure_entry_type_slots(&entry.type_slots).map_err(|message| format!("{entry_owner}.type-slots: {message}"))
}

/// Validate against the assembled source graph, including simultaneous reload changes.
pub(super) fn validate_program_js_sources(program: &ProgramCodeData) -> Result<(), String> {
  use crate::js_ffi_source::{
    JsAbiPosition, ffi_external_union_target_matches, ffi_host_target_matches, ffi_host_type_path, is_core_js_ffi_opaque_type_in,
    validate_js_source_with,
  };
  let has_head = |code: &Calcit, expected: &str| matches!(code, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol {sym,..}) if sym.as_ref() == expected));
  fn external_union_matches_in_program(
    program: &ProgramCodeData,
    ns: &str,
    name: &str,
    target: crate::snapshot::SnapshotTarget,
    visited: &mut std::collections::HashSet<(String, String)>,
  ) -> bool {
    use crate::js_ffi_source::{ffi_external_union_target_matches, ffi_host_target_matches, ffi_host_type_path};
    let key = (ns.to_owned(), name.to_owned());
    if !visited.insert(key) {
      return true;
    }
    let Some(file) = program.get(ns) else { return false };
    let Some(host) = file.defs.get(name) else { return false };
    let Calcit::List(items) = &host.code else { return false };
    if !matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defunion")
      || !host.ffi.as_ref().is_some_and(|ffi| ffi_external_union_target_matches(ffi, target))
    {
      return false;
    }
    let has_def = |m_ns: &str, m_def: &str| program.get(m_ns).is_some_and(|f| f.defs.contains_key(m_def));
    for member in items.iter().skip(2) {
      let member_ann = match member {
        Calcit::Symbol { sym, .. } => CalcitTypeAnnotation::TypeRef(sym.to_owned(), Arc::new(vec![])),
        _ => continue,
      };
      let Some((m_ns, m_name)) = ffi_host_type_path(&member_ann, ns, &file.import_map, has_def) else {
        continue;
      };
      let Some(m_entry) = program.get(m_ns).and_then(|f| f.defs.get(m_name)) else {
        continue;
      };
      let is_trait = matches!(&m_entry.code, Calcit::List(mi) if matches!(mi.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "deftrait"));
      if is_trait {
        if !m_entry.ffi.as_ref().is_some_and(|ffi| ffi_host_target_matches(ffi, target)) {
          return false;
        }
      } else if matches!(&m_entry.code, Calcit::List(mi) if matches!(mi.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defunion"))
        && m_entry.ffi.as_ref().is_some_and(crate::snapshot::ffi_metadata_is_external_union)
        && !external_union_matches_in_program(program, m_ns, m_name, target, visited)
      {
        return false;
      }
    }
    true
  }
  let resolve = |value: &CalcitTypeAnnotation, target, position: JsAbiPosition, owner: &str, file: &ProgramFileData| {
    let has_def = |ns: &str, def: &str| program.get(ns).is_some_and(|f| f.defs.contains_key(def));
    if is_core_js_ffi_opaque_type_in(value, owner, &file.import_map, has_def) {
      return true;
    }
    let Some((ns, name)) = ffi_host_type_path(value, owner, &file.import_map, has_def) else {
      return false;
    };
    program.get(ns).and_then(|file| file.defs.get(name)).is_some_and(|host| {
      (has_head(&host.code, "deftrait") && host.ffi.as_ref().is_some_and(|ffi| ffi_host_target_matches(ffi, target)))
        || (position == JsAbiPosition::Input
          && has_head(&host.code, "defunion")
          && host.ffi.as_ref().is_some_and(|ffi| ffi_external_union_target_matches(ffi, target))
          && external_union_matches_in_program(program, ns, name, target, &mut std::collections::HashSet::new()))
    })
  };
  for (ns, file) in program {
    for (name, entry) in &file.defs {
      let Some(ffi) = &entry.ffi else { continue };
      if validate_js_source_with(ffi, &entry.schema, &|value, target, position| {
        resolve(value, target, position, ns, file)
      })
      .map_err(|error| format!("{ns}/{name}: {error}"))?
      .is_some()
        && !has_head(&entry.code, "defn")
      {
        return Err(format!("{ns}/{name}: `:ffi :js` requires a `defn` declaration"));
      }
    }
  }
  Ok(())
}

/// Return the pre-extracted `ProgramCodeData` for the bundled `calcit.core` snapshot,
/// parsed once per process and cached for fast cloning in tests and harnesses.
pub fn core_program_code_data() -> Result<&'static ProgramCodeData, String> {
  static CORE_PROGRAM_CODE: LazyLock<Result<ProgramCodeData, String>> = LazyLock::new(|| {
    let core = crate::core_snapshot()?;
    let mut xs: ProgramCodeData = HashMap::with_capacity(core.files.len());
    for (ns, file) in &core.files {
      let file_info = extract_file_data_with_advisories(file, ns.to_owned().into(), false)?;
      xs.insert(ns.to_owned().into(), file_info);
    }
    Ok(xs)
  });

  CORE_PROGRAM_CODE.as_ref().map_err(Clone::clone)
}

/// Extract program data for `s` while reusing the cached pre-extracted `calcit.core`
/// files instead of re-parsing bundled core definitions on every call.
///
/// Any namespace present in `s.files` (including an explicit override of a core
/// namespace) is extracted freshly from `s` and replaces the cached entry.
pub fn extract_program_data_with_core(s: &Snapshot, emit_advisories: bool) -> Result<ProgramCodeData, String> {
  calcit::clear_type_slots();

  let entry = s.active_entry()?;
  configure_active_entry_type_slots(s)?;
  configure_entry_feature_policy(&entry.feature_policy);
  configure_entry_target(entry.target);
  clear_included_files();

  let mut xs: ProgramCodeData = core_program_code_data()?.clone();
  xs.reserve(s.files.len());

  for (ns, file) in &s.files {
    let file_info = extract_file_data_with_advisories(file, ns.to_owned().into(), emit_advisories)?;
    xs.insert(ns.to_owned().into(), file_info);
  }

  validate_program_js_sources(&xs)?;
  impl_attach::attach_source_impls(&mut xs)?;
  register_program_def_ids(&xs);

  Ok(xs)
}

pub fn extract_program_data(s: &Snapshot) -> Result<ProgramCodeData, String> {
  extract_program_data_with_advisories(s, true)
}

/// Prepare a full analysis context without emitting advisories for unselected namespaces.
pub fn extract_program_data_silent(s: &Snapshot) -> Result<ProgramCodeData, String> {
  extract_program_data_with_advisories(s, false)
}

pub(super) fn extract_program_data_with_advisories(s: &Snapshot, emit_advisories: bool) -> Result<ProgramCodeData, String> {
  bump_compiled_program_invalidation_epoch();
  calcit::clear_type_slots();

  let entry = s.active_entry()?;
  configure_active_entry_type_slots(s)?;
  configure_entry_feature_policy(&entry.feature_policy);
  configure_entry_target(entry.target);
  clear_included_files();

  let mut xs: ProgramCodeData = HashMap::with_capacity(s.files.len());

  for (ns, file) in &s.files {
    let file_info = extract_file_data_with_advisories(file, ns.to_owned().into(), emit_advisories)?;
    xs.insert(ns.to_owned().into(), file_info);
  }

  validate_program_js_sources(&xs)?;
  impl_attach::attach_source_impls(&mut xs)?;
  register_program_def_ids(&xs);

  Ok(xs)
}
