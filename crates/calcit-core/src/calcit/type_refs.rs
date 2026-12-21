use std::sync::Arc;

use super::{CalcitFnTypeAnnotation, CalcitTrait, CalcitTypeAnnotation, MacroExpansionType, MacroSignature, MacroSyntaxType};
use crate::program;

/// Transform symbolic type references while preserving type variables and concrete annotation kinds.
pub fn map_type_references<F>(annotation: Arc<CalcitTypeAnnotation>, resolve_type_ref: &F) -> Arc<CalcitTypeAnnotation>
where
  F: Fn(&Arc<str>, Arc<Vec<Arc<CalcitTypeAnnotation>>>) -> Arc<CalcitTypeAnnotation>,
{
  map_type_and_trait_references(annotation, resolve_type_ref, &|trait_def| trait_def, &|trait_def| trait_def, false)
}

/// Transform symbolic type references and resolved trait bounds without falling back to source text matching.
pub fn map_schema_references<F, G>(
  annotation: Arc<CalcitTypeAnnotation>,
  resolve_type_ref: &F,
  resolve_trait_bound: &G,
) -> Arc<CalcitTypeAnnotation>
where
  F: Fn(&Arc<str>, Arc<Vec<Arc<CalcitTypeAnnotation>>>) -> Arc<CalcitTypeAnnotation>,
  G: Fn(Arc<CalcitTrait>) -> Arc<CalcitTrait>,
{
  map_type_and_trait_references(annotation, resolve_type_ref, resolve_trait_bound, &|trait_def| trait_def, false)
}

/// Transform symbolic type references, resolved trait bounds, and `(Dyn Trait)` targets.
pub fn map_all_type_references<F, G, H>(
  annotation: Arc<CalcitTypeAnnotation>,
  resolve_type_ref: &F,
  resolve_trait_bound: &G,
  resolve_dyn_trait: &H,
) -> Arc<CalcitTypeAnnotation>
where
  F: Fn(&Arc<str>, Arc<Vec<Arc<CalcitTypeAnnotation>>>) -> Arc<CalcitTypeAnnotation>,
  G: Fn(Arc<CalcitTrait>) -> Arc<CalcitTrait>,
  H: Fn(Arc<CalcitTrait>) -> Arc<CalcitTrait>,
{
  map_type_and_trait_references(annotation, resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, false)
}

/// Drop every `(:open …)` reason so two schemas can be compared as types alone.
pub fn without_open_reasons(annotation: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  map_type_and_trait_references(
    annotation,
    &|name, args| Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args)),
    &|trait_def| trait_def,
    &|trait_def| trait_def,
    true,
  )
}

