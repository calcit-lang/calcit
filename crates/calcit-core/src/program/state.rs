use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock};

use cirru_parser::Cirru;

use crate::calcit::data_shape::invalidate_field_write_shapes;
use crate::snapshot::{self, Snapshot};

use super::*;

pub(super) static ACTIVE_FEATURE_POLICY: LazyLock<RwLock<HashMap<String, snapshot::FeaturePolicy>>> =
  LazyLock::new(|| RwLock::new(HashMap::new()));
pub(super) static ACTIVE_TARGET: RwLock<Option<snapshot::SnapshotTarget>> = RwLock::new(None);
pub(super) static ACTIVE_INCLUDE_BASE_DIR: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));
pub(super) static INCLUDED_FILES: LazyLock<RwLock<BTreeSet<PathBuf>>> = LazyLock::new(|| RwLock::new(BTreeSet::new()));

pub fn configure_entry_feature_policy(policies: &HashMap<String, snapshot::FeaturePolicy>) {
  let mut active = ACTIVE_FEATURE_POLICY.write().expect("write active feature policy");
  active.clone_from(policies);
}

pub fn active_feature_policy(feature: &str) -> snapshot::FeaturePolicy {
  ACTIVE_FEATURE_POLICY
    .read()
    .expect("read active feature policy")
    .get(feature)
    .copied()
    .unwrap_or_default()
}

/// The policy the active entry sets for `feature`, or `None` when it does not
/// mention it (each feature chooses its own default).
pub fn configured_feature_policy(feature: &str) -> Option<snapshot::FeaturePolicy> {
  ACTIVE_FEATURE_POLICY
    .read()
    .expect("read active feature policy")
    .get(feature)
    .copied()
}

pub fn configure_entry_target(target: Option<snapshot::SnapshotTarget>) {
  let mut active = ACTIVE_TARGET.write().expect("write active entry target");
  *active = target;
}

pub fn active_entry_target() -> Option<snapshot::SnapshotTarget> {
  *ACTIVE_TARGET.read().expect("read active entry target")
}

/// Configure the project root directory used to resolve `include-text` and `include-bytes`.
/// When `None`, preprocessing falls back to the current working directory.
pub fn configure_include_base_dir(base_dir: Option<PathBuf>) {
  let normalized = base_dir.map(|dir| if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir });
  let mut active = ACTIVE_INCLUDE_BASE_DIR.write().expect("write active include base dir");
  *active = normalized;
}

pub fn active_include_base_dir() -> Option<PathBuf> {
  ACTIVE_INCLUDE_BASE_DIR.read().expect("read active include base dir").clone()
}

pub fn clear_included_files() {
  INCLUDED_FILES.write().expect("clear included files").clear();
}

pub fn record_included_file(path: PathBuf) {
  INCLUDED_FILES.write().expect("record included file").insert(path);
}

pub fn included_files() -> Vec<PathBuf> {
  INCLUDED_FILES.read().expect("read included files").iter().cloned().collect()
}

/// runtime values keyed by stable DefId, used by normal runtime lookup paths
pub(super) static PROGRAM_RUNTIME_DATA_STATE: RwLock<ProgramRuntimeData> = RwLock::new(Vec::new());
/// preprocessed / compiled definitions for codegen and future runtime boundary split
pub(super) static PROGRAM_COMPILED_DATA_STATE: LazyLock<RwLock<ProgramCompiledData>> = LazyLock::new(|| RwLock::new(HashMap::new()));
/// raw code information before program running
pub static PROGRAM_CODE_DATA: LazyLock<ProgramCodeLock> = LazyLock::new(ProgramCodeLock::default);
pub(super) type ProgramSourceCirruMap = HashMap<Arc<str>, HashMap<Arc<str>, Cirru>>;

/// Raw Snapshot Cirru AST per `(ns, def)`, retained for human-readable diagnostic snippets.
pub(super) static PROGRAM_SOURCE_CIRRU: LazyLock<RwLock<ProgramSourceCirruMap>> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// Register raw Snapshot Cirru ASTs so human diagnostics can render context snippets at `@coord`.
pub fn register_program_source(snapshot: &Snapshot) {
  let mut next: ProgramSourceCirruMap = HashMap::with_capacity(snapshot.files.len());
  for (ns, file) in &snapshot.files {
    if ns.ends_with(".$meta") {
      continue;
    }
    let defs = file
      .defs
      .iter()
      .map(|(def, entry)| (Arc::from(def.as_str()), entry.code.clone()))
      .collect();
    next.insert(Arc::from(ns.as_str()), defs);
  }
  let mut guard = PROGRAM_SOURCE_CIRRU.write().unwrap_or_else(|error| error.into_inner());
  *guard = next;
}

/// Look up the raw Snapshot Cirru AST for `(ns, def)`, if registered.
pub fn lookup_def_cirru(ns: &str, def: &str) -> Option<Cirru> {
  let guard = PROGRAM_SOURCE_CIRRU.read().unwrap_or_else(|error| error.into_inner());
  guard.get(ns)?.get(def).cloned()
}

