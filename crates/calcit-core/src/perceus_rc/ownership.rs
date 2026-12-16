use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{Calcit, CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation, resolve_type_slot};

use super::ir::{PerceusDefKind, PerceusProgram};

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

    CalcitTypeAnnotation::AssocType(base, assoc, args) => {
      let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
      if projected.as_ref() == ty {
        RcOwnershipClass::HeapManaged
      } else {
        classify_ownership(projected.as_ref())
      }
    }

    CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Symbol
    | CalcitTypeAnnotation::TypeRef(_, _)
    | CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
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
    | CalcitTypeAnnotation::Nullable(_)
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
  let mut visited_nominals = HashSet::new();
  let mut visiting_aliases = HashSet::new();
  ref_payload_cycle_violation_inner(ty, program_ctx, &mut visited_nominals, &mut visiting_aliases)
}

/// Inductive `RefSafe` predicate for `Ref<T>` payloads.
pub fn is_acyclic_ref_payload(ty: &CalcitTypeAnnotation) -> bool {
  ref_payload_cycle_violation(ty, None).is_none()
}

fn lookup_def_in_perceus_program<T>(
  name: &str,
  program_ctx: Option<&PerceusProgram>,
  extract: impl Fn(&PerceusDefKind) -> Option<T>,
) -> Option<T> {
  let program = program_ctx?;
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((ns, def_name)) = stripped.split_once('/') {
    return program
      .modules
      .get(ns)
      .and_then(|m| m.defs.get(def_name))
      .and_then(|d| extract(&d.kind));
  }
  for module in program.modules.values() {
    if let Some(found) = module.defs.get(stripped).and_then(|d| extract(&d.kind)) {
      return Some(found);
    }
  }
  None
}

fn lookup_struct_in_perceus_program(name: &str, program_ctx: Option<&PerceusProgram>) -> Option<Arc<CalcitStructDef>> {
  lookup_def_in_perceus_program(name, program_ctx, |kind| match kind {
    PerceusDefKind::StructDef(s) => Some(s.clone()),
    _ => None,
  })
}

fn lookup_enum_in_perceus_program(name: &str, program_ctx: Option<&PerceusProgram>) -> Option<Arc<CalcitEnumDef>> {
  lookup_def_in_perceus_program(name, program_ctx, |kind| match kind {
    PerceusDefKind::EnumDef(e) => Some(e.clone()),
    _ => None,
  })
}

fn check_struct_def_ref_safe(
  struct_def: &CalcitStructDef,
  args: &[Arc<CalcitTypeAnnotation>],
  program_ctx: Option<&PerceusProgram>,
  visited_nominals: &mut HashSet<String>,
  visiting_aliases: &mut HashSet<String>,
) -> Option<String> {
  if matches!(
    struct_def.definition_ref.as_deref(),
    Some("calcit.core/JsCallable" | "calcit.core/JsValue" | "calcit.core/ReadableByteStream")
  ) {
    return Some(format!(
      "opaque host handle `{}` cannot be stored in `Ref`",
      struct_def.definition_ref.as_deref().unwrap_or_else(|| struct_def.name.ref_str())
    ));
  }
  for arg in args {
    if let Some(reason) = ref_payload_cycle_violation_inner(arg.as_ref(), program_ctx, visited_nominals, visiting_aliases) {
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
    if let Some(reason) = ref_payload_cycle_violation_inner(instantiated.as_ref(), program_ctx, visited_nominals, visiting_aliases) {
      return Some(format!("in struct `{def_id}` field: {reason}"));
    }
  }
  None
}

fn check_enum_def_ref_safe(
  enum_def: &CalcitEnumDef,
  args: &[Arc<CalcitTypeAnnotation>],
  program_ctx: Option<&PerceusProgram>,
  visited_nominals: &mut HashSet<String>,
  visiting_aliases: &mut HashSet<String>,
) -> Option<String> {
  if enum_def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") {
    return Some("open anonymous enum `AnyEnum` cannot be stored in `Ref`".to_owned());
  }
  for arg in args {
    if let Some(reason) = ref_payload_cycle_violation_inner(arg.as_ref(), program_ctx, visited_nominals, visiting_aliases) {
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
      if let Some(reason) = ref_payload_cycle_violation_inner(instantiated.as_ref(), program_ctx, visited_nominals, visiting_aliases) {
        return Some(format!("in enum `{def_id_owned}` variant `:{}`: {reason}", variant.tag.ref_str()));
      }
    }
  }
  None
}

