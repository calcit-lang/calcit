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
  PROC_ETA_ARG_PREFIX, TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef,
  TypedIrAudit, TypedJsHostOp, TypedJsImportedBinding, TypedLiteral, TypedMatchArm, TypedMatchPattern, TypedModule, TypedParam,
  TypedProgram, TypedStructFieldUpdate, TypedTypeValue, format_location_suffix_with_origin, sanitize_diagnostic_local_name,
};
pub use audit::{
  ReachabilityExpansion, ReachabilityOptions, audit_static_core_ir, audit_typed_def_for_js, audit_typed_js_program_with_lint,
  audit_typed_js_target_ir, collect_reachable_typed_defs, collect_reachable_typed_defs_with_options, extract_audit_owner,
  slice_reachable_typed_program, validate_reachable_typed_js_target,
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

fn record_max_local_idx(max: &mut Option<u16>, idx: u16) {
  *max = Some(match *max {
    Some(cur) => cur.max(idx),
    None => idx,
  });
}

/// Returns the maximum `Local`/`TypedParam` `idx: u16` occurring anywhere inside `def`.
pub fn max_local_idx_in_def(def: &TypedDef) -> Option<u16> {
  let mut max = None;
  match &def.kind {
    TypedDefKind::Function(tf) => max_local_idx_in_fn(tf, &mut max),
    TypedDefKind::GlobalRef { init, .. } => max_local_idx_in_expr(init, &mut max),
    TypedDefKind::Const(init) => max_local_idx_in_expr(init, &mut max),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m_expr) in &impl_def.methods {
        max_local_idx_in_expr(m_expr, &mut max);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
  max
}

/// Records the maximum `Local`/`TypedParam` `idx: u16` occurring anywhere inside `func`.
pub fn max_local_idx_in_fn(func: &TypedFn, max: &mut Option<u16>) {
  for p in &func.params {
    record_max_local_idx(max, p.idx);
  }
  if let Some(rest) = &func.rest_param {
    record_max_local_idx(max, rest.idx);
  }
  for e in &func.body {
    max_local_idx_in_expr(e, max);
  }
}

/// Records the maximum `Local`/`TypedParam` `idx: u16` occurring anywhere inside `expr`.
pub fn max_local_idx_in_expr(expr: &TypedExpr, max: &mut Option<u16>) {
  match &expr.kind {
    TypedExprKind::Local { idx, .. } => record_max_local_idx(max, *idx),
    TypedExprKind::Let { binding, init, body } => {
      record_max_local_idx(max, binding.idx);
      max_local_idx_in_expr(init, max);
      for e in body {
        max_local_idx_in_expr(e, max);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      max_local_idx_in_expr(cond, max);
      max_local_idx_in_expr(then_branch, max);
      max_local_idx_in_expr(else_branch, max);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        max_local_idx_in_expr(x, max);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      max_local_idx_in_expr(callee, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      max_local_idx_in_expr(receiver, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      max_local_idx_in_expr(trait_ref, max);
      max_local_idx_in_expr(receiver, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        max_local_idx_in_expr(v, max);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      max_local_idx_in_expr(target, max);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      max_local_idx_in_expr(target, max);
      for u in updates {
        max_local_idx_in_expr(&u.value, max);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        max_local_idx_in_expr(k, max);
        max_local_idx_in_expr(v, max);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      max_local_idx_in_expr(scrutinee, max);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            record_max_local_idx(max, b.idx);
          }
        }
        max_local_idx_in_expr(&arm.body, max);
      }
    }
    TypedExprKind::Lambda(func) => max_local_idx_in_fn(func, max),
    TypedExprKind::ResetRef { target, value } => {
      max_local_idx_in_expr(target, max);
      max_local_idx_in_expr(value, max);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| max_local_idx_in_expr(c, max));
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

/// Per-definition fresh `Local`/`TypedParam` `u16` slot allocator initialized strictly
/// above the highest existing local index in a [`TypedDef`], [`TypedFn`], or [`TypedExpr`].
///
/// Uses checked `u16` arithmetic and resets per definition so independent passes never
/// wrap or collide across hardcoded magic index ranges.
#[derive(Clone, Copy, Debug)]
pub struct FreshLocalAlloc {
  next: Option<u16>,
}

impl FreshLocalAlloc {
  /// Initialize from `max_local_idx_in_def(def) + 1` (or `0` if `def` has no locals).
  pub fn for_def(def: &TypedDef) -> Self {
    Self::from_max(max_local_idx_in_def(def))
  }

  /// Initialize from `max_local_idx_in_fn(func) + 1` (or `0` if `func` has no locals).
  pub fn for_fn(func: &TypedFn) -> Self {
    let mut max = None;
    max_local_idx_in_fn(func, &mut max);
    Self::from_max(max)
  }

  /// Initialize from `max_local_idx_in_expr(expr) + 1` (or `0` if `expr` has no locals).
  pub fn for_expr(expr: &TypedExpr) -> Self {
    let mut max = None;
    max_local_idx_in_expr(expr, &mut max);
    Self::from_max(max)
  }

  fn from_max(max: Option<u16>) -> Self {
    Self {
      next: match max {
        Some(m) => m.checked_add(1),
        None => Some(0),
      },
    }
  }

  /// Returns `true` if at least `count` fresh `u16` slots remain without overflowing.
  pub fn has_capacity(&self, count: usize) -> bool {
    if count == 0 {
      return true;
    }
    let Some(start) = self.next else {
      return false;
    };
    usize::from(start)
      .checked_add(count - 1)
      .is_some_and(|last| last <= usize::from(u16::MAX))
  }

  /// Allocate the next fresh `u16` slot, returning `None` if `u16::MAX` would overflow.
  pub fn alloc(&mut self) -> Option<u16> {
    let idx = self.next?;
    self.next = idx.checked_add(1);
    Some(idx)
  }

  /// Allocate a fresh [`TypedParam`] with the given symbol and type.
  pub fn alloc_param(&mut self, sym: impl Into<Arc<str>>, ty: Arc<CalcitTypeAnnotation>) -> Option<TypedParam> {
    let idx = self.alloc()?;
    Some(TypedParam { sym: sym.into(), idx, ty })
  }
}