/// The lock around [`ProgramCodeData`]. Every write access bumps a generation
/// counter, so derived facts about the source (such as whether `calcit.core`
/// is the bundled one) can be cached until the next write.
#[derive(Default)]
pub struct ProgramCodeLock {
  data: RwLock<ProgramCodeData>,
  generation: std::sync::atomic::AtomicU64,
}

impl ProgramCodeLock {
  pub fn read(&self) -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, ProgramCodeData>> {
    self.data.read()
  }

  /// Taking the write lock counts as a change: a writer may mutate the data
  /// at any point while it holds the guard.
  pub fn write(&self) -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, ProgramCodeData>> {
    let guard = self.data.write();
    self.bump_generation();
    guard
  }

  pub fn try_write(&self) -> std::sync::TryLockResult<std::sync::RwLockWriteGuard<'_, ProgramCodeData>> {
    let guard = self.data.try_write();
    if guard.is_ok() {
      self.bump_generation();
    }
    guard
  }

  fn bump_generation(&self) {
    self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  }

  /// The current write generation. Read it while holding a read guard, so no
  /// writer can change the data between the read and the use of the value.
  pub(super) fn generation(&self) -> u64 {
    self.generation.load(std::sync::atomic::Ordering::SeqCst)
  }
}
pub(super) static PROGRAM_DEF_ID_INDEX: LazyLock<RwLock<ProgramDefIdIndex>> =
  LazyLock::new(|| RwLock::new(ProgramDefIdIndex::default()));

/// Serializes Rust tests that temporarily replace process-wide program state.
///
/// The guard snapshots every registry owned by this module and restores it on
/// drop, including during panic unwinding. Tests in other modules must use this
/// guard instead of defining a module-local mutex when they read or mutate
/// program state.
pub(super) static PROGRAM_TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

pub struct ProgramTestStateGuard {
  _lock: MutexGuard<'static, ()>,
  runtime_data: ProgramRuntimeData,
  compiled_data: ProgramCompiledData,
  code_data: ProgramCodeData,
  def_id_index: ProgramDefIdIndex,
  feature_policy: HashMap<String, snapshot::FeaturePolicy>,
  target: Option<snapshot::SnapshotTarget>,
  include_base_dir: Option<PathBuf>,
  included_files: BTreeSet<PathBuf>,
}

impl Drop for ProgramTestStateGuard {
  fn drop(&mut self) {
    invalidate_field_write_shapes();
    crate::runner::macro_cache::clear_entries();
    *PROGRAM_RUNTIME_DATA_STATE.write().unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.runtime_data);
    *PROGRAM_COMPILED_DATA_STATE.write().unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.compiled_data);
    {
      let mut code_guard = PROGRAM_CODE_DATA.write().unwrap_or_else(|error| error.into_inner());
      *code_guard = std::mem::take(&mut self.code_data);
    }
    {
      // Preprocessed code embeds def ids. A value built while this guard was
      // held can outlive it, so a rolled-back id must never name another def.
      let mut index = PROGRAM_DEF_ID_INDEX.write().unwrap_or_else(|error| error.into_inner());
      let next_id = index.next_id.max(self.def_id_index.next_id);
      *index = std::mem::take(&mut self.def_id_index);
      index.next_id = next_id;
    }
    *ACTIVE_FEATURE_POLICY.write().unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.feature_policy);
    *ACTIVE_TARGET.write().unwrap_or_else(|error| error.into_inner()) = self.target;
    *ACTIVE_INCLUDE_BASE_DIR.write().unwrap_or_else(|error| error.into_inner()) = self.include_base_dir.take();
    *INCLUDED_FILES.write().unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.included_files);
  }
}

pub fn lock_program_test_state() -> ProgramTestStateGuard {
  let lock = PROGRAM_TEST_STATE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
  let code_guard = PROGRAM_CODE_DATA.read().unwrap_or_else(|error| error.into_inner());
  let code_data = code_guard.clone();
  drop(code_guard);
  ProgramTestStateGuard {
    _lock: lock,
    runtime_data: PROGRAM_RUNTIME_DATA_STATE.read().unwrap_or_else(|error| error.into_inner()).clone(),
    compiled_data: PROGRAM_COMPILED_DATA_STATE
      .read()
      .unwrap_or_else(|error| error.into_inner())
      .clone(),
    code_data,
    def_id_index: PROGRAM_DEF_ID_INDEX.read().unwrap_or_else(|error| error.into_inner()).clone(),
    feature_policy: ACTIVE_FEATURE_POLICY.read().unwrap_or_else(|error| error.into_inner()).clone(),
    target: *ACTIVE_TARGET.read().unwrap_or_else(|error| error.into_inner()),
    include_base_dir: ACTIVE_INCLUDE_BASE_DIR.read().unwrap_or_else(|error| error.into_inner()).clone(),
    included_files: INCLUDED_FILES.read().unwrap_or_else(|error| error.into_inner()).clone(),
  }
}
