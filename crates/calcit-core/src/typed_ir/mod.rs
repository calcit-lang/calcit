//! Unified Typed Core IR (v2) for static-first Calcit backends.
//!
//! Lowers preprocessed `CompiledProgram` definitions into a deterministic,
//! explicitly typed intermediate representation where every expression carries
//! its resolved `CalcitTypeAnnotation`. Covers functions, refs, nominal structs
//! and enums (construction, field access/update, pattern matching), typed
//! collection literals, trait/method dispatch, and bounded dynamic escape
//! hatches (`dyn:box`, `any:box`, `any:downcast`). Both WASM/WASI codegen and
//! the simplified static-core JS backend will progressively consume this IR,
//! and future Perceus reference-counting passes (#3234) will operate directly
//! on it.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::CalcitTypeAnnotation;
use crate::program;

mod ast;
mod audit;
pub(crate) mod call_inference;
pub(crate) mod data_shape;
mod desugar;
mod hof_specialize;
mod js_ffi;
mod lower_call;
mod lower_expr;
mod lower_nominal;
mod lower_program;

#[cfg(test)]
mod tests;

pub(crate) use ast::visit_shortcut_fold_tails;
pub use ast::{
  TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedIrAudit, TypedJsHostOp,
  TypedJsImportedBinding, TypedLiteral, TypedMatchArm, TypedMatchPattern, TypedModule, TypedParam, TypedProgram,
  TypedStructFieldUpdate, TypedTypeValue, format_location_suffix, format_location_suffix_with_origin, sanitize_diagnostic_local_name,
};
pub use audit::{
  audit_static_core_ir, audit_typed_def_for_js, audit_typed_js_program_with_lint, audit_typed_js_target_ir,
  collect_reachable_typed_defs, extract_audit_owner, slice_reachable_typed_program, validate_reachable_typed_js_target,
};
pub use desugar::{desugar_typed_def, desugar_typed_expr, desugar_typed_program};
pub use lower_program::{lower_compiled_program, lower_definition, resolve_bound_type_slots_in_type};

struct SpeculativeInlineState {
  remaining_budget: usize,
  rejected_sites: HashSet<(usize, u64)>,
}

impl Default for SpeculativeInlineState {
  fn default() -> Self {
    Self {
      remaining_budget: 64,
      rejected_sites: HashSet::new(),
    }
  }
}

thread_local! {
  pub(super) static CURRENT_LOWERING_NS: RefCell<Arc<str>> = RefCell::new(Arc::from(""));
  pub(super) static CURRENT_LOWERING_GENERICS: RefCell<Vec<Arc<str>>> = const { RefCell::new(Vec::new()) };
  pub(super) static SPECULATIVE_INLINE_STATE: RefCell<SpeculativeInlineState> = RefCell::new(SpeculativeInlineState::default());
}

pub(super) struct LoweringNsGuard(Arc<str>);

impl LoweringNsGuard {
  fn enter(ns: &Arc<str>) -> Self {
    SPECULATIVE_INLINE_STATE.with(|slot| {
      *slot.borrow_mut() = SpeculativeInlineState::default();
    });
    let prev = CURRENT_LOWERING_NS.with(|slot| slot.replace(ns.clone()));
    Self(prev)
  }
}

impl Drop for LoweringNsGuard {
  fn drop(&mut self) {
    CURRENT_LOWERING_NS.with(|slot| {
      *slot.borrow_mut() = self.0.clone();
    });
  }
}

pub(super) struct LoweringGenericsGuard(Vec<Arc<str>>);

impl LoweringGenericsGuard {
  fn enter(extra: &[Arc<str>]) -> Self {
    let prev = CURRENT_LOWERING_GENERICS.with(|slot| {
      let mut cur = slot.borrow().clone();
      let old = cur.clone();
      for g in extra {
        let bare: Arc<str> = Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\''));
        if !bare.is_empty() && !cur.contains(&bare) {
          cur.push(bare);
        }
      }
      *slot.borrow_mut() = cur;
      old
    });
    Self(prev)
  }
}

impl Drop for LoweringGenericsGuard {
  fn drop(&mut self) {
    CURRENT_LOWERING_GENERICS.with(|slot| {
      (*slot.borrow_mut()).clone_from(&self.0);
    });
  }
}

pub(super) fn current_lowering_ns() -> Arc<str> {
  CURRENT_LOWERING_NS.with(|slot| slot.borrow().clone())
}

pub(super) fn current_lowering_generics() -> Vec<Arc<str>> {
  CURRENT_LOWERING_GENERICS.with(|slot| slot.borrow().clone())
}

