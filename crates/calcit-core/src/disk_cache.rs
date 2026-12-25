//! Disk-backed incremental cache for unchanged external dependency modules
//! and unchanged project namespaces.
//!
//! Three complementary binary (`rmp-serde`) cache layers live under `<project>/.calcit/cache/`
//! (or `CALCIT_CACHE_DIR`, disabled when `CALCIT_NO_DISK_CACHE=1`):
//!
//! 1. **Module Snapshot Cache** (`mod-snap-<key>.rmp`): caches parsed, schema-validated
//!    external module [`snapshot::Snapshot`] trees (plus transitive source hashes, resolution
//!    mappings, and JS FFI namespace sources) across short-lived CLI invocations.
//! 2. **External Dependency Preprocess Cache** (`dep-prep-<key>.rmp`): caches clean, verified,
//!    warning-free [`program::CompiledDef`] payloads for definitions in unchanged external
//!    dependency namespaces, keyed by compiler ABI fingerprint, external dependency content
//!    hashes, and every active compilation/policy flag.
//! 3. **Project Namespace Preprocess Cache** (`proj-prep-<key>.rmp`): caches clean, verified,
//!    warning-free, advisory-free [`program::CompiledDef`] payloads per project namespace,
//!    keyed by compiler ABI fingerprint, the namespace's own content hash, its deterministic
//!    transitive dependency closure hash (handling cycles), active entry `:type-slots`, and
//!    every active compilation/policy flag.
//!
//! All disk writes are atomic (staging file in the same directory + `fs::rename`), and any
//! missing, stale, unreadable, or corrupt cache file silently falls back to cold compilation
//! without affecting CLI output or exit codes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::UNIX_EPOCH;

use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use finger_vec::FingerVec;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::builtins::effects::CliRunningMode;
use crate::calcit::{
  self, Calcit, CalcitCallKind, CalcitFnTypeAnnotation, CalcitImport, CalcitList, CalcitLocal, CalcitNumberBinaryOp,
  CalcitNumericRefinement, CalcitProc, CalcitSymbolInfo, CalcitSyntax, CalcitThunk, CalcitThunkInfo, CalcitTypeAnnotation,
  DYNAMIC_TYPE, FnOpenReason, FnOpenReasonNote, ImportInfo, MethodKind, OpenTypeFamily, ProcArity, RawCodeType, SchemaKind,
};
use crate::{JsNamespaceSource, LoadedModuleSnapshot, program, project_state, snapshot};

/// Set to `1` (or `true`/`yes`) to bypass all disk-backed module and preprocess caches.
pub const DISABLE_DISK_CACHE_ENV: &str = "CALCIT_NO_DISK_CACHE";

/// Optional directory override for disk cache artifacts (defaults to `<project>/.calcit/cache/`).
pub const DISK_CACHE_DIR_ENV: &str = "CALCIT_CACHE_DIR";

const MODULE_SNAPSHOT_CACHE_FORMAT_VERSION: u32 = 1;
const PREPROCESS_CACHE_FORMAT_VERSION: u32 = 1;

static ATOMIC_WRITE_NONCE: AtomicU64 = AtomicU64::new(0);
static COMPILER_FINGERPRINT: OnceLock<String> = OnceLock::new();

/// Tracks raw file content hashes of external modules loaded during this process so
/// `configure_preprocess_cache_for_snapshot` can fingerprint external dependencies
/// without re-formatting Cirru ASTs.
static LOADED_MODULE_SOURCE_HASHES: LazyLock<RwLock<HashMap<String, BTreeMap<String, String>>>> =
  LazyLock::new(|| RwLock::new(HashMap::new()));

/// Active in-process preprocess disk cache state for the currently loaded program.
#[derive(Default)]
struct PreprocessCacheRuntime {
  /// External dependency content fingerprint + entry type-slot fingerprint.
  external_deps_fingerprint: Option<String>,
  /// Per-project-namespace deterministic fingerprint (own content + transitive dependency closure + type-slots).
  project_ns_fingerprints: HashMap<String, ProjectNamespaceFingerprint>,
  /// Namespaces that encountered any error, warning, advisory, or side effect during this run
  /// and therefore must not be persisted to disk.
  tainted_namespaces: HashSet<String>,
  /// Optional cache directory override (defaults to `<active-project>/.calcit/cache/`).
  cache_dir: Option<PathBuf>,
  /// Loaded or newly populated external dependency entries keyed by full policy hash.
  buckets: HashMap<String, PreprocessCacheBucket>,
  /// Loaded or newly populated per-project-namespace entries keyed by `(ns, bucket_id)`.
  project_buckets: HashMap<(String, String), PreprocessCacheBucket>,
}

#[derive(Clone)]
struct ProjectNamespaceFingerprint {
  fingerprint: String,
  closure: HashSet<String>,
  /// Definitions present in the Snapshot when `fingerprint` was computed.
  /// Dynamically injected synthetic definitions (such as `&calcit:test:0`) are not
  /// covered by `fingerprint` and must never be loaded from or persisted to disk.
  snapshot_defs: HashSet<String>,
}

fn is_synthetic_runtime_def(def: &str) -> bool {
  def.starts_with("&calcit:")
}

struct PreprocessCacheBucket {
  entries: BTreeMap<(String, String), CachedCompiledDef>,
  dirty: bool,
}

static PREPROCESS_CACHE_RUNTIME: LazyLock<Mutex<PreprocessCacheRuntime>> =
  LazyLock::new(|| Mutex::new(PreprocessCacheRuntime::default()));

