//! Perceus reference-counting and in-place reuse analysis pass on Typed Core IR.
//!
//! Prepares [`TypedProgram`] for linear-memory WASM execution with deterministic,
//! pause-free reference counting (#3234) without exposing a borrow checker in
//! user syntax:
//!
//! 1. **Heap-vs-Scalar classification** ([`RcOwnershipClass`]): unboxed scalar
//!    types (`Number`, `Numeric`/`Char`, `Bool`, `Tag`, `Unit`, `Nil`, `Never`)
//!    elide all `Dup`/`Drop` traffic.
//! 2. **Backward liveness & exact `Dup`/`Drop` insertion**: inserts `Dup` only
//!    when a `HeapManaged` local remains live after a consuming use, and inserts
//!    `Drop` immediately after a local's last use or on asymmetric `If`/`Match`
//!    branches where it is dead.
//! 3. **In-place reuse (`DropReuse` + `ReuseAlloc`)**: detects last-use nominal
//!    `StructFieldUpdate` (`&struct:assoc` / `&struct:with`) and `Match`-arm
//!    nominal `Enum`/`Struct` reconstructions, lowering them to reuse tokens
//!    that mutate memory in place when `rc == 1` and fall back to fresh
//!    allocation + decrement when `rc > 1`.
//! 4. **Ownership verifier** ([`verify_perceus_program`]): statically verifies
//!    no use-after-drop, no double-drop, no leaked heap locals or reuse tokens,
//!    no RC operations on scalars, and balanced ownership across all branches.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{Calcit, CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, resolve_type_slot};
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedLiteral, TypedMatchArm,
  TypedMatchPattern, TypedModule, TypedParam, TypedProgram, TypedStructFieldUpdate, TypedTypeValue,
};

/// Whether a value is represented as an unboxed scalar (zero RC traffic) or a
/// heap-allocated reference-counted object.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RcOwnershipClass {
  /// Unboxed immediate value (`Number`, `Numeric`/`Char`, `Bool`, `Tag`,
  /// `Unit`, `Nil`, `Never`, or static type descriptor): never `Dup`'d or `Drop`'d.
  UnboxedScalar,
  /// Heap-allocated value managed by Perceus reference counting (`String`,
  /// `List`, `Map`, `Set`, `Struct`, `Enum`, `Closure`, `DynTrait`, `Any`,
  /// `Buffer`, `Ref`, etc.).
  HeapManaged,
}

impl RcOwnershipClass {
  pub fn is_heap_managed(self) -> bool {
    matches!(self, Self::HeapManaged)
  }

  pub fn is_scalar(self) -> bool {
    matches!(self, Self::UnboxedScalar)
  }
}

/// Classify a [`CalcitTypeAnnotation`] as either [`RcOwnershipClass::UnboxedScalar`]
/// or [`RcOwnershipClass::HeapManaged`].
pub fn classify_ownership(ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  match ty {
    CalcitTypeAnnotation::Never
    | CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::Numeric(_)
    | CalcitTypeAnnotation::Tag
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::Method => RcOwnershipClass::UnboxedScalar,

    CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(t) if matches!(t.ref_str(), "struct-def" | "enum-def")) => {
      RcOwnershipClass::UnboxedScalar
    }

    CalcitTypeAnnotation::TypeSlot(slot_name) => resolve_type_slot(slot_name.as_ref())
      .map(|resolved| classify_ownership(resolved.as_ref()))
      .unwrap_or(RcOwnershipClass::HeapManaged),

    CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Symbol
    | CalcitTypeAnnotation::TypeRef(_, _)
    | CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::StructValue(_)
    | CalcitTypeAnnotation::EnumValue(_)
    | CalcitTypeAnnotation::AnonymousEnum
    | CalcitTypeAnnotation::DynFn
    | CalcitTypeAnnotation::Fn(_)
    | CalcitTypeAnnotation::Macro(_)
    | CalcitTypeAnnotation::Syntax(_)
    | CalcitTypeAnnotation::Ref(_, _)
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::BufList
    | CalcitTypeAnnotation::CirruQuote
    | CalcitTypeAnnotation::Variadic(_)
    | CalcitTypeAnnotation::Custom(_)
    | CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::Nullable(_, _)
    | CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::Enum(_, _)
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::Trait(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::JsObject
    | CalcitTypeAnnotation::FfiResource
    | CalcitTypeAnnotation::Any => RcOwnershipClass::HeapManaged,
  }
}

/// Return `None` when `ty` satisfies the inductive `RefSafe` acyclic value predicate
/// (safe to store inside `Ref<T>` under Perceus reference counting without a cycle
/// collector), or `Some(reason)` explaining which nested component could form a
/// mutable reference cycle.
///
/// Allowed (`RefSafe`):
/// - Scalars: `Bool`, `Number`, `Numeric`, `Tag`, `Symbol`, `Unit`, `Nil`, `Never`
/// - Immutable byte/text leaves: `String`, `Buffer`
/// - Pure containers: `List<U>`, `Set<U>`, `Map<K, V>`, `Tuple<U_i>` where elements are `RefSafe`
/// - Closed nominal `Struct` / `Enum` ADTs (`Option<U>`, `Result<U, E>`, and user-defined
///   including recursive immutable ADTs via coinductive `visited` fixed point) whose
///   fields / variant payloads are all `RefSafe`.
///
/// Rejected inside `Ref<T>`:
/// - Nested `Ref<...>`
/// - Callables / closures (`Fn`, `DynFn`, `Macro`) — Landin's Knot cycle risk
/// - Existential / erased boxes (`Any`, `DynTrait`, `Trait`, `TraitSet`)
/// - Untyped `Dynamic` and unconstrained `TypeVar`
pub fn ref_payload_cycle_violation(ty: &CalcitTypeAnnotation, program_ctx: Option<&PerceusProgram>) -> Option<String> {
  ref_payload_cycle_violation_for_mode(ty, program_ctx, true)
}

/// Default-mode `RefSafe` cycle-freedom check for Native/JS preprocessing.
///
/// Rejects all concrete cycle-capable payloads (`Ref`, `Fn`/`DynFn`/`Macro`, `Any`,
/// `DynTrait`/`Trait`/`TraitSet`, and structs/enums/unions/containers transitively
/// containing them), while leaving open `Dynamic`, unconstrained `TypeVar`, and
/// host/open-family handles to `:feature-policy (:dynamic ...)` and `--static-core`
/// / Perceus WASM strict mode.
pub fn ref_payload_cycle_violation_default(ty: &CalcitTypeAnnotation) -> Option<String> {
  ref_payload_cycle_violation_for_mode(ty, None, false)
}

fn ref_payload_cycle_violation_for_mode(
  ty: &CalcitTypeAnnotation,
  program_ctx: Option<&PerceusProgram>,
  strict_open: bool,
) -> Option<String> {
  let mut visited_nominals = HashSet::new();
  let mut visiting_aliases = HashSet::new();
  ref_payload_cycle_violation_inner(ty, program_ctx, strict_open, &mut visited_nominals, &mut visiting_aliases)
}

/// Inductive `RefSafe` predicate for `Ref<T>` payloads.
pub fn is_acyclic_ref_payload(ty: &CalcitTypeAnnotation) -> bool {
  ref_payload_cycle_violation(ty, None).is_none()
}

fn lookup_struct_in_perceus_program(name: &str, program_ctx: Option<&PerceusProgram>) -> Option<Arc<CalcitStructDef>> {
  let program = program_ctx?;
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((ns, def_name)) = stripped.split_once('/') {
    if let Some(module) = program.modules.get(ns)
      && let Some(def) = module.defs.get(def_name)
      && let PerceusDefKind::StructDef(s) = &def.kind
    {
      return Some(s.clone());
    }
  } else {
    for module in program.modules.values() {
      if let Some(def) = module.defs.get(stripped)
        && let PerceusDefKind::StructDef(s) = &def.kind
      {
        return Some(s.clone());
      }
    }
  }
  None
}

fn lookup_enum_in_perceus_program(name: &str, program_ctx: Option<&PerceusProgram>) -> Option<Arc<CalcitEnumDef>> {
  let program = program_ctx?;
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((ns, def_name)) = stripped.split_once('/') {
    if let Some(module) = program.modules.get(ns)
      && let Some(def) = module.defs.get(def_name)
      && let PerceusDefKind::EnumDef(e) = &def.kind
    {
      return Some(e.clone());
    }
  } else {
    for module in program.modules.values() {
      if let Some(def) = module.defs.get(stripped)
        && let PerceusDefKind::EnumDef(e) = &def.kind
      {
        return Some(e.clone());
      }
    }
  }
  None
}

