pub mod data;

pub mod builtins;
pub mod calcit;
pub mod call_stack;
pub mod codegen;
pub mod disk_cache;
pub mod ffi_boundary;
pub mod js_ffi_source;
pub mod perceus_rc;
pub mod program;
pub mod project_state;
pub mod runner;
pub mod snapshot;
pub mod test_support;
pub mod typed_ir;
pub mod typed_ir_eval;
pub mod typed_ir_lint;
pub mod typed_ir_opt;
pub mod util;
pub mod wasm;

#[cfg(not(target_arch = "wasm32"))]
pub use wasm::ffi_abi;
#[cfg(not(target_arch = "wasm32"))]
pub use wasm::ffi_async;
pub use wasm::ffi_interface_ir;
pub use wasm::host_bridge::{
  WASM_IMPORT_UNBOUND_ERROR, WasmImportHostBridge, WasmImportHostBridgeGuard, clear_wasm_import_host_bridge,
  has_wasm_import_host_bridge, register_wasm_import_host_bridge,
};

use calcit::{CalcitErrKind, LocatedWarning};
use call_stack::CallStackList;
use cirru_edn::Edn;
use md5::{Digest, Md5};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use calcit::{
  Calcit, CalcitErr, CalcitFnTypeAnnotation, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, OpenTypeFamily, ProcArity,
  ProcTypeSignature, SyntaxTypeSignature,
};

use crate::util::string::strip_shebang;

pub const DEFAULT_SNAPSHOT_FILE: &str = "calcit.cirru";
pub const LEGACY_SNAPSHOT_FILE: &str = "compact.cirru";
/// Environment variable overriding the global `caps` module cache directory
/// (defaults to `$XDG_CONFIG_HOME/calcit/module-caches/` or `~/.config/calcit/module-caches/`).
pub const MODULE_CACHE_DIR_ENV: &str = "CALCIT_MODULE_CACHE";
const VERSION_STORE_METADATA: &str = "metadata.txt";
static QUIET_TOOL_OUTPUT: AtomicBool = AtomicBool::new(false);
static VERBOSE_TOOL_OUTPUT: AtomicBool = AtomicBool::new(false);

pub fn set_quiet_tool_output(v: bool) {
  QUIET_TOOL_OUTPUT.store(v, Ordering::Relaxed);
}

pub fn quiet_tool_output() -> bool {
  QUIET_TOOL_OUTPUT.load(Ordering::Relaxed)
}

pub fn set_verbose_tool_output(v: bool) {
  VERBOSE_TOOL_OUTPUT.store(v, Ordering::Relaxed);
}

pub fn verbose_tool_output() -> bool {
  VERBOSE_TOOL_OUTPUT.load(Ordering::Relaxed) && !quiet_tool_output()
}

/// Read the package version from the module manifest, which owns versions for
/// both project roots and installed modules. Old modules without a manifest may
/// still use their Snapshot compatibility version.
pub fn module_manifest_version(root: &Path) -> Result<Option<String>, String> {
  let deps_path = root.join("deps.cirru");
  if !deps_path.exists() {
    return Ok(None);
  }
  let content = fs::read_to_string(&deps_path).map_err(|error| format!("Failed to read {}: {error}", deps_path.display()))?;
  let data = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse {}: {error}", deps_path.display()))?;
  let deps = data
    .view_map()
    .map_err(|error| format!("Invalid dependency manifest {}: {error}", deps_path.display()))?;
  match deps.get_or_nil("version") {
    Edn::Str(version) if version.trim().is_empty() || version.as_ref() == "|" => Ok(None),
    Edn::Str(version) => Ok(Some(version.to_string())),
    Edn::Nil => Ok(None),
    value => Err(format!(
      "Invalid :version in {}: expected a string, got {value}",
      deps_path.display()
    )),
  }
}

fn dependency_spec_to_module_path(spec: &str, deps_path: &Path, section: &str) -> Result<String, String> {
  let trimmed = spec.trim().trim_end_matches('/');
  let repo = trimmed.rsplit('/').next().unwrap_or(trimmed);
  let repo = repo.strip_suffix(".git").unwrap_or(repo);
  if repo.is_empty() || repo == "." || repo == ".." {
    return Err(format!(
      "Invalid dependency key `{spec}` in {} :{section}: cannot derive module directory name",
      deps_path.display()
    ));
  }
  Ok(format!("{repo}/"))
}

fn collect_deps_section_modules(
  deps: &cirru_edn::EdnMapView,
  section: &str,
  deps_path: &Path,
  out: &mut std::collections::BTreeSet<String>,
) -> Result<(), String> {
  match deps.get_or_nil(section) {
    Edn::Nil => Ok(()),
    Edn::Map(entries) => {
      for key in entries.0.keys() {
        let Edn::Str(spec) = key else {
          return Err(format!(
            "Invalid dependency key in {} :{section}: expected a string, got {key}",
            deps_path.display()
          ));
        };
        out.insert(dependency_spec_to_module_path(spec, deps_path, section)?);
      }
      Ok(())
    }
    value => Err(format!(
      "Invalid :{section} in {}: expected a map, got {value}",
      deps_path.display()
    )),
  }
}

/// Read auto-mounted `<repo>/` module paths from a sibling `deps.cirru` manifest.
///
/// Always includes `:dependencies`; includes `:dev-dependencies` only when
/// `include_dev` is `true` (e.g., `calcit test` or `--include-tests`).
/// Returns a deterministic sorted list, or an empty list when no `deps.cirru`
/// exists beside the snapshot.
pub fn read_deps_module_paths(root: &Path, include_dev: bool) -> Result<Vec<String>, String> {
  let deps_path = root.join("deps.cirru");
  if !deps_path.exists() {
    return Ok(Vec::new());
  }
  let content = fs::read_to_string(&deps_path).map_err(|error| format!("Failed to read {}: {error}", deps_path.display()))?;
  let data = cirru_edn::parse(&content).map_err(|error| format!("Failed to parse {}: {error}", deps_path.display()))?;
  let deps = data
    .view_map()
    .map_err(|error| format!("Invalid dependency manifest {}: {error}", deps_path.display()))?;
  let mut modules = std::collections::BTreeSet::new();
  collect_deps_section_modules(&deps, "dependencies", &deps_path, &mut modules)?;
  if include_dev {
    collect_deps_section_modules(&deps, "dev-dependencies", &deps_path, &mut modules)?;
  }
  Ok(modules.into_iter().collect())
}

fn lexical_normalize_path(path: &Path) -> PathBuf {
  use std::path::Component;
  let mut normalized = PathBuf::new();
  for component in path.components() {
    match component {
      Component::CurDir => {}
      Component::ParentDir => {
        if matches!(normalized.components().next_back(), Some(Component::Normal(_))) {
          normalized.pop();
        } else if !normalized.is_absolute() {
          normalized.push(component.as_os_str());
        }
      }
      other => normalized.push(other.as_os_str()),
    }
  }
  normalized
}

fn normalized_module_snapshot_identity(module_path: &str, base_dir: &Path, module_folder: &Path) -> PathBuf {
  let (_, resolved, _) = resolve_module_snapshot_path(module_path, base_dir, module_folder);
  if let Ok(canon) = fs::canonicalize(&resolved) {
    return canon;
  }
  if let Some(parent) = resolved.parent()
    && let Some(file_name) = resolved.file_name()
    && let Ok(canon_parent) = fs::canonicalize(parent)
  {
    return canon_parent.join(file_name);
  }
  let absolute = if resolved.is_absolute() {
    resolved
  } else if let Ok(cwd) = std::env::current_dir() {
    cwd.join(resolved)
  } else {
    resolved
  };
  lexical_normalize_path(&absolute)
}

/// Resolve the effective module list for a snapshot entry by preserving all
/// explicit `:modules` entries in declared order first and appending
/// auto-derived `<repo>/` entries from sibling `deps.cirru` in deterministic
/// lexicographical order, deduplicated by canonical resolved snapshot path.
pub fn resolve_effective_module_paths(
  explicit_modules: &[String],
  base_dir: &Path,
  module_folder: &Path,
  include_dev: bool,
) -> Result<Vec<String>, String> {
  let mut seen = HashSet::new();
  let mut effective = Vec::with_capacity(explicit_modules.len());
  for module_path in explicit_modules {
    let identity = normalized_module_snapshot_identity(module_path, base_dir, module_folder);
    if seen.insert(identity) {
      effective.push(module_path.clone());
    }
  }
  for auto_module in read_deps_module_paths(base_dir, include_dev)? {
    let identity = normalized_module_snapshot_identity(&auto_module, base_dir, module_folder);
    if seen.insert(identity) {
      effective.push(auto_module);
    }
  }
  Ok(effective)
}

/// Resolve the union of effective module paths across all entries of a snapshot,
/// keeping the active entry's explicit modules first, followed by other entries
/// in sorted entry-name order, then sibling `deps.cirru` modules in sorted order,
/// deduplicated by canonical resolved snapshot path.
pub fn resolve_all_entries_effective_module_paths(
  snapshot: &snapshot::Snapshot,
  base_dir: &Path,
  module_folder: &Path,
  include_dev: bool,
) -> Result<Vec<String>, String> {
  let mut explicit = Vec::new();
  if let Ok(active) = snapshot.active_entry() {
    explicit.extend(active.modules.iter().cloned());
  }
  let mut entry_names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
  entry_names.sort();
  for name in entry_names {
    if name == snapshot.active_entry_name() {
      continue;
    }
    if let Some(entry) = snapshot.entries.get(&name) {
      explicit.extend(entry.modules.iter().cloned());
    }
  }
  resolve_effective_module_paths(&explicit, base_dir, module_folder, include_dev)
}