fn map_type_and_trait_references<F, G, H>(
  annotation: Arc<CalcitTypeAnnotation>,
  resolve_type_ref: &F,
  resolve_trait_bound: &G,
  resolve_dyn_trait: &H,
  strip_open: bool,
) -> Arc<CalcitTypeAnnotation>
where
  F: Fn(&Arc<str>, Arc<Vec<Arc<CalcitTypeAnnotation>>>) -> Arc<CalcitTypeAnnotation>,
  G: Fn(Arc<CalcitTrait>) -> Arc<CalcitTrait>,
  H: Fn(Arc<CalcitTrait>) -> Arc<CalcitTrait>,
{
  let map_bounds = |bounds: &Arc<Vec<crate::calcit::CalcitGenericBound>>| {
    if bounds.is_empty() {
      return bounds.clone();
    }
    Arc::new(
      bounds
        .iter()
        .map(|bound| crate::calcit::CalcitGenericBound {
          name: bound.name.clone(),
          traits: Arc::new(bound.traits.iter().cloned().map(resolve_trait_bound).collect()),
        })
        .collect(),
    )
  };
  match annotation.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let resolved_args = if args.is_empty() {
        args.clone()
      } else {
        let mut changed = false;
        let mapped: Vec<_> = args
          .iter()
          .map(|arg| {
            let next = map_type_and_trait_references(arg.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
            if !Arc::ptr_eq(&next, arg) {
              changed = true;
            }
            next
          })
          .collect();
        if changed { Arc::new(mapped) } else { args.clone() }
      };
      resolve_type_ref(name, resolved_args)
    }
    CalcitTypeAnnotation::List(inner) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next, inner) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::List(next))
      }
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      if slots.is_empty() {
        return annotation;
      }
      let mut changed = false;
      let mapped: Vec<_> = slots
        .iter()
        .map(|slot| {
          let next = map_type_and_trait_references(slot.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
          if !Arc::ptr_eq(&next, slot) {
            changed = true;
          }
          next
        })
        .collect();
      if changed {
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(mapped)))
      } else {
        annotation
      }
    }
    CalcitTypeAnnotation::Map(key, value) => {
      let next_key = map_type_and_trait_references(key.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      let next_val = map_type_and_trait_references(value.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next_key, key) && Arc::ptr_eq(&next_val, value) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::Map(next_key, next_val))
      }
    }
    CalcitTypeAnnotation::Set(inner) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next, inner) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::Set(next))
      }
    }
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      let next_open = if strip_open { super::FnOpenReasonNote(None) } else { *open_reason };
      if Arc::ptr_eq(&next, inner) && next_open == *open_reason {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::Ref(next, next_open))
      }
    }
    CalcitTypeAnnotation::Nullable(inner) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next, inner) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::Nullable(next))
      }
    }
    CalcitTypeAnnotation::JsPromise(inner) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next, inner) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::JsPromise(next))
      }
    }
    CalcitTypeAnnotation::Variadic(inner) => {
      let next = map_type_and_trait_references(inner.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
      if Arc::ptr_eq(&next, inner) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::Variadic(next))
      }
    }
    CalcitTypeAnnotation::Fn(signature) => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: if strip_open { Default::default() } else { signature.open_reason },
      guard: if strip_open {
        None
      } else {
        signature.guard.as_ref().map(|target| {
          map_type_and_trait_references(target.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open)
        })
      },
      runtime_arity: signature.runtime_arity,
      generics: signature.generics.clone(),
      where_bounds: map_bounds(&signature.where_bounds),
      arg_types: signature
        .arg_types
        .iter()
        .map(|arg| map_type_and_trait_references(arg.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open))
        .collect(),
      return_type: map_type_and_trait_references(
        signature.return_type.clone(),
        resolve_type_ref,
        resolve_trait_bound,
        resolve_dyn_trait,
        strip_open,
      ),
      fn_kind: signature.fn_kind,
      rest_type: signature
        .rest_type
        .as_ref()
        .map(|rest| map_type_and_trait_references(rest.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open)),
      features: signature.features.clone(),
      cases: if signature.cases.is_empty() {
        signature.cases.clone()
      } else {
        Arc::new(
          signature
            .cases
            .iter()
            .map(|case| {
              match map_type_and_trait_references(
                Arc::new(CalcitTypeAnnotation::Fn(case.clone())),
                resolve_type_ref,
                resolve_trait_bound,
                resolve_dyn_trait,
                strip_open,
              )
              .as_ref()
              {
                CalcitTypeAnnotation::Fn(updated) => updated.clone(),
                _ => case.clone(),
              }
            })
            .collect(),
        )
      },
    }))),
    CalcitTypeAnnotation::Macro(signature) => {
      let map_contract = |contract: &MacroSyntaxType| match contract {
        MacroSyntaxType::Expr(semantic) => MacroSyntaxType::Expr(map_type_and_trait_references(
          semantic.clone(),
          resolve_type_ref,
          resolve_trait_bound,
          resolve_dyn_trait,
          strip_open,
        )),
        other => other.clone(),
      };
      let expansion = match &signature.expansion {
        MacroExpansionType::Expr(semantic) => MacroExpansionType::Expr(map_type_and_trait_references(
          semantic.clone(),
          resolve_type_ref,
          resolve_trait_bound,
          resolve_dyn_trait,
          strip_open,
        )),
        MacroExpansionType::Definition(semantic) => MacroExpansionType::Definition(map_type_and_trait_references(
          semantic.clone(),
          resolve_type_ref,
          resolve_trait_bound,
          resolve_dyn_trait,
          strip_open,
        )),
        other => other.clone(),
      };
      Arc::new(CalcitTypeAnnotation::Macro(Arc::new(MacroSignature {
        generics: signature.generics.clone(),
        where_bounds: map_bounds(&signature.where_bounds),
        required_inputs: Arc::new(signature.required_inputs.iter().map(map_contract).collect()),
        optional_inputs: Arc::new(signature.optional_inputs.iter().map(map_contract).collect()),
        rest_input: signature.rest_input.as_ref().map(map_contract),
        expansion,
        capabilities: signature.capabilities.clone(),
        features: signature.features.clone(),
      })))
    }
    CalcitTypeAnnotation::Syntax(contract) => Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(match contract.as_ref() {
      MacroSyntaxType::Expr(semantic) => MacroSyntaxType::Expr(map_type_and_trait_references(
        semantic.clone(),
        resolve_type_ref,
        resolve_trait_bound,
        resolve_dyn_trait,
        strip_open,
      )),
      other => other.clone(),
    }))),
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      if args.is_empty() {
        return annotation;
      }
      let mut changed = false;
      let mapped: Vec<_> = args
        .iter()
        .map(|arg| {
          let next = map_type_and_trait_references(arg.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
          if !Arc::ptr_eq(&next, arg) {
            changed = true;
          }
          next
        })
        .collect();
      if changed {
        Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(mapped)))
      } else {
        annotation
      }
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      if args.is_empty() {
        return annotation;
      }
      let mut changed = false;
      let mapped: Vec<_> = args
        .iter()
        .map(|arg| {
          let next = map_type_and_trait_references(arg.clone(), resolve_type_ref, resolve_trait_bound, resolve_dyn_trait, strip_open);
          if !Arc::ptr_eq(&next, arg) {
            changed = true;
          }
          next
        })
        .collect();
      if changed {
        Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(mapped)))
      } else {
        annotation
      }
    }
    CalcitTypeAnnotation::DynTrait(trait_def) => {
      let next = resolve_dyn_trait(trait_def.clone());
      if Arc::ptr_eq(&next, trait_def) {
        annotation
      } else {
        Arc::new(CalcitTypeAnnotation::DynTrait(next))
      }
    }
    CalcitTypeAnnotation::TraitSet(traits) => Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(
      traits.iter().cloned().map(resolve_trait_bound).collect(),
    ))),
    _ => annotation,
  }
}