fn check_struct_def_ref_safe(
  struct_def: &CalcitStructDef,
  args: &[Arc<CalcitTypeAnnotation>],
  program_ctx: Option<&PerceusProgram>,
  strict_open: bool,
  visited_nominals: &mut HashSet<String>,
  visiting_aliases: &mut HashSet<String>,
) -> Option<String> {
  if matches!(
    struct_def.definition_ref.as_deref(),
    Some("calcit.core/JsCallable" | "calcit.core/JsValue" | "calcit.core/ReadableByteStream")
  ) {
    return strict_open.then(|| {
      format!(
        "opaque host handle `{}` cannot be stored in `Ref`",
        struct_def.definition_ref.as_deref().unwrap_or_else(|| struct_def.name.ref_str())
      )
    });
  }
  for arg in args {
    if let Some(reason) = ref_payload_cycle_violation_inner(arg.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
    {
      return Some(reason);
    }
  }
  let def_id = struct_def.definition_ref.as_deref().unwrap_or_else(|| struct_def.name.ref_str());
  let args_sig = args.iter().map(|a| a.to_brief_string()).collect::<Vec<_>>().join(",");
  let visit_key = format!("struct:{def_id}[{args_sig}]");
  if !visited_nominals.insert(visit_key) {
    return None;
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (g, arg) in struct_def.generics.iter().zip(args.iter()) {
    bindings.insert(g.clone(), arg.clone());
  }
  for field_ty in struct_def.field_types.iter() {
    let instantiated = if bindings.is_empty() {
      field_ty.clone()
    } else {
      field_ty.substitute_type_vars(&bindings)
    };
    if let Some(reason) =
      ref_payload_cycle_violation_inner(instantiated.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
    {
      return Some(format!("in struct `{def_id}` field: {reason}"));
    }
  }
  None
}

fn check_enum_def_ref_safe(
  enum_def: &CalcitEnumDef,
  args: &[Arc<CalcitTypeAnnotation>],
  program_ctx: Option<&PerceusProgram>,
  strict_open: bool,
  visited_nominals: &mut HashSet<String>,
  visiting_aliases: &mut HashSet<String>,
) -> Option<String> {
  if enum_def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") {
    return strict_open.then(|| "open anonymous enum `AnyEnum` cannot be stored in `Ref`".to_owned());
  }
  for arg in args {
    if let Some(reason) = ref_payload_cycle_violation_inner(arg.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
    {
      return Some(reason);
    }
  }
  let def_id_owned = enum_def
    .definition_ref()
    .map(|r| r.to_string())
    .unwrap_or_else(|| enum_def.name().ref_str().to_owned());
  let args_sig = args.iter().map(|a| a.to_brief_string()).collect::<Vec<_>>().join(",");
  let visit_key = format!("enum:{def_id_owned}[{args_sig}]");
  if !visited_nominals.insert(visit_key) {
    return None;
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (g, arg) in enum_def.generics().iter().zip(args.iter()) {
    bindings.insert(g.clone(), arg.clone());
  }
  for variant in enum_def.variants() {
    for pt in variant.payload_types() {
      let instantiated = if bindings.is_empty() {
        pt.clone()
      } else {
        pt.substitute_type_vars(&bindings)
      };
      if let Some(reason) =
        ref_payload_cycle_violation_inner(instantiated.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
      {
        return Some(format!("in enum `{def_id_owned}` variant `:{}`: {reason}", variant.tag.ref_str()));
      }
    }
  }
  None
}

fn ref_payload_cycle_violation_inner(
  ty: &CalcitTypeAnnotation,
  program_ctx: Option<&PerceusProgram>,
  strict_open: bool,
  visited_nominals: &mut HashSet<String>,
  visiting_aliases: &mut HashSet<String>,
) -> Option<String> {
  match ty {
    CalcitTypeAnnotation::Never
    | CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::Numeric(_)
    | CalcitTypeAnnotation::Tag
    | CalcitTypeAnnotation::Symbol
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Nil
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Buffer => None,

    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Variadic(inner) => {
      ref_payload_cycle_violation_inner(inner.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::Map(k, v) => {
      ref_payload_cycle_violation_inner(k.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
        .or_else(|| ref_payload_cycle_violation_inner(v.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases))
    }
    CalcitTypeAnnotation::Tuple(items) => items
      .iter()
      .find_map(|item| ref_payload_cycle_violation_inner(item.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)),

    CalcitTypeAnnotation::TypeSlot(slot_name) => {
      let slot_key = format!("slot:{slot_name}");
      if !visiting_aliases.insert(slot_key.clone()) {
        return Some(format!("cyclic type slot `{slot_name}`"));
      }
      let res = match resolve_type_slot(slot_name.as_ref()) {
        Some(resolved) => {
          ref_payload_cycle_violation_inner(resolved.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
        }
        None => strict_open.then(|| format!("unresolved type slot `{slot_name}`")),
      };
      visiting_aliases.remove(&slot_key);
      res
    }

    CalcitTypeAnnotation::Struct(struct_def, args) => {
      check_struct_def_ref_safe(struct_def, args, program_ctx, strict_open, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::StructValue(struct_def) => {
      check_struct_def_ref_safe(struct_def, &[], program_ctx, strict_open, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      check_enum_def_ref_safe(enum_def, args, program_ctx, strict_open, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::EnumValue(enum_def) => {
      check_enum_def_ref_safe(enum_def, &[], program_ctx, strict_open, visited_nominals, visiting_aliases)
    }

    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if matches!(stripped, "Option" | "calcit.core/Option") {
        if args.len() != 1 {
          return strict_open.then(|| "unparameterized `Option` requires an explicit `RefSafe` element type".to_owned());
        }
        return ref_payload_cycle_violation_inner(args[0].as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases);
      }
      if matches!(stripped, "Result" | "calcit.core/Result") {
        if args.len() != 2 {
          return strict_open.then(|| "unparameterized `Result` requires explicit `RefSafe` `:ok` and `:err` types".to_owned());
        }
        return ref_payload_cycle_violation_inner(args[0].as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
          .or_else(|| {
            ref_payload_cycle_violation_inner(args[1].as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
          });
      }
      if matches!(stripped, "FsPath" | "calcit.core/FsPath") && args.is_empty() {
        return None;
      }
      if matches!(
        stripped,
        "JsCallable"
          | "calcit.core/JsCallable"
          | "JsValue"
          | "calcit.core/JsValue"
          | "ReadableByteStream"
          | "calcit.core/ReadableByteStream"
      ) {
        return strict_open.then(|| format!("opaque host handle `{stripped}` cannot be stored in `Ref`"));
      }
      if CalcitTypeAnnotation::open_family_type(stripped).is_some() {
        return strict_open.then(|| format!("open family type `{stripped}` cannot be stored in `Ref`"));
      }
      if let Some(struct_def) = lookup_struct_in_perceus_program(stripped, program_ctx).or_else(|| ty.resolve_to_struct().map(Arc::new))
      {
        return check_struct_def_ref_safe(&struct_def, args, program_ctx, strict_open, visited_nominals, visiting_aliases);
      }
      if let Some(enum_def) = lookup_enum_in_perceus_program(stripped, program_ctx).or_else(|| ty.resolve_to_enum().map(Arc::new)) {
        return check_enum_def_ref_safe(&enum_def, args, program_ctx, strict_open, visited_nominals, visiting_aliases);
      }
      let arc_ty = Arc::new(ty.clone());
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&arc_ty);
      if !Arc::ptr_eq(&expanded, &arc_ty) && expanded.as_ref() != ty {
        let alias_key = format!("alias:{}", ty.to_brief_string());
        if !visiting_aliases.insert(alias_key.clone()) {
          return Some(format!("cyclic type alias `{stripped}`"));
        }
        let res = ref_payload_cycle_violation_inner(expanded.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases);
        visiting_aliases.remove(&alias_key);
        return res;
      }
      if let Some(union_def) = ty.resolve_to_union() {
        let union_key = format!("union:{stripped}");
        if !visited_nominals.insert(union_key) {
          return None;
        }
        return match union_def.checked_members() {
          Ok(members) => members.iter().find_map(|m| {
            ref_payload_cycle_violation_inner(&m.annotation, program_ctx, strict_open, visited_nominals, visiting_aliases)
          }),
          Err(_) => union_def
            .members()
            .iter()
            .find_map(|m| ref_payload_cycle_violation_inner(m.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)),
        };
      }
      strict_open.then(|| format!("non-RefSafe or unresolved type `{}`", ty.to_brief_string()))
    }

    CalcitTypeAnnotation::Ref(_, _) => Some(format!(
      "nested mutable reference `{}` can form reference cycles via `reset!`",
      ty.to_brief_string()
    )),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Macro(_) => Some(format!(
      "callable/closure type `{}` can capture `Ref` and form Landin's Knot reference cycles",
      ty.to_brief_string()
    )),
    CalcitTypeAnnotation::Any => Some("existential `Any` can erase closures or nested `Ref`s and form reference cycles".to_owned()),
    CalcitTypeAnnotation::DynTrait(_) | CalcitTypeAnnotation::Trait(_) | CalcitTypeAnnotation::TraitSet(_) => Some(format!(
      "trait object `{}` can erase closures or nested `Ref`s and form reference cycles",
      ty.to_brief_string()
    )),
    CalcitTypeAnnotation::Dynamic => {
      strict_open.then(|| "untyped `Dynamic` can hold closures or nested `Ref`s and form reference cycles".to_owned())
    }
    CalcitTypeAnnotation::TypeVar(v) => strict_open.then(|| {
      format!(
        "unconstrained type parameter `{}` could be instantiated with `Ref`, `Fn`, `Any`, or `DynTrait`",
        crate::calcit::type_annotation::source_type_variable(v)
      )
    }),
    CalcitTypeAnnotation::Nullable(inner, _) => {
      if strict_open {
        Some(format!("non-RefSafe type `{}`", ty.to_brief_string()))
      } else {
        ref_payload_cycle_violation_inner(inner.as_ref(), program_ctx, strict_open, visited_nominals, visiting_aliases)
      }
    }
    _ => strict_open.then(|| format!("non-RefSafe type `{}`", ty.to_brief_string())),
  }
}

/// Stable identifier for a local binding within a function body.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct PerceusLocal {
  pub idx: u16,
  pub sym: Arc<str>,
}

impl PerceusLocal {
  pub fn new(sym: Arc<str>, idx: u16) -> Self {
    Self { idx, sym }
  }

  pub fn from_param(param: &TypedParam) -> Self {
    Self {
      idx: param.idx,
      sym: param.sym.clone(),
    }
  }
}

/// Unique token linking a [`PerceusExprKind::DropReuse`] site to its matching
/// [`PerceusExprKind::ReuseAlloc`] site.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ReuseToken(pub u32);

/// Nominal allocation layout targeted by an in-place [`PerceusExprKind::ReuseAlloc`].
#[derive(Clone, Debug)]
pub enum ReuseLayout {
  Struct {
    struct_def: Option<Arc<CalcitStructDef>>,
    ty: Arc<CalcitTypeAnnotation>,
  },
  Enum {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    ty: Arc<CalcitTypeAnnotation>,
  },
}

/// Construction payload carried by [`PerceusExprKind::ReuseAlloc`].
#[derive(Clone, Debug)]
pub enum ReuseAllocKind {
  /// In-place update of selected struct fields on the reused slot (when `rc == 1`),
  /// or fresh struct allocation + unchanged-field copy + decrement (when `rc > 1`).
  StructUpdate { updates: Vec<PerceusStructFieldUpdate> },
  /// Full nominal struct reconstruction into the reused slot.
  StructConstruct {
    struct_def: Option<Arc<CalcitStructDef>>,
    fields: Vec<(EdnTag, PerceusExpr)>,
  },
  /// Nominal enum variant reconstruction into the reused slot.
  EnumConstruct {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    payloads: Vec<PerceusExpr>,
  },
}

/// Calling convention ownership for a function parameter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ParamOwnership {
  /// Caller transfers an owned reference (`+1`); callee is responsible for consuming or dropping it.
  #[default]
  Owned,
  /// Caller lends a read-only reference (`+0`) guaranteed live across the call; callee must not drop or reuse it.
  Borrowed,
}

impl ParamOwnership {
  pub fn is_borrowed(self) -> bool {
    matches!(self, Self::Borrowed)
  }

  pub fn is_owned(self) -> bool {
    matches!(self, Self::Owned)
  }
}

/// Returns `true` if `proc` supports a read-only borrowed (`+0`) heap argument
/// at `arg_idx` without consuming or dropping it in Perceus WASM codegen.
pub fn proc_arg_supports_borrow(proc: CalcitProc, arg_idx: usize, arity: usize) -> bool {
  match proc {
    CalcitProc::NativeListCount
    | CalcitProc::NativeListEmpty
    | CalcitProc::NativeStrUtf8ByteCount
    | CalcitProc::NativeStrEmpty
    | CalcitProc::NativeStrCount => arity == 1 && arg_idx == 0,
    CalcitProc::NativeEquals | CalcitProc::Identical | CalcitProc::NativeStrConcat => arity == 2 && arg_idx < 2,
    _ => false,
  }
}

/// Summary statistics collected across a Perceus-lowered [`PerceusProgram`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PerceusStats {
  pub functions_analyzed: usize,
  pub total_dups: usize,
  pub total_drops: usize,
  pub total_reuses: usize,
  pub scalar_elided_ops: usize,
  pub borrowed_params: usize,
}

/// Whole-program Perceus-annotated Typed Core IR.
#[derive(Clone, Debug)]
pub struct PerceusProgram {
  pub modules: BTreeMap<Arc<str>, PerceusModule>,
  pub stats: PerceusStats,
}

/// All Perceus-lowered definitions in one namespace.
#[derive(Clone, Debug)]
pub struct PerceusModule {
  pub namespace: Arc<str>,
  pub defs: BTreeMap<Arc<str>, PerceusDef>,
}

/// One top-level definition in Perceus IR.
#[derive(Clone, Debug)]
pub struct PerceusDef {
  pub ns: Arc<str>,
  pub name: Arc<str>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub effects: TypedEffects,
  pub kind: PerceusDefKind,
}

/// Perceus-lowered trait implementation definition.
#[derive(Clone, Debug)]
pub struct PerceusImplDef {
  pub name: EdnTag,
  pub origin: Option<Arc<CalcitTrait>>,
  pub methods: Vec<(EdnTag, PerceusExpr)>,
}

/// Top-level definition kinds in Perceus IR.
#[derive(Clone, Debug)]
pub enum PerceusDefKind {
  Function(PerceusFn),
  GlobalRef {
    init: Box<PerceusExpr>,
    value_ty: Arc<CalcitTypeAnnotation>,
  },
  StructDef(Arc<CalcitStructDef>),
  EnumDef(Arc<CalcitEnumDef>),
  TraitDef(Arc<CalcitTrait>),
  ImplDef(PerceusImplDef),
  Const(PerceusExpr),
}

/// Typed parameter, `let` binding, capture, or match payload binding with ownership class.
#[derive(Clone, Debug)]
pub struct PerceusParam {
  pub sym: Arc<str>,
  pub idx: u16,
  pub ty: Arc<CalcitTypeAnnotation>,
  pub ownership: RcOwnershipClass,
  pub param_ownership: ParamOwnership,
}

impl PerceusParam {
  pub fn from_typed(param: &TypedParam) -> Self {
    Self {
      sym: param.sym.clone(),
      idx: param.idx,
      ownership: classify_ownership(param.ty.as_ref()),
      param_ownership: ParamOwnership::Owned,
      ty: param.ty.clone(),
    }
  }

  pub fn local(&self) -> PerceusLocal {
    PerceusLocal {
      idx: self.idx,
      sym: self.sym.clone(),
    }
  }
}

/// A Perceus-lowered function or closure body.
#[derive(Clone, Debug)]
pub struct PerceusFn {
  pub params: Vec<PerceusParam>,
  pub rest_param: Option<PerceusParam>,
  pub return_ty: Arc<CalcitTypeAnnotation>,
  pub body: Vec<PerceusExpr>,
  pub export_kind: TypedExportKind,
  pub stats: PerceusStats,
}

/// One field update in a struct update or in-place reuse node.
#[derive(Clone, Debug)]
pub struct PerceusStructFieldUpdate {
  pub field: EdnTag,
  pub field_index: Option<usize>,
  pub value: PerceusExpr,
}

/// Pattern matched by a [`PerceusMatchArm`].
#[derive(Clone, Debug)]
pub enum PerceusMatchPattern {
  Variant {
    tag: EdnTag,
    variant_index: Option<usize>,
    bindings: Vec<PerceusParam>,
  },
  Wildcard,
}

/// One branch of a [`PerceusExprKind::Match`] expression.
#[derive(Clone, Debug)]
pub struct PerceusMatchArm {
  pub pattern: PerceusMatchPattern,
  pub body: PerceusExpr,
}

/// An explicitly typed expression node annotated with ownership class.
#[derive(Clone, Debug)]
pub struct PerceusExpr {
  pub ty: Arc<CalcitTypeAnnotation>,
  pub ownership: RcOwnershipClass,
  pub borrowed: bool,
  pub kind: PerceusExprKind,
}

impl PerceusExpr {
  fn new(ty: Arc<CalcitTypeAnnotation>, kind: PerceusExprKind) -> Self {
    let ownership = match &kind {
      PerceusExprKind::TypeValue(_) => RcOwnershipClass::UnboxedScalar,
      _ => classify_ownership(ty.as_ref()),
    };
    Self {
      ty,
      ownership,
      borrowed: false,
      kind,
    }
  }

  fn with_ownership(ty: Arc<CalcitTypeAnnotation>, ownership: RcOwnershipClass, kind: PerceusExprKind) -> Self {
    Self {
      ty,
      ownership,
      borrowed: false,
      kind,
    }
  }

  pub fn borrowed_local(ty: Arc<CalcitTypeAnnotation>, sym: Arc<str>, idx: u16) -> Self {
    Self {
      ty,
      ownership: RcOwnershipClass::HeapManaged,
      borrowed: true,
      kind: PerceusExprKind::Local { sym, idx },
    }
  }
}

/// Expression forms in Perceus IR, extending Typed Core IR with explicit
/// `Dup`, `Drop`, `DropReuse`, and `ReuseAlloc` instructions.
#[derive(Clone, Debug)]
pub enum PerceusExprKind {
  /// Increment the reference count of a `HeapManaged` local, then evaluate `body`.
  Dup {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    body: Box<PerceusExpr>,
  },
  /// Decrement the reference count of a `HeapManaged` local (freeing at 0), then evaluate `body`.
  Drop {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    body: Box<PerceusExpr>,
  },
  /// Test whether `local` is uniquely owned (`rc == 1`): if so, prepare its
  /// allocation for in-place reuse under `token`; otherwise decrement `rc` and
  /// yield a null token so [`Self::ReuseAlloc`] allocates fresh memory.
  DropReuse {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    token: ReuseToken,
    body: Box<PerceusExpr>,
  },
  /// Construct or update a nominal value using a [`ReuseToken`] produced by [`Self::DropReuse`].
  ReuseAlloc {
    token: ReuseToken,
    layout: ReuseLayout,
    kind: ReuseAllocKind,
  },

  Literal(TypedLiteral),
  Local {
    sym: Arc<str>,
    idx: u16,
  },
  GlobalRef {
    ns: Arc<str>,
    def: Arc<str>,
    def_id: Option<u32>,
  },
  Let {
    binding: PerceusParam,
    init: Box<PerceusExpr>,
    body: Vec<PerceusExpr>,
  },
  If {
    cond: Box<PerceusExpr>,
    then_branch: Box<PerceusExpr>,
    else_branch: Box<PerceusExpr>,
  },
  Recur(Vec<PerceusExpr>),
  CallDirect {
    callee_ns: Arc<str>,
    callee_def: Arc<str>,
    args: Vec<PerceusExpr>,
  },
  CallProc {
    proc: CalcitProc,
    args: Vec<PerceusExpr>,
  },
  CallDynamic {
    callee: Box<PerceusExpr>,
    args: Vec<PerceusExpr>,
  },
  CallMethod {
    receiver: Box<PerceusExpr>,
    method: Arc<str>,
    args: Vec<PerceusExpr>,
  },
  TraitCall {
    trait_def: Option<Arc<CalcitTrait>>,
    trait_ref: Box<PerceusExpr>,
    method: EdnTag,
    receiver: Box<PerceusExpr>,
    args: Vec<PerceusExpr>,
  },
  StructConstruct {
    struct_def: Option<Arc<CalcitStructDef>>,
    fields: Vec<(EdnTag, PerceusExpr)>,
  },
  StructFieldGet {
    target: Box<PerceusExpr>,
    field: EdnTag,
    field_index: Option<usize>,
  },
  StructFieldUpdate {
    target: Box<PerceusExpr>,
    updates: Vec<PerceusStructFieldUpdate>,
  },
  EnumConstruct {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    payloads: Vec<PerceusExpr>,
  },
  Match {
    scrutinee: Box<PerceusExpr>,
    enum_def: Option<Arc<CalcitEnumDef>>,
    arms: Vec<PerceusMatchArm>,
  },
  ListLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<PerceusExpr>,
  },
  MapLiteral {
    key_ty: Arc<CalcitTypeAnnotation>,
    val_ty: Arc<CalcitTypeAnnotation>,
    entries: Vec<(PerceusExpr, PerceusExpr)>,
  },
  SetLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<PerceusExpr>,
  },
  TypeValue(TypedTypeValue),
  DynBox {
    value: Box<PerceusExpr>,
    trait_def: Arc<CalcitTrait>,
  },
  AnyBox {
    value: Box<PerceusExpr>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  AnyDowncast {
    boxed: Box<PerceusExpr>,
    target_ty: Arc<CalcitTypeAnnotation>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  Lambda {
    captures: Vec<PerceusParam>,
    func: Box<PerceusFn>,
  },
  ResetRef {
    target: Box<PerceusExpr>,
    value: Box<PerceusExpr>,
  },
  Do(Vec<PerceusExpr>),
  Opaque(Calcit),
}

// ---------------------------------------------------------------------------
// Whole-program SCC greatest fixed-point `@borrow` parameter inference
// ---------------------------------------------------------------------------

type FnKey = (Arc<str>, Arc<str>);
type BorrowSigMap = HashMap<FnKey, Vec<ParamOwnership>>;

/// Infer read-only `@borrow` parameter ownership across all top-level `Normal`
/// non-variadic functions in `program` via monotone greatest-fixed-point
/// contraction, upholding all four Perceus borrow safety invariants:
///
/// - **Invariant A (no escape / read-only use)**: a borrowed parameter may only
///   appear in `StructFieldGet.target`, `Match.scrutinee`, a `Borrowed` slot of
///   `CallDirect`, a `Borrowed` slot of `Recur`, or a borrow-aware `CallProc`.
/// - **Invariant B (preserve in-place `DropReuse`)**: parameters eligible for
///   in-place `StructFieldUpdate` / `Match` / `Let` / `StructConstruct` reuse
///   stay `Owned` so `rc == 1` zero-allocation reuse is never forfeited.
/// - **Invariant C (`Recur` cross-iteration liveness)**: every `Recur` argument
///   flowing into a `Borrowed` parameter slot must be an unshadowed `Borrowed`
///   parameter of the same enclosing function.
/// - **Invariant D (caller aliasing safety)**: enforced during `CallDirect`
///   lowering by keeping dead caller-owned borrowed arguments alive across the
///   call and dropping them after return, automatically `Dup`ping any aliased
///   `Owned` argument slot.
fn is_concrete_heap_param_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) => false,
    CalcitTypeAnnotation::TypeSlot(slot_name) => resolve_type_slot(slot_name.as_ref())
      .map(|resolved| is_concrete_heap_param_type(resolved.as_ref()))
      .unwrap_or(false),
    _ => classify_ownership(ty).is_heap_managed(),
  }
}

fn infer_borrowed_params(program: &TypedProgram) -> BorrowSigMap {
  let mut candidates: Vec<(FnKey, &TypedFn)> = Vec::new();
  let mut borrow_map: BorrowSigMap = HashMap::new();

  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if let TypedDefKind::Function(typed_fn) = &def.kind
        && matches!(typed_fn.export_kind, TypedExportKind::Normal)
        && typed_fn.rest_param.is_none()
        && !typed_fn.body.is_empty()
      {
        let mut local_counts: HashMap<PerceusLocal, usize> = HashMap::new();
        for p in &typed_fn.params {
          *local_counts.entry(PerceusLocal::from_param(p)).or_insert(0) += 1;
        }
        let reuse_params = collect_reuse_candidate_params(typed_fn);
        let ownerships: Vec<ParamOwnership> = typed_fn
          .params
          .iter()
          .enumerate()
          .map(|(idx, p)| {
            let local = PerceusLocal::from_param(p);
            if is_concrete_heap_param_type(p.ty.as_ref())
              && local_counts.get(&local).copied().unwrap_or(0) == 1
              && !reuse_params.contains(&idx)
            {
              ParamOwnership::Borrowed
            } else {
              ParamOwnership::Owned
            }
          })
          .collect();
        let key = (ns.clone(), name.clone());
        borrow_map.insert(key.clone(), ownerships);
        candidates.push((key, typed_fn));
      }
    }
  }

  // Monotone greatest-fixed-point contraction across the whole call graph (including SCCs).
  loop {
    let mut changed = false;
    for (key, typed_fn) in &candidates {
      let current = borrow_map.get(key).expect("candidate present").clone();
      if !current.iter().any(|o| o.is_borrowed()) {
        continue;
      }
      let demoted = find_demoted_borrowed_params(typed_fn, &current, &borrow_map);
      if !demoted.is_empty() {
        let entry = borrow_map.get_mut(key).expect("candidate present");
        for idx in demoted {
          if entry[idx].is_borrowed() {
            entry[idx] = ParamOwnership::Owned;
            changed = true;
          }
        }
      }
    }
    if !changed {
      break;
    }
  }

  borrow_map
}

/// Invariant B: collect parameter indices of `typed_fn` that are eligible for
/// in-place `DropReuse` (`StructFieldUpdate`, `Match`, `Let`, or `StructConstruct`),
/// so they stay `Owned` and preserve zero-allocation `rc == 1` reuse.
fn collect_reuse_candidate_params(typed_fn: &TypedFn) -> BTreeSet<usize> {
  let mut param_map: HashMap<PerceusLocal, (usize, Arc<CalcitTypeAnnotation>)> = HashMap::new();
  for (i, p) in typed_fn.params.iter().enumerate() {
    if classify_ownership(p.ty.as_ref()).is_heap_managed() {
      param_map.insert(PerceusLocal::from_param(p), (i, p.ty.clone()));
    }
  }
  let mut reuse_indices = BTreeSet::new();
  if param_map.is_empty() {
    return reuse_indices;
  }
  let shadowed = HashSet::new();
  for expr in &typed_fn.body {
    scan_reuse_candidate_params_in_expr(expr, &param_map, &shadowed, &mut reuse_indices);
  }
  reuse_indices
}

fn scan_reuse_candidate_params_in_expr(
  expr: &TypedExpr,
  param_map: &HashMap<PerceusLocal, (usize, Arc<CalcitTypeAnnotation>)>,
  shadowed: &HashSet<PerceusLocal>,
  out: &mut BTreeSet<usize>,
) {
  match &expr.kind {
    TypedExprKind::StructFieldUpdate { target, updates } => {
      if let TypedExprKind::Local { sym, idx } = &target.kind {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if !shadowed.contains(&local)
          && let Some(&(p_idx, _)) = param_map.get(&local)
          && !updates.iter().any(|u| expr_consumes_local(&u.value, &local))
        {
          out.insert(p_idx);
        }
      }
      scan_reuse_candidate_params_in_expr(target, param_map, shadowed, out);
      for u in updates {
        scan_reuse_candidate_params_in_expr(&u.value, param_map, shadowed, out);
      }
    }
    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      if let TypedExprKind::Local { sym, idx } = &scrutinee.kind {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if !shadowed.contains(&local)
          && let Some((p_idx, bound_ty)) = param_map.get(&local)
        {
          let cand = ReuseCandidate {
            local: local.clone(),
            ty: bound_ty.clone(),
            enum_def: enum_def
              .clone()
              .or_else(|| scrutinee.ty.resolve_to_enum().map(Arc::new))
              .or_else(|| bound_ty.resolve_to_enum().map(Arc::new)),
            struct_def: scrutinee
              .ty
              .resolve_to_struct()
              .or_else(|| bound_ty.resolve_to_struct())
              .map(Arc::new),
          };
          let any_arm_reuses = arms.iter().any(|arm| {
            let arm_shadows = match &arm.pattern {
              TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == local),
              TypedMatchPattern::Wildcard => false,
            };
            !arm_shadows && tail_can_reuse_candidate(&arm.body, &cand)
          });
          if any_arm_reuses {
            out.insert(*p_idx);
          }
        }
      }
      scan_reuse_candidate_params_in_expr(scrutinee, param_map, shadowed, out);
      for arm in arms {
        let mut arm_shadowed = shadowed.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_shadowed.insert(PerceusLocal::from_param(b));
          }
        }
        scan_reuse_candidate_params_in_expr(&arm.body, param_map, &arm_shadowed, out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      if let Some((tail, pre_tail)) = body.split_last() {
        let binding_local = PerceusLocal::from_param(binding);
        for (local, (p_idx, bound_ty)) in param_map {
          if !shadowed.contains(local)
            && *local != binding_local
            && expr_mentions_local(init, local)
            && !expr_consumes_local(init, local)
            && !pre_tail.iter().any(|e| expr_consumes_local(e, local))
          {
            let struct_def = bound_ty.resolve_to_struct().map(Arc::new);
            if struct_def.is_some() && tail_constructs_same_struct(tail, local, struct_def.as_ref(), bound_ty) {
              out.insert(*p_idx);
            }
          }
        }
      }
      scan_reuse_candidate_params_in_expr(init, param_map, shadowed, out);
      let mut inner_shadowed = shadowed.clone();
      inner_shadowed.insert(PerceusLocal::from_param(binding));
      for e in body {
        scan_reuse_candidate_params_in_expr(e, param_map, &inner_shadowed, out);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      for (local, (p_idx, bound_ty)) in param_map {
        if !shadowed.contains(local)
          && fields.iter().any(|(_, v)| expr_mentions_local(v, local))
          && !fields.iter().any(|(_, v)| expr_consumes_local(v, local))
        {
          let p_struct_def = bound_ty.resolve_to_struct().map(Arc::new);
          if p_struct_def.is_some() && same_nominal_struct(p_struct_def.as_ref(), bound_ty, struct_def.as_ref(), &expr.ty) {
            out.insert(*p_idx);
          }
        }
      }
      for (_, v) in fields {
        scan_reuse_candidate_params_in_expr(v, param_map, shadowed, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scan_reuse_candidate_params_in_expr(cond, param_map, shadowed, out);
      scan_reuse_candidate_params_in_expr(then_branch, param_map, shadowed, out);
      scan_reuse_candidate_params_in_expr(else_branch, param_map, shadowed, out);
    }
    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::TupleLiteral { elements: args }
    | TypedExprKind::SetLiteral { elements: args, .. } => {
      for a in args {
        scan_reuse_candidate_params_in_expr(a, param_map, shadowed, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      scan_reuse_candidate_params_in_expr(callee, param_map, shadowed, out);
      for a in args {
        scan_reuse_candidate_params_in_expr(a, param_map, shadowed, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      scan_reuse_candidate_params_in_expr(receiver, param_map, shadowed, out);
      for a in args {
        scan_reuse_candidate_params_in_expr(a, param_map, shadowed, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      scan_reuse_candidate_params_in_expr(trait_ref, param_map, shadowed, out);
      scan_reuse_candidate_params_in_expr(receiver, param_map, shadowed, out);
      for a in args {
        scan_reuse_candidate_params_in_expr(a, param_map, shadowed, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => scan_reuse_candidate_params_in_expr(target, param_map, shadowed, out),
    TypedExprKind::TupleNth { tuple, .. } => scan_reuse_candidate_params_in_expr(tuple, param_map, shadowed, out),
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scan_reuse_candidate_params_in_expr(k, param_map, shadowed, out);
        scan_reuse_candidate_params_in_expr(v, param_map, shadowed, out);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      scan_reuse_candidate_params_in_expr(value, param_map, shadowed, out);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => scan_reuse_candidate_params_in_expr(boxed, param_map, shadowed, out),
    TypedExprKind::ResetRef { target, value } => {
      scan_reuse_candidate_params_in_expr(target, param_map, shadowed, out);
      scan_reuse_candidate_params_in_expr(value, param_map, shadowed, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| scan_reuse_candidate_params_in_expr(c, param_map, shadowed, out));
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Lambda(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

/// Invariants A & C: find any currently-`Borrowed` parameters of `typed_fn` that
/// must be demoted to `Owned` given the current whole-program `borrow_map`.
fn find_demoted_borrowed_params(
  typed_fn: &TypedFn,
  current_ownership: &[ParamOwnership],
  borrow_map: &BorrowSigMap,
) -> BTreeSet<usize> {
  let mut borrowed_param_idx: HashMap<PerceusLocal, usize> = HashMap::new();
  for (i, p) in typed_fn.params.iter().enumerate() {
    if current_ownership.get(i).is_some_and(|o| o.is_borrowed()) {
      borrowed_param_idx.insert(PerceusLocal::from_param(p), i);
    }
  }
  let mut demoted = BTreeSet::new();
  if borrowed_param_idx.is_empty() {
    return demoted;
  }
  let shadowed = HashSet::new();
  for expr in &typed_fn.body {
    check_borrow_expr_in_fn(expr, current_ownership, &borrowed_param_idx, borrow_map, &shadowed, &mut demoted);
  }
  demoted
}

fn check_borrow_expr_in_fn(
  expr: &TypedExpr,
  current_ownership: &[ParamOwnership],
  borrowed_param_idx: &HashMap<PerceusLocal, usize>,
  borrow_map: &BorrowSigMap,
  shadowed: &HashSet<PerceusLocal>,
  demoted: &mut BTreeSet<usize>,
) {
  let is_active_borrowed_local = |e: &TypedExpr, shad: &HashSet<PerceusLocal>| -> bool {
    if let TypedExprKind::Local { sym, idx } = &e.kind {
      let local = PerceusLocal::new(sym.clone(), *idx);
      !shad.contains(&local) && borrowed_param_idx.contains_key(&local)
    } else {
      false
    }
  };

  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}

    TypedExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if !shadowed.contains(&local)
        && let Some(&p_idx) = borrowed_param_idx.get(&local)
      {
        demoted.insert(p_idx);
      }
    }

    TypedExprKind::StructFieldGet { target, .. } => {
      if !is_active_borrowed_local(target, shadowed) {
        check_borrow_expr_in_fn(target, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::Match { scrutinee, arms, .. } => {
      if !is_active_borrowed_local(scrutinee, shadowed) {
        check_borrow_expr_in_fn(scrutinee, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
      for arm in arms {
        let mut arm_shadowed = shadowed.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_shadowed.insert(PerceusLocal::from_param(b));
          }
        }
        check_borrow_expr_in_fn(&arm.body, current_ownership, borrowed_param_idx, borrow_map, &arm_shadowed, demoted);
      }
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let callee_sig = borrow_map.get(&(callee_ns.clone(), callee_def.clone()));
      for (k, arg) in args.iter().enumerate() {
        let slot_borrowed = callee_sig.is_some_and(|sig| sig.len() == args.len() && sig[k].is_borrowed());
        if slot_borrowed && is_active_borrowed_local(arg, shadowed) {
          continue;
        }
        check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::CallProc { proc, args } => {
      for (k, arg) in args.iter().enumerate() {
        if proc_arg_supports_borrow(*proc, k, args.len()) && is_active_borrowed_local(arg, shadowed) {
          continue;
        }
        check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::Recur(args) => {
      // Invariant C: every `Recur` argument flowing into a `Borrowed` slot must
      // be an unshadowed `Borrowed` parameter of the same function.
      if args.len() != current_ownership.len() {
        for (k, o) in current_ownership.iter().enumerate() {
          if o.is_borrowed() {
            demoted.insert(k);
          }
        }
        for arg in args {
          check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
        }
      } else {
        for (k, arg) in args.iter().enumerate() {
          if current_ownership[k].is_borrowed() {
            if is_active_borrowed_local(arg, shadowed) {
              continue;
            }
            demoted.insert(k);
          }
          check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
        }
      }
    }

    TypedExprKind::Let { binding, init, body } => {
      check_borrow_expr_in_fn(init, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      let mut inner_shadowed = shadowed.clone();
      inner_shadowed.insert(PerceusLocal::from_param(binding));
      for item in body {
        check_borrow_expr_in_fn(item, current_ownership, borrowed_param_idx, borrow_map, &inner_shadowed, demoted);
      }
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      check_borrow_expr_in_fn(cond, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      check_borrow_expr_in_fn(then_branch, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      check_borrow_expr_in_fn(else_branch, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }

    TypedExprKind::Do(args)
    | TypedExprKind::EnumConstruct { payloads: args, .. }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::TupleLiteral { elements: args }
    | TypedExprKind::SetLiteral { elements: args, .. } => {
      for a in args {
        check_borrow_expr_in_fn(a, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::CallDynamic { callee, args } => {
      check_borrow_expr_in_fn(callee, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      for a in args {
        check_borrow_expr_in_fn(a, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::CallMethod { receiver, args, .. } => {
      check_borrow_expr_in_fn(receiver, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      for a in args {
        check_borrow_expr_in_fn(a, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      check_borrow_expr_in_fn(trait_ref, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      check_borrow_expr_in_fn(receiver, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      for a in args {
        check_borrow_expr_in_fn(a, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        check_borrow_expr_in_fn(v, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::StructFieldUpdate { target, updates } => {
      check_borrow_expr_in_fn(target, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      for u in updates {
        check_borrow_expr_in_fn(&u.value, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::TupleNth { tuple, .. } => {
      check_borrow_expr_in_fn(tuple, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }

    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        check_borrow_expr_in_fn(k, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
        check_borrow_expr_in_fn(v, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      check_borrow_expr_in_fn(value, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }

    TypedExprKind::AnyDowncast { boxed, .. } => {
      check_borrow_expr_in_fn(boxed, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }

    TypedExprKind::Lambda(inner) => {
      for (free_local, _) in collect_free_locals_in_fn(inner) {
        if !shadowed.contains(&free_local)
          && let Some(&p_idx) = borrowed_param_idx.get(&free_local)
        {
          demoted.insert(p_idx);
        }
      }
    }

    TypedExprKind::ResetRef { target, value } => {
      check_borrow_expr_in_fn(target, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      check_borrow_expr_in_fn(value, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }

    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| {
        check_borrow_expr_in_fn(c, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      });
    }
  }
}

// ---------------------------------------------------------------------------
// Lowering pass: TypedProgram -> PerceusProgram
// ---------------------------------------------------------------------------

/// Lower an entire [`TypedProgram`] into a [`PerceusProgram`] with exact
/// `Dup`/`Drop` insertion, `@borrow` parameter inference, and in-place reuse tokens.
pub fn lower_perceus_program(program: &TypedProgram) -> PerceusProgram {
  let mut static_type_defs: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if matches!(
        def.kind,
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_)
      ) {
        static_type_defs.insert((ns.clone(), name.clone()));
      }
    }
  }

  let fn_borrow_sigs = infer_borrowed_params(program);

  let mut modules = BTreeMap::new();
  let mut total_stats = PerceusStats::default();

  for (ns, module) in &program.modules {
    let lowered_module = lower_perceus_module(module, &static_type_defs, &fn_borrow_sigs, &mut total_stats);
    modules.insert(ns.clone(), lowered_module);
  }

  PerceusProgram {
    modules,
    stats: total_stats,
  }
}

fn lower_perceus_module(
  module: &TypedModule,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusModule {
  let mut defs = BTreeMap::new();
  for (name, def) in &module.defs {
    let lowered = lower_perceus_def(def, static_type_defs, fn_borrow_sigs, total_stats);
    defs.insert(name.clone(), lowered);
  }
  PerceusModule {
    namespace: module.namespace.clone(),
    defs,
  }
}

fn is_compile_time_macro_def(def: &TypedDef, expr: &TypedExpr) -> bool {
  if matches!(def.schema.as_ref(), CalcitTypeAnnotation::Macro(_)) {
    return true;
  }
  matches!(
    &expr.kind,
    TypedExprKind::CallDynamic { callee, .. }
      if matches!(&callee.kind, TypedExprKind::Opaque(Calcit::Syntax(crate::calcit::CalcitSyntax::Defmacro, _)))
  )
}

fn lower_perceus_def(
  def: &TypedDef,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusDef {
  let kind = match &def.kind {
    TypedDefKind::Function(typed_fn) => {
      let param_ownerships = fn_borrow_sigs
        .get(&(def.ns.clone(), def.name.clone()))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
      let perceus_fn = lower_perceus_fn_with_defs(typed_fn, &[], static_type_defs, fn_borrow_sigs, param_ownerships);
      merge_stats(total_stats, &perceus_fn.stats);
      PerceusDefKind::Function(perceus_fn)
    }
    TypedDefKind::GlobalRef { init, value_ty } => {
      let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
      let live_out = LiveSet::new();
      let (lowered_init, _) = ctx.lower_expr(init, &live_out, None);
      merge_stats(total_stats, &ctx.stats);
      PerceusDefKind::GlobalRef {
        init: Box::new(lowered_init),
        value_ty: value_ty.clone(),
      }
    }
    TypedDefKind::StructDef(s) => PerceusDefKind::StructDef(s.clone()),
    TypedDefKind::EnumDef(e) => PerceusDefKind::EnumDef(e.clone()),
    TypedDefKind::TraitDef(t) => PerceusDefKind::TraitDef(t.clone()),
    TypedDefKind::ImplDef(impl_def) => {
      let lowered_impl = lower_perceus_impl(impl_def, static_type_defs, fn_borrow_sigs, total_stats);
      PerceusDefKind::ImplDef(lowered_impl)
    }
    TypedDefKind::Const(expr) => {
      if is_compile_time_macro_def(def, expr) {
        PerceusDefKind::Const(PerceusExpr::with_ownership(
          def.schema.clone(),
          RcOwnershipClass::UnboxedScalar,
          PerceusExprKind::Opaque(Calcit::Nil),
        ))
      } else {
        let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
        let live_out = LiveSet::new();
        let (lowered_expr, _) = ctx.lower_expr(expr, &live_out, None);
        merge_stats(total_stats, &ctx.stats);
        PerceusDefKind::Const(lowered_expr)
      }
    }
  };

  PerceusDef {
    ns: def.ns.clone(),
    name: def.name.clone(),
    schema: def.schema.clone(),
    effects: def.effects,
    kind,
  }
}

fn lower_perceus_impl(
  impl_def: &TypedImplDef,
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  total_stats: &mut PerceusStats,
) -> PerceusImplDef {
  let mut methods = Vec::with_capacity(impl_def.methods.len());
  for (tag, expr) in &impl_def.methods {
    let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, &[]);
    let live_out = LiveSet::new();
    let (lowered, _) = ctx.lower_expr(expr, &live_out, None);
    merge_stats(total_stats, &ctx.stats);
    methods.push((tag.clone(), lowered));
  }
  PerceusImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

/// Lower a single [`TypedFn`] (with optional captured outer locals) into [`PerceusFn`].
pub fn lower_perceus_fn(typed_fn: &TypedFn, captures: &[PerceusParam]) -> PerceusFn {
  let empty_defs = HashSet::new();
  let empty_sigs = BorrowSigMap::new();
  lower_perceus_fn_with_defs(typed_fn, captures, &empty_defs, &empty_sigs, &[])
}

fn lower_perceus_fn_with_defs(
  typed_fn: &TypedFn,
  captures: &[PerceusParam],
  static_type_defs: &HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &BorrowSigMap,
  param_ownerships: &[ParamOwnership],
) -> PerceusFn {
  let mut ctx = FnLowerCtx::new(static_type_defs, fn_borrow_sigs, param_ownerships);
  ctx.stats.functions_analyzed = 1;

  let mut params: Vec<PerceusParam> = typed_fn.params.iter().map(PerceusParam::from_typed).collect();
  for (i, param) in params.iter_mut().enumerate() {
    if param_ownerships.get(i).is_some_and(|o| o.is_borrowed()) && param.ownership.is_heap_managed() {
      param.param_ownership = ParamOwnership::Borrowed;
      ctx.borrowed_params.insert(param.local());
      ctx.stats.borrowed_params += 1;
    }
  }
  let rest_param = typed_fn.rest_param.as_ref().map(PerceusParam::from_typed);

  for param in params.iter().chain(rest_param.iter()).chain(captures.iter()) {
    ctx.record_local_type(&param.local(), &param.ty);
  }

  let live_out = LiveSet::new();
  let (mut body, live_body) = ctx.lower_sequence(&typed_fn.body, &live_out, None);

  // Drop any unused owned heap-managed parameters (or captures) at function entry.
  // Borrowed parameters are owned by the caller and must never be dropped by the callee.
  // For imports with empty body, no drops are inserted.
  if !body.is_empty() {
    let mut entry_drops: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = Vec::new();
    for param in params.iter().chain(rest_param.iter()).chain(captures.iter()) {
      if param.param_ownership.is_borrowed() {
        continue;
      }
      let local = param.local();
      if !live_body.contains(&local) {
        if param.ownership.is_heap_managed() {
          entry_drops.push((local, param.ty.clone()));
        } else {
          ctx.stats.scalar_elided_ops += 1;
        }
      }
    }
    if !entry_drops.is_empty() {
      entry_drops.sort_by(|a, b| a.0.cmp(&b.0));
      body = wrap_sequence_with_drops(body, &entry_drops, &mut ctx.stats);
    }
  }

  PerceusFn {
    params,
    rest_param,
    return_ty: typed_fn.return_ty.clone(),
    body,
    export_kind: typed_fn.export_kind.clone(),
    stats: ctx.stats,
  }
}

fn merge_stats(dst: &mut PerceusStats, src: &PerceusStats) {
  dst.functions_analyzed += src.functions_analyzed;
  dst.total_dups += src.total_dups;
  dst.total_drops += src.total_drops;
  dst.total_reuses += src.total_reuses;
  dst.scalar_elided_ops += src.scalar_elided_ops;
  dst.borrowed_params += src.borrowed_params;
}

/// Deterministic set of live locals (both scalar and heap-managed, so scalar
/// elision statistics can be tracked accurately alongside heap ownership).
type LiveSet = BTreeSet<PerceusLocal>;

/// Candidate local allocation available for in-place reuse on a `Match` arm's
/// return path.
#[derive(Clone, Debug)]
struct ReuseCandidate {
  local: PerceusLocal,
  ty: Arc<CalcitTypeAnnotation>,
  enum_def: Option<Arc<CalcitEnumDef>>,
  struct_def: Option<Arc<CalcitStructDef>>,
}

struct FnLowerCtx<'a> {
  static_type_defs: &'a HashSet<(Arc<str>, Arc<str>)>,
  fn_borrow_sigs: &'a BorrowSigMap,
  current_fn_param_ownerships: &'a [ParamOwnership],
  borrowed_params: HashSet<PerceusLocal>,
  local_types: HashMap<PerceusLocal, Arc<CalcitTypeAnnotation>>,
  next_token_id: u32,
  next_temp_idx: u16,
  stats: PerceusStats,
}

impl<'a> FnLowerCtx<'a> {
  fn new(
    static_type_defs: &'a HashSet<(Arc<str>, Arc<str>)>,
    fn_borrow_sigs: &'a BorrowSigMap,
    current_fn_param_ownerships: &'a [ParamOwnership],
  ) -> Self {
    Self {
      static_type_defs,
      fn_borrow_sigs,
      current_fn_param_ownerships,
      borrowed_params: HashSet::new(),
      local_types: HashMap::new(),
      next_token_id: 0,
      // Start synthetic temps at a high u16 range to avoid colliding with real interned CalcitLocal indices.
      next_temp_idx: 0xF000,
      stats: PerceusStats::default(),
    }
  }

  fn alloc_reuse_token(&mut self) -> ReuseToken {
    let id = self.next_token_id;
    self.next_token_id += 1;
    ReuseToken(id)
  }

  fn alloc_temp_param(&mut self, prefix: &str, ty: Arc<CalcitTypeAnnotation>) -> PerceusParam {
    let idx = self.next_temp_idx;
    self.next_temp_idx = self.next_temp_idx.wrapping_add(1);
    let sym: Arc<str> = Arc::from(format!("__perceus_{prefix}_{idx}"));
    let param = PerceusParam {
      sym,
      idx,
      ownership: classify_ownership(ty.as_ref()),
      param_ownership: ParamOwnership::Owned,
      ty,
    };
    self.record_local_type(&param.local(), &param.ty);
    param
  }

  fn record_local_type(&mut self, local: &PerceusLocal, ty: &Arc<CalcitTypeAnnotation>) {
    self.local_types.insert(local.clone(), ty.clone());
  }

  fn resolve_local_binding(
    &mut self,
    sym: &Arc<str>,
    idx: u16,
    fallback_ty: &Arc<CalcitTypeAnnotation>,
  ) -> (PerceusLocal, Arc<CalcitTypeAnnotation>, RcOwnershipClass) {
    let local = PerceusLocal::new(sym.clone(), idx);
    let bound_ty = self.local_types.entry(local.clone()).or_insert_with(|| fallback_ty.clone()).clone();
    let ownership = classify_ownership(bound_ty.as_ref());
    (local, bound_ty, ownership)
  }

  fn local_type(&self, local: &PerceusLocal) -> Arc<CalcitTypeAnnotation> {
    self
      .local_types
      .get(local)
      .cloned()
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic))
  }

  fn is_heap_local(&self, local: &PerceusLocal) -> bool {
    self
      .local_types
      .get(local)
      .is_none_or(|ty| classify_ownership(ty.as_ref()).is_heap_managed())
  }

  /// Lower a sequence of expressions `[e_0, ..., e_{n-1}]` from right to left.
  /// Non-final expressions producing a `HeapManaged` value are explicitly bound
  /// and dropped so intermediate heap results are never leaked.
  fn lower_sequence(&mut self, exprs: &[TypedExpr], live_out: &LiveSet, reuse: Option<&ReuseCandidate>) -> (Vec<PerceusExpr>, LiveSet) {
    if exprs.is_empty() {
      return (Vec::new(), live_out.clone());
    }

    let last_idx = exprs.len() - 1;
    let mut current_live = live_out.clone();
    let mut lowered_rev: Vec<PerceusExpr> = Vec::with_capacity(exprs.len());

    // Lower the tail expression first (it receives `reuse`).
    let (tail_expr, tail_live) = self.lower_expr(&exprs[last_idx], &current_live, reuse);
    current_live = tail_live;
    lowered_rev.push(tail_expr);

    // Lower preceding side-effect expressions right-to-left.
    for expr in exprs[..last_idx].iter().rev() {
      let (lowered, next_live) = self.lower_expr(expr, &current_live, None);
      if lowered.ownership.is_heap_managed() {
        // Bind and immediately drop the discarded heap result, nesting the
        // remaining expressions inside the `Let` body.
        let discard_ty = if classify_ownership(lowered.ty.as_ref()).is_heap_managed() {
          lowered.ty.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Dynamic)
        };
        let discard_param = self.alloc_temp_param("discard", discard_ty);
        let discard_local = discard_param.local();
        let discard_ty = discard_param.ty.clone();
        lowered_rev.reverse();
        let rest_body = wrap_sequence_with_drops(lowered_rev, &[(discard_local, discard_ty)], &mut self.stats);
        let (tail_ty, tail_own) = rest_body
          .last()
          .map(|e| (e.ty.clone(), e.ownership))
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar));
        let wrapped = PerceusExpr::with_ownership(
          tail_ty,
          tail_own,
          PerceusExprKind::Let {
            binding: discard_param,
            init: Box::new(lowered),
            body: rest_body,
          },
        );
        lowered_rev = vec![wrapped];
      } else {
        lowered_rev.push(lowered);
      }
      current_live = next_live;
    }

    lowered_rev.reverse();
    (lowered_rev, current_live)
  }

  fn lower_expr(&mut self, expr: &TypedExpr, live_out: &LiveSet, reuse: Option<&ReuseCandidate>) -> (PerceusExpr, LiveSet) {
    match &expr.kind {
      TypedExprKind::Literal(lit) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Literal(lit.clone())),
        live_out.clone(),
      ),

      TypedExprKind::GlobalRef { ns, def, def_id } => {
        let ownership = if self.static_type_defs.contains(&(ns.clone(), def.clone())) {
          RcOwnershipClass::UnboxedScalar
        } else {
          classify_ownership(expr.ty.as_ref())
        };
        (
          PerceusExpr::with_ownership(
            expr.ty.clone(),
            ownership,
            PerceusExprKind::GlobalRef {
              ns: ns.clone(),
              def: def.clone(),
              def_id: *def_id,
            },
          ),
          live_out.clone(),
        )
      }

      TypedExprKind::TypeValue(tv) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::TypeValue(tv.clone())),
        live_out.clone(),
      ),

      TypedExprKind::Opaque(raw) => (
        PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Opaque(raw.clone())),
        live_out.clone(),
      ),

      TypedExprKind::Local { sym, idx } => {
        let (local, bound_ty, ownership) = self.resolve_local_binding(sym, *idx, &expr.ty);
        let base = PerceusExpr::with_ownership(
          expr.ty.clone(),
          ownership,
          PerceusExprKind::Local {
            sym: sym.clone(),
            idx: *idx,
          },
        );
        let mut live_in = live_out.clone();
        let still_live_after = live_out.contains(&local);
        live_in.insert(local.clone());

        if still_live_after {
          if ownership.is_heap_managed() {
            self.stats.total_dups += 1;
            let dupped = PerceusExpr::with_ownership(
              expr.ty.clone(),
              RcOwnershipClass::HeapManaged,
              PerceusExprKind::Dup {
                local,
                ty: bound_ty,
                body: Box::new(base),
              },
            );
            (dupped, live_in)
          } else {
            self.stats.scalar_elided_ops += 1;
            (base, live_in)
          }
        } else {
          (base, live_in)
        }
      }

      TypedExprKind::Let { binding, init, body } => {
        // Seed a `ReuseCandidate` before binding `binding_local` if `reuse` is empty and `init`
        // borrows a last-use nominal `Struct` local that is reconstructed in tail position of `body`.
        let p_binding = PerceusParam::from_typed(binding);
        let binding_local = p_binding.local();
        let seeded_reuse = if reuse.is_none() {
          self.find_let_struct_reuse_candidate(init, body, &binding_local, live_out)
        } else {
          None
        };

        let prev_type = self.local_types.insert(binding_local.clone(), binding.ty.clone());
        let shadowed_borrowed = self.borrowed_params.remove(&binding_local);

        // Handle shadowing: if an outer local with the same id is live after this `Let`,
        // hide it from `body` and restore it into `live_after_init`.
        let shadowed_outer = live_out.contains(&binding_local);
        let mut body_live_out = live_out.clone();
        if shadowed_outer {
          body_live_out.remove(&binding_local);
        }

        // Only forward `reuse` into `body` if `binding` does not shadow the reuse local.
        let body_reuse = reuse.filter(|cand| cand.local != binding_local).or(seeded_reuse.as_ref());
        let (mut lowered_body, mut live_body) = self.lower_sequence(body, &body_live_out, body_reuse);
        if lowered_body.is_empty() {
          lowered_body.push(PerceusExpr::new(
            Arc::new(CalcitTypeAnnotation::Unit),
            PerceusExprKind::Literal(TypedLiteral::Unit),
          ));
        }

        // If the binding is never used in `body`, drop it immediately (if heap-managed).
        if !live_body.contains(&binding_local) {
          if p_binding.ownership.is_heap_managed() {
            lowered_body = wrap_sequence_with_drops(lowered_body, &[(binding_local.clone(), binding.ty.clone())], &mut self.stats);
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }

        // Restore outer scope type, borrowed flag, and liveness for `init`.
        live_body.remove(&binding_local);
        if shadowed_outer {
          live_body.insert(binding_local.clone());
        }
        if shadowed_borrowed {
          self.borrowed_params.insert(binding_local.clone());
        }
        if let Some(old_ty) = prev_type {
          self.local_types.insert(binding_local, old_ty);
        } else {
          self.local_types.remove(&binding_local);
        }

        let (lowered_init, live_in) = self.lower_expr(init, &live_body, None);
        let tail_own = lowered_body
          .last()
          .map(|e| e.ownership)
          .unwrap_or_else(|| classify_ownership(expr.ty.as_ref()));
        let node = PerceusExpr::with_ownership(
          expr.ty.clone(),
          tail_own,
          PerceusExprKind::Let {
            binding: p_binding,
            init: Box::new(lowered_init),
            body: lowered_body,
          },
        );
        (node, live_in)
      }

      TypedExprKind::Do(items) => {
        let (lowered_items, live_in) = self.lower_sequence(items, live_out, reuse);
        let tail_own = lowered_items.last().map(|e| e.ownership).unwrap_or(RcOwnershipClass::UnboxedScalar);
        (
          PerceusExpr::with_ownership(expr.ty.clone(), tail_own, PerceusExprKind::Do(lowered_items)),
          live_in,
        )
      }

      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let (mut then_p, live_then) = self.lower_expr(then_branch, live_out, reuse);
        let (mut else_p, live_else) = self.lower_expr(else_branch, live_out, reuse);

        let mut live_branches: LiveSet = live_then.union(&live_else).cloned().collect();

        // Balance ownership across asymmetric branches: drop heap locals live in one branch
        // at entry to the other branch where they are dead.
        let mut drops_for_else = Vec::new();
        for local in live_then.difference(&live_else) {
          if self.is_heap_local(local) {
            drops_for_else.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !drops_for_else.is_empty() {
          else_p = wrap_expr_with_drops(else_p, &drops_for_else, &mut self.stats);
        }

        let mut drops_for_then = Vec::new();
        for local in live_else.difference(&live_then) {
          if self.is_heap_local(local) {
            drops_for_then.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !drops_for_then.is_empty() {
          then_p = wrap_expr_with_drops(then_p, &drops_for_then, &mut self.stats);
        }

        // Preserve any outer live variables across `cond`.
        live_branches.extend(live_then.iter().cloned());
        live_branches.extend(live_else.iter().cloned());

        let (cond_p, live_in) = self.lower_expr(cond, &live_branches, None);
        let node = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::If {
            cond: Box::new(cond_p),
            then_branch: Box::new(then_p),
            else_branch: Box::new(else_p),
          },
        );
        (node, live_in)
      }

      TypedExprKind::Recur(args) => {
        // `Recur` diverges to the enclosing function header; nothing after `Recur` is live.
        let mut current_live = LiveSet::new();
        let mut lowered_rev = Vec::with_capacity(args.len());
        let has_matching_ownerships = self.current_fn_param_ownerships.len() == args.len();
        for (i, arg) in args.iter().enumerate().rev() {
          if has_matching_ownerships
            && self.current_fn_param_ownerships[i].is_borrowed()
            && let TypedExprKind::Local { sym, idx } = &arg.kind
          {
            let local = PerceusLocal::new(sym.clone(), *idx);
            if self.borrowed_params.contains(&local) {
              lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
              continue;
            }
          }
          let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
          current_live = next_live;
          lowered_rev.push(lowered);
        }
        lowered_rev.reverse();
        (PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Recur(lowered_rev)), current_live)
      }

      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if let Some(callee_sig) = self.fn_borrow_sigs.get(&(callee_ns.clone(), callee_def.clone()))
          && callee_sig.len() == args.len()
          && callee_sig.iter().any(|o| o.is_borrowed())
        {
          // Invariant D (Ullrich & de Moura §3.2):
          // 1. Hoist any non-`Local` argument passed to a `Borrowed` slot into synthetic
          //    `Let` bindings while preserving left-to-right evaluation order.
          let last_hoist = args
            .iter()
            .enumerate()
            .filter(|(i, arg)| callee_sig[*i].is_borrowed() && !matches!(arg.kind, TypedExprKind::Local { .. }))
            .map(|(i, _)| i)
            .max();
          if let Some(hoist_end) = last_hoist {
            let mut new_args = args.clone();
            let mut hoisted: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(hoist_end + 1);
            for (i, arg) in args[..=hoist_end].iter().enumerate() {
              if matches!(arg.kind, TypedExprKind::Local { .. }) && !callee_sig[i].is_borrowed() {
                continue;
              }
              if matches!(arg.kind, TypedExprKind::Local { .. }) && callee_sig[i].is_borrowed() {
                continue;
              }
              let tmp = self.alloc_temp_param("barg", arg.ty.clone());
              new_args[i] = TypedExpr {
                ty: arg.ty.clone(),
                kind: TypedExprKind::Local {
                  sym: tmp.sym.clone(),
                  idx: tmp.idx,
                },
                location: arg.location.clone(),
              };
              hoisted.push((
                TypedParam {
                  sym: tmp.sym,
                  idx: tmp.idx,
                  ty: tmp.ty,
                },
                arg.clone(),
              ));
            }
            let mut synth = TypedExpr {
              ty: expr.ty.clone(),
              kind: TypedExprKind::CallDirect {
                callee_ns: callee_ns.clone(),
                callee_def: callee_def.clone(),
                args: new_args,
              },
              location: expr.location.clone(),
            };
            for (binding, init) in hoisted.into_iter().rev() {
              synth = TypedExpr {
                ty: expr.ty.clone(),
                kind: TypedExprKind::Let {
                  binding,
                  init: Box::new(init),
                  body: vec![synth],
                },
                location: expr.location.clone(),
              };
            }
            return self.lower_expr(&synth, live_out, None);
          }

          // 2. Collect unique caller-owned dead locals passed to `Borrowed` slots so they
          //    stay live across the call (forcing `Dup` on any aliased `Owned` slot!) and
          //    are dropped immediately after the call returns.
          let mut caller_owned_dead_locals: BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>> = BTreeMap::new();
          let mut live_after_call = live_out.clone();
          for (i, arg) in args.iter().enumerate() {
            if callee_sig[i].is_borrowed()
              && let TypedExprKind::Local { sym, idx } = &arg.kind
            {
              let (local, bound_ty, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
              if own.is_heap_managed() && !self.borrowed_params.contains(&local) {
                if !live_out.contains(&local) {
                  caller_owned_dead_locals.insert(local.clone(), bound_ty);
                }
                live_after_call.insert(local);
              }
            }
          }

          // 3. Lower arguments right-to-left starting from `live_after_call`.
          let mut current_live = live_after_call;
          let mut lowered_rev = Vec::with_capacity(args.len());
          for (i, arg) in args.iter().enumerate().rev() {
            if callee_sig[i].is_borrowed()
              && let TypedExprKind::Local { sym, idx } = &arg.kind
            {
              let (local, _, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
              if own.is_heap_managed() {
                if !self.borrowed_params.contains(&local) {
                  current_live.insert(local);
                }
                lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
                continue;
              }
            }
            let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
            current_live = next_live;
            lowered_rev.push(lowered);
          }
          lowered_rev.reverse();

          let call_node = PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallDirect {
              callee_ns: callee_ns.clone(),
              callee_def: callee_def.clone(),
              args: lowered_rev,
            },
          );

          if caller_owned_dead_locals.is_empty() {
            return (call_node, current_live);
          }

          let tmp = self.alloc_temp_param("call", expr.ty.clone());
          let tmp_local = PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::Local {
              sym: tmp.sym.clone(),
              idx: tmp.idx,
            },
          );
          let drops: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = caller_owned_dead_locals.into_iter().collect();
          let drop_then_return = wrap_expr_with_drops(tmp_local, &drops, &mut self.stats);
          let wrapped = PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::Let {
              binding: tmp,
              init: Box::new(call_node),
              body: vec![drop_then_return],
            },
          );
          return (wrapped, current_live);
        }

        let (lowered_args, live_in) = self.lower_expr_list(args, live_out);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallDirect {
              callee_ns: callee_ns.clone(),
              callee_def: callee_def.clone(),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::CallProc { proc, args } => {
        let mut current_live = live_out.clone();
        let mut lowered_rev = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate().rev() {
          if proc_arg_supports_borrow(*proc, i, args.len())
            && let TypedExprKind::Local { sym, idx } = &arg.kind
          {
            let (local, _, own) = self.resolve_local_binding(sym, *idx, &arg.ty);
            if own.is_heap_managed() && (self.borrowed_params.contains(&local) || current_live.contains(&local)) {
              lowered_rev.push(PerceusExpr::borrowed_local(arg.ty.clone(), sym.clone(), *idx));
              continue;
            }
          }
          let (lowered, next_live) = self.lower_expr(arg, &current_live, None);
          current_live = next_live;
          lowered_rev.push(lowered);
        }
        lowered_rev.reverse();
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallProc {
              proc: *proc,
              args: lowered_rev,
            },
          ),
          current_live,
        )
      }

      TypedExprKind::CallDynamic { callee, args } => {
        let (lowered_args, live_after_callee) = self.lower_expr_list(args, live_out);
        let (lowered_callee, live_in) = self.lower_expr(callee, &live_after_callee, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallDynamic {
              callee: Box::new(lowered_callee),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::CallMethod { receiver, method, args } => {
        let (lowered_args, live_after_recv) = self.lower_expr_list(args, live_out);
        let (lowered_recv, live_in) = self.lower_expr(receiver, &live_after_recv, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::CallMethod {
              receiver: Box::new(lowered_recv),
              method: method.clone(),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let (lowered_args, live_after_recv) = self.lower_expr_list(args, live_out);
        let (lowered_recv, live_after_trait) = self.lower_expr(receiver, &live_after_recv, None);
        let (mut lowered_trait, live_in) = self.lower_expr(trait_ref, &live_after_trait, None);
        if matches!(
          lowered_trait.kind,
          PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_)
        ) {
          lowered_trait.ownership = RcOwnershipClass::UnboxedScalar;
        }
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::TraitCall {
              trait_def: trait_def.clone(),
              trait_ref: Box::new(lowered_trait),
              method: method.clone(),
              receiver: Box::new(lowered_recv),
              args: lowered_args,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::StructConstruct { struct_def, fields } => {
        let chosen_cand = reuse
          .filter(|cand| {
            !live_out.contains(&cand.local)
              && same_nominal_struct(cand.struct_def.as_ref(), &cand.ty, struct_def.as_ref(), &expr.ty)
              && !fields.iter().any(|(_, v)| expr_consumes_local(v, &cand.local))
          })
          .cloned()
          .or_else(|| self.find_fields_struct_reuse_candidate(fields, struct_def.as_ref(), &expr.ty, live_out));

        if let Some(cand) = chosen_cand {
          let any_field_borrows_cand = fields.iter().any(|(_, v)| expr_mentions_local(v, &cand.local));
          if !any_field_borrows_cand {
            let mut current_live = live_out.clone();
            let mut lowered_fields_rev = Vec::with_capacity(fields.len());
            for (tag, val) in fields.iter().rev() {
              let (lowered_val, next_live) = self.lower_expr(val, &current_live, None);
              current_live = next_live;
              lowered_fields_rev.push((tag.clone(), lowered_val));
            }
            lowered_fields_rev.reverse();

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            current_live.insert(cand.local.clone());
            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Struct {
                  struct_def: struct_def.clone(),
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::StructConstruct {
                  struct_def: struct_def.clone(),
                  fields: lowered_fields_rev,
                },
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: cand.local,
                ty: cand.ty,
                token,
                body: Box::new(alloc),
              },
            );
            (wrapped, current_live)
          } else {
            // Hoist field evaluations into temporary `Let` bindings before `DropReuse(cand.local)`
            // so `cand.local` is borrowed while alive and then reused in-place with zero extra Dups.
            let mut temp_params: Vec<(PerceusParam, &TypedExpr)> = Vec::with_capacity(fields.len());
            let mut reuse_fields: Vec<(EdnTag, PerceusExpr)> = Vec::with_capacity(fields.len());
            for (tag, val) in fields {
              let tmp = self.alloc_temp_param("fld", val.ty.clone());
              reuse_fields.push((
                tag.clone(),
                PerceusExpr::new(
                  val.ty.clone(),
                  PerceusExprKind::Local {
                    sym: tmp.sym.clone(),
                    idx: tmp.idx,
                  },
                ),
              ));
              temp_params.push((tmp, val));
            }

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Struct {
                  struct_def: struct_def.clone(),
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::StructConstruct {
                  struct_def: struct_def.clone(),
                  fields: reuse_fields,
                },
              },
            );
            let mut current_expr = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: cand.local.clone(),
                ty: cand.ty,
                token,
                body: Box::new(alloc),
              },
            );

            let mut current_live = live_out.clone();
            current_live.insert(cand.local);
            for (tmp, _) in &temp_params {
              current_live.insert(tmp.local());
            }

            for (tmp, val) in temp_params.into_iter().rev() {
              let tmp_local = tmp.local();
              current_live.remove(&tmp_local);
              let (init_p, live_before_init) = self.lower_expr(val, &current_live, None);
              current_live = live_before_init;
              current_expr = PerceusExpr::new(
                expr.ty.clone(),
                PerceusExprKind::Let {
                  binding: tmp,
                  init: Box::new(init_p),
                  body: vec![current_expr],
                },
              );
            }

            (current_expr, current_live)
          }
        } else {
          let mut current_live = live_out.clone();
          let mut lowered_fields_rev = Vec::with_capacity(fields.len());
          for (tag, val) in fields.iter().rev() {
            let (lowered_val, next_live) = self.lower_expr(val, &current_live, None);
            current_live = next_live;
            lowered_fields_rev.push((tag.clone(), lowered_val));
          }
          lowered_fields_rev.reverse();
          (
            PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::StructConstruct {
                struct_def: struct_def.clone(),
                fields: lowered_fields_rev,
              },
            ),
            current_live,
          )
        }
      }

      TypedExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        // Borrowing optimization: when reading a field from a `HeapManaged` local,
        // borrow the local (zero `Dup`!). If the local is dead after this read,
        // bind the projected field and explicitly `Drop` the local afterward.
        if let TypedExprKind::Local { sym, idx } = &target.kind {
          let (target_local, bound_ty, target_own) = self.resolve_local_binding(sym, *idx, &target.ty);
          if target_own.is_heap_managed() {
            let get_expr = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::StructFieldGet {
                target: Box::new(PerceusExpr::borrowed_local(target.ty.clone(), sym.clone(), *idx)),
                field: field.clone(),
                field_index: *field_index,
              },
            );

            if self.borrowed_params.contains(&target_local) {
              return (get_expr, live_out.clone());
            }

            let mut live_in = live_out.clone();
            let still_live_after = live_out.contains(&target_local);
            live_in.insert(target_local.clone());

            if still_live_after {
              return (get_expr, live_in);
            }
            let tmp = self.alloc_temp_param("field", expr.ty.clone());
            let tmp_local = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Local {
                sym: tmp.sym.clone(),
                idx: tmp.idx,
              },
            );
            self.stats.total_drops += 1;
            let drop_then_return = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Drop {
                local: target_local,
                ty: bound_ty,
                body: Box::new(tmp_local),
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::Let {
                binding: tmp,
                init: Box::new(get_expr),
                body: vec![drop_then_return],
              },
            );
            return (wrapped, live_in);
          }
        }
        let (lowered_target, live_in) = self.lower_expr(target, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::StructFieldGet {
              target: Box::new(lowered_target),
              field: field.clone(),
              field_index: *field_index,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::StructFieldUpdate { target, updates } => self.lower_struct_field_update(expr, target, updates, live_out),

      TypedExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let can_reuse = reuse.filter(|cand| {
          !live_out.contains(&cand.local)
            && same_nominal_enum(cand.enum_def.as_ref(), &cand.ty, enum_def.as_ref(), &expr.ty)
            && !payloads.iter().any(|p| expr_consumes_local(p, &cand.local))
        });

        if let Some(cand) = can_reuse {
          let any_payload_borrows_cand = payloads.iter().any(|p| expr_mentions_local(p, &cand.local));
          if !any_payload_borrows_cand {
            let (lowered_payloads, mut live_in) = self.lower_expr_list(payloads, live_out);
            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            live_in.insert(cand.local.clone());
            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Enum {
                  enum_def: enum_def.clone(),
                  variant: variant.clone(),
                  variant_index: *variant_index,
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::EnumConstruct {
                  enum_def: enum_def.clone(),
                  variant: variant.clone(),
                  variant_index: *variant_index,
                  payloads: lowered_payloads,
                },
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: cand.local.clone(),
                ty: cand.ty.clone(),
                token,
                body: Box::new(alloc),
              },
            );
            (wrapped, live_in)
          } else {
            // Hoist payload evaluations into temporary `Let` bindings before `DropReuse(cand.local)`
            // so payloads may borrow `cand.local` while alive without forfeiting in-place reuse.
            let mut temp_params: Vec<(PerceusParam, &TypedExpr)> = Vec::with_capacity(payloads.len());
            let mut reuse_payloads: Vec<PerceusExpr> = Vec::with_capacity(payloads.len());
            for p in payloads {
              let tmp = self.alloc_temp_param("pay", p.ty.clone());
              reuse_payloads.push(PerceusExpr::new(
                p.ty.clone(),
                PerceusExprKind::Local {
                  sym: tmp.sym.clone(),
                  idx: tmp.idx,
                },
              ));
              temp_params.push((tmp, p));
            }

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Enum {
                  enum_def: enum_def.clone(),
                  variant: variant.clone(),
                  variant_index: *variant_index,
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::EnumConstruct {
                  enum_def: enum_def.clone(),
                  variant: variant.clone(),
                  variant_index: *variant_index,
                  payloads: reuse_payloads,
                },
              },
            );
            let mut current_expr = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: cand.local.clone(),
                ty: cand.ty.clone(),
                token,
                body: Box::new(alloc),
              },
            );

            let mut current_live = live_out.clone();
            current_live.insert(cand.local.clone());
            for (tmp, _) in &temp_params {
              current_live.insert(tmp.local());
            }

            for (tmp, p) in temp_params.into_iter().rev() {
              let tmp_local = tmp.local();
              current_live.remove(&tmp_local);
              let (init_p, live_before_init) = self.lower_expr(p, &current_live, None);
              current_live = live_before_init;
              current_expr = PerceusExpr::new(
                expr.ty.clone(),
                PerceusExprKind::Let {
                  binding: tmp,
                  init: Box::new(init_p),
                  body: vec![current_expr],
                },
              );
            }

            (current_expr, current_live)
          }
        } else {
          // If this `EnumConstruct` does not consume `reuse` itself (e.g. `Result :ok (Manifest ...)`
          // inside a `Let` that seeded a `Struct` candidate), forward `reuse` to the final payload
          // when earlier payloads do not consume `cand.local`.
          let tail_reuse = reuse
            .filter(|cand| !payloads.is_empty() && !payloads[..payloads.len() - 1].iter().any(|p| expr_consumes_local(p, &cand.local)));
          let mut current_live = live_out.clone();
          let mut lowered_rev = Vec::with_capacity(payloads.len());
          for (idx, p) in payloads.iter().enumerate().rev() {
            let p_reuse = if idx + 1 == payloads.len() { tail_reuse } else { None };
            let (lowered_p, next_live) = self.lower_expr(p, &current_live, p_reuse);
            current_live = next_live;
            lowered_rev.push(lowered_p);
          }
          lowered_rev.reverse();
          (
            PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::EnumConstruct {
                enum_def: enum_def.clone(),
                variant: variant.clone(),
                variant_index: *variant_index,
                payloads: lowered_rev,
              },
            ),
            current_live,
          )
        }
      }

      TypedExprKind::Match { scrutinee, enum_def, arms } => self.lower_match(expr, scrutinee, enum_def, arms, live_out, reuse),

      TypedExprKind::ListLiteral { elem_ty, elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::ListLiteral {
              elem_ty: elem_ty.clone(),
              elements: lowered_elements,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::TupleLiteral { elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        let expanded_ty = CalcitTypeAnnotation::expand_schema_alias(&expr.ty);
        let kind = if let CalcitTypeAnnotation::Tuple(slots) = expanded_ty.as_ref()
          && let Some(item_ty) = CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        {
          PerceusExprKind::ListLiteral {
            elem_ty: item_ty.clone(),
            elements: lowered_elements,
          }
        } else {
          PerceusExprKind::CallDirect {
            callee_ns: Arc::from(crate::calcit::CORE_NS),
            callee_def: Arc::from("&tuple"),
            args: lowered_elements,
          }
        };
        (PerceusExpr::new(expr.ty.clone(), kind), live_in)
      }

      TypedExprKind::TupleNth { tuple, index } => {
        let (lowered_tuple, live_in) = self.lower_expr(tuple, live_out, None);
        let idx_expr = PerceusExpr::new(
          Arc::new(CalcitTypeAnnotation::Number),
          PerceusExprKind::Literal(TypedLiteral::Number(*index as f64)),
        );
        let expanded_tuple_ty = CalcitTypeAnnotation::expand_schema_alias(&tuple.ty);
        let kind = if let CalcitTypeAnnotation::Tuple(slots) = expanded_tuple_ty.as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
        {
          PerceusExprKind::CallProc {
            proc: crate::calcit::CalcitProc::NativeListNth,
            args: vec![lowered_tuple, idx_expr],
          }
        } else {
          PerceusExprKind::CallDirect {
            callee_ns: Arc::from(crate::calcit::CORE_NS),
            callee_def: Arc::from("&tuple:nth"),
            args: vec![lowered_tuple, idx_expr],
          }
        };
        (PerceusExpr::new(expr.ty.clone(), kind), live_in)
      }

      TypedExprKind::SetLiteral { elem_ty, elements } => {
        let (lowered_elements, live_in) = self.lower_expr_list(elements, live_out);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::SetLiteral {
              elem_ty: elem_ty.clone(),
              elements: lowered_elements,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
        let mut current_live = live_out.clone();
        let mut lowered_rev = Vec::with_capacity(entries.len());
        for (k, v) in entries.iter().rev() {
          let (v_p, live_after_k) = self.lower_expr(v, &current_live, None);
          let (k_p, live_before_k) = self.lower_expr(k, &live_after_k, None);
          current_live = live_before_k;
          lowered_rev.push((k_p, v_p));
        }
        lowered_rev.reverse();
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::MapLiteral {
              key_ty: key_ty.clone(),
              val_ty: val_ty.clone(),
              entries: lowered_rev,
            },
          ),
          current_live,
        )
      }

      TypedExprKind::DynBox { value, trait_def } => {
        let (lowered_val, live_in) = self.lower_expr(value, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::DynBox {
              value: Box::new(lowered_val),
              trait_def: trait_def.clone(),
            },
          ),
          live_in,
        )
      }

      TypedExprKind::AnyBox {
        value,
        type_key,
        type_hash,
      } => {
        let (lowered_val, live_in) = self.lower_expr(value, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::AnyBox {
              value: Box::new(lowered_val),
              type_key: type_key.clone(),
              type_hash: *type_hash,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        type_hash,
      } => {
        let (lowered_boxed, live_in) = self.lower_expr(boxed, live_out, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::AnyDowncast {
              boxed: Box::new(lowered_boxed),
              target_ty: target_ty.clone(),
              type_key: type_key.clone(),
              type_hash: *type_hash,
            },
          ),
          live_in,
        )
      }

      TypedExprKind::Lambda(lambda_fn) => {
        // Compute captured free locals from the enclosing function scope.
        let free_locals = collect_free_locals_in_fn(lambda_fn);
        let mut captures: Vec<PerceusParam> = Vec::with_capacity(free_locals.len());
        let mut dup_captures: Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> = Vec::new();
        let mut live_in = live_out.clone();

        for (local, fallback_ty) in free_locals {
          let ty = self.local_types.get(&local).cloned().unwrap_or(fallback_ty);
          let ownership = classify_ownership(ty.as_ref());
          if live_out.contains(&local) {
            if ownership.is_heap_managed() {
              dup_captures.push((local.clone(), ty.clone()));
            } else {
              self.stats.scalar_elided_ops += 1;
            }
          }
          live_in.insert(local.clone());
          captures.push(PerceusParam {
            sym: local.sym,
            idx: local.idx,
            ty,
            ownership,
            param_ownership: ParamOwnership::Owned,
          });
        }

        let lowered_fn = lower_perceus_fn_with_defs(lambda_fn, &captures, self.static_type_defs, self.fn_borrow_sigs, &[]);
        merge_stats(&mut self.stats, &lowered_fn.stats);

        let mut node = PerceusExpr::new(
          expr.ty.clone(),
          PerceusExprKind::Lambda {
            captures,
            func: Box::new(lowered_fn),
          },
        );
        // Emit `Dup` for captured heap locals that remain live after the closure literal.
        for (local, ty) in dup_captures.into_iter().rev() {
          self.stats.total_dups += 1;
          node = PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::Dup {
              local,
              ty,
              body: Box::new(node),
            },
          );
        }
        (node, live_in)
      }

      TypedExprKind::ResetRef { target, value } => {
        let (lowered_val, live_after_target) = self.lower_expr(value, live_out, None);
        let (lowered_target, live_in) = self.lower_expr(target, &live_after_target, None);
        (
          PerceusExpr::new(
            expr.ty.clone(),
            PerceusExprKind::ResetRef {
              target: Box::new(lowered_target),
              value: Box::new(lowered_val),
            },
          ),
          live_in,
        )
      }
      TypedExprKind::JsHostBoundary(op) => {
        let mut children = Vec::new();
        op.for_each_child(|c| children.push(c.clone()));
        let (lowered_children, live_in) = self.lower_expr_list(&children, live_out);
        (PerceusExpr::new(expr.ty.clone(), PerceusExprKind::Do(lowered_children)), live_in)
      }
    }
  }

  fn lower_expr_list(&mut self, exprs: &[TypedExpr], live_out: &LiveSet) -> (Vec<PerceusExpr>, LiveSet) {
    let mut current_live = live_out.clone();
    let mut lowered_rev = Vec::with_capacity(exprs.len());
    for expr in exprs.iter().rev() {
      let (lowered, next_live) = self.lower_expr(expr, &current_live, None);
      current_live = next_live;
      lowered_rev.push(lowered);
    }
    lowered_rev.reverse();
    (lowered_rev, current_live)
  }

  /// Lower `StructFieldUpdate`, emitting `DropReuse` + `ReuseAlloc` when `target`
  /// is a `HeapManaged` local at its last use (and not consumed by any update value).
  fn lower_struct_field_update(
    &mut self,
    expr: &TypedExpr,
    target: &TypedExpr,
    updates: &[TypedStructFieldUpdate],
    live_out: &LiveSet,
  ) -> (PerceusExpr, LiveSet) {
    if let TypedExprKind::Local { sym, idx } = &target.kind {
      let (target_local, bound_ty, target_own) = self.resolve_local_binding(sym, *idx, &target.ty);
      if target_own.is_heap_managed() {
        let target_live_after = live_out.contains(&target_local);
        let any_update_consumes_target = updates.iter().any(|u| expr_consumes_local(&u.value, &target_local));

        if !target_live_after && !any_update_consumes_target {
          // Safe in-place reuse!
          let struct_def = target
            .ty
            .resolve_to_struct()
            .or_else(|| bound_ty.resolve_to_struct())
            .or_else(|| expr.ty.resolve_to_struct())
            .map(Arc::new);
          let any_update_borrows_target = updates.iter().any(|u| expr_mentions_local(&u.value, &target_local));

          if !any_update_borrows_target {
            // None of the update values touch `target_local`; lower updates directly
            // inside `DropReuse` + `ReuseAlloc`.
            let mut current_live = live_out.clone();
            let mut lowered_updates_rev = Vec::with_capacity(updates.len());
            for upd in updates.iter().rev() {
              let (val_p, next_live) = self.lower_expr(&upd.value, &current_live, None);
              current_live = next_live;
              lowered_updates_rev.push(PerceusStructFieldUpdate {
                field: upd.field.clone(),
                field_index: upd.field_index,
                value: val_p,
              });
            }
            lowered_updates_rev.reverse();

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;
            current_live.insert(target_local.clone());

            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Struct {
                  struct_def,
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::StructUpdate {
                  updates: lowered_updates_rev,
                },
              },
            );
            let wrapped = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: target_local,
                ty: bound_ty,
                token,
                body: Box::new(alloc),
              },
            );
            return (wrapped, current_live);
          } else {
            // One or more update values borrow `target_local` (e.g. `&struct:with p :y (+ (:y p) 1)`).
            // Hoist update values into temporary `Let` bindings *before* `DropReuse(target_local)`
            // so `target_local` is borrowed while alive and then reused in-place with zero dups.
            let mut temp_params: Vec<(PerceusParam, &TypedStructFieldUpdate)> = Vec::with_capacity(updates.len());
            let mut reuse_updates: Vec<PerceusStructFieldUpdate> = Vec::with_capacity(updates.len());
            for upd in updates {
              let tmp = self.alloc_temp_param("upd", upd.value.ty.clone());
              reuse_updates.push(PerceusStructFieldUpdate {
                field: upd.field.clone(),
                field_index: upd.field_index,
                value: PerceusExpr::new(
                  upd.value.ty.clone(),
                  PerceusExprKind::Local {
                    sym: tmp.sym.clone(),
                    idx: tmp.idx,
                  },
                ),
              });
              temp_params.push((tmp, upd));
            }

            let token = self.alloc_reuse_token();
            self.stats.total_reuses += 1;

            let alloc = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::ReuseAlloc {
                token,
                layout: ReuseLayout::Struct {
                  struct_def,
                  ty: expr.ty.clone(),
                },
                kind: ReuseAllocKind::StructUpdate { updates: reuse_updates },
              },
            );
            let mut current_expr = PerceusExpr::new(
              expr.ty.clone(),
              PerceusExprKind::DropReuse {
                local: target_local.clone(),
                ty: bound_ty,
                token,
                body: Box::new(alloc),
              },
            );
            // All temp locals are consumed inside `ReuseAlloc`, and `target_local` is consumed by `DropReuse`.
            let mut current_live = live_out.clone();
            current_live.insert(target_local);
            for (tmp, _) in &temp_params {
              current_live.insert(tmp.local());
            }

            for (tmp, upd) in temp_params.into_iter().rev() {
              let tmp_local = tmp.local();
              current_live.remove(&tmp_local);
              let (init_p, live_before_init) = self.lower_expr(&upd.value, &current_live, None);
              current_live = live_before_init;
              current_expr = PerceusExpr::new(
                expr.ty.clone(),
                PerceusExprKind::Let {
                  binding: tmp,
                  init: Box::new(init_p),
                  body: vec![current_expr],
                },
              );
            }

            return (current_expr, current_live);
          }
        }
      }
    }

    // Fallback: fresh struct allocation (`target` is still live afterward, or consumed
    // inside `updates`, or is a non-local expression).
    let mut current_live = live_out.clone();
    let mut lowered_updates_rev = Vec::with_capacity(updates.len());
    for upd in updates.iter().rev() {
      let (val_p, next_live) = self.lower_expr(&upd.value, &current_live, None);
      current_live = next_live;
      lowered_updates_rev.push(PerceusStructFieldUpdate {
        field: upd.field.clone(),
        field_index: upd.field_index,
        value: val_p,
      });
    }
    lowered_updates_rev.reverse();

    let (target_p, live_in) = self.lower_expr(target, &current_live, None);
    (
      PerceusExpr::new(
        expr.ty.clone(),
        PerceusExprKind::StructFieldUpdate {
          target: Box::new(target_p),
          updates: lowered_updates_rev,
        },
      ),
      live_in,
    )
  }

  /// Lower `Match` with exact arm ownership balancing and in-place reuse when
  /// the scrutinee is a `HeapManaged` local at its last use.
  fn lower_match(
    &mut self,
    expr: &TypedExpr,
    scrutinee: &TypedExpr,
    enum_def: &Option<Arc<CalcitEnumDef>>,
    arms: &[TypedMatchArm],
    live_out: &LiveSet,
    outer_reuse: Option<&ReuseCandidate>,
  ) -> (PerceusExpr, LiveSet) {
    let non_local_scrut_ownership = match &scrutinee.kind {
      TypedExprKind::TypeValue(_) => RcOwnershipClass::UnboxedScalar,
      _ => classify_ownership(scrutinee.ty.as_ref()),
    };

    // If a heap-managed scrutinee is not a plain `Local`, bind it to a temporary
    // local first so every arm can drop or reuse it cleanly.
    if non_local_scrut_ownership.is_heap_managed() && !matches!(scrutinee.kind, TypedExprKind::Local { .. }) {
      let tmp = self.alloc_temp_param("scrut", scrutinee.ty.clone());
      let synth_scrut = TypedExpr {
        ty: scrutinee.ty.clone(),
        kind: TypedExprKind::Local {
          sym: tmp.sym.clone(),
          idx: tmp.idx,
        },
        location: None,
      };
      let synth_match = TypedExpr {
        ty: expr.ty.clone(),
        kind: TypedExprKind::Match {
          scrutinee: Box::new(synth_scrut),
          enum_def: enum_def.clone(),
          arms: arms.to_vec(),
        },
        location: None,
      };
      let synth_let = TypedExpr {
        ty: expr.ty.clone(),
        kind: TypedExprKind::Let {
          binding: TypedParam {
            sym: tmp.sym,
            idx: tmp.idx,
            ty: tmp.ty,
          },
          init: Box::new(scrutinee.clone()),
          body: vec![synth_match],
        },
        location: None,
      };
      return self.lower_expr(&synth_let, live_out, outer_reuse);
    }

    let scrut_local_and_ty = match &scrutinee.kind {
      TypedExprKind::Local { sym, idx } => {
        let (local, bound_ty, own) = self.resolve_local_binding(sym, *idx, &scrutinee.ty);
        own.is_heap_managed().then_some((local, bound_ty))
      }
      _ => None,
    };

    let scrut_is_borrowed_param = scrut_local_and_ty.as_ref().is_some_and(|(l, _)| self.borrowed_params.contains(l));
    let scrut_last_use = !scrut_is_borrowed_param && scrut_local_and_ty.as_ref().is_some_and(|(l, _)| !live_out.contains(l));
    let scrut_reuse_cand = if scrut_last_use {
      scrut_local_and_ty.as_ref().map(|(local, bound_ty)| ReuseCandidate {
        local: local.clone(),
        ty: bound_ty.clone(),
        enum_def: enum_def
          .clone()
          .or_else(|| scrutinee.ty.resolve_to_enum().map(Arc::new))
          .or_else(|| bound_ty.resolve_to_enum().map(Arc::new)),
        struct_def: scrutinee
          .ty
          .resolve_to_struct()
          .or_else(|| bound_ty.resolve_to_struct())
          .map(Arc::new),
      })
    } else {
      None
    };

    let mut lowered_arms: Vec<(PerceusMatchPattern, PerceusExpr, LiveSet)> = Vec::with_capacity(arms.len());

    for arm in arms {
      let (p_pattern, bound_params): (PerceusMatchPattern, Vec<PerceusParam>) = match &arm.pattern {
        TypedMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          // If a variant pattern repeats the same binding symbol (most commonly `_`),
          // only the rightmost occurrence can be referenced in `arm.body`; give any
          // earlier shadowed occurrence a unique temp local so its payload is dropped
          // independently without colliding in ownership state or WASM local maps.
          let mut p_bindings: Vec<PerceusParam> = Vec::with_capacity(bindings.len());
          for (i, b) in bindings.iter().enumerate() {
            let shadowed_later_in_pat = bindings[i + 1..].iter().any(|later| later.idx == b.idx && later.sym == b.sym);
            if shadowed_later_in_pat {
              p_bindings.push(self.alloc_temp_param("pat_shadow", b.ty.clone()));
            } else {
              p_bindings.push(PerceusParam::from_typed(b));
            }
          }
          (
            PerceusMatchPattern::Variant {
              tag: tag.clone(),
              variant_index: *variant_index,
              bindings: p_bindings.clone(),
            },
            p_bindings,
          )
        }
        TypedMatchPattern::Wildcard => (PerceusMatchPattern::Wildcard, Vec::new()),
      };

      // Save shadowed outer types/borrowed flags/liveness for pattern bindings.
      let mut saved_types: Vec<(PerceusLocal, Option<Arc<CalcitTypeAnnotation>>)> = Vec::new();
      let mut shadowed_borrowed: Vec<PerceusLocal> = Vec::new();
      let mut shadowed_live: Vec<PerceusLocal> = Vec::new();
      let mut arm_live_out = live_out.clone();
      for b in &bound_params {
        let local = b.local();
        let prev = self.local_types.insert(local.clone(), b.ty.clone());
        saved_types.push((local.clone(), prev));
        if self.borrowed_params.remove(&local) {
          shadowed_borrowed.push(local.clone());
        }
        if arm_live_out.remove(&local) {
          shadowed_live.push(local);
        }
      }

      // Prefer reusing the last-use scrutinee when this arm can actually reuse it and it is
      // not shadowed by pattern bindings; otherwise preserve an outer reuse candidate (such
      // as a `Let`-seeded nominal `Struct`) when not shadowed.
      let arm_reuse = scrut_reuse_cand
        .as_ref()
        .filter(|cand| !bound_params.iter().any(|b| b.local() == cand.local) && tail_can_reuse_candidate(&arm.body, cand))
        .or_else(|| outer_reuse.filter(|cand| !bound_params.iter().any(|b| b.local() == cand.local)));

      let (mut arm_body, mut live_arm) = self.lower_expr(&arm.body, &arm_live_out, arm_reuse);

      // Drop any unused heap-managed pattern bindings at arm entry.
      let mut unused_binding_drops = Vec::new();
      for b in &bound_params {
        let local = b.local();
        if !live_arm.contains(&local) {
          if b.ownership.is_heap_managed() {
            unused_binding_drops.push((local, b.ty.clone()));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
      }
      if !unused_binding_drops.is_empty() {
        unused_binding_drops.sort_by(|a, b| a.0.cmp(&b.0));
        arm_body = wrap_expr_with_drops(arm_body, &unused_binding_drops, &mut self.stats);
      }

      // Remove pattern bindings from arm's live-in and restore shadowed outer locals.
      for b in &bound_params {
        live_arm.remove(&b.local());
      }
      for shadowed in shadowed_live {
        live_arm.insert(shadowed);
      }
      for shadowed in shadowed_borrowed {
        self.borrowed_params.insert(shadowed);
      }
      for (local, prev) in saved_types.into_iter().rev() {
        if let Some(old_ty) = prev {
          self.local_types.insert(local, old_ty);
        } else {
          self.local_types.remove(&local);
        }
      }

      // If `scrut_local` is at its last use and this arm neither consumed nor reused it,
      // drop `scrut_local` at arm entry.
      if scrut_last_use
        && let Some((ref s_local, ref s_bound_ty)) = scrut_local_and_ty
        && !live_arm.contains(s_local)
      {
        arm_body = wrap_expr_with_drops(arm_body, &[(s_local.clone(), s_bound_ty.clone())], &mut self.stats);
        live_arm.insert(s_local.clone());
      }

      lowered_arms.push((p_pattern, arm_body, live_arm));
    }

    // Balance ownership across all match arms.
    let mut live_arms = LiveSet::new();
    for (_, _, arm_live) in &lowered_arms {
      live_arms.extend(arm_live.iter().cloned());
    }
    if !scrut_is_borrowed_param && let Some((ref s_local, _)) = scrut_local_and_ty {
      live_arms.insert(s_local.clone());
    }

    let final_arms: Vec<PerceusMatchArm> = lowered_arms
      .into_iter()
      .map(|(pattern, mut body, arm_live)| {
        let mut arm_drops = Vec::new();
        for local in live_arms.difference(&arm_live) {
          if self.is_heap_local(local) {
            arm_drops.push((local.clone(), self.local_type(local)));
          } else {
            self.stats.scalar_elided_ops += 1;
          }
        }
        if !arm_drops.is_empty() {
          body = wrap_expr_with_drops(body, &arm_drops, &mut self.stats);
        }
        PerceusMatchArm { pattern, body }
      })
      .collect();

    // Scrutinee: if it is a `HeapManaged` local, `Match` borrows it for tag dispatch
    // while ownership flows into the arms (already accounted for in `live_arms`).
    let (scrut_p, live_in) = if let Some((ref s_local, _)) = scrut_local_and_ty {
      let mut live = live_arms;
      if !scrut_is_borrowed_param {
        live.insert(s_local.clone());
      }
      (
        PerceusExpr::borrowed_local(scrutinee.ty.clone(), s_local.sym.clone(), s_local.idx),
        live,
      )
    } else {
      self.lower_expr(scrutinee, &live_arms, None)
    };

    let node = PerceusExpr::new(
      expr.ty.clone(),
      PerceusExprKind::Match {
        scrutinee: Box::new(scrut_p),
        enum_def: enum_def.clone(),
        arms: final_arms,
      },
    );
    (node, live_in)
  }

  fn collect_borrowed_struct_candidates(
    &self,
    expr: &TypedExpr,
    shadowed: &HashSet<PerceusLocal>,
    seen: &mut HashSet<PerceusLocal>,
    out: &mut Vec<ReuseCandidate>,
  ) {
    match &expr.kind {
      TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
      TypedExprKind::Local { .. } => {}
      TypedExprKind::StructFieldGet { target, .. } => {
        if let TypedExprKind::Local { sym, idx } = &target.kind {
          let local = PerceusLocal::new(sym.clone(), *idx);
          if !shadowed.contains(&local) && !seen.contains(&local) {
            let bound_ty = self.local_types.get(&local).cloned().unwrap_or_else(|| target.ty.clone());
            if classify_ownership(bound_ty.as_ref()).is_heap_managed() {
              let struct_def = target.ty.resolve_to_struct().or_else(|| bound_ty.resolve_to_struct()).map(Arc::new);
              if struct_def.is_some() {
                seen.insert(local.clone());
                out.push(ReuseCandidate {
                  local,
                  ty: bound_ty,
                  enum_def: None,
                  struct_def,
                });
              }
            }
          }
        } else {
          self.collect_borrowed_struct_candidates(target, shadowed, seen, out);
        }
      }
      TypedExprKind::Let { binding, init, body } => {
        self.collect_borrowed_struct_candidates(init, shadowed, seen, out);
        let mut inner_shadowed = shadowed.clone();
        inner_shadowed.insert(PerceusLocal::from_param(binding));
        for e in body {
          self.collect_borrowed_struct_candidates(e, &inner_shadowed, seen, out);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.collect_borrowed_struct_candidates(cond, shadowed, seen, out);
        self.collect_borrowed_struct_candidates(then_branch, shadowed, seen, out);
        self.collect_borrowed_struct_candidates(else_branch, shadowed, seen, out);
      }
      TypedExprKind::Recur(args)
      | TypedExprKind::Do(args)
      | TypedExprKind::CallDirect { args, .. }
      | TypedExprKind::CallProc { args, .. }
      | TypedExprKind::ListLiteral { elements: args, .. }
      | TypedExprKind::TupleLiteral { elements: args }
      | TypedExprKind::SetLiteral { elements: args, .. }
      | TypedExprKind::EnumConstruct { payloads: args, .. } => {
        for a in args {
          self.collect_borrowed_struct_candidates(a, shadowed, seen, out);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        self.collect_borrowed_struct_candidates(callee, shadowed, seen, out);
        for a in args {
          self.collect_borrowed_struct_candidates(a, shadowed, seen, out);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        self.collect_borrowed_struct_candidates(receiver, shadowed, seen, out);
        for a in args {
          self.collect_borrowed_struct_candidates(a, shadowed, seen, out);
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        self.collect_borrowed_struct_candidates(trait_ref, shadowed, seen, out);
        self.collect_borrowed_struct_candidates(receiver, shadowed, seen, out);
        for a in args {
          self.collect_borrowed_struct_candidates(a, shadowed, seen, out);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          self.collect_borrowed_struct_candidates(v, shadowed, seen, out);
        }
      }
      TypedExprKind::StructFieldUpdate { target, updates } => {
        self.collect_borrowed_struct_candidates(target, shadowed, seen, out);
        for u in updates {
          self.collect_borrowed_struct_candidates(&u.value, shadowed, seen, out);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        self.collect_borrowed_struct_candidates(scrutinee, shadowed, seen, out);
        for arm in arms {
          let mut arm_shadowed = shadowed.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              arm_shadowed.insert(PerceusLocal::from_param(b));
            }
          }
          self.collect_borrowed_struct_candidates(&arm.body, &arm_shadowed, seen, out);
        }
      }
      TypedExprKind::TupleNth { tuple, .. } => self.collect_borrowed_struct_candidates(tuple, shadowed, seen, out),
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          self.collect_borrowed_struct_candidates(k, shadowed, seen, out);
          self.collect_borrowed_struct_candidates(v, shadowed, seen, out);
        }
      }
      TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
        self.collect_borrowed_struct_candidates(value, shadowed, seen, out);
      }
      TypedExprKind::AnyDowncast { boxed, .. } => self.collect_borrowed_struct_candidates(boxed, shadowed, seen, out),
      TypedExprKind::Lambda(_) => {}
      TypedExprKind::ResetRef { target, value } => {
        self.collect_borrowed_struct_candidates(target, shadowed, seen, out);
        self.collect_borrowed_struct_candidates(value, shadowed, seen, out);
      }
      TypedExprKind::JsHostBoundary(op) => {
        op.for_each_child(|c| self.collect_borrowed_struct_candidates(c, shadowed, seen, out));
      }
    }
  }

  fn find_fields_struct_reuse_candidate(
    &self,
    fields: &[(EdnTag, TypedExpr)],
    struct_def: Option<&Arc<CalcitStructDef>>,
    expr_ty: &Arc<CalcitTypeAnnotation>,
    live_out: &LiveSet,
  ) -> Option<ReuseCandidate> {
    let shadowed = HashSet::new();
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for (_, val) in fields {
      self.collect_borrowed_struct_candidates(val, &shadowed, &mut seen, &mut candidates);
    }
    candidates.into_iter().find(|cand| {
      !live_out.contains(&cand.local)
        && same_nominal_struct(cand.struct_def.as_ref(), &cand.ty, struct_def, expr_ty)
        && !fields.iter().any(|(_, v)| expr_consumes_local(v, &cand.local))
    })
  }

  fn find_let_struct_reuse_candidate(
    &self,
    init: &TypedExpr,
    body: &[TypedExpr],
    binding_local: &PerceusLocal,
    live_out: &LiveSet,
  ) -> Option<ReuseCandidate> {
    let tail = body.last()?;
    let pre_tail = &body[..body.len() - 1];
    let shadowed = HashSet::new();
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    self.collect_borrowed_struct_candidates(init, &shadowed, &mut seen, &mut candidates);
    candidates.into_iter().find(|cand| {
      cand.local != *binding_local
        && !live_out.contains(&cand.local)
        && !expr_consumes_local(init, &cand.local)
        && !pre_tail.iter().any(|e| expr_consumes_local(e, &cand.local))
        && tail_constructs_same_struct(tail, &cand.local, cand.struct_def.as_ref(), &cand.ty)
    })
  }
}

fn wrap_expr_with_drops(
  mut expr: PerceusExpr,
  drops: &[(PerceusLocal, Arc<CalcitTypeAnnotation>)],
  stats: &mut PerceusStats,
) -> PerceusExpr {
  let ty = expr.ty.clone();
  let ownership = expr.ownership;
  for (local, local_ty) in drops.iter().rev() {
    stats.total_drops += 1;
    expr = PerceusExpr::with_ownership(
      ty.clone(),
      ownership,
      PerceusExprKind::Drop {
        local: local.clone(),
        ty: local_ty.clone(),
        body: Box::new(expr),
      },
    );
  }
  expr
}

fn wrap_sequence_with_drops(
  mut body: Vec<PerceusExpr>,
  drops: &[(PerceusLocal, Arc<CalcitTypeAnnotation>)],
  stats: &mut PerceusStats,
) -> Vec<PerceusExpr> {
  if drops.is_empty() || body.is_empty() {
    return body;
  }
  if body.len() == 1 {
    let only = body.pop().expect("non-empty body");
    return vec![wrap_expr_with_drops(only, drops, stats)];
  }
  let (tail_ty, tail_own) = body
    .last()
    .map(|e| (e.ty.clone(), e.ownership))
    .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar));
  let do_expr = PerceusExpr::with_ownership(tail_ty, tail_own, PerceusExprKind::Do(body));
  vec![wrap_expr_with_drops(do_expr, drops, stats)]
}

const MIN_NOMINAL_CELL_BYTES: usize = 16;

fn nominal_enum_cell_bytes(def: &CalcitEnumDef) -> usize {
  let max_arity = def.variants().iter().map(|v| v.arity()).max().unwrap_or(0);
  (16 + max_arity * 8).max(MIN_NOMINAL_CELL_BYTES)
}

fn nominal_struct_cell_bytes(def: &CalcitStructDef) -> usize {
  (8 + def.fields.len() * 8).max(MIN_NOMINAL_CELL_BYTES)
}

fn is_builtin_option_enum(def: &CalcitEnumDef) -> bool {
  def.variants().len() == 2 && def.find_variant_by_name("some").is_some() && def.find_variant_by_name("none").is_some()
}

fn is_builtin_result_enum(def: &CalcitEnumDef) -> bool {
  def.variants().len() == 2 && def.find_variant_by_name("ok").is_some() && def.find_variant_by_name("err").is_some()
}

fn canonical_enum_def_ref(def: &CalcitEnumDef, ty: &CalcitTypeAnnotation) -> Option<String> {
  if let Some(raw_ref) = def.definition_ref().map(AsRef::as_ref) {
    if matches!(raw_ref, "Option" | "calcit.core/Option") && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if matches!(raw_ref, "Result" | "calcit.core/Result") && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
    if raw_ref.contains('/') {
      return Some(raw_ref.to_owned());
    }
  }
  if let CalcitTypeAnnotation::TypeRef(name, _) = ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if matches!(stripped, "Option" | "calcit.core/Option") && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if matches!(stripped, "Result" | "calcit.core/Result") && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
    if stripped.contains('/') {
      return Some(stripped.to_owned());
    }
  }
  if def.definition_ref().is_none() {
    if def.name().ref_str() == "Option" && is_builtin_option_enum(def) {
      return Some("calcit.core/Option".to_owned());
    }
    if def.name().ref_str() == "Result" && is_builtin_result_enum(def) {
      return Some("calcit.core/Result".to_owned());
    }
  }
  def.definition_ref().map(|r| r.to_string())
}

fn canonical_struct_def_ref(def: &CalcitStructDef, ty: &CalcitTypeAnnotation) -> Option<String> {
  if let Some(raw_ref) = def.definition_ref.as_deref()
    && raw_ref.contains('/')
  {
    return Some(raw_ref.to_owned());
  }
  if let CalcitTypeAnnotation::TypeRef(name, _) = ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    if stripped.contains('/') {
      return Some(stripped.to_owned());
    }
  }
  def.definition_ref.as_deref().map(str::to_owned)
}

fn same_nominal_enum(
  a_def: Option<&Arc<CalcitEnumDef>>,
  a_ty: &Arc<CalcitTypeAnnotation>,
  b_def: Option<&Arc<CalcitEnumDef>>,
  b_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  let resolved_a = a_def.cloned().or_else(|| a_ty.resolve_to_enum().map(Arc::new));
  let resolved_b = b_def.cloned().or_else(|| b_ty.resolve_to_enum().map(Arc::new));
  match (resolved_a, resolved_b) {
    (Some(ea), Some(eb)) => {
      if nominal_enum_cell_bytes(&ea) != nominal_enum_cell_bytes(&eb) || ea.variants().len() != eb.variants().len() {
        return false;
      }
      if !ea
        .variants()
        .iter()
        .zip(eb.variants().iter())
        .all(|(va, vb)| va.tag == vb.tag && va.arity() == vb.arity())
      {
        return false;
      }
      if Arc::ptr_eq(&ea, &eb) {
        return true;
      }
      match (canonical_enum_def_ref(&ea, a_ty), canonical_enum_def_ref(&eb, b_ty)) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => false,
      }
    }
    _ => match (a_ty.as_ref(), b_ty.as_ref()) {
      (CalcitTypeAnnotation::TypeRef(na, args_a), CalcitTypeAnnotation::TypeRef(nb, args_b)) => {
        fn canon_enum_type_ref(raw: &str) -> Option<&str> {
          match raw.trim_start_matches('\'').trim_start_matches(':') {
            "Option" | "calcit.core/Option" => Some("calcit.core/Option"),
            "Result" | "calcit.core/Result" => Some("calcit.core/Result"),
            s if s.contains('/') => Some(s),
            _ => None,
          }
        }
        args_a.len() == args_b.len() && matches!((canon_enum_type_ref(na), canon_enum_type_ref(nb)), (Some(qa), Some(qb)) if qa == qb)
      }
      _ => false,
    },
  }
}

fn same_nominal_struct(
  a_def: Option<&Arc<CalcitStructDef>>,
  a_ty: &Arc<CalcitTypeAnnotation>,
  b_def: Option<&Arc<CalcitStructDef>>,
  b_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  let resolved_a = a_def.cloned().or_else(|| a_ty.resolve_to_struct().map(Arc::new));
  let resolved_b = b_def.cloned().or_else(|| b_ty.resolve_to_struct().map(Arc::new));
  match (resolved_a, resolved_b) {
    (Some(sa), Some(sb)) => {
      if nominal_struct_cell_bytes(&sa) != nominal_struct_cell_bytes(&sb) || sa.fields != sb.fields {
        return false;
      }
      if Arc::ptr_eq(&sa, &sb) {
        return true;
      }
      match (canonical_struct_def_ref(&sa, a_ty), canonical_struct_def_ref(&sb, b_ty)) {
        (Some(ra), Some(rb)) => ra == rb,
        _ => false,
      }
    }
    _ => false,
  }
}

fn tail_can_reuse_candidate(expr: &TypedExpr, cand: &ReuseCandidate) -> bool {
  if cand.enum_def.is_some() {
    tail_constructs_same_enum(expr, &cand.local, cand.enum_def.as_ref(), &cand.ty)
  } else if cand.struct_def.is_some() {
    tail_constructs_same_struct(expr, &cand.local, cand.struct_def.as_ref(), &cand.ty)
  } else {
    false
  }
}

fn tail_constructs_same_enum(
  expr: &TypedExpr,
  cand_local: &PerceusLocal,
  cand_def: Option<&Arc<CalcitEnumDef>>,
  cand_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  match &expr.kind {
    TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
      same_nominal_enum(cand_def, cand_ty, enum_def.as_ref(), &expr.ty) && !payloads.iter().any(|p| expr_consumes_local(p, cand_local))
    }
    TypedExprKind::Let { binding, init, body } => {
      PerceusLocal::from_param(binding) != *cand_local
        && !expr_consumes_local(init, cand_local)
        && body.split_last().is_some_and(|(tail, pre)| {
          !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_enum(tail, cand_local, cand_def, cand_ty)
        })
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_enum(tail, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      tail_constructs_same_enum(then_branch, cand_local, cand_def, cand_ty)
        || tail_constructs_same_enum(else_branch, cand_local, cand_def, cand_ty)
    }
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      let shadowed = match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == *cand_local),
        TypedMatchPattern::Wildcard => false,
      };
      !shadowed && tail_constructs_same_enum(&arm.body, cand_local, cand_def, cand_ty)
    }),
    _ => false,
  }
}

fn tail_constructs_same_struct(
  expr: &TypedExpr,
  cand_local: &PerceusLocal,
  cand_def: Option<&Arc<CalcitStructDef>>,
  cand_ty: &Arc<CalcitTypeAnnotation>,
) -> bool {
  match &expr.kind {
    TypedExprKind::StructConstruct { struct_def, fields } => {
      same_nominal_struct(cand_def, cand_ty, struct_def.as_ref(), &expr.ty)
        && !fields.iter().any(|(_, v)| expr_consumes_local(v, cand_local))
    }
    TypedExprKind::Let { binding, init, body } => {
      PerceusLocal::from_param(binding) != *cand_local
        && !expr_consumes_local(init, cand_local)
        && body.split_last().is_some_and(|(tail, pre)| {
          !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
        })
    }
    TypedExprKind::Do(items) => items.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|e| expr_consumes_local(e, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      tail_constructs_same_struct(then_branch, cand_local, cand_def, cand_ty)
        || tail_constructs_same_struct(else_branch, cand_local, cand_def, cand_ty)
    }
    TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| {
      let shadowed = match &arm.pattern {
        TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == *cand_local),
        TypedMatchPattern::Wildcard => false,
      };
      !shadowed && tail_constructs_same_struct(&arm.body, cand_local, cand_def, cand_ty)
    }),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.split_last().is_some_and(|(tail, pre)| {
      !pre.iter().any(|p| expr_consumes_local(p, cand_local)) && tail_constructs_same_struct(tail, cand_local, cand_def, cand_ty)
    }),
    _ => false,
  }
}

/// Returns `true` if `expr` references `target` anywhere (respecting shadowing).
fn expr_mentions_local(expr: &TypedExpr, target: &PerceusLocal) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Local { sym, idx } => *idx == target.idx && *sym == target.sym,
    TypedExprKind::Let { binding, init, body } => {
      expr_mentions_local(init, target)
        || (PerceusLocal::from_param(binding) != *target && body.iter().any(|e| expr_mentions_local(e, target)))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_mentions_local(cond, target) || expr_mentions_local(then_branch, target) || expr_mentions_local(else_branch, target),
    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. } => args.iter().any(|e| expr_mentions_local(e, target)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_mentions_local(callee, target) || args.iter().any(|e| expr_mentions_local(e, target))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_local(receiver, target) || args.iter().any(|e| expr_mentions_local(e, target))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_local(trait_ref, target)
        || expr_mentions_local(receiver, target)
        || args.iter().any(|e| expr_mentions_local(e, target))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mentions_local(v, target)),
    TypedExprKind::StructFieldGet { target: inner, .. } => expr_mentions_local(inner, target),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expr_mentions_local(inner, target) || updates.iter().any(|u| expr_mentions_local(&u.value, target))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_mentions_local(p, target)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_local(scrutinee, target)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == *target),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_mentions_local(&arm.body, target)
        })
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(|e| expr_mentions_local(e, target)),
    TypedExprKind::TupleNth { tuple, .. } => expr_mentions_local(tuple, target),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_local(k, target) || expr_mentions_local(v, target)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_mentions_local(value, target),
    TypedExprKind::AnyDowncast { boxed, .. } => expr_mentions_local(boxed, target),
    TypedExprKind::Lambda(f) => collect_free_locals_in_fn(f).into_iter().any(|(l, _)| l == *target),
    TypedExprKind::ResetRef { target: t, value } => expr_mentions_local(t, target) || expr_mentions_local(value, target),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|c| hit = hit || expr_mentions_local(c, target));
      hit
    }
  }
}

/// Returns `true` if `expr` has a *consuming* (non-borrowing) use of `target`.
/// Read-only `StructFieldGet { target: Local(target), .. }` is a borrow and returns `false`.
fn expr_consumes_local(expr: &TypedExpr, target: &PerceusLocal) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Local { sym, idx } => *idx == target.idx && *sym == target.sym,
    TypedExprKind::StructFieldGet { target: inner, .. } => {
      if let TypedExprKind::Local { sym, idx } = &inner.kind
        && *idx == target.idx
        && *sym == target.sym
      {
        false
      } else {
        expr_consumes_local(inner, target)
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_consumes_local(init, target)
        || (PerceusLocal::from_param(binding) != *target && body.iter().any(|e| expr_consumes_local(e, target)))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_consumes_local(cond, target) || expr_consumes_local(then_branch, target) || expr_consumes_local(else_branch, target),
    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. } => args.iter().any(|e| expr_consumes_local(e, target)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_consumes_local(callee, target) || args.iter().any(|e| expr_consumes_local(e, target))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_consumes_local(receiver, target) || args.iter().any(|e| expr_consumes_local(e, target))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_consumes_local(trait_ref, target)
        || expr_consumes_local(receiver, target)
        || args.iter().any(|e| expr_consumes_local(e, target))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_consumes_local(v, target)),
    TypedExprKind::StructFieldUpdate { target: inner, updates } => {
      expr_consumes_local(inner, target) || updates.iter().any(|u| expr_consumes_local(&u.value, target))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_consumes_local(p, target)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let scrut_consumes = if let TypedExprKind::Local { sym, idx } = &scrutinee.kind
        && *idx == target.idx
        && *sym == target.sym
      {
        false
      } else {
        expr_consumes_local(scrutinee, target)
      };
      scrut_consumes
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| PerceusLocal::from_param(b) == *target),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_consumes_local(&arm.body, target)
        })
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(|e| expr_consumes_local(e, target)),
    TypedExprKind::TupleNth { tuple, .. } => expr_consumes_local(tuple, target),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_consumes_local(k, target) || expr_consumes_local(v, target)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_consumes_local(value, target),
    TypedExprKind::AnyDowncast { boxed, .. } => expr_consumes_local(boxed, target),
    TypedExprKind::Lambda(f) => collect_free_locals_in_fn(f).into_iter().any(|(l, _)| l == *target),
    TypedExprKind::ResetRef { target: t, value } => expr_consumes_local(t, target) || expr_consumes_local(value, target),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|c| hit = hit || expr_consumes_local(c, target));
      hit
    }
  }
}

/// Collect free locals referenced inside a `TypedFn` (excluding its own parameters
/// and inner `Let`/`Match` bindings) in deterministic order.
fn collect_free_locals_in_fn(func: &TypedFn) -> Vec<(PerceusLocal, Arc<CalcitTypeAnnotation>)> {
  let mut bound: HashSet<PerceusLocal> = HashSet::new();
  for p in &func.params {
    bound.insert(PerceusLocal::from_param(p));
  }
  if let Some(rest) = &func.rest_param {
    bound.insert(PerceusLocal::from_param(rest));
  }
  let mut free: BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>> = BTreeMap::new();
  for expr in &func.body {
    collect_free_locals_in_expr(expr, &bound, &mut free);
  }
  free.into_iter().collect()
}

fn collect_free_locals_in_expr(
  expr: &TypedExpr,
  bound: &HashSet<PerceusLocal>,
  free: &mut BTreeMap<PerceusLocal, Arc<CalcitTypeAnnotation>>,
) {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if !bound.contains(&local) {
        free.entry(local).or_insert_with(|| expr.ty.clone());
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_free_locals_in_expr(init, bound, free);
      let mut inner_bound = bound.clone();
      inner_bound.insert(PerceusLocal::from_param(binding));
      for item in body {
        collect_free_locals_in_expr(item, &inner_bound, free);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_free_locals_in_expr(cond, bound, free);
      collect_free_locals_in_expr(then_branch, bound, free);
      collect_free_locals_in_expr(else_branch, bound, free);
    }
    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. } => {
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_free_locals_in_expr(callee, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_free_locals_in_expr(receiver, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_free_locals_in_expr(trait_ref, bound, free);
      collect_free_locals_in_expr(receiver, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_free_locals_in_expr(v, bound, free);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => collect_free_locals_in_expr(target, bound, free),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_free_locals_in_expr(target, bound, free);
      for u in updates {
        collect_free_locals_in_expr(&u.value, bound, free);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_free_locals_in_expr(p, bound, free);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_free_locals_in_expr(scrutinee, bound, free);
      for arm in arms {
        let mut arm_bound = bound.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_bound.insert(PerceusLocal::from_param(b));
          }
        }
        collect_free_locals_in_expr(&arm.body, &arm_bound, free);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      for e in elements {
        collect_free_locals_in_expr(e, bound, free);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => collect_free_locals_in_expr(tuple, bound, free),
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_free_locals_in_expr(k, bound, free);
        collect_free_locals_in_expr(v, bound, free);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      collect_free_locals_in_expr(value, bound, free);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => collect_free_locals_in_expr(boxed, bound, free),
    TypedExprKind::Lambda(inner) => {
      for (local, ty) in collect_free_locals_in_fn(inner) {
        if !bound.contains(&local) {
          free.entry(local).or_insert(ty);
        }
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_free_locals_in_expr(target, bound, free);
      collect_free_locals_in_expr(value, bound, free);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_free_locals_in_expr(c, bound, free));
    }
  }
}

// ---------------------------------------------------------------------------
// Verifier: verify_perceus_program
// ---------------------------------------------------------------------------

/// Verification failure reported by [`verify_perceus_program`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PerceusVerifyError {
  pub owner: String,
  pub message: String,
}

impl std::fmt::Display for PerceusVerifyError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}: {}", self.owner, self.message)
  }
}

/// Statically verify ownership invariants across an entire [`PerceusProgram`]:
/// - No use-after-drop / use-after-move
/// - No double-drop
/// - No leaked heap-managed locals or reuse tokens
/// - No `Dup`/`Drop`/`DropReuse` targeting `UnboxedScalar` values
/// - Balanced ownership across all `If` and `Match` branches
pub fn verify_perceus_program(program: &PerceusProgram) -> Result<(), Vec<PerceusVerifyError>> {
  let mut errors = Vec::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      let owner = format!("{ns}/{name}");
      verify_ref_safe_in_annotation(&owner, def.schema.as_ref(), Some(program), &mut errors);
      match &def.kind {
        PerceusDefKind::Function(func) => {
          verify_ref_safe_in_fn(&owner, func, Some(program), &mut errors);
          verify_perceus_fn_in_program(&owner, func, &[], Some(program), &mut errors);
        }
        PerceusDefKind::GlobalRef { init, value_ty } => {
          if let Some(reason) = ref_payload_cycle_violation(value_ty.as_ref(), Some(program)) {
            errors.push(PerceusVerifyError {
              owner: owner.clone(),
              message: format!("RefSafe violation on `defref` payload `{}`: {reason}", value_ty.to_brief_string()),
            });
          }
          verify_ref_safe_in_expr(&owner, init, Some(program), &mut errors);
          verify_standalone_expr(&owner, init, Some(program), &mut errors);
        }
        PerceusDefKind::ImplDef(impl_def) => {
          for (method_tag, expr) in &impl_def.methods {
            let method_owner = format!("{owner}.{}", method_tag.ref_str());
            verify_ref_safe_in_expr(&method_owner, expr, Some(program), &mut errors);
            verify_standalone_expr(&method_owner, expr, Some(program), &mut errors);
          }
        }
        PerceusDefKind::Const(expr) => {
          verify_ref_safe_in_expr(&owner, expr, Some(program), &mut errors);
          verify_standalone_expr(&owner, expr, Some(program), &mut errors);
        }
        PerceusDefKind::StructDef(struct_def) => {
          if struct_def.generics.is_empty() {
            for field_ty in struct_def.field_types.iter() {
              verify_ref_safe_in_annotation(&owner, field_ty.as_ref(), Some(program), &mut errors);
            }
          }
        }
        PerceusDefKind::EnumDef(enum_def) => {
          if enum_def.generics().is_empty() {
            for variant in enum_def.variants() {
              for pt in variant.payload_types() {
                verify_ref_safe_in_annotation(&owner, pt.as_ref(), Some(program), &mut errors);
              }
            }
          }
        }
        PerceusDefKind::TraitDef(_) => {}
      }
    }
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}

fn verify_ref_safe_in_annotation(
  owner: &str,
  ty: &CalcitTypeAnnotation,
  program_ctx: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  ty.walk_components(&mut |component| {
    if let CalcitTypeAnnotation::Ref(inner, _) = component {
      if let Some(reason) = ref_payload_cycle_violation(inner.as_ref(), program_ctx) {
        let msg = format!("RefSafe violation on `Ref<{}>`: {reason}", inner.to_brief_string());
        if !errors.iter().any(|e| e.owner == owner && e.message == msg) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: msg,
          });
        }
      }
      false
    } else {
      true
    }
  });
}

fn verify_ref_safe_in_fn(owner: &str, func: &PerceusFn, program_ctx: Option<&PerceusProgram>, errors: &mut Vec<PerceusVerifyError>) {
  for param in func.params.iter().chain(func.rest_param.iter()) {
    verify_ref_safe_in_annotation(owner, param.ty.as_ref(), program_ctx, errors);
  }
  verify_ref_safe_in_annotation(owner, func.return_ty.as_ref(), program_ctx, errors);
  for expr in &func.body {
    verify_ref_safe_in_expr(owner, expr, program_ctx, errors);
  }
}

fn verify_ref_safe_in_expr(
  owner: &str,
  expr: &PerceusExpr,
  program_ctx: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  verify_ref_safe_in_annotation(owner, expr.ty.as_ref(), program_ctx, errors);
  match &expr.kind {
    PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
      verify_ref_safe_in_annotation(owner, ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, body, program_ctx, errors);
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          verify_ref_safe_in_expr(owner, &u.value, program_ctx, errors);
        }
      }
      ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          verify_ref_safe_in_expr(owner, v, program_ctx, errors);
        }
      }
      ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          verify_ref_safe_in_expr(owner, p, program_ctx, errors);
        }
      }
    },
    PerceusExprKind::Let { binding, init, body } => {
      verify_ref_safe_in_annotation(owner, binding.ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, init, program_ctx, errors);
      for item in body {
        verify_ref_safe_in_expr(owner, item, program_ctx, errors);
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      verify_ref_safe_in_expr(owner, cond, program_ctx, errors);
      verify_ref_safe_in_expr(owner, then_branch, program_ctx, errors);
      verify_ref_safe_in_expr(owner, else_branch, program_ctx, errors);
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::CallDirect { args: xs, .. }
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        verify_ref_safe_in_expr(owner, x, program_ctx, errors);
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      if *proc == CalcitProc::Ref
        && let Some(arg) = args.first()
        && let Some(reason) = ref_payload_cycle_violation(arg.ty.as_ref(), program_ctx)
      {
        let msg = format!("RefSafe violation on `(ref ...)` payload `{}`: {reason}", arg.ty.to_brief_string());
        if !errors.iter().any(|e| e.owner == owner && e.message == msg) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: msg,
          });
        }
      }
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      verify_ref_safe_in_expr(owner, callee, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      verify_ref_safe_in_expr(owner, receiver, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      verify_ref_safe_in_expr(owner, trait_ref, program_ctx, errors);
      verify_ref_safe_in_expr(owner, receiver, program_ctx, errors);
      for a in args {
        verify_ref_safe_in_expr(owner, a, program_ctx, errors);
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        verify_ref_safe_in_expr(owner, v, program_ctx, errors);
      }
    }
    PerceusExprKind::StructFieldGet { target, .. }
    | PerceusExprKind::DynBox { value: target, .. }
    | PerceusExprKind::AnyBox { value: target, .. } => {
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
    }
    PerceusExprKind::AnyDowncast { boxed, target_ty, .. } => {
      verify_ref_safe_in_annotation(owner, target_ty.as_ref(), program_ctx, errors);
      verify_ref_safe_in_expr(owner, boxed, program_ctx, errors);
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
      for u in updates {
        verify_ref_safe_in_expr(owner, &u.value, program_ctx, errors);
      }
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        verify_ref_safe_in_expr(owner, p, program_ctx, errors);
      }
    }
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      verify_ref_safe_in_expr(owner, scrutinee, program_ctx, errors);
      for arm in arms {
        if let PerceusMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            verify_ref_safe_in_annotation(owner, b.ty.as_ref(), program_ctx, errors);
          }
        }
        verify_ref_safe_in_expr(owner, &arm.body, program_ctx, errors);
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        verify_ref_safe_in_expr(owner, k, program_ctx, errors);
        verify_ref_safe_in_expr(owner, v, program_ctx, errors);
      }
    }
    PerceusExprKind::Lambda { captures, func } => {
      for c in captures {
        verify_ref_safe_in_annotation(owner, c.ty.as_ref(), program_ctx, errors);
      }
      let lambda_owner = format!("{owner}::<lambda>");
      verify_ref_safe_in_fn(&lambda_owner, func, program_ctx, errors);
    }
    PerceusExprKind::ResetRef { target, value } => {
      if let Some(reason) = ref_payload_cycle_violation(value.ty.as_ref(), program_ctx) {
        let msg = format!("RefSafe violation on `reset!` value `{}`: {reason}", value.ty.to_brief_string());
        if !errors.iter().any(|e| e.owner == owner && e.message == msg) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: msg,
          });
        }
      }
      verify_ref_safe_in_expr(owner, target, program_ctx, errors);
      verify_ref_safe_in_expr(owner, value, program_ctx, errors);
    }
    PerceusExprKind::Literal(_)
    | PerceusExprKind::Local { .. }
    | PerceusExprKind::GlobalRef { .. }
    | PerceusExprKind::TypeValue(_)
    | PerceusExprKind::Opaque(_) => {}
  }
}