/// Prune redundant external `:modules` entries from every entry in `snapshot`
/// that resolve to the same canonical module snapshot path as an auto-mounted
/// `:dependencies` entry in a sibling `deps.cirru`.
///
/// Only `:dependencies` (never `:dev-dependencies`) are considered redundant,
/// so non-test entries never lose explicitly declared dev modules.
/// Local `./*.cirru` files, explicit absolute paths, custom sub-entries (e.g.
/// `foo/sub.cirru`), and any module not covered by `:dependencies` are
/// preserved in their original order.
/// Fails closed (returns `0` without pruning) when sibling `deps.cirru` is
/// absent or cannot be parsed.
pub fn prune_redundant_deps_modules(snapshot: &mut snapshot::Snapshot, base_dir: &Path, module_folder: &Path) -> usize {
  let Ok(deps_modules) = read_deps_module_paths(base_dir, false) else {
    return 0;
  };
  if deps_modules.is_empty() {
    return 0;
  }
  let deps_identities: HashSet<PathBuf> = deps_modules
    .iter()
    .map(|module_path| normalized_module_snapshot_identity(module_path, base_dir, module_folder))
    .collect();

  let mut pruned = 0usize;
  for entry in snapshot.entries.values_mut() {
    let before = entry.modules.len();
    entry.modules.retain(|module_path| {
      if module_path.starts_with("./") || Path::new(module_path).is_absolute() || is_versioned_module_coord(module_path) {
        return true;
      }
      let identity = normalized_module_snapshot_identity(module_path, base_dir, module_folder);
      !deps_identities.contains(&identity)
    });
    pruned += before - entry.modules.len();
  }
  pruned
}

#[cfg(test)]
mod module_manifest_version_tests {
  use super::module_manifest_version;
  use std::fs;

  #[test]
  fn reads_version_from_deps_instead_of_snapshot_compatibility_value() {
    let root = tempfile::tempdir().expect("temporary module root");
    assert_eq!(module_manifest_version(root.path()).unwrap(), None);
    fs::write(root.path().join("deps.cirru"), "{} (:version |0.22.0-alpha.1)\n").unwrap();
    assert_eq!(module_manifest_version(root.path()).unwrap().as_deref(), Some("0.22.0-alpha.1"));
  }

  #[test]
  fn rejects_invalid_manifest_version() {
    let root = tempfile::tempdir().expect("temporary module root");
    fs::write(root.path().join("deps.cirru"), "{} (:version 42)\n").unwrap();
    assert!(module_manifest_version(root.path()).unwrap_err().contains("expected a string"));
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CoreSnapshotLoadOptions {
  pub include_docs: bool,
  pub include_examples: bool,
  pub include_tests: bool,
}

impl CoreSnapshotLoadOptions {
  pub const fn runtime_only() -> Self {
    Self {
      include_docs: false,
      include_examples: false,
      include_tests: false,
    }
  }

  pub const fn with_docs() -> Self {
    Self {
      include_docs: true,
      include_examples: false,
      include_tests: false,
    }
  }

  pub const fn with_tests() -> Self {
    Self {
      include_docs: false,
      include_examples: false,
      include_tests: true,
    }
  }

  pub const fn full() -> Self {
    Self {
      include_docs: true,
      include_examples: true,
      include_tests: true,
    }
  }

  const fn needs_meta(self) -> bool {
    self.include_docs || self.include_examples || self.include_tests
  }
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawCoreTestEntry {
  name: String,
  code: cirru_parser::Cirru,
  #[serde(default)]
  tags: Vec<String>,
  #[serde(default, rename = "expect-trap")]
  expect_trap: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawCoreDefMeta {
  #[serde(default)]
  doc: String,
  #[serde(default)]
  examples: Vec<cirru_parser::Cirru>,
  #[serde(default)]
  tests: Vec<RawCoreTestEntry>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawCoreFileMeta {
  #[serde(default)]
  ns_doc: String,
  #[serde(default)]
  defs: HashMap<String, RawCoreDefMeta>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawCoreSnapshotMeta {
  files: HashMap<String, RawCoreFileMeta>,
}

#[derive(Debug, Clone)]
struct CoreDefMeta {
  doc: String,
  examples: Vec<cirru_parser::Cirru>,
  tests: Vec<snapshot::TestEntry>,
}

#[derive(Debug, Clone)]
struct CoreFileMeta {
  ns_doc: String,
  defs: HashMap<String, CoreDefMeta>,
}

#[derive(Debug, Clone)]
struct CoreSnapshotMeta {
  files: HashMap<String, CoreFileMeta>,
}

const CORE_RUNTIME_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/calcit-core-runtime.rmp"));
const CORE_META_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/calcit-core-meta.rmp"));

pub(crate) fn core_runtime_snapshot() -> Result<&'static snapshot::Snapshot, String> {
  static CORE_RUNTIME_SNAPSHOT: std::sync::LazyLock<Result<snapshot::Snapshot, String>> = std::sync::LazyLock::new(|| {
    let mut snapshot = snapshot::decode_binary_snapshot(CORE_RUNTIME_BYTES).map_err(|e| {
      eprintln!("\n{e}");
      "Failed to deserialize core runtime snapshot".to_string()
    })?;
    let path = "calcit-internal://calcit-core.cirru";
    let meta_ns = format!("{}.$meta", snapshot.package);
    let meta_file = snapshot::gen_meta_ns(&meta_ns, path);
    snapshot.files.insert(meta_ns, meta_file);
    Ok(snapshot)
  });

  CORE_RUNTIME_SNAPSHOT.as_ref().map_err(Clone::clone)
}

fn core_snapshot_meta() -> Result<&'static CoreSnapshotMeta, String> {
  static CORE_META: std::sync::LazyLock<Result<CoreSnapshotMeta, String>> = std::sync::LazyLock::new(|| {
    let raw: RawCoreSnapshotMeta = rmp_serde::from_slice(CORE_META_BYTES).map_err(|e| {
      eprintln!("\n{e}");
      "Failed to deserialize core snapshot metadata".to_string()
    })?;
    let mut files = HashMap::with_capacity(raw.files.len());
    for (file_name, raw_file) in raw.files {
      let mut defs = HashMap::with_capacity(raw_file.defs.len());
      for (def_name, raw_def) in raw_file.defs {
        let owner = format!("{file_name}/{def_name}");
        let tests = raw_def
          .tests
          .into_iter()
          .map(|test| snapshot::TestEntry {
            name: test.name,
            code: test.code,
            tags: test
              .tags
              .into_iter()
              .map(|tag| cirru_edn::EdnTag::new(tag.trim_start_matches(':')))
              .collect(),
            expect_trap: test.expect_trap,
          })
          .collect::<Vec<_>>();
        snapshot::validate_test_names(tests.iter().map(|test| test.name.as_str()), &owner)?;
        defs.insert(
          def_name,
          CoreDefMeta {
            doc: raw_def.doc,
            examples: raw_def.examples,
            tests,
          },
        );
      }
      files.insert(
        file_name,
        CoreFileMeta {
          ns_doc: raw_file.ns_doc,
          defs,
        },
      );
    }
    Ok(CoreSnapshotMeta { files })
  });

  CORE_META.as_ref().map_err(Clone::clone)
}

pub(crate) fn lookup_bundled_core_def_doc(ns: &str, def: &str) -> Option<String> {
  let meta = core_snapshot_meta().ok()?;
  let doc = &meta.files.get(ns)?.defs.get(def)?.doc;
  (!doc.is_empty()).then(|| doc.clone())
}

pub(crate) fn lookup_bundled_core_def_examples(ns: &str, def: &str) -> Option<Vec<cirru_parser::Cirru>> {
  let meta = core_snapshot_meta().ok()?;
  let examples = &meta.files.get(ns)?.defs.get(def)?.examples;
  (!examples.is_empty()).then(|| examples.clone())
}

fn build_core_snapshot_with_options(opts: CoreSnapshotLoadOptions) -> Result<snapshot::Snapshot, String> {
  let mut snapshot = core_runtime_snapshot()?.clone();
  if !opts.needs_meta() {
    return Ok(snapshot);
  }
  let meta = core_snapshot_meta()?;
  for (file_name, meta_file) in &meta.files {
    let Some(file) = snapshot.files.get_mut(file_name) else {
      continue;
    };
    if opts.include_docs {
      file.ns.doc.clone_from(&meta_file.ns_doc);
    }
    for (def_name, meta_def) in &meta_file.defs {
      let Some(entry) = file.defs.get_mut(def_name) else {
        continue;
      };
      if opts.include_docs {
        entry.doc.clone_from(&meta_def.doc);
      }
      if opts.include_examples {
        entry.examples.clone_from(&meta_def.examples);
      }
      if opts.include_tests {
        entry.tests.clone_from(&meta_def.tests);
      }
    }
  }
  Ok(snapshot)
}

pub fn core_snapshot_with_options(opts: CoreSnapshotLoadOptions) -> Result<snapshot::Snapshot, String> {
  if opts == CoreSnapshotLoadOptions::full() {
    return core_snapshot().cloned();
  }
  build_core_snapshot_with_options(opts)
}

pub fn core_snapshot() -> Result<&'static snapshot::Snapshot, String> {
  static CORE_SNAPSHOT: std::sync::LazyLock<Result<snapshot::Snapshot, String>> =
    std::sync::LazyLock::new(|| build_core_snapshot_with_options(CoreSnapshotLoadOptions::full()));

  CORE_SNAPSHOT.as_ref().map_err(Clone::clone)
}

pub fn load_core_snapshot() -> Result<snapshot::Snapshot, String> {
  core_snapshot().cloned()
}

pub fn core_snapshot_revision() -> String {
  static CORE_REVISION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut hasher = Md5::new();
    hasher.update(CORE_RUNTIME_BYTES);
    hasher.update(CORE_META_BYTES);
    format!("md5:{}", hex::encode(hasher.finalize()))
  });

  CORE_REVISION.clone()
}

#[cfg(test)]
mod core_snapshot_tests {
  use super::*;

  #[test]
  fn optional_proc_schemas_preserve_argument_types_and_arity() {
    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let core = &snapshot.files["calcit.core"];
    let qualify = |annotation: &Arc<CalcitTypeAnnotation>| {
      calcit::type_refs::map_type_references(annotation.clone(), &|name, args| {
        let name = if core.defs.contains_key(name.as_ref()) {
          Arc::from(format!("{}/{name}", calcit::CORE_NS))
        } else {
          name.clone()
        };
        Arc::new(CalcitTypeAnnotation::TypeRef(name, args))
      })
    };
    for (proc, required) in [(CalcitProc::Trim, 1), (CalcitProc::FormatCirru, 1), (CalcitProc::GenerateId, 0)] {
      let schema = core.defs[proc.as_ref()].schema.as_function().expect("callable core schema");
      let runtime = proc.get_type_signature().expect("runtime signature");
      let expected_args: Vec<_> = schema.arg_types.iter().map(qualify).collect();
      assert_eq!(expected_args, runtime.arg_types, "{proc}");
      assert_eq!(qualify(&schema.return_type), runtime.return_type, "{proc}");
      assert!(schema.rest_type.is_none(), "{proc}");
      assert_eq!(
        proc.arity(),
        Some(calcit::ProcArity {
          min: required,
          max: Some(2)
        }),
        "{proc}"
      );
    }
  }

