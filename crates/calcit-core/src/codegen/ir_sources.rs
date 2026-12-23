//! Reader-facing definition data written into `program-ir.cirru` as `:sources`.
//!
//! The compiled `:files` section only holds lowered code. Tools that show a
//! program to people (calcit-viewer) also need the Snapshot source, docs,
//! declared schemas, the type the compiler settled on, dependency edges and
//! inferred types keyed by the same source paths `query type-at --path` uses.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, RwLock};

use cirru_edn::{Edn, EdnListView};
use cirru_parser::Cirru;
use md5::{Digest, Md5};

use crate::calcit::data_shape::DataShapeGraph;
use crate::calcit::{
  Calcit, CalcitImport, CalcitLocal, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, DYNAMIC_TYPE, LocatedWarning, MacroExpansionType,
  MacroSyntaxType, MethodKind, OpenTypeFamily,
};
use crate::call_stack::CallStackList;
use crate::program::{self, CompiledDefKind};
use crate::runner::preprocess;
use crate::snapshot::{self, ChangesDict, CodeEntry, Snapshot};

/// Where a namespace comes from, which decides how much is emitted for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrSourceOrigin {
  /// Every definition, with per-path inferred types.
  Project,
  /// Only definitions held by the compiled program, without per-path types.
  Dep,
  /// Same as `Dep`, for the bundled `calcit.*` namespaces.
  Core,
}

impl IrSourceOrigin {
  fn tag(self) -> Edn {
    Edn::tag(match self {
      Self::Project => "project",
      Self::Dep => "dep",
      Self::Core => "core",
    })
  }
}

#[derive(Debug, Clone)]
struct IrSourceFile {
  origin: IrSourceOrigin,
  ns_code: Cirru,
  ns_doc: Arc<str>,
  /// Full Snapshot `CodeEntry` per definition (source, schema, tags, ffi, tests).
  defs: HashMap<Arc<str>, CodeEntry>,
}

impl IrSourceFile {
  fn from_snapshot(origin: IrSourceOrigin, file: &snapshot::FileInSnapShot) -> Self {
    IrSourceFile {
      origin,
      ns_code: file.ns.code.to_owned(),
      ns_doc: Arc::from(file.ns.doc.as_str()),
      defs: file
        .defs
        .iter()
        .map(|(def, entry)| (Arc::from(def.as_str()), entry.clone()))
        .collect(),
    }
  }
}

