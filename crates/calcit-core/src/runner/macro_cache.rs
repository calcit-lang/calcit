use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::builtins::meta;
use crate::calcit::{Calcit, CalcitList, CalcitLocal, CalcitSymbolInfo, MacroSignature, NodeLocation};
use crate::runner::preprocess::macro_purity::{self, MacroCacheability};

const MAX_ENTRIES: usize = 8_192;
const MAX_PURE_BUCKET_ENTRIES: usize = 8;

static ENABLED: AtomicBool = AtomicBool::new(true);
static CACHE: LazyLock<Mutex<HashMap<MacroCallSite, CachedExpansion>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static PURE_CACHE: LazyLock<Mutex<HashMap<PureMacroKey, Vec<PureCachedExpansion>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MacroCallSite {
  macro_name: Arc<str>,
  expansion_ns: Arc<str>,
  compiling_def: Arc<str>,
  caller: NodeLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PureMacroKey {
  macro_name: Arc<str>,
  macro_def_hash: u64,
  signature_hash: u64,
  expansion_ns: Arc<str>,
  arg_fingerprint: u64,
}

#[derive(Debug, Clone)]
struct CachedExpansion {
  macro_def_hash: u64,
  signature_hash: u64,
  inputs: Vec<Calcit>,
  output: Calcit,
  recur_inputs: Vec<Vec<Calcit>>,
  gensym_start: usize,
  gensym_delta: usize,
}

#[derive(Debug, Clone)]
struct PureCachedExpansion {
  inputs: Vec<Calcit>,
  source_def_name: Arc<str>,
  output: Calcit,
  recur_inputs: Vec<Vec<Calcit>>,
}

#[derive(Debug)]
pub struct CacheMiss {
  call_site: Option<MacroCallSite>,
  pure_key: Option<PureMacroKey>,
  macro_def_hash: u64,
  signature_hash: u64,
  source_def_name: Arc<str>,
  inputs: Vec<Calcit>,
  gensym_start: usize,
}

#[derive(Debug)]
pub enum CacheLookup {
  Hit { code: Calcit, recur_inputs: Vec<Vec<Calcit>> },
  Miss { token: CacheMiss, reason: &'static str },
  Bypass(&'static str),
}

fn signature_hash(signature: &MacroSignature) -> u64 {
  let mut hasher = DefaultHasher::new();
  signature.hash(&mut hasher);
  hasher.finish()
}

fn macro_definition_hash(macro_id: &Arc<str>, macro_body: &[Calcit]) -> u64 {
  let mut hasher = DefaultHasher::new();
  if macro_body.is_empty() {
    0u8.hash(&mut hasher);
    macro_id.hash(&mut hasher);
  } else {
    1u8.hash(&mut hasher);
    macro_body.len().hash(&mut hasher);
    for form in macro_body {
      hash_pure_syntax(form, &mut hasher);
    }
  }
  hasher.finish()
}

fn hash_pure_syntax<H: Hasher>(node: &Calcit, state: &mut H) {
  match node {
    Calcit::Symbol { sym, info, .. } => {
      0u8.hash(state);
      sym.hash(state);
      info.at_ns.hash(state);
    }
    Calcit::Local(local) => {
      1u8.hash(state);
      local.idx.hash(state);
      local.sym.hash(state);
      local.info.at_ns.hash(state);
    }
    Calcit::Syntax(syntax, ns) => {
      2u8.hash(state);
      syntax.hash(state);
      ns.hash(state);
    }
    Calcit::List(xs) => {
      3u8.hash(state);
      xs.len().hash(state);
      for item in xs.iter() {
        hash_pure_syntax(item, state);
      }
    }
    Calcit::Recur(xs) => {
      4u8.hash(state);
      xs.len().hash(state);
      for item in xs.iter() {
        hash_pure_syntax(item, state);
      }
    }
    other => {
      5u8.hash(state);
      other.hash(state);
    }
  }
}

fn ast_fingerprint(inputs: &[Calcit]) -> u64 {
  let mut hasher = DefaultHasher::new();
  inputs.len().hash(&mut hasher);
  for input in inputs {
    hash_pure_syntax(input, &mut hasher);
  }
  hasher.finish()
}

fn same_source_syntax(a: &Calcit, b: &Calcit) -> bool {
  if a != b || a.get_location() != b.get_location() {
    return false;
  }
  match (a, b) {
    (Calcit::Symbol { info: ia, .. }, Calcit::Symbol { info: ib, .. }) => ia.at_ns == ib.at_ns,
    (Calcit::Local(la), Calcit::Local(lb)) => la.idx == lb.idx && la.info.at_ns == lb.info.at_ns,
    (Calcit::Syntax(_, nsa), Calcit::Syntax(_, nsb)) => nsa == nsb,
    (Calcit::List(xs), Calcit::List(ys)) => xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| same_source_syntax(x, y)),
    (Calcit::Recur(xs), Calcit::Recur(ys)) => xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| same_source_syntax(x, y)),
    _ => true,
  }
}

fn same_inputs(a: &[Calcit], b: &[Calcit]) -> bool {
  a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_source_syntax(x, y))
}