  #[test]
  fn generated_struct_name_schema_matches_runtime_signature() {
    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let entry = &snapshot.files["calcit.core"].defs["&struct:get-name"];
    let CalcitTypeAnnotation::Fn(schema) = entry.schema.as_ref() else {
      panic!("struct name query should retain its callable schema");
    };
    let runtime = CalcitProc::NativeStructGetName.get_type_signature().expect("runtime signature");
    assert_eq!(
      schema.arg_types, runtime.arg_types,
      "query parameters must match the actual Proc contract"
    );
    assert_eq!(
      schema.return_type, runtime.return_type,
      "query return type must match the actual Proc contract"
    );
  }

  #[test]
  fn generated_core_snapshot_preserves_generic_function_schemas() {
    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let map_entry = snapshot
      .files
      .get("calcit.core")
      .and_then(|file| file.defs.get("map"))
      .expect("calcit.core/map should exist");
    let CalcitTypeAnnotation::Fn(signature) = map_entry.schema.as_ref() else {
      panic!("calcit.core/map should retain its function schema");
    };

    assert_eq!(signature.generics.as_ref(), &[Arc::from("C"), Arc::from("B")]);
    assert_eq!(signature.where_bounds.len(), 1);
    assert_eq!(signature.where_bounds[0].name.as_ref(), "C");
    assert_eq!(signature.where_bounds[0].traits.len(), 1);
    assert_eq!(signature.where_bounds[0].traits[0].name.ref_str(), "Mappable");

    let Some(nested_mapper) = signature.arg_types.get(1) else {
      panic!("calcit.core/map should retain its mapper argument");
    };
    let CalcitTypeAnnotation::Fn(mapper_signature) = nested_mapper.as_ref() else {
      panic!("calcit.core/map mapper argument should retain its nested function schema");
    };
    assert!(
      matches!(
        mapper_signature.arg_types.as_slice(),
        [arg] if matches!(
          arg.as_ref(),
          CalcitTypeAnnotation::AssocType(base, assoc, args)
            if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "C")
              && assoc.ref_str() == "Item"
              && args.is_empty()
        )
      ),
      "calcit.core/map callback should take C::Item, got {:?}",
      mapper_signature.arg_types
    );
    assert!(matches!(mapper_signature.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "B"));
    assert!(
      matches!(
        signature.return_type.as_ref(),
        CalcitTypeAnnotation::AssocType(base, assoc, args)
          if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "C")
            && assoc.ref_str() == "Mapped"
            && matches!(args.as_slice(), [arg] if matches!(arg.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "B"))
      ),
      "calcit.core/map return should project C::Mapped<B>, got {:?}",
      signature.return_type
    );
  }

  #[test]
  fn generated_core_snapshot_proc_schemas_agree_with_proc_kind_arguments() {
    use strum::IntoEnumIterator;

    // Kinds that both sides can state concretely. Element types, type variables and rest markers
    // are refinements or arity metadata and are not compared here.
    fn concrete_kind(t: &CalcitTypeAnnotation) -> Option<String> {
      match t {
        CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::TraitDef(_)
        | CalcitTypeAnnotation::ImplDef(_)
        | CalcitTypeAnnotation::OpenFamily(_) => Some(format!("{t:?}")),
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => Some("List".to_owned()),
        CalcitTypeAnnotation::Map(..) => Some("Map".to_owned()),
        CalcitTypeAnnotation::Set(_) => Some("Set".to_owned()),
        _ => None,
      }
    }

    // A schema contradicts the proc when both name different kinds, when it puts a type variable
    // where the proc requires a concrete kind (e.g. swapped arguments), or when it names a scalar
    // kind where the proc accepts or returns any value. Collection procs may take Dynamic while
    // their schema documents the list contract, so collections are compared only against collections.
    fn contradiction(expected: &CalcitTypeAnnotation, shown: &CalcitTypeAnnotation) -> Option<String> {
      if let (Some(expected_kind), CalcitTypeAnnotation::TypeVar(name)) = (concrete_kind(expected), shown) {
        return Some(format!("proc {expected_kind}, schema '{name}"));
      }
      let shown_kind = concrete_kind(shown)?;
      let shown_is_collection = matches!(
        shown,
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(..) | CalcitTypeAnnotation::Set(_)
      );
      match (expected, concrete_kind(expected)) {
        (CalcitTypeAnnotation::Dynamic, _) if !shown_is_collection => Some(format!("proc Dynamic, schema {shown_kind}")),
        (_, Some(expected_kind)) if expected_kind != shown_kind => Some(format!("proc {expected_kind}, schema {shown_kind}")),
        _ => None,
      }
    }

    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let core = snapshot.files.get("calcit.core").expect("calcit.core should exist");
    let mut mismatches = vec![];
    for proc in calcit::CalcitProc::iter() {
      let Some(signature) = proc.get_type_signature() else {
        continue;
      };
      let Some(CalcitTypeAnnotation::Fn(schema)) = core.defs.get(proc.as_ref()).map(|entry| entry.schema.as_ref()) else {
        continue;
      };
      for (idx, (expected, shown)) in signature.arg_types.iter().zip(schema.arg_types.iter()).enumerate() {
        if let Some(detail) = contradiction(expected, shown) {
          mismatches.push(format!("{} arg {idx}: {detail}", proc.as_ref()));
        }
      }
      if let Some(detail) = contradiction(&signature.return_type, &schema.return_type) {
        mismatches.push(format!("{} return: {detail}", proc.as_ref()));
      }
    }
    assert!(
      mismatches.is_empty(),
      "core :schema must not contradict the checked proc signature: {mismatches:?}"
    );
  }

  #[test]
  fn buffer_list_snapshot_schema_matches_runtime() {
    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let proc = calcit::CalcitProc::NativeBufListToList;
    let entry = &snapshot.files["calcit.core"].defs[proc.as_ref()];
    let schema = entry.schema.as_function().expect("buffer-list snapshot is callable");
    let runtime = proc.get_type_signature().expect("buffer-list runtime signature");
    assert_eq!(schema.arg_types, runtime.arg_types);
    assert!(schema.rest_type.is_none());
    assert_eq!(schema.return_type, runtime.return_type);
  }

  #[test]
  fn generated_core_snapshot_preserves_strict_macro_schemas() {
    let snapshot = load_core_snapshot().expect("load generated core snapshot");
    let let_entry = snapshot
      .files
      .get("calcit.core")
      .and_then(|file| file.defs.get("let"))
      .expect("calcit.core/let should exist");
    let CalcitTypeAnnotation::Macro(signature) = let_entry.schema.as_ref() else {
      panic!("calcit.core/let should retain its strict macro schema");
    };

    assert!(signature.is_strict());
    assert_eq!(signature.required_inputs.len(), 1);
    assert!(signature.optional_inputs.is_empty());
    assert!(signature.rest_input.is_some());
    assert!(signature.capabilities.is_empty());
  }

  #[test]
  fn core_snapshot_split_load_options_preserve_code_and_selective_metadata() {
    let runtime = core_snapshot_with_options(CoreSnapshotLoadOptions::runtime_only()).expect("load runtime-only core snapshot");
    let with_docs = core_snapshot_with_options(CoreSnapshotLoadOptions::with_docs()).expect("load core snapshot with docs");
    let with_tests = core_snapshot_with_options(CoreSnapshotLoadOptions::with_tests()).expect("load core snapshot with tests");
    let full = core_snapshot_with_options(CoreSnapshotLoadOptions::full()).expect("load full core snapshot");

    assert_eq!(full, load_core_snapshot().expect("load_core_snapshot matches full"));
    assert_eq!(runtime.files.len(), full.files.len());

    let mut saw_doc = false;
    let mut saw_example = false;
    let mut saw_test = false;

    for (ns, full_file) in &full.files {
      let rt_file = runtime.files.get(ns).expect("runtime snapshot contains namespace");
      let docs_file = with_docs.files.get(ns).expect("docs snapshot contains namespace");
      let tests_file = with_tests.files.get(ns).expect("tests snapshot contains namespace");

      assert!(rt_file.ns.doc.is_empty(), "runtime-only ns doc should be empty for {ns}");
      assert_eq!(rt_file.ns.code, full_file.ns.code, "runtime-only ns code should match for {ns}");
      assert_eq!(docs_file.ns.doc, full_file.ns.doc, "with_docs ns doc should match for {ns}");
      assert!(tests_file.ns.doc.is_empty(), "with_tests ns doc should be empty for {ns}");

      assert_eq!(rt_file.defs.len(), full_file.defs.len(), "def count should match for {ns}");
      for (def_name, full_def) in &full_file.defs {
        let rt_def = rt_file.defs.get(def_name).expect("runtime snapshot contains def");
        let docs_def = docs_file.defs.get(def_name).expect("docs snapshot contains def");
        let tests_def = tests_file.defs.get(def_name).expect("tests snapshot contains def");

        assert!(rt_def.doc.is_empty(), "runtime-only doc should be empty for {ns}/{def_name}");
        assert!(
          rt_def.examples.is_empty(),
          "runtime-only examples should be empty for {ns}/{def_name}"
        );
        assert!(rt_def.tests.is_empty(), "runtime-only tests should be empty for {ns}/{def_name}");

        assert_eq!(rt_def.code, full_def.code, "code should match for {ns}/{def_name}");
        assert_eq!(rt_def.schema, full_def.schema, "schema should match for {ns}/{def_name}");
        assert_eq!(rt_def.ffi, full_def.ffi, "ffi should match for {ns}/{def_name}");
        assert_eq!(rt_def.tags, full_def.tags, "tags should match for {ns}/{def_name}");

        assert_eq!(docs_def.doc, full_def.doc, "with_docs doc should match for {ns}/{def_name}");
        assert!(
          docs_def.examples.is_empty(),
          "with_docs examples should be empty for {ns}/{def_name}"
        );
        assert!(docs_def.tests.is_empty(), "with_docs tests should be empty for {ns}/{def_name}");

        assert!(tests_def.doc.is_empty(), "with_tests doc should be empty for {ns}/{def_name}");
        assert!(
          tests_def.examples.is_empty(),
          "with_tests examples should be empty for {ns}/{def_name}"
        );
        assert_eq!(tests_def.tests, full_def.tests, "with_tests tests should match for {ns}/{def_name}");

        saw_doc |= !full_def.doc.is_empty();
        saw_example |= !full_def.examples.is_empty();
        saw_test |= !full_def.tests.is_empty();
      }
    }

    assert!(saw_doc, "full core snapshot should include non-empty docs");
    assert!(saw_example, "full core snapshot should include non-empty examples");
    assert!(saw_test, "full core snapshot should include non-empty tests");
  }
}