fn code_only_entry(code: &Cirru) -> CodeEntry {
  CodeEntry {
    doc: String::new(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: code.to_owned(),
    schema: DYNAMIC_TYPE.clone(),
    ffi: None,
  }
}

fn test_pairs(tests: &[snapshot::TestEntry]) -> Vec<(String, Cirru)> {
  tests.iter().map(|test| (test.name.to_owned(), test.code.to_owned())).collect()
}

#[derive(Debug, Clone, Default)]
struct IrSourceIndex {
  package: String,
  snapshot_path: String,
  /// Snapshot entries by name: init-fn, reload-fn and description.
  entries: Vec<(String, String, String, String)>,
  files: HashMap<Arc<str>, IrSourceFile>,
}

static IR_SOURCES: RwLock<Option<IrSourceIndex>> = RwLock::new(None);

/// Keep the Snapshot source for `:sources`. The program registry only holds
/// parsed code, where reader shorthand such as `'T` is already expanded and
/// no longer matches the source paths readers point at.
pub fn install_ir_sources(snapshot: &Snapshot, snapshot_path: &str, project_namespaces: &HashSet<String>) {
  let mut files = HashMap::with_capacity(snapshot.files.len());
  for (ns, file) in &snapshot.files {
    if ns.ends_with(".$meta") {
      continue;
    }
    let origin = if project_namespaces.contains(ns) {
      IrSourceOrigin::Project
    } else if ns == "calcit" || ns.starts_with("calcit.") {
      IrSourceOrigin::Core
    } else {
      IrSourceOrigin::Dep
    };
    files.insert(Arc::from(ns.as_str()), IrSourceFile::from_snapshot(origin, file));
  }
  let mut entries: Vec<(String, String, String, String)> = snapshot
    .entries
    .iter()
    .map(|(name, entry)| {
      (
        name.to_owned(),
        entry.init_fn.to_owned(),
        entry.reload_fn.to_owned(),
        entry.description.to_owned(),
      )
    })
    .collect();
  entries.sort();
  *IR_SOURCES.write().expect("write IR sources") = Some(IrSourceIndex {
    package: snapshot.package.to_owned(),
    snapshot_path: snapshot_path.to_owned(),
    entries,
    files,
  });
}

/// Mirror an incremental reload so `ir --watch` keeps writing current source.
pub fn apply_ir_source_changes(changes: &ChangesDict) {
  let mut guard = IR_SOURCES.write().expect("write IR sources");
  if let Some(index) = guard.as_mut() {
    apply_changes_to(index, changes);
  }
}

fn apply_changes_to(index: &mut IrSourceIndex, changes: &ChangesDict) {
  for ns in &changes.removed {
    index.files.remove(ns);
  }
  for (ns, file) in &changes.added {
    index
      .files
      .insert(ns.to_owned(), IrSourceFile::from_snapshot(IrSourceOrigin::Project, file));
  }
  for (ns, info) in &changes.changed {
    let Some(file) = index.files.get_mut(ns) else { continue };
    if let Some(code) = &info.ns {
      code.clone_into(&mut file.ns_code);
    }
    for def in &info.removed_defs {
      file.defs.remove(def.as_str());
    }
    // Tests follow `program::apply_code_changes`: a full CodeEntry replaces them, a
    // code-only change keeps the loaded ones, and a code-only addition starts without any.
    for (def, change) in &info.added_defs {
      match change {
        snapshot::DefinitionChange::Entry(entry) => {
          file.defs.insert(Arc::from(def.as_str()), entry.clone());
        }
        snapshot::DefinitionChange::Code(code) => {
          file.defs.insert(Arc::from(def.as_str()), code_only_entry(code));
        }
      }
    }
    for (def, change) in &info.changed_defs {
      match change {
        snapshot::DefinitionChange::Entry(entry) => {
          file.defs.insert(Arc::from(def.as_str()), entry.clone());
        }
        snapshot::DefinitionChange::Code(code) => {
          if let Some(existing) = file.defs.get_mut(def.as_str()) {
            code.clone_into(&mut existing.code);
          } else {
            file.defs.insert(Arc::from(def.as_str()), code_only_entry(code));
          }
        }
      }
    }
  }
}

pub(crate) fn has_ir_sources() -> bool {
  IR_SOURCES.read().expect("read IR sources").is_some()
}

/// `:meta` describes the artifact so readers can check what produced it.
pub(crate) fn dump_meta(generated_at_ms: f64) -> Edn {
  let guard = IR_SOURCES.read().expect("read IR sources");
  let (package, snapshot_path) = guard
    .as_ref()
    .map(|index| (index.package.as_str(), index.snapshot_path.as_str()))
    .unwrap_or(("", ""));
  let entries = guard
    .as_ref()
    .map(|index| {
      index
        .entries
        .iter()
        .map(|(name, init_fn, reload_fn, description)| {
          (
            Edn::str(name.as_str()),
            Edn::map_from_iter([
              (Edn::tag("init-fn"), Edn::str(init_fn.as_str())),
              (Edn::tag("reload-fn"), Edn::str(reload_fn.as_str())),
              (Edn::tag("description"), Edn::str(description.as_str())),
            ]),
          )
        })
        .collect::<Vec<_>>()
    })
    .unwrap_or_default();
  Edn::map_from_iter([
    (Edn::tag("entries"), Edn::map_from_iter(entries)),
    (Edn::tag("schema-version"), Edn::Number(1.0)),
    (Edn::tag("calcit-version"), Edn::str(env!("CARGO_PKG_VERSION"))),
    (Edn::tag("package"), Edn::str(package)),
    (Edn::tag("snapshot"), Edn::str(snapshot_path)),
    (Edn::tag("generated-at"), Edn::Number(generated_at_ms)),
  ])
}

/// Build `:sources`. `compiled` lists the definitions the program held before
/// this call: library namespaces are limited to it, while project definitions
/// outside it are compiled here so readers also see their types and dependencies.
pub(crate) fn dump_sources(compiled: &HashMap<Arc<str>, HashSet<Arc<str>>>) -> Edn {
  let index = match IR_SOURCES.read().expect("read IR sources").as_ref() {
    Some(index) => index.clone(),
    None => return Edn::map_from_iter(Vec::<(Edn, Edn)>::new()),
  };
  let mut namespaces: Vec<&Arc<str>> = index.files.keys().collect();
  namespaces.sort();

  // Pre-compile all project definitions before emitting so cross-namespace
  // trait/implementor lookups see every nominal definition regardless of order.
  let mut compile_errors: HashMap<(&str, &str), String> = HashMap::new();
  let mut has_trait_defs = false;
  for ns in &namespaces {
    let file = &index.files[*ns];
    let reached = compiled.get(*ns);
    let mut def_names: Vec<&Arc<str>> = file
      .defs
      .keys()
      .filter(|def| file.origin == IrSourceOrigin::Project || reached.is_some_and(|defs| defs.contains(*def)))
      .collect();
    def_names.sort();
    for def in def_names {
      let entry = &file.defs[def];
      if is_trait_definition_entry(entry) {
        has_trait_defs = true;
      }
      if file.origin == IrSourceOrigin::Project {
        let warnings = RefCell::new(vec![]);
        if let Err(failure) = preprocess::compile_source_def_for_snapshot(ns, def, &warnings, &CallStackList::default()) {
          compile_errors.insert((ns.as_ref(), def.as_ref()), failure.msg);
        }
      }
    }
  }

  let trait_implementors = if has_trait_defs {
    build_trait_implementors_index(&index)
  } else {
    HashMap::new()
  };

  // Collect outgoing `:deps` and `:calls` for every emitted definition first,
  // then build exact reverse `:callers` and `:referenced-by` indexes.
  let mut edges_by_def: HashMap<(&str, &str), DefEdgeSet> = HashMap::new();
  let mut callers_index: HashMap<String, BTreeSet<String>> = HashMap::new();
  let mut referenced_by_index: HashMap<String, BTreeSet<String>> = HashMap::new();
  for &ns in &namespaces {
    let file = &index.files[ns];
    let reached = compiled.get(ns);
    let mut def_names: Vec<&Arc<str>> = file
      .defs
      .keys()
      .filter(|def| file.origin == IrSourceOrigin::Project || reached.is_some_and(|defs| defs.contains(*def)))
      .collect();
    def_names.sort();
    for def in def_names {
      let entry = &file.defs[def];
      let compiled_def = program::lookup_compiled_def(ns, def);
      let declared = program::lookup_def_schema(ns, def);
      let edges = collect_def_edges(ns, def, entry, compiled_def.as_ref(), &declared);
      let self_id = format!("{ns}/{def}");
      for callee in &edges.calls {
        callers_index.entry(callee.clone()).or_default().insert(self_id.clone());
      }
      for dep in &edges.deps {
        referenced_by_index.entry(dep.clone()).or_default().insert(self_id.clone());
      }
      edges_by_def.insert((ns.as_ref(), def.as_ref()), edges);
    }
  }

  let mut entries: Vec<(Edn, Edn)> = Vec::new();
  for &ns in &namespaces {
    let file = &index.files[ns];
    let reached = compiled.get(ns);
    let mut def_names: Vec<&Arc<str>> = file
      .defs
      .keys()
      .filter(|def| file.origin == IrSourceOrigin::Project || reached.is_some_and(|defs| defs.contains(*def)))
      .collect();
    // An empty project namespace still has an `ns` form readers can show.
    if def_names.is_empty() && file.origin != IrSourceOrigin::Project {
      continue;
    }
    def_names.sort();
    let defs = def_names
      .into_iter()
      .map(|def| {
        let entry = &file.defs[def];
        let error = compile_errors.get(&(ns.as_ref(), def.as_ref())).map(String::as_str);
        let edges = edges_by_def.remove(&(ns.as_ref(), def.as_ref())).unwrap_or_default();
        let self_id = format!("{ns}/{def}");
        let callers = callers_index
          .get(&self_id)
          .map(|set| set.iter().cloned().collect::<Vec<_>>())
          .unwrap_or_default();
        let referenced_by = referenced_by_index
          .get(&self_id)
          .map(|set| set.iter().cloned().collect::<Vec<_>>())
          .unwrap_or_default();
        (
          Edn::str(def.as_ref()),
          dump_def(
            ns,
            def,
            entry,
            file.origin,
            error,
            &trait_implementors,
            edges,
            callers,
            referenced_by,
          ),
        )
      })
      .collect::<Vec<_>>();
    entries.push((
      Edn::str(ns.as_ref()),
      Edn::map_from_iter([
        (Edn::tag("origin"), file.origin.tag()),
        (Edn::tag("ns-doc"), Edn::str(file.ns_doc.as_ref())),
        (Edn::tag("ns-code"), Edn::Quote(file.ns_code.to_owned())),
        (Edn::tag("defs"), Edn::map_from_iter(defs)),
      ]),
    ));
  }
  Edn::map_from_iter(entries)
}

#[allow(clippy::too_many_arguments)]
fn dump_def(
  ns: &str,
  def: &str,
  entry: &CodeEntry,
  origin: IrSourceOrigin,
  error: Option<&str>,
  trait_implementors: &HashMap<String, Vec<String>>,
  edges: DefEdgeSet,
  callers: Vec<String>,
  referenced_by: Vec<String>,
) -> Edn {
  let source = &entry.code;
  let tests = test_pairs(&entry.tests);
  let compiled = program::lookup_compiled_def(ns, def);

  let declared = program::lookup_def_schema(ns, def);
  let schema = if snapshot::schema_annotation_is_missing(&declared) {
    Edn::Nil
  } else {
    Edn::str(type_display(&declared))
  };
  let effective_annotation = compiled.as_ref().and_then(|_| program::lookup_codegen_type_hint(ns, def));
  let effective = effective_annotation
    .as_ref()
    .map(|annotation| Edn::str(type_display(annotation)))
    .unwrap_or(Edn::Nil);
  let doc = program::lookup_def_doc(ns, def).unwrap_or_default();

  let DefEdgeSet { deps, calls } = edges;

  let types = if origin == IrSourceOrigin::Project && error.is_none() {
    collect_path_types(ns, def, source, compiled.as_ref().map(|compiled| &compiled.preprocessed_code))
  } else {
    BTreeMap::new()
  };

  let layer = preprocess::classify_code_entry(ns, def, entry);
  let features = collect_def_features(&declared, effective_annotation.as_deref());
  let topology = collect_nominal_topology(ns, def, entry, trait_implementors);

  let schema_text = match &schema {
    Edn::Str(text) => text.to_string(),
    _ => String::new(),
  };
  let mut entries = vec![
    (Edn::tag("hash"), Edn::str(source_hash(source, &schema_text, &doc, &tests))),
    (Edn::tag("head"), source_head(source)),
    (
      Edn::tag("kind"),
      // Core syntax such as `defn` or `if` is registered as a runtime stub; name it for readers.
      if ns == crate::calcit::CORE_NS && CalcitSyntax::is_valid(def) {
        Edn::tag("syntax")
      } else {
        compiled
          .as_ref()
          .map(|compiled| compiled_kind_tag(&compiled.kind))
          .unwrap_or(Edn::Nil)
      },
    ),
    (Edn::tag("layer"), Edn::tag(layer.as_str())),
    (Edn::tag("doc"), Edn::str(doc)),
    (Edn::tag("source"), Edn::Quote(source.to_owned())),
    (Edn::tag("schema"), schema),
    (Edn::tag("type"), effective),
    (Edn::tag("deps"), Edn::List(EdnListView(deps.into_iter().map(Edn::str).collect()))),
    (
      Edn::tag("types"),
      Edn::List(EdnListView(
        types
          .into_iter()
          .map(|(path, annotation)| Edn::List(EdnListView(vec![Edn::str(path), Edn::str(annotation)])))
          .collect(),
      )),
    ),
  ];
  if !calls.is_empty() {
    entries.push((Edn::tag("calls"), Edn::List(EdnListView(calls.into_iter().map(Edn::str).collect()))));
  }
  if !callers.is_empty() {
    entries.push((
      Edn::tag("callers"),
      Edn::List(EdnListView(callers.into_iter().map(Edn::str).collect())),
    ));
  }
  if !referenced_by.is_empty() {
    entries.push((
      Edn::tag("referenced-by"),
      Edn::List(EdnListView(referenced_by.into_iter().map(Edn::str).collect())),
    ));
  }
  if !features.is_empty() {
    entries.push((
      Edn::tag("features"),
      Edn::List(EdnListView(features.into_iter().map(Edn::tag).collect())),
    ));
  }
  if let Some(shape) = topology.shape {
    entries.push((Edn::tag("shape"), shape));
  }
  if !topology.traits.is_empty() {
    entries.push((
      Edn::tag("traits"),
      Edn::List(EdnListView(topology.traits.into_iter().map(Edn::str).collect())),
    ));
  }
  if !topology.implementors.is_empty() {
    entries.push((
      Edn::tag("implementors"),
      Edn::List(EdnListView(topology.implementors.into_iter().map(Edn::str).collect())),
    ));
  }
  if !tests.is_empty() {
    entries.push((
      Edn::tag("tests"),
      Edn::List(EdnListView(
        tests
          .iter()
          .map(|(name, code)| {
            Edn::map_from_iter([
              (Edn::tag("name"), Edn::str(name.as_str())),
              (Edn::tag("code"), Edn::Quote(code.to_owned())),
            ])
          })
          .collect(),
      )),
    ));
  }
  if let Some(message) = error {
    entries.push((Edn::tag("error"), Edn::str(message)));
  }
  Edn::map_from_iter(entries)
}

fn compiled_kind_tag(kind: &CompiledDefKind) -> Edn {
  Edn::tag(match kind {
    CompiledDefKind::Proc => "proc",
    CompiledDefKind::Fn => "fn",
    CompiledDefKind::Macro => "macro",
    CompiledDefKind::Syntax => "syntax",
    CompiledDefKind::LazyValue => "lazy-value",
    CompiledDefKind::Value => "value",
  })
}

/// The leading leaf of a definition, such as `defn`, `defcomp` or `defstruct`.
fn source_head(source: &Cirru) -> Edn {
  match source {
    Cirru::List(items) => match items.first() {
      Some(Cirru::Leaf(head)) => Edn::str(head.as_ref()),
      _ => Edn::Nil,
    },
    Cirru::Leaf(_) => Edn::Nil,
  }
}

/// Stable per-definition digest so readers can refresh only what changed.
fn source_hash(source: &Cirru, schema: &str, doc: &str, tests: &[(String, Cirru)]) -> String {
  let mut hasher = Md5::new();
  hasher.update(format!("{source:?}").as_bytes());
  hasher.update([0]);
  hasher.update(schema.as_bytes());
  hasher.update([0]);
  hasher.update(doc.as_bytes());
  for (name, code) in tests {
    hasher.update([0]);
    hasher.update(name.as_bytes());
    hasher.update([0]);
    hasher.update(format!("{code:?}").as_bytes());
  }
  format!("md5:{}", hex::encode(hasher.finalize()))
}

/// Compact type spelling (`Fn String (-> Number)`) when one exists, otherwise
/// the canonical EDN, matching what `query` commands print.
pub(crate) fn type_display(annotation: &CalcitTypeAnnotation) -> String {
  let edn = annotation.to_type_edn();
  match snapshot::compact_type_display(&edn) {
    Some(Cirru::Leaf(name)) => name.to_string(),
    Some(compact) => compact
      .format_one_liner()
      .map(|text| text.trim().to_owned())
      .unwrap_or_else(|_| annotation.to_brief_string()),
    None => cirru_edn::format(&edn, true)
      .map(|text| {
        let text = text.trim();
        text.strip_prefix("do ").unwrap_or(text).to_owned()
      })
      .unwrap_or_else(|_| annotation.to_brief_string()),
  }
}

#[derive(Debug, Default, Clone)]
pub struct DefEdgeSet {
  pub deps: Vec<String>,
  pub calls: Vec<String>,
}

/// Outgoing definition-level dependency and call edges, as sorted `ns/def` strings.
/// Combines compiled code edges (imports, typed decode data shapes, nominal/method
/// targets), declared schema type/trait references, source macro calls, and
/// nominal/impl/alias declaration references, excluding self-references.
pub fn collect_def_edges(
  ns: &str,
  def: &str,
  entry: &CodeEntry,
  compiled: Option<&program::CompiledDef>,
  declared: &Arc<CalcitTypeAnnotation>,
) -> DefEdgeSet {
  let mut deps: BTreeSet<String> = BTreeSet::new();
  let mut calls: BTreeSet<String> = BTreeSet::new();

  if let Some(compiled) = compiled {
    collect_compiled_edges(&compiled.preprocessed_code, ns, &mut deps, &mut calls);
  }
  if !snapshot::schema_annotation_is_missing(declared) {
    collect_annotation_type_refs(declared.as_ref(), ns, &mut deps);
  }
  collect_source_edges(&entry.code, ns, &mut deps, &mut calls);

  // Maintain the invariant `calls ⊆ deps` and exclude self-edges.
  deps.extend(calls.iter().cloned());
  let self_id = format!("{ns}/{def}");
  deps.remove(&self_id);
  calls.remove(&self_id);

  DefEdgeSet {
    deps: deps.into_iter().collect(),
    calls: calls.into_iter().collect(),
  }
}

fn unwrap_thunk(mut code: &Calcit) -> &Calcit {
  while let Calcit::Thunk(thunk) = code {
    code = thunk.get_code();
  }
  code
}

fn collect_compiled_edges(code: &Calcit, ns: &str, deps: &mut BTreeSet<String>, calls: &mut BTreeSet<String>) {
  match code {
    Calcit::Import(import) => {
      deps.insert(format!("{}/{}", import.ns, import.def));
    }
    Calcit::Thunk(thunk) => collect_compiled_edges(thunk.get_code(), ns, deps, calls),
    Calcit::Fn { info, .. } => {
      for item in info.body.iter() {
        collect_compiled_edges(item, ns, deps, calls);
      }
    }
    Calcit::StructDef(struct_def) => {
      if let Some(def_ref) = &struct_def.definition_ref {
        deps.insert(def_ref.to_string());
      }
    }
    Calcit::EnumDef(enum_def) => {
      if let Some(def_ref) = enum_def.definition_ref() {
        deps.insert(def_ref.to_string());
      }
    }
    Calcit::Trait(trait_def) => {
      if let Some(def_ref) = &trait_def.definition_ref {
        deps.insert(def_ref.to_string());
      }
    }
    Calcit::Method(_, MethodKind::Invoke(receiver_type)) => {
      collect_annotation_type_refs(receiver_type.as_ref(), ns, deps);
    }
    Calcit::List(xs) => {
      if let Some(head) = xs.first().map(unwrap_thunk) {
        match head {
          Calcit::Import(import) => {
            calls.insert(format!("{}/{}", import.ns, import.def));
            if import.ns.as_ref() == crate::calcit::CORE_NS
              && import.def.as_ref() == "apply"
              && let Some(Calcit::Import(callee)) = xs.get(1).map(unwrap_thunk)
            {
              calls.insert(format!("{}/{}", callee.ns, callee.def));
            }
          }
          Calcit::Syntax(CalcitSyntax::CallSpread, _) => {
            if let Some(Calcit::Import(callee)) = xs.get(1).map(unwrap_thunk) {
              calls.insert(format!("{}/{}", callee.ns, callee.def));
            }
          }
          Calcit::Syntax(
            CalcitSyntax::ParseCirruEdnAs
            | CalcitSyntax::TryParseCirruEdnAs
            | CalcitSyntax::FormatCirruEdnAs
            | CalcitSyntax::TryParseJsonAs
            | CalcitSyntax::FormatJsonAs
            | CalcitSyntax::DecodeMapAs
            | CalcitSyntax::TryDecodeMapAs
            | CalcitSyntax::EncodeMapAs,
            _,
          ) => {
            if let Some(graph) = xs.get(3).and_then(DataShapeGraph::from_calcit_handle) {
              for (dep_ns, dep_def) in graph.nominal_paths() {
                deps.insert(format!("{dep_ns}/{dep_def}"));
              }
            }
          }
          _ => {}
        }
      }
      for item in xs.iter() {
        collect_compiled_edges(item, ns, deps, calls);
      }
    }
    _ => {}
  }
}

fn record_resolved_type_name(ns: &str, name: &str, deps: &mut BTreeSet<String>) {
  if let Some((target_ns, target_def)) = program::resolve_type_name_in_ns(ns, name)
    && program::has_def_code(&target_ns, &target_def)
  {
    deps.insert(format!("{target_ns}/{target_def}"));
  }
}

fn record_trait_ref(trait_def: &CalcitTrait, ns: &str, deps: &mut BTreeSet<String>) {
  if let Some(def_ref) = &trait_def.definition_ref {
    deps.insert(def_ref.to_string());
  } else {
    record_resolved_type_name(ns, trait_def.name.ref_str(), deps);
  }
}

fn collect_annotation_type_refs(annotation: &CalcitTypeAnnotation, ns: &str, deps: &mut BTreeSet<String>) {
  match annotation {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      record_resolved_type_name(ns, name, deps);
      for arg in args.iter() {
        collect_annotation_type_refs(arg.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if let Some(def_ref) = &struct_def.definition_ref {
        deps.insert(def_ref.to_string());
      }
      for arg in args.iter() {
        collect_annotation_type_refs(arg.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      if let Some(def_ref) = enum_def.definition_ref() {
        deps.insert(def_ref.to_string());
      }
      for arg in args.iter() {
        collect_annotation_type_refs(arg.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::StructDef(struct_def) => {
      if let Some(def_ref) = &struct_def.definition_ref {
        deps.insert(def_ref.to_string());
      }
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => {
      if let Some(def_ref) = enum_def.definition_ref() {
        deps.insert(def_ref.to_string());
      }
    }
    CalcitTypeAnnotation::TraitDef(trait_def) | CalcitTypeAnnotation::DynTrait(trait_def) => {
      record_trait_ref(trait_def.as_ref(), ns, deps);
    }
    CalcitTypeAnnotation::TraitSet(traits) => {
      for trait_def in traits.iter() {
        record_trait_ref(trait_def.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::Union(union_def) => {
      if let Some(def_ref) = union_def.definition_ref() {
        deps.insert(def_ref.to_string());
      }
      for member in union_def.members() {
        collect_annotation_type_refs(member.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::BufList(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => {
      collect_annotation_type_refs(inner.as_ref(), ns, deps);
    }
    CalcitTypeAnnotation::Map(k, v) => {
      collect_annotation_type_refs(k.as_ref(), ns, deps);
      collect_annotation_type_refs(v.as_ref(), ns, deps);
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      for slot in slots.iter() {
        collect_annotation_type_refs(slot.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::Fn(fn_annot) => {
      for arg in fn_annot.arg_types.iter() {
        collect_annotation_type_refs(arg.as_ref(), ns, deps);
      }
      if let Some(rest) = &fn_annot.rest_type {
        collect_annotation_type_refs(rest.as_ref(), ns, deps);
      }
      collect_annotation_type_refs(fn_annot.return_type.as_ref(), ns, deps);
      if let Some(guard) = &fn_annot.guard {
        collect_annotation_type_refs(guard.as_ref(), ns, deps);
      }
      for bound in fn_annot.where_bounds.iter() {
        for trait_def in bound.traits.iter() {
          record_trait_ref(trait_def.as_ref(), ns, deps);
        }
      }
    }
    CalcitTypeAnnotation::Macro(signature) => {
      let mut collect_syntax = |syntax: &MacroSyntaxType| {
        if let MacroSyntaxType::Expr(inner) = syntax {
          collect_annotation_type_refs(inner.as_ref(), ns, deps);
        }
      };
      for input in signature.required_inputs.iter() {
        collect_syntax(input);
      }
      for input in signature.optional_inputs.iter() {
        collect_syntax(input);
      }
      if let Some(rest) = &signature.rest_input {
        collect_syntax(rest);
      }
      match &signature.expansion {
        MacroExpansionType::Expr(inner) | MacroExpansionType::Definition(inner) => {
          collect_annotation_type_refs(inner.as_ref(), ns, deps);
        }
        MacroExpansionType::Dynamic | MacroExpansionType::Declarations => {}
      }
      for bound in signature.where_bounds.iter() {
        for trait_def in bound.traits.iter() {
          record_trait_ref(trait_def.as_ref(), ns, deps);
        }
      }
    }
    CalcitTypeAnnotation::Syntax(syntax) => {
      if let MacroSyntaxType::Expr(inner) = syntax.as_ref() {
        collect_annotation_type_refs(inner.as_ref(), ns, deps);
      }
    }
    CalcitTypeAnnotation::AssocType(base, _, args) => {
      collect_annotation_type_refs(base.as_ref(), ns, deps);
      for arg in args.iter() {
        collect_annotation_type_refs(arg.as_ref(), ns, deps);
      }
    }
    _ => {}
  }
}

fn collect_param_names(params: &Cirru, locals: &mut HashSet<String>) {
  match params {
    Cirru::Leaf(name) => {
      if !matches!(name.as_ref(), "&" | "?") {
        locals.insert(name.to_string());
      }
    }
    Cirru::List(items) => {
      for item in items {
        collect_param_names(item, locals);
      }
    }
  }
}

fn collect_source_edges(source: &Cirru, ns: &str, deps: &mut BTreeSet<String>, calls: &mut BTreeSet<String>) {
  let Cirru::List(items) = source else { return };
  let Some(Cirru::Leaf(head)) = items.first() else { return };
  match head.as_ref() {
    "defstruct" | "defenum" | "defunion" | "defexternal-union" | "deftrait" | "deftype" => {
      collect_nominal_decl_refs(items, ns, deps);
    }
    "defimpl" => {
      let generics = HashSet::from(["Self"]);
      if let Some(target_type) = items.get(1) {
        collect_type_expr_refs(target_type, ns, &generics, deps);
      }
      if let Some(trait_ref) = items.get(2) {
        collect_type_expr_refs(trait_ref, ns, &generics, deps);
      }
      let locals = HashSet::new();
      for method_entry in items.iter().skip(3) {
        if let Cirru::List(method_items) = method_entry {
          for body_node in method_items.iter().skip(1) {
            collect_source_macro_calls(body_node, ns, &locals, calls);
          }
        }
      }
    }
    "defn" | "defmacro" | "defcomp" => {
      let mut locals = HashSet::new();
      if let Some(params) = items.get(2) {
        collect_param_names(params, &mut locals);
      }
      for body_node in items.iter().skip(3) {
        collect_source_macro_calls(body_node, ns, &locals, calls);
      }
    }
    "def" | "defref" | "defatom" => {
      let locals = HashSet::new();
      for body_node in items.iter().skip(2) {
        collect_source_macro_calls(body_node, ns, &locals, calls);
      }
    }
    _ => {
      let locals = HashSet::new();
      for body_node in items.iter().skip(1) {
        collect_source_macro_calls(body_node, ns, &locals, calls);
      }
    }
  }
}

fn collect_nominal_decl_refs(items: &[Cirru], ns: &str, deps: &mut BTreeSet<String>) {
  let mut generics: HashSet<&str> = HashSet::from(["Self"]);
  for clause in items.iter().skip(2) {
    if let Cirru::List(sub) = clause
      && matches!(sub.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == ":generics")
    {
      for param in sub.iter().skip(1) {
        if let Cirru::Leaf(name) = param {
          generics.insert(name.as_ref());
        }
      }
    }
  }
  for clause in items.iter().skip(2) {
    collect_type_expr_refs(clause, ns, &generics, deps);
  }
}

fn collect_type_expr_refs(node: &Cirru, ns: &str, generics: &HashSet<&str>, deps: &mut BTreeSet<String>) {
  match node {
    Cirru::Leaf(text) => {
      let raw = text.as_ref();
      if raw.is_empty()
        || raw.starts_with(':')
        || raw.starts_with('|')
        || raw.starts_with('"')
        || raw.starts_with('.')
        || generics.contains(raw)
        || matches!(
          raw,
          "Fn"
            | "->"
            | "&"
            | "?"
            | "Self"
            | "Macro"
            | "Expr"
            | "Syntax"
            | "Dyn"
            | "Tuple"
            | "List"
            | "Map"
            | "Set"
            | "Ref"
            | "BufList"
            | "Nullable"
            | "JsNullish"
            | "JsPromise"
            | "quote"
        )
      {
        return;
      }
      record_resolved_type_name(ns, raw.trim_start_matches('\''), deps);
    }
    Cirru::List(sub) => {
      if matches!(sub.first(), Some(Cirru::Leaf(tag)) if tag.as_ref() == ":generics") {
        return;
      }
      for child in sub {
        collect_type_expr_refs(child, ns, generics, deps);
      }
    }
  }
}

fn collect_source_macro_calls(node: &Cirru, ns: &str, locals: &HashSet<String>, calls: &mut BTreeSet<String>) {
  let Cirru::List(items) = node else { return };
  let Some(first) = items.first() else { return };
  match first {
    Cirru::Leaf(head) => match head.as_ref() {
      "quote" | "quasiquote" | "comment" => {}
      "fn" => {
        let mut child_locals = locals.clone();
        if let Some(params) = items.get(1) {
          collect_param_names(params, &mut child_locals);
        }
        for body_node in items.iter().skip(2) {
          collect_source_macro_calls(body_node, ns, &child_locals, calls);
        }
      }
      "let" | "loop" => {
        let mut child_locals = locals.clone();
        if let Some(Cirru::List(bindings)) = items.get(1) {
          if matches!(bindings.first(), Some(Cirru::Leaf(_))) && bindings.len() == 2 {
            collect_source_macro_calls(&bindings[1], ns, &child_locals, calls);
            collect_param_names(&bindings[0], &mut child_locals);
          } else {
            for binding in bindings {
              if let Cirru::List(pair) = binding
                && pair.len() >= 2
              {
                collect_source_macro_calls(&pair[1], ns, &child_locals, calls);
                collect_param_names(&pair[0], &mut child_locals);
              }
            }
          }
        }
        for body_node in items.iter().skip(2) {
          collect_source_macro_calls(body_node, ns, &child_locals, calls);
        }
      }
      "&let" => {
        let mut child_locals = locals.clone();
        if let Some(Cirru::List(pair)) = items.get(1)
          && pair.len() >= 2
        {
          collect_source_macro_calls(&pair[1], ns, &child_locals, calls);
          collect_param_names(&pair[0], &mut child_locals);
        }
        for body_node in items.iter().skip(2) {
          collect_source_macro_calls(body_node, ns, &child_locals, calls);
        }
      }
      "tag-match" => {
        if let Some(target) = items.get(1) {
          collect_source_macro_calls(target, ns, locals, calls);
        }
        for branch in items.iter().skip(2) {
          if let Cirru::List(branch_items) = branch
            && !branch_items.is_empty()
          {
            let mut child_locals = locals.clone();
            if let Cirru::List(pattern) = &branch_items[0] {
              for binder in pattern.iter().skip(1) {
                collect_param_names(binder, &mut child_locals);
              }
            }
            for body_node in branch_items.iter().skip(1) {
              collect_source_macro_calls(body_node, ns, &child_locals, calls);
            }
          }
        }
      }
      other => {
        if !locals.contains(other)
          && let Some((target_ns, target_def)) = resolve_macro_target(ns, other)
        {
          calls.insert(format!("{target_ns}/{target_def}"));
        }
        for arg in items.iter().skip(1) {
          collect_source_macro_calls(arg, ns, locals, calls);
        }
      }
    },
    Cirru::List(_) => {
      for item in items {
        collect_source_macro_calls(item, ns, locals, calls);
      }
    }
  }
}

/// Inferred types keyed by dotted source path. Call results come from the
/// compiler's source expression trace, and the head symbol of a traced call to a
/// builtin or another definition gets that callee's signature. Locals keep their
/// preprocessing type, `Dynamic` included, at the coordinate of the symbol they
/// were read from; parameters and `let` names are locals too.
fn collect_path_types(ns: &str, def: &str, source: &Cirru, preprocessed: Option<&Calcit>) -> BTreeMap<String, String> {
  let mut found: BTreeMap<String, String> = BTreeMap::new();
  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
  if let Ok(evidence) = preprocess::trace_snapshot_source_expressions(source, ns, def, &warnings, &CallStackList::default()) {
    for item in evidence {
      if item.location.ns.as_ref() != ns || item.location.def.as_ref() != def {
        continue;
      }
      if let Some(annotation) = &item.inferred_type {
        record_type(&mut found, &item.location.coord, annotation);
      }
      let mut head_path = item.location.coord.to_vec();
      head_path.push(0);
      if let Some(head) = source_leaf_at(source, &head_path)
        && !names_macro(ns, head)
        && let Some(annotation) = call_head_type(&item.processed)
      {
        record_type(&mut found, &head_path, &annotation);
      }
    }
  }
  fn walk(code: &Calcit, ns: &str, def: &str, found: &mut BTreeMap<String, String>) {
    match code {
      Calcit::Local(CalcitLocal {
        info,
        location: Some(coord),
        type_info,
        ..
      }) if info.at_ns.as_ref() == ns && info.at_def.as_ref() == def => {
        record_type(found, coord, type_info);
      }
      Calcit::List(xs) => xs.traverse(&mut |x| walk(x, ns, def, found)),
      Calcit::Fn { info, .. } => {
        for x in &info.body {
          walk(x, ns, def, found);
        }
      }
      _ => {}
    }
  }
  if let Some(code) = preprocessed {
    walk(code, ns, def, &mut found);
  }
  found
}

/// Keeps the first type seen at a path, except that a concrete type replaces `Dynamic`.
fn record_type(found: &mut BTreeMap<String, String>, coord: &[u16], annotation: &CalcitTypeAnnotation) {
  let text = type_display(annotation);
  let key = path_key(coord);
  match found.get(&key) {
    Some(existing) if existing != "Dynamic" || text == "Dynamic" => {}
    _ => {
      found.insert(key, text);
    }
  }
}

/// Signature of the callee at the head of a processed call: a builtin proc or an imported definition.
fn call_head_type(processed: &Calcit) -> Option<CalcitTypeAnnotation> {
  let Calcit::List(items) = processed else { return None };
  match items.first()? {
    Calcit::Proc(proc) => {
      // The same conversion runtime procs use, so rest arguments and type variables survive.
      let signature = proc.get_type_signature()?;
      Some(CalcitTypeAnnotation::from_proc_parts(
        signature.arg_types.clone(),
        signature.return_type.clone(),
        proc.arity(),
      ))
    }
    Calcit::Import(CalcitImport { ns, def, .. }) => program::lookup_codegen_type_hint(ns, def).map(|annotation| (*annotation).clone()),
    _ => None,
  }
}

/// Resolve a head symbol to `(target_ns, target_def)` when it names a `defmacro`.
fn resolve_macro_target(ns: &str, head: &str) -> Option<(String, String)> {
  let (target_ns, target_def) = match head.split_once('/') {
    // `alias/def` through an `:as` import, otherwise a namespace written out in full.
    Some((alias, def)) if !alias.is_empty() && !def.is_empty() => (
      program::lookup_ns_target_in_import(ns, alias).map_or_else(|| alias.to_owned(), |target| target.to_string()),
      def.to_owned(),
    ),
    _ => {
      if program::has_def_code(ns, head) {
        (ns.to_owned(), head.to_owned())
      } else if let Some(target) = program::lookup_def_target_in_import(ns, head) {
        (target.to_string(), head.to_owned())
      } else {
        (crate::calcit::CORE_NS.to_owned(), head.to_owned())
      }
    }
  };
  let is_macro = matches!(
    program::lookup_def_code(&target_ns, &target_def),
    Some(Calcit::List(items)) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  is_macro.then_some((target_ns, target_def))
}

/// Whether a head symbol names a macro. Its call lowers to unrelated code, so
/// the lowered callee's signature would describe something the reader did not write.
fn names_macro(ns: &str, head: &str) -> bool {
  resolve_macro_target(ns, head).is_some()
}

fn source_leaf_at<'a>(source: &'a Cirru, path: &[u16]) -> Option<&'a str> {
  let mut node = source;
  for idx in path {
    match node {
      Cirru::List(items) => node = items.get(*idx as usize)?,
      Cirru::Leaf(_) => return None,
    }
  }
  match node {
    Cirru::Leaf(text) => Some(text.as_ref()),
    Cirru::List(_) => None,
  }
}

fn path_key(coord: &[u16]) -> String {
  coord.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(".")
}

/// Extract sorted, deduplicated effect/feature tags from declared and effective annotations.
fn collect_def_features(declared: &Arc<CalcitTypeAnnotation>, effective: Option<&CalcitTypeAnnotation>) -> Vec<String> {
  let mut features = BTreeSet::new();
  let mut collect_from = |annotation: &CalcitTypeAnnotation| match annotation {
    CalcitTypeAnnotation::Fn(fn_annot) => {
      for feature in fn_annot.features.iter() {
        features.insert(feature.ref_str().to_owned());
      }
    }
    CalcitTypeAnnotation::Macro(signature) => {
      for feature in signature.features.iter() {
        features.insert(feature.ref_str().to_owned());
      }
    }
    _ => {}
  };
  if !snapshot::schema_annotation_is_missing(declared) {
    collect_from(declared.as_ref());
  }
  if let Some(annotation) = effective {
    collect_from(annotation);
  }
  features.into_iter().collect()
}

#[derive(Default)]
struct NominalTopology {
  shape: Option<Edn>,
  traits: Vec<String>,
  implementors: Vec<String>,
}

fn code_has_definition_head(code: &Cirru, heads: &[&str]) -> bool {
  let Cirru::List(items) = code else {
    return false;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) if heads.contains(&head.as_ref()) => true,
    Some(Cirru::Leaf(head)) if head.as_ref() == "def" => items.get(2).is_some_and(|rhs| code_has_definition_head(rhs, heads)),
    _ => false,
  }
}

fn is_trait_definition_entry(entry: &CodeEntry) -> bool {
  if matches!(entry.schema.as_ref(), CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::TraitDef)) {
    return true;
  }
  code_has_definition_head(&entry.code, &["deftrait", "defexternal", "&trait:new"])
}

fn is_nominal_type_definition_entry(entry: &CodeEntry) -> bool {
  if matches!(
    entry.schema.as_ref(),
    CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::StructDef | OpenTypeFamily::EnumDef | OpenTypeFamily::UnionDef)
  ) {
    return true;
  }
  code_has_definition_head(
    &entry.code,
    &[
      "defstruct",
      "defenum",
      "defunion",
      "defexternal-union",
      "&struct-def:new",
      "&enum-def:new",
      "&union-def:new",
      "impl-traits",
    ],
  )
}

fn is_type_alias_definition_entry(entry: &CodeEntry) -> bool {
  code_has_definition_head(&entry.code, &["deftype"])
}

fn applied_type_args(annotation: &CalcitTypeAnnotation) -> &[Arc<CalcitTypeAnnotation>] {
  match annotation {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.as_slice()
    }
    _ => &[],
  }
}

fn substitute_shape_type(
  annotation: &Arc<CalcitTypeAnnotation>,
  generics: &[Arc<str>],
  args: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  if generics.is_empty() || args.is_empty() || generics.len() != args.len() {
    return annotation.clone();
  }
  let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = generics.iter().cloned().zip(args.iter().cloned()).collect();
  annotation.substitute_type_vars(&bindings)
}

fn nominal_shape_edn(annotation: &CalcitTypeAnnotation) -> Option<Edn> {
  let args = applied_type_args(annotation);

  if let Some(struct_def) = annotation.resolve_to_struct() {
    let generics: Vec<Edn> = if args.is_empty() {
      struct_def.generics.iter().map(|g| Edn::str(g.as_ref())).collect()
    } else {
      vec![]
    };
    let fields: Vec<Edn> = struct_def
      .declaration_fields()
      .iter()
      .filter_map(|field_tag| {
        let idx = struct_def.index_of(field_tag.ref_str())?;
        let field_type = struct_def.field_types.get(idx)?;
        let instantiated = substitute_shape_type(field_type, struct_def.generics.as_slice(), args);
        Some(Edn::map_from_iter([
          (Edn::tag("name"), Edn::str(field_tag.ref_str())),
          (Edn::tag("type"), Edn::str(type_display(instantiated.as_ref()))),
        ]))
      })
      .collect();
    let mut entries = vec![(Edn::tag("kind"), Edn::tag("struct"))];
    if !generics.is_empty() {
      entries.push((Edn::tag("generics"), Edn::List(EdnListView(generics))));
    }
    entries.push((Edn::tag("fields"), Edn::List(EdnListView(fields))));
    return Some(Edn::map_from_iter(entries));
  }

  if let Some(enum_def) = annotation.resolve_to_enum() {
    let generics: Vec<Edn> = if args.is_empty() {
      enum_def.generics().iter().map(|g| Edn::str(g.as_ref())).collect()
    } else {
      vec![]
    };
    let variants: Vec<Edn> = enum_def
      .variants_in_declaration_order()
      .into_iter()
      .map(|variant| {
        let payload: Vec<Edn> = variant
          .payload_types()
          .iter()
          .map(|payload| {
            let instantiated = substitute_shape_type(payload, enum_def.generics(), args);
            Edn::str(type_display(instantiated.as_ref()))
          })
          .collect();
        Edn::map_from_iter([
          (Edn::tag("tag"), Edn::Tag(variant.tag.to_owned())),
          (Edn::tag("payload"), Edn::List(EdnListView(payload))),
        ])
      })
      .collect();
    let mut entries = vec![(Edn::tag("kind"), Edn::tag("enum"))];
    if !generics.is_empty() {
      entries.push((Edn::tag("generics"), Edn::List(EdnListView(generics))));
    }
    entries.push((Edn::tag("variants"), Edn::List(EdnListView(variants))));
    return Some(Edn::map_from_iter(entries));
  }

  let union_def = match annotation {
    CalcitTypeAnnotation::Union(u) => Some(u.clone()),
    _ => annotation.resolve_to_union(),
  };
  if let Some(union_def) = union_def {
    let members: Vec<Edn> = union_def
      .members()
      .into_iter()
      .map(|member| Edn::str(type_display(member.as_ref())))
      .collect();
    return Some(Edn::map_from_iter([
      (Edn::tag("kind"), Edn::tag("union")),
      (Edn::tag("members"), Edn::List(EdnListView(members))),
    ]));
  }

  None
}

fn trait_shape_edn(trait_def: &CalcitTrait) -> Edn {
  let methods: Vec<Edn> = trait_def
    .methods
    .iter()
    .zip(trait_def.method_types.iter())
    .map(|(method, method_type)| {
      Edn::map_from_iter([
        (Edn::tag("name"), Edn::str(method.ref_str())),
        (Edn::tag("type"), Edn::str(type_display(method_type.as_ref()))),
      ])
    })
    .collect();
  let mut entries = vec![(Edn::tag("kind"), Edn::tag("trait"))];
  if !methods.is_empty() {
    entries.push((Edn::tag("methods"), Edn::List(EdnListView(methods))));
  }
  Edn::map_from_iter(entries)
}

/// Build a reverse map from trait origin label (`ns/Trait`) to sorted implementor names
/// (both builtin types such as `List` and nominal definitions such as `ns/Type`).
fn build_trait_implementors_index(index: &IrSourceIndex) -> HashMap<String, Vec<String>> {
  let warnings = RefCell::new(vec![]);
  let _ = preprocess::ensure_ns_def_compiled(
    crate::calcit::CORE_NS,
    crate::calcit::BUILTIN_IMPLS_ENTRY,
    &warnings,
    &CallStackList::default(),
  );

  let mut by_trait: HashMap<String, BTreeSet<String>> = HashMap::new();

  let builtin_candidates: [(&str, CalcitTypeAnnotation); 17] = [
    ("Any", CalcitTypeAnnotation::Any),
    ("Bool", CalcitTypeAnnotation::Bool),
    ("BufList", CalcitTypeAnnotation::BufList(DYNAMIC_TYPE.clone())),
    ("Buffer", CalcitTypeAnnotation::Buffer),
    ("CirruQuote", CalcitTypeAnnotation::CirruQuote),
    ("Fn", CalcitTypeAnnotation::DynFn),
    ("List", CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())),
    ("Map", CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
    ("Nil", CalcitTypeAnnotation::Nil),
    ("Number", CalcitTypeAnnotation::Number),
    ("Ref", CalcitTypeAnnotation::from_tag_name("Ref")),
    ("Set", CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone())),
    ("String", CalcitTypeAnnotation::String),
    ("Symbol", CalcitTypeAnnotation::Symbol),
    ("Tag", CalcitTypeAnnotation::Tag),
    ("Tuple", CalcitTypeAnnotation::Tuple(Arc::new(vec![DYNAMIC_TYPE.clone()]))),
    ("Unit", CalcitTypeAnnotation::Unit),
  ];

  for (name, ty) in &builtin_candidates {
    if let Some(traits) = preprocess::static_implemented_traits(ty) {
      for trait_label in traits {
        by_trait.entry(trait_label).or_default().insert((*name).to_owned());
      }
    }
  }

  for (ns, file) in &index.files {
    for (def_name, entry) in &file.defs {
      if def_name.starts_with('&') || !is_nominal_type_definition_entry(entry) {
        continue;
      }
      let qualified = format!("{ns}/{def_name}");
      let type_ref = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(vec![]));
      if let Some(traits) = preprocess::static_implemented_traits(&type_ref) {
        for trait_label in traits {
          by_trait.entry(trait_label).or_default().insert(qualified.clone());
        }
      }
    }
  }

  by_trait
    .into_iter()
    .map(|(trait_label, implementors)| (trait_label, implementors.into_iter().collect()))
    .collect()
}

fn collect_nominal_topology(
  ns: &str,
  def: &str,
  entry: &CodeEntry,
  trait_implementors: &HashMap<String, Vec<String>>,
) -> NominalTopology {
  if is_trait_definition_entry(entry) {
    let Some(trait_def) = preprocess::lookup_source_backed_trait_def(ns, def) else {
      return NominalTopology::default();
    };
    let trait_def = trait_def.with_definition_ref(ns, def);
    let implementors = trait_implementors.get(&trait_def.origin_label()).cloned().unwrap_or_default();
    return NominalTopology {
      shape: Some(trait_shape_edn(&trait_def)),
      traits: vec![],
      implementors,
    };
  }

  if is_nominal_type_definition_entry(entry) {
    let qualified = format!("{ns}/{def}");
    let annotation = preprocess::resolve_core_nominal_instance_type(ns, def)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(vec![]))));
    let shape = nominal_shape_edn(annotation.as_ref());
    let traits = preprocess::static_implemented_traits(annotation.as_ref()).unwrap_or_default();
    return NominalTopology {
      shape,
      traits,
      implementors: vec![],
    };
  }

  if is_type_alias_definition_entry(entry) {
    let qualified = format!("{ns}/{def}");
    let type_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(vec![])));
    let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&type_ref);
    if expanded.as_ref() != type_ref.as_ref()
      && let Some(shape) = nominal_shape_edn(expanded.as_ref())
    {
      let traits = preprocess::static_implemented_traits(expanded.as_ref()).unwrap_or_default();
      return NominalTopology {
        shape: Some(shape),
        traits,
        implementors: vec![],
      };
    }
  }

  NominalTopology::default()
}

#[cfg(test)]
mod tests {
  use super::{IrSourceFile, IrSourceIndex, IrSourceOrigin, apply_changes_to, code_only_entry};
  use crate::snapshot::{ChangesDict, DefinitionChange, FileChangeInfo, TestEntry};
  use std::collections::{HashMap, HashSet};
  use std::sync::Arc;

  #[test]
  fn code_only_changes_keep_tests_but_code_only_additions_drop_them() {
    let code = |leaf: &str| Cirru::List(vec![Cirru::leaf("defn"), Cirru::leaf(leaf), Cirru::List(vec![])]);
    let entry_with_test = |leaf: &str| {
      let mut entry = code_only_entry(&code(leaf));
      entry.tests = vec![TestEntry {
        name: "t".to_owned(),
        code: code("t"),
        tags: HashSet::new(),
        expect_trap: None,
      }];
      entry
    };
    let file = IrSourceFile {
      origin: IrSourceOrigin::Project,
      ns_code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf("app.main")]),
      ns_doc: Arc::from(""),
      defs: HashMap::from([
        (Arc::from("kept"), entry_with_test("kept")),
        (Arc::from("replaced"), entry_with_test("replaced")),
      ]),
    };
    let mut index = IrSourceIndex {
      files: HashMap::from([(Arc::from("app.main"), file)]),
      ..Default::default()
    };
    let changes = ChangesDict {
      changed: HashMap::from([(
        Arc::from("app.main"),
        FileChangeInfo {
          ns: None,
          added_defs: HashMap::from([("replaced".to_owned(), DefinitionChange::Code(code("replaced2")))]),
          removed_defs: HashSet::new(),
          changed_defs: HashMap::from([("kept".to_owned(), DefinitionChange::Code(code("kept2")))]),
        },
      )]),
      ..Default::default()
    };
    apply_changes_to(&mut index, &changes);
    let file = &index.files["app.main"];
    assert!(!file.defs["kept"].tests.is_empty(), "a code-only change keeps loaded tests");
    assert!(file.defs["replaced"].tests.is_empty(), "a code-only addition starts without tests");
  }

  use super::{path_key, source_hash};
  use cirru_parser::Cirru;

  #[test]
  fn path_keys_match_type_at_paths() {
    assert_eq!(path_key(&[3, 1, 0]), "3.1.0");
    assert_eq!(path_key(&[]), "");
  }

  #[test]
  fn source_hash_tracks_source_schema_doc_and_tests() {
    let source = Cirru::List(vec![Cirru::leaf("defn"), Cirru::leaf("f"), Cirru::List(vec![])]);
    let base = source_hash(&source, "Fn (-> Unit)", "", &[]);
    assert_eq!(base, source_hash(&source, "Fn (-> Unit)", "", &[]));
    assert_ne!(base, source_hash(&source, "Fn (-> Number)", "", &[]));
    assert_ne!(base, source_hash(&source, "Fn (-> Unit)", "doc", &[]));
    let test = |code: &str| vec![("works".to_owned(), Cirru::List(vec![Cirru::leaf("assert="), Cirru::leaf(code)]))];
    let with_test = source_hash(&source, "Fn (-> Unit)", "", &test("1"));
    assert_ne!(base, with_test, "adding a test changes the hash");
    assert_ne!(
      with_test,
      source_hash(&source, "Fn (-> Unit)", "", &test("2")),
      "a tests-only change changes the hash"
    );
  }
}