fn same_pure_syntax(a: &Calcit, b: &Calcit) -> bool {
  if a != b {
    return false;
  }
  match (a, b) {
    (Calcit::Symbol { info: ia, .. }, Calcit::Symbol { info: ib, .. }) => ia.at_ns == ib.at_ns,
    (Calcit::Local(la), Calcit::Local(lb)) => la.idx == lb.idx && la.info.at_ns == lb.info.at_ns,
    (Calcit::Syntax(_, nsa), Calcit::Syntax(_, nsb)) => nsa == nsb,
    (Calcit::List(xs), Calcit::List(ys)) => xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| same_pure_syntax(x, y)),
    (Calcit::Recur(xs), Calcit::Recur(ys)) => xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| same_pure_syntax(x, y)),
    _ => true,
  }
}

fn same_pure_inputs(a: &[Calcit], b: &[Calcit]) -> bool {
  a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_pure_syntax(x, y))
}

fn compiling_def_name(file_ns: &str, compiling_key: &str, call_location: Option<&NodeLocation>) -> Arc<str> {
  if let Some(loc) = call_location
    && loc.ns.as_ref() == file_ns
    && !loc.def.is_empty()
  {
    return loc.def.clone();
  }
  let stripped = compiling_key
    .strip_prefix(file_ns)
    .and_then(|rest| rest.strip_prefix('/'))
    .unwrap_or(compiling_key);
  Arc::from(stripped)
}

type CoordTarget = (Arc<CalcitSymbolInfo>, Option<Arc<Vec<u16>>>);

fn collect_coord_map_node(src: &Calcit, dst: &Calcit, map: &mut HashMap<Vec<u16>, CoordTarget>) {
  match (src, dst) {
    (
      Calcit::Symbol {
        location: Some(src_loc), ..
      },
      Calcit::Symbol {
        info: dst_info,
        location: dst_loc,
        ..
      },
    ) => {
      map.insert(src_loc.as_ref().clone(), (dst_info.clone(), dst_loc.clone()));
    }
    (Calcit::Local(src_local), Calcit::Local(dst_local)) => {
      if let Some(src_loc) = &src_local.location {
        map.insert(src_loc.as_ref().clone(), (dst_local.info.clone(), dst_local.location.clone()));
      }
    }
    (Calcit::List(xs), Calcit::List(ys)) => {
      for (x, y) in xs.iter().zip(ys.iter()) {
        collect_coord_map_node(x, y, map);
      }
    }
    (Calcit::Recur(xs), Calcit::Recur(ys)) => {
      for (x, y) in xs.iter().zip(ys.iter()) {
        collect_coord_map_node(x, y, map);
      }
    }
    _ => {}
  }
}