/// Qualify nominal type references from the namespace where their declaration
/// was written. Nested Struct fields often use concise forms such as
/// `'Router`; once that field type flows into a caller in another namespace,
/// retaining only `Router` is ambiguous and prevents required-field lowering.
/// Source migrations also use this resolver before treating a short nominal name as core.
pub fn qualify_namespace_type_refs(annotation: Arc<CalcitTypeAnnotation>, declaring_ns: &str) -> Arc<CalcitTypeAnnotation> {
  let qualify_unresolved_trait = |trait_def: Arc<CalcitTrait>| -> Arc<CalcitTrait> {
    if trait_def.runtime_id.is_none()
      && trait_def.methods.is_empty()
      && trait_def.requires.is_empty()
      && super::type_annotation::family_of_bound_trait(&trait_def).is_none()
    {
      let raw_name = trait_def.definition_ref.as_deref().unwrap_or_else(|| trait_def.name.ref_str());
      if let Some((ns, def)) = program::resolve_type_name_in_ns(declaring_ns, raw_name) {
        return Arc::new(trait_def.as_ref().clone().with_definition_ref(&ns, &def));
      }
    }
    trait_def
  };
  map_all_type_references(
    annotation,
    &|name, resolved_args| {
      let qualified_name = match program::resolve_type_name_in_ns(declaring_ns, name) {
        Some((ns, def)) => {
          if name.len() == ns.len() + 1 + def.len()
            && name.as_bytes()[ns.len()] == b'/'
            && name.starts_with(ns.as_ref())
            && name.ends_with(def.as_ref())
          {
            name.clone()
          } else {
            Arc::from(format!("{ns}/{def}"))
          }
        }
        None => name.clone(),
      };
      Arc::new(CalcitTypeAnnotation::TypeRef(qualified_name, resolved_args))
    },
    &qualify_unresolved_trait,
    &qualify_unresolved_trait,
  )
}
