mod entry_book;
pub(crate) mod impl_attach;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::RwLock;

use std::sync::{Mutex, MutexGuard};

use cirru_parser::Cirru;

use crate::calcit::data_shape::{DataShapeGraph, invalidate_field_write_shapes};
use crate::calcit::{
  self, Calcit, CalcitErr, CalcitScope, CalcitSyntax, CalcitThunk, CalcitThunkInfo, CalcitTypeAnnotation, DYNAMIC_TYPE,
};
use crate::call_stack::CallStackList;
use crate::data::{cirru::code_to_calcit, data_to_calcit};
use crate::runner;
use crate::snapshot;
use crate::snapshot::Snapshot;
use crate::util::string::extract_pkg_from_ns;

pub use entry_book::EntryBook;

static ACTIVE_FEATURE_POLICY: LazyLock<RwLock<HashMap<String, snapshot::FeaturePolicy>>> =
  LazyLock::new(|| RwLock::new(HashMap::new()));
static ACTIVE_TARGET: RwLock<Option<snapshot::SnapshotTarget>> = RwLock::new(None);
static ACTIVE_INCLUDE_BASE_DIR: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));
static INCLUDED_FILES: LazyLock<RwLock<BTreeSet<PathBuf>>> = LazyLock::new(|| RwLock::new(BTreeSet::new()));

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCell {
  Cold,
  Resolving,
  Lazy { code: Arc<Calcit>, info: Arc<CalcitThunkInfo> },
  Ready(Calcit),
  Errored(Arc<str>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeResolveMode {
  Strict,
  Lenient,
}

#[derive(Debug, Clone)]
pub enum RuntimeResolveError {
  RuntimeCell(RuntimeCell),
  Eval(CalcitErr),
  RuntimeSeed(String),
}

pub type ProgramRuntimeData = Vec<RuntimeCell>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledDefKind {
  Proc,
  Fn,
  Macro,
  Syntax,
  LazyValue,
  Value,
}

impl CompiledDefKind {
  fn from_runtime_value(value: &Calcit) -> Self {
    match value {
      Calcit::Proc(..) => Self::Proc,
      Calcit::Fn { .. } => Self::Fn,
      Calcit::Macro { .. } => Self::Macro,
      Calcit::Syntax(..) => Self::Syntax,
      Calcit::Thunk(..) => Self::LazyValue,
      _ => Self::Value,
    }
  }

  fn from_preprocessed_code(code: &Calcit) -> Self {
    match code {
      Calcit::Proc(..) => Self::Proc,
      Calcit::Syntax(..) => Self::Syntax,
      Calcit::List(xs) => match xs.first() {
        Some(Calcit::Syntax(
          calcit::CalcitSyntax::Defn | calcit::CalcitSyntax::DefWasmExport | calcit::CalcitSyntax::DefWasmImport,
          _,
        )) => Self::Fn,
        Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "defn" | "defwasm-export" | "defwasm-import") => Self::Fn,
        Some(Calcit::Syntax(calcit::CalcitSyntax::Defmacro, _)) => Self::Macro,
        Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro" => Self::Macro,
        _ => Self::LazyValue,
      },
      _ => Self::LazyValue,
    }
  }
}

/// Structured metadata for a compiler-synthesized impl method callable
/// materialized by `synthesize_nominal_impl_callable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedImplMeta {
  pub method_name: Arc<str>,
  pub impl_owner: Option<Arc<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledDef {
  pub def_id: DefId,
  pub version_id: u32,
  pub kind: CompiledDefKind,
  pub preprocessed_code: Calcit,
  pub codegen_form: Calcit,
  pub deps: Vec<DefId>,
  pub type_summary: Option<Arc<str>>,
  pub source_code: Option<Calcit>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub proven_guard: Option<Arc<CalcitTypeAnnotation>>,
  pub synthesized_impl: Option<SynthesizedImplMeta>,
  pub doc: Arc<str>,
  pub examples: Vec<Cirru>,
}

pub struct CompiledDefPayload {
  pub version_id: u32,
  pub preprocessed_code: Calcit,
  pub codegen_form: Calcit,
  pub deps: Vec<DefId>,
  pub type_summary: Option<Arc<str>>,
  pub source_code: Option<Calcit>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub proven_guard: Option<Arc<CalcitTypeAnnotation>>,
  pub synthesized_impl: Option<SynthesizedImplMeta>,
  pub doc: Arc<str>,
  pub examples: Vec<Cirru>,
}

pub type ProgramCompiledData = HashMap<Arc<str>, CompiledFileData>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledFileData {
  pub defs: HashMap<Arc<str>, CompiledDef>,
}

impl CompiledFileData {
  pub fn keys(&self) -> impl Iterator<Item = &Arc<str>> {
    self.defs.keys()
  }

  pub fn get(&self, def: &str) -> Option<&CompiledDef> {
    self.defs.get(def)
  }
}

pub type CompiledProgram = HashMap<Arc<str>, CompiledFileData>;

#[derive(Debug, Clone, Default)]
struct ProgramDefIdIndex {
  next_id: u32,
  by_ns: HashMap<Arc<str>, HashMap<Arc<str>, DefId>>,
}

/// definition entry with code and documentation
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramDefEntry {
  pub code: Calcit,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub doc: Arc<str>,
  pub examples: Vec<Cirru>,
  pub ffi: Option<cirru_edn::Edn>,
  /// Declared `:tags` of the definition; `effects-graph` reads effect declarations from them.
  pub tags: HashSet<cirru_edn::EdnTag>,
}

/// information extracted from snapshot
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFileData {
  pub import_map: HashMap<Arc<str>, Arc<ImportRule>>,
  pub defs: HashMap<Arc<str>, ProgramDefEntry>,
}

pub type ImportMapPair = (Arc<str>, Arc<ImportRule>);

/// defRule: ns def
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportRule {
  /// ns imported via `:as`
  NsAs(Arc<str>),
  /// (ns, def) imported via `:refer`
  NsReferDef(Arc<str>, Arc<str>),
  /// ns imported via `:default`, js only
  NsDefault(Arc<str>),
}

pub type ProgramCodeData = HashMap<Arc<str>, ProgramFileData>;

/// runtime values keyed by stable DefId, used by normal runtime lookup paths
static PROGRAM_RUNTIME_DATA_STATE: RwLock<ProgramRuntimeData> = RwLock::new(Vec::new());
/// preprocessed / compiled definitions for codegen and future runtime boundary split
static PROGRAM_COMPILED_DATA_STATE: LazyLock<RwLock<ProgramCompiledData>> = LazyLock::new(|| RwLock::new(HashMap::new()));
/// raw code information before program running
pub static PROGRAM_CODE_DATA: LazyLock<ProgramCodeLock> = LazyLock::new(ProgramCodeLock::default);
type ProgramSourceCirruMap = HashMap<Arc<str>, HashMap<Arc<str>, Cirru>>;

/// Raw Snapshot Cirru AST per `(ns, def)`, retained for human-readable diagnostic snippets.
static PROGRAM_SOURCE_CIRRU: LazyLock<RwLock<ProgramSourceCirruMap>> = LazyLock::new(|| RwLock::new(HashMap::new()));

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
  fn generation(&self) -> u64 {
    self.generation.load(std::sync::atomic::Ordering::SeqCst)
  }
}
static PROGRAM_DEF_ID_INDEX: LazyLock<RwLock<ProgramDefIdIndex>> = LazyLock::new(|| RwLock::new(ProgramDefIdIndex::default()));

