use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use cirru_parser::Cirru;

use crate::calcit::{Calcit, CalcitTypeAnnotation, DYNAMIC_TYPE};

use super::*;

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

pub(super) fn names_nominal_type_definition_within(ns: &str, name: &str, depth: usize) -> bool {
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
    let snapshot = crate::core_runtime_snapshot().expect("embedded core snapshot");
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
  let program = PROGRAM_CODE_DATA.read().expect("read program code");
  if let Some((prefix, def)) = stripped.rsplit_once('/') {
    if program.get(prefix).is_some_and(|file| file.defs.contains_key(def)) {
      Some((Arc::from(prefix), Arc::from(def)))
    } else if let Some(target_ns) = program
      .get(declaring_ns)
      .and_then(|file| file.import_map.get(prefix))
      .and_then(|rule| match rule.as_ref() {
        ImportRule::NsAs(ns) => Some(ns.clone()),
        _ => None,
      })
    {
      Some((target_ns, Arc::from(def)))
    } else {
      Some((Arc::from(prefix), Arc::from(def)))
    }
  } else if program.get(declaring_ns).is_some_and(|file| file.defs.contains_key(stripped)) {
    Some((Arc::from(declaring_ns), Arc::from(stripped)))
  } else if let Some(target_ns) = program
    .get(declaring_ns)
    .and_then(|file| file.import_map.get(stripped))
    .and_then(|rule| match rule.as_ref() {
      ImportRule::NsReferDef(ns, _) => Some(ns.clone()),
      _ => None,
    })
  {
    Some((target_ns, Arc::from(stripped)))
  } else if program
    .get(crate::calcit::CORE_NS)
    .is_some_and(|file| file.defs.contains_key(stripped))
  {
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
