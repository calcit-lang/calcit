//! Core source effect scanning (cached) and function-schema lookup helpers.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use crate::calcit::{Calcit, CalcitCallKind, CalcitFnTypeAnnotation, CalcitProc, CalcitSyntax, CalcitTypeAnnotation};
use crate::program;

use super::policies::{Effect, declared_effects, proc_effect, registered_effect};

pub(super) fn resolve_fn_in_ns(ns: &str, schema: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitFnTypeAnnotation>> {
  schema
    .resolve_to_fn()
    .or_else(|| super::super::resolve_namespace_type_refs_for_body(schema.clone(), ns).resolve_to_fn())
}

pub(super) fn lookup_non_core_import_schema(ns: &str, def: &str) -> Arc<CalcitTypeAnnotation> {
  let source_schema = program::lookup_def_schema(ns, def);
  let schema = if !matches!(source_schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    source_schema
  } else {
    program::lookup_compiled_def(ns, def)
      .map(|compiled| compiled.schema)
      .unwrap_or(source_schema)
  };
  super::super::resolve_namespace_type_refs_for_body(schema, ns)
}

pub(super) fn signature_slot_type(sig: &CalcitFnTypeAnnotation, idx: usize) -> Option<&CalcitTypeAnnotation> {
  let raw = sig
    .arg_types
    .get(idx)
    .or_else(|| {
      sig
        .arg_types
        .last()
        .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
    })
    .or(sig.rest_type.as_ref())?;
  Some(match raw.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
    other => other,
  })
}

pub(super) fn body_hint_signature<'a>(mut body: impl Iterator<Item = &'a Calcit>) -> Option<Arc<CalcitFnTypeAnnotation>> {
  body.find_map(|item| match item {
    Calcit::List(hint) => match hint.call_kind() {
      CalcitCallKind::TypedFnHint(signature, _) => Some(signature.clone()),
      _ => None,
    },
    _ => None,
  })
}

pub(super) fn lambda_declared_signature(items: &crate::calcit::CalcitList) -> Option<Arc<CalcitFnTypeAnnotation>> {
  body_hint_signature(items.iter().skip(3))
}

/// Extract the source coordinate of a `(fn-type payload)` form in `current_ns/current_def`
/// from its preprocessed `[HintFn, payload]` list.
fn extract_hint_source_coord(hint: &crate::calcit::CalcitList, current_ns: &str, current_def: &str) -> Option<Vec<u16>> {
  let payload = hint.get(1)?;
  let payload_loc = match payload {
    Calcit::List(inner) => super::super::derive_list_call_expr_location(inner).or_else(|| payload.get_location()),
    _ => payload.get_location(),
  }?;
  if payload_loc.ns.as_ref() != current_ns || payload_loc.def.as_ref() != current_def || payload_loc.coord.is_empty() {
    return None;
  }
  let mut coord = (*payload_loc.coord).clone();
  coord.pop();
  (!coord.is_empty()).then_some(coord)
}

/// True when `form` is a shorthand `fn-type Async` (only `:async`, no `Fn` signature fields).
fn is_bare_async_hint(form: &Calcit) -> bool {
  let Calcit::List(items) = form else {
    return false;
  };
  let Some(payload) = items.get(1) else {
    return false;
  };
  // Only map payloads (from `fn-type Async` desugaring to `({} (:async true))`) can be bare async hints.
  matches!(payload, Calcit::List(_) | Calcit::Map(_))
    && !CalcitTypeAnnotation::surrounding_fn_hint_declares(form, "args")
    && !CalcitTypeAnnotation::surrounding_fn_hint_declares(form, "return")
    && !CalcitTypeAnnotation::surrounding_fn_hint_declares(form, "rest")
    && !CalcitTypeAnnotation::surrounding_fn_hint_declares(form, "features")
    && CalcitTypeAnnotation::hint_form_marks_async(form)
}

/// Returns `(signature, source_hint_coord)` when `items` has an explicit source-written
/// `fn-type` annotation (not compiler-generated and not bare `fn-type Async`).
pub(super) fn lambda_explicit_fn_type(
  items: &crate::calcit::CalcitList,
  current_ns: &str,
  current_def: &str,
) -> Option<(Arc<CalcitFnTypeAnnotation>, Option<Vec<u16>>)> {
  items.iter().skip(3).find_map(|item| match item {
    Calcit::List(hint) => match hint.call_kind() {
      CalcitCallKind::TypedFnHint(signature, false) if !is_bare_async_hint(item) => {
        Some((signature.clone(), extract_hint_source_coord(hint, current_ns, current_def)))
      }
      _ => None,
    },
    _ => None,
  })
}