/// Serializes Rust tests that temporarily replace process-wide program state.
///
/// The guard snapshots every registry owned by this module and restores it on
/// drop, including during panic unwinding. Tests in other modules must use this
/// guard instead of defining a module-local mutex when they read or mutate
/// program state.
static PROGRAM_TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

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

fn ensure_runtime_capacity(runtime: &mut ProgramRuntimeData, def_id: DefId) {
  let idx = def_id.0 as usize;
  if runtime.len() <= idx {
    runtime.resize(idx + 1, RuntimeCell::Cold);
  }
}

fn register_program_def_id(ns: &str, def: &str) -> DefId {
  if let Some(def_id) = lookup_def_id(ns, def) {
    return def_id;
  }
  let mut index = PROGRAM_DEF_ID_INDEX.write().expect("write program def id index");
  if let Some(def_id) = index.by_ns.get(ns).and_then(|defs| defs.get(def)) {
    *def_id
  } else {
    let def_id = DefId(index.next_id);
    index.next_id += 1;
    index.by_ns.entry(Arc::from(ns)).or_default().insert(Arc::from(def), def_id);
    def_id
  }
}

pub fn ensure_def_id(ns: &str, def: &str) -> DefId {
  register_program_def_id(ns, def)
}

pub fn lookup_def_id(ns: &str, def: &str) -> Option<DefId> {
  let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  index.by_ns.get(ns).and_then(|defs| defs.get(def)).copied()
}

fn collect_ns_def_ids(ns: &str) -> Vec<DefId> {
  let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  index.by_ns.get(ns).map(|defs| defs.values().copied().collect()).unwrap_or_default()
}

fn write_runtime_cell(def_id: DefId, cell: RuntimeCell) {
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  ensure_runtime_capacity(&mut runtime, def_id);
  runtime[def_id.0 as usize] = cell;
  invalidate_field_write_shapes();
}

fn write_runtime_value(def_id: DefId, value: Calcit) {
  write_runtime_cell(def_id, RuntimeCell::Ready(value));
}

fn write_runtime_lazy(def_id: DefId, code: Arc<Calcit>, info: Arc<CalcitThunkInfo>) {
  write_runtime_cell(def_id, RuntimeCell::Lazy { code, info });
}

pub fn write_runtime_lazy_value(ns: &str, def: &str, code: Arc<Calcit>, info: Arc<CalcitThunkInfo>) {
  let def_id = ensure_def_id(ns, def);
  write_runtime_lazy(def_id, code, info);
}

fn clear_runtime_value(def_id: DefId) {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
    *slot = RuntimeCell::Cold;
  }
}

pub fn mark_runtime_def_cold(ns: &str, def: &str) {
  let def_id = ensure_def_id(ns, def);
  clear_runtime_value(def_id);
}

pub fn seed_runtime_lazy_from_compiled(ns: &str, def: &str) -> bool {
  let Some((def_id, preprocessed_code)) = with_compiled_def(ns, def, |compiled| {
    if compiled.kind == CompiledDefKind::LazyValue {
      Some((compiled.def_id, compiled.preprocessed_code.clone()))
    } else {
      None
    }
  })
  .flatten() else {
    return false;
  };

  match lookup_runtime_cell_by_id(def_id) {
    Some(RuntimeCell::Lazy { .. } | RuntimeCell::Ready(_) | RuntimeCell::Resolving | RuntimeCell::Errored(_)) => false,
    Some(RuntimeCell::Cold) | None => {
      write_runtime_lazy(
        def_id,
        Arc::new(preprocessed_code),
        Arc::new(CalcitThunkInfo {
          ns: Arc::from(ns),
          def: Arc::from(def),
        }),
      );
      true
    }
  }
}

fn clear_runtime_ns(ns: &str) {
  let def_ids = collect_ns_def_ids(ns);
  if def_ids.is_empty() {
    return;
  }
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  for def_id in def_ids {
    if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
      *slot = RuntimeCell::Cold;
    }
  }
}

pub fn lookup_runtime_cell_by_id(def_id: DefId) -> Option<RuntimeCell> {
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  runtime.get(def_id.0 as usize).cloned()
}

pub fn lookup_runtime_cell(ns: &str, def: &str) -> Option<RuntimeCell> {
  lookup_def_id(ns, def).and_then(lookup_runtime_cell_by_id)
}

pub fn lookup_runtime_ready_by_id(def_id: DefId) -> Option<Calcit> {
  match lookup_runtime_cell_by_id(def_id)? {
    RuntimeCell::Ready(value) => Some(value),
    _ => None,
  }
}

pub fn lookup_runtime_ready(ns: &str, def: &str) -> Option<Calcit> {
  lookup_def_id(ns, def).and_then(lookup_runtime_ready_by_id)
}

/// Find the source definition that owns a runtime metadata value.
///
/// A legacy unqualified impl tag names its source owner even before `Ready`.
/// Trait-backed impls carry the trait's tag, not their own definition identity;
/// those and other metadata use deterministic source-backed runtime equality.
pub(crate) fn find_source_def_for_runtime_value(ns: &str, target: &Calcit) -> Option<Arc<str>> {
  let source_defs = {
    let source = PROGRAM_CODE_DATA.read().expect("read program code");
    source.get(ns)?.defs.keys().cloned().collect::<HashSet<_>>()
  };
  if let Calcit::Impl(impl_value) = target
    && impl_value.origin().is_none()
  {
    let tagged_owner: Arc<str> = Arc::from(impl_value.name().ref_str());
    if source_defs.contains(tagged_owner.as_ref()) {
      return Some(tagged_owner);
    }
  }
  let candidates = {
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    index
      .by_ns
      .get(ns)?
      .iter()
      .filter(|(def, _)| source_defs.contains(def.as_ref()))
      .map(|(def, def_id)| (def.clone(), *def_id))
      .collect::<Vec<_>>()
  };
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  let mut matches = candidates
    .into_iter()
    .filter_map(|(def, def_id)| match runtime.get(def_id.0 as usize) {
      Some(RuntimeCell::Ready(value)) if value == target => Some(def),
      _ => None,
    })
    .collect::<Vec<_>>();
  matches.sort();
  matches.into_iter().next()
}

pub fn mark_runtime_def_resolving(ns: &str, def: &str) {
  let def_id = ensure_def_id(ns, def);
  write_runtime_cell(def_id, RuntimeCell::Resolving);
}

pub fn mark_runtime_def_errored(ns: &str, def: &str, message: Arc<str>) {
  let def_id = ensure_def_id(ns, def);
  write_runtime_cell(def_id, RuntimeCell::Errored(message));
}

fn collect_compiled_dep_keys(code: &Calcit, deps: &mut Vec<(Arc<str>, Arc<str>)>) {
  match code {
    Calcit::Import(import) => deps.push((import.ns.to_owned(), import.def.to_owned())),
    Calcit::Thunk(thunk) => collect_compiled_dep_keys(thunk.get_code(), deps),
    Calcit::Fn { info, .. } => {
      for item in info.body.iter() {
        collect_compiled_dep_keys(item, deps);
      }
    }
    Calcit::List(xs) => {
      if matches!(
        xs.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::ParseCirruEdnAs
            | CalcitSyntax::TryParseCirruEdnAs
            | CalcitSyntax::DecodeMapAs
            | CalcitSyntax::TryDecodeMapAs
            | CalcitSyntax::EncodeMapAs,
          _,
        ))
      ) && let Some(graph) = xs.get(3).and_then(DataShapeGraph::from_calcit_handle)
      {
        deps.extend(graph.nominal_paths());
      }
      for item in xs.iter() {
        collect_compiled_dep_keys(item, deps);
      }
    }
    _ => {}
  }
}