/// Returns `true` when disk caching is explicitly disabled via `CALCIT_NO_DISK_CACHE`.
pub fn is_disk_cache_disabled() -> bool {
  std::env::var(DISABLE_DISK_CACHE_ENV).is_ok_and(|raw| matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// Stable fingerprint identifying this compiler binary and embedded `calcit.core` snapshot.
/// Any compiler upgrade, rebuild, or core change invalidates cached artifacts automatically.
pub fn compiler_fingerprint() -> &'static str {
  COMPILER_FINGERPRINT
    .get_or_init(|| {
      let mut hasher = Md5::new();
      hasher.update(b"calcit-disk-cache-v1\0");
      hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
      hasher.update(b"\0");
      hasher.update(crate::core_snapshot_revision().as_bytes());
      hasher.update(b"\0");
      hasher.update(std::env::consts::OS.as_bytes());
      hasher.update(b"\0");
      hasher.update(std::env::consts::ARCH.as_bytes());
      hasher.update(b"\0");
      hasher.update(if cfg!(debug_assertions) {
        b"debug\0".as_slice()
      } else {
        b"release\0".as_slice()
      });
      if let Ok(exe) = std::env::current_exe()
        && let Ok(meta) = fs::metadata(&exe)
      {
        hasher.update(meta.len().to_le_bytes());
        if let Ok(modified) = meta.modified()
          && let Ok(duration) = modified.duration_since(UNIX_EPOCH)
        {
          hasher.update(duration.as_secs().to_le_bytes());
          hasher.update(duration.subsec_nanos().to_le_bytes());
        }
      }
      format!("abi:{}", hex::encode(hasher.finalize()))
    })
    .as_str()
}

pub fn cache_directory_for_base(base_dir: &Path) -> PathBuf {
  if let Ok(override_dir) = std::env::var(DISK_CACHE_DIR_ENV) {
    let trimmed = override_dir.trim();
    if !trimmed.is_empty() {
      return PathBuf::from(trimmed);
    }
  }
  project_state::state_directory(base_dir).join("cache")
}

fn active_preprocess_cache_directory(override_dir: Option<&Path>) -> PathBuf {
  if let Some(dir) = override_dir {
    return dir.to_path_buf();
  }
  if let Ok(env_dir) = std::env::var(DISK_CACHE_DIR_ENV) {
    let trimmed = env_dir.trim();
    if !trimmed.is_empty() {
      return PathBuf::from(trimmed);
    }
  }
  project_state::active_state_file("cache")
}

pub(crate) fn md5_hex(bytes: &[u8]) -> String {
  let mut hasher = Md5::new();
  hasher.update(bytes);
  hex::encode(hasher.finalize())
}

fn hash_file_md5(path: &Path) -> Option<String> {
  let bytes = fs::read(path).ok()?;
  Some(md5_hex(&bytes))
}

/// Canonicalize the containing directory while preserving file-only symlink identity,
/// so a symlinked Snapshot in a distinct directory never aliases another module root.
fn module_identity_string(path: &Path) -> Option<String> {
  let parent = path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or_else(|| Path::new("."));
  let canonical_parent = fs::canonicalize(parent).ok()?;
  let file_name = path.file_name()?;
  Some(canonical_parent.join(file_name).to_string_lossy().into_owned())
}

/// Atomically write `bytes` into `dir/final_name` via a unique sibling temp file and rename.
fn atomic_write_bytes(dir: &Path, final_name: &str, bytes: &[u8]) -> Result<(), String> {
  fs::create_dir_all(dir).map_err(|e| format!("create cache dir {}: {e}", dir.display()))?;
  let nonce = ATOMIC_WRITE_NONCE.fetch_add(1, Ordering::Relaxed);
  let tmp_name = format!(".{final_name}.{}.{nonce}.tmp", std::process::id());
  let tmp_path = dir.join(tmp_name);
  let final_path = dir.join(final_name);
  fs::write(&tmp_path, bytes).map_err(|e| {
    let _ = fs::remove_file(&tmp_path);
    format!("write staging cache {}: {e}", tmp_path.display())
  })?;
  if let Err(e) = fs::rename(&tmp_path, &final_path) {
    let _ = fs::remove_file(&tmp_path);
    return Err(format!("install cache {}: {e}", final_path.display()));
  }
  Ok(())
}

// ---------------------------------------------------------------------------
// Layer 1: Binary External Module Snapshot Disk Cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedJsNamespaceSource {
  module: String,
  version: String,
  root: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedModuleSnapshot {
  format_version: u32,
  compiler_fingerprint: String,
  /// Canonical snapshot file path -> MD5 hex of raw file bytes.
  source_hashes: BTreeMap<String, String>,
  /// Requested module path -> canonical resolved snapshot path.
  module_resolutions: BTreeMap<String, String>,
  /// Display paths printed during module loading when verbose output is enabled.
  display_paths: Vec<String>,
  /// JS FFI namespace ownership metadata.
  namespace_sources: BTreeMap<String, CachedJsNamespaceSource>,
  /// Losslessly formatted Cirru EDN strings for `CodeEntry.ffi` (since generic serde loses `Edn::Tag`/`Edn::Struct`).
  ffi_edn: BTreeMap<(String, String), String>,
  /// Parsed and validated Snapshot.
  snapshot: snapshot::Snapshot,
}

fn encode_snapshot_ffi(snapshot: &snapshot::Snapshot) -> Option<BTreeMap<(String, String), String>> {
  let mut ffi_edn = BTreeMap::new();
  for (ns, file) in &snapshot.files {
    for (def, entry) in &file.defs {
      if let Some(ffi) = &entry.ffi {
        let formatted = cirru_edn::format(ffi, true).ok()?;
        ffi_edn.insert((ns.clone(), def.clone()), formatted);
      }
    }
  }
  Some(ffi_edn)
}

fn restore_snapshot_ffi(snapshot: &mut snapshot::Snapshot, ffi_edn: &BTreeMap<(String, String), String>) -> Option<()> {
  let mut restored = 0usize;
  for (ns, file) in &mut snapshot.files {
    for (def, entry) in &mut file.defs {
      if entry.ffi.is_some() {
        let formatted = ffi_edn.get(&(ns.clone(), def.clone()))?;
        entry.ffi = Some(cirru_edn::parse(formatted).ok()?);
        restored += 1;
      }
    }
  }
  if restored != ffi_edn.len() {
    return None;
  }
  Some(())
}

fn module_snapshot_cache_filename(root_identity: &str, raw_fullpath: &str, module_folder: &Path) -> String {
  let mut hasher = Md5::new();
  hasher.update(compiler_fingerprint().as_bytes());
  hasher.update(b"\0");
  hasher.update(root_identity.as_bytes());
  hasher.update(b"\0");
  hasher.update(raw_fullpath.as_bytes());
  hasher.update(b"\0");
  hasher.update(module_folder.to_string_lossy().as_bytes());
  let digest = hex::encode(hasher.finalize());
  format!("mod-snap-{}.rmp", &digest[..20])
}

fn first_existing_module_candidate(path: &str, base_dir: &Path, module_folder: &Path) -> Option<PathBuf> {
  crate::resolve_module_snapshot_candidates(path, base_dir, module_folder)
    .into_iter()
    .map(|(_, fullpath, _)| fullpath)
    .find(|candidate| candidate.is_file())
}

pub(crate) fn record_loaded_module_source_hashes(
  namespaces: impl IntoIterator<Item = String>,
  source_hashes: &BTreeMap<String, String>,
) {
  let Ok(mut store) = LOADED_MODULE_SOURCE_HASHES.write() else {
    return;
  };
  for ns in namespaces {
    store.insert(ns, source_hashes.clone());
  }
}

/// Try to load a validated external module snapshot from `.calcit/cache/mod-snap-*.rmp`.
/// Returns `None` on any miss, staleness, resolution drift, or corruption.
pub(crate) fn load_cached_module_snapshot(
  path: &str,
  base_dir: &Path,
  module_folder: &Path,
) -> Option<(LoadedModuleSnapshot, Vec<String>)> {
  if is_disk_cache_disabled() {
    return None;
  }
  let root_path = first_existing_module_candidate(path, base_dir, module_folder)?;
  let root_identity = module_identity_string(&root_path)?;
  let raw_fullpath = root_path.to_string_lossy();
  let cache_dir = cache_directory_for_base(base_dir);
  let cache_file = cache_dir.join(module_snapshot_cache_filename(&root_identity, &raw_fullpath, module_folder));
  let bytes = fs::read(&cache_file).ok()?;
  let cached: CachedModuleSnapshot = rmp_serde::from_slice(&bytes).ok()?;

  if cached.format_version != MODULE_SNAPSHOT_CACHE_FORMAT_VERSION || cached.compiler_fingerprint != compiler_fingerprint() {
    return None;
  }
  if cached.source_hashes.is_empty() {
    return None;
  }

  // Verify every transitive module request still resolves to the exact same module identity.
  for (request, expected_identity) in &cached.module_resolutions {
    let resolved = first_existing_module_candidate(request, base_dir, module_folder)?;
    let actual_identity = module_identity_string(&resolved)?;
    if &actual_identity != expected_identity {
      return None;
    }
  }

  // Verify every transitive source `.cirru` file still has the exact same raw content hash.
  for (src_path, expected_hash) in &cached.source_hashes {
    let actual_hash = hash_file_md5(Path::new(src_path))?;
    if &actual_hash != expected_hash {
      return None;
    }
  }

  let mut cached = cached;
  restore_snapshot_ffi(&mut cached.snapshot, &cached.ffi_edn)?;

  record_loaded_module_source_hashes(cached.snapshot.files.keys().cloned(), &cached.source_hashes);

  let source_paths: HashSet<PathBuf> = cached.source_hashes.keys().map(PathBuf::from).collect();
  let module_resolutions: HashMap<String, PathBuf> =
    cached.module_resolutions.into_iter().map(|(k, v)| (k, PathBuf::from(v))).collect();
  let namespace_sources: HashMap<String, JsNamespaceSource> = cached
    .namespace_sources
    .into_iter()
    .map(|(ns, src)| {
      (
        ns,
        JsNamespaceSource {
          module: src.module,
          version: src.version,
          root: PathBuf::from(src.root),
        },
      )
    })
    .collect();

  Some((
    LoadedModuleSnapshot {
      snapshot: cached.snapshot,
      source_paths,
      module_resolutions,
      namespace_sources,
    },
    cached.display_paths,
  ))
}

/// Persist a freshly loaded external module snapshot to `.calcit/cache/mod-snap-*.rmp`.
/// Any I/O or serialization failure is silently ignored so CLI behavior is never disrupted.
pub(crate) fn store_cached_module_snapshot(
  path: &str,
  base_dir: &Path,
  module_folder: &Path,
  loaded: &LoadedModuleSnapshot,
  source_hashes: BTreeMap<String, String>,
  display_paths: Vec<String>,
) {
  record_loaded_module_source_hashes(loaded.snapshot.files.keys().cloned(), &source_hashes);
  if is_disk_cache_disabled() || source_hashes.is_empty() {
    return;
  }
  let Some(root_path) = first_existing_module_candidate(path, base_dir, module_folder) else {
    return;
  };
  let Some(root_identity) = module_identity_string(&root_path) else {
    return;
  };
  let raw_fullpath = root_path.to_string_lossy();

  let mut canonical_resolutions = BTreeMap::new();
  for (req, resolved) in &loaded.module_resolutions {
    let Some(identity) = module_identity_string(resolved) else {
      return;
    };
    canonical_resolutions.insert(req.clone(), identity);
  }

  let namespace_sources: BTreeMap<String, CachedJsNamespaceSource> = loaded
    .namespace_sources
    .iter()
    .map(|(ns, src)| {
      (
        ns.clone(),
        CachedJsNamespaceSource {
          module: src.module.clone(),
          version: src.version.clone(),
          root: src.root.to_string_lossy().into_owned(),
        },
      )
    })
    .collect();

  let Some(ffi_edn) = encode_snapshot_ffi(&loaded.snapshot) else {
    return;
  };
  let payload = CachedModuleSnapshot {
    format_version: MODULE_SNAPSHOT_CACHE_FORMAT_VERSION,
    compiler_fingerprint: compiler_fingerprint().to_owned(),
    source_hashes,
    module_resolutions: canonical_resolutions,
    display_paths,
    namespace_sources,
    ffi_edn,
    snapshot: loaded.snapshot.clone(),
  };

  let Ok(bytes) = rmp_serde::to_vec(&payload) else {
    return;
  };
  let cache_dir = cache_directory_for_base(base_dir);
  let filename = module_snapshot_cache_filename(&root_identity, &raw_fullpath, module_folder);
  let _ = atomic_write_bytes(&cache_dir, &filename, &bytes);
}

// ---------------------------------------------------------------------------
// Layer 2 & 3: External Dependency & Project Namespace Preprocess Disk Cache
// ---------------------------------------------------------------------------

/// Captures every compiler and policy flag that can influence preprocessing of a
/// definition. Any change yields a distinct cache bucket key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreprocessPolicyKey {
  pub strict_types: bool,
  pub static_core_mode: bool,
  pub require_assertion_proof: bool,
  pub single_pass_proof_mode: bool,
  pub deny_migration_warnings: bool,
  pub active_entry_target: Option<snapshot::SnapshotTarget>,
  pub active_feature_policy: BTreeMap<String, snapshot::FeaturePolicy>,
  pub perceus_ref_safe_mode: bool,
  pub cli_running_mode: CliRunningMode,
}

impl PreprocessPolicyKey {
  fn hash_policy_fields(&self, hasher: &mut Md5) {
    hasher.update([
      u8::from(self.strict_types),
      u8::from(self.static_core_mode),
      u8::from(self.require_assertion_proof),
      u8::from(self.single_pass_proof_mode),
      u8::from(self.deny_migration_warnings),
      u8::from(self.perceus_ref_safe_mode),
      match self.cli_running_mode {
        CliRunningMode::Eval => 0,
        CliRunningMode::Js => 1,
        CliRunningMode::Ir => 2,
      },
      match self.active_entry_target {
        None => 0,
        Some(snapshot::SnapshotTarget::Browser) => 1,
        Some(snapshot::SnapshotTarget::Node) => 2,
        Some(snapshot::SnapshotTarget::Native) => 3,
        Some(snapshot::SnapshotTarget::Wasm) => 4,
      },
    ]);
    for (feature, policy) in &self.active_feature_policy {
      hasher.update(feature.as_bytes());
      hasher.update(b"=");
      hasher.update(policy.as_str().as_bytes());
      hasher.update(b"\0");
    }
  }

  fn cache_bucket_id(&self, external_deps_fingerprint: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(PREPROCESS_CACHE_FORMAT_VERSION.to_le_bytes());
    hasher.update(compiler_fingerprint().as_bytes());
    hasher.update(b"\0");
    hasher.update(external_deps_fingerprint.as_bytes());
    hasher.update(b"\0");
    self.hash_policy_fields(&mut hasher);
    let digest = hex::encode(hasher.finalize());
    digest[..24].to_owned()
  }

  fn project_ns_bucket_id(&self, ns: &str, ns_fingerprint: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(PREPROCESS_CACHE_FORMAT_VERSION.to_le_bytes());
    hasher.update(compiler_fingerprint().as_bytes());
    hasher.update(b"\0proj-ns\0");
    hasher.update(ns.as_bytes());
    hasher.update(b"\0");
    hasher.update(ns_fingerprint.as_bytes());
    hasher.update(b"\0");
    self.hash_policy_fields(&mut hasher);
    let digest = hex::encode(hasher.finalize());
    digest[..24].to_owned()
  }
}

/// RAII guard that flushes any newly recorded clean compiled defs to disk.
pub struct DiskPreprocessCacheFlusher {
  _private: (),
}

impl DiskPreprocessCacheFlusher {
  pub fn new() -> Self {
    Self { _private: () }
  }
}