pub(super) fn normalize_lexical_type_vars(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) => {
      let src = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      if src == name.as_ref() {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(src)))
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      let stripped = name.trim_start_matches('\'');
      if CURRENT_LOWERING_GENERICS.with(|slot| slot.borrow().iter().any(|g| g.as_ref() == stripped)) {
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(stripped)))
      } else {
        ty.clone()
      }
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(normalize_lexical_type_vars(inner), *note)),
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::JsPromise(inner) => Arc::new(CalcitTypeAnnotation::JsPromise(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      normalize_lexical_type_vars(k),
      normalize_lexical_type_vars(v),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(normalize_lexical_type_vars).collect(),
    ))),
    CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(
      s.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(
      e.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(name, args) => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut cloned = sig.as_ref().clone();
      cloned.generics = Arc::new(
        sig
          .generics
          .iter()
          .map(|g| Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'')))
          .collect(),
      );
      cloned.where_bounds = Arc::new(
        sig
          .where_bounds
          .iter()
          .map(|b| crate::calcit::CalcitGenericBound {
            name: Arc::from(crate::calcit::type_annotation::source_type_variable(&b.name).trim_start_matches('\'')),
            traits: b.traits.clone(),
          })
          .collect(),
      );
      cloned.cases = Arc::new(
        sig
          .cases
          .iter()
          .filter_map(|c| normalize_lexical_type_vars(&Arc::new(CalcitTypeAnnotation::Fn(c.clone()))).resolve_to_fn())
          .collect(),
      );
      cloned.arg_types = sig.arg_types.iter().map(normalize_lexical_type_vars).collect();
      cloned.rest_type = sig.rest_type.as_ref().map(normalize_lexical_type_vars);
      cloned.return_type = normalize_lexical_type_vars(&sig.return_type);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => Arc::new(CalcitTypeAnnotation::AssocType(
      normalize_lexical_type_vars(base),
      assoc.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    _ => ty.clone(),
  }
}

pub(crate) fn qualify_schema_type_refs_in_ns(ty: &Arc<CalcitTypeAnnotation>, declaring_ns: &str) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let qualified_args = Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect());
      let qualified_name: Arc<str> = match program::resolve_type_name_in_ns(declaring_ns, name.as_ref()) {
        Some((resolved_ns, resolved_def)) => Arc::from(format!("{resolved_ns}/{resolved_def}")),
        None => name.clone(),
      };
      Arc::new(CalcitTypeAnnotation::TypeRef(qualified_name, qualified_args))
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(qualify_schema_type_refs_in_ns(inner, declaring_ns))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(qualify_schema_type_refs_in_ns(inner, declaring_ns))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(
      qualify_schema_type_refs_in_ns(inner, declaring_ns),
      *note,
    )),
    CalcitTypeAnnotation::Variadic(inner) => {
      Arc::new(CalcitTypeAnnotation::Variadic(qualify_schema_type_refs_in_ns(inner, declaring_ns)))
    }
    CalcitTypeAnnotation::Nullable(inner) => {
      Arc::new(CalcitTypeAnnotation::Nullable(qualify_schema_type_refs_in_ns(inner, declaring_ns)))
    }
    CalcitTypeAnnotation::JsPromise(inner) => {
      Arc::new(CalcitTypeAnnotation::JsPromise(qualify_schema_type_refs_in_ns(inner, declaring_ns)))
    }
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      qualify_schema_type_refs_in_ns(k, declaring_ns),
      qualify_schema_type_refs_in_ns(v, declaring_ns),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(
      s.clone(),
      Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect()),
    )),
    CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(
      e.clone(),
      Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut cloned = sig.as_ref().clone();
      cloned.cases = Arc::new(
        sig
          .cases
          .iter()
          .filter_map(|c| qualify_schema_type_refs_in_ns(&Arc::new(CalcitTypeAnnotation::Fn(c.clone())), declaring_ns).resolve_to_fn())
          .collect(),
      );
      cloned.arg_types = sig
        .arg_types
        .iter()
        .map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns))
        .collect();
      cloned.rest_type = sig.rest_type.as_ref().map(|r| qualify_schema_type_refs_in_ns(r, declaring_ns));
      cloned.return_type = qualify_schema_type_refs_in_ns(&sig.return_type, declaring_ns);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
    }
    CalcitTypeAnnotation::AssocType(base, assoc, args) => Arc::new(CalcitTypeAnnotation::AssocType(
      qualify_schema_type_refs_in_ns(base, declaring_ns),
      assoc.clone(),
      Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect()),
    )),
    _ => ty.clone(),
  }
}