/// `ns/def` pairs referenced by compiled code, including nominal types read by
/// typed EDN parse and decode calls; repeated and unregistered pairs are kept.
pub fn collect_compiled_dep_names(code: &Calcit) -> Vec<(Arc<str>, Arc<str>)> {
  let mut keys: Vec<(Arc<str>, Arc<str>)> = vec![];
  collect_compiled_dep_keys(code, &mut keys);
  keys
}

pub fn collect_compiled_deps(code: &Calcit) -> Vec<DefId> {
  let mut keys: Vec<(Arc<str>, Arc<str>)> = vec![];
  collect_compiled_dep_keys(code, &mut keys);

  let mut deps: Vec<DefId> = vec![];
  for (ns, def) in keys {
    if let Some(def_id) = lookup_def_id(&ns, &def)
      && !deps.contains(&def_id)
    {
      deps.push(def_id);
    }
  }
  deps.sort();
  deps
}

fn build_compiled_def(ns: &str, def: &str, payload: CompiledDefPayload) -> CompiledDef {
  let kind = CompiledDefKind::from_preprocessed_code(&payload.preprocessed_code);

  CompiledDef {
    def_id: ensure_def_id(ns, def),
    version_id: payload.version_id,
    kind,
    preprocessed_code: payload.preprocessed_code,
    codegen_form: payload.codegen_form,
    deps: payload.deps,
    type_summary: payload.type_summary,
    source_code: payload.source_code,
    schema: payload.schema,
    proven_guard: payload.proven_guard,
    synthesized_impl: payload.synthesized_impl,
    doc: payload.doc,
    examples: payload.examples,
  }
}

fn build_runtime_only_snapshot_fallback_compiled_def(ns: &str, def: &str, runtime_value: Calcit) -> Option<CompiledDef> {
  let codegen_form = data_to_calcit(&runtime_value, ns, def).ok()?;
  let kind = CompiledDefKind::from_runtime_value(&runtime_value);
  let deps = collect_compiled_deps(&codegen_form);

  Some(CompiledDef {
    def_id: ensure_def_id(ns, def),
    version_id: 0,
    kind,
    preprocessed_code: codegen_form.to_owned(),
    codegen_form,
    deps,
    type_summary: None,
    source_code: None,
    schema: DYNAMIC_TYPE.clone(),
    proven_guard: None,
    synthesized_impl: None,
    doc: Arc::from(""),
    examples: vec![],
  })
}

fn ensure_source_backed_compiled_def_for_snapshot(ns: &str, def: &str) -> Option<CompiledDef> {
  if let Some(compiled) = lookup_compiled_def(ns, def) {
    return Some(compiled);
  }

  if !has_def_code(ns, def) {
    return None;
  }

  let warnings: RefCell<Vec<calcit::LocatedWarning>> = RefCell::new(vec![]);
  if runner::preprocess::compile_source_def_for_snapshot(ns, def, &warnings, &CallStackList::default()).is_err() {
    return None;
  }

  lookup_compiled_def(ns, def)
}

pub fn write_compiled_def(ns: &str, def: &str, compiled: CompiledDef) {
  let mut program = PROGRAM_COMPILED_DATA_STATE.write().expect("write compiled program data");
  let file = program
    .entry(Arc::from(ns))
    .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
  file.defs.insert(Arc::from(def), compiled);
}

pub fn store_compiled_output(ns: &str, def: &str, payload: CompiledDefPayload) {
  let compiled = build_compiled_def(ns, def, payload);
  write_compiled_def(ns, def, compiled);
}

pub fn lookup_compiled_def(ns: &str, def: &str) -> Option<CompiledDef> {
  let program = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let file = program.get(ns)?;
  file.defs.get(def).cloned()
}

pub(crate) fn lookup_proven_guard(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let program = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  program.get(ns)?.defs.get(def)?.proven_guard.clone()
}

/// Metadata probes must not execute an initializer through an unfinished compile dependency.
pub(crate) fn compiled_initializer_has_pending_dependency(ns: &str, def: &str, pending: &HashSet<DefId>) -> bool {
  let program = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let Some(root) = program.get(ns).and_then(|file| file.defs.get(def)) else {
    return false;
  };
  if root.kind != CompiledDefKind::LazyValue {
    return false;
  }
  let mut queue = vec![root.def_id];
  let mut visited = HashSet::new();
  while let Some(id) = queue.pop() {
    if pending.contains(&id) {
      return true;
    }
    if !visited.insert(id) {
      continue;
    }
    if let Some(compiled) = program
      .values()
      .flat_map(|file| file.defs.values())
      .find(|entry| entry.def_id == id)
    {
      queue.extend(compiled.deps.iter().copied());
    }
  }
  false
}

fn with_compiled_def<T>(ns: &str, def: &str, f: impl FnOnce(&CompiledDef) -> T) -> Option<T> {
  let program = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let file = program.get(ns)?;
  let compiled = file.defs.get(def)?;
  Some(f(compiled))
}

fn is_compiled_executable_kind(kind: &CompiledDefKind) -> bool {
  matches!(
    kind,
    CompiledDefKind::Fn | CompiledDefKind::Macro | CompiledDefKind::Proc | CompiledDefKind::Syntax
  )
}

#[cfg(test)]
fn lookup_compiled_executable_code(ns: &str, def: &str) -> Option<Calcit> {
  with_compiled_def(ns, def, |compiled| {
    if is_compiled_executable_kind(&compiled.kind) {
      Some(compiled.preprocessed_code.to_owned())
    } else {
      None
    }
  })
  .flatten()
}

fn materialize_compiled_executable_payload(
  ns: &str,
  def: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  let Some(result) = with_compiled_def(ns, def, |compiled| {
    if !is_compiled_executable_kind(&compiled.kind) {
      return None;
    }

    match compiled.kind {
      CompiledDefKind::Proc | CompiledDefKind::Syntax => Some(Ok(compiled.preprocessed_code.to_owned())),
      CompiledDefKind::Fn | CompiledDefKind::Macro => Some(runner::evaluate_expr(
        &compiled.preprocessed_code,
        &CalcitScope::default(),
        ns,
        call_stack,
      )),
      CompiledDefKind::LazyValue | CompiledDefKind::Value => None,
    }
  })
  .flatten() else {
    return Ok(None);
  };

  let value = result.map_err(RuntimeResolveError::Eval)?;
  write_runtime_ready(ns, def, value.to_owned()).map_err(RuntimeResolveError::RuntimeSeed)?;
  Ok(Some(value))
}

pub fn resolve_compiled_executable_def(ns: &str, def: &str, call_stack: &CallStackList) -> Result<Option<Calcit>, RuntimeResolveError> {
  materialize_compiled_executable_payload(ns, def, call_stack)
}

fn resolve_runtime_ready_value(value: Calcit, call_stack: &CallStackList) -> Result<Calcit, RuntimeResolveError> {
  match value {
    Calcit::Thunk(thunk) => thunk.evaluated_default(call_stack).map_err(RuntimeResolveError::Eval),
    _ => Ok(value),
  }
}

fn resolve_runtime_cell_value(
  cell: RuntimeCell,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  match cell {
    RuntimeCell::Lazy { code, info } => CalcitThunk::Code { code, info }
      .evaluated_default(call_stack)
      .map(Some)
      .map_err(RuntimeResolveError::Eval),
    RuntimeCell::Ready(value) => resolve_runtime_ready_value(value, call_stack).map(Some),
    RuntimeCell::Resolving | RuntimeCell::Errored(_) => {
      if matches!(mode, RuntimeResolveMode::Strict) {
        Err(RuntimeResolveError::RuntimeCell(cell))
      } else {
        Ok(None)
      }
    }
    RuntimeCell::Cold => Ok(None),
  }
}