#[derive(Clone, Copy)]
struct VerifyCtx<'a> {
  program: Option<&'a PerceusProgram>,
  current_fn_param_ownerships: &'a [ParamOwnership],
}

fn reject_borrowed_expr(owner: &str, site: &str, expr: &PerceusExpr, errors: &mut Vec<PerceusVerifyError>) {
  if expr.borrowed {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("illegal borrowed expression in owned position ({site})"),
    });
  }
}

fn verify_standalone_expr(owner: &str, expr: &PerceusExpr, program: Option<&PerceusProgram>, errors: &mut Vec<PerceusVerifyError>) {
  let ctx = VerifyCtx {
    program,
    current_fn_param_ownerships: &[],
  };
  let state = VerifyState::default();
  reject_borrowed_expr(owner, "top-level expression", expr, errors);
  if let VerifyOutcome::Normal(end_state) = verify_expr(owner, expr, state, ctx, errors) {
    check_state_drained(owner, "top-level expression exit", &end_state, errors);
  }
}

/// Verify a single [`PerceusFn`] (optionally with captured outer locals).
pub fn verify_perceus_fn(owner: &str, func: &PerceusFn, captures: &[PerceusParam], errors: &mut Vec<PerceusVerifyError>) {
  verify_perceus_fn_in_program(owner, func, captures, None, errors);
}