impl Default for DiskPreprocessCacheFlusher {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for DiskPreprocessCacheFlusher {
  fn drop(&mut self) {
    flush_preprocess_cache();
  }
}

/// Reset in-memory preprocess cache state (used between tests and program reloads).
pub fn reset_preprocess_cache_state() {
  if let Ok(mut runtime) = PREPROCESS_CACHE_RUNTIME.lock() {
    runtime.external_deps_fingerprint = None;
    runtime.project_ns_fingerprints.clear();
    runtime.tainted_namespaces.clear();
    runtime.cache_dir = None;
    runtime.buckets.clear();
    runtime.project_buckets.clear();
  }
}

fn hash_cirru(hasher: &mut Md5, node: &Cirru) {
  match node {
    Cirru::Leaf(s) => {
      hasher.update(b"L");
      hasher.update((s.len() as u64).to_le_bytes());
      hasher.update(s.as_bytes());
    }
    Cirru::List(xs) => {
      hasher.update(b"(");
      hasher.update((xs.len() as u64).to_le_bytes());
      for child in xs {
        hash_cirru(hasher, child);
      }
      hasher.update(b")");
    }
  }
}

fn hash_code_entry(hasher: &mut Md5, entry: &snapshot::CodeEntry) {
  hasher.update(b"doc:");
  hasher.update((entry.doc.len() as u64).to_le_bytes());
  hasher.update(entry.doc.as_bytes());

  let mut tags: Vec<&str> = entry.tags.iter().map(|t| t.ref_str()).collect();
  tags.sort_unstable();
  hasher.update(b"tags:");
  hasher.update((tags.len() as u64).to_le_bytes());
  for tag in tags {
    hasher.update((tag.len() as u64).to_le_bytes());
    hasher.update(tag.as_bytes());
  }

  hasher.update(b"schema:");
  hasher.update([u8::from(snapshot::schema_annotation_is_missing(&entry.schema))]);
  let schema_str = cirru_edn::format(&snapshot::schema_annotation_to_edn(entry.schema.as_ref()), true).unwrap_or_default();
  hasher.update((schema_str.len() as u64).to_le_bytes());
  hasher.update(schema_str.as_bytes());

  hasher.update(b"code:");
  hash_cirru(hasher, &entry.code);

  hasher.update(b"ffi:");
  if let Some(ffi) = &entry.ffi {
    hasher.update([1]);
    let ffi_str = cirru_edn::format(ffi, true).unwrap_or_default();
    hasher.update((ffi_str.len() as u64).to_le_bytes());
    hasher.update(ffi_str.as_bytes());
  } else {
    hasher.update([0]);
  }
}

fn hash_file_in_snap(file: &snapshot::FileInSnapShot) -> String {
  let mut hasher = Md5::new();
  hasher.update(b"ns-content-v1\0");
  hash_cirru(&mut hasher, &file.ns.code);
  let mut def_names: Vec<&str> = file.defs.keys().map(String::as_str).collect();
  def_names.sort_unstable();
  hasher.update((def_names.len() as u64).to_le_bytes());
  for def_name in def_names {
    hasher.update(b"def:");
    hasher.update((def_name.len() as u64).to_le_bytes());
    hasher.update(def_name.as_bytes());
    if let Some(entry) = file.defs.get(def_name) {
      hash_code_entry(&mut hasher, entry);
    }
  }
  hex::encode(hasher.finalize())
}

fn collect_cirru_ns_refs(
  node: &Cirru,
  self_ns: &str,
  all_files: &HashMap<String, snapshot::FileInSnapShot>,
  out: &mut BTreeSet<String>,
) {
  match node {
    Cirru::Leaf(s) => {
      if let Some((prefix, _)) = s.split_once('/')
        && prefix != self_ns
        && !calcit::is_bundled_core_ns(prefix)
        && all_files.contains_key(prefix)
      {
        out.insert(prefix.to_owned());
      }
    }
    Cirru::List(xs) => {
      for child in xs {
        collect_cirru_ns_refs(child, self_ns, all_files, out);
      }
    }
  }
}

fn maybe_insert_qualified_ns(
  qualified: &str,
  self_ns: &str,
  all_files: &HashMap<String, snapshot::FileInSnapShot>,
  out: &mut BTreeSet<String>,
) {
  if let Some((prefix, _)) = qualified.rsplit_once('/')
    && prefix != self_ns
    && !calcit::is_bundled_core_ns(prefix)
    && all_files.contains_key(prefix)
  {
    out.insert(prefix.to_owned());
  }
}

fn collect_schema_ns_refs(
  ty: &CalcitTypeAnnotation,
  self_ns: &str,
  all_files: &HashMap<String, snapshot::FileInSnapShot>,
  out: &mut BTreeSet<String>,
) {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      maybe_insert_qualified_ns(name, self_ns, all_files, out);
      for arg in args.iter() {
        collect_schema_ns_refs(arg, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::Struct(def, args) => {
      if let Some(def_ref) = &def.definition_ref {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
      for arg in args.iter() {
        collect_schema_ns_refs(arg, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::Enum(def, args) => {
      if let Some(def_ref) = def.definition_ref() {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
      for arg in args.iter() {
        collect_schema_ns_refs(arg, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::StructDef(def) => {
      if let Some(def_ref) = &def.definition_ref {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::EnumDef(def) => {
      if let Some(def_ref) = def.definition_ref() {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::Union(def) => {
      if let Some(def_ref) = def.definition_ref() {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::BufList(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => {
      collect_schema_ns_refs(inner, self_ns, all_files, out);
    }
    CalcitTypeAnnotation::Tuple(items) => {
      for item in items.iter() {
        collect_schema_ns_refs(item, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::Map(k, v) => {
      collect_schema_ns_refs(k, self_ns, all_files, out);
      collect_schema_ns_refs(v, self_ns, all_files, out);
    }
    CalcitTypeAnnotation::Fn(fn_annot) => {
      for arg in &fn_annot.arg_types {
        collect_schema_ns_refs(arg, self_ns, all_files, out);
      }
      collect_schema_ns_refs(&fn_annot.return_type, self_ns, all_files, out);
      if let Some(rest) = &fn_annot.rest_type {
        collect_schema_ns_refs(rest, self_ns, all_files, out);
      }
      if let Some(guard) = &fn_annot.guard {
        collect_schema_ns_refs(guard, self_ns, all_files, out);
      }
      for case in fn_annot.cases.iter() {
        for arg in &case.arg_types {
          collect_schema_ns_refs(arg, self_ns, all_files, out);
        }
        collect_schema_ns_refs(&case.return_type, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::AssocType(base, _, args) => {
      collect_schema_ns_refs(base, self_ns, all_files, out);
      for arg in args.iter() {
        collect_schema_ns_refs(arg, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::TraitDef(tr) | CalcitTypeAnnotation::DynTrait(tr) => {
      if let Some(def_ref) = &tr.definition_ref {
        maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
      }
    }
    CalcitTypeAnnotation::TraitSet(traits) => {
      for tr in traits.iter() {
        if let Some(def_ref) = &tr.definition_ref {
          maybe_insert_qualified_ns(def_ref, self_ns, all_files, out);
        }
      }
    }
    _ => {}
  }
}

fn extract_direct_ns_deps(
  ns: &str,
  file: &snapshot::FileInSnapShot,
  all_files: &HashMap<String, snapshot::FileInSnapShot>,
) -> BTreeSet<String> {
  let mut deps = BTreeSet::new();
  if let Ok(import_map) = program::extract_import_map(&file.ns.code, ns) {
    for rule in import_map.values() {
      let target = match rule.as_ref() {
        program::ImportRule::NsAs(t) | program::ImportRule::NsReferDef(t, _) | program::ImportRule::NsDefault(t) => t.as_ref(),
      };
      if target != ns && !calcit::is_bundled_core_ns(target) && all_files.contains_key(target) {
        deps.insert(target.to_owned());
      }
    }
  }
  for entry in file.defs.values() {
    collect_cirru_ns_refs(&entry.code, ns, all_files, &mut deps);
    collect_schema_ns_refs(entry.schema.as_ref(), ns, all_files, &mut deps);
  }
  deps
}

fn transitive_ns_closure(start: &str, direct_deps: &HashMap<&str, BTreeSet<String>>) -> BTreeSet<String> {
  let mut visited = BTreeSet::new();
  let mut queue = VecDeque::new();
  visited.insert(start.to_owned());
  queue.push_back(start.to_owned());
  while let Some(curr) = queue.pop_front() {
    if let Some(deps) = direct_deps.get(curr.as_str()) {
      for dep in deps {
        if visited.insert(dep.clone()) {
          queue.push_back(dep.clone());
        }
      }
    }
  }
  visited
}

/// Compute deterministic content fingerprints for external dependency namespaces
/// and per-namespace transitive dependency closure fingerprints for project namespaces
/// in `snapshot`, incorporating active entry `:type-slots`.
pub fn configure_preprocess_cache_for_snapshot(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  cache_dir_override: Option<PathBuf>,
) {
  if is_disk_cache_disabled() {
    reset_preprocess_cache_state();
    return;
  }

  let mut external_namespaces: Vec<&str> = Vec::new();
  let mut project_ns_list: Vec<&str> = Vec::new();
  for ns in snapshot.files.keys() {
    let ns_str = ns.as_str();
    if ns_str.ends_with(".$meta") || calcit::is_bundled_core_ns(ns_str) {
      continue;
    }
    if project_namespaces.contains(ns_str) {
      project_ns_list.push(ns_str);
    } else {
      external_namespaces.push(ns_str);
    }
  }
  external_namespaces.sort_unstable();
  project_ns_list.sort_unstable();

  if external_namespaces.is_empty() && project_ns_list.is_empty() {
    reset_preprocess_cache_state();
    return;
  }

  let loaded_hashes = LOADED_MODULE_SOURCE_HASHES.read().ok();

  // Compute own content hashes and direct dependency edges for all namespaces needed by
  // project namespace transitive closures (or type-slot targets).
  let mut own_hashes: HashMap<&str, String> = HashMap::with_capacity(external_namespaces.len() + project_ns_list.len());
  let mut direct_deps: HashMap<&str, BTreeSet<String>> = HashMap::with_capacity(external_namespaces.len() + project_ns_list.len());

  for &ns in &project_ns_list {
    if let Some(file) = snapshot.files.get(ns) {
      own_hashes.insert(ns, hash_file_in_snap(file));
      direct_deps.insert(ns, extract_direct_ns_deps(ns, file, &snapshot.files));
    }
  }

  if !project_ns_list.is_empty() {
    for &ns in &external_namespaces {
      if let Some(file) = snapshot.files.get(ns) {
        let own_hash = if let Some(ref map) = loaded_hashes
          && let Some(files) = map.get(ns)
          && !files.is_empty()
        {
          let mut hasher = Md5::new();
          hasher.update(b"ext-ns-files-v1\0");
          hasher.update(ns.as_bytes());
          hasher.update(b"\0");
          for (path, hash) in files {
            hasher.update(path.as_bytes());
            hasher.update(b"=");
            hasher.update(hash.as_bytes());
            hasher.update(b"\0");
          }
          hex::encode(hasher.finalize())
        } else {
          hash_file_in_snap(file)
        };
        own_hashes.insert(ns, own_hash);
        direct_deps.insert(ns, extract_direct_ns_deps(ns, file, &snapshot.files));
      }
    }
  }

  // Compute active entry `:type-slots` fingerprint (covering slot targets and their transitive closures).
  let type_slots_fingerprint = if let Ok(entry) = snapshot.active_entry()
    && !entry.type_slots.is_empty()
  {
    let mut slots: Vec<(&String, &String)> = entry.type_slots.iter().collect();
    slots.sort_unstable();
    let mut hasher = Md5::new();
    hasher.update(b"type-slots-v2\0");
    for (slot, target) in slots {
      hasher.update(slot.as_bytes());
      hasher.update(b"->");
      hasher.update(target.as_bytes());
      if let Some((target_ns, target_def)) = target.rsplit_once('/') {
        if let Some(def_entry) = snapshot.files.get(target_ns).and_then(|file| file.defs.get(target_def)) {
          hasher.update(b"@");
          hash_code_entry(&mut hasher, def_entry);
        }
        if own_hashes.contains_key(target_ns) {
          for dep_ns in transitive_ns_closure(target_ns, &direct_deps) {
            if let Some(h) = own_hashes.get(dep_ns.as_str()) {
              hasher.update(b"|");
              hasher.update(dep_ns.as_bytes());
              hasher.update(b"=");
              hasher.update(h.as_bytes());
            }
          }
        }
      }
      hasher.update(b"\0");
    }
    hex::encode(hasher.finalize())
  } else {
    String::new()
  };

  // Compute combined external dependency fingerprint (Layer 2).
  let external_deps_fingerprint = if !external_namespaces.is_empty() {
    let mut hasher = Md5::new();
    hasher.update(b"ext-deps-v1\0");

    let mut all_covered = loaded_hashes.is_some();
    let mut unique_file_hashes: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ref map) = loaded_hashes {
      for ns in &external_namespaces {
        if let Some(files) = map.get(*ns) {
          for (path, hash) in files {
            unique_file_hashes.insert(path.clone(), hash.clone());
          }
        } else {
          all_covered = false;
          break;
        }
      }
    }

    for ns in &external_namespaces {
      hasher.update(b"ns:");
      hasher.update(ns.as_bytes());
      hasher.update(b"\0");
    }

    if all_covered && !unique_file_hashes.is_empty() {
      hasher.update(b"by-file-hash\0");
      for (path, hash) in &unique_file_hashes {
        hasher.update(path.as_bytes());
        hasher.update(b"=");
        hasher.update(hash.as_bytes());
        hasher.update(b"\0");
      }
    } else {
      hasher.update(b"by-def-rev\0");
      for ns in &external_namespaces {
        if let Some(h) = own_hashes.get(*ns) {
          hasher.update(h.as_bytes());
          hasher.update(b"\0");
        } else if let Some(file) = snapshot.files.get(*ns) {
          hasher.update(hash_file_in_snap(file).as_bytes());
          hasher.update(b"\0");
        }
      }
    }

    if !type_slots_fingerprint.is_empty() {
      hasher.update(b"type-slots:");
      hasher.update(type_slots_fingerprint.as_bytes());
      hasher.update(b"\0");
    }

    Some(hex::encode(hasher.finalize()))
  } else {
    None
  };

  // Compute per-project-namespace transitive closure fingerprints (Layer 3).
  let mut project_ns_fingerprints: HashMap<String, ProjectNamespaceFingerprint> = HashMap::with_capacity(project_ns_list.len());
  for &ns in &project_ns_list {
    let closure_sorted = transitive_ns_closure(ns, &direct_deps);
    let mut hasher = Md5::new();
    hasher.update(b"proj-ns-closure-v1\0");
    hasher.update(ns.as_bytes());
    hasher.update(b"\0");
    for dep_ns in &closure_sorted {
      hasher.update(b"u:");
      hasher.update(dep_ns.as_bytes());
      hasher.update(b"=");
      if let Some(h) = own_hashes.get(dep_ns.as_str()) {
        hasher.update(h.as_bytes());
      }
      hasher.update(b"\0");
    }
    if !type_slots_fingerprint.is_empty() {
      hasher.update(b"type-slots:");
      hasher.update(type_slots_fingerprint.as_bytes());
      hasher.update(b"\0");
    }
    let snapshot_defs = snapshot
      .files
      .get(ns)
      .map(|file| file.defs.keys().cloned().collect())
      .unwrap_or_default();
    project_ns_fingerprints.insert(
      ns.to_owned(),
      ProjectNamespaceFingerprint {
        fingerprint: hex::encode(hasher.finalize()),
        closure: closure_sorted.into_iter().collect(),
        snapshot_defs,
      },
    );
  }

  if let Ok(mut runtime) = PREPROCESS_CACHE_RUNTIME.lock() {
    runtime.external_deps_fingerprint = external_deps_fingerprint;
    runtime.project_ns_fingerprints = project_ns_fingerprints;
    runtime.tainted_namespaces.clear();
    runtime.cache_dir = cache_dir_override;
    runtime.buckets.clear();
    runtime.project_buckets.clear();
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedPreprocessBucketFile {
  format_version: u32,
  compiler_fingerprint: String,
  bucket_id: String,
  entries: BTreeMap<(String, String), CachedCompiledDef>,
}

fn preprocess_bucket_filename(bucket_id: &str) -> String {
  format!("dep-prep-{bucket_id}.rmp")
}

fn project_ns_bucket_filename(bucket_id: &str) -> String {
  format!("proj-prep-{bucket_id}.rmp")
}

fn load_bucket_file_from_disk(cache_dir: &Path, filename: &str, bucket_id: &str) -> BTreeMap<(String, String), CachedCompiledDef> {
  let file_path = cache_dir.join(filename);
  let Ok(bytes) = fs::read(&file_path) else {
    return BTreeMap::new();
  };
  let Ok(parsed) = rmp_serde::from_slice::<CachedPreprocessBucketFile>(&bytes) else {
    return BTreeMap::new();
  };
  if parsed.format_version != PREPROCESS_CACHE_FORMAT_VERSION
    || parsed.compiler_fingerprint != compiler_fingerprint()
    || parsed.bucket_id != bucket_id
  {
    return BTreeMap::new();
  }
  parsed.entries
}

fn load_bucket_from_disk(cache_dir: &Path, bucket_id: &str) -> BTreeMap<(String, String), CachedCompiledDef> {
  load_bucket_file_from_disk(cache_dir, &preprocess_bucket_filename(bucket_id), bucket_id)
}

/// Mark a namespace as tainted for this compilation run (due to errors, warnings, advisories,
/// or side effects), preventing any definitions from this namespace from being persisted to disk.
pub(crate) fn mark_namespace_tainted(ns: &str) {
  if let Ok(mut runtime) = PREPROCESS_CACHE_RUNTIME.lock() {
    runtime.tainted_namespaces.insert(ns.to_owned());
    runtime.project_buckets.retain(|(bucket_ns, _), _| bucket_ns != ns);
    for bucket in runtime.buckets.values_mut() {
      bucket.entries.retain(|(entry_ns, _), _| entry_ns != ns);
    }
  }
}

/// Return `true` when `dep_ns` is covered by `ns`'s transitive dependency closure (or bundled core).
pub(crate) fn is_project_dep_covered(ns: &str, dep_ns: &str) -> bool {
  if calcit::is_bundled_core_ns(dep_ns) {
    return true;
  }
  let Ok(runtime) = PREPROCESS_CACHE_RUNTIME.lock() else {
    return false;
  };
  runtime
    .project_ns_fingerprints
    .get(ns)
    .is_some_and(|fp| fp.closure.contains(dep_ns))
}

/// Look up a cached preprocessed definition for `(ns, def)` (either project namespace or external dependency).
/// Returns the hydrated [`program::CompiledDefPayload`] and its direct dependency `(ns, def)` names.
pub(crate) fn try_load_cached_def(
  ns: &str,
  def: &str,
  policy_key: &PreprocessPolicyKey,
) -> Option<(program::CompiledDefPayload, Vec<(String, String)>)> {
  if is_disk_cache_disabled() || is_synthetic_runtime_def(def) {
    return None;
  }

  let cached_entry = {
    let mut runtime = PREPROCESS_CACHE_RUNTIME.lock().ok()?;
    if runtime.tainted_namespaces.contains(ns) {
      return None;
    }
    let cache_dir = active_preprocess_cache_directory(runtime.cache_dir.as_deref());
    if let Some(ns_fp) = runtime.project_ns_fingerprints.get(ns).cloned() {
      if !ns_fp.snapshot_defs.contains(def) {
        return None;
      }
      let bucket_id = policy_key.project_ns_bucket_id(ns, &ns_fp.fingerprint);
      let bucket_key = (ns.to_owned(), bucket_id.clone());
      let bucket = runtime.project_buckets.entry(bucket_key).or_insert_with(|| PreprocessCacheBucket {
        entries: load_bucket_file_from_disk(&cache_dir, &project_ns_bucket_filename(&bucket_id), &bucket_id),
        dirty: false,
      });
      bucket.entries.get(&(ns.to_owned(), def.to_owned())).cloned()?
    } else {
      let ext_fp = runtime.external_deps_fingerprint.clone()?;
      let bucket_id = policy_key.cache_bucket_id(&ext_fp);
      let bucket = runtime.buckets.entry(bucket_id.clone()).or_insert_with(|| PreprocessCacheBucket {
        entries: load_bucket_from_disk(&cache_dir, &bucket_id),
        dirty: false,
      });
      bucket.entries.get(&(ns.to_owned(), def.to_owned())).cloned()?
    }
  };

  let source_code = program::lookup_def_code(ns, def)?;
  let schema = program::lookup_def_schema(ns, def);
  let doc: Arc<str> = program::lookup_def_doc(ns, def).map(Arc::from).unwrap_or_else(|| Arc::from(""));
  let examples = program::lookup_def_examples(ns, def).unwrap_or_default();

  let preprocessed_code = cached_entry.preprocessed_code.to_calcit()?;
  let proven_guard = match cached_entry.proven_guard {
    Some(guard) => Some(guard.to_type_annotation()?),
    None => None,
  };
  let codegen_form = preprocessed_code.to_owned();
  let deps = program::collect_compiled_deps(&codegen_form);

  let payload = program::CompiledDefPayload {
    version_id: 0,
    preprocessed_code,
    codegen_form,
    deps,
    type_summary: cached_entry.type_summary.map(Arc::from),
    source_code: Some(source_code),
    schema,
    proven_guard,
    synthesized_impl: None,
    doc,
    examples,
  };

  Some((payload, cached_entry.dep_names))
}

/// Record a cleanly compiled definition (project namespace or external dependency) into the in-memory cache buffer.
pub(crate) fn record_compiled_def(ns: &str, def: &str, policy_key: &PreprocessPolicyKey, compiled: &program::CompiledDef) {
  if is_disk_cache_disabled() || compiled.synthesized_impl.is_some() || is_synthetic_runtime_def(def) {
    return;
  }

  let Some(cached_entry) = CachedCompiledDef::from_compiled_def(compiled) else {
    return;
  };

  let Ok(mut runtime) = PREPROCESS_CACHE_RUNTIME.lock() else {
    return;
  };
  if runtime.tainted_namespaces.contains(ns) {
    return;
  }
  let cache_dir = active_preprocess_cache_directory(runtime.cache_dir.as_deref());
  let key = (ns.to_owned(), def.to_owned());

  if let Some(ns_fp) = runtime.project_ns_fingerprints.get(ns).cloned() {
    if !ns_fp.snapshot_defs.contains(def) {
      return;
    }
    let bucket_id = policy_key.project_ns_bucket_id(ns, &ns_fp.fingerprint);
    let bucket_key = (ns.to_owned(), bucket_id.clone());
    let bucket = runtime.project_buckets.entry(bucket_key).or_insert_with(|| PreprocessCacheBucket {
      entries: load_bucket_file_from_disk(&cache_dir, &project_ns_bucket_filename(&bucket_id), &bucket_id),
      dirty: false,
    });
    if bucket.entries.get(&key) != Some(&cached_entry) {
      bucket.entries.insert(key, cached_entry);
      bucket.dirty = true;
    }
  } else if let Some(ext_fp) = runtime.external_deps_fingerprint.clone() {
    let bucket_id = policy_key.cache_bucket_id(&ext_fp);
    let bucket = runtime.buckets.entry(bucket_id.clone()).or_insert_with(|| PreprocessCacheBucket {
      entries: load_bucket_from_disk(&cache_dir, &bucket_id),
      dirty: false,
    });
    if bucket.entries.get(&key) != Some(&cached_entry) {
      bucket.entries.insert(key, cached_entry);
      bucket.dirty = true;
    }
  }
}

/// Atomically persist all dirty preprocess cache buckets (external deps and clean project namespaces) to disk.
pub fn flush_preprocess_cache() {
  if is_disk_cache_disabled() {
    return;
  }
  let to_write: Vec<(PathBuf, String, CachedPreprocessBucketFile)> = {
    let Ok(mut runtime) = PREPROCESS_CACHE_RUNTIME.lock() else {
      return;
    };
    if runtime.external_deps_fingerprint.is_none() && runtime.project_ns_fingerprints.is_empty() {
      return;
    }
    let cache_dir = active_preprocess_cache_directory(runtime.cache_dir.as_deref());
    let tainted = runtime.tainted_namespaces.clone();
    let mut out = Vec::new();
    for (bucket_id, bucket) in &mut runtime.buckets {
      if !bucket.dirty || bucket.entries.is_empty() {
        continue;
      }
      bucket.dirty = false;
      out.push((
        cache_dir.clone(),
        preprocess_bucket_filename(bucket_id),
        CachedPreprocessBucketFile {
          format_version: PREPROCESS_CACHE_FORMAT_VERSION,
          compiler_fingerprint: compiler_fingerprint().to_owned(),
          bucket_id: bucket_id.clone(),
          entries: bucket.entries.clone(),
        },
      ));
    }
    for ((bucket_ns, bucket_id), bucket) in &mut runtime.project_buckets {
      if !bucket.dirty || bucket.entries.is_empty() || tainted.contains(bucket_ns) {
        continue;
      }
      bucket.dirty = false;
      out.push((
        cache_dir.clone(),
        project_ns_bucket_filename(bucket_id),
        CachedPreprocessBucketFile {
          format_version: PREPROCESS_CACHE_FORMAT_VERSION,
          compiler_fingerprint: compiler_fingerprint().to_owned(),
          bucket_id: bucket_id.clone(),
          entries: bucket.entries.clone(),
        },
      ));
    }
    out
  };

  for (cache_dir, filename, payload) in to_write {
    if let Ok(bytes) = rmp_serde::to_vec(&payload) {
      let _ = atomic_write_bytes(&cache_dir, &filename, &bytes);
    }
  }
}

// ---------------------------------------------------------------------------
// Lossless Serializable Representation of Preprocessed `CompiledDef`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedCompiledDef {
  preprocessed_code: CachedCalcit,
  dep_names: Vec<(String, String)>,
  type_summary: Option<String>,
  proven_guard: Option<CachedTypeAnnotation>,
}

impl CachedCompiledDef {
  fn from_compiled_def(compiled: &program::CompiledDef) -> Option<Self> {
    let preprocessed_code = CachedCalcit::from_calcit(&compiled.preprocessed_code)?;
    let proven_guard = match &compiled.proven_guard {
      Some(guard) => Some(CachedTypeAnnotation::from_type_annotation(guard)?),
      None => None,
    };
    let mut dep_names: Vec<(String, String)> = program::collect_compiled_dep_names(&compiled.codegen_form)
      .into_iter()
      .map(|(ns, def)| (ns.to_string(), def.to_string()))
      .collect();
    dep_names.sort();
    dep_names.dedup();
    Some(Self {
      preprocessed_code,
      dep_names,
      type_summary: compiled.type_summary.as_ref().map(|s| s.to_string()),
      proven_guard,
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedImportInfo {
  NsAs { at_ns: String, at_def: String, alias: String },
  NsReferDef { at_ns: String, at_def: String },
  Core { at_ns: String },
  JsDefault { alias: String, at_ns: String, at_def: String },
  SameFile { at_def: String },
}

impl CachedImportInfo {
  fn from_import_info(info: &ImportInfo) -> Self {
    match info {
      ImportInfo::NsAs { at_ns, at_def, alias } => Self::NsAs {
        at_ns: at_ns.to_string(),
        at_def: at_def.to_string(),
        alias: alias.to_string(),
      },
      ImportInfo::NsReferDef { at_ns, at_def } => Self::NsReferDef {
        at_ns: at_ns.to_string(),
        at_def: at_def.to_string(),
      },
      ImportInfo::Core { at_ns } => Self::Core { at_ns: at_ns.to_string() },
      ImportInfo::JsDefault { alias, at_ns, at_def } => Self::JsDefault {
        alias: alias.to_string(),
        at_ns: at_ns.to_string(),
        at_def: at_def.to_string(),
      },
      ImportInfo::SameFile { at_def } => Self::SameFile {
        at_def: at_def.to_string(),
      },
    }
  }

  fn to_import_info(&self) -> Arc<ImportInfo> {
    Arc::new(match self {
      Self::NsAs { at_ns, at_def, alias } => ImportInfo::NsAs {
        at_ns: Arc::from(at_ns.as_str()),
        at_def: Arc::from(at_def.as_str()),
        alias: Arc::from(alias.as_str()),
      },
      Self::NsReferDef { at_ns, at_def } => ImportInfo::NsReferDef {
        at_ns: Arc::from(at_ns.as_str()),
        at_def: Arc::from(at_def.as_str()),
      },
      Self::Core { at_ns } => ImportInfo::Core {
        at_ns: Arc::from(at_ns.as_str()),
      },
      Self::JsDefault { alias, at_ns, at_def } => ImportInfo::JsDefault {
        alias: Arc::from(alias.as_str()),
        at_ns: Arc::from(at_ns.as_str()),
        at_def: Arc::from(at_def.as_str()),
      },
      Self::SameFile { at_def } => ImportInfo::SameFile {
        at_def: Arc::from(at_def.as_str()),
      },
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedNumberBinaryOp {
  Add,
  Subtract,
  Multiply,
  Divide,
  Remainder,
  LessThan,
  GreaterThan,
}

impl From<CalcitNumberBinaryOp> for CachedNumberBinaryOp {
  fn from(op: CalcitNumberBinaryOp) -> Self {
    match op {
      CalcitNumberBinaryOp::Add => Self::Add,
      CalcitNumberBinaryOp::Subtract => Self::Subtract,
      CalcitNumberBinaryOp::Multiply => Self::Multiply,
      CalcitNumberBinaryOp::Divide => Self::Divide,
      CalcitNumberBinaryOp::Remainder => Self::Remainder,
      CalcitNumberBinaryOp::LessThan => Self::LessThan,
      CalcitNumberBinaryOp::GreaterThan => Self::GreaterThan,
    }
  }
}

impl From<CachedNumberBinaryOp> for CalcitNumberBinaryOp {
  fn from(op: CachedNumberBinaryOp) -> Self {
    match op {
      CachedNumberBinaryOp::Add => Self::Add,
      CachedNumberBinaryOp::Subtract => Self::Subtract,
      CachedNumberBinaryOp::Multiply => Self::Multiply,
      CachedNumberBinaryOp::Divide => Self::Divide,
      CachedNumberBinaryOp::Remainder => Self::Remainder,
      CachedNumberBinaryOp::LessThan => Self::LessThan,
      CachedNumberBinaryOp::GreaterThan => Self::GreaterThan,
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedCallKind {
  Normal,
  NumberBinary(CachedNumberBinaryOp),
  GeneratedFnHint,
  TypedFnHint(Box<CachedFnTypeAnnotation>, bool),
  LoweredUnionPredicate,
}

impl CachedCallKind {
  fn from_call_kind(kind: &CalcitCallKind) -> Option<Self> {
    Some(match kind {
      CalcitCallKind::Normal => Self::Normal,
      CalcitCallKind::NumberBinary(op) => Self::NumberBinary((*op).into()),
      CalcitCallKind::GeneratedFnHint => Self::GeneratedFnHint,
      CalcitCallKind::TypedFnHint(fn_annot, flag) => {
        Self::TypedFnHint(Box::new(CachedFnTypeAnnotation::from_fn_annotation(fn_annot)?), *flag)
      }
      CalcitCallKind::LoweredUnionPredicate => Self::LoweredUnionPredicate,
    })
  }

  fn to_call_kind(&self) -> Option<CalcitCallKind> {
    Some(match self {
      Self::Normal => CalcitCallKind::Normal,
      Self::NumberBinary(op) => CalcitCallKind::NumberBinary(op.clone().into()),
      Self::GeneratedFnHint => CalcitCallKind::GeneratedFnHint,
      Self::TypedFnHint(fn_annot, flag) => CalcitCallKind::TypedFnHint(Arc::new(fn_annot.to_fn_annotation()?), *flag),
      Self::LoweredUnionPredicate => CalcitCallKind::LoweredUnionPredicate,
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedMethodKind {
  Invoke(CachedTypeAnnotation),
  InvokeNative,
  InvokeNativeOptional,
  TagAccess,
  ExternalAccess(CachedTypeAnnotation),
  ExternalGet(CachedTypeAnnotation),
  ExternalSet(CachedTypeAnnotation),
  ExternalInvoke(CachedTypeAnnotation),
  Access,
  AccessOptional,
}

impl CachedMethodKind {
  fn from_method_kind(kind: &MethodKind) -> Option<Self> {
    Some(match kind {
      MethodKind::Invoke(ty) => Self::Invoke(CachedTypeAnnotation::from_type_annotation(ty)?),
      MethodKind::InvokeNative => Self::InvokeNative,
      MethodKind::InvokeNativeOptional => Self::InvokeNativeOptional,
      MethodKind::TagAccess => Self::TagAccess,
      MethodKind::ExternalAccess(ty) => Self::ExternalAccess(CachedTypeAnnotation::from_type_annotation(ty)?),
      MethodKind::ExternalGet(ty) => Self::ExternalGet(CachedTypeAnnotation::from_type_annotation(ty)?),
      MethodKind::ExternalSet(ty) => Self::ExternalSet(CachedTypeAnnotation::from_type_annotation(ty)?),
      MethodKind::ExternalInvoke(ty) => Self::ExternalInvoke(CachedTypeAnnotation::from_type_annotation(ty)?),
      MethodKind::Access => Self::Access,
      MethodKind::AccessOptional => Self::AccessOptional,
    })
  }

  fn to_method_kind(&self) -> Option<MethodKind> {
    Some(match self {
      Self::Invoke(ty) => MethodKind::Invoke(ty.to_type_annotation()?),
      Self::InvokeNative => MethodKind::InvokeNative,
      Self::InvokeNativeOptional => MethodKind::InvokeNativeOptional,
      Self::TagAccess => MethodKind::TagAccess,
      Self::ExternalAccess(ty) => MethodKind::ExternalAccess(ty.to_type_annotation()?),
      Self::ExternalGet(ty) => MethodKind::ExternalGet(ty.to_type_annotation()?),
      Self::ExternalSet(ty) => MethodKind::ExternalSet(ty.to_type_annotation()?),
      Self::ExternalInvoke(ty) => MethodKind::ExternalInvoke(ty.to_type_annotation()?),
      Self::Access => MethodKind::Access,
      Self::AccessOptional => MethodKind::AccessOptional,
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedCalcit {
  Nil,
  Unit,
  Bool(bool),
  Number(u64),
  Symbol {
    sym: String,
    at_ns: String,
    at_def: String,
    location: Option<Vec<u16>>,
  },
  Local {
    sym: String,
    at_ns: String,
    at_def: String,
    location: Option<Vec<u16>>,
    type_info: CachedTypeAnnotation,
  },
  Import {
    ns: String,
    def: String,
    info: CachedImportInfo,
  },
  Registered(String),
  Tag(String),
  Str(String),
  Thunk {
    code: Box<CachedCalcit>,
    ns: String,
    def: String,
  },
  Buffer(Vec<u8>),
  CirruQuote(Cirru),
  Recur(Vec<CachedCalcit>),
  ListVector(Vec<CachedCalcit>),
  ListCall(Vec<CachedCalcit>, CachedCallKind),
  ListFinger(Vec<CachedCalcit>),
  Set(Vec<CachedCalcit>),
  Map(Vec<(CachedCalcit, CachedCalcit)>),
  Proc(String),
  Syntax(String, String),
  Method(String, CachedMethodKind),
  RawCodeJs(String),
}

impl CachedCalcit {
  fn from_calcit(value: &Calcit) -> Option<Self> {
    Some(match value {
      Calcit::Nil => Self::Nil,
      Calcit::Unit => Self::Unit,
      Calcit::Bool(b) => Self::Bool(*b),
      Calcit::Number(n) => Self::Number(n.to_bits()),
      Calcit::Symbol { sym, info, location } => Self::Symbol {
        sym: sym.to_string(),
        at_ns: info.at_ns.to_string(),
        at_def: info.at_def.to_string(),
        location: location.as_ref().map(|loc| loc.as_ref().clone()),
      },
      Calcit::Local(local) => Self::Local {
        sym: local.sym.to_string(),
        at_ns: local.info.at_ns.to_string(),
        at_def: local.info.at_def.to_string(),
        location: local.location.as_ref().map(|loc| loc.as_ref().clone()),
        type_info: CachedTypeAnnotation::from_type_annotation(&local.type_info)?,
      },
      Calcit::Import(import) => Self::Import {
        ns: import.ns.to_string(),
        def: import.def.to_string(),
        info: CachedImportInfo::from_import_info(&import.info),
      },
      Calcit::Registered(name) => Self::Registered(name.to_string()),
      Calcit::Tag(tag) => Self::Tag(tag.ref_str().to_owned()),
      Calcit::Str(s) => Self::Str(s.to_string()),
      Calcit::Thunk(CalcitThunk::Code { code, info }) => Self::Thunk {
        code: Box::new(Self::from_calcit(code)?),
        ns: info.ns.to_string(),
        def: info.def.to_string(),
      },
      Calcit::Buffer(bytes) => Self::Buffer(bytes.to_vec()),
      Calcit::CirruQuote(cirru) => Self::CirruQuote(cirru.clone()),
      Calcit::Recur(xs) => {
        let mut items = Vec::with_capacity(xs.len());
        for item in xs {
          items.push(Self::from_calcit(item)?);
        }
        Self::Recur(items)
      }
      Calcit::List(list) => match list.as_ref() {
        CalcitList::Vector(xs) => {
          let mut items = Vec::with_capacity(xs.len());
          for item in xs {
            items.push(Self::from_calcit(item)?);
          }
          Self::ListVector(items)
        }
        CalcitList::Call(xs, kind) => {
          let mut items = Vec::with_capacity(xs.len());
          for item in xs {
            items.push(Self::from_calcit(item)?);
          }
          Self::ListCall(items, CachedCallKind::from_call_kind(kind)?)
        }
        CalcitList::List(fv) => {
          let mut items = Vec::with_capacity(fv.len());
          for item in fv.iter() {
            items.push(Self::from_calcit(item)?);
          }
          Self::ListFinger(items)
        }
      },
      Calcit::Set(set) => {
        let mut items = Vec::with_capacity(set.size());
        for item in set.iter() {
          items.push(Self::from_calcit(item)?);
        }
        Self::Set(items)
      }
      Calcit::Map(map) => {
        let mut entries = Vec::with_capacity(map.size());
        for (k, v) in map.iter() {
          entries.push((Self::from_calcit(k)?, Self::from_calcit(v)?));
        }
        Self::Map(entries)
      }
      Calcit::Proc(proc) => Self::Proc(proc.as_ref().to_owned()),
      Calcit::Syntax(syntax, ns) => Self::Syntax(syntax.as_ref().to_owned(), ns.to_string()),
      Calcit::Method(name, kind) => Self::Method(name.to_string(), CachedMethodKind::from_method_kind(kind)?),
      Calcit::RawCode(RawCodeType::Js, code) => Self::RawCodeJs(code.to_string()),
      // Runtime-evaluated or opaque handles (e.g. DataShapeGraph AnyRef) are not cached.
      Calcit::Ref(..)
      | Calcit::Enum(..)
      | Calcit::BufList(..)
      | Calcit::Struct(..)
      | Calcit::StructDef(..)
      | Calcit::EnumDef(..)
      | Calcit::UnionDef(..)
      | Calcit::Trait(..)
      | Calcit::DynTrait(..)
      | Calcit::Impl(..)
      | Calcit::Macro { .. }
      | Calcit::Fn { .. }
      | Calcit::AnyBox(..)
      | Calcit::AnyRef(..) => return None,
    })
  }

  fn to_calcit(&self) -> Option<Calcit> {
    Some(match self {
      Self::Nil => Calcit::Nil,
      Self::Unit => Calcit::Unit,
      Self::Bool(b) => Calcit::Bool(*b),
      Self::Number(bits) => Calcit::Number(f64::from_bits(*bits)),
      Self::Symbol {
        sym,
        at_ns,
        at_def,
        location,
      } => Calcit::Symbol {
        sym: Arc::from(sym.as_str()),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from(at_ns.as_str()),
          at_def: Arc::from(at_def.as_str()),
        }),
        location: location.as_ref().map(|loc| Arc::new(loc.clone())),
      },
      Self::Local {
        sym,
        at_ns,
        at_def,
        location,
        type_info,
      } => {
        let sym_arc: Arc<str> = Arc::from(sym.as_str());
        // Re-intern local variable index for this process.
        let idx = CalcitLocal::track_sym(&sym_arc);
        Calcit::Local(CalcitLocal {
          idx,
          sym: sym_arc,
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from(at_ns.as_str()),
            at_def: Arc::from(at_def.as_str()),
          }),
          location: location.as_ref().map(|loc| Arc::new(loc.clone())),
          type_info: type_info.to_type_annotation()?,
        })
      }
      Self::Import { ns, def, info } => {
        let def_id = program::lookup_def_id(ns, def).map(|id| id.0);
        Calcit::Import(CalcitImport {
          ns: Arc::from(ns.as_str()),
          def: Arc::from(def.as_str()),
          info: info.to_import_info(),
          def_id,
        })
      }
      Self::Registered(name) => Calcit::Registered(Arc::from(name.as_str())),
      Self::Tag(tag) => Calcit::Tag(EdnTag::new(tag.as_str())),
      Self::Str(s) => Calcit::Str(Arc::from(s.as_str())),
      Self::Thunk { code, ns, def } => Calcit::Thunk(CalcitThunk::Code {
        code: Arc::new(code.to_calcit()?),
        info: Arc::new(CalcitThunkInfo {
          ns: Arc::from(ns.as_str()),
          def: Arc::from(def.as_str()),
        }),
      }),
      Self::Buffer(bytes) => Calcit::Buffer(Arc::from(bytes.as_slice())),
      Self::CirruQuote(cirru) => Calcit::CirruQuote(cirru.clone()),
      Self::Recur(xs) => {
        let mut items = Vec::with_capacity(xs.len());
        for item in xs {
          items.push(item.to_calcit()?);
        }
        Calcit::Recur(items)
      }
      Self::ListVector(xs) => {
        let mut items = Vec::with_capacity(xs.len());
        for item in xs {
          items.push(item.to_calcit()?);
        }
        Calcit::List(Arc::new(CalcitList::Vector(items)))
      }
      Self::ListCall(xs, kind) => {
        let mut items = Vec::with_capacity(xs.len());
        for item in xs {
          items.push(item.to_calcit()?);
        }
        Calcit::List(Arc::new(CalcitList::Call(items, kind.to_call_kind()?)))
      }
      Self::ListFinger(xs) => {
        let mut fv = FingerVec::new();
        for item in xs {
          fv = fv.push_right(item.to_calcit()?);
        }
        Calcit::List(Arc::new(CalcitList::List(fv)))
      }
      Self::Set(xs) => {
        let mut set = rpds::HashTrieSetSync::new_sync();
        for item in xs {
          set.insert_mut(item.to_calcit()?);
        }
        Calcit::Set(set)
      }
      Self::Map(entries) => {
        let mut map = rpds::HashTrieMapSync::new_sync();
        for (k, v) in entries {
          map.insert_mut(k.to_calcit()?, v.to_calcit()?);
        }
        Calcit::Map(map)
      }
      Self::Proc(name) => Calcit::Proc(name.parse::<CalcitProc>().ok()?),
      Self::Syntax(name, ns) => Calcit::Syntax(name.parse::<CalcitSyntax>().ok()?, Arc::from(ns.as_str())),
      Self::Method(name, kind) => Calcit::Method(Arc::from(name.as_str()), kind.to_method_kind()?),
      Self::RawCodeJs(code) => Calcit::RawCode(RawCodeType::Js, Arc::from(code.as_str())),
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedFnTypeAnnotation {
  generics: Vec<String>,
  arg_types: Vec<CachedTypeAnnotation>,
  return_type: CachedTypeAnnotation,
  is_macro: bool,
  rest_type: Option<CachedTypeAnnotation>,
  features: Vec<String>,
  runtime_arity: Option<(usize, Option<usize>)>,
  open_reason: Option<String>,
  guard: Option<CachedTypeAnnotation>,
  cases: Vec<CachedFnTypeAnnotation>,
}

impl CachedFnTypeAnnotation {
  fn from_fn_annotation(annot: &CalcitFnTypeAnnotation) -> Option<Self> {
    // Skip functions with trait where_bounds to avoid lossy trait serialization.
    if !annot.where_bounds.is_empty() {
      return None;
    }
    let mut arg_types = Vec::with_capacity(annot.arg_types.len());
    for arg in &annot.arg_types {
      arg_types.push(CachedTypeAnnotation::from_type_annotation(arg)?);
    }
    let return_type = CachedTypeAnnotation::from_type_annotation(&annot.return_type)?;
    let rest_type = match &annot.rest_type {
      Some(rest) => Some(CachedTypeAnnotation::from_type_annotation(rest)?),
      None => None,
    };
    let guard = match &annot.guard {
      Some(g) => Some(CachedTypeAnnotation::from_type_annotation(g)?),
      None => None,
    };
    let mut cases = Vec::with_capacity(annot.cases.len());
    for case in annot.cases.iter() {
      cases.push(Self::from_fn_annotation(case)?);
    }
    let mut features: Vec<String> = annot.features.iter().map(|t| t.ref_str().to_owned()).collect();
    features.sort();
    Some(Self {
      generics: annot.generics.iter().map(|g| g.to_string()).collect(),
      arg_types,
      return_type,
      is_macro: matches!(annot.fn_kind, SchemaKind::Macro),
      rest_type,
      features,
      runtime_arity: annot.runtime_arity.map(|a| (a.min, a.max)),
      open_reason: annot.open_reason.0.map(|r| r.as_str().to_owned()),
      guard,
      cases,
    })
  }

  fn to_fn_annotation(&self) -> Option<CalcitFnTypeAnnotation> {
    let mut arg_types = Vec::with_capacity(self.arg_types.len());
    for arg in &self.arg_types {
      arg_types.push(arg.to_type_annotation()?);
    }
    let return_type = self.return_type.to_type_annotation()?;
    let rest_type = match &self.rest_type {
      Some(rest) => Some(rest.to_type_annotation()?),
      None => None,
    };
    let guard = match &self.guard {
      Some(g) => Some(g.to_type_annotation()?),
      None => None,
    };
    let mut cases = Vec::with_capacity(self.cases.len());
    for case in &self.cases {
      cases.push(Arc::new(case.to_fn_annotation()?));
    }
    let features: HashSet<EdnTag> = self.features.iter().map(|f| EdnTag::new(f.as_str())).collect();
    let open_reason = match &self.open_reason {
      Some(name) => FnOpenReasonNote(Some(FnOpenReason::parse(name)?)),
      None => FnOpenReasonNote(None),
    };
    Some(CalcitFnTypeAnnotation {
      generics: Arc::new(self.generics.iter().map(|g| Arc::from(g.as_str())).collect()),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type,
      fn_kind: if self.is_macro { SchemaKind::Macro } else { SchemaKind::Fn },
      rest_type,
      features: Arc::new(features),
      runtime_arity: self.runtime_arity.map(|(min, max)| ProcArity { min, max }),
      open_reason,
      guard,
      cases: Arc::new(cases),
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum CachedTypeAnnotation {
  Never,
  Bool,
  Number,
  Numeric(String),
  String,
  Symbol,
  Tag,
  List(Box<CachedTypeAnnotation>),
  Tuple(Vec<CachedTypeAnnotation>),
  Map(Box<CachedTypeAnnotation>, Box<CachedTypeAnnotation>),
  DynFn,
  Method,
  Fn(Box<CachedFnTypeAnnotation>),
  Set(Box<CachedTypeAnnotation>),
  Ref(Box<CachedTypeAnnotation>, Option<String>),
  Buffer,
  BufList(Box<CachedTypeAnnotation>),
  CirruQuote,
  Variadic(Box<CachedTypeAnnotation>),
  OpenFamily(String),
  DynamicMissing,
  DynamicExplicit,
  Nullable(Box<CachedTypeAnnotation>),
  JsPromise(Box<CachedTypeAnnotation>),
  StructRef(String, Vec<CachedTypeAnnotation>),
  EnumRef(String, Vec<CachedTypeAnnotation>),
  StructDefRef(String),
  EnumDefRef(String),
  UnionRef(String),
  TypeVar(String),
  TypeRef(String, Vec<CachedTypeAnnotation>),
  Nil,
  Unit,
  JsObject,
  FfiResource,
  Any,
  TypeSlot(String),
  AssocType(Box<CachedTypeAnnotation>, String, Vec<CachedTypeAnnotation>),
}

impl CachedTypeAnnotation {
  fn from_type_annotation(ty: &Arc<CalcitTypeAnnotation>) -> Option<Self> {
    Some(match ty.as_ref() {
      CalcitTypeAnnotation::Never => Self::Never,
      CalcitTypeAnnotation::Bool => Self::Bool,
      CalcitTypeAnnotation::Number => Self::Number,
      CalcitTypeAnnotation::Numeric(kind) => Self::Numeric(kind.canonical_name().to_owned()),
      CalcitTypeAnnotation::String => Self::String,
      CalcitTypeAnnotation::Symbol => Self::Symbol,
      CalcitTypeAnnotation::Tag => Self::Tag,
      CalcitTypeAnnotation::List(inner) => Self::List(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::Tuple(items) => {
        let mut out = Vec::with_capacity(items.len());
        for item in items.iter() {
          out.push(Self::from_type_annotation(item)?);
        }
        Self::Tuple(out)
      }
      CalcitTypeAnnotation::Map(k, v) => Self::Map(Box::new(Self::from_type_annotation(k)?), Box::new(Self::from_type_annotation(v)?)),
      CalcitTypeAnnotation::DynFn => Self::DynFn,
      CalcitTypeAnnotation::Method => Self::Method,
      CalcitTypeAnnotation::Fn(fn_annot) => Self::Fn(Box::new(CachedFnTypeAnnotation::from_fn_annotation(fn_annot)?)),
      CalcitTypeAnnotation::Set(inner) => Self::Set(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::Ref(inner, note) => {
        Self::Ref(Box::new(Self::from_type_annotation(inner)?), note.0.map(|r| r.as_str().to_owned()))
      }
      CalcitTypeAnnotation::Buffer => Self::Buffer,
      CalcitTypeAnnotation::BufList(inner) => Self::BufList(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::CirruQuote => Self::CirruQuote,
      CalcitTypeAnnotation::Variadic(inner) => Self::Variadic(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::OpenFamily(family) => Self::OpenFamily(family.tag_name().to_owned()),
      CalcitTypeAnnotation::Dynamic => {
        if snapshot::schema_annotation_is_missing(ty) {
          Self::DynamicMissing
        } else {
          Self::DynamicExplicit
        }
      }
      CalcitTypeAnnotation::Nullable(inner) => Self::Nullable(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::JsPromise(inner) => Self::JsPromise(Box::new(Self::from_type_annotation(inner)?)),
      CalcitTypeAnnotation::Struct(def, args) => {
        let def_ref = def.definition_ref.as_ref()?.to_string();
        let mut cached_args = Vec::with_capacity(args.len());
        for arg in args.iter() {
          cached_args.push(Self::from_type_annotation(arg)?);
        }
        Self::StructRef(def_ref, cached_args)
      }
      CalcitTypeAnnotation::Enum(def, args) => {
        let def_ref = def.definition_ref()?.to_string();
        let mut cached_args = Vec::with_capacity(args.len());
        for arg in args.iter() {
          cached_args.push(Self::from_type_annotation(arg)?);
        }
        Self::EnumRef(def_ref, cached_args)
      }
      CalcitTypeAnnotation::StructDef(def) => Self::StructDefRef(def.definition_ref.as_ref()?.to_string()),
      CalcitTypeAnnotation::EnumDef(def) => Self::EnumDefRef(def.definition_ref()?.to_string()),
      CalcitTypeAnnotation::Union(def) => Self::UnionRef(def.definition_ref()?.to_string()),
      CalcitTypeAnnotation::TypeVar(name) => {
        // Skip alpha-renamed lexical binders that carry process-local counter IDs.
        if name.starts_with("#lexical:") {
          return None;
        }
        Self::TypeVar(name.to_string())
      }
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let mut cached_args = Vec::with_capacity(args.len());
        for arg in args.iter() {
          cached_args.push(Self::from_type_annotation(arg)?);
        }
        Self::TypeRef(name.to_string(), cached_args)
      }
      CalcitTypeAnnotation::Nil => Self::Nil,
      CalcitTypeAnnotation::Unit => Self::Unit,
      CalcitTypeAnnotation::JsObject => Self::JsObject,
      CalcitTypeAnnotation::FfiResource => Self::FfiResource,
      CalcitTypeAnnotation::Any => Self::Any,
      CalcitTypeAnnotation::TypeSlot(name) => Self::TypeSlot(name.to_string()),
      CalcitTypeAnnotation::AssocType(base, assoc, args) => {
        let mut cached_args = Vec::with_capacity(args.len());
        for arg in args.iter() {
          cached_args.push(Self::from_type_annotation(arg)?);
        }
        Self::AssocType(Box::new(Self::from_type_annotation(base)?), assoc.ref_str().to_owned(), cached_args)
      }
      // Trait/Impl/Macro/Syntax annotations stay cold-compiled to preserve exact vtable & bound identity.
      CalcitTypeAnnotation::Macro(_)
      | CalcitTypeAnnotation::Syntax(_)
      | CalcitTypeAnnotation::TraitDef(_)
      | CalcitTypeAnnotation::ImplDef(_)
      | CalcitTypeAnnotation::DynTrait(_)
      | CalcitTypeAnnotation::TraitSet(_) => return None,
    })
  }

  fn to_type_annotation(&self) -> Option<Arc<CalcitTypeAnnotation>> {
    Some(match self {
      Self::Never => Arc::new(CalcitTypeAnnotation::Never),
      Self::Bool => Arc::new(CalcitTypeAnnotation::Bool),
      Self::Number => Arc::new(CalcitTypeAnnotation::Number),
      Self::Numeric(name) => Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::from_name(name)?)),
      Self::String => Arc::new(CalcitTypeAnnotation::String),
      Self::Symbol => Arc::new(CalcitTypeAnnotation::Symbol),
      Self::Tag => Arc::new(CalcitTypeAnnotation::Tag),
      Self::List(inner) => Arc::new(CalcitTypeAnnotation::List(inner.to_type_annotation()?)),
      Self::Tuple(items) => {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
          out.push(item.to_type_annotation()?);
        }
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(out)))
      }
      Self::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(k.to_type_annotation()?, v.to_type_annotation()?)),
      Self::DynFn => Arc::new(CalcitTypeAnnotation::DynFn),
      Self::Method => Arc::new(CalcitTypeAnnotation::Method),
      Self::Fn(fn_annot) => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(fn_annot.to_fn_annotation()?))),
      Self::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(inner.to_type_annotation()?)),
      Self::Ref(inner, note) => {
        let open_reason = match note {
          Some(name) => FnOpenReasonNote(Some(FnOpenReason::parse(name)?)),
          None => FnOpenReasonNote(None),
        };
        Arc::new(CalcitTypeAnnotation::Ref(inner.to_type_annotation()?, open_reason))
      }
      Self::Buffer => Arc::new(CalcitTypeAnnotation::Buffer),
      Self::BufList(inner) => Arc::new(CalcitTypeAnnotation::BufList(inner.to_type_annotation()?)),
      Self::CirruQuote => Arc::new(CalcitTypeAnnotation::CirruQuote),
      Self::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(inner.to_type_annotation()?)),
      Self::OpenFamily(tag) => {
        let family = match tag.as_str() {
          "struct" => OpenTypeFamily::Struct,
          "enum" => OpenTypeFamily::Enum,
          "struct-def" => OpenTypeFamily::StructDef,
          "enum-def" => OpenTypeFamily::EnumDef,
          "union-def" => OpenTypeFamily::UnionDef,
          "trait" => OpenTypeFamily::TraitDef,
          "impl" => OpenTypeFamily::ImplDef,
          "encoded-data" => OpenTypeFamily::EncodedData,
          _ => return None,
        };
        Arc::new(CalcitTypeAnnotation::OpenFamily(family))
      }
      Self::DynamicMissing => DYNAMIC_TYPE.clone(),
      Self::DynamicExplicit => Arc::new(CalcitTypeAnnotation::Dynamic),
      Self::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(inner.to_type_annotation()?)),
      Self::JsPromise(inner) => Arc::new(CalcitTypeAnnotation::JsPromise(inner.to_type_annotation()?)),
      Self::StructRef(def_ref, args) => {
        let mut resolved_args = Vec::with_capacity(args.len());
        for arg in args {
          resolved_args.push(arg.to_type_annotation()?);
        }
        let struct_def = CalcitTypeAnnotation::TypeRef(Arc::from(def_ref.as_str()), Arc::new(vec![])).resolve_to_struct()?;
        Arc::new(CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(resolved_args)))
      }
      Self::EnumRef(def_ref, args) => {
        let mut resolved_args = Vec::with_capacity(args.len());
        for arg in args {
          resolved_args.push(arg.to_type_annotation()?);
        }
        let enum_def = CalcitTypeAnnotation::TypeRef(Arc::from(def_ref.as_str()), Arc::new(vec![])).resolve_to_enum()?;
        Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_def), Arc::new(resolved_args)))
      }
      Self::StructDefRef(def_ref) => {
        let struct_def = CalcitTypeAnnotation::TypeRef(Arc::from(def_ref.as_str()), Arc::new(vec![])).resolve_to_struct()?;
        Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(struct_def)))
      }
      Self::EnumDefRef(def_ref) => {
        let enum_def = CalcitTypeAnnotation::TypeRef(Arc::from(def_ref.as_str()), Arc::new(vec![])).resolve_to_enum()?;
        Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(enum_def)))
      }
      Self::UnionRef(def_ref) => {
        let union_def = CalcitTypeAnnotation::TypeRef(Arc::from(def_ref.as_str()), Arc::new(vec![])).resolve_to_union()?;
        Arc::new(CalcitTypeAnnotation::Union(union_def))
      }
      Self::TypeVar(name) => Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(name.as_str()))),
      Self::TypeRef(name, args) => {
        let mut resolved_args = Vec::with_capacity(args.len());
        for arg in args {
          resolved_args.push(arg.to_type_annotation()?);
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name.as_str()), Arc::new(resolved_args)))
      }
      Self::Nil => Arc::new(CalcitTypeAnnotation::Nil),
      Self::Unit => Arc::new(CalcitTypeAnnotation::Unit),
      Self::JsObject => Arc::new(CalcitTypeAnnotation::JsObject),
      Self::FfiResource => Arc::new(CalcitTypeAnnotation::FfiResource),
      Self::Any => Arc::new(CalcitTypeAnnotation::Any),
      Self::TypeSlot(name) => Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(name.as_str()))),
      Self::AssocType(base, assoc, args) => {
        let mut resolved_args = Vec::with_capacity(args.len());
        for arg in args {
          resolved_args.push(arg.to_type_annotation()?);
        }
        Arc::new(CalcitTypeAnnotation::AssocType(
          base.to_type_annotation()?,
          EdnTag::new(assoc.as_str()),
          Arc::new(resolved_args),
        ))
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::TempDir;

  #[test]
  fn atomic_write_creates_and_replaces_without_leaving_temp_files() {
    let temp = TempDir::new().expect("tempdir");
    atomic_write_bytes(temp.path(), "entry.rmp", b"first").expect("first write");
    assert_eq!(fs::read(temp.path().join("entry.rmp")).expect("read"), b"first");
    atomic_write_bytes(temp.path(), "entry.rmp", b"second").expect("second write");
    assert_eq!(fs::read(temp.path().join("entry.rmp")).expect("read"), b"second");
    let entries: Vec<_> = fs::read_dir(temp.path())
      .expect("read_dir")
      .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
      .collect();
    assert_eq!(entries, vec!["entry.rmp".to_owned()]);
  }

  #[test]
  fn cached_calcit_round_trips_locals_imports_calls_and_types() {
    let _guard = program::lock_program_test_state();
    let sym = Arc::from("x-roundtrip");
    let local = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("dep.mod"),
        at_def: Arc::from("add-one"),
      }),
      location: Some(Arc::new(vec![1, 2])),
      type_info: Arc::new(CalcitTypeAnnotation::Number),
    });
    let call = Calcit::List(Arc::new(CalcitList::Call(
      vec![Calcit::Proc(CalcitProc::NativeAdd), local, Calcit::Number(1.0)],
      CalcitCallKind::NumberBinary(CalcitNumberBinaryOp::Add),
    )));

    let encoded = CachedCalcit::from_calcit(&call).expect("should encode");
    let bytes = rmp_serde::to_vec(&encoded).expect("serialize");
    let decoded: CachedCalcit = rmp_serde::from_slice(&bytes).expect("deserialize");
    let restored = decoded.to_calcit().expect("should decode");
    assert_eq!(restored, call);
  }

  #[test]
  fn policy_key_distinguishes_flags() {
    let base = PreprocessPolicyKey {
      strict_types: true,
      static_core_mode: false,
      require_assertion_proof: false,
      single_pass_proof_mode: false,
      deny_migration_warnings: false,
      active_entry_target: None,
      active_feature_policy: BTreeMap::new(),
      perceus_ref_safe_mode: false,
      cli_running_mode: CliRunningMode::Eval,
    };
    let mut static_core = base.clone();
    static_core.static_core_mode = true;

    let mut js_mode = base.clone();
    js_mode.cli_running_mode = CliRunningMode::Js;

    let mut with_policy = base.clone();
    with_policy
      .active_feature_policy
      .insert("io".to_owned(), snapshot::FeaturePolicy::Error);

    let k_base = base.cache_bucket_id("deps-fp");
    assert_ne!(k_base, static_core.cache_bucket_id("deps-fp"));
    assert_ne!(k_base, js_mode.cache_bucket_id("deps-fp"));
    assert_ne!(k_base, with_policy.cache_bucket_id("deps-fp"));
    assert_ne!(k_base, base.cache_bucket_id("deps-fp-changed"));
  }

  #[test]
  fn corrupt_preprocess_bucket_falls_back_to_empty() {
    let temp = TempDir::new().expect("tempdir");
    let bucket_id = "corrupt-bucket-id";
    fs::write(temp.path().join(preprocess_bucket_filename(bucket_id)), b"not valid msgpack").expect("write corrupt");
    let loaded = load_bucket_from_disk(temp.path(), bucket_id);
    assert!(loaded.is_empty());
  }

  fn make_test_file(ns_cirru: &str, defs: &[(&str, &str)]) -> snapshot::FileInSnapShot {
    let ns_parsed = cirru_parser::parse(ns_cirru).expect("parse ns");
    let ns_code = ns_parsed.into_iter().next().expect("ns expr");
    let mut def_map = HashMap::new();
    for (name, code_str) in defs {
      let code_parsed = cirru_parser::parse(code_str).expect("parse def");
      let code = code_parsed.into_iter().next().expect("def expr");
      def_map.insert(
        (*name).to_owned(),
        snapshot::CodeEntry {
          doc: String::new(),
          examples: vec![],
          code,
          schema: DYNAMIC_TYPE.clone(),
          tags: HashSet::new(),
          tests: vec![],
          ffi: None,
        },
      );
    }
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: ns_code,
      },
      defs: def_map,
    }
  }

  fn snapshot_project_fingerprints() -> HashMap<String, (String, HashSet<String>)> {
    let runtime = PREPROCESS_CACHE_RUNTIME.lock().expect("lock runtime");
    runtime
      .project_ns_fingerprints
      .iter()
      .map(|(k, v)| (k.clone(), (v.fingerprint.clone(), v.closure.clone())))
      .collect()
  }

  #[test]
  fn project_ns_fingerprints_invalidate_only_edited_and_reverse_dependents() {
    let _guard = program::lock_program_test_state();
    let mut snap = snapshot::Snapshot::default();
    snap.files.insert(
      "app.leaf".to_owned(),
      make_test_file("ns app.leaf", &[("base", "defn base (x) (+ x 1)")]),
    );
    snap.files.insert(
      "app.mid".to_owned(),
      make_test_file(
        "ns app.mid\n  :require\n    app.leaf :refer $ base",
        &[("use-base", "defn use-base (x) (base x)")],
      ),
    );
    snap.files.insert(
      "app.sibling".to_owned(),
      make_test_file("ns app.sibling", &[("sib", "defn sib (x) (* x 2)")]),
    );
    snap.files.insert(
      "app.main".to_owned(),
      make_test_file(
        "ns app.main\n  :require\n    app.mid :refer $ use-base\n    app.sibling :refer $ sib",
        &[("run", "defn run (x) (+ (use-base x) (sib x))")],
      ),
    );
    let project_ns: HashSet<String> = snap.files.keys().cloned().collect();

    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let initial = snapshot_project_fingerprints();
    assert_eq!(initial.len(), 4);

    // Edit leaf: leaf, mid, and main must change; independent sibling must stay identical.
    snap.files.insert(
      "app.leaf".to_owned(),
      make_test_file("ns app.leaf", &[("base", "defn base (x) (+ x 2)")]),
    );
    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let after_leaf_edit = snapshot_project_fingerprints();
    assert_ne!(initial["app.leaf"].0, after_leaf_edit["app.leaf"].0);
    assert_ne!(initial["app.mid"].0, after_leaf_edit["app.mid"].0);
    assert_ne!(initial["app.main"].0, after_leaf_edit["app.main"].0);
    assert_eq!(initial["app.sibling"].0, after_leaf_edit["app.sibling"].0);

    // Edit sibling: sibling and main must change; leaf and mid must stay identical.
    snap.files.insert(
      "app.sibling".to_owned(),
      make_test_file("ns app.sibling", &[("sib", "defn sib (x) (* x 3)")]),
    );
    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let after_sib_edit = snapshot_project_fingerprints();
    assert_eq!(after_leaf_edit["app.leaf"].0, after_sib_edit["app.leaf"].0);
    assert_eq!(after_leaf_edit["app.mid"].0, after_sib_edit["app.mid"].0);
    assert_ne!(after_leaf_edit["app.sibling"].0, after_sib_edit["app.sibling"].0);
    assert_ne!(after_leaf_edit["app.main"].0, after_sib_edit["app.main"].0);
  }

  #[test]
  fn project_ns_fingerprints_handle_cycles_deterministically() {
    let _guard = program::lock_program_test_state();
    let mut snap = snapshot::Snapshot::default();
    snap.files.insert(
      "app.cycle-a".to_owned(),
      make_test_file(
        "ns app.cycle-a\n  :require\n    app.cycle-b :refer $ fb",
        &[("fa", "defn fa (x) (fb x)")],
      ),
    );
    snap.files.insert(
      "app.cycle-b".to_owned(),
      make_test_file(
        "ns app.cycle-b\n  :require\n    app.cycle-a :refer $ fa",
        &[("fb", "defn fb (x) (fa x)")],
      ),
    );
    snap
      .files
      .insert("app.other".to_owned(), make_test_file("ns app.other", &[("ok", "defn ok () 42")]));
    let project_ns: HashSet<String> = snap.files.keys().cloned().collect();

    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let run1 = snapshot_project_fingerprints();
    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let run2 = snapshot_project_fingerprints();
    assert_eq!(run1, run2, "cyclic closure fingerprints must be deterministic");
    assert!(run1["app.cycle-a"].1.contains("app.cycle-b"));
    assert!(run1["app.cycle-b"].1.contains("app.cycle-a"));
    assert_ne!(run1["app.cycle-a"].0, run1["app.cycle-b"].0);

    // Editing one node in the cycle invalidates both cyclic namespaces, not app.other.
    snap.files.insert(
      "app.cycle-a".to_owned(),
      make_test_file(
        "ns app.cycle-a\n  :require\n    app.cycle-b :refer $ fb",
        &[("fa", "defn fa (x) (+ 1 (fb x))")],
      ),
    );
    configure_preprocess_cache_for_snapshot(&snap, &project_ns, None);
    let after = snapshot_project_fingerprints();
    assert_ne!(run1["app.cycle-a"].0, after["app.cycle-a"].0);
    assert_ne!(run1["app.cycle-b"].0, after["app.cycle-b"].0);
    assert_eq!(run1["app.other"].0, after["app.other"].0);
  }

  #[test]
  fn project_ns_tainted_namespace_is_never_flushed_to_disk() {
    let _guard = program::lock_program_test_state();
    let temp = TempDir::new().expect("tempdir");
    let mut snap = snapshot::Snapshot::default();
    snap
      .files
      .insert("app.clean".to_owned(), make_test_file("ns app.clean", &[("ok", "defn ok () 1")]));
    snap.files.insert(
      "app.tainted".to_owned(),
      make_test_file("ns app.tainted", &[("bad", "defn bad () 2")]),
    );
    let project_ns: HashSet<String> = snap.files.keys().cloned().collect();
    configure_preprocess_cache_for_snapshot(&snap, &project_ns, Some(temp.path().to_path_buf()));

    let policy = PreprocessPolicyKey {
      strict_types: true,
      static_core_mode: false,
      require_assertion_proof: false,
      single_pass_proof_mode: false,
      deny_migration_warnings: false,
      active_entry_target: None,
      active_feature_policy: BTreeMap::new(),
      perceus_ref_safe_mode: false,
      cli_running_mode: CliRunningMode::Eval,
    };

    let compiled_clean = program::CompiledDef {
      def_id: program::DefId(1),
      version_id: 1,
      kind: program::CompiledDefKind::Value,
      preprocessed_code: Calcit::Number(1.0),
      codegen_form: Calcit::Number(1.0),
      deps: vec![],
      type_summary: None,
      source_code: None,
      schema: DYNAMIC_TYPE.clone(),
      proven_guard: None,
      synthesized_impl: None,
      doc: Arc::from(""),
      examples: vec![],
    };
    let compiled_tainted = program::CompiledDef {
      preprocessed_code: Calcit::Number(2.0),
      codegen_form: Calcit::Number(2.0),
      ..compiled_clean.clone()
    };

    record_compiled_def("app.clean", "ok", &policy, &compiled_clean);
    record_compiled_def("app.tainted", "bad", &policy, &compiled_tainted);
    mark_namespace_tainted("app.tainted");
    flush_preprocess_cache();

    let files: Vec<String> = fs::read_dir(temp.path())
      .expect("read cache dir")
      .filter_map(|e| e.ok())
      .map(|e| e.file_name().to_string_lossy().into_owned())
      .collect();
    assert_eq!(
      files.len(),
      1,
      "only the clean project namespace should be flushed to disk, found: {files:?}"
    );
    assert!(files[0].starts_with("proj-prep-") && files[0].ends_with(".rmp"));
  }
}