fn find_source_coord(form: &Calcit, current_ns: &str, current_def: &str) -> Option<Vec<u16>> {
  if let Some(loc) = form.get_location()
    && loc.ns.as_ref() == current_ns
    && loc.def.as_ref() == current_def
    && !loc.coord.is_empty()
  {
    return Some(loc.coord.as_ref().clone());
  }
  if let Calcit::List(items) = form {
    for item in items.iter() {
      if let Some(found) = find_source_coord(item, current_ns, current_def) {
        return Some(found);
      }
    }
  }
  None
}

pub(super) fn common_source_coord_prefix(lhs: &Calcit, rhs: &Calcit, current_ns: &str, current_def: &str) -> Option<Vec<u16>> {
  let left = find_source_coord(lhs, current_ns, current_def)?;
  let right = find_source_coord(rhs, current_ns, current_def)?;
  let prefix: Vec<u16> = left.iter().zip(right.iter()).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect();
  (!prefix.is_empty()).then_some(prefix)
}

/// Returns `(signature, source_wrapper_coord)` when `items` is an editable
/// `(the (Fn ...) $ fn ...)` `AssertType` wrapper (or inner `fn-type` if present).
pub(super) fn assert_type_lambda_explicit_fn_type(
  items: &crate::calcit::CalcitList,
  current_ns: &str,
  current_def: &str,
) -> Option<(Arc<CalcitFnTypeAnnotation>, Option<Vec<u16>>)> {
  let Calcit::List(lambda_items) = items.get(1)? else {
    return None;
  };
  if !matches!(lambda_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return None;
  }
  if let Some(explicit) = lambda_explicit_fn_type(lambda_items, current_ns, current_def) {
    return Some(explicit);
  }
  lambda_declared_signature(lambda_items).map(|sig| {
    let coord = items
      .get(2)
      .and_then(|type_form| common_source_coord_prefix(&items[1], type_form, current_ns, current_def));
    (sig, coord)
  })
}

/// Effects declared by a nested `defn`'s own `hint-fn`, if any.
pub(super) fn lambda_declared_effects(items: &crate::calcit::CalcitList) -> HashSet<Effect> {
  lambda_declared_signature(items)
    .map(|signature| declared_effects(&signature.features))
    .unwrap_or_default()
}

/// Effects of a core function, read from its source: core wrappers such as
/// `read-file`, `get-env` or `deref` are thin layers over effect procs and do
/// not all declare features in their schemas. Macros are skipped, their
/// expansions are checked where they are used.
pub(super) fn core_def_effects(def: &str) -> HashSet<Effect> {
  static CACHE: LazyLock<Mutex<HashMap<Arc<str>, HashSet<Effect>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
  if let Some(found) = CACHE.lock().expect("core effects cache").get(def) {
    return found.clone();
  }
  let mut visiting = HashSet::new();
  let found = scan_core_def(def, &mut visiting);
  CACHE.lock().expect("core effects cache").insert(Arc::from(def), found.clone());
  found
}

fn scan_core_def(def: &str, visiting: &mut HashSet<String>) -> HashSet<Effect> {
  let mut found = HashSet::new();
  if !visiting.insert(def.to_owned()) {
    return found;
  }
  if let CalcitTypeAnnotation::Fn(signature) = program::lookup_def_schema(crate::calcit::CORE_NS, def).as_ref() {
    found.extend(declared_effects(&signature.features));
  }
  let Some(code) = program::lookup_def_code(crate::calcit::CORE_NS, def) else {
    return found;
  };
  // Only functions and plain aliases (`read-file` is `&read-file`) carry
  // effects; macros expand where they are used, and values such as structs or
  // impl tables only hold method references.
  if matches!(&code, Calcit::List(items) if !matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defn")) {
    return found;
  }
  scan_core_code(&code, &mut found, visiting);
  found
}

fn scan_core_code(code: &Calcit, found: &mut HashSet<Effect>, visiting: &mut HashSet<String>) {
  match code {
    Calcit::Symbol { sym, .. } => {
      if let Some(proc) = CalcitProc::parse_source_proc(sym) {
        found.extend(proc_effect(&proc));
      } else if let Some(effect) = registered_effect(sym) {
        found.insert(effect);
      } else if sym.as_ref() == "reset!" {
        found.insert(Effect::State);
      } else if program::has_def_code(crate::calcit::CORE_NS, sym) {
        found.extend(scan_core_def(sym, visiting));
      }
    }
    Calcit::Proc(proc) => found.extend(proc_effect(proc)),
    Calcit::Registered(name) => found.extend(registered_effect(name)),
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      found.insert(Effect::State);
    }
    Calcit::List(items) => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::Quote | CalcitSyntax::HintFn | CalcitSyntax::AssertType,
          _
        ))
      ) || matches!(
        items.first(),
        Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" || CalcitSyntax::is_fn_type_head(sym.as_ref()) || sym.as_ref() == "assert-type"
      ) {
        return;
      }
      for item in items.iter() {
        scan_core_code(item, found, visiting);
      }
    }
    _ => {}
  }
}