fn verify_perceus_fn_in_program(
  owner: &str,
  func: &PerceusFn,
  captures: &[PerceusParam],
  program: Option<&PerceusProgram>,
  errors: &mut Vec<PerceusVerifyError>,
) {
  if func.body.is_empty() {
    return;
  }
  let mut state = VerifyState::default();
  let param_ownerships: Vec<ParamOwnership> = func.params.iter().map(|p| p.param_ownership).collect();
  for param in &func.params {
    if param.param_ownership.is_borrowed() {
      if !param.ownership.is_heap_managed() {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!(
            "UnboxedScalar parameter `{}` (idx {}) cannot be marked Borrowed",
            param.sym, param.idx
          ),
        });
      } else {
        state.borrowed_params.insert(param.local());
      }
    } else if param.ownership.is_heap_managed() {
      state.owned.insert(param.local(), 1);
    }
  }
  for param in func.rest_param.iter().chain(captures.iter()) {
    if param.param_ownership.is_borrowed() {
      errors.push(PerceusVerifyError {
        owner: owner.to_owned(),
        message: format!(
          "rest parameter or capture `{}` (idx {}) cannot be marked Borrowed",
          param.sym, param.idx
        ),
      });
    }
    if param.ownership.is_heap_managed() {
      state.owned.insert(param.local(), 1);
    }
  }
  if let Some(last) = func.body.last() {
    reject_borrowed_expr(owner, "function return", last, errors);
  }
  let ctx = VerifyCtx {
    program,
    current_fn_param_ownerships: &param_ownerships,
  };
  if let VerifyOutcome::Normal(end_state) = verify_sequence(owner, &func.body, state, ctx, errors) {
    check_state_drained(owner, "function exit", &end_state, errors);
  }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct VerifyState {
  /// Owned reference counts for currently-in-scope `HeapManaged` locals.
  owned: BTreeMap<PerceusLocal, usize>,
  /// Currently-in-scope `HeapManaged` borrowed parameters (`+0`, owned by caller).
  borrowed_params: BTreeSet<PerceusLocal>,
  /// Currently active `ReuseToken`s awaiting a matching `ReuseAlloc`.
  active_tokens: BTreeSet<ReuseToken>,
}