fn collect_coord_map(source_inputs: &[Calcit], target_inputs: &[Calcit]) -> HashMap<Vec<u16>, CoordTarget> {
  let mut map = HashMap::new();
  for (src, dst) in source_inputs.iter().zip(target_inputs.iter()) {
    collect_coord_map_node(src, dst, &mut map);
  }
  map
}

/// Relocate caller-originated `Symbol` and `Local` nodes when reusing a cached
/// pure-macro expansion at a different call site so `at_def` and exact inner
/// AST coordinates always point to the active call site.
fn relocate_caller_syntax(
  node: &Calcit,
  file_ns: &str,
  source_def: &Arc<str>,
  target_def: &Arc<str>,
  call_location: Option<&NodeLocation>,
  coord_map: &HashMap<Vec<u16>, CoordTarget>,
) -> (Calcit, bool) {
  let fallback_coord = call_location.map(|loc| loc.coord.clone());
  match node {
    Calcit::Symbol { sym, info, location } => {
      if info.at_ns.as_ref() == file_ns && info.at_def == *source_def {
        let (next_info, next_loc) = location
          .as_ref()
          .and_then(|src_loc| coord_map.get(src_loc.as_slice()))
          .cloned()
          .unwrap_or_else(|| {
            (
              Arc::new(CalcitSymbolInfo {
                at_ns: info.at_ns.clone(),
                at_def: target_def.clone(),
              }),
              fallback_coord,
            )
          });
        if info.at_def != next_info.at_def || *location != next_loc {
          (
            Calcit::Symbol {
              sym: sym.clone(),
              info: next_info,
              location: next_loc,
            },
            true,
          )
        } else {
          (node.clone(), false)
        }
      } else {
        (node.clone(), false)
      }
    }
    Calcit::Local(local) => {
      if local.info.at_ns.as_ref() == file_ns && local.info.at_def == *source_def {
        let (next_info, next_loc) = local
          .location
          .as_ref()
          .and_then(|src_loc| coord_map.get(src_loc.as_slice()))
          .cloned()
          .unwrap_or_else(|| {
            (
              Arc::new(CalcitSymbolInfo {
                at_ns: local.info.at_ns.clone(),
                at_def: target_def.clone(),
              }),
              fallback_coord,
            )
          });
        if local.info.at_def != next_info.at_def || local.location != next_loc {
          (
            Calcit::Local(CalcitLocal {
              idx: local.idx,
              sym: local.sym.clone(),
              info: next_info,
              location: next_loc,
              type_info: local.type_info.clone(),
            }),
            true,
          )
        } else {
          (node.clone(), false)
        }
      } else {
        (node.clone(), false)
      }
    }
    Calcit::List(items) => {
      let mut changed = false;
      let mut rebuilt = Vec::with_capacity(items.len());
      for item in items.iter() {
        let (next, item_changed) = relocate_caller_syntax(item, file_ns, source_def, target_def, call_location, coord_map);
        changed |= item_changed;
        rebuilt.push(next);
      }
      if changed {
        (
          Calcit::List(Arc::new(CalcitList::executable(rebuilt, items.call_kind().clone()))),
          true,
        )
      } else {
        (node.clone(), false)
      }
    }
    Calcit::Recur(items) => {
      let mut changed = false;
      let mut rebuilt = Vec::with_capacity(items.len());
      for item in items.iter() {
        let (next, item_changed) = relocate_caller_syntax(item, file_ns, source_def, target_def, call_location, coord_map);
        changed |= item_changed;
        rebuilt.push(next);
      }
      if changed {
        (Calcit::Recur(rebuilt), true)
      } else {
        (node.clone(), false)
      }
    }
    _ => (node.clone(), false),
  }
}

pub fn is_enabled() -> bool {
  ENABLED.load(Ordering::Relaxed)
}