#[derive(Clone, Debug)]
pub struct ProgramEntries {
  pub init_fn: Arc<str>,
  pub init_ns: Arc<str>,
  pub init_def: Arc<str>,
  pub reload_fn: Arc<str>,
  pub reload_ns: Arc<str>,
  pub reload_def: Arc<str>,
}

pub fn run_program(init_ns: Arc<str>, init_def: Arc<str>, params: &[Calcit]) -> Result<Calcit, CalcitErr> {
  run_program_with_docs(init_ns, init_def, params)
}

/// Reject retired Snapshot inputs without silently resolving them as aliases.
///
/// A missing canonical path still checks for a sibling `compact.cirru` solely
/// to report the actionable migration error instead of a generic not-found
/// message. The retired path is never returned to a caller for loading.
pub fn validate_snapshot_path(path: &Path) -> Result<(), String> {
  if let Some(error) = snapshot::retired_snapshot_migration_error(path) {
    return Err(error);
  }
  if !path.exists() && path.file_name().and_then(|name| name.to_str()) == Some(DEFAULT_SNAPSHOT_FILE) {
    let retired_path = path.with_file_name(LEGACY_SNAPSHOT_FILE);
    if retired_path.is_file()
      && let Some(error) = snapshot::retired_snapshot_migration_error(&retired_path)
    {
      return Err(error);
    }
  }
  Ok(())
}

fn module_path_candidates(path: &str) -> Vec<String> {
  if path.ends_with('/') {
    vec![format!("{path}{DEFAULT_SNAPSHOT_FILE}")]
  } else {
    vec![path.to_string()]
  }
}

fn materialize_module_path(file_path: &str, base_dir: &Path, module_folder: &Path) -> PathBuf {
  if file_path.starts_with("./") {
    base_dir.join(file_path)
  } else if Path::new(file_path).is_absolute() {
    Path::new(file_path).to_owned()
  } else {
    module_folder.join(file_path)
  }
}

/// The module view installed for the project that owns a snapshot.
///
/// `caps` materializes this directory with links into its immutable global store. Runtime
/// module loading must use this view rather than reaching into the store directly, so every
/// project uses the revisions it resolved.
pub fn project_module_folder(base_dir: &Path) -> PathBuf {
  base_dir.join(".calcit/modules")
}

fn module_candidate_display_path(file_path: &str, fullpath: &Path, module_folder: &Path) -> String {
  if file_path.starts_with("./") {
    file_path.to_string()
  } else if Path::new(file_path).is_absolute() {
    if let Ok(stripped) = fullpath.strip_prefix(module_folder) {
      format!("<mods>/{}", stripped.display())
    } else {
      file_path.to_string()
    }
  } else {
    format!("<mods>/{file_path}")
  }
}

/// Parsed versioned module coordinate (`<owner>/<repo>@<ref>` or `<owner>/<repo>@<ref>/<subfile>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedModuleCoord {
  pub owner: String,
  pub repo: String,
  pub reference: String,
  pub subfile: String,
}

/// Returns `true` when `path` uses versioned cache coordinate syntax (`<owner>/<repo>@<ref>...`).
///
/// Explicit relative paths (`./...`) and absolute paths are never treated as coordinates.
pub fn is_versioned_module_coord(path: &str) -> bool {
  !path.starts_with("./") && !Path::new(path).is_absolute() && path.contains('@')
}

fn validate_coord_segment(segment: &str, label: &str, full_path: &str) -> Result<(), String> {
  if segment.is_empty()
    || segment == "."
    || segment == ".."
    || segment.contains("..")
    || segment.contains('\\')
    || segment.contains('\0')
    || segment.chars().any(char::is_whitespace)
  {
    return Err(format!(
      "Invalid versioned module coordinate '{full_path}': invalid {label} segment '{segment}'"
    ));
  }
  Ok(())
}

fn validate_coord_subfile(subfile: &str, full_path: &str) -> Result<(), String> {
  use std::path::Component;
  if subfile.contains('\\') || subfile.contains('\0') || subfile.starts_with('/') || subfile.contains("//") {
    return Err(format!(
      "Invalid versioned module coordinate '{full_path}': invalid subfile path '{subfile}'"
    ));
  }
  let mut has_component = false;
  for component in Path::new(subfile).components() {
    match component {
      Component::Normal(_) => has_component = true,
      _ => {
        return Err(format!(
          "Invalid versioned module coordinate '{full_path}': path traversal or non-relative subfile '{subfile}' is not allowed"
        ));
      }
    }
  }
  if !has_component {
    return Err(format!(
      "Invalid versioned module coordinate '{full_path}': invalid subfile path '{subfile}'"
    ));
  }
  Ok(())
}

/// Parse `<owner>/<repo>@<ref>` or `<owner>/<repo>@<ref>/<subfile>` into a validated coordinate.
pub fn parse_versioned_module_coord(path: &str) -> Result<VersionedModuleCoord, String> {
  let Some((repo_part, ref_and_sub)) = path.split_once('@') else {
    return Err(format!(
      "Invalid versioned module coordinate '{path}': expected '<owner>/<repo>@<ref>' or '<owner>/<repo>@<ref>/<subfile>'"
    ));
  };
  let Some((owner, repo)) = repo_part.split_once('/') else {
    return Err(format!(
      "Invalid versioned module coordinate '{path}': expected '<owner>/<repo>@<ref>'"
    ));
  };
  if repo.contains('/') {
    return Err(format!(
      "Invalid versioned module coordinate '{path}': repository must be '<owner>/<repo>'"
    ));
  }
  validate_coord_segment(owner, "owner", path)?;
  validate_coord_segment(repo, "repo", path)?;

  let (reference, subfile) = match ref_and_sub.split_once('/') {
    Some((reference, sub)) => {
      if reference.contains('@') {
        return Err(format!(
          "Invalid versioned module coordinate '{path}': unexpected '@' in ref '{reference}'"
        ));
      }
      validate_coord_segment(reference, "ref", path)?;
      let subfile = if sub.is_empty() {
        DEFAULT_SNAPSHOT_FILE.to_owned()
      } else {
        validate_coord_subfile(sub, path)?;
        sub.to_owned()
      };
      (reference, subfile)
    }
    None => {
      if ref_and_sub.contains('@') {
        return Err(format!(
          "Invalid versioned module coordinate '{path}': unexpected '@' in ref '{ref_and_sub}'"
        ));
      }
      validate_coord_segment(ref_and_sub, "ref", path)?;
      (ref_and_sub, DEFAULT_SNAPSHOT_FILE.to_owned())
    }
  };

  Ok(VersionedModuleCoord {
    owner: owner.to_owned(),
    repo: repo.to_owned(),
    reference: reference.to_owned(),
    subfile,
  })
}

/// Return the ordered list of global `caps` module cache roots to search.
///
/// When `CALCIT_MODULE_CACHE` is set and non-empty, it is the sole cache root
/// (isolated from the user's home directory). Otherwise, `$XDG_CONFIG_HOME/calcit/module-caches`
/// (if set) and `~/.config/calcit/module-caches` are checked in order.
pub fn module_cache_roots() -> Vec<PathBuf> {
  if let Ok(raw) = std::env::var(MODULE_CACHE_DIR_ENV) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
      return vec![PathBuf::from(trimmed)];
    }
  }
  let mut roots = Vec::new();
  if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
    let trimmed = xdg.trim();
    if !trimmed.is_empty() {
      roots.push(PathBuf::from(trimmed).join("calcit").join("module-caches"));
    }
  }
  let home = std::env::var_os("HOME")
    .filter(|v| !v.is_empty())
    .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()));
  if let Some(home) = home {
    let home_cache = PathBuf::from(home).join(".config").join("calcit").join("module-caches");
    if !roots.contains(&home_cache) {
      roots.push(home_cache);
    }
  }
  roots
}

fn is_full_git_commit_sha(reference: &str) -> bool {
  reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

fn store_metadata_value<'a>(content: &'a str, key: &str) -> Option<&'a str> {
  content
    .lines()
    .find_map(|line| line.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()))
}

fn find_cached_module_source(cache_root: &Path, coord: &VersionedModuleCoord) -> Option<PathBuf> {
  let repo_dir = cache_root.join("git").join(&coord.owner).join(&coord.repo);
  if !repo_dir.is_dir() {
    return None;
  }

  if is_full_git_commit_sha(&coord.reference) {
    let source_dir = repo_dir.join(coord.reference.to_ascii_lowercase()).join("source");
    if source_dir.is_dir() {
      return Some(source_dir);
    }
  }

  let entries = fs::read_dir(&repo_dir).ok()?;
  let mut matches: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
  for entry in entries.flatten() {
    let rev_dir = entry.path();
    let source_dir = rev_dir.join("source");
    if !source_dir.is_dir() {
      continue;
    }
    let metadata_path = rev_dir.join(VERSION_STORE_METADATA);
    let Ok(content) = fs::read_to_string(&metadata_path) else {
      continue;
    };
    if store_metadata_value(&content, "reference") == Some(coord.reference.as_str()) {
      let modified = fs::metadata(&rev_dir)
        .and_then(|meta| meta.modified())
        .unwrap_or(std::time::UNIX_EPOCH);
      matches.push((modified, source_dir));
    }
  }

  matches
    .into_iter()
    .max_by(|(t1, p1), (t2, p2)| t1.cmp(t2).then_with(|| p1.cmp(p2)))
    .map(|(_, source_dir)| source_dir)
}

fn resolve_versioned_module_coord(path: &str) -> Result<(String, PathBuf, String), String> {
  let roots = module_cache_roots();
  resolve_versioned_module_coord_in_roots(path, &roots)
}