#[derive(Clone, Debug)]
enum VerifyOutcome {
  Normal(VerifyState),
  Diverged,
}

fn check_state_drained(owner: &str, site: &str, state: &VerifyState, errors: &mut Vec<PerceusVerifyError>) {
  for (local, &count) in &state.owned {
    if count > 0 {
      errors.push(PerceusVerifyError {
        owner: owner.to_owned(),
        message: format!(
          "leaked heap-managed local `{}` (idx {}) at {site} with remaining refcount {count}",
          local.sym, local.idx
        ),
      });
    }
  }
  for token in &state.active_tokens {
    errors.push(PerceusVerifyError {
      owner: owner.to_owned(),
      message: format!("leaked ReuseToken({}) at {site}", token.0),
    });
  }
}

fn verify_sequence(
  owner: &str,
  exprs: &[PerceusExpr],
  mut state: VerifyState,
  ctx: VerifyCtx<'_>,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  for expr in exprs {
    match verify_expr(owner, expr, state, ctx, errors) {
      VerifyOutcome::Normal(next) => state = next,
      VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
    }
  }
  VerifyOutcome::Normal(state)
}

fn verify_expr(
  owner: &str,
  expr: &PerceusExpr,
  mut state: VerifyState,
  ctx: VerifyCtx<'_>,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  match &expr.kind {
    PerceusExprKind::Dup { local, ty, body } => {
      if classify_ownership(ty.as_ref()).is_scalar() {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal Dup on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
        });
      } else if state.borrowed_params.contains(local) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal Dup on borrowed parameter `{}` (idx {})", local.sym, local.idx),
        });
      } else {
        let count = state.owned.get(local).copied().unwrap_or(0);
        if count == 0 {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("Dup on dropped/unowned local `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          state.owned.insert(local.clone(), count + 1);
        }
      }
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::Drop { local, ty, body } => {
      if classify_ownership(ty.as_ref()).is_scalar() {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal Drop on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
        });
      } else if state.borrowed_params.contains(local) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal Drop on borrowed parameter `{}` (idx {})", local.sym, local.idx),
        });
      } else {
        let count = state.owned.get(local).copied().unwrap_or(0);
        if count == 0 {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("double Drop or Drop on unowned local `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          state.owned.insert(local.clone(), count - 1);
        }
      }
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::DropReuse { local, ty, token, body } => {
      if classify_ownership(ty.as_ref()).is_scalar() {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal DropReuse on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
        });
      } else if state.borrowed_params.contains(local) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("illegal DropReuse on borrowed parameter `{}` (idx {})", local.sym, local.idx),
        });
      } else {
        let count = state.owned.get(local).copied().unwrap_or(0);
        if count == 0 {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("DropReuse on dropped/unowned local `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          state.owned.insert(local.clone(), count - 1);
        }
      }
      if !state.active_tokens.insert(*token) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("duplicate ReuseToken({}) introduced by DropReuse", token.0),
        });
      }
      verify_expr(owner, body, state, ctx, errors)
    }

    PerceusExprKind::ReuseAlloc { token, kind, .. } => {
      let next_state = match kind {
        ReuseAllocKind::StructUpdate { updates } => {
          let mut cur = state;
          for u in updates {
            reject_borrowed_expr(owner, "ReuseAlloc::StructUpdate", &u.value, errors);
            match verify_expr(owner, &u.value, cur, ctx, errors) {
              VerifyOutcome::Normal(s) => cur = s,
              VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
            }
          }
          cur
        }
        ReuseAllocKind::StructConstruct { fields, .. } => {
          let mut cur = state;
          for (_, v) in fields {
            reject_borrowed_expr(owner, "ReuseAlloc::StructConstruct", v, errors);
            match verify_expr(owner, v, cur, ctx, errors) {
              VerifyOutcome::Normal(s) => cur = s,
              VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
            }
          }
          cur
        }
        ReuseAllocKind::EnumConstruct { payloads, .. } => {
          for p in payloads {
            reject_borrowed_expr(owner, "ReuseAlloc::EnumConstruct", p, errors);
          }
          match verify_sequence(owner, payloads, state, ctx, errors) {
            VerifyOutcome::Normal(s) => s,
            VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
          }
        }
      };
      let mut final_state = next_state;
      if !final_state.active_tokens.remove(token) {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!("ReuseAlloc consumed inactive or unknown ReuseToken({})", token.0),
        });
      }
      VerifyOutcome::Normal(final_state)
    }

    PerceusExprKind::Literal(_) | PerceusExprKind::GlobalRef { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if expr.borrowed {
        if !expr.ownership.is_heap_managed() {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("borrowed flag set on UnboxedScalar local `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
          if !is_alive {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("borrowed use of dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
            });
          }
        }
      } else if expr.ownership.is_heap_managed() {
        if state.borrowed_params.contains(&local) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("consuming use of borrowed parameter `{}` (idx {})", local.sym, local.idx),
          });
        } else {
          let count = state.owned.get(&local).copied().unwrap_or(0);
          if count == 0 {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("use-after-drop/move of heap local `{}` (idx {})", local.sym, local.idx),
            });
          } else {
            state.owned.insert(local, count - 1);
          }
        }
      }
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::Let { binding, init, body } => {
      reject_borrowed_expr(owner, "Let init", init, errors);
      let mut after_init = match verify_expr(owner, init, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let local = binding.local();
      let saved_outer = after_init.owned.remove(&local);
      let saved_borrowed = after_init.borrowed_params.remove(&local);
      if binding.ownership.is_heap_managed() {
        after_init.owned.insert(local.clone(), 1);
      }

      match verify_sequence(owner, body, after_init, ctx, errors) {
        VerifyOutcome::Diverged => VerifyOutcome::Diverged,
        VerifyOutcome::Normal(mut after_body) => {
          if binding.ownership.is_heap_managed() {
            let rem = after_body.owned.remove(&local).unwrap_or(0);
            if rem > 0 {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!(
                  "leaked let-bound heap local `{}` (idx {}) with remaining refcount {rem}",
                  local.sym, local.idx
                ),
              });
            }
          }
          if let Some(outer_count) = saved_outer {
            after_body.owned.insert(local.clone(), outer_count);
          }
          if saved_borrowed {
            after_body.borrowed_params.insert(local);
          }
          VerifyOutcome::Normal(after_body)
        }
      }
    }

    PerceusExprKind::Do(items) => verify_sequence(owner, items, state, ctx, errors),

    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let after_cond = match verify_expr(owner, cond, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let then_out = verify_expr(owner, then_branch, after_cond.clone(), ctx, errors);
      let else_out = verify_expr(owner, else_branch, after_cond, ctx, errors);
      join_branch_outcomes(owner, "if branches", then_out, else_out, errors)
    }

    PerceusExprKind::Recur(args) => {
      if !ctx.current_fn_param_ownerships.is_empty() && ctx.current_fn_param_ownerships.len() == args.len() {
        for (i, arg) in args.iter().enumerate() {
          let expected_borrowed = ctx.current_fn_param_ownerships[i].is_borrowed();
          if arg.borrowed != expected_borrowed {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!(
                "Recur argument {i} borrow mismatch: expected borrowed={expected_borrowed}, got {}",
                arg.borrowed
              ),
            });
          }
          if expected_borrowed {
            let valid_borrow_local = matches!(
              &arg.kind,
              PerceusExprKind::Local { sym, idx } if state.borrowed_params.contains(&PerceusLocal::new(sym.clone(), *idx))
            );
            if !valid_borrow_local {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!("Recur argument {i} for Borrowed slot must be an unshadowed Borrowed parameter"),
              });
            }
          }
        }
      }
      let after_args = match verify_sequence(owner, args, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      check_state_drained(owner, "recur tail jump", &after_args, errors);
      VerifyOutcome::Diverged
    }

    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if let Some(program) = ctx.program
        && let Some(module) = program.modules.get(callee_ns)
        && let Some(def) = module.defs.get(callee_def)
        && let PerceusDefKind::Function(callee_fn) = &def.kind
        && callee_fn.params.len() == args.len()
      {
        for (i, arg) in args.iter().enumerate() {
          let expected_borrowed = callee_fn.params[i].param_ownership.is_borrowed();
          if arg.borrowed != expected_borrowed {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!(
                "CallDirect `{callee_ns}/{callee_def}` argument {i} borrow mismatch: expected borrowed={expected_borrowed}, got {}",
                arg.borrowed
              ),
            });
          }
        }
      } else {
        for arg in args {
          reject_borrowed_expr(owner, "CallDirect", arg, errors);
        }
      }
      verify_sequence(owner, args, state, ctx, errors)
    }

    PerceusExprKind::CallProc { proc, args } => {
      for (i, arg) in args.iter().enumerate() {
        if arg.borrowed && !proc_arg_supports_borrow(*proc, i, args.len()) {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("CallProc `{proc:?}` argument {i} does not support borrowed convention"),
          });
        }
      }
      verify_sequence(owner, args, state, ctx, errors)
    }

    PerceusExprKind::CallDynamic { callee, args } => {
      reject_borrowed_expr(owner, "CallDynamic callee", callee, errors);
      for arg in args {
        reject_borrowed_expr(owner, "CallDynamic arg", arg, errors);
      }
      let after_callee = match verify_expr(owner, callee, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, after_callee, ctx, errors)
    }

    PerceusExprKind::CallMethod { receiver, args, .. } => {
      reject_borrowed_expr(owner, "CallMethod receiver", receiver, errors);
      for arg in args {
        reject_borrowed_expr(owner, "CallMethod arg", arg, errors);
      }
      let after_recv = match verify_expr(owner, receiver, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, after_recv, ctx, errors)
    }

    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      reject_borrowed_expr(owner, "TraitCall receiver", receiver, errors);
      for arg in args {
        reject_borrowed_expr(owner, "TraitCall arg", arg, errors);
      }
      let s1 = match verify_expr(owner, trait_ref, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      let s2 = match verify_expr(owner, receiver, s1, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_sequence(owner, args, s2, ctx, errors)
    }

    PerceusExprKind::StructConstruct { fields, .. } => {
      let mut cur = state;
      for (_, val) in fields {
        reject_borrowed_expr(owner, "StructConstruct field", val, errors);
        match verify_expr(owner, val, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => cur = s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::StructFieldGet { target, .. } => {
      // Field projection on a `HeapManaged` local is a read-only borrow.
      if let PerceusExprKind::Local { sym, idx } = &target.kind
        && target.ownership.is_heap_managed()
      {
        let local = PerceusLocal::new(sym.clone(), *idx);
        let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
        if !is_alive {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!(
              "StructFieldGet borrow on dropped/unowned heap local `{}` (idx {})",
              local.sym, local.idx
            ),
          });
        }
        VerifyOutcome::Normal(state)
      } else {
        verify_expr(owner, target, state, ctx, errors)
      }
    }

    PerceusExprKind::StructFieldUpdate { target, updates } => {
      reject_borrowed_expr(owner, "StructFieldUpdate target", target, errors);
      let mut cur = match verify_expr(owner, target, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      for upd in updates {
        reject_borrowed_expr(owner, "StructFieldUpdate value", &upd.value, errors);
        match verify_expr(owner, &upd.value, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => cur = s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        reject_borrowed_expr(owner, "EnumConstruct payload", p, errors);
      }
      verify_sequence(owner, payloads, state, ctx, errors)
    }

    PerceusExprKind::Match { scrutinee, arms, .. } => {
      let after_scrut = if let PerceusExprKind::Local { sym, idx } = &scrutinee.kind
        && scrutinee.ownership.is_heap_managed()
      {
        let local = PerceusLocal::new(sym.clone(), *idx);
        let is_alive = state.owned.get(&local).copied().unwrap_or(0) > 0 || state.borrowed_params.contains(&local);
        if !is_alive {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!("Match on dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
          });
        }
        state
      } else {
        match verify_expr(owner, scrutinee, state, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        }
      };

      let mut joined: Option<VerifyOutcome> = None;
      for arm in arms {
        let mut arm_state = after_scrut.clone();
        let mut saved_outer: Vec<(PerceusLocal, Option<usize>, bool)> = Vec::new();
        let bound_params: &[PerceusParam] = match &arm.pattern {
          PerceusMatchPattern::Variant { bindings, .. } => bindings,
          PerceusMatchPattern::Wildcard => &[],
        };
        for b in bound_params {
          let local = b.local();
          let prev = arm_state.owned.remove(&local);
          let prev_borrowed = arm_state.borrowed_params.remove(&local);
          saved_outer.push((local.clone(), prev, prev_borrowed));
          if b.ownership.is_heap_managed() {
            arm_state.owned.insert(local, 1);
          }
        }

        let arm_out = match verify_expr(owner, &arm.body, arm_state, ctx, errors) {
          VerifyOutcome::Diverged => VerifyOutcome::Diverged,
          VerifyOutcome::Normal(mut end) => {
            for b in bound_params {
              if b.ownership.is_heap_managed() {
                let local = b.local();
                let rem = end.owned.remove(&local).unwrap_or(0);
                if rem > 0 {
                  errors.push(PerceusVerifyError {
                    owner: owner.to_owned(),
                    message: format!(
                      "leaked match binding `{}` (idx {}) with remaining refcount {rem}",
                      local.sym, local.idx
                    ),
                  });
                }
              }
            }
            for (local, prev, prev_borrowed) in saved_outer.into_iter().rev() {
              if let Some(count) = prev {
                end.owned.insert(local.clone(), count);
              }
              if prev_borrowed {
                end.borrowed_params.insert(local);
              }
            }
            VerifyOutcome::Normal(end)
          }
        };

        joined = Some(match joined {
          None => arm_out,
          Some(prev) => join_branch_outcomes(owner, "match arms", prev, arm_out, errors),
        });
      }

      joined.unwrap_or(VerifyOutcome::Normal(after_scrut))
    }

    PerceusExprKind::ListLiteral { elements, .. } | PerceusExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        reject_borrowed_expr(owner, "collection literal element", elem, errors);
      }
      verify_sequence(owner, elements, state, ctx, errors)
    }

    PerceusExprKind::MapLiteral { entries, .. } => {
      let mut cur = state;
      for (k, v) in entries {
        reject_borrowed_expr(owner, "MapLiteral key", k, errors);
        reject_borrowed_expr(owner, "MapLiteral value", v, errors);
        cur = match verify_expr(owner, k, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        };
        cur = match verify_expr(owner, v, cur, ctx, errors) {
          VerifyOutcome::Normal(s) => s,
          VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
        };
      }
      VerifyOutcome::Normal(cur)
    }

    PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => {
      reject_borrowed_expr(owner, "box operand", value, errors);
      verify_expr(owner, value, state, ctx, errors)
    }

    PerceusExprKind::AnyDowncast { boxed, .. } => {
      reject_borrowed_expr(owner, "AnyDowncast operand", boxed, errors);
      verify_expr(owner, boxed, state, ctx, errors)
    }

    PerceusExprKind::Lambda { captures, func } => {
      // Closure creation consumes one owned reference per heap-managed capture.
      for cap in captures {
        if cap.ownership.is_heap_managed() {
          let local = cap.local();
          if state.borrowed_params.contains(&local) {
            errors.push(PerceusVerifyError {
              owner: owner.to_owned(),
              message: format!("closure cannot capture borrowed parameter `{}` (idx {})", local.sym, local.idx),
            });
          } else {
            let count = state.owned.get(&local).copied().unwrap_or(0);
            if count == 0 {
              errors.push(PerceusVerifyError {
                owner: owner.to_owned(),
                message: format!("closure capture of dropped/unowned heap local `{}` (idx {})", local.sym, local.idx),
              });
            } else {
              state.owned.insert(local, count - 1);
            }
          }
        }
      }
      let lambda_owner = format!("{owner}::<lambda>");
      verify_perceus_fn_in_program(&lambda_owner, func, captures, ctx.program, errors);
      VerifyOutcome::Normal(state)
    }

    PerceusExprKind::ResetRef { target, value } => {
      reject_borrowed_expr(owner, "ResetRef target", target, errors);
      reject_borrowed_expr(owner, "ResetRef value", value, errors);
      let s1 = match verify_expr(owner, target, state, ctx, errors) {
        VerifyOutcome::Normal(s) => s,
        VerifyOutcome::Diverged => return VerifyOutcome::Diverged,
      };
      verify_expr(owner, value, s1, ctx, errors)
    }
  }
}