fn resolve_runtime_def_value(
  ns: &str,
  def: &str,
  def_id: Option<DefId>,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  let runtime_def_id = def_id.or_else(|| lookup_def_id(ns, def));

  if let Some(def_id) = runtime_def_id {
    match lookup_runtime_cell_by_id(def_id) {
      Some(RuntimeCell::Cold) | None => {
        let _ = seed_runtime_lazy_from_compiled(ns, def);
        // Re-read only after seeding changed the cell
        if let Some(cell) = lookup_runtime_cell_by_id(def_id) {
          return resolve_runtime_cell_value(cell, mode, call_stack);
        }
      }
      Some(cell) => {
        // Fast path: reuse the already-read cell (avoids redundant RwLock read)
        return resolve_runtime_cell_value(cell, mode, call_stack);
      }
    }
  }

  Ok(None)
}

pub fn resolve_runtime_or_compiled_def(
  ns: &str,
  def: &str,
  def_id: Option<DefId>,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  if let Some(value) = resolve_runtime_def_value(ns, def, def_id, mode, call_stack)? {
    return Ok(Some(value));
  }

  materialize_compiled_executable_payload(ns, def, call_stack)
}

fn annotation_from_value(value: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  let annotation = Arc::new(calcit::CalcitTypeAnnotation::from_calcit(value));
  if matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic) {
    None
  } else {
    Some(annotation)
  }
}

pub fn lookup_codegen_type_hint(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(schema) = with_compiled_def(ns, def, |compiled| compiled.schema.clone())
    && !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return Some(schema);
  }

  let source_schema = lookup_def_schema(ns, def);
  if !matches!(source_schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Some(source_schema);
  }

  lookup_runtime_ready(ns, def).as_ref().and_then(annotation_from_value)
}

/// Discard a compiled definition without modifying its runtime value.
#[doc(hidden)]
pub fn remove_compiled_def(ns: &str, def: &str) {
  let mut program = PROGRAM_COMPILED_DATA_STATE.write().expect("write compiled program data");
  if let Some(file) = program.get_mut(ns) {
    file.defs.remove(def);
    if file.defs.is_empty() {
      program.remove(ns);
    }
  }
}

fn remove_compiled_ns(ns: &str) {
  let mut program = PROGRAM_COMPILED_DATA_STATE.write().expect("write compiled program data");
  program.remove(ns);
}

fn collect_transitive_dependent_def_ids(compiled: &ProgramCompiledData, seed_ids: &HashSet<DefId>) -> HashSet<DefId> {
  if seed_ids.is_empty() {
    return HashSet::new();
  }

  let mut reverse_deps: HashMap<DefId, Vec<DefId>> = HashMap::new();
  for file in compiled.values() {
    for compiled_def in file.defs.values() {
      for dep in &compiled_def.deps {
        reverse_deps.entry(*dep).or_default().push(compiled_def.def_id);
      }
    }
  }

  let mut affected = seed_ids.clone();
  let mut pending: VecDeque<DefId> = seed_ids.iter().copied().collect();

  while let Some(def_id) = pending.pop_front() {
    if let Some(dependents) = reverse_deps.get(&def_id) {
      for dependent_id in dependents {
        if affected.insert(*dependent_id) {
          pending.push_back(*dependent_id);
        }
      }
    }
  }

  affected
}

fn collect_changed_seed_def_ids(changes: &snapshot::ChangesDict, index: &ProgramDefIdIndex) -> HashSet<DefId> {
  let mut seeds: HashSet<DefId> = HashSet::new();

  for ns in &changes.removed {
    if let Some(defs) = index.by_ns.get(ns) {
      seeds.extend(defs.values().copied());
    }
  }

  for (ns, info) in &changes.changed {
    if info.ns.is_some()
      && let Some(defs) = index.by_ns.get(ns)
    {
      seeds.extend(defs.values().copied());
    }

    for def in info.removed_defs.iter() {
      if let Some(def_id) = index.by_ns.get(ns).and_then(|defs| defs.get(def.as_str())) {
        seeds.insert(*def_id);
      }
    }

    // Metadata-only `changed-defs` entries land here as well: callers compiled
    // against the old schema/FFI contract must be rebuilt. `added-defs` naming
    // an already-loaded definition replaces it, so it is a seed too.
    for def in info.changed_defs.keys().chain(info.added_defs.keys()) {
      if let Some(def_id) = index.by_ns.get(ns).and_then(|defs| defs.get(def.as_str())) {
        seeds.insert(*def_id);
      }
    }
  }

  seeds
}

fn collect_reload_affected_def_ids(
  changes: &snapshot::ChangesDict,
  compiled: &ProgramCompiledData,
  index: &ProgramDefIdIndex,
) -> HashSet<DefId> {
  let seed_ids = collect_changed_seed_def_ids(changes, index);
  collect_transitive_dependent_def_ids(compiled, &seed_ids)
}

fn register_program_def_ids(program_data: &ProgramCodeData) {
  let mut index = PROGRAM_DEF_ID_INDEX.write().expect("write program def id index");
  let ProgramDefIdIndex { next_id, by_ns } = &mut *index;
  for (ns, file) in program_data {
    let ns_defs = by_ns.entry(Arc::clone(ns)).or_default();
    for def in file.defs.keys() {
      ns_defs.entry(Arc::clone(def)).or_insert_with(|| {
        let def_id = DefId(*next_id);
        *next_id += 1;
        def_id
      });
    }
  }
}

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