fn resolve_versioned_module_coord_in_roots(path: &str, roots: &[PathBuf]) -> Result<(String, PathBuf, String), String> {
  let coord = parse_versioned_module_coord(path)?;
  for cache_root in roots {
    if let Some(source_dir) = find_cached_module_source(cache_root, &coord) {
      let snapshot_path = source_dir.join(&coord.subfile);
      let display_path = format!("<cache>/{}/{}@{}/{}", coord.owner, coord.repo, coord.reference, coord.subfile);
      return Ok((path.to_owned(), snapshot_path, display_path));
    }
  }

  let cache_display = roots
    .first()
    .map(|p| p.display().to_string())
    .unwrap_or_else(|| "~/.config/calcit/module-caches".to_owned());
  Err(format!(
    "Module `{}/{}@{}` is not present in the global module cache ('{cache_display}'). Run `caps download {}/{}@{}` (or `caps` in a project) to cache it.",
    coord.owner, coord.repo, coord.reference, coord.owner, coord.repo, coord.reference
  ))
}

fn read_deps_versioned_specs(root: &Path) -> HashMap<String, String> {
  let deps_path = root.join("deps.cirru");
  let Ok(content) = fs::read_to_string(&deps_path) else {
    return HashMap::new();
  };
  let Ok(data) = cirru_edn::parse(&content) else {
    return HashMap::new();
  };
  let Ok(deps) = data.view_map() else {
    return HashMap::new();
  };
  let Edn::Map(entries) = deps.get_or_nil("dependencies") else {
    return HashMap::new();
  };
  let mut specs = HashMap::new();
  for (key, value) in &entries.0 {
    let (Edn::Str(repo_spec), Edn::Str(reference)) = (key, value) else {
      continue;
    };
    let trimmed_repo = repo_spec.trim().trim_end_matches('/');
    let trimmed_repo = trimmed_repo.strip_suffix(".git").unwrap_or(trimmed_repo);
    let trimmed_ref = reference.trim();
    if trimmed_ref.is_empty() || trimmed_ref == "|" {
      continue;
    }
    let Some((owner, repo)) = trimmed_repo.split_once('/') else {
      continue;
    };
    if repo.contains('/') || owner.is_empty() || repo.is_empty() {
      continue;
    }
    specs.insert(repo.to_owned(), format!("{owner}/{repo}@{trimmed_ref}"));
  }
  specs
}

fn resolve_transitive_dependency_spec(
  dependency: &str,
  deps_specs: &HashMap<String, String>,
  base_dir: &Path,
  module_folder: &Path,
) -> String {
  if dependency.starts_with("./") || Path::new(dependency).is_absolute() || is_versioned_module_coord(dependency) {
    return dependency.to_owned();
  }
  if resolve_module_snapshot_candidates(dependency, base_dir, module_folder)
    .iter()
    .any(|(_, fullpath, _)| fullpath.exists())
  {
    return dependency.to_owned();
  }
  let (repo_name, rest) = match dependency.split_once('/') {
    Some((name, rest)) => (name, rest),
    None => (dependency, ""),
  };
  if let Some(coord) = deps_specs.get(repo_name) {
    if rest.is_empty() || rest == DEFAULT_SNAPSHOT_FILE {
      return coord.clone();
    }
    return format!("{coord}/{rest}");
  }
  dependency.to_owned()
}

pub fn resolve_module_snapshot_candidates(path: &str, base_dir: &Path, module_folder: &Path) -> Vec<(String, PathBuf, String)> {
  if is_versioned_module_coord(path) {
    return resolve_versioned_module_coord(path).into_iter().collect();
  }

  let candidates = module_path_candidates(path);
  let mut items = candidates
    .iter()
    .map(|candidate| {
      let fullpath = materialize_module_path(candidate, base_dir, module_folder);
      let display_path = module_candidate_display_path(candidate, &fullpath, module_folder);
      (candidate.clone(), fullpath, display_path)
    })
    .collect::<Vec<_>>();

  if !items.iter().any(|(_, fullpath, _)| fullpath.exists())
    && let Some((file_path, fullpath, display_path)) = items.first().cloned()
  {
    return vec![(file_path, fullpath, display_path)];
  }

  items.retain(|(_, fullpath, _)| fullpath.exists());
  items
}

pub fn resolve_module_snapshot_path(path: &str, base_dir: &Path, module_folder: &Path) -> (String, PathBuf, String) {
  resolve_module_snapshot_candidates(path, base_dir, module_folder)
    .into_iter()
    .next()
    .unwrap_or_else(|| {
      if is_versioned_module_coord(path) {
        return (path.to_string(), PathBuf::from(path), path.to_string());
      }
      let fullpath = materialize_module_path(path, base_dir, module_folder);
      let display_path = module_candidate_display_path(path, &fullpath, module_folder);
      (path.to_string(), fullpath, display_path)
    })
}