fn join_branch_outcomes(
  owner: &str,
  label: &str,
  a: VerifyOutcome,
  b: VerifyOutcome,
  errors: &mut Vec<PerceusVerifyError>,
) -> VerifyOutcome {
  match (a, b) {
    (VerifyOutcome::Diverged, other) | (other, VerifyOutcome::Diverged) => other,
    (VerifyOutcome::Normal(sa), VerifyOutcome::Normal(sb)) => {
      let mut all_locals: BTreeSet<PerceusLocal> = sa.owned.keys().cloned().collect();
      all_locals.extend(sb.owned.keys().cloned());
      for local in all_locals {
        let ca = sa.owned.get(&local).copied().unwrap_or(0);
        let cb = sb.owned.get(&local).copied().unwrap_or(0);
        if ca != cb {
          errors.push(PerceusVerifyError {
            owner: owner.to_owned(),
            message: format!(
              "unbalanced ownership across {label} for local `{}` (idx {}): {ca} vs {cb}",
              local.sym, local.idx
            ),
          });
        }
      }
      if sa.active_tokens != sb.active_tokens {
        errors.push(PerceusVerifyError {
          owner: owner.to_owned(),
          message: format!(
            "unbalanced ReuseTokens across {label}: {:?} vs {:?}",
            sa.active_tokens, sb.active_tokens
          ),
        });
      }
      VerifyOutcome::Normal(sa)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::call_stack::CallStackList;
  use crate::program;
  use crate::runner::preprocess;
  use crate::typed_ir::lower_compiled_program;
  use std::cell::RefCell;

  fn compile_and_lower_perceus(snapshot_text: &str, ns: &str, defs: &[&str]) -> PerceusProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "unexpected preprocess warnings in {ns}: {project_warnings:?}"
    );

    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    lower_perceus_program(&typed)
  }

  fn get_fn<'a>(prog: &'a PerceusProgram, ns: &str, name: &str) -> &'a PerceusFn {
    match &prog.modules[ns].defs[name].kind {
      PerceusDefKind::Function(f) => f,
      other => panic!("expected Function for {ns}/{name}, got {other:?}"),
    }
  }

  fn expr_contains(expr: &PerceusExpr, pred: &dyn Fn(&PerceusExpr) -> bool) -> bool {
    if pred(expr) {
      return true;
    }
    match &expr.kind {
      PerceusExprKind::Literal(_)
      | PerceusExprKind::Local { .. }
      | PerceusExprKind::GlobalRef { .. }
      | PerceusExprKind::TypeValue(_)
      | PerceusExprKind::Opaque(_) => false,
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
        expr_contains(body, pred)
      }
      PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
        ReuseAllocKind::StructUpdate { updates } => updates.iter().any(|u| expr_contains(&u.value, pred)),
        ReuseAllocKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
        ReuseAllocKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
      },
      PerceusExprKind::Let { init, body, .. } => expr_contains(init, pred) || body.iter().any(|e| expr_contains(e, pred)),
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => expr_contains(cond, pred) || expr_contains(then_branch, pred) || expr_contains(else_branch, pred),
      PerceusExprKind::Recur(args)
      | PerceusExprKind::Do(args)
      | PerceusExprKind::CallDirect { args, .. }
      | PerceusExprKind::CallProc { args, .. } => args.iter().any(|e| expr_contains(e, pred)),
      PerceusExprKind::CallDynamic { callee, args } => expr_contains(callee, pred) || args.iter().any(|e| expr_contains(e, pred)),
      PerceusExprKind::CallMethod { receiver, args, .. } => {
        expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred))
      }
      PerceusExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => expr_contains(trait_ref, pred) || expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
      PerceusExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
      PerceusExprKind::StructFieldGet { target, .. } => expr_contains(target, pred),
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        expr_contains(target, pred) || updates.iter().any(|u| expr_contains(&u.value, pred))
      }
      PerceusExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
      PerceusExprKind::Match { scrutinee, arms, .. } => {
        expr_contains(scrutinee, pred) || arms.iter().any(|a| expr_contains(&a.body, pred))
      }
      PerceusExprKind::ListLiteral { elements, .. } | PerceusExprKind::SetLiteral { elements, .. } => {
        elements.iter().any(|e| expr_contains(e, pred))
      }
      PerceusExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains(k, pred) || expr_contains(v, pred)),
      PerceusExprKind::DynBox { value, .. } | PerceusExprKind::AnyBox { value, .. } => expr_contains(value, pred),
      PerceusExprKind::AnyDowncast { boxed, .. } => expr_contains(boxed, pred),
      PerceusExprKind::Lambda { func, .. } => func.body.iter().any(|e| expr_contains(e, pred)),
      PerceusExprKind::ResetRef { target, value } => expr_contains(target, pred) || expr_contains(value, pred),
    }
  }

  #[test]
  fn ownership_classification_separates_scalars_and_heap_types() {
    use crate::calcit::CalcitNumericRefinement;

    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Number), RcOwnershipClass::UnboxedScalar);
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char)),
      RcOwnershipClass::UnboxedScalar
    );
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Bool), RcOwnershipClass::UnboxedScalar);
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Tag), RcOwnershipClass::UnboxedScalar);
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Unit), RcOwnershipClass::UnboxedScalar);
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Never), RcOwnershipClass::UnboxedScalar);

    assert_eq!(classify_ownership(&CalcitTypeAnnotation::String), RcOwnershipClass::HeapManaged);
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      RcOwnershipClass::HeapManaged
    );
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::Number)
      )),
      RcOwnershipClass::HeapManaged
    );
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tag))),
      RcOwnershipClass::HeapManaged
    );
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Any), RcOwnershipClass::HeapManaged);
    assert_eq!(classify_ownership(&CalcitTypeAnnotation::Buffer), RcOwnershipClass::HeapManaged);
    let sample_trait = Arc::new(CalcitTrait::new_reference("calcit.core/Debug"));
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::Trait(sample_trait.clone())),
      RcOwnershipClass::HeapManaged
    );
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::TraitSet(Arc::new(vec![sample_trait]))),
      RcOwnershipClass::HeapManaged
    );
    assert_eq!(
      classify_ownership(&CalcitTypeAnnotation::Ref(
        Arc::new(CalcitTypeAnnotation::Number),
        Default::default()
      )),
      RcOwnershipClass::HeapManaged
    );
  }

  #[test]
  fn pure_scalar_functions_emit_zero_dups_drops_and_reuses() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-scalar)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.scalar/main!) (:mode :native) (:reload-fn 'demo.scalar/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.scalar
    %{} 'FileEntry
      :defs $ {}
        'add-and-branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-and-branch (x y flag)
            let
                sum $ &+ x y
              if flag (&+ sum x) (&- sum y)
          :examples $ []
          :schema $ quote $ Fn Number Number Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            add-and-branch 10 20 true
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalar
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.scalar", &["add-and-branch", "main!"]);
    verify_perceus_program(&perceus).expect("scalar Perceus program must verify");

    let add_fn = get_fn(&perceus, "demo.scalar", "add-and-branch");
    assert_eq!(add_fn.stats.total_dups, 0);
    assert_eq!(add_fn.stats.total_drops, 0);
    assert_eq!(add_fn.stats.total_reuses, 0);
    assert!(
      add_fn.stats.scalar_elided_ops > 0,
      "expected scalar elision count to record skipped scalar RC ops"
    );
    assert_eq!(perceus.stats.total_dups, 0);
    assert_eq!(perceus.stats.total_drops, 0);
    assert_eq!(perceus.stats.total_reuses, 0);
  }

  #[test]
  fn last_use_struct_update_lowers_to_inplace_reuse_with_zero_dups() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.reuse/main!) (:mode :native) (:reload-fn 'demo.reuse/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.reuse
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
              :x p2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.reuse
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.reuse", &["Point", "move-point", "main!"]);
    verify_perceus_program(&perceus).expect("in-place reuse program must verify");

    let move_fn = get_fn(&perceus, "demo.reuse", "move-point");
    assert_eq!(move_fn.stats.total_dups, 0, "last-use struct update should emit 0 dups");
    assert_eq!(move_fn.stats.total_drops, 0, "reused struct should not need extra drops");
    assert_eq!(
      move_fn.stats.total_reuses, 2,
      "both &struct:assoc and &struct:with should lower to in-place ReuseAlloc"
    );
    assert!(
      move_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::ReuseAlloc { .. }))),
      "expected ReuseAlloc in move-point"
    );
    assert!(
      !move_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::StructFieldUpdate { .. }))),
      "last-use struct updates should all be lowered to ReuseAlloc"
    );
  }

  #[test]
  fn multi_use_struct_update_emits_dup_and_fresh_allocation_instead_of_reuse() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-multiuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.multi/main!) (:mode :native) (:reload-fn 'demo.multi/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.multi
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'update-keep-original $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-keep-original (p)
            let
                p2 $ &struct:assoc p :x 99
              &+ (:x p) (:x p2)
          :examples $ []
          :schema $ quote $ Fn Point (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            update-keep-original (Point :x 1 :y 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.multi
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.multi", &["Point", "update-keep-original", "main!"]);
    verify_perceus_program(&perceus).expect("multi-use struct update must verify");

    let upd_fn = get_fn(&perceus, "demo.multi", "update-keep-original");
    assert_eq!(
      upd_fn.stats.total_reuses, 0,
      "original struct `p` is still live afterward, so in-place reuse MUST NOT trigger"
    );
    assert_eq!(upd_fn.stats.total_dups, 1, "expected 1 Dup for multi-use struct `p`");
    assert_eq!(upd_fn.stats.total_drops, 2, "both `p` and `p2` must be dropped after field reads");
    assert!(
      upd_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|n| matches!(n.kind, PerceusExprKind::StructFieldUpdate { .. }))),
      "multi-use update must stay a fresh StructFieldUpdate"
    );
  }

  #[test]
  fn asymmetric_if_and_match_branches_balance_drops_and_reuse_enums() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-branches)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.branches/main!) (:mode :native) (:reload-fn 'demo.branches/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.branches
    %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'pick-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-str (flag a b)
            if flag a b
          :examples $ []
          :schema $ quote $ Fn Bool String String (-> String)
        'grow-shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-shape (s fallback)
            match s
              (:circle r) (Shape :circle (&+ r 1))
              (:rect w h) fallback
          :examples $ []
          :schema $ quote $ Fn Shape Shape (-> Shape)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                chosen $ pick-str true |left |right
                s $ grow-shape (Shape :circle 3) (Shape :rect 1 2)
              match s
                (:circle r) (&+ r (&str:count chosen))
                (:rect w h) (&+ w h)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.branches
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.branches", &["Shape", "pick-str", "grow-shape", "main!"]);
    verify_perceus_program(&perceus).expect("asymmetric if/match program must verify");

    let pick_fn = get_fn(&perceus, "demo.branches", "pick-str");
    assert_eq!(pick_fn.stats.total_dups, 0);
    assert_eq!(
      pick_fn.stats.total_drops, 2,
      "each branch of `if flag a b` must drop the unchosen heap string"
    );

    let grow_fn = get_fn(&perceus, "demo.branches", "grow-shape");
    assert_eq!(grow_fn.stats.total_dups, 0);
    assert_eq!(
      grow_fn.stats.total_reuses, 1,
      "(:circle r) arm should reuse scrutinized Shape in-place"
    );
    assert_eq!(
      grow_fn.stats.total_drops, 2,
      "(:circle r) arm drops unused `fallback` and (:rect w h) arm drops unused `s`"
    );
  }

  #[test]
  fn recur_loop_with_heap_accumulators_verifies_with_balanced_ownership() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-recur)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.recur/main!) (:mode :native) (:reload-fn 'demo.recur/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.recur
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'repeat-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn repeat-str (n acc suffix)
            if (&<= n 0) acc
              recur (&- n 1) (&str:concat acc suffix) suffix
          :examples $ []
          :schema $ quote $ Fn Number String String (-> String)
        'step-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-point (n p)
            if (&<= n 0) p
              recur (&- n 1) (&struct:assoc p :x (&+ (:x p) 1))
          :examples $ []
          :schema $ quote $ Fn Number Point (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ repeat-str 3 |a |b
                p $ step-point 5 (Point :x 0 :y 0)
              &+ (&str:count s) (:x p)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.recur
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.recur", &["Point", "repeat-str", "step-point", "main!"]);
    verify_perceus_program(&perceus).expect("recur loops with heap accumulators must verify");

    let repeat_fn = get_fn(&perceus, "demo.recur", "repeat-str");
    assert_eq!(
      repeat_fn.params[2].param_ownership,
      ParamOwnership::Borrowed,
      "`suffix` should be automatically inferred as @borrow across concat and recur"
    );
    assert_eq!(repeat_fn.stats.borrowed_params, 1);
    assert_eq!(
      repeat_fn.stats.total_dups, 0,
      "borrowed `suffix` eliminates per-iteration Dup in repeat-str"
    );
    assert_eq!(
      repeat_fn.stats.total_drops, 0,
      "borrowed `suffix` eliminates base-case Drop in repeat-str"
    );

    let step_fn = get_fn(&perceus, "demo.recur", "step-point");
    assert_eq!(
      step_fn.params[1].param_ownership,
      ParamOwnership::Owned,
      "Invariant B: reuse candidate `p` must remain Owned for in-place DropReuse"
    );
    assert_eq!(step_fn.stats.total_dups, 0);
    assert_eq!(step_fn.stats.total_drops, 0);
    assert_eq!(
      step_fn.stats.total_reuses, 1,
      "recur loop updating unique Point should reuse its allocation in-place"
    );
  }

  #[test]
  fn verifier_rejects_use_after_drop_and_unbalanced_branches() {
    let str_ty = Arc::new(CalcitTypeAnnotation::String);
    let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);
    let x_local = PerceusLocal::new(Arc::from("x"), 1);

    // 1. Use-after-drop
    let bad_uaf = PerceusFn {
      params: vec![PerceusParam {
        sym: Arc::from("x"),
        idx: 1,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Owned,
      }],
      rest_param: None,
      return_ty: str_ty.clone(),
      body: vec![PerceusExpr::new(
        str_ty.clone(),
        PerceusExprKind::Drop {
          local: x_local,
          ty: str_ty.clone(),
          body: Box::new(PerceusExpr::new(
            str_ty.clone(),
            PerceusExprKind::Local {
              sym: Arc::from("x"),
              idx: 1,
            },
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut uaf_errors = Vec::new();
    verify_perceus_fn("test/uaf", &bad_uaf, &[], &mut uaf_errors);
    assert!(
      uaf_errors.iter().any(|e| e.message.contains("use-after-drop")),
      "expected use-after-drop error, got: {uaf_errors:?}"
    );

    // 2. Unbalanced branches (then consumes x, else leaks x)
    let bad_branch = PerceusFn {
      params: vec![
        PerceusParam {
          sym: Arc::from("flag"),
          idx: 0,
          ty: bool_ty.clone(),
          ownership: RcOwnershipClass::UnboxedScalar,
          param_ownership: ParamOwnership::Owned,
        },
        PerceusParam {
          sym: Arc::from("x"),
          idx: 1,
          ty: str_ty.clone(),
          ownership: RcOwnershipClass::HeapManaged,
          param_ownership: ParamOwnership::Owned,
        },
      ],
      rest_param: None,
      return_ty: str_ty.clone(),
      body: vec![PerceusExpr::new(
        str_ty.clone(),
        PerceusExprKind::If {
          cond: Box::new(PerceusExpr::new(
            bool_ty,
            PerceusExprKind::Local {
              sym: Arc::from("flag"),
              idx: 0,
            },
          )),
          then_branch: Box::new(PerceusExpr::new(
            str_ty.clone(),
            PerceusExprKind::Local {
              sym: Arc::from("x"),
              idx: 1,
            },
          )),
          else_branch: Box::new(PerceusExpr::new(
            str_ty,
            PerceusExprKind::Literal(TypedLiteral::Str(Arc::from("other"))),
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut branch_errors = Vec::new();
    verify_perceus_fn("test/unbalanced", &bad_branch, &[], &mut branch_errors);
    assert!(
      branch_errors.iter().any(|e| e.message.contains("unbalanced ownership")),
      "expected unbalanced ownership error, got: {branch_errors:?}"
    );

    // 3. Illegal Dup on UnboxedScalar & leaked ReuseToken
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let bad_scalar_dup = PerceusFn {
      params: vec![PerceusParam {
        sym: Arc::from("n"),
        idx: 2,
        ty: num_ty.clone(),
        ownership: RcOwnershipClass::UnboxedScalar,
        param_ownership: ParamOwnership::Owned,
      }],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![PerceusExpr::new(
        num_ty.clone(),
        PerceusExprKind::Dup {
          local: PerceusLocal::new(Arc::from("n"), 2),
          ty: num_ty.clone(),
          body: Box::new(PerceusExpr::new(
            num_ty,
            PerceusExprKind::Local {
              sym: Arc::from("n"),
              idx: 2,
            },
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut scalar_errors = Vec::new();
    verify_perceus_fn("test/scalar-dup", &bad_scalar_dup, &[], &mut scalar_errors);
    assert!(
      scalar_errors.iter().any(|e| e.message.contains("illegal Dup on UnboxedScalar")),
      "expected illegal Dup on UnboxedScalar error, got: {scalar_errors:?}"
    );

    let bad_leaked_token = PerceusFn {
      params: vec![PerceusParam {
        sym: Arc::from("s"),
        idx: 3,
        ty: Arc::new(CalcitTypeAnnotation::String),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Owned,
      }],
      rest_param: None,
      return_ty: Arc::new(CalcitTypeAnnotation::Number),
      body: vec![PerceusExpr::new(
        Arc::new(CalcitTypeAnnotation::Number),
        PerceusExprKind::DropReuse {
          local: PerceusLocal::new(Arc::from("s"), 3),
          ty: Arc::new(CalcitTypeAnnotation::String),
          token: ReuseToken(7),
          body: Box::new(PerceusExpr::new(
            Arc::new(CalcitTypeAnnotation::Number),
            PerceusExprKind::Literal(TypedLiteral::Number(1.0)),
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut token_errors = Vec::new();
    verify_perceus_fn("test/leaked-token", &bad_leaked_token, &[], &mut token_errors);
    assert!(
      token_errors.iter().any(|e| e.message.contains("leaked ReuseToken(7)")),
      "expected leaked ReuseToken error, got: {token_errors:?}"
    );
  }

  #[test]
  fn lambda_captures_collections_traits_and_boxing_verify_cleanly() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-full)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.full/main!) (:mode :native) (:reload-fn 'demo.full/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.full
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:impls Describable)
          :examples $ []
          :schema nil
        'Item:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Item Describable
            .describe $ fn (self)
              hint-fn $ Fn Item (-> String)
              :label self
          :examples $ []
          :schema nil
        'make-adder-closure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-adder-closure (prefix)
            let
                f $ fn (s)
                  hint-fn $ Fn String (-> String)
                  &str:concat prefix s
              &+ (&str:count prefix) (&str:count (f |!))
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'box-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-roundtrip (label)
            let
                item $ Item :label label
                dyn-obj $ dyn:box item Describable
                desc $ &trait-call Describable :describe dyn-obj
                boxed $ any:box desc
                unboxed $ any:downcast boxed String
                items $ [] |a |b
                tags $ #{} :x :y
                scores $ &{} :k 1
              match unboxed
                (:some txt) (&+ (&+ (&str:count txt) (&list:count items)) (&+ (&set:count tags) (&map:count scores)))
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (make-adder-closure |hi:) (box-roundtrip |ok)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.full
"#;
    let perceus = compile_and_lower_perceus(
      snapshot_text,
      "demo.full",
      &[
        "Describable",
        "Item",
        "Item:Describable",
        "make-adder-closure",
        "box-roundtrip",
        "main!",
      ],
    );
    verify_perceus_program(&perceus).expect("lambda captures, collections, traits, and boxing must verify");

    let closure_fn = get_fn(&perceus, "demo.full", "make-adder-closure");
    assert!(
      closure_fn.stats.total_dups >= 1,
      "capturing `prefix` while still using it afterward must emit Dup"
    );
    assert!(
      closure_fn.body.iter().any(|e| expr_contains(
        e,
        &|n| matches!(&n.kind, PerceusExprKind::Lambda { captures, .. } if captures.iter().any(|c| c.sym.as_ref() == "prefix"))
      )),
      "expected Lambda to record captured `prefix`"
    );
  }

  #[test]
  fn lowers_homogeneous_and_heterogeneous_tuples_soundly_in_perceus() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-tuples)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.tuples/main!) (:mode :native) (:reload-fn 'demo.tuples/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.tuples
    %{} 'FileEntry
      :defs $ {}
        'make-homo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-homo (a b)
            [] a b
          :examples $ []
          :schema $ quote $ Fn String String (-> (Tuple String String))
        'make-hetero $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-hetero (s n)
            [] s n
          :examples $ []
          :schema $ quote $ Fn String Number (-> (Tuple String Number))
        'read-both $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-both (label count-val)
            let
                homo $ make-homo label |!
                hetero $ make-hetero (nth homo 0) count-val
              &+ (&str:count (nth hetero 0)) (nth hetero 1)
          :examples $ []
          :schema $ quote $ Fn String Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            read-both |hello 42.5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.tuples
"#;
    let perceus = compile_and_lower_perceus(snapshot_text, "demo.tuples", &["make-homo", "make-hetero", "read-both", "main!"]);
    verify_perceus_program(&perceus).expect("both homogeneous and heterogeneous tuples must verify in Perceus IR");

    let homo_fn = get_fn(&perceus, "demo.tuples", "make-homo");
    assert!(
      homo_fn.body.iter().any(|e| expr_contains(
        e,
        &|n| matches!(&n.kind, PerceusExprKind::ListLiteral { elem_ty, .. } if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::String))
      )),
      "homogeneous Tuple<String, String> must lower to ListLiteral with elem_ty String"
    );

    let hetero_fn = get_fn(&perceus, "demo.tuples", "make-hetero");
    assert!(
      hetero_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
        &n.kind,
        PerceusExprKind::CallDirect { callee_ns, callee_def, .. }
          if callee_ns.as_ref() == crate::calcit::CORE_NS && callee_def.as_ref() == "&tuple"
      ))),
      "heterogeneous Tuple<String, Number> must lower to CallDirect `&tuple` rather than unsound ListLiteral"
    );

    let read_fn = get_fn(&perceus, "demo.tuples", "read-both");
    assert!(
      read_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
        &n.kind,
        PerceusExprKind::CallProc {
          proc: crate::calcit::CalcitProc::NativeListNth,
          ..
        }
      ))),
      "homogeneous TupleNth must lower to CallProc NativeListNth"
    );
    assert!(
      read_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
        &n.kind,
        PerceusExprKind::CallDirect { callee_ns, callee_def, .. }
          if callee_ns.as_ref() == crate::calcit::CORE_NS && callee_def.as_ref() == "&tuple:nth"
      ))),
      "heterogeneous TupleNth must lower to CallDirect `&tuple:nth`"
    );
  }

  #[test]
  fn let_bound_method_result_narrowed_by_assert_traits_and_assert_type_verifies_without_leak() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-let-trait-leak)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.method/main!) (:mode :native) (:reload-fn 'demo.method/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.method
    %{} 'FileEntry
      :defs $ {}
        'NumTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait NumTrait (.inc AnyFn) (.show AnyFn)
          :examples $ []
          :schema $ quote Trait
        'NumBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum NumBox (:number Number) (:impls NumTrait)
          :examples $ []
          :schema $ quote EnumDef
        'Num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumBox NumTrait
            .inc $ fn (x) (update x 1 inc)
            .show $ fn (x)
              str $ &enum:nth x 1
          :examples $ []
          :schema $ quote Impl
        'PairBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum PairBox (:pair String String) (:empty)
          :examples $ []
          :schema $ quote EnumDef
        'wrap-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro wrap-id (x)
            quasiquote ~x
          :examples $ []
          :schema $ quote $ Macro Syntax
            -> $ Expr Dynamic
        'test-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-method ()
            let
                a0 $ NumBox :number 0
              assert-traits a0 NumTrait calcit.core/Debug
              let
                  a1 $ .inc a0
                assert-type a1 NumBox
                assert-traits a1 NumTrait calcit.core/Debug
                let
                    a2 $ .inc a1
                  assert-traits a2 NumTrait calcit.core/Debug
                  assert= (NumBox :number 2) a2
                  assert= |1 $ .show a1
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'narrow-and-shadow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn narrow-and-shadow (dyn-val p)
            let
                y dyn-val
              assert-type y Number
              let
                  base $ &+ y y
                  shadowed $ let
                      y |inner
                    &str:count y
                  wild $ match p
                    (:pair _ _) 1
                    (:empty) 0
                &+ (&+ base shadowed) wild
          :examples $ []
          :schema $ quote $ Fn Dynamic PairBox (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            test-method
            narrow-and-shadow 21 (PairBox :pair |a |b)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.method
"#;
    let perceus = compile_and_lower_perceus(
      snapshot_text,
      "demo.method",
      &[
        "NumTrait",
        "NumBox",
        "Num",
        "PairBox",
        "wrap-id",
        "test-method",
        "narrow-and-shadow",
        "main!",
      ],
    );
    verify_perceus_program(&perceus).expect("Let binding narrowed by assert-traits/assert-type must verify without leaks");

    let method_fn = get_fn(&perceus, "demo.method", "test-method");
    assert!(
      method_fn.body.iter().any(|e| expr_contains(
        e,
        &|n| matches!(&n.kind, PerceusExprKind::Dup { local, .. } if local.sym.as_ref() == "a2")
      )),
      "multi-use let-bound heap local `a2` narrowed to TraitSet must emit Dup before first consumption"
    );
  }

  #[test]
  fn real_project_snapshots_verify_with_zero_perceus_errors() {
    fn noop_log(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, crate::calcit::CalcitErr> {
      Ok(Calcit::Unit)
    }

    let _guard = program::lock_program_test_state();
    let log_sig = crate::ProcTypeSignature {
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(crate::calcit::DYNAMIC_TYPE.clone()))],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
    };
    for name in ["echo", "println", "eprintln"] {
      crate::builtins::register_import_proc_with_descriptor(
        name,
        noop_log,
        crate::builtins::RegisteredProcDescriptor {
          tags: HashSet::from([EdnTag::new("log"), EdnTag::new("io")]),
          type_signature: Some(log_sig.clone()),
          ..Default::default()
        },
      );
    }

    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let module_folder = repo_root.join(".calcit-Test-Modules-Unused");

    for rel_path in [
      "calcit/test.cirru",
      "calcit/test-wasm.cirru",
      "examples/wasi-command/calcit.cirru",
      "examples/wasmcloud-http/calcit.cirru",
      "examples/wasi-http-db/calcit.cirru",
    ] {
      let full_path = repo_root.join(rel_path);
      let base_dir = full_path.parent().expect("snapshot parent");
      let loaded = crate::load_module_with_sources(full_path.to_str().expect("utf8 path"), base_dir, &module_folder)
        .unwrap_or_else(|e| panic!("load {rel_path} failed: {e}"));
      let mut snap = loaded.snapshot;

      // Determine target project namespaces from the root snapshot file itself (matching `analyze typed-ir`).
      let mut raw = std::fs::read_to_string(&full_path).expect("read root snapshot");
      crate::strip_shebang(&mut raw);
      let root_edn = cirru_edn::parse(&raw).expect("parse root snapshot");
      let root_snap =
        crate::snapshot::load_snapshot_data(&root_edn, full_path.to_str().expect("utf8 path")).expect("load root snapshot");
      let target_ns_set: HashSet<String> = root_snap.files.keys().filter(|ns| !ns.ends_with(".$meta")).cloned().collect();
      let all_project_ns: HashSet<String> = snap.files.keys().cloned().collect();

      let core = crate::load_core_snapshot().expect("load core snapshot");
      for (core_ns, file) in core.files {
        snap.files.entry(core_ns).or_insert(file);
      }

      preprocess::set_project_namespaces(&all_project_ns);
      if let Ok(entry) = snap.active_entry() {
        program::configure_entry_target(entry.target);
      }
      {
        let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
        *data = program::extract_program_data(&snap).expect("extract program data");
      }

      let core_warnings = RefCell::new(vec![]);
      preprocess::ensure_ns_def_compiled(
        crate::calcit::CORE_NS,
        crate::calcit::BUILTIN_IMPLS_ENTRY,
        &core_warnings,
        &CallStackList::default(),
      )
      .expect("bootstrap core impls");

      let warnings = RefCell::new(vec![]);
      let mut sorted_ns: Vec<&String> = target_ns_set.iter().collect();
      sorted_ns.sort();
      for ns in sorted_ns {
        if let Some(file) = root_snap.files.get(ns) {
          let mut def_names: Vec<&String> = file.defs.keys().collect();
          def_names.sort();
          for def_name in def_names {
            preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &CallStackList::default())
              .unwrap_or_else(|e| panic!("preprocess {rel_path} `{ns}/{def_name}` failed: {e}"));
          }
        }
      }

      let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
      let typed = lower_compiled_program(&compiled, Some(&target_ns_set))
        .unwrap_or_else(|e| panic!("lower_compiled_program {rel_path} failed: {e}"));
      let perceus = lower_perceus_program(&typed);
      if let Err(errors) = verify_perceus_program(&perceus) {
        panic!("expected 0 Perceus verification errors on `{rel_path}`, got: {errors:?}");
      }
      if rel_path == "examples/wasi-command/calcit.cirru" {
        assert!(
          perceus.stats.total_reuses >= 1,
          "expected StructConstruct in-place reuse on `examples/wasi-command/calcit.cirru`, got {:?}",
          perceus.stats
        );
      }
    }
    program::configure_entry_target(None);
  }

  #[test]
  fn cross_namespace_enums_and_structs_with_same_short_name_never_unsoundly_reuse() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-cross-ns)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bridge/main!) (:mode :native) (:reload-fn 'demo.bridge/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'ns1.wire $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping) (:pong)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:id Number) (:tag String)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns1.wire
    'ns2.wire $ %{} 'FileEntry
      :defs $ {}
        'Msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Msg (:ping Number Number Number) (:pong)
          :examples $ []
          :schema nil
        'Packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Packet (:id Number) (:tag String)
          :examples $ []
          :schema nil
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns ns2.wire
    'demo.bridge $ %{} 'FileEntry
      :defs $ {}
        'convert-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn convert-msg (m)
            match m
              (:ping) (ns2.wire/Msg :ping 10 20 30)
              (:pong) (ns2.wire/Msg :pong)
          :examples $ []
          :schema $ quote $ Fn ns1.wire/Msg (-> ns2.wire/Msg)
        'convert-packet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn convert-packet (p)
            ns2.wire/Packet :id (&+ (:id p) 1) :tag (:tag p)
          :examples $ []
          :schema $ quote $ Fn ns1.wire/Packet (-> ns2.wire/Packet)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m2 $ convert-msg (ns1.wire/Msg :ping)
                p2 $ convert-packet (ns1.wire/Packet :id 4 :tag |ok)
              match m2
                (:ping a b c) (&+ (&+ a b) (&+ c (:id p2)))
                (:pong) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bridge
          :require
            ns1.wire :as ns1.wire
            ns2.wire :as ns2.wire
"#;

    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from(["ns1.wire".to_owned(), "ns2.wire".to_owned(), "demo.bridge".to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for (ns, def) in [
      ("ns1.wire", "Msg"),
      ("ns1.wire", "Packet"),
      ("ns2.wire", "Msg"),
      ("ns2.wire", "Packet"),
      ("demo.bridge", "convert-msg"),
      ("demo.bridge", "convert-packet"),
      ("demo.bridge", "main!"),
    ] {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()).expect("preprocess def");
    }
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    let perceus = lower_perceus_program(&typed);
    verify_perceus_program(&perceus).expect("cross-ns conversion must verify");

    let conv_msg = get_fn(&perceus, "demo.bridge", "convert-msg");
    assert_eq!(
      conv_msg.stats.total_reuses, 0,
      "cross-namespace `ns1.wire/Msg` (16B) -> `ns2.wire/Msg` (40B) MUST NEVER reuse in place"
    );
    let conv_pkt = get_fn(&perceus, "demo.bridge", "convert-packet");
    assert_eq!(
      conv_pkt.stats.total_reuses, 0,
      "cross-namespace `ns1.wire/Packet` -> `ns2.wire/Packet` MUST NEVER reuse across distinct definitions"
    );
  }

  #[test]
  fn struct_construct_and_enum_construct_hoist_borrows_for_inplace_reuse() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-hoist-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.hoist/main!) (:mode :native) (:reload-fn 'demo.hoist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.hoist
    %{} 'FileEntry
      :defs $ {}
        'Manifest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Manifest (:name String) (:enabled Bool) (:revision Number)
          :examples $ []
          :schema nil
        'Step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Step (:val Number) (:done Number)
          :examples $ []
          :schema nil
        'rebuild-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-direct (prefix m rev)
            Manifest :name (&str:concat prefix (:name m)) :enabled (:enabled m) :revision rev
          :examples $ []
          :schema $ quote $ Fn String Manifest Number (-> Manifest)
        'rebuild-let-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebuild-let-result (prefix m)
            let
                name $ :name m
                rev $ :revision m
              if (&< rev 0)
                Result :err |bad
                Result :ok $ Manifest :name (&str:concat prefix name) :enabled (:enabled m) :revision (&+ rev 1)
          :examples $ []
          :schema $ quote $ Fn String Manifest (-> (Result Manifest String))
        'advance-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-step (s)
            match s
              (:val x)
                Step :done $ &+ x
                  match s
                    (:val y) y
                    (:done z) z
              (:done z) (Step :done z)
          :examples $ []
          :schema $ quote $ Fn Step (-> Step)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m1 $ rebuild-direct |pre- (Manifest :name |app :enabled true :revision 1) 2
                res $ rebuild-let-result |prod- m1
                st $ advance-step (Step :val 5)
              match res
                (:ok m2)
                  match st
                    (:val v) v
                    (:done d) (&+ d (:revision m2))
                (:err _) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.hoist
"#;
    let perceus = compile_and_lower_perceus(
      snapshot_text,
      "demo.hoist",
      &["Manifest", "Step", "rebuild-direct", "rebuild-let-result", "advance-step", "main!"],
    );
    verify_perceus_program(&perceus).expect("hoisted StructConstruct & EnumConstruct reuse must verify with 0 errors");

    let direct_fn = get_fn(&perceus, "demo.hoist", "rebuild-direct");
    assert_eq!(direct_fn.stats.total_reuses, 1);
    assert!(
      direct_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
        &n.kind,
        PerceusExprKind::ReuseAlloc {
          kind: ReuseAllocKind::StructConstruct { .. },
          ..
        }
      ))),
      "rebuild-direct must emit ReuseAlloc(StructConstruct)"
    );

    let let_fn = get_fn(&perceus, "demo.hoist", "rebuild-let-result");
    assert_eq!(let_fn.stats.total_reuses, 1);
    assert!(
      let_fn.body.iter().any(|e| expr_contains(e, &|n| matches!(
        &n.kind,
        PerceusExprKind::ReuseAlloc {
          kind: ReuseAllocKind::StructConstruct { .. },
          ..
        }
      ))),
      "rebuild-let-result must emit ReuseAlloc(StructConstruct)"
    );

    let step_fn = get_fn(&perceus, "demo.hoist", "advance-step");
    assert_eq!(
      step_fn.stats.total_reuses, 2,
      "both Match arms of advance-step (including payload borrowing scrutinee `s`) must emit ReuseAlloc(EnumConstruct)"
    );
  }

  #[test]
  fn let_seeded_struct_reuse_survives_enum_match_and_identity_else_and_if_cond_dup() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |perceus-nested-reuse-edges)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.edges/main!) (:mode :native) (:reload-fn 'demo.edges/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.edges
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Choice (:num Number) (:empty)
          :examples $ []
          :schema nil
        'positive-choice? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn positive-choice? (c)
            match c
              (:num n) (&> n 0)
              (:empty) false
          :examples $ []
          :schema $ quote $ Fn Choice (-> Bool)
        'clamp-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn clamp-choice (c)
            match c
              (:num n)
                if (positive-choice? c) (Choice :num n) (Choice :num 0)
              (:empty) (Choice :empty)
          :examples $ []
          :schema $ quote $ Fn Choice (-> Choice)
        'bump-if-flag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-if-flag (flag p)
            let
                x $ :x p
                y $ :y p
              if flag (Point :x (&+ x 1) :y y) p
          :examples $ []
          :schema $ quote $ Fn Bool Point (-> Point)
        'apply-opt-dx $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-opt-dx (p opt)
            let
                x $ :x p
                y $ :y p
              match opt
                (:some dx) (Point :x (&+ x dx) :y y)
                (:none) p
          :examples $ []
          :schema $ quote $ Fn Point (Option Number) (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c2 $ clamp-choice (Choice :num -5)
                p1 $ bump-if-flag true (Point :x 1 :y 2)
                p2 $ apply-opt-dx p1 (Option :some 10)
              match c2
                (:num n) (&+ n (&+ (:x p2) (:y p2)))
                (:empty) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.edges
"#;
    let perceus = compile_and_lower_perceus(
      snapshot_text,
      "demo.edges",
      &[
        "Point",
        "Choice",
        "positive-choice?",
        "clamp-choice",
        "bump-if-flag",
        "apply-opt-dx",
        "main!",
      ],
    );
    verify_perceus_program(&perceus).expect("nested reuse edges must verify with 0 errors");

    let clamp_fn = get_fn(&perceus, "demo.edges", "clamp-choice");
    assert_eq!(
      clamp_fn.stats.total_reuses, 3,
      "If branches inside Match must keep EnumConstruct reuse even when `cond` consumes a Dup of `c`"
    );

    let bump_fn = get_fn(&perceus, "demo.edges", "bump-if-flag");
    assert_eq!(
      bump_fn.stats.total_reuses, 1,
      "`let` projection + `if flag (Point ...) p` must reuse `p` in the reconstructing branch"
    );

    let opt_fn = get_fn(&perceus, "demo.edges", "apply-opt-dx");
    assert_eq!(
      opt_fn.stats.total_reuses, 1,
      "outer `Let`-seeded Point candidate must survive inner `Match` on `Option` when arm constructs `Point`"
    );
  }

  #[test]
  fn ref_safe_predicate_allows_recursive_immutable_adts_and_rejects_cycle_carriers() {
    let _guard = program::lock_program_test_state();

    // Positive: scalars, String, Buffer, collections, tuples, and recursive immutable ADTs
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Number));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Bool));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Tag));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::String));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Buffer));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::List(Arc::new(
      CalcitTypeAnnotation::String
    ))));
    assert!(is_acyclic_ref_payload(&CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Buffer),
      ]))),
    )));

    // Negative: nested Ref, Fn/DynFn, Any, DynTrait, Dynamic, unconstrained TypeVar
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Ref(
      Arc::new(CalcitTypeAnnotation::Number),
      Default::default()
    )));
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::DynFn));
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Any));
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::Dynamic));
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::TypeVar(Arc::from("T"))));
    assert!(!is_acyclic_ref_payload(&CalcitTypeAnnotation::List(Arc::new(
      CalcitTypeAnnotation::Any
    ))));

    // Recursive immutable ADT (`Link` with `Option Link`) inside `defref` + local `(ref ...)` verifies cleanly.
    let ok_snapshot = r#"{} (:package |perceus-ref-safe-ok)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.refok/main!) (:mode :native) (:reload-fn 'demo.refok/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.refok
    %{} 'FileEntry
      :defs $ {}
        'Link $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Link (:label String) (:next (Option demo.refok/Link))
          :examples $ []
          :schema $ quote StructDef
        '*head $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *head (Link :label |root :next (Option :none))
          :examples $ []
          :schema $ quote $ Ref demo.refok/Link
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                cell $ ref ([] (Link :label |leaf :next (Option :none)))
              &str:count (:label (deref *head))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.refok
