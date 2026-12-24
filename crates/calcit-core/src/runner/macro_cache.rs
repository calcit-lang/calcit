use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::builtins::meta;
use crate::calcit::{Calcit, CalcitMacro, MacroSignature, NodeLocation};
use crate::runner::preprocess::macro_purity;

const MAX_ENTRIES: usize = 8_192;

static ENABLED: AtomicBool = AtomicBool::new(true);
static CACHE: LazyLock<Mutex<HashMap<MacroCallSite, CachedExpansion>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MacroCallSite {
  macro_name: Arc<str>,
  expansion_ns: Arc<str>,
  compiling_def: Arc<str>,
  caller: NodeLocation,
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

#[derive(Debug)]
pub struct CacheMiss {
  call_site: MacroCallSite,
  macro_def_hash: u64,
  signature_hash: u64,
  inputs: Vec<Calcit>,
  gensym_start: usize,
}

#[derive(Debug)]
pub enum CacheLookup {
  Hit { code: Calcit, recur_inputs: Vec<Vec<Calcit>> },
  Miss { token: CacheMiss, reason: &'static str },
  Bypass(&'static str),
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

/// Precomputes `(body_hash, signature_hash, cache_bypass_reason)` once when a
/// [`CalcitMacro`] is constructed so individual macro call sites never re-walk
/// or re-hash the macro definition body.
pub(crate) fn precompute_macro_metadata(macro_body: &[Calcit], signature: &MacroSignature) -> (Option<u64>, u64, Option<&'static str>) {
  let body_hash = if macro_body.is_empty() {
    None
  } else {
    let mut hasher = DefaultHasher::new();
    1u8.hash(&mut hasher);
    macro_body.len().hash(&mut hasher);
    for form in macro_body {
      hash_pure_syntax(form, &mut hasher);
    }
    Some(hasher.finish())
  };

  let mut sig_hasher = DefaultHasher::new();
  signature.hash(&mut sig_hasher);
  let signature_hash = sig_hasher.finish();

  let bypass = if !signature.is_cache_eligible() {
    Some("declared-capabilities")
  } else {
    macro_purity::classify_body_cache_bypass(macro_body)
  };

  (body_hash, signature_hash, bypass)
}

fn effective_macro_def_hash(info: &CalcitMacro, macro_id: &Arc<str>) -> u64 {
  info.body_hash.unwrap_or_else(|| {
    let mut hasher = DefaultHasher::new();
    0u8.hash(&mut hasher);
    macro_id.hash(&mut hasher);
    hasher.finish()
  })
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

pub fn is_enabled() -> bool {
  ENABLED.load(Ordering::Relaxed)
}

/// Clear all cached macro expansions while preserving the enabled flag.
/// Called whenever program definitions are reloaded or mutated so stale
/// expansions (including transitive helper changes) can never survive.
pub fn clear_entries() {
  CACHE.lock().expect("clear macro call-site cache").clear();
}

pub fn reset(enabled: bool) {
  ENABLED.store(enabled, Ordering::SeqCst);
  clear_entries();
}

pub fn lookup(
  info: &CalcitMacro,
  macro_id: &Arc<str>,
  macro_name: &str,
  inputs: &[Calcit],
  call_location: Option<&NodeLocation>,
  file_ns: &str,
) -> CacheLookup {
  if !is_enabled() {
    return CacheLookup::Bypass("cache-disabled");
  }
  if let Some(reason) = info.cache_bypass_reason {
    return CacheLookup::Bypass(reason);
  }
  let Some(location) = call_location else {
    return CacheLookup::Bypass("unstable-call-site");
  };

  let compiling_def = meta::current_compiling_key(file_ns);
  let macro_def_hash = effective_macro_def_hash(info, macro_id);
  let signature_hash = info.signature_hash;
  let gensym_start = meta::current_gensym_index(file_ns);
  let site = MacroCallSite {
    macro_name: Arc::from(macro_name),
    expansion_ns: Arc::from(file_ns),
    compiling_def,
    caller: location.clone(),
  };

  let mut invalidation_reason = None;
  {
    let mut cache = CACHE.lock().expect("read macro expansion cache");
    if let Some(entry) = cache.get(&site) {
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
        cache.remove(&site);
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

  CacheLookup::Miss {
    token: CacheMiss {
      call_site: site,
      macro_def_hash,
      signature_hash,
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
  if cache.len() >= MAX_ENTRIES && !cache.contains_key(&token.call_site) {
    cache.clear();
  }
  cache.insert(token.call_site, entry);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitProc, MacroExpansionType};
  use std::collections::HashSet;

  fn pure_signature() -> Arc<MacroSignature> {
    Arc::new(MacroSignature {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      required_inputs: Arc::new(vec![]),
      optional_inputs: Arc::new(vec![]),
      rest_input: None,
      expansion: MacroExpansionType::Dynamic,
      capabilities: Arc::new(HashSet::new()),
      features: Arc::new(HashSet::new()),
    })
  }

  fn test_macro(name: &str, body: Vec<Calcit>) -> CalcitMacro {
    CalcitMacro::new(
      Arc::from(name),
      Arc::from("calcit.core"),
      Arc::new(vec![]),
      Arc::new(body),
      pure_signature(),
    )
  }

  fn location(coord: &[u16]) -> NodeLocation {
    NodeLocation::new(Arc::from("app.main"), Arc::from("main!"), Arc::new(coord.to_vec()))
  }

  #[test]
  fn reuses_only_same_call_site_and_inputs() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let info = test_macro("id", vec![]);
    let macro_id = Arc::from("macro-1");
    let inputs = vec![Calcit::Number(1.0)];
    let CacheLookup::Miss { token, reason } = lookup(&info, &macro_id, "calcit.core/id", &inputs, Some(&location(&[1, 2])), "app.main")
    else {
      panic!("first lookup should miss");
    };
    assert_eq!(reason, "cold-call-site");
    store(token, &Calcit::Number(2.0), &[], meta::current_gensym_index("app.main"));

    assert!(matches!(
      lookup(&info, &macro_id, "calcit.core/id", &inputs, Some(&location(&[1, 2])), "app.main"),
      CacheLookup::Hit {
        code: Calcit::Number(2.0),
        ..
      }
    ));

    let CacheLookup::Miss { reason, .. } = lookup(
      &info,
      &macro_id,
      "calcit.core/id",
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
  fn bypasses_impure_macro_bodies_and_invalidates_on_identity_change() {
    let _guard = TEST_LOCK.lock().expect("serialize macro cache tests");
    reset(true);
    let read_file_info = test_macro(
      "load-doc",
      vec![Calcit::from(vec![Calcit::Proc(CalcitProc::ReadFile), Calcit::new_str("README.md")])],
    );
    assert!(matches!(
      lookup(
        &read_file_info,
        &Arc::from("macro-read-file"),
        "app.macros/load-doc",
        &[],
        Some(&location(&[9])),
        "app.main",
      ),
      CacheLookup::Bypass("uses-read-file")
    ));

    let info = test_macro("id", vec![]);
    let call_location = location(&[3]);
    let CacheLookup::Miss { token, .. } = lookup(
      &info,
      &Arc::from("macro-1"),
      "calcit.core/id",
      &[],
      Some(&call_location),
      "app.main",
    ) else {
      panic!("first lookup should miss");
    };
    store(token, &Calcit::Unit, &[], meta::current_gensym_index("app.main"));

    let CacheLookup::Miss { reason, .. } = lookup(
      &info,
      &Arc::from("macro-2"),
      "calcit.core/id",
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
    let info = test_macro("with-gensym", vec![]);
    let macro_id = Arc::from("macro-gensym");
    let call_location = location(&[5]);

    meta::with_compiling_def("app.main", "main!", || {
      let CacheLookup::Miss { token, .. } = lookup(&info, &macro_id, "calcit.core/with-gensym", &[], Some(&call_location), "app.main")
      else {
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
        lookup(&info, &macro_id, "calcit.core/with-gensym", &[], Some(&call_location), "app.main"),
        CacheLookup::Hit { .. }
      ));
      assert_eq!(meta::current_gensym_index("app.main"), 3);
      Ok::<(), ()>(())
    })
    .expect("replay generated expansion");

    meta::with_compiling_def("app.main", "main!", || {
      meta::advance_gensym_index("app.main", 1);
      let CacheLookup::Miss { reason, .. } = lookup(&info, &macro_id, "calcit.core/with-gensym", &[], Some(&call_location), "app.main")
      else {
        panic!("shifted gensym sequence should miss");
      };
      assert_eq!(reason, "gensym-sequence");
      Ok::<(), ()>(())
    })
    .expect("reject shifted sequence");
    reset(true);
  }
}