fn extract_import_map_with_advisories(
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

fn extract_file_data(file: &snapshot::FileInSnapShot, ns: Arc<str>) -> Result<ProgramFileData, String> {
  extract_file_data_with_advisories(file, ns, true)
}

fn extract_file_data_with_advisories(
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
fn program_def_entry_from_code_entry(entry: &snapshot::CodeEntry, ns: &str, def: &str) -> Result<ProgramDefEntry, String> {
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
fn program_def_entry_from_change(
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
fn validate_program_js_sources(program: &ProgramCodeData) -> Result<(), String> {
  use crate::js_ffi_source::{ffi_host_target_matches, ffi_host_type_path, is_core_js_ffi_opaque_type_in, validate_js_source_with};
  let has_head = |code: &Calcit, expected: &str| matches!(code, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol {sym,..}) if sym.as_ref() == expected));
  let resolve = |value: &CalcitTypeAnnotation, target, owner: &str, file: &ProgramFileData| {
    let has_def = |ns: &str, def: &str| program.get(ns).is_some_and(|f| f.defs.contains_key(def));
    if is_core_js_ffi_opaque_type_in(value, owner, &file.import_map, has_def) {
      return true;
    }
    let Some((ns, name)) = ffi_host_type_path(value, owner, &file.import_map, has_def) else {
      return false;
    };
    program
      .get(ns)
      .and_then(|file| file.defs.get(name))
      .is_some_and(|host| has_head(&host.code, "deftrait") && host.ffi.as_ref().is_some_and(|ffi| ffi_host_target_matches(ffi, target)))
  };
  for (ns, file) in program {
    for (name, entry) in &file.defs {
      let Some(ffi) = &entry.ffi else { continue };
      if validate_js_source_with(ffi, &entry.schema, &|value, target| resolve(value, target, ns, file))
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

fn extract_program_data_with_advisories(s: &Snapshot, emit_advisories: bool) -> Result<ProgramCodeData, String> {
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

// lookup without cloning
pub fn has_def_code(ns: &str, def: &str) -> bool {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  match &program_code.get(ns) {
    Some(v) => v.defs.contains_key(def),
    None => false,
  }
}

/// Whether a source-code namespace is loaded for the current entry.
pub fn has_ns_code(ns: &str) -> bool {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  program_code.contains_key(ns)
}

/// List all def names in a source-code namespace.
pub fn list_source_def_names(ns: &str) -> Vec<Arc<str>> {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  match program_code.get(ns) {
    Some(file) => {
      let mut names: Vec<Arc<str>> = file.defs.keys().cloned().collect();
      names.sort_unstable();
      names
    }
    None => vec![],
  }
}

/// Whether `name`, written in `ns`, names a top-level struct or enum.
pub fn names_nominal_type_definition(ns: &str, name: &str) -> bool {
  names_nominal_type_definition_within(ns, name, 8)
}

fn names_nominal_type_definition_within(ns: &str, name: &str, depth: usize) -> bool {
  if depth == 0 {
    return false;
  }
  let target = if let Some((alias, def)) = name.split_once('/') {
    let target_ns = lookup_ns_target_in_import(ns, alias).unwrap_or_else(|| Arc::from(alias));
    Some((target_ns, Arc::from(def)))
  } else if has_def_code(ns, name) {
    Some((Arc::from(ns), Arc::from(name)))
  } else {
    lookup_refer_target_in_import(ns, name)
      .or_else(|| has_def_code(crate::calcit::CORE_NS, name).then(|| (Arc::from(crate::calcit::CORE_NS), Arc::from(name))))
  };
  let Some((target_ns, def)) = target else { return false };
  let Some(code) = lookup_def_code(&target_ns, &def) else {
    return false;
  };
  if impl_attach::code_defines_nominal_type(&code) {
    return true;
  }
  // `def PointAlias Point` names the same definition.
  match &code {
    Calcit::List(items) if items.len() == 3 && matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if &**sym == "def") => {
      match &items[2] {
        Calcit::Symbol { sym, .. } => names_nominal_type_definition_within(&target_ns, sym, depth - 1),
        _ => false,
      }
    }
    _ => false,
  }
}

pub fn lookup_def_code(ns: &str, def: &str) -> Option<Calcit> {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program_code.get(ns)?;
  let entry = file.defs.get(def)?;
  Some(entry.code.to_owned())
}

/// Source-defined core predicates only retain builtin proofs when their
/// namespace, including dependencies and FFI contracts, is the bundled core.
/// Compare against the actual embedded source rather than trusting its name.
pub(crate) fn has_bundled_core_source() -> bool {
  static BUNDLED_CORE: LazyLock<(ProgramCodeData, ProgramCodeData)> = LazyLock::new(|| {
    let snapshot = crate::load_core_snapshot().expect("embedded core snapshot");
    let raw: ProgramCodeData = snapshot
      .files
      .iter()
      .filter(|(namespace, _)| !namespace.ends_with(".$meta"))
      .map(|(namespace, file)| {
        let name: Arc<str> = Arc::from(namespace.as_str());
        let data = extract_file_data(file, name.clone()).expect("embedded core source");
        (name, data)
      })
      .collect();
    let mut attached = raw.clone();
    impl_attach::attach_source_impls_detached(&mut attached).expect("attach embedded core source impls");
    (raw, attached)
  });
  // Source code a previous call already matched against the embedded core.
  // Preprocessing asks on every comparison it visits, and a deep comparison
  // of the whole core per call made large projects time out.
  type VerifiedCode = HashMap<(Arc<str>, Arc<str>), Calcit>;
  static VERIFIED_CODE: LazyLock<std::sync::Mutex<VerifiedCode>> = LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));
  // Schema parsing can re-enter PROGRAM_CODE_DATA. Initialize before taking
  // its read lock so a queued writer cannot deadlock a recursive read.
  // The answer for one write generation of the program source. Preprocessing
  // asks on every `=` comparison and condition it visits; rescanning every
  // core definition per call dominated codegen time on real projects.
  static CACHED_ANSWER: std::sync::Mutex<Option<(u64, bool)>> = std::sync::Mutex::new(None);
  let (bundled, attached_bundled) = LazyLock::force(&BUNDLED_CORE);
  let source = PROGRAM_CODE_DATA.read().expect("read program code");
  let generation = PROGRAM_CODE_DATA.generation();
  let mut cached = CACHED_ANSWER.lock().unwrap_or_else(|error| error.into_inner());
  if let Some((seen, answer)) = *cached
    && seen == generation
  {
    return answer;
  }
  let mut verified = VERIFIED_CODE.lock().unwrap_or_else(|error| error.into_inner());
  let answer = bundled.iter().all(|(namespace, bundled)| {
    source.get(namespace).is_some_and(|file| {
      file.import_map == bundled.import_map
        && bundled.defs.iter().all(|(name, expected)| {
          file.defs.get(name).is_some_and(|entry| {
            entry.ffi == expected.ffi && {
              let key = (namespace.to_owned(), name.to_owned());
              // Holding the verified value keeps its allocation alive, so a
              // shared pointer always means the same unchanged code.
              let known = match (&entry.code, verified.get(&key)) {
                (Calcit::List(code), Some(Calcit::List(seen))) => Arc::ptr_eq(code, seen),
                _ => false,
              };
              known || {
                let same = entry.code == expected.code
                  || attached_bundled
                    .get(namespace)
                    .and_then(|attached_file| attached_file.defs.get(name))
                    .is_some_and(|attached_entry| entry.code == attached_entry.code);
                if same {
                  verified.insert(key, entry.code.to_owned());
                }
                same
              }
            }
          })
        })
    })
  });
  *cached = Some((generation, answer));
  answer
}

pub fn lookup_def_schema(ns: &str, def: &str) -> Arc<CalcitTypeAnnotation> {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let Some(file) = program_code.get(ns) else {
    return DYNAMIC_TYPE.clone();
  };
  let Some(entry) = file.defs.get(def) else {
    return DYNAMIC_TYPE.clone();
  };
  entry.schema.clone()
}

/// lookup documentation for a definition from program data
pub fn lookup_def_doc(ns: &str, def: &str) -> Option<String> {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program_code.get(ns)?;
  let entry = file.defs.get(def)?;
  if entry.doc.is_empty() { None } else { Some(entry.doc.to_string()) }
}

/// lookup examples for a definition from program data
pub fn lookup_def_examples(ns: &str, def: &str) -> Option<Vec<Cirru>> {
  let program_code = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program_code.get(ns)?;
  let entry = file.defs.get(def)?;
  if entry.examples.is_empty() {
    None
  } else {
    Some(entry.examples.clone())
  }
}

/// Lookup optional host/FFI metadata attached to a definition's CodeEntry.
pub fn lookup_def_ffi(ns: &str, def: &str) -> Option<cirru_edn::Edn> {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let file = program_code.get(ns)?;
  file.defs.get(def)?.ffi.clone()
}

pub fn lookup_def_target_in_import(ns: &str, def: &str) -> Option<Arc<str>> {
  let program = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program.get(ns)?;
  let import_rule = file.import_map.get(def)?;
  match &**import_rule {
    ImportRule::NsReferDef(ns, _def) => Some(ns.to_owned()),
    ImportRule::NsAs(_ns) => None,
    ImportRule::NsDefault(_ns) => None,
  }
}

/// Names a namespace brings in with `:refer`, for "did you mean" hints.
pub fn list_refer_import_names(ns: &str) -> Vec<Arc<str>> {
  let program = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let Some(file) = program.get(ns) else {
    return vec![];
  };
  file
    .import_map
    .iter()
    .filter(|(_, rule)| matches!(rule.as_ref(), ImportRule::NsReferDef(..)))
    .map(|(name, _)| name.to_owned())
    .collect()
}

/// The namespace and definition a `:refer` import name points at.
pub fn lookup_refer_target_in_import(ns: &str, name: &str) -> Option<(Arc<str>, Arc<str>)> {
  let program = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program.get(ns)?;
  match &**file.import_map.get(name)? {
    ImportRule::NsReferDef(ns, def) => Some((ns.to_owned(), def.to_owned())),
    ImportRule::NsAs(_) | ImportRule::NsDefault(_) => None,
  }
}

pub fn lookup_ns_target_in_import(ns: &str, alias: &str) -> Option<Arc<str>> {
  let program = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program.get(ns)?;
  let import_rule = file.import_map.get(alias)?;
  match &**import_rule {
    ImportRule::NsReferDef(_ns, _def) => None,
    ImportRule::NsAs(ns) => Some(ns.to_owned()),
    ImportRule::NsDefault(_ns) => None,
  }
}

/// Resolve a nominal type name written in `declaring_ns` to its `(namespace, definition)`
/// through the namespace's import rules: `alias/Def` follows `:as` imports, a bare
/// `Def` checks local definitions, then `:refer` imports, then `calcit.core`.
/// Qualified names whose prefix is neither a known namespace nor an alias are kept
/// as written so callers report them as unresolved; unresolved bare names return `None`.
pub fn resolve_type_name_in_ns(declaring_ns: &str, name: &str) -> Option<(Arc<str>, Arc<str>)> {
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((prefix, def)) = stripped.rsplit_once('/') {
    if has_def_code(prefix, def) {
      Some((Arc::from(prefix), Arc::from(def)))
    } else if let Some(target_ns) = lookup_ns_target_in_import(declaring_ns, prefix) {
      Some((target_ns, Arc::from(def)))
    } else {
      Some((Arc::from(prefix), Arc::from(def)))
    }
  } else if has_def_code(declaring_ns, stripped) {
    Some((Arc::from(declaring_ns), Arc::from(stripped)))
  } else if let Some(target_ns) = lookup_def_target_in_import(declaring_ns, stripped) {
    Some((target_ns, Arc::from(stripped)))
  } else if has_def_code(crate::calcit::CORE_NS, stripped) {
    Some((Arc::from(crate::calcit::CORE_NS), Arc::from(stripped)))
  } else {
    None
  }
}

// imported via :default
pub fn lookup_default_target_in_import(at_ns: &str, alias: &str) -> Option<Arc<str>> {
  let program = { PROGRAM_CODE_DATA.read().expect("read program code") };
  let file = program.get(at_ns)?;
  let import_rule = file.import_map.get(alias)?;
  match &**import_rule {
    ImportRule::NsReferDef(_ns, _def) => None,
    ImportRule::NsAs(_ns) => None,
    ImportRule::NsDefault(ns) => Some(ns.to_owned()),
  }
}

/// Store a resolved value with its source declaration identity when missing.
/// Unevaluated thunks remain lazy; aliases preserve an existing identity.
pub fn write_runtime_ready(ns: &str, def: &str, value: Calcit) -> Result<(), String> {
  let def_id = ensure_def_id(ns, def);

  match value {
    Calcit::Thunk(CalcitThunk::Code { code, info }) => write_runtime_lazy(def_id, code, info),
    other => write_runtime_value(def_id, with_runtime_definition_ref(ns, def, other)),
  }

  Ok(())
}

/// Qualify metadata once, before either storing it or returning it to a caller.
/// Aliases and trait decoration must retain an existing declaration identity.
pub(crate) fn with_runtime_definition_ref(ns: &str, def: &str, value: Calcit) -> Calcit {
  match value {
    Calcit::Trait(trait_def) if trait_def.definition_ref.is_none() => {
      Calcit::Trait(Arc::new(trait_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    Calcit::StructDef(struct_def) if struct_def.definition_ref.is_none() => {
      Calcit::StructDef(Arc::new(struct_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    Calcit::EnumDef(enum_def) if enum_def.definition_ref().is_none() => {
      Calcit::EnumDef(Arc::new(enum_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    other => other,
  }
}

#[derive(Debug, Clone)]
struct SnapshotFillTask {
  ns: Arc<str>,
  def: Arc<str>,
  source_backed: bool,
  referenced_by_compiled: bool,
  runtime_value: Option<Calcit>,
}

fn collect_snapshot_fill_tasks(compiled: &CompiledProgram) -> Vec<SnapshotFillTask> {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let program_def_ids = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  let mut referenced_def_ids: HashSet<DefId> = HashSet::new();
  for file in compiled.values() {
    for compiled_def in file.defs.values() {
      referenced_def_ids.extend(compiled_def.deps.iter().copied());
    }
  }

  let mut tasks = vec![];

  for (ns, defs) in &program_def_ids.by_ns {
    let existing_defs = compiled.get(ns).map(|file| &file.defs);
    let source_file = program_code.get(ns.as_ref());

    for (def, def_id) in defs {
      if existing_defs.is_some_and(|defs| defs.contains_key(def.as_ref())) {
        continue;
      }

      let source_backed = source_file.is_some_and(|data| data.defs.contains_key(def.as_ref()));
      let referenced_by_compiled = referenced_def_ids.contains(def_id);
      let runtime_value = runtime.get(def_id.0 as usize).and_then(|cell| match cell {
        RuntimeCell::Ready(value) => Some(value.to_owned()),
        _ => None,
      });

      if !source_backed && (!referenced_by_compiled || runtime_value.is_none()) {
        continue;
      }

      tasks.push(SnapshotFillTask {
        ns: ns.to_owned(),
        def: def.to_owned(),
        source_backed,
        referenced_by_compiled,
        runtime_value,
      });
    }
  }

  tasks.sort_by(|a, b| a.ns.cmp(&b.ns).then_with(|| a.def.cmp(&b.def)));

  tasks
}

fn build_snapshot_fill_compiled_def(task: SnapshotFillTask) -> Option<CompiledDef> {
  if task.source_backed {
    return ensure_source_backed_compiled_def_for_snapshot(task.ns.as_ref(), task.def.as_ref());
  }

  if !task.source_backed
    && task.referenced_by_compiled
    && task.runtime_value.is_some()
    && let Some(runtime_value) = task.runtime_value
  {
    return build_runtime_only_snapshot_fallback_compiled_def(task.ns.as_ref(), task.def.as_ref(), runtime_value);
  }

  None
}

pub fn clone_compiled_program_snapshot() -> Result<CompiledProgram, String> {
  let mut compiled: CompiledProgram = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned();
  let tasks = collect_snapshot_fill_tasks(&compiled);

  for task in tasks {
    let ns = task.ns.clone();
    let def = task.def.clone();
    if let Some(compiled_def) = build_snapshot_fill_compiled_def(task) {
      let compiled_file = compiled.entry(ns).or_insert_with(|| CompiledFileData { defs: HashMap::new() });
      compiled_file.defs.insert(def, compiled_def);
    }
  }

  // Filling an unused source definition can synthesize a nominal method
  // callable and compile further dependencies. Keep those actual compiled
  // definitions as well as snapshot-only fallbacks, before codegen freezes its view.
  for (ns, file) in PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").iter() {
    let compiled_file = compiled
      .entry(ns.clone())
      .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
    compiled_file
      .defs
      .extend(file.defs.iter().map(|(name, definition)| (name.clone(), definition.clone())));
  }

  Ok(compiled)
}

/// Like [`clone_compiled_program_snapshot`], but only fills namespaces the
/// already compiled entries can reach: namespaces holding a compiled
/// definition, the namespaces they import (transitively), and `calcit.core`.
/// Dependency demo and test namespaces that no entry imports are left out,
/// so JS codegen neither compiles nor emits them. A reachable namespace is
/// still filled completely, and a namespace that filling compiles into
/// joins the scope the same way.
pub fn clone_reachable_compiled_program_snapshot() -> Result<CompiledProgram, String> {
  let mut compiled: CompiledProgram = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned();
  let mut scope: HashSet<Arc<str>> = HashSet::new();
  let mut pending: Vec<Arc<str>> = compiled.keys().cloned().collect();
  pending.push(Arc::from(crate::calcit::CORE_NS));
  while !pending.is_empty() {
    extend_with_import_closure(&mut scope, pending);
    let tasks = collect_snapshot_fill_tasks(&compiled)
      .into_iter()
      // A runtime-only definition referenced by compiled code is kept
      // wherever it lives, as the full snapshot does.
      .filter(|task| task.referenced_by_compiled || scope.contains(&task.ns));
    for task in tasks {
      let ns = task.ns.clone();
      let def = task.def.clone();
      if let Some(compiled_def) = build_snapshot_fill_compiled_def(task) {
        let compiled_file = compiled.entry(ns).or_insert_with(|| CompiledFileData { defs: HashMap::new() });
        compiled_file.defs.insert(def, compiled_def);
      }
    }
    // Filling can compile further dependencies; keep them, as the full
    // snapshot does, and fill their namespaces in the next round.
    for (ns, file) in PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").iter() {
      let compiled_file = compiled
        .entry(ns.clone())
        .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
      for (name, definition) in &file.defs {
        compiled_file.defs.insert(name.clone(), definition.clone());
      }
    }
    pending = compiled.keys().filter(|ns| !scope.contains(*ns)).cloned().collect();
    // Filling a sibling definition can introduce a typed codec's nominal
    // dependency without compiling that type. Follow these new edges too;
    // otherwise JS emits an import whose namespace never enters the snapshot.
    pending.extend(
      collect_snapshot_fill_tasks(&compiled)
        .into_iter()
        .filter(|task| task.referenced_by_compiled && !scope.contains(&task.ns))
        .map(|task| task.ns),
    );
  }
  Ok(compiled)
}

/// Add `roots` and every source namespace they import, transitively.
fn extend_with_import_closure(scope: &mut HashSet<Arc<str>>, roots: Vec<Arc<str>>) {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let mut stack = roots;
  while let Some(ns) = stack.pop() {
    if !scope.insert(ns.clone()) {
      continue;
    }
    let Some(file) = program_code.get(&ns) else {
      continue;
    };
    for rule in file.import_map.values() {
      let target = match rule.as_ref() {
        ImportRule::NsAs(target) | ImportRule::NsReferDef(target, _) | ImportRule::NsDefault(target) => target,
      };
      if program_code.contains_key(target) && !scope.contains(target) {
        stack.push(target.clone());
      }
    }
  }
}

/// Clone only definitions that have already been preprocessed.
///
/// Unlike `clone_compiled_program_snapshot`, this does not materialize every
/// source definition. It is intended for read-only dependency queries after
/// callers have explicitly compiled their roots.
pub fn clone_existing_compiled_program() -> CompiledProgram {
  PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").clone()
}

/// Restore the compiled cache on drop unless the caller commits the new cache.
/// Like other program-state mutations, this requires exclusive compiler ownership.
pub struct CompiledProgramCheckpoint(Option<CompiledProgram>);

impl CompiledProgramCheckpoint {
  /// Keep the current cache instead of restoring the checkpoint on drop.
  pub fn commit(mut self) {
    self.0 = None;
  }
}

impl Drop for CompiledProgramCheckpoint {
  fn drop(&mut self) {
    if let Some(saved) = self.0.take() {
      *PROGRAM_COMPILED_DATA_STATE.write().unwrap_or_else(|error| error.into_inner()) = saved;
    }
  }
}

pub fn checkpoint_compiled_program() -> CompiledProgramCheckpoint {
  CompiledProgramCheckpoint(Some(clone_existing_compiled_program()))
}

/// Snapshot the set of already-compiled non-bundled `(ns, def)` keys so
/// speculative snapshot filling can remove any newly compiled non-bundled
/// siblings without touching or cloning the bundled `calcit.core` cache.
pub fn snapshot_non_bundled_compiled_keys() -> HashSet<(Arc<str>, Arc<str>)> {
  let state = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let mut keys = HashSet::new();
  for (ns, file) in state.iter() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    for def in file.defs.keys() {
      keys.insert((ns.clone(), def.clone()));
    }
  }
  keys
}

/// Remove any non-bundled `(ns, def)` entries from `PROGRAM_COMPILED_DATA_STATE`
/// that were not present in `prior_keys`.
pub fn prune_new_non_bundled_compiled_keys(prior_keys: &HashSet<(Arc<str>, Arc<str>)>) {
  let mut state = PROGRAM_COMPILED_DATA_STATE.write().expect("write compiled program data");
  for (ns, file) in state.iter_mut() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    file.defs.retain(|def, _| prior_keys.contains(&(ns.clone(), def.clone())));
  }
  state.retain(|ns, file| crate::calcit::is_bundled_core_ns(ns.as_ref()) || !file.defs.is_empty());
}

/// Install one explicitly named source namespace for an isolated compiler test.
#[cfg(test)]
pub(crate) fn install_internal_source_namespace(ns: Arc<str>, file: ProgramFileData) -> Result<(), String> {
  let mut source = PROGRAM_CODE_DATA.write().map_err(|error| error.to_string())?;
  if source.contains_key(&ns) {
    return Err(format!("internal source namespace already exists: {ns}"));
  }
  clear_runtime_ns(&ns);
  remove_compiled_ns(&ns);
  for def in file.defs.keys() {
    let _ = register_program_def_id(&ns, def);
  }
  source.insert(ns, file);
  Ok(())
}

/// Remove a namespace installed by an internal isolated session.
#[cfg(test)]
pub(crate) fn remove_internal_source_namespace(ns: &str) {
  clear_runtime_ns(ns);
  PROGRAM_CODE_DATA.write().expect("write program code").remove(ns);
  remove_compiled_ns(ns);
}

/// Apply an incremental change dictionary to the loaded program.
///
/// Every namespace and definition is validated and built before anything is
/// mutated, so an error leaves the whole program (code, runtime values and
/// compiled caches) exactly as it was.
pub fn apply_code_changes(changes: &snapshot::ChangesDict) -> Result<(), String> {
  snapshot::validate_incremental_macro_schemas(changes)?;
  let mut program_code = PROGRAM_CODE_DATA.write().expect("open program code");

  // Phase 1: build. Nothing global is touched here.
  let mut added_files: HashMap<Arc<str>, ProgramFileData> = HashMap::with_capacity(changes.added.len());
  for (ns, file) in &changes.added {
    added_files.insert(ns.to_owned(), extract_file_data(file, ns.to_owned())?);
  }
  let mut changed_files: Vec<(&Arc<str>, &snapshot::FileChangeInfo, ProgramFileData)> = Vec::with_capacity(changes.changed.len());
  for (ns, info) in &changes.changed {
    // Added namespaces are applied before removals, and removals before
    // changes, so a changed namespace sees an added file but not a removed one.
    let base = if changes.removed.contains(ns) {
      None
    } else {
      added_files.get(ns).or_else(|| program_code.get(ns))
    };
    let mut file = base.cloned().ok_or_else(|| format!("can not load ns: {ns}"))?;
    if let Some(v) = &info.ns {
      file.import_map = extract_import_map(v, ns)?;
    }
    for (def, change) in &info.added_defs {
      // Legacy `added-defs` code never inherited metadata, keep that behaviour.
      let entry = program_def_entry_from_change(change, None, ns, def)?;
      file.defs.insert(def.as_str().into(), entry);
    }
    for def in &info.removed_defs {
      file.defs.remove(def.as_str());
    }
    for (def, change) in &info.changed_defs {
      // `file` already reflects this message's additions and removals, so a
      // code-only change keeps just-added metadata and a removed definition
      // has none to keep.
      let entry = program_def_entry_from_change(change, file.defs.get(def.as_str()), ns, def)?;
      file.defs.insert(def.as_str().into(), entry);
    }
    changed_files.push((ns, info, file));
  }

  // Stage `(:impls …)` attachments on a copy so any attachment error rejects
  // the reload before live code, runtime values, or compiled caches are altered.
  let mut staged_program = program_code.clone();
  for (ns, file_info) in &added_files {
    staged_program.insert(ns.to_owned(), file_info.to_owned());
  }
  for ns in &changes.removed {
    staged_program.remove(ns);
  }
  for (ns, _, file) in &changed_files {
    staged_program.insert((*ns).to_owned(), file.to_owned());
  }
  validate_program_js_sources(&staged_program)?;
  let staged_attachments = impl_attach::stage_source_impls(&staged_program)?;

  // Phase 2: commit.
  // Slot-only references are absent from runtime dependency edges. Rebuild
  // consumers when source changes, including transitive representative aliases.
  if !calcit::entry_type_slots().is_empty() {
    // Invalidate ready values while the old dependency edges still exist.
    clear_runtime_caches_for_changes(changes, false)?;
    PROGRAM_COMPILED_DATA_STATE.write().expect("invalidate slot consumers").clear();
  }
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  for (ns, file_info) in added_files {
    for def in file_info.defs.keys() {
      let _ = register_program_def_id(&ns, def);
    }
    remove_compiled_ns(&ns);
    program_code.insert(ns, file_info);
  }
  for ns in &changes.removed {
    clear_runtime_ns(ns);
    program_code.remove(ns);
    remove_compiled_ns(ns);
  }
  for (ns, info, file) in changed_files {
    for def in info.added_defs.keys() {
      let _ = register_program_def_id(ns, def);
      clear_runtime_value(ensure_def_id(ns, def));
      remove_compiled_def(ns, def);
    }
    for def in &info.removed_defs {
      if let Some(def_id) = lookup_def_id(ns, def) {
        clear_runtime_value(def_id);
      }
      remove_compiled_def(ns, def);
    }
    for def in info.changed_defs.keys() {
      clear_runtime_value(register_program_def_id(ns, def));
      remove_compiled_def(ns, def);
    }
    program_code.insert(ns.to_owned(), file);
  }

  // `defimpl Type Trait` attaches to its type's definition, which may live in
  // a namespace this change did not touch. Commit validated attachments and
  // rebuild every type whose attached code changed, with its dependents.
  let before = impl_attach::generated_attachments();
  let after = impl_attach::commit_staged_impls(&mut program_code, staged_attachments);
  let mut seed_ids: HashSet<DefId> = HashSet::new();
  for key in before.keys().chain(after.iter()) {
    let (ns, def) = key;
    let Some(entry) = program_code.get(ns).and_then(|file| file.defs.get(def)) else {
      continue;
    };
    if before.get(key) != Some(&entry.code) {
      seed_ids.insert(register_program_def_id(ns, def));
    }
  }
  drop(program_code);
  {
    let mut source_cirru = PROGRAM_SOURCE_CIRRU.write().unwrap_or_else(|error| error.into_inner());
    for (ns, file) in &changes.added {
      if ns.ends_with(".$meta") {
        continue;
      }
      let defs = file
        .defs
        .iter()
        .map(|(def, entry)| (Arc::from(def.as_str()), entry.code.clone()))
        .collect();
      source_cirru.insert(ns.to_owned(), defs);
    }
    for ns in &changes.removed {
      source_cirru.remove(ns);
    }
    for (ns, info) in &changes.changed {
      if let Some(defs) = source_cirru.get_mut(ns) {
        for (def, change) in &info.added_defs {
          let code = match change {
            snapshot::DefinitionChange::Entry(entry) => entry.code.clone(),
            snapshot::DefinitionChange::Code(code) => code.clone(),
          };
          defs.insert(Arc::from(def.as_str()), code);
        }
        for def in &info.removed_defs {
          defs.remove(def.as_str());
        }
        for (def, change) in &info.changed_defs {
          let code = match change {
            snapshot::DefinitionChange::Entry(entry) => entry.code.clone(),
            snapshot::DefinitionChange::Code(code) => code.clone(),
          };
          defs.insert(Arc::from(def.as_str()), code);
        }
      }
    }
  }
  if !seed_ids.is_empty() {
    let affected = {
      let compiled = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
      let mut affected = collect_transitive_dependent_def_ids(&compiled, &seed_ids);
      affected.extend(seed_ids.iter().copied());
      affected
    };
    for def_id in &affected {
      clear_runtime_value(*def_id);
    }
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    for file in compiled.values_mut() {
      file.defs.retain(|_, compiled_def| !affected.contains(&compiled_def.def_id));
    }
    compiled.retain(|_, file| !file.defs.is_empty());
  }

  Ok(())
}

/// clear runtime and compiled caches after reloading
pub fn clear_runtime_caches_for_reload(init_ns: Arc<str>, reload_ns: Arc<str>, reload_libs: bool) -> Result<(), String> {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  if reload_libs {
    let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    runtime.clear();
    compiled.clear();
    return Ok(());
  }

  let init_pkg = extract_pkg_from_ns(init_ns.to_owned()).ok_or_else(|| format!("failed to extract pkg from: {init_ns}"))?;
  let reload_pkg = extract_pkg_from_ns(reload_ns.to_owned()).ok_or_else(|| format!("failed to extract pkg from: {reload_ns}"))?;
  let ns_keys: Vec<Arc<str>> = {
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    index.by_ns.keys().cloned().collect()
  };

  let mut changes = snapshot::ChangesDict::default();
  for ns in ns_keys {
    if ns == init_pkg || ns == reload_pkg || ns.starts_with(&format!("{init_pkg}.")) || ns.starts_with(&format!("{reload_pkg}.")) {
      changes.changed.insert(
        ns,
        snapshot::FileChangeInfo {
          ns: Some(Cirru::Leaf(Arc::from("ns"))),
          added_defs: HashMap::new(),
          removed_defs: HashSet::new(),
          changed_defs: HashMap::new(),
        },
      );
    }
  }

  clear_runtime_caches_for_changes(&changes, false)
}

pub fn clear_runtime_caches_for_changes(changes: &snapshot::ChangesDict, reload_libs: bool) -> Result<(), String> {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  if reload_libs {
    let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    runtime.clear();
    compiled.clear();
    return Ok(());
  }

  let affected_def_ids = {
    let compiled = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    collect_reload_affected_def_ids(changes, &compiled, &index)
  };

  if affected_def_ids.is_empty() {
    return Ok(());
  }

  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
  for def_id in &affected_def_ids {
    if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
      *slot = RuntimeCell::Cold;
    }
  }

  let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
  for file in compiled.values_mut() {
    file.defs.retain(|_, compiled_def| !affected_def_ids.contains(&compiled_def.def_id));
  }
  compiled.retain(|_, file| !file.defs.is_empty());

  Ok(())
}

/// Return the original written code when `extract_program_data` synthesized a
/// top-level `calcit.core/impl-traits` wrapper for `(:impls …)`.
pub fn written_source_code_for_attached_def(ns: &str, def: &str, code: &Calcit) -> Option<Calcit> {
  impl_attach::written_source_code(ns, def, code)
}