pub fn run_program_with_docs(init_ns: Arc<str>, init_def: Arc<str>, params: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let check_warnings = RefCell::new(LocatedWarning::default_list());

  match runner::preprocess::ensure_ns_def_compiled(&init_ns, &init_def, &check_warnings, &CallStackList::default()) {
    Ok(()) => {}
    Err(failure) => {
      eprintln!("\nfailed preprocessing, {failure}");
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return CalcitErr::err_str(failure.kind, headline);
    }
  };

  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    return Err(CalcitErr {
      kind: CalcitErrKind::Unexpected,
      msg: format!("Found {} errors, runner blocked", warnings.len()),
      code: None,
      warnings: Box::new(warnings.to_owned()),
      stack: CallStackList::default(),
      location: None,
      hint: None,
      provenance: Box::default(),
    });
  }

  if let typed_ir_eval::NativeTypedIrAttempt::Executed(result) = typed_ir_eval::try_run_native_typed_ir(&init_ns, &init_def, params) {
    return match result {
      Ok(v) => Ok(v),
      Err(failure) => {
        call_stack::display_stack_with_docs(&failure.msg, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
        Err(failure)
      }
    };
  }

  match runner::evaluate_symbol_from_program(&init_def, &init_ns, None, &CallStackList::default()) {
    Ok(entry) => match entry {
      Calcit::Fn { info, .. } => {
        let result = runner::run_fn(params, &info, &CallStackList::default());
        match result {
          Ok(v) => Ok(v),
          Err(failure) => {
            call_stack::display_stack_with_docs(&failure.msg, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
            Err(failure)
          }
        }
      }
      _ => CalcitErr::err_str(CalcitErrKind::Type, format!("expected function entry, got: {entry}")),
    },
    Err(failure) => {
      call_stack::display_stack_with_docs(&failure.msg, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      Err(failure)
    }
  }
}

/// Run an already-compiled zero-or-more argument entry without printing stack docs on runtime errors.
/// Used by host-level `:expect-trap` tests where a runtime `CalcitErr` is the expected outcome.
pub fn run_compiled_program(init_ns: Arc<str>, init_def: Arc<str>, params: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if let typed_ir_eval::NativeTypedIrAttempt::Executed(result) = typed_ir_eval::try_run_native_typed_ir(&init_ns, &init_def, params) {
    return result;
  }
  match runner::evaluate_symbol_from_program(&init_def, &init_ns, None, &CallStackList::default()) {
    Ok(entry) => match entry {
      Calcit::Fn { info, .. } => runner::run_fn(params, &info, &CallStackList::default()),
      _ => CalcitErr::err_str(CalcitErrKind::Type, format!("expected function entry, got: {entry}")),
    },
    Err(failure) => Err(failure),
  }
}

pub fn load_module(path: &str, base_dir: &Path, module_folder: &Path) -> Result<snapshot::Snapshot, String> {
  load_module_with_sources(path, base_dir, module_folder).map(|loaded| loaded.snapshot)
}

pub struct LoadedModuleSnapshot {
  pub snapshot: snapshot::Snapshot,
  pub source_paths: HashSet<PathBuf>,
  pub module_resolutions: HashMap<String, PathBuf>,
  pub namespace_sources: HashMap<String, JsNamespaceSource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsNamespaceSource {
  pub module: String,
  pub version: String,
  pub root: PathBuf,
}

/// Load a module and report every Snapshot file and request resolution visited through its transitive module graph.
pub fn load_module_with_sources(path: &str, base_dir: &Path, module_folder: &Path) -> Result<LoadedModuleSnapshot, String> {
  if let Some((cached, display_paths)) = disk_cache::load_cached_module_snapshot(path, base_dir, module_folder) {
    if verbose_tool_output() {
      for display_path in display_paths {
        println!("loading: {display_path}");
      }
    }
    return Ok(cached);
  }

  let mut loaded = HashSet::new();
  let mut resolutions = HashMap::new();
  let mut namespace_sources = HashMap::new();
  let mut source_hashes = std::collections::BTreeMap::new();
  let mut display_paths = Vec::new();
  let snapshot = load_module_recursive(
    path,
    base_dir,
    module_folder,
    &mut loaded,
    &mut resolutions,
    &mut namespace_sources,
    &mut source_hashes,
    &mut display_paths,
  )?;
  let result = LoadedModuleSnapshot {
    snapshot,
    source_paths: loaded,
    module_resolutions: resolutions,
    namespace_sources,
  };
  disk_cache::store_cached_module_snapshot(path, base_dir, module_folder, &result, source_hashes, display_paths);
  Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn load_module_recursive(
  path: &str,
  base_dir: &Path,
  module_folder: &Path,
  loaded: &mut HashSet<PathBuf>,
  resolutions: &mut HashMap<String, PathBuf>,
  namespace_sources: &mut HashMap<String, JsNamespaceSource>,
  source_hashes: &mut std::collections::BTreeMap<String, String>,
  display_paths: &mut Vec<String>,
) -> Result<snapshot::Snapshot, String> {
  let is_versioned = is_versioned_module_coord(path);
  let candidates = if is_versioned {
    vec![resolve_versioned_module_coord(path)?]
  } else {
    resolve_module_snapshot_candidates(path, base_dir, module_folder)
  };
  let mut last_error: Option<String> = None;

  if let Some((_, canonical_path, _)) = candidates.first()
    && !canonical_path.exists()
    && canonical_path.file_name().and_then(|name| name.to_str()) == Some(DEFAULT_SNAPSHOT_FILE)
  {
    let retired_path = canonical_path.with_file_name(LEGACY_SNAPSHOT_FILE);
    if retired_path.is_file()
      && let Some(error) = snapshot::retired_snapshot_migration_error(&retired_path)
    {
      return Err(format!("Failed to load snapshot '{}': {error}", retired_path.display()));
    }
  }

  for (_, fullpath, display_path) in candidates {
    resolutions.insert(path.to_owned(), fullpath.clone());
    if loaded.contains(&fullpath) {
      return Ok(snapshot::Snapshot {
        package: String::new(),
        about: None,
        version: String::new(),
        targets: Vec::new(),
        entries: HashMap::new(),
        verification: snapshot::VerificationConfig::default(),
        files: HashMap::new(),
        active_entry: snapshot::DEFAULT_ENTRY_NAME.to_owned(),
      });
    }
    let mut content = match fs::read_to_string(&fullpath) {
      Ok(content) => content,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound && is_versioned => {
        last_error = Some(format!(
          "Failed to read {} ({e}). Cached module `{path}` does not contain the requested snapshot file.",
          fullpath.display()
        ));
        continue;
      }
      Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.starts_with("./") && !Path::new(path).is_absolute() => {
        last_error = Some(format!(
          "Failed to read {} ({e}). Module `{path}` is not materialized under '{}'; run `caps` to materialize `.calcit/modules/`.",
          fullpath.display(),
          module_folder.display()
        ));
        continue;
      }
      Err(e) => {
        last_error = Some(format!("Failed to read {}: {e}", fullpath.display()));
        continue;
      }
    };

    let raw_hash = disk_cache::md5_hex(content.as_bytes());
    strip_shebang(&mut content);
    let data = match cirru_edn::parse(&content) {
      Ok(data) => data,
      Err(e) => {
        last_error = Some(format!("Failed to parse file '{}': {e}", fullpath.display()));
        continue;
      }
    };

    match snapshot::load_snapshot_data(&data, &fullpath.display().to_string()) {
      Ok(mut snapshot) => {
        if !loaded.insert(fullpath.clone()) {
          return Ok(snapshot);
        }
        if let Ok(canon) = fs::canonicalize(&fullpath) {
          source_hashes.insert(canon.to_string_lossy().into_owned(), raw_hash);
        }

        let root = fullpath
          .parent()
          .ok_or_else(|| format!("module snapshot has no parent: {}", fullpath.display()))?;
        for (namespace, file) in &snapshot.files {
          if !file.defs.values().any(|entry| {
            entry
              .ffi
              .as_ref()
              .is_some_and(|ffi| crate::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
          }) {
            continue;
          }
          let source = JsNamespaceSource {
            module: snapshot.package.clone(),
            version: module_manifest_version(root)?.unwrap_or_else(|| snapshot.version.clone()),
            root: root.to_path_buf(),
          };
          if let Some(previous) = namespace_sources.insert(namespace.clone(), source.clone())
            && previous != source
          {
            return Err(format!(
              "namespace `{namespace}` has multiple JS resource owners: {previous:?} and {source:?}"
            ));
          }
        }

        let deps_path = root.join("deps.cirru");
        if deps_path.is_file()
          && let Ok(deps_bytes) = fs::read(&deps_path)
          && let Ok(canon_deps) = fs::canonicalize(&deps_path)
        {
          source_hashes.insert(canon_deps.to_string_lossy().into_owned(), disk_cache::md5_hex(&deps_bytes));
        }

        let deps_specs = read_deps_versioned_specs(root);
        let dependencies = resolve_effective_module_paths(&snapshot.active_entry()?.modules, root, module_folder, false)?;
        for dependency in dependencies {
          let resolved_dependency = resolve_transitive_dependency_spec(&dependency, &deps_specs, base_dir, module_folder);
          let next_base = if resolved_dependency.starts_with("./")
            && resolve_module_snapshot_candidates(&resolved_dependency, root, module_folder)
              .iter()
              .any(|(_, candidate, _)| candidate.exists())
          {
            root
          } else {
            base_dir
          };
          let dependency_snapshot = load_module_recursive(
            &resolved_dependency,
            next_base,
            module_folder,
            loaded,
            resolutions,
            namespace_sources,
            source_hashes,
            display_paths,
          )?;
          merge_module_files(&mut snapshot, &dependency_snapshot, &resolved_dependency)?;
        }

        display_paths.push(display_path.clone());
        if verbose_tool_output() {
          println!("loading: {display_path}");
        }
        return Ok(snapshot);
      }
      Err(e) => {
        last_error = Some(format!("Failed to load snapshot '{}': {e}", fullpath.display()));
      }
    }
  }

  Err(last_error.unwrap_or_else(|| format!("expected Cirru snapshot for module path: {path}")))
}

/// Merge a module and its transitive dependencies while tolerating the same
/// namespace being listed both directly and transitively. Same-package
/// namespaces are preserved when a cycle revisits them; different content
/// under a cross-package namespace remains an error because it indicates an
/// invalid module graph or a mismatched dependency resolution.
pub fn merge_module_files(target: &mut snapshot::Snapshot, module: &snapshot::Snapshot, module_path: &str) -> Result<(), String> {
  let target_namespace_prefix = format!("{}.", target.package);
  for (namespace, file) in &module.files {
    if module.package == target.package
      && target.files.contains_key(namespace)
      && (namespace == &target.package || namespace.starts_with(&target_namespace_prefix))
    {
      continue;
    }
    if let Some(existing) = target.files.get(namespace) {
      if existing == file {
        continue;
      }
      return Err(format!(
        "namespace `{namespace}` conflicts with existing content when loading module `{module_path}`"
      ));
    }
    target.files.insert(namespace.to_owned(), file.to_owned());
  }
  Ok(())
}

/// Merge a direct dependency into a project snapshot.
///
/// A library's development graph can revisit that library through a transitive
/// dependency (for example, a documentation UI that renders Markdown). The
/// project source is authoritative for its own package namespaces, so discard
/// those transitive copies before applying the normal, strict module merge.
pub fn merge_project_module_files(
  target: &mut snapshot::Snapshot,
  module: &snapshot::Snapshot,
  module_path: &str,
) -> Result<(), String> {
  if target.package.is_empty() {
    return merge_module_files(target, module, module_path);
  }

  let namespace_prefix = format!("{}.", target.package);
  if !module
    .files
    .keys()
    .any(|namespace| namespace == &target.package || namespace.starts_with(&namespace_prefix))
  {
    return merge_module_files(target, module, module_path);
  }

  let mut filtered_module = module.clone();
  filtered_module
    .files
    .retain(|namespace, _| namespace != &target.package && !namespace.starts_with(&namespace_prefix));
  merge_module_files(target, &filtered_module, module_path)
}

#[cfg(test)]
mod module_resolution_tests {
  use super::{
    load_module, merge_module_files, merge_project_module_files, project_module_folder, read_deps_module_paths,
    resolve_effective_module_paths, resolve_module_snapshot_candidates, validate_snapshot_path,
  };
  use std::fs;
  use std::path::{Path, PathBuf};

  fn temp_root(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("calcit-module-resolution-{label}-{}", std::process::id()))
  }

  fn write_module(root: &Path, name: &str, dependencies: &[&str], namespace: &str) {
    let module_dir = root.join(".calcit/modules").join(name);
    fs::create_dir_all(&module_dir).unwrap();
    let modules = if dependencies.is_empty() {
      "[]".to_owned()
    } else {
      format!(
        "[] {}",
        dependencies.iter().map(|dep| format!("|{dep}/")).collect::<Vec<_>>().join(" ")
      )
    };
    let content = format!(
      "{} (:package |{name})\n  :version |0.0.0\n  :entries $ {{}}\n    :default $ {{}} (:mode :native) (:init-fn |{namespace}/main!) (:reload-fn |{namespace}/main!)\n      :modules $ {modules}\n  :files $ {{}}\n    |{namespace} $ %{{}} :FileEntry\n      :ns $ %{{}} :CodeEntry (:doc |) (:code $ quote (ns {namespace})) (:examples $ []) (:schema nil)\n      :defs $ {{}}\n        |main! $ %{{}} :CodeEntry (:doc |) (:code $ quote (defn main! () nil)) (:examples $ []) (:schema nil)\n",
      "{}"
    );
    fs::write(module_dir.join("calcit.cirru"), content).unwrap();
  }

  #[test]
  fn project_module_view_is_the_only_root_for_named_modules() {
    let root = temp_root("project-first");
    let project = root.join("project");
    let global = root.join("global");
    fs::create_dir_all(project.join(".calcit/modules/demo")).unwrap();
    fs::create_dir_all(global.join("demo")).unwrap();
    fs::write(project.join(".calcit/modules/demo/compact.cirru"), "project").unwrap();
    fs::write(global.join("demo/calcit.cirru"), "global").unwrap();

    let module_folder = project_module_folder(&project);
    let candidates = resolve_module_snapshot_candidates("demo/", &project, &module_folder);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].1, project.join(".calcit/modules/demo/calcit.cirru"));
    assert_eq!(candidates[0].2, "<mods>/demo/calcit.cirru");
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn canonical_path_does_not_alias_retired_sibling() {
    let root = temp_root("retired-top-level-compact");
    fs::create_dir_all(&root).unwrap();
    let canonical = root.join("calcit.cirru");
    let retired = root.join("compact.cirru");
    fs::write(&retired, "retired").unwrap();

    let error = validate_snapshot_path(&canonical).expect_err("retired sibling must be rejected, not loaded as an alias");
    assert!(error.contains("filename `compact.cirru` is retired"), "error: {error}");
    assert!(error.contains(&canonical.display().to_string()), "error: {error}");
    assert!(!canonical.exists(), "validation must not materialize or alias the canonical path");
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn compact_only_module_is_rejected_with_migration_guidance() {
    let root = temp_root("retired-compact-module");
    let project = root.join("project");
    let module_dir = project.join(".calcit/modules/demo");
    fs::create_dir_all(&module_dir).unwrap();
    fs::write(
      module_dir.join("compact.cirru"),
      "{} (:package |demo)\n  :entries $ {}\n    :default $ {} (:mode :native) (:init-fn 'demo/main!) (:reload-fn 'demo/main!)\n      :modules $ []\n  :files $ {}\n",
    )
    .unwrap();

    let module_folder = project_module_folder(&project);
    let error = load_module("demo/", &project, &module_folder).expect_err("compact-only module should be rejected");
    assert!(error.contains("filename `compact.cirru` is retired"), "error: {error}");
    assert!(
      error.contains(&format!("calcit {} edit format", module_dir.join("calcit.cirru").display())),
      "error: {error}"
    );
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn named_modules_do_not_fall_back_to_the_global_store() {
    let root = temp_root("no-global-fallback");
    let project = root.join("project");
    let global = root.join("global");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(global.join("demo")).unwrap();
    fs::write(global.join("demo/calcit.cirru"), "global").unwrap();

    let module_folder = project_module_folder(&project);
    let candidates = resolve_module_snapshot_candidates("demo/", &project, &module_folder);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].1, project.join(".calcit/modules/demo/calcit.cirru"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn load_module_includes_transitive_dependencies_and_terminates_cycles() {
    let root = temp_root("transitive");
    write_module(&root, "a", &["b"], "a");
    write_module(&root, "b", &["c"], "b");
    write_module(&root, "c", &[], "c");
    let module_folder = project_module_folder(&root);
    let snapshot = load_module("a/", &root, &module_folder).unwrap();
    assert!(snapshot.files.contains_key("a"));
    assert!(snapshot.files.contains_key("b"));
    assert!(snapshot.files.contains_key("c"));

    write_module(&root, "cycle-a", &["cycle-b"], "cycle-a");
    write_module(&root, "cycle-b", &["cycle-a"], "cycle-b");
    let cycle = load_module("cycle-a/", &root, &module_folder).unwrap();
    assert!(cycle.files.contains_key("cycle-a"));
    assert!(cycle.files.contains_key("cycle-b"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn merge_module_files_rejects_conflicting_namespaces() {
    let root = temp_root("conflict");
    write_module(&root, "one", &[], "shared");
    write_module(&root, "two", &[], "shared");
    let second_path = root.join(".calcit/modules/two/calcit.cirru");
    let second = fs::read_to_string(&second_path)
      .unwrap()
      .replace("(defn main! () nil)", "(defn main! (x) x)");
    fs::write(second_path, second).unwrap();
    let module_folder = project_module_folder(&root);
    let mut target = load_module("one/", &root, &module_folder).unwrap();
    let other = load_module("two/", &root, &module_folder).unwrap();
    let error = merge_module_files(&mut target, &other, "two/").unwrap_err();
    assert!(error.contains("namespace `shared` conflicts with existing content"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn merge_module_files_reuses_namespaces_for_same_package_modules() {
    let root = temp_root("same-package-meta");
    write_module(&root, "one", &[], "one");
    write_module(&root, "two", &[], "two");
    let module_folder = project_module_folder(&root);
    let mut target = load_module("one/", &root, &module_folder).unwrap();
    let original_meta = target.files.get("one.$meta").unwrap().clone();
    let original_file = target.files.get("one").unwrap().clone();
    let mut dependency = load_module("two/", &root, &module_folder).unwrap();
    dependency.package = target.package.clone();
    dependency.files.remove("two.$meta");
    dependency.files.insert(
      "one.$meta".to_owned(),
      super::snapshot::gen_meta_ns("one.$meta", "dependency/calcit.cirru"),
    );
    dependency
      .files
      .insert("one".to_owned(), super::snapshot::gen_meta_ns("one", "dependency/calcit.cirru"));
    dependency.files.insert(
      "one.extra".to_owned(),
      super::snapshot::gen_meta_ns("one.extra", "dependency/calcit.cirru"),
    );
    merge_module_files(&mut target, &dependency, "two/").unwrap();
    assert_eq!(target.files.get("one.$meta").unwrap(), &original_meta);
    assert_eq!(target.files.get("one").unwrap(), &original_file);
    assert!(target.files.contains_key("one.extra"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn merge_module_files_rejects_cross_package_target_namespaces() {
    let root = temp_root("cross-package-target-namespace");
    write_module(&root, "one", &[], "one");
    write_module(&root, "two", &[], "two");
    let module_folder = project_module_folder(&root);
    let mut target = load_module("one/", &root, &module_folder).unwrap();
    let mut dependency = load_module("two/", &root, &module_folder).unwrap();
    dependency
      .files
      .insert("one".to_owned(), super::snapshot::gen_meta_ns("one", "dependency/calcit.cirru"));
    let error = merge_module_files(&mut target, &dependency, "two/").unwrap_err();
    assert!(error.contains("namespace `one` conflicts with existing content"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn project_merge_keeps_project_namespaces_over_transitive_copies() {
    let root = temp_root("project-self-dependency");
    write_module(&root, "one", &[], "one");
    write_module(&root, "two", &[], "two");
    let module_folder = project_module_folder(&root);
    let mut target = load_module("one/", &root, &module_folder).unwrap();
    let original = target.files.get("one").unwrap().clone();
    let original_extra = super::snapshot::gen_meta_ns("one.extra", "project/calcit.cirru");
    target.files.insert("one.extra".to_owned(), original_extra.clone());
    let mut dependency = load_module("two/", &root, &module_folder).unwrap();
    dependency
      .files
      .insert("one".to_owned(), super::snapshot::gen_meta_ns("one", "dependency/calcit.cirru"));
    dependency.files.insert(
      "one.extra".to_owned(),
      super::snapshot::gen_meta_ns("one.extra", "dependency/calcit.cirru"),
    );
    dependency.files.insert(
      "two.extra".to_owned(),
      super::snapshot::gen_meta_ns("two.extra", "dependency/calcit.cirru"),
    );

    merge_project_module_files(&mut target, &dependency, "two/").unwrap();
    assert_eq!(target.files.get("one").unwrap(), &original);
    assert_eq!(target.files.get("one.extra").unwrap(), &original_extra);
    assert!(target.files.contains_key("two.extra"));

    let mut conflicting_target = load_module("one/", &root, &module_folder).unwrap();
    conflicting_target.files.insert(
      "two.extra".to_owned(),
      super::snapshot::gen_meta_ns("two.extra", "project/calcit.cirru"),
    );
    let error = merge_project_module_files(&mut conflicting_target, &dependency, "two/").unwrap_err();
    assert!(error.contains("namespace `two.extra` conflicts with existing content"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn explicit_relative_modules_do_not_use_project_module_view() {
    let root = temp_root("relative");
    let project = root.join("project");
    let global = root.join("global");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("util.cirru"), "relative").unwrap();

    let candidates = resolve_module_snapshot_candidates("./util.cirru", &project, &global);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].1, project.join("./util.cirru"));
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn absolute_module_paths_do_not_use_project_module_view() {
    let root = temp_root("absolute");
    let project = root.join("project");
    let global = root.join("global");
    let module = root.join("external.cirru");
    fs::create_dir_all(&project).unwrap();
    fs::write(&module, "absolute").unwrap();

    let candidates = resolve_module_snapshot_candidates(module.to_str().unwrap(), &project, &global);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].1, module);
    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn deps_cirru_auto_mounts_dependencies_in_sorted_order_and_scopes_dev_dependencies() {
    let root = tempfile::tempdir().expect("tempdir");
    assert_eq!(read_deps_module_paths(root.path(), false).unwrap(), Vec::<String>::new());
    assert_eq!(read_deps_module_paths(root.path(), true).unwrap(), Vec::<String>::new());

    fs::write(
      root.path().join("deps.cirru"),
      "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/zeta |0.1.0) (|Respo/alpha.calcit |0.2.0)\n  :dev-dependencies $ {} (|calcit-lang/lilac |0.5.0) (|calcit-lang/alpha.calcit |0.2.0)\n",
    )
    .unwrap();

    assert_eq!(
      read_deps_module_paths(root.path(), false).unwrap(),
      vec!["alpha.calcit/".to_owned(), "zeta/".to_owned()]
    );
    assert_eq!(
      read_deps_module_paths(root.path(), true).unwrap(),
      vec!["alpha.calcit/".to_owned(), "lilac/".to_owned(), "zeta/".to_owned()]
    );
  }

  #[test]
  fn resolve_effective_module_paths_preserves_explicit_order_and_deduplicates_by_canonical_path() {
    let root = tempfile::tempdir().expect("tempdir");
    let project = root.path();
    write_module(project, "memof", &[], "memof.core");
    write_module(project, "respo.calcit", &[], "respo.core");
    write_module(project, "lilac", &[], "lilac.core");
    fs::write(project.join("local-helper.cirru"), "").unwrap();
    fs::write(project.join(".calcit/modules/memof/sub-entry.cirru"), "").unwrap();
    fs::write(
      project.join("deps.cirru"),
      "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/respo.calcit |0.1.0) (|calcit-lang/memof |0.0.72)\n  :dev-dependencies $ {} (|calcit-lang/lilac |0.5.0)\n",
    )
    .unwrap();

    let module_folder = project_module_folder(project);
    let explicit = vec![
      "./local-helper.cirru".to_owned(),
      "memof/calcit.cirru".to_owned(),
      "memof/".to_owned(),
      "./.calcit/modules/memof/calcit.cirru".to_owned(),
      "memof/sub-entry.cirru".to_owned(),
    ];

    let prod = resolve_effective_module_paths(&explicit, project, &module_folder, false).unwrap();
    assert_eq!(
      prod,
      vec![
        "./local-helper.cirru".to_owned(),
        "memof/calcit.cirru".to_owned(),
        "memof/sub-entry.cirru".to_owned(),
        "respo.calcit/".to_owned(),
      ]
    );

    let test_paths = resolve_effective_module_paths(&explicit, project, &module_folder, true).unwrap();
    assert_eq!(
      test_paths,
      vec![
        "./local-helper.cirru".to_owned(),
        "memof/calcit.cirru".to_owned(),
        "memof/sub-entry.cirru".to_owned(),
        "lilac/".to_owned(),
        "respo.calcit/".to_owned(),
      ]
    );
  }

  #[test]
  fn read_deps_module_paths_reports_invalid_manifest_errors() {
    let root = tempfile::tempdir().expect("tempdir");
    fs::write(root.path().join("deps.cirru"), "{} (:dependencies 123)\n").unwrap();
    let err = read_deps_module_paths(root.path(), false).unwrap_err();
    assert!(err.contains("Invalid :dependencies"), "err: {err}");

    fs::write(root.path().join("deps.cirru"), "{} (:dependencies $ {} (:tag-key |0.1.0))\n").unwrap();
    let err = read_deps_module_paths(root.path(), false).unwrap_err();
    assert!(err.contains("expected a string"), "err: {err}");

    fs::write(root.path().join("deps.cirru"), "{} (:dependencies $ {} (|org/.. |0.1.0))\n").unwrap();
    let err = read_deps_module_paths(root.path(), false).unwrap_err();
    assert!(err.contains("cannot derive module directory name"), "err: {err}");
  }

  #[test]
  fn load_module_auto_mounts_transitive_deps_cirru_without_dev_dependencies() {
    let root = tempfile::tempdir().expect("tempdir");
    write_module(root.path(), "a", &[], "a.core");
    write_module(root.path(), "b", &[], "b.core");
    write_module(root.path(), "dev-only", &[], "dev-only.core");
    fs::write(
      root.path().join(".calcit/modules/a/deps.cirru"),
      "{} (:version |0.1.0)\n  :dependencies $ {} (|org/b |0.1.0)\n  :dev-dependencies $ {} (|org/dev-only |0.1.0)\n",
    )
    .unwrap();

    let module_folder = project_module_folder(root.path());
    let loaded = load_module("a/", root.path(), &module_folder).unwrap();
    assert!(loaded.files.contains_key("a.core"));
    assert!(loaded.files.contains_key("b.core"));
    assert!(
      !loaded.files.contains_key("dev-only.core"),
      "transitive module's :dev-dependencies must not be auto-mounted"
    );
  }

  #[test]
  fn missing_materialized_module_error_guides_user_to_run_caps() {
    let root = tempfile::tempdir().expect("tempdir");
    let module_folder = project_module_folder(root.path());
    let err = load_module("missing-pkg/", root.path(), &module_folder).unwrap_err();
    assert!(err.contains("caps"), "expected caps guidance, got: {err}");
    assert!(err.contains(".calcit/modules/"), "expected .calcit/modules/ hint, got: {err}");
  }

  #[test]
  fn prune_redundant_deps_modules_prunes_only_dependencies_and_fails_closed() {
    let root = tempfile::tempdir().expect("tempdir");
    let project = root.path();
    let module_folder = project_module_folder(project);
    write_module(project, "memof", &[], "memof.core");
    write_module(project, "respo.calcit", &[], "respo.core");
    write_module(project, "lilac", &[], "lilac.core");
    write_module(project, "custom-ext", &[], "custom-ext.core");
    fs::write(project.join("local-helper.cirru"), "").unwrap();
    fs::write(project.join(".calcit/modules/memof/sub-entry.cirru"), "").unwrap();

    let mut snap = super::snapshot::Snapshot::default();
    let original_modules = vec![
      "./local-helper.cirru".to_owned(),
      "memof/calcit.cirru".to_owned(),
      "memof/".to_owned(),
      "memof/sub-entry.cirru".to_owned(),
      "respo.calcit/".to_owned(),
      "lilac/".to_owned(),
      "custom-ext/".to_owned(),
    ];
    snap.entries.get_mut("default").unwrap().modules = original_modules.clone();

    // Absent deps.cirru: no pruning.
    assert_eq!(super::prune_redundant_deps_modules(&mut snap, project, &module_folder), 0);
    assert_eq!(snap.entries["default"].modules, original_modules);

    // Malformed deps.cirru: fail-closed, no pruning.
    fs::write(project.join("deps.cirru"), "{} (:dependencies 42)\n").unwrap();
    assert_eq!(super::prune_redundant_deps_modules(&mut snap, project, &module_folder), 0);
    assert_eq!(snap.entries["default"].modules, original_modules);

    // Valid deps.cirru: prunes only `:dependencies` exact matches; preserves local, sub-entries,
    // `:dev-dependencies`, and non-`deps.cirru` modules in original order.
    fs::write(
      project.join("deps.cirru"),
      "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/memof |0.0.72) (|Respo/respo.calcit |0.1.0)\n  :dev-dependencies $ {} (|calcit-lang/lilac |0.5.0)\n",
    )
    .unwrap();
    assert_eq!(super::prune_redundant_deps_modules(&mut snap, project, &module_folder), 3);
    assert_eq!(
      snap.entries["default"].modules,
      vec![
        "./local-helper.cirru".to_owned(),
        "memof/sub-entry.cirru".to_owned(),
        "lilac/".to_owned(),
        "custom-ext/".to_owned(),
      ]
    );

    // Idempotent on second run.
    assert_eq!(super::prune_redundant_deps_modules(&mut snap, project, &module_folder), 0);
  }

  fn write_cached_module(cache_root: &Path, owner: &str, repo: &str, commit: &str, reference: &str, subfile: &str, namespace: &str) {
    let rev_dir = cache_root.join("git").join(owner).join(repo).join(commit);
    let source_dir = rev_dir.join("source");
    let target_file = source_dir.join(subfile);
    if let Some(parent) = target_file.parent() {
      fs::create_dir_all(parent).unwrap();
    }
    fs::write(
      rev_dir.join("metadata.txt"),
      format!("repository = {owner}/{repo}\nreference = {reference}\ncommit = {commit}\n"),
    )
    .unwrap();
    let content = format!(
      "{} (:package |{repo})\n  :version |0.0.0\n  :entries $ {{}}\n    :default $ {{}} (:mode :native) (:init-fn |{namespace}/main!) (:reload-fn |{namespace}/main!)\n      :modules $ []\n  :files $ {{}}\n    |{namespace} $ %{{}} :FileEntry\n      :ns $ %{{}} :CodeEntry (:doc |) (:code $ quote (ns {namespace})) (:examples $ []) (:schema nil)\n      :defs $ {{}}\n        |main! $ %{{}} :CodeEntry (:doc |) (:code $ quote (defn main! () nil)) (:examples $ []) (:schema nil)\n",
      "{}"
    );
    fs::write(target_file, content).unwrap();
  }

  #[test]
  fn parse_versioned_module_coord_accepts_valid_and_rejects_traversal() {
    assert!(super::is_versioned_module_coord("calcit-lang/calcit-command@0.1.0"));
    assert!(super::is_versioned_module_coord("../foo@0.1.0"));
    assert!(!super::is_versioned_module_coord("./local@1.cirru"));
    assert!(!super::is_versioned_module_coord("/abs/dir@1/mod.cirru"));
    assert!(!super::is_versioned_module_coord("memof/"));

    let basic = super::parse_versioned_module_coord("calcit-lang/calcit-command@0.1.0").unwrap();
    assert_eq!(basic.owner, "calcit-lang");
    assert_eq!(basic.repo, "calcit-command");
    assert_eq!(basic.reference, "0.1.0");
    assert_eq!(basic.subfile, "calcit.cirru");

    let trailing_slash = super::parse_versioned_module_coord("calcit-lang/calcit-command@0.1.0/").unwrap();
    assert_eq!(trailing_slash.subfile, "calcit.cirru");

    let custom_sub = super::parse_versioned_module_coord("calcit-lang/calcit-command@0.1.0/sub/tool.cirru").unwrap();
    assert_eq!(custom_sub.subfile, "sub/tool.cirru");

    let sha = "0123456789abcdef0123456789abcdef01234567";
    let by_sha = super::parse_versioned_module_coord(&format!("org/lib@{sha}")).unwrap();
    assert_eq!(by_sha.reference, sha);

    for invalid in [
      "../foo@0.1.0",
      "org/..@0.1.0",
      "org/repo@../x",
      "org/repo@0.1.0/../secret.cirru",
      "org/repo@0.1.0/sub/../../secret.cirru",
      "org/repo@0.1.0//calcit.cirru",
      "org/repo@",
      "@0.1.0",
      "repo@0.1.0",
      "a/b/c@0.1.0",
      "org/repo@a@b",
    ] {
      assert!(
        super::parse_versioned_module_coord(invalid).is_err(),
        "expected invalid coordinate to fail: {invalid}"
      );
    }
  }

  #[test]
  fn resolve_versioned_module_coord_in_roots_supports_tag_sha_subfile_and_missing_error() {
    let cache = tempfile::tempdir().expect("temp cache");
    let sha = "793bc53b74847fc203a2a25703358c372deca769";
    write_cached_module(
      cache.path(),
      "calcit-lang",
      "calcit-command",
      sha,
      "0.1.0",
      "calcit.cirru",
      "calcit-command.core",
    );
    write_cached_module(
      cache.path(),
      "calcit-lang",
      "calcit-command",
      sha,
      "0.1.0",
      "extra/cli.cirru",
      "calcit-command.cli",
    );

    let roots = vec![cache.path().to_path_buf()];

    let (_, by_tag, display_tag) = super::resolve_versioned_module_coord_in_roots("calcit-lang/calcit-command@0.1.0", &roots).unwrap();
    assert_eq!(
      by_tag,
      cache
        .path()
        .join("git/calcit-lang/calcit-command")
        .join(sha)
        .join("source/calcit.cirru")
    );
    assert_eq!(display_tag, "<cache>/calcit-lang/calcit-command@0.1.0/calcit.cirru");

    let (_, by_sha, _) = super::resolve_versioned_module_coord_in_roots(&format!("calcit-lang/calcit-command@{sha}"), &roots).unwrap();
    assert_eq!(by_sha, by_tag);

    let (_, by_sub, _) =
      super::resolve_versioned_module_coord_in_roots("calcit-lang/calcit-command@0.1.0/extra/cli.cirru", &roots).unwrap();
    assert_eq!(
      by_sub,
      cache
        .path()
        .join("git/calcit-lang/calcit-command")
        .join(sha)
        .join("source/extra/cli.cirru")
    );

    let err = super::resolve_versioned_module_coord_in_roots("calcit-lang/missing@0.2.0", &roots).unwrap_err();
    assert!(
      err.contains("caps download calcit-lang/missing@0.2.0"),
      "expected caps download guidance, got: {err}"
    );
  }

  #[test]
  fn prune_redundant_deps_modules_preserves_versioned_cache_coordinates() {
    let root = tempfile::tempdir().expect("tempdir");
    let project = root.path();
    let module_folder = project_module_folder(project);
    write_module(project, "memof", &[], "memof.core");
    fs::write(
      project.join("deps.cirru"),
      "{} (:version |0.1.0)\n  :dependencies $ {} (|calcit-lang/memof |0.0.72)\n",
    )
    .unwrap();

    let mut snap = super::snapshot::Snapshot::default();
    snap.entries.get_mut("default").unwrap().modules = vec!["calcit-lang/memof@0.0.72".to_owned(), "memof/".to_owned()];

    assert_eq!(super::prune_redundant_deps_modules(&mut snap, project, &module_folder), 1);
    assert_eq!(snap.entries["default"].modules, vec!["calcit-lang/memof@0.0.72".to_owned()]);
  }
}