/// Clear all cached macro expansions while preserving the enabled flag.
/// Called whenever program definitions are reloaded or mutated so stale
/// expansions (including transitive helper changes) can never survive.
pub fn clear_entries() {
  CACHE.lock().expect("clear macro call-site cache").clear();
  PURE_CACHE.lock().expect("clear pure macro expansion cache").clear();
}

pub fn reset(enabled: bool) {
  ENABLED.store(enabled, Ordering::SeqCst);
  clear_entries();
}

pub fn lookup(
  macro_name: &str,
  macro_id: &Arc<str>,
  signature: &MacroSignature,
  macro_body: &[Calcit],
  inputs: &[Calcit],
  call_location: Option<&NodeLocation>,
  file_ns: &str,
) -> CacheLookup {
  if !is_enabled() {
    return CacheLookup::Bypass("cache-disabled");
  }
  if !signature.is_cache_eligible() {
    return CacheLookup::Bypass("declared-capabilities");
  }
  let cacheability = macro_purity::classify_macro_body_cacheability(macro_body);
  if let MacroCacheability::Bypass(reason) = cacheability
    && reason != "uses-gensym"
  {
    return CacheLookup::Bypass(reason);
  }
  let pure_eligible = matches!(cacheability, MacroCacheability::Pure);
  if !pure_eligible && call_location.is_none() {
    return CacheLookup::Bypass("unstable-call-site");
  }

  let compiling_def = meta::current_compiling_key(file_ns);
  let target_def_name = compiling_def_name(file_ns, compiling_def.as_ref(), call_location);
  let macro_def_hash = macro_definition_hash(macro_id, macro_body);
  let signature_hash = signature_hash(signature);
  let gensym_start = meta::current_gensym_index(file_ns);
  let call_site = call_location.map(|location| MacroCallSite {
    macro_name: Arc::from(macro_name),
    expansion_ns: Arc::from(file_ns),
    compiling_def: compiling_def.clone(),
    caller: location.clone(),
  });

  let mut invalidation_reason = None;
  if let Some(site) = &call_site {
    let mut cache = CACHE.lock().expect("read macro expansion cache");
    if let Some(entry) = cache.get(site) {
      let invalidation = if entry.macro_def_hash != macro_def_hash {
        Some("macro-definition")
      } else if entry.signature_hash != signature_hash {
        Some("macro-signature")
      } else if !same_inputs(&entry.inputs, inputs) {
        Some("input-syntax")
      } else if entry.gensym_delta > 0 && entry.gensym_start != gensym_start {
        Some("gensym-sequence")
      } else {
        None
      };

      if let Some(reason) = invalidation {
        cache.remove(site);
        invalidation_reason = Some(reason);
      } else {
        let output = entry.output.clone();
        let recur_inputs = entry.recur_inputs.clone();
        let gensym_delta = entry.gensym_delta;
        drop(cache);
        if gensym_delta > 0 {
          meta::advance_gensym_index(file_ns, gensym_delta);
        }
        return CacheLookup::Hit {
          code: output,
          recur_inputs,
        };
      }
    }
  }

  let pure_key = pure_eligible.then(|| PureMacroKey {
    macro_name: Arc::from(macro_name),
    macro_def_hash,
    signature_hash,
    expansion_ns: Arc::from(file_ns),
    arg_fingerprint: ast_fingerprint(inputs),
  });
  if let Some(key) = &pure_key {
    let pure_cache = PURE_CACHE.lock().expect("read pure macro expansion cache");
    if let Some(entries) = pure_cache.get(key)
      && let Some(entry) = entries.iter().find(|entry| same_pure_inputs(&entry.inputs, inputs))
    {
      let coord_map = collect_coord_map(&entry.inputs, inputs);
      let (output, _) = relocate_caller_syntax(
        &entry.output,
        file_ns,
        &entry.source_def_name,
        &target_def_name,
        call_location,
        &coord_map,
      );
      let recur_inputs = entry
        .recur_inputs
        .iter()
        .map(|step| {
          step
            .iter()
            .map(|item| relocate_caller_syntax(item, file_ns, &entry.source_def_name, &target_def_name, call_location, &coord_map).0)
            .collect()
        })
        .collect();
      return CacheLookup::Hit {
        code: output,
        recur_inputs,
      };
    }
  }

  CacheLookup::Miss {
    token: CacheMiss {
      call_site,
      pure_key,
      macro_def_hash,
      signature_hash,
      source_def_name: target_def_name,
      inputs: inputs.to_vec(),
      gensym_start,
    },
    reason: invalidation_reason.unwrap_or("cold-call-site"),
  }
}