fn ref_payload_cycle_violation_inner(
  ty: &CalcitTypeAnnotation,
  program_ctx: Option<&PerceusProgram>,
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
      ref_payload_cycle_violation_inner(inner.as_ref(), program_ctx, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::Map(k, v) => ref_payload_cycle_violation_inner(k.as_ref(), program_ctx, visited_nominals, visiting_aliases)
      .or_else(|| ref_payload_cycle_violation_inner(v.as_ref(), program_ctx, visited_nominals, visiting_aliases)),
    CalcitTypeAnnotation::Tuple(items) => items
      .iter()
      .find_map(|item| ref_payload_cycle_violation_inner(item.as_ref(), program_ctx, visited_nominals, visiting_aliases)),

    CalcitTypeAnnotation::TypeSlot(slot_name) => {
      let slot_key = format!("slot:{slot_name}");
      if !visiting_aliases.insert(slot_key.clone()) {
        return Some(format!("cyclic type slot `{slot_name}`"));
      }
      let res = match resolve_type_slot(slot_name.as_ref()) {
        Some(resolved) => ref_payload_cycle_violation_inner(resolved.as_ref(), program_ctx, visited_nominals, visiting_aliases),
        None => Some(format!("unresolved type slot `{slot_name}`")),
      };
      visiting_aliases.remove(&slot_key);
      res
    }

    CalcitTypeAnnotation::Struct(struct_def, args) => {
      check_struct_def_ref_safe(struct_def, args, program_ctx, visited_nominals, visiting_aliases)
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      check_enum_def_ref_safe(enum_def, args, program_ctx, visited_nominals, visiting_aliases)
    }

    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if matches!(stripped, "Option" | "calcit.core/Option") {
        if args.len() != 1 {
          return Some("unparameterized `Option` requires an explicit `RefSafe` element type".to_owned());
        }
        return ref_payload_cycle_violation_inner(args[0].as_ref(), program_ctx, visited_nominals, visiting_aliases);
      }
      if matches!(stripped, "Result" | "calcit.core/Result") {
        if args.len() != 2 {
          return Some("unparameterized `Result` requires explicit `RefSafe` `:ok` and `:err` types".to_owned());
        }
        return ref_payload_cycle_violation_inner(args[0].as_ref(), program_ctx, visited_nominals, visiting_aliases)
          .or_else(|| ref_payload_cycle_violation_inner(args[1].as_ref(), program_ctx, visited_nominals, visiting_aliases));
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
        return Some(format!("opaque host handle `{stripped}` cannot be stored in `Ref`"));
      }
      if CalcitTypeAnnotation::open_family_type(stripped).is_some() {
        return Some(format!("open family type `{stripped}` cannot be stored in `Ref`"));
      }
      if let Some(struct_def) = lookup_struct_in_perceus_program(stripped, program_ctx).or_else(|| ty.resolve_to_struct().map(Arc::new))
      {
        return check_struct_def_ref_safe(&struct_def, args, program_ctx, visited_nominals, visiting_aliases);
      }
      if let Some(enum_def) = lookup_enum_in_perceus_program(stripped, program_ctx).or_else(|| ty.resolve_to_enum().map(Arc::new)) {
        return check_enum_def_ref_safe(&enum_def, args, program_ctx, visited_nominals, visiting_aliases);
      }
      let arc_ty = Arc::new(ty.clone());
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&arc_ty);
      if !Arc::ptr_eq(&expanded, &arc_ty) && expanded.as_ref() != ty {
        let alias_key = format!("alias:{}", ty.to_brief_string());
        if !visiting_aliases.insert(alias_key.clone()) {
          return Some(format!("cyclic type alias `{stripped}`"));
        }
        let res = ref_payload_cycle_violation_inner(expanded.as_ref(), program_ctx, visited_nominals, visiting_aliases);
        visiting_aliases.remove(&alias_key);
        return res;
      }
      if let Some(union_def) = ty.resolve_to_union() {
        let union_key = format!("union:{stripped}");
        if !visited_nominals.insert(union_key) {
          return None;
        }
        return match union_def.checked_members() {
          Ok(members) => members
            .iter()
            .find_map(|m| ref_payload_cycle_violation_inner(&m.annotation, program_ctx, visited_nominals, visiting_aliases)),
          Err(_) => union_def
            .members()
            .iter()
            .find_map(|m| ref_payload_cycle_violation_inner(m.as_ref(), program_ctx, visited_nominals, visiting_aliases)),
        };
      }
      Some(format!("non-RefSafe or unresolved type `{}`", ty.to_brief_string()))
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
    CalcitTypeAnnotation::Dynamic => Some("untyped `Dynamic` can hold closures or nested `Ref`s and form reference cycles".to_owned()),
    CalcitTypeAnnotation::TypeVar(v) => Some(format!(
      "unconstrained type parameter `{}` could be instantiated with `Ref`, `Fn`, `Any`, or `DynTrait`",
      crate::calcit::type_annotation::source_type_variable(v)
    )),
    _ => Some(format!("non-RefSafe type `{}`", ty.to_brief_string())),
  }
}