"#;
    let ok_perceus = compile_and_lower_perceus(ok_snapshot, "demo.refok", &["Link", "*head", "main!"]);
    verify_perceus_program(&ok_perceus).expect("recursive immutable ADT in Ref<T> must satisfy RefSafe");

    // Nominal struct carrying a closure inside `Ref<Holder>` must be rejected by `ref_payload_cycle_violation`.
    let mut bad_holder_def =
      CalcitStructDef::from_fields(EdnTag::new("Holder"), vec![EdnTag::new("cb")]).with_definition_ref("demo.bad", "Holder");
    bad_holder_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::DynFn)]);
    let bad_holder_ty = CalcitTypeAnnotation::StructValue(Arc::new(bad_holder_def));
    assert!(
      ref_payload_cycle_violation(&bad_holder_ty, None).is_some(),
      "Struct containing a closure must be rejected inside Ref<T>"
    );
  }

  #[test]
  fn borrow_inference_scc_mutual_recursion_and_four_safety_invariants() {
    let snapshot_text = r#"
{} (:about "|borrow inference invariants test") (:package |demo.borrow) (:version |0.1.0)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.borrow/main!) (:mode :native) (:reload-fn 'demo.borrow/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.borrow
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Wrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Wrap (:s String)
          :examples $ []
          :schema nil
        'ping-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ping-len (n s)
            if (&<= n 0) (&str:count s)
              pong-len (&- n 1) s
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'pong-len $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pong-len (n s)
            if (&<= n 0) (&str:utf8-byte-count s)
              ping-len (&- n 1) s
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'escape-ret $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-ret (s)
            , s
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'escape-struct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-struct (s)
            Wrap :s s
          :examples $ []
          :schema $ quote $ Fn String (-> Wrap)
        'escape-lambda $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-lambda (s)
            fn () (&str:count s)
          :examples $ []
          :schema $ quote $ Fn String (-> (Fn (-> Number)))
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p)
            &struct:assoc p :x (&+ (:x p) 1)
          :examples $ []
          :schema $ quote $ Fn Point (-> Point)
        'swap-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn swap-read (n a b)
            if (&<= n 0) (&+ (&str:count a) (&str:count b))
              recur (&- n 1) b a
          :examples $ []
          :schema $ quote $ Fn Number String String (-> Number)
        'grow-and-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-and-read (n acc)
            if (&<= n 0) (&str:count acc)
              recur (&- n 1) (&str:concat acc |x)
          :examples $ []
          :schema $ quote $ Fn Number String (-> Number)
        'sneaky $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky (borrowed-p owned-p)
            let
                updated $ &struct:assoc owned-p :x 99
              &+ (:x borrowed-p) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'sneaky-rev $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sneaky-rev (owned-p borrowed-p)
            let
                updated $ &struct:assoc owned-p :x 99
              &+ (:x borrowed-p) (:x updated)
          :examples $ []
          :schema $ quote $ Fn Point Point (-> Number)
        'call-sneaky $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-sneaky ()
            let
                p $ Point :x 10 :y 20
              sneaky p p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'call-sneaky-rev $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-sneaky-rev ()
            let
                p $ Point :x 10 :y 20
              sneaky-rev p p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (ping-len 4 |hello)
              &+ (swap-read 3 |ab |cde)
                &+ (grow-and-read 2 |a)
                  &+ (call-sneaky) (call-sneaky-rev)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.borrow