/// Store an expansion with the gensym position captured immediately after the
/// macro evaluator returned, before recursively preprocessing its output.
pub fn store(token: CacheMiss, output: &Calcit, recur_inputs: &[Vec<Calcit>], evaluator_gensym_end: usize) {
  if !is_enabled() {
    return;
  }
  let gensym_delta = evaluator_gensym_end.saturating_sub(token.gensym_start);
  if let Some(pure_key) = token.pure_key
    && gensym_delta == 0
  {
    let mut pure_cache = PURE_CACHE.lock().expect("write pure macro expansion cache");
    if pure_cache.len() >= MAX_ENTRIES && !pure_cache.contains_key(&pure_key) {
      pure_cache.clear();
    }
    let bucket = pure_cache.entry(pure_key).or_default();
    let new_entry = PureCachedExpansion {
      inputs: token.inputs.clone(),
      source_def_name: token.source_def_name.clone(),
      output: output.clone(),
      recur_inputs: recur_inputs.to_vec(),
    };
    if let Some(existing) = bucket.iter_mut().find(|entry| same_pure_inputs(&entry.inputs, &new_entry.inputs)) {
      *existing = new_entry;
    } else {
      if bucket.len() >= MAX_PURE_BUCKET_ENTRIES {
        bucket.remove(0);
      }
      bucket.push(new_entry);
    }
  }
  if let Some(call_site) = token.call_site {
    let entry = CachedExpansion {
      macro_def_hash: token.macro_def_hash,
      signature_hash: token.signature_hash,
      inputs: token.inputs,
      output: output.clone(),
      recur_inputs: recur_inputs.to_vec(),
      gensym_start: token.gensym_start,
      gensym_delta,
    };
    let mut cache = CACHE.lock().expect("write macro expansion cache");
    if cache.len() >= MAX_ENTRIES && !cache.contains_key(&call_site) {
      cache.clear();
    }
    cache.insert(call_site, entry);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitProc, CalcitSyntax, MacroExpansionType};
  use std::collections::HashSet;

  fn pure_signature() -> MacroSignature {
    MacroSignature {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      required_inputs: Arc::new(vec![]),
      optional_inputs: Arc::new(vec![]),
      rest_input: None,
      expansion: MacroExpansionType::Dynamic,
      capabilities: Arc::new(HashSet::new()),
      features: Arc::new(HashSet::new()),
    }
  }

  fn location(coord: &[u16]) -> NodeLocation {
    NodeLocation::new(Arc::from("app.main"), Arc::from("main!"), Arc::new(coord.to_vec()))
  }

  fn location_in_def(def: &str, coord: &[u16]) -> NodeLocation {
    NodeLocation::new(Arc::from("app.main"), Arc::from(def), Arc::new(coord.to_vec()))
  }

  fn sym(name: &str, ns: &str, def: &str, coord: &[u16]) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ns),
        at_def: Arc::from(def),
      }),
      location: Some(Arc::new(coord.to_vec())),
    }
  }

  #[test]
  fn reuses_only_same_pure_call_site_and_inputs() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();
    let macro_id = Arc::from("macro-1");
    let inputs = vec![Calcit::Number(1.0)];
    let CacheLookup::Miss { token, reason } = lookup(
      "calcit.core/id",
      &macro_id,
      &signature,
      &[],
      &inputs,
      Some(&location(&[1, 2])),
      "app.main",
    ) else {
      panic!("first lookup should miss");
    };
    assert_eq!(reason, "cold-call-site");
    store(token, &Calcit::Number(2.0), &[], meta::current_gensym_index("app.main"));

    assert!(matches!(
      lookup(
        "calcit.core/id",
        &macro_id,
        &signature,
        &[],
        &inputs,
        Some(&location(&[1, 2])),
        "app.main"
      ),
      CacheLookup::Hit {
        code: Calcit::Number(2.0),
        ..
      }
    ));

    let CacheLookup::Miss { reason, .. } = lookup(
      "calcit.core/id",
      &macro_id,
      &signature,
      &[],
      &[Calcit::Number(3.0)],
      Some(&location(&[1, 2])),
      "app.main",
    ) else {
      panic!("changed syntax should miss");
    };
    assert_eq!(reason, "input-syntax");
    reset(true);
  }

  #[test]
  fn reuses_pure_macro_across_different_call_sites_and_relocates_caller_symbols() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();
    let macro_id = Arc::from("macro-pure-double");

    let input_f1 = vec![sym("x", "app.main", "f1", &[1, 1])];
    let output_f1 = Calcit::from(vec![
      sym("&+", "app.macros", "double", &[0, 0]),
      sym("x", "app.main", "f1", &[1, 1]),
      sym("x", "app.main", "f1", &[1, 1]),
    ]);

    meta::with_compiling_def("app.main", "f1", || {
      let CacheLookup::Miss { token, .. } = lookup(
        "app.macros/double",
        &macro_id,
        &signature,
        &[],
        &input_f1,
        Some(&location_in_def("f1", &[1])),
        "app.main",
      ) else {
        panic!("first call site should miss");
      };
      store(token, &output_f1, &[], meta::current_gensym_index("app.main"));
      Ok::<(), ()>(())
    })
    .expect("store f1 expansion");

    let input_f2 = vec![sym("x", "app.main", "f2", &[4, 2])];
    meta::with_compiling_def("app.main", "f2", || {
      let CacheLookup::Hit { code, .. } = lookup(
        "app.macros/double",
        &macro_id,
        &signature,
        &[],
        &input_f2,
        Some(&location_in_def("f2", &[4])),
        "app.main",
      ) else {
        panic!("second call site with identical pure AST should hit pure cache");
      };
      let Calcit::List(items) = code else {
        panic!("expected list expansion");
      };
      assert_eq!(items.len(), 3);
      // Macro-template symbol keeps its macro definition provenance.
      match &items[0] {
        Calcit::Symbol { info, .. } => {
          assert_eq!(info.at_ns.as_ref(), "app.macros");
          assert_eq!(info.at_def.as_ref(), "double");
        }
        other => panic!("expected macro template symbol, got {other:?}"),
      }
      // Caller-originated symbol is relocated to `f2` and exact inner coord `[4, 2]`.
      match &items[1] {
        Calcit::Symbol { sym, info, location } => {
          assert_eq!(sym.as_ref(), "x");
          assert_eq!(info.at_ns.as_ref(), "app.main");
          assert_eq!(info.at_def.as_ref(), "f2");
          assert_eq!(location.as_deref().map(Vec::as_slice), Some(&[4, 2][..]));
        }
        other => panic!("expected relocated caller symbol, got {other:?}"),
      }
      Ok::<(), ()>(())
    })
    .expect("reuse expansion in f2");

    // Clearing entries invalidates both call-site and cross-call-site caches.
    clear_entries();
    assert!(is_enabled(), "clear_entries must preserve enabled state");
    meta::with_compiling_def("app.main", "f2", || {
      assert!(matches!(
        lookup(
          "app.macros/double",
          &macro_id,
          &signature,
          &[],
          &input_f2,
          Some(&location_in_def("f2", &[4])),
          "app.main",
        ),
        CacheLookup::Miss { .. }
      ));
      Ok::<(), ()>(())
    })
    .expect("miss after clear_entries");
    reset(true);
  }

  #[test]
  fn never_shares_gensym_or_read_file_macros_across_call_sites() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();

    // 1. Macro body containing `gensym` never hits cross-call-site pure cache.
    let gensym_body = vec![Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Gensym, Arc::from("app.macros")),
      Calcit::new_str("tmp"),
    ])];
    let gensym_id = Arc::from("macro-uses-gensym");
    meta::with_compiling_def("app.main", "f1", || {
      let CacheLookup::Miss { token, .. } = lookup(
        "app.macros/with-tmp",
        &gensym_id,
        &signature,
        &gensym_body,
        &[Calcit::Number(1.0)],
        Some(&location_in_def("f1", &[1])),
        "app.main",
      ) else {
        panic!("first gensym call should miss");
      };
      meta::advance_gensym_index("app.main", 1);
      store(token, &Calcit::new_str("tmp__1"), &[], meta::current_gensym_index("app.main"));
      Ok::<(), ()>(())
    })
    .expect("store gensym f1");

    meta::with_compiling_def("app.main", "f2", || {
      assert!(
        matches!(
          lookup(
            "app.macros/with-tmp",
            &gensym_id,
            &signature,
            &gensym_body,
            &[Calcit::Number(1.0)],
            Some(&location_in_def("f2", &[2])),
            "app.main",
          ),
          CacheLookup::Miss { .. }
        ),
        "gensym macro must miss at a different call site to preserve hygiene"
      );
      Ok::<(), ()>(())
    })
    .expect("gensym f2 must miss");

    // 2. Macro body without static `gensym` that calls a helper advancing gensym
    // at runtime is also excluded from cross-call-site reuse.
    let helper_gensym_id = Arc::from("macro-helper-gensym");
    meta::with_compiling_def("app.main", "f1", || {
      let CacheLookup::Miss { token, .. } = lookup(
        "app.macros/helper-tmp",
        &helper_gensym_id,
        &signature,
        &[],
        &[Calcit::Number(1.0)],
        Some(&location_in_def("f1", &[3])),
        "app.main",
      ) else {
        panic!("first helper gensym call should miss");
      };
      meta::advance_gensym_index("app.main", 1);
      store(token, &Calcit::new_str("tmp__2"), &[], meta::current_gensym_index("app.main"));
      Ok::<(), ()>(())
    })
    .expect("store helper gensym");

    meta::with_compiling_def("app.main", "f2", || {
      assert!(
        matches!(
          lookup(
            "app.macros/helper-tmp",
            &helper_gensym_id,
            &signature,
            &[],
            &[Calcit::Number(1.0)],
            Some(&location_in_def("f2", &[4])),
            "app.main",
          ),
          CacheLookup::Miss { .. }
        ),
        "macro advancing gensym at runtime must not be shared across call sites"
      );
      Ok::<(), ()>(())
    })
    .expect("helper gensym f2 must miss");

    // 3. Macro body using `read-file` bypasses caching completely.
    let read_file_body = vec![Calcit::from(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::new_str("README.md")])];
    assert!(matches!(
      lookup(
        "app.macros/load-doc",
        &Arc::from("macro-read-file"),
        &signature,
        &read_file_body,
        &[],
        Some(&location(&[9])),
        "app.main",
      ),
      CacheLookup::Bypass("uses-read-file")
    ));
    reset(true);
  }

  #[test]
  fn invalidates_when_macro_identity_changes() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();
    let old_id = Arc::from("macro-1");
    let call_location = location(&[3]);
    let CacheLookup::Miss { token, .. } = lookup("calcit.core/id", &old_id, &signature, &[], &[], Some(&call_location), "app.main")
    else {
      panic!("first lookup should miss");
    };
    store(token, &Calcit::Unit, &[], meta::current_gensym_index("app.main"));

    let CacheLookup::Miss { reason, .. } = lookup(
      "calcit.core/id",
      &Arc::from("macro-2"),
      &signature,
      &[],
      &[],
      Some(&call_location),
      "app.main",
    ) else {
      panic!("changed macro should miss");
    };
    assert_eq!(reason, "macro-definition");
    reset(true);
  }

  #[test]
  fn replays_gensym_progress_only_from_the_same_sequence_position() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();
    let macro_id = Arc::from("macro-gensym");
    let call_location = location(&[5]);

    meta::with_compiling_def("app.main", "main!", || {
      let CacheLookup::Miss { token, .. } = lookup(
        "calcit.core/with-gensym",
        &macro_id,
        &signature,
        &[],
        &[],
        Some(&call_location),
        "app.main",
      ) else {
        panic!("first lookup should miss");
      };
      assert_eq!(meta::current_gensym_index("app.main"), 1);
      meta::advance_gensym_index("app.main", 2);
      store(token, &Calcit::new_str("generated"), &[], meta::current_gensym_index("app.main"));
      Ok::<(), ()>(())
    })
    .expect("store generated expansion");

    meta::with_compiling_def("app.main", "main!", || {
      assert!(matches!(
        lookup(
          "calcit.core/with-gensym",
          &macro_id,
          &signature,
          &[],
          &[],
          Some(&call_location),
          "app.main"
        ),
        CacheLookup::Hit { .. }
      ));
      assert_eq!(meta::current_gensym_index("app.main"), 3);
      Ok::<(), ()>(())
    })
    .expect("replay generated expansion");

    meta::with_compiling_def("app.main", "main!", || {
      meta::advance_gensym_index("app.main", 1);
      let CacheLookup::Miss { reason, .. } = lookup(
        "calcit.core/with-gensym",
        &macro_id,
        &signature,
        &[],
        &[],
        Some(&call_location),
        "app.main",
      ) else {
        panic!("shifted gensym sequence should miss");
      };
      assert_eq!(reason, "gensym-sequence");
      Ok::<(), ()>(())
    })
    .expect("reject shifted sequence");
    reset(true);
  }

  #[test]
  fn outer_cache_replays_only_evaluator_gensyms_before_nested_macro_expansion() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let signature = pure_signature();
    let macro_id = Arc::from("outer-macro");
    let call_location = location(&[8]);

    let miss_following_gensym = meta::with_compiling_def("app.main", "main!", || {
      let CacheLookup::Miss { token, .. } = lookup(
        "app.main/outer-macro",
        &macro_id,
        &signature,
        &[],
        &[],
        Some(&call_location),
        "app.main",
      ) else {
        panic!("outer macro should initially miss");
      };

      // The outer evaluator emits one gensym, then returns code invoking an
      // inner macro. The inner macro emits two more while that code is
      // recursively preprocessed.
      meta::advance_gensym_index("app.main", 1);
      let evaluator_gensym_end = meta::current_gensym_index("app.main");
      meta::advance_gensym_index("app.main", 2);
      store(token, &Calcit::new_str("inner-macro-call"), &[], evaluator_gensym_end);
      Ok::<usize, ()>(meta::current_gensym_index("app.main"))
    })
    .expect("store outer expansion");

    let hit_following_gensym = meta::with_compiling_def("app.main", "main!", || {
      assert!(matches!(
        lookup(
          "app.main/outer-macro",
          &macro_id,
          &signature,
          &[],
          &[],
          Some(&call_location),
          "app.main"
        ),
        CacheLookup::Hit { .. }
      ));
      // Recursive preprocessing still expands the inner macro on a cache hit.
      meta::advance_gensym_index("app.main", 2);
      Ok::<usize, ()>(meta::current_gensym_index("app.main"))
    })
    .expect("replay outer expansion");

    assert_eq!(
      hit_following_gensym, miss_following_gensym,
      "a cached outer expansion must preserve the gensym position after its nested macro"
    );
    reset(true);
  }
}