"#;
    let perceus = compile_and_lower_perceus(
      snapshot_text,
      "demo.borrow",
      &[
        "Point",
        "Wrap",
        "ping-len",
        "pong-len",
        "escape-ret",
        "escape-struct",
        "escape-lambda",
        "move-point",
        "swap-read",
        "grow-and-read",
        "sneaky",
        "sneaky-rev",
        "call-sneaky",
        "call-sneaky-rev",
        "main!",
      ],
    );
    verify_perceus_program(&perceus).expect("borrow-inferred SCC program must verify cleanly");

    // Invariant A + SCC mutual recursion: both ping-len and pong-len borrow `s` with 0 Dup / 0 Drop.
    let ping_fn = get_fn(&perceus, "demo.borrow", "ping-len");
    let pong_fn = get_fn(&perceus, "demo.borrow", "pong-len");
    assert_eq!(ping_fn.params[1].param_ownership, ParamOwnership::Borrowed);
    assert_eq!(pong_fn.params[1].param_ownership, ParamOwnership::Borrowed);
    assert_eq!(ping_fn.stats.total_dups, 0);
    assert_eq!(ping_fn.stats.total_drops, 0);
    assert_eq!(pong_fn.stats.total_dups, 0);
    assert_eq!(pong_fn.stats.total_drops, 0);

    // Invariant A: escaping params demote to Owned.
    assert_eq!(
      get_fn(&perceus, "demo.borrow", "escape-ret").params[0].param_ownership,
      ParamOwnership::Owned
    );
    assert_eq!(
      get_fn(&perceus, "demo.borrow", "escape-struct").params[0].param_ownership,
      ParamOwnership::Owned
    );
    assert_eq!(
      get_fn(&perceus, "demo.borrow", "escape-lambda").params[0].param_ownership,
      ParamOwnership::Owned
    );

    // Invariant B: in-place reuse candidate stays Owned and keeps DropReuse.
    let move_fn = get_fn(&perceus, "demo.borrow", "move-point");
    assert_eq!(move_fn.params[0].param_ownership, ParamOwnership::Owned);
    assert_eq!(move_fn.stats.total_reuses, 1);

    // Invariant C: Recur swapping borrowed params keeps both Borrowed; passing fresh owned alloc demotes to Owned.
    let swap_fn = get_fn(&perceus, "demo.borrow", "swap-read");
    assert_eq!(swap_fn.params[1].param_ownership, ParamOwnership::Borrowed);
    assert_eq!(swap_fn.params[2].param_ownership, ParamOwnership::Borrowed);
    assert_eq!(swap_fn.stats.total_dups, 0);
    assert_eq!(swap_fn.stats.total_drops, 0);
    let grow_fn = get_fn(&perceus, "demo.borrow", "grow-and-read");
    assert_eq!(grow_fn.params[1].param_ownership, ParamOwnership::Owned);

    // Invariant D: aliasing `(sneaky p p)` and `(sneaky-rev p p)` auto-insert Dup + post-call Drop.
    let sneaky_fn = get_fn(&perceus, "demo.borrow", "sneaky");
    assert_eq!(sneaky_fn.params[0].param_ownership, ParamOwnership::Borrowed);
    assert_eq!(sneaky_fn.params[1].param_ownership, ParamOwnership::Owned);
    assert_eq!(sneaky_fn.stats.total_reuses, 1);

    let call_sneaky = get_fn(&perceus, "demo.borrow", "call-sneaky");
    assert!(call_sneaky.stats.total_dups >= 1, "aliased Owned+Borrowed call must Dup `p`");
    assert!(call_sneaky.stats.total_drops >= 1, "caller must Drop dead borrowed `p` after call");

    let call_sneaky_rev = get_fn(&perceus, "demo.borrow", "call-sneaky-rev");
    assert!(
      call_sneaky_rev.stats.total_dups >= 1,
      "reversed aliased Owned+Borrowed call must Dup `p`"
    );
    assert!(
      call_sneaky_rev.stats.total_drops >= 1,
      "caller must Drop dead borrowed `p` after reversed call"
    );
  }

  #[test]
  fn verifier_rejects_invalid_borrow_ir() {
    let str_ty = Arc::new(CalcitTypeAnnotation::String);
    let num_ty = Arc::new(CalcitTypeAnnotation::Number);
    let s_local = PerceusLocal::new(Arc::from("s"), 1);

    // 1. Illegal Drop on Borrowed parameter.
    let bad_drop = PerceusFn {
      params: vec![PerceusParam {
        sym: Arc::from("s"),
        idx: 1,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Borrowed,
      }],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![PerceusExpr::new(
        num_ty.clone(),
        PerceusExprKind::Drop {
          local: s_local,
          ty: str_ty.clone(),
          body: Box::new(PerceusExpr::new(
            num_ty.clone(),
            PerceusExprKind::Literal(TypedLiteral::Number(1.0)),
          )),
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut errs = Vec::new();
    verify_perceus_fn("test/bad-drop-borrowed", &bad_drop, &[], &mut errs);
    assert!(
      errs.iter().any(|e| e.message.contains("illegal Drop on borrowed parameter")),
      "expected illegal Drop on borrowed parameter error, got: {errs:?}"
    );

    // 2. Illegal consuming use of Borrowed parameter.
    let bad_consume = PerceusFn {
      params: vec![PerceusParam {
        sym: Arc::from("s"),
        idx: 1,
        ty: str_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: ParamOwnership::Borrowed,
      }],
      rest_param: None,
      return_ty: str_ty.clone(),
      body: vec![PerceusExpr::new(
        str_ty.clone(),
        PerceusExprKind::Local {
          sym: Arc::from("s"),
          idx: 1,
        },
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut consume_errs = Vec::new();
    verify_perceus_fn("test/bad-consume-borrowed", &bad_consume, &[], &mut consume_errs);
    assert!(
      consume_errs
        .iter()
        .any(|e| e.message.contains("consuming use of borrowed parameter")),
      "expected consuming use error, got: {consume_errs:?}"
    );

    // 3. Recur passing an owned local into a Borrowed slot (violating Invariant C).
    let bad_recur = PerceusFn {
      params: vec![
        PerceusParam {
          sym: Arc::from("owned_s"),
          idx: 0,
          ty: str_ty.clone(),
          ownership: RcOwnershipClass::HeapManaged,
          param_ownership: ParamOwnership::Owned,
        },
        PerceusParam {
          sym: Arc::from("s"),
          idx: 1,
          ty: str_ty.clone(),
          ownership: RcOwnershipClass::HeapManaged,
          param_ownership: ParamOwnership::Borrowed,
        },
      ],
      rest_param: None,
      return_ty: num_ty.clone(),
      body: vec![PerceusExpr::new(
        num_ty,
        PerceusExprKind::Recur(vec![
          PerceusExpr::new(str_ty.clone(), PerceusExprKind::Literal(TypedLiteral::Str(Arc::from("x")))),
          PerceusExpr::borrowed_local(str_ty, Arc::from("owned_s"), 0),
        ]),
      )],
      export_kind: TypedExportKind::Normal,
      stats: PerceusStats::default(),
    };
    let mut recur_errs = Vec::new();
    verify_perceus_fn("test/bad-recur-borrowed", &bad_recur, &[], &mut recur_errs);
    assert!(
      recur_errs.iter().any(|e| e.message.contains("unshadowed Borrowed parameter")),
      "expected Invariant C Recur borrow error, got: {recur_errs:?}"
    );
  }
}
