use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::type_annotation::code_resolves_to_nominal_type_def;
use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitFnTypeAnnotation, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitSyntax, CalcitTrait,
    CalcitTypeAnnotation, SchemaKind,
  },
  program,
};
use cirru_edn::EdnTag;

use super::super::{
  ScopeTypes, checked_call_contract::resolve_checked_call_contract, find_method_entry_for_type, get_impls_from_type,
  lookup_source_backed_trait_def, method_receiver_bindings, reachable_dispatch_traits, selected_trait_method, trait_is_external_object,
};
use super::*;

pub(super) fn resolve_impl_origin(value: &Calcit, scope_types: &ScopeTypes) -> Option<(EdnTag, Option<Arc<CalcitTrait>>)> {
  let resolved_trait = match value {
    Calcit::Trait(trait_def) => Some(trait_def.to_owned()),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(trait_def)) => Some(Arc::new(trait_def.as_ref().clone().with_definition_ref(&import.ns, &import.def))),
      _ => lookup_source_backed_trait_def(&import.ns, &import.def)
        .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def))),
    },
    Calcit::Symbol { sym, info, .. } => {
      if let Some(local_type) = scope_types.get(sym) {
        let resolved = resolve_trait_type_ref(local_type.clone());
        return resolved
          .as_trait_definition()
          .cloned()
          .map(|trait_def| (trait_def.name.clone(), Some(Arc::new(trait_def))));
      }
      match resolve_program_value_for_preprocess(&info.at_ns, sym, None) {
        Some(Calcit::Trait(trait_def)) => Some(trait_def),
        _ => super::super::resolve_trait_reference_target(value, &info.at_ns).and_then(|(ns, def)| {
          lookup_source_backed_trait_def(&ns, &def).map(|trait_def| Arc::new(trait_def.with_definition_ref(&ns, &def)))
        }),
      }
    }
    Calcit::Local(_) => resolve_type_value(value, scope_types)
      .and_then(|annotation| annotation.as_trait_definition().cloned())
      .map(Arc::new),
    _ => None,
  };
  if let Some(trait_def) = resolved_trait {
    return Some((trait_def.name.to_owned(), Some(trait_def)));
  }

  match value {
    Calcit::Tag(name) => Some((name.to_owned(), None)),
    Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some((EdnTag(name.to_owned()), None)),
    _ => None,
  }
}

pub(super) fn is_enum_constructor(value: &Calcit) -> bool {
  matches!(value, Calcit::Proc(CalcitProc::NativeEnum))
    || matches!(value, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "::")
    || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "::")
}

pub(super) fn is_list_constructor(value: &Calcit) -> bool {
  matches!(value, Calcit::Proc(CalcitProc::List))
    || matches!(value, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "[]")
    || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
}

pub(super) fn extract_impl_pair(value: &Calcit) -> Option<(&Calcit, &Calcit)> {
  match value {
    Calcit::Enum(enum_value) if enum_value.extra.len() == 1 => Some((enum_value.tag.as_ref(), enum_value.extra.first()?)),
    Calcit::List(items) if items.len() == 2 => Some((items.first()?, items.get(1)?)),
    Calcit::List(items)
      if items.len() == 3
        && items
          .first()
          .is_some_and(|head| is_enum_constructor(head) || is_list_constructor(head)) =>
    {
      Some((items.get(1)?, items.get(2)?))
    }
    _ => None,
  }
}

pub(super) fn extract_impl_field_name(value: &Calcit) -> Option<EdnTag> {
  match value {
    Calcit::Method(name, _) | Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some(EdnTag(name.to_owned())),
    Calcit::Tag(name) => Some(name.to_owned()),
    _ => None,
  }
}

pub(super) fn normalize_static_metadata_form(value: &Calcit) -> Calcit {
  match value {
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) && items.len() == 2 => {
      normalize_static_metadata_form(items.get(1).expect("quoted metadata value"))
    }
    Calcit::List(items) => {
      let skip_head = items.first().is_some_and(|head| {
        matches!(head, Calcit::Proc(CalcitProc::List))
          || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
          || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "[]")
      });
      let normalized = items
        .iter()
        .skip(usize::from(skip_head))
        .map(normalize_static_metadata_form)
        .collect::<Vec<_>>();
      Calcit::List(Arc::new(CalcitList::from(normalized.as_slice())))
    }
    _ => value.to_owned(),
  }
}

/// Check quoted method metadata without evaluating computed declarations.
pub(crate) fn check_trait_method_signatures(args: &CalcitList) -> Option<(String, &Calcit)> {
  let Calcit::List(methods) = args.get(1)? else {
    return None;
  };
  if !methods.first().is_some_and(is_list_constructor) {
    return None;
  }
  for entry in methods.iter().skip(1) {
    let Some((name, type_form)) = extract_impl_pair(entry) else {
      continue;
    };
    let Calcit::List(quoted) = type_form else {
      continue;
    };
    if quoted.len() != 2 || !matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
      continue;
    }
    let Some(name) = extract_impl_field_name(name) else {
      continue;
    };
    if let Err(error) = builtins::meta::parse_trait_method_signature(name.ref_str(), quoted.get(1)?) {
      return Some((error.msg, type_form));
    }
  }
  None
}

pub(super) fn resolve_trait_parent_for_preprocess(item: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTrait>> {
  match item {
    Calcit::Trait(trait_def) => Some(trait_def.to_owned()),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(trait_def)) => {
        if trait_def.definition_ref.is_some() {
          Some(trait_def)
        } else {
          Some(Arc::new(trait_def.as_ref().clone().with_definition_ref(&import.ns, &import.def)))
        }
      }
      _ => lookup_source_backed_trait_def(&import.ns, &import.def)
        .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def))),
    },
    Calcit::Local(_) => resolve_type_value(item, scope_types)
      .and_then(|annotation| annotation.as_trait_definition().cloned())
      .map(Arc::new),
    _ => None,
  }
}

pub(super) fn same_static_trait_origin(left: &CalcitTrait, right: &CalcitTrait) -> bool {
  if left.has_same_origin(right) {
    return true;
  }
  // Source-backed traits (`runtime_id: None`) and evaluated top-level traits
  // (`runtime_id: Some(..)`) share their qualified `definition_ref`, whereas two
  // distinct runtime traits never collapse by name.
  if left.runtime_id.is_some() != right.runtime_id.is_some() && left.definition_ref.is_some() && right.definition_ref.is_some() {
    return left.definition_ref == right.definition_ref;
  }
  false
}

pub(super) fn infer_trait_value(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<CalcitTrait> {
  use std::hash::{Hash, Hasher};

  let mut args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  // Parents are evaluated trait values at runtime; statically, resolve each
  // imported or local reference to its trait definition.
  if let Some(Calcit::List(parents)) = xs.get(3) {
    let resolved = parents
      .iter()
      .filter(|item| !is_list_constructor(item))
      .map(|item| resolve_trait_parent_for_preprocess(item, scope_types).map(Calcit::Trait))
      .collect::<Option<Vec<_>>>()?;
    args[2] = Calcit::from(CalcitList::from(resolved.as_slice()));
  }
  match builtins::meta::trait_new(&args).ok()? {
    Calcit::Trait(trait_def) => {
      let mut inferred = trait_def.as_ref().clone();
      // Derive a deterministic per-form `runtime_id` when a non-core source
      // location is present so repeated inference passes over the same local
      // `&trait::new` form agree while distinct local forms `ta` and `tb`
      // never share an origin.
      if let Some(loc) = xs.iter().find_map(|item| {
        super::super::find_calcit_location_matching(item, |loc| {
          !calcit::is_bundled_core_ns(&loc.ns) && loc.def.as_ref() != super::super::GENERATED_DEF
        })
      }) {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        loc.ns.hash(&mut hasher);
        loc.def.hash(&mut hasher);
        loc.coord.hash(&mut hasher);
        inferred.runtime_id = Some(hasher.finish() | (1u64 << 63));
      }
      Some(inferred)
    }
    _ => None,
  }
}

/// Static declaration check for `&trait::new name members parents`: every
/// parent resolves to a trait of the same kind (external-object or ordinary),
/// the reachable set has no cycle and member names stay unique.
pub(crate) fn check_trait_requires_declaration(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<String> {
  let Some(Calcit::List(parents)) = args.get(2) else {
    return None;
  };
  let mut resolved = vec![];
  for parent in parents.iter().filter(|item| !is_list_constructor(item)) {
    match resolve_trait_parent_for_preprocess(parent, scope_types) {
      Some(trait_def) => resolved.push(trait_def),
      None => {
        return Some(format!(
          "trait {file_ns}/{def_name} requires `{parent}`, which is not a trait definition"
        ));
      }
    }
  }
  let arg_trait_name = match args.first() {
    Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
    Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(sym.as_ref()),
    _ => None,
  };
  // Source resolution also covers external-object field members, which the
  // runtime constructor does not evaluate outside JS; local `deftrait` forms
  // inside functions fall back to their normalized `&trait::new` arguments.
  let mut child = match lookup_source_backed_trait_def(file_ns, def_name)
    .filter(|source_child| arg_trait_name.is_none_or(|name| source_child.name.ref_str() == name))
  {
    Some(source_child) => {
      let mut child = source_child.with_definition_ref(file_ns, def_name);
      child.runtime_id = None;
      child
    }
    None => {
      let normalized = args.iter().take(2).map(normalize_static_metadata_form).collect::<Vec<_>>();
      let Ok(Calcit::Trait(local_child)) = builtins::meta::trait_new(&normalized) else {
        return None;
      };
      let mut child = local_child.as_ref().clone();
      child.definition_ref = None;
      child
    }
  };
  let child_external = trait_is_external_object(&child);
  for parent in resolved.iter() {
    if trait_is_external_object(parent) != child_external {
      let kind = |external: bool| {
        if external {
          "an external-object trait"
        } else {
          "an ordinary trait"
        }
      };
      return Some(format!(
        "trait {file_ns}/{def_name} is {} but requires {}, which is {}",
        kind(child_external),
        parent.origin_label(),
        kind(!child_external)
      ));
    }
  }
  child.requires = std::sync::Arc::new(vec![]);
  child.with_requires(resolved).err()
}

pub(super) fn is_core_fn_head(head: &Calcit, name: &str) -> bool {
  matches!(
    head,
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == name
  ) || matches!(
    head,
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == name
  )
}

pub(super) fn is_impl_traits_call_head(head: &Calcit) -> bool {
  matches!(
    head,
    Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
  )
}

pub(in super::super) fn nominal_def_ref_of(annotation: &CalcitTypeAnnotation) -> Option<String> {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(annotation.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::StructDef(def) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::EnumDef(def) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::Enum(def, _) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::TypeRef(_, _) => {
      if let Some((def, path)) = expanded.resolve_to_struct_with_ref() {
        def
          .definition_ref
          .as_deref()
          .map(str::to_owned)
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else if let Some((def, path)) = expanded.resolve_to_enum_with_ref() {
        def
          .definition_ref()
          .map(|r| r.as_ref().to_owned())
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else {
        None
      }
    }
    _ => None,
  }
}

pub(crate) fn is_statically_coherent_nominal_type(annotation: &CalcitTypeAnnotation) -> bool {
  nominal_def_ref_of(annotation).is_some()
}

pub(super) fn is_statically_coherent_nominal_ready(annotation: &CalcitTypeAnnotation) -> bool {
  let Some(def_ref) = nominal_def_ref_of(annotation) else {
    return false;
  };
  if let Some((ns, def)) = def_ref.rsplit_once('/')
    && definition_has_pending_impl_compilation(ns, def)
  {
    return false;
  }
  true
}

/// Resolve an expression's static type alongside whether its static impl table
/// is known to contain every runtime trait impl. Nested `CoreLet`, `If`,
/// `impl-traits`, and struct field-update expressions traverse their inputs in a
/// single linear pass.
pub(crate) fn resolve_type_and_impl_completeness(expr: &Calcit, scope_types: &ScopeTypes) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
  match expr {
    Calcit::Struct(_) | Calcit::Enum(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) => (resolve_type_value(expr, scope_types), true),
    Calcit::Local(local) => {
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(|resolved| {
        !scope_types.has_incomplete_impls(&local.sym)
          && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
      });
      (ty, complete)
    }
    Calcit::Symbol { sym, info, .. } => {
      if scope_types.contains_key(sym) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = ty.as_deref().is_some_and(|resolved| {
          !scope_types.has_incomplete_impls(sym)
            && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        (ty, complete)
      } else {
        resolve_named_nominal_completeness(&info.at_ns, sym, None, expr, scope_types)
      }
    }
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_nominal_completeness(ns, def, *def_id, expr, scope_types),
    Calcit::List(items) => {
      let Some(head) = items.first() else {
        return (resolve_type_value(expr, scope_types), false);
      };
      if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _)) && items.len() >= 3 {
        let inner_scope = core_let_scope(items, scope_types);
        let tail = &items[items.len() - 1];
        let (ty, tail_complete) = resolve_type_and_impl_completeness(tail, &inner_scope);
        let complete = ty.as_deref().is_some_and(|resolved| {
          tail_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        return (ty, complete);
      }
      if is_core_fn_head(head, "do") && items.len() >= 2 {
        let tail = &items[items.len() - 1];
        let (ty, tail_complete) = resolve_type_and_impl_completeness(tail, scope_types);
        let complete = ty.as_deref().is_some_and(|resolved| {
          tail_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        return (ty, complete);
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) {
        return infer_if_branches(items, scope_types, true);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructNew)) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = matches!(ty.as_deref(), Some(CalcitTypeAnnotation::StructDef(_)));
        return (ty, complete);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeEnumNew)) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = matches!(ty.as_deref(), Some(CalcitTypeAnnotation::EnumDef(_)));
        return (ty, complete);
      }
      if is_impl_traits_call_head(head) {
        let Some(inner_base) = items.get(1) else {
          return (resolve_type_value(expr, scope_types), false);
        };
        let (Some(base), inner_complete) = resolve_type_and_impl_completeness(inner_base, scope_types) else {
          return (None, false);
        };
        let impl_values = items
          .iter()
          .skip(2)
          .map(|value| resolve_impl_annotation(value, scope_types))
          .collect::<Option<Vec<_>>>();
        if let Some(impl_values) = impl_values
          && let Some(attached) = attach_impls_to_type(base.as_ref(), inner_base, impl_values)
        {
          let ty = if matches!(
            head,
            Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
          ) {
            Some(attached)
          } else {
            resolve_type_value(expr, scope_types)
          };
          let complete = inner_complete
            && ty
              .as_deref()
              .is_some_and(|resolved| !matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)));
          return (ty, complete);
        }
        return (resolve_type_value(expr, scope_types), false);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeStruct), false);
        };
        let (struct_value, proto_complete) = resolve_struct_value_inner(proto, scope_types, true);
        let Some(struct_value) = struct_value else {
          return (proc_signature_return_type(&CalcitProc::NativeStruct), false);
        };
        let inferred = infer_struct_value_literal_type_with_proto(items, struct_value, scope_types);
        let complete = inferred.is_some() && proto_complete;
        let ty = inferred.or_else(|| proc_signature_return_type(&CalcitProc::NativeStruct));
        return (ty, complete);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructFromMap)) {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeStructFromMap), false);
        };
        let (struct_value, proto_complete) = resolve_struct_value_inner(proto, scope_types, true);
        let Some(struct_value) = struct_value else {
          return (proc_signature_return_type(&CalcitProc::NativeStructFromMap), false);
        };
        return (
          Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref))),
          proto_complete,
        );
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) || is_core_fn_head(head, "%::") {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeNamedEnumNew), false);
        };
        let (enum_proto, proto_complete) = resolve_enum_value_inner(proto, scope_types, true);
        let Some(enum_proto) = enum_proto else {
          return (proc_signature_return_type(&CalcitProc::NativeNamedEnumNew), false);
        };
        let inferred = infer_enum_annotation_with_proto(items, enum_proto, scope_types);
        let complete = inferred.as_deref().is_some_and(|resolved| {
          proto_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        let ty = inferred.or_else(|| proc_signature_return_type(&CalcitProc::NativeNamedEnumNew));
        return (ty, complete);
      }
      if matches!(
        head,
        Calcit::Proc(
          CalcitProc::NativeStructAssoc
            | CalcitProc::NativeStructAssocAt
            | CalcitProc::NativeStructWith
            | CalcitProc::NativeStructWithAt
        )
      ) || is_core_fn_head(head, "update")
      {
        if let Some(receiver) = items.get(1) {
          let (recv_ty, recv_complete) = resolve_type_and_impl_completeness(receiver, scope_types);
          if let Some(record_type) = recv_ty
            && record_type.resolve_to_struct().is_some()
          {
            let ty = if is_core_fn_head(head, "update") && matches!(head, Calcit::Fn { .. }) {
              resolve_type_value(expr, scope_types)
            } else {
              Some(record_type)
            };
            let complete = ty.as_deref().is_some_and(|resolved| {
              recv_complete
                && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
            });
            return (ty, complete);
          }
        }
        return (resolve_type_value(expr, scope_types), false);
      }
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(is_statically_coherent_nominal_ready);
      (ty, complete)
    }
    _ => {
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(is_statically_coherent_nominal_ready);
      (ty, complete)
    }
  }
}

pub(super) fn proc_signature_return_type(proc: &CalcitProc) -> Option<Arc<CalcitTypeAnnotation>> {
  proc.get_type_signature().map(|sig| sig.return_type.clone())
}

pub(super) fn definition_has_pending_impl_compilation(ns: &str, def: &str) -> bool {
  if program::lookup_runtime_ready(ns, def).is_some() {
    return false;
  }
  super::super::PREPROCESS_COMPILE_GUARD.with(|guard| {
    let guard = guard.borrow();
    if guard
      .iter()
      .any(|(namespace, definition)| namespace.as_ref() == ns && definition.as_ref() == def)
    {
      return true;
    }
    let pending = guard
      .iter()
      .filter_map(|(namespace, definition)| program::lookup_def_id(namespace, definition))
      .collect::<HashSet<_>>();
    !pending.is_empty() && program::compiled_initializer_has_pending_dependency(ns, def, &pending)
  })
}

pub(super) fn resolve_named_nominal_completeness(
  ns: &str,
  def: &str,
  def_id: Option<u32>,
  expr: &Calcit,
  scope_types: &ScopeTypes,
) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
  let ty = resolve_type_value(expr, scope_types);
  let is_nominal_def = ty
    .as_deref()
    .is_some_and(|resolved| matches!(resolved, CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_)))
    || program::lookup_def_code(ns, def)
      .as_ref()
      .is_some_and(code_resolves_to_nominal_type_def);
  if !is_nominal_def {
    return (ty, false);
  }
  if program::lookup_runtime_ready(ns, def).is_some() {
    return (ty, true);
  }
  if definition_has_pending_impl_compilation(ns, def) {
    return (ty, false);
  }
  if !program::has_def_code(ns, def) {
    return (ty, true);
  }
  match resolve_program_value_for_preprocess(ns, def, def_id) {
    Some(Calcit::StructDef(struct_def)) => (Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))), true),
    Some(Calcit::EnumDef(enum_def)) => (Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))), true),
    Some(Calcit::Struct(struct_value)) => (Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref))), true),
    Some(_) => (ty, !definition_has_pending_impl_compilation(ns, def)),
    None => (ty, false),
  }
}

/// Whether `expr` denotes a value whose static impl table is known to contain
/// every trait impl present at runtime. Parameters, pattern bindings, `TypeRef`
/// values, opaque calls, and nested `impl-traits` calls built on incomplete bases
/// may already carry extra runtime impls, so missing required parent checks are
/// deferred to runtime while duplicate checks remain active.
pub(crate) fn expr_has_complete_impls(expr: &Calcit, resolved: &CalcitTypeAnnotation, scope_types: &ScopeTypes) -> bool {
  match expr {
    Calcit::Import(CalcitImport { ns, def, .. }) if definition_has_pending_impl_compilation(ns, def) => {
      return false;
    }
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) && definition_has_pending_impl_compilation(&info.at_ns, sym) => {
      return false;
    }
    _ => {}
  }
  match expr {
    Calcit::Struct(_) | Calcit::Enum(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) => true,
    Calcit::Local(local) => {
      !scope_types.has_incomplete_impls(&local.sym)
        && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
    }
    Calcit::Symbol { sym, info, .. } => {
      if scope_types.contains_key(sym) {
        !scope_types.has_incomplete_impls(sym)
          && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
      } else {
        resolve_named_nominal_completeness(&info.at_ns, sym, None, expr, scope_types).1
      }
    }
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_nominal_completeness(ns, def, *def_id, expr, scope_types).1,
    Calcit::List(items) => {
      let Some(head) = items.first() else {
        return false;
      };
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructNew)) {
        return matches!(resolved, CalcitTypeAnnotation::StructDef(_));
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeEnumNew)) {
        return matches!(resolved, CalcitTypeAnnotation::EnumDef(_));
      }
      if is_impl_traits_call_head(head) {
        return items
          .get(1)
          .is_some_and(|inner_base| resolve_type_and_impl_completeness(inner_base, scope_types).1)
          && items.iter().skip(2).all(|arg| resolve_impl_annotation(arg, scope_types).is_some());
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStruct | CalcitProc::NativeStructFromMap)) {
        return items
          .get(1)
          .is_some_and(|proto| resolve_struct_value_inner(proto, scope_types, true).1);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) || is_core_fn_head(head, "%::") {
        return items
          .get(1)
          .is_some_and(|proto| resolve_enum_value_inner(proto, scope_types, true).1);
      }
      if matches!(
        head,
        Calcit::Proc(
          CalcitProc::NativeStructAssoc
            | CalcitProc::NativeStructAssocAt
            | CalcitProc::NativeStructWith
            | CalcitProc::NativeStructWithAt
        )
      ) || is_core_fn_head(head, "update")
      {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return items.get(1).is_some_and(|receiver| {
          let (recv_ty, recv_complete) = resolve_type_and_impl_completeness(receiver, scope_types);
          recv_complete && recv_ty.is_some_and(|ty| ty.resolve_to_struct().is_some())
        });
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _)) && items.len() >= 3 {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return resolve_type_and_impl_completeness(expr, scope_types).1;
      }
      if is_core_fn_head(head, "do") && items.len() >= 2 {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return items
          .iter()
          .last()
          .is_some_and(|tail| resolve_type_and_impl_completeness(tail, scope_types).1);
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) && items.len() == 4 {
        // A joined `TypeRef` may carry runtime impls its declaration table lacks unless it is statically coherent.
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return infer_if_branches(items, scope_types, true).1;
      }
      is_statically_coherent_nominal_ready(resolved)
    }
    _ => is_statically_coherent_nominal_ready(resolved),
  }
}

/// Static coherence check for `impl-traits`: reject duplicate implementations of
/// one nominal trait origin on the same type, and require impls of all traits
/// each attached origin declares in `requires`.
pub(crate) fn check_impl_attachment_coherence(args: &CalcitList, scope_types: &ScopeTypes) -> Option<(&'static str, String)> {
  let base_expr = args.first()?;
  let (Some(base), resolved_complete) = resolve_type_and_impl_completeness(base_expr, scope_types) else {
    return None;
  };
  let base_impls_complete = resolved_complete
    && (!matches!(base.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(base.as_ref()));
  let mut impls: Vec<Arc<CalcitImpl>> = match base.as_ref() {
    CalcitTypeAnnotation::StructDef(definition) | CalcitTypeAnnotation::Struct(definition, _) => definition.impls.to_vec(),
    CalcitTypeAnnotation::EnumDef(definition) | CalcitTypeAnnotation::Enum(definition, _) => definition.impls().to_vec(),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let reference = name.trim_start_matches('\'').trim_start_matches(':');
      if let Some((ns, def)) = reference.rsplit_once('/')
        && let Some(resolved) = resolve_program_value_for_preprocess(ns, def, None)
      {
        match resolved {
          Calcit::StructDef(definition) => definition.impls.to_vec(),
          Calcit::EnumDef(definition) => definition.impls().to_vec(),
          _ => base
            .resolve_to_struct()
            .map(|definition| definition.impls)
            .or_else(|| base.resolve_to_enum().map(|definition| definition.impls().to_vec()))?,
        }
      } else {
        base
          .resolve_to_struct()
          .map(|definition| definition.impls)
          .or_else(|| base.resolve_to_enum().map(|definition| definition.impls().to_vec()))?
      }
    }
    _ => return None,
  };
  let mut all_resolved = true;
  for value in args.iter().skip(1) {
    match resolve_impl_annotation(value, scope_types) {
      Some(imp) => impls.push(imp),
      None => all_resolved = false,
    }
  }
  for (idx, imp) in impls.iter().enumerate() {
    let Some(origin) = imp.origin() else { continue };
    if impls[..idx].iter().any(|earlier| {
      earlier
        .origin()
        .is_some_and(|earlier_origin| same_static_trait_origin(earlier_origin, origin))
    }) {
      return Some((
        "E_DUPLICATE_TRAIT_IMPL",
        format!(
          "duplicate implementation of trait {} on the same type; a type has at most one implementation per nominal trait origin",
          origin.origin_label()
        ),
      ));
    }
  }
  if !all_resolved || !base_impls_complete {
    return None;
  }
  for imp in impls.iter() {
    let Some(origin) = imp.origin() else { continue };
    let Ok(reachable) = origin.normalized_reachable_traits() else {
      continue;
    };
    for required in reachable.iter().filter(|required| !same_static_trait_origin(required, origin)) {
      let attached = impls.iter().any(|candidate| {
        candidate
          .origin()
          .is_some_and(|candidate_origin| same_static_trait_origin(candidate_origin, required))
      });
      if !attached {
        return Some((
          "E_IMPL_MISSING_REQUIRED_TRAIT",
          format!(
            "an impl of trait {} requires an impl of trait {} on the same type; attach one before or with it",
            origin.origin_label(),
            required.origin_label()
          ),
        ));
      }
    }
  }
  None
}

pub(super) fn extract_impl_associated_types(form: &Calcit) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
  let Calcit::List(bindings_list) = form else {
    return None;
  };
  let start = usize::from(bindings_list.first().is_some_and(is_list_constructor));
  let mut out = Vec::new();
  for binding in bindings_list.iter().skip(start) {
    let Calcit::List(pair) = binding else { return None };
    let offset = usize::from(pair.first().is_some_and(is_list_constructor));
    let (Some(raw_name), Some(raw_type)) = (pair.get(offset), pair.get(offset + 1)) else {
      return None;
    };
    let (assoc_name, assoc_params) = if let Calcit::List(header) = raw_name {
      let header_offset = usize::from(header.first().is_some_and(is_list_constructor));
      let head_name = extract_impl_field_name(header.get(header_offset)?)?;
      let mut params = Vec::new();
      for p in header.iter().skip(header_offset + 1) {
        let unwrapped = normalize_static_metadata_form(p);
        let param_tag = extract_impl_field_name(&unwrapped)?;
        params.push(Arc::from(param_tag.ref_str()));
      }
      (head_name, params)
    } else {
      (extract_impl_field_name(raw_name)?, vec![])
    };
    let normalized_type = normalize_static_metadata_form(raw_type);
    let assoc_ty = crate::builtins::structs::parse_impl_associated_type_form(&normalized_type, &[]);
    out.push(crate::calcit::CalcitAssociatedTypeBinding::generic(
      assoc_name,
      assoc_params,
      assoc_ty,
    ));
  }
  Some(out)
}

/// Static declaration check for `&impl::new origin entries...`: verify that
/// associated type bindings match those declared on the origin trait.
pub(crate) fn check_impl_associated_types_declaration(args: &CalcitList, scope_types: &ScopeTypes) -> Option<(&'static str, String)> {
  let (_, origin) = resolve_impl_origin(args.first()?, scope_types)?;
  let trait_def = origin?;
  let mut associated_types = Vec::new();
  for item in args.iter().skip(1) {
    let Some((field, value)) = extract_impl_pair(item) else {
      continue;
    };
    let Some(field_name) = extract_impl_field_name(field) else {
      continue;
    };
    if field_name.ref_str() == "&associated-types"
      && let Some(parsed) = extract_impl_associated_types(value)
    {
      associated_types.extend(parsed);
    }
  }
  match crate::builtins::structs::validate_trait_impl_associated_types(&trait_def, &associated_types) {
    Ok(()) => None,
    Err(err) => {
      let code = match err.code() {
        Some("E_TRAIT_ASSOC_TYPE_MISSING") => "E_TRAIT_ASSOC_TYPE_MISSING",
        _ => "E_TRAIT_ASSOC_TYPE_UNKNOWN",
      };
      Some((code, err.msg))
    }
  }
}

/// Static declaration check for `&trait::new`: verify every `Self::Assoc` projection
/// in method signatures refers to an associated type declared on the trait or a parent.
pub(crate) fn check_trait_associated_types_declaration(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<String> {
  let arg_trait_name = match args.first() {
    Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
    Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(sym.as_ref()),
    _ => None,
  };
  let mut trait_def = match lookup_source_backed_trait_def(file_ns, def_name)
    .filter(|source_child| arg_trait_name.is_none_or(|name| source_child.name.ref_str() == name))
  {
    Some(source_child) => source_child.with_definition_ref(file_ns, def_name),
    None => {
      let mut list_items = vec![Calcit::Proc(CalcitProc::NativeTraitNew)];
      list_items.extend(args.iter().cloned());
      infer_trait_value(&CalcitList::from(list_items.as_slice()), scope_types)?
    }
  };
  if let Some(Calcit::List(parents)) = args.get(2) {
    let resolved: Vec<Arc<CalcitTrait>> = parents
      .iter()
      .filter(|item| !is_list_constructor(item))
      .filter_map(|item| resolve_trait_parent_for_preprocess(item, scope_types))
      .collect();
    if !resolved.is_empty() {
      trait_def.requires = Arc::new(resolved);
    }
  }
  builtins::meta::validate_trait_self_assoc_projections(&trait_def)
    .err()
    .map(|err| err.msg)
}

/// Synthesize the concrete metadata type produced by `&impl::new` without
/// executing method bodies. This lets local impl bindings participate in
/// subsequent `impl-traits` inference just like top-level `defimpl` values.
pub(super) fn infer_impl_value(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<CalcitImpl> {
  let (name, origin) = resolve_impl_origin(xs.get(1)?, scope_types)?;
  let mut entries = Vec::with_capacity(xs.len().saturating_sub(2));
  let mut associated_types = Vec::new();
  for item in xs.iter().skip(2) {
    let (field, method) = extract_impl_pair(item)?;
    let field_name = extract_impl_field_name(field)?;
    if field_name.ref_str() == "&associated-types" {
      associated_types.extend(extract_impl_associated_types(method)?);
      continue;
    }
    entries.push((field_name, method.to_owned()));
  }
  entries.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  if entries.windows(2).any(|pair| pair[0].0 == pair[1].0) {
    return None;
  }
  let fields = entries.iter().map(|(field, _)| field.to_owned()).collect();
  let values = entries.into_iter().map(|(_, method)| method).collect();
  Some(CalcitImpl {
    name,
    origin,
    fields: Arc::new(fields),
    values: Arc::new(values),
    associated_types: Arc::new(associated_types),
  })
}

pub(super) fn resolve_impl_annotation(value: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitImpl>> {
  let inferred = resolve_type_value(value, scope_types)?;
  match inferred.as_ref() {
    CalcitTypeAnnotation::Custom(inner) => match inner.as_ref() {
      Calcit::Impl(impl_def) => Some(impl_def.to_owned()),
      _ => None,
    },
    _ => None,
  }
}

/// Preserve the nominal data type of `impl-traits` while merging every impl
/// whose metadata is statically known. If any attachment is opaque, return
/// `None` so the builtin signature provides a conservative open type instead
/// of a nominal type with an incorrectly complete method table.
pub(super) fn infer_impl_attachment_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let base_expr = xs.get(1)?;
  let base = resolve_type_value(base_expr, scope_types)?;
  let impl_values = xs
    .iter()
    .skip(2)
    .map(|value| resolve_impl_annotation(value, scope_types))
    .collect::<Option<Vec<_>>>()?;
  attach_impls_to_type(base.as_ref(), base_expr, impl_values)
}

pub(super) fn attach_impls_to_type(
  base: &CalcitTypeAnnotation,
  base_expr: &Calcit,
  impl_values: Vec<Arc<CalcitImpl>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if impl_values.is_empty() {
    return None;
  }

  match base {
    CalcitTypeAnnotation::StructDef(struct_def) => {
      let mut attached = struct_def.as_ref().to_owned();
      attached.impls.extend(impl_values);
      Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(attached))))
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => {
      let mut attached = enum_def.as_ref().to_owned();
      let mut impls = attached.impls().to_vec();
      impls.extend(impl_values);
      attached.set_impls(impls);
      Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(attached))))
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      let mut attached = struct_def.as_ref().to_owned();
      attached.impls.extend(impl_values);
      Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(attached), args.clone())))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      let mut attached = enum_def.as_ref().to_owned();
      let mut impls = attached.impls().to_vec();
      impls.extend(impl_values);
      attached.set_impls(impls);
      Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(attached), args.clone())))
    }
    CalcitTypeAnnotation::TypeRef(_, args) => {
      // The expression's source distinguishes a definition value from an
      // instance whose schema refers to that same nominal definition.
      let source_definition = match base_expr {
        Calcit::Import(CalcitImport { ns, def, .. }) => program::lookup_def_code(ns, def),
        Calcit::Symbol { sym, info, .. } => program::lookup_def_code(&info.at_ns, sym),
        _ => None,
      };
      let is_definition_value = source_definition.as_ref().is_some_and(code_resolves_to_nominal_type_def);
      if let Some(mut attached) = base.resolve_to_struct() {
        attached.impls.extend(impl_values);
        if is_definition_value {
          Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(attached))))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(attached), args.clone())))
        }
      } else if let Some(mut attached) = base.resolve_to_enum() {
        let mut impls = attached.impls().to_vec();
        impls.extend(impl_values);
        attached.set_impls(impls);
        if is_definition_value {
          Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(attached))))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(attached), args.clone())))
        }
      } else {
        None
      }
    }
    _ => None,
  }
}

/// Preserve a nominal method contract through origin-qualified trait lowering.
pub(in super::super) fn lowered_trait_method_signature(
  xs: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let receiver_type = resolve_type_value(xs.get(3)?, scope_types)?;
  let receiver_traits = super::super::trait_list_for_receiver(receiver_type.as_ref(), scope_types);
  let trait_def = match xs.get(1)? {
    Calcit::Trait(definition) => definition.as_ref().clone(),
    // A declared capability is a source contract, not an evaluated impl.
    // Compare it with the same source origin; concrete receivers below still
    // require the exact evaluated nominal identity for implementation lookup.
    Calcit::Import(import) if receiver_traits.is_some() => {
      lookup_source_backed_trait_def(&import.ns, &import.def)?.with_definition_ref(&import.ns, &import.def)
    }
    Calcit::Import(import) => match program::lookup_runtime_ready(&import.ns, &import.def) {
      // Dispatch compares evaluated nominal identities. A fresh source
      // placeholder cannot stand in for an already evaluated trait here.
      Some(Calcit::Trait(definition)) => definition.as_ref().clone(),
      Some(_) => return None,
      None => lookup_source_backed_trait_def(&import.ns, &import.def)?.with_definition_ref(&import.ns, &import.def),
    },
    local @ Calcit::Local(_) => resolve_type_value(local, scope_types)?.as_trait_definition()?.clone(),
    _ => return None,
  };
  let method_name = match xs.get(2)? {
    Calcit::Tag(name) => name.ref_str(),
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym.as_ref(),
    _ => return None,
  };
  let matching_count = if let Some(traits) = receiver_traits {
    // A listed bound counts as is, so duplicates stay ambiguous. A trait that is
    // only required by a listed bound is also proven, as in surface method lookup.
    let direct = traits.iter().filter(|candidate| candidate.has_same_origin(&trait_def)).count();
    if direct > 0 {
      direct
    } else {
      let reachable = reachable_dispatch_traits(&traits).ok()?;
      reachable.iter().filter(|candidate| candidate.has_same_origin(&trait_def)).count()
    }
  } else {
    get_impls_from_type(receiver_type.as_ref())?
      .iter()
      .filter(|candidate| candidate.implements_trait(&trait_def))
      .count()
  };
  if matching_count != 1 {
    return None;
  }
  let method_type = trait_def
    .method_index(method_name)
    .and_then(|index| trait_def.method_types.get(index))?;
  super::super::resolve_trait_method_type(&trait_def, method_type.clone()).resolve_to_nonoptional_fn()
}

/// Resolve one selected method contract for both surface and spread calls.
pub(in super::super) fn method_call_signature(
  head: &Calcit,
  arguments: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(receiver_hint) | calcit::MethodKind::ExternalInvoke(receiver_hint)) = head
  else {
    return None;
  };
  let receiver_type = arguments
    .first()
    .and_then(|receiver| resolve_type_value(receiver, scope_types))
    .unwrap_or_else(|| receiver_hint.clone());
  let method_type = if let Some(traits) = super::super::trait_list_for_receiver(receiver_type.as_ref(), scope_types) {
    selected_trait_method(&traits, method_name).map(|candidate| candidate.method_type)?
  } else {
    let impls = get_impls_from_type(receiver_type.as_ref())?;
    let method = find_method_entry_for_type(receiver_type.as_ref(), &impls, method_name)?;
    // A core method shares the receiver-bound contract of its direct call, so
    // `.each xs f` relates elements and callback exactly like `each xs f`.
    if let Calcit::Fn { info, .. } = method
      && let Some(signature) = checked_method_signature(info, arguments, scope_types)
    {
      return Some(signature);
    }
    if let Calcit::Proc(proc) = method {
      let (namespace, definition) = proc.get_ns_def();
      let schema = program::lookup_def_schema(namespace, definition);
      if schema.as_function().is_some() {
        schema
      } else {
        infer_type_from_expr(method, scope_types)?
      }
    } else {
      infer_type_from_expr(method, scope_types)?
    }
  };
  method_type.resolve_to_nonoptional_fn()
}

pub(in super::super) fn checked_method_signature(
  info: &calcit::CalcitFn,
  arguments: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  if info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  let contract = resolve_checked_call_contract(&info.def_ns, &info.name, arguments, scope_types)?;
  let expected_types = contract.expected_types?;
  if expected_types.len() != arguments.len() || info.rest_type.is_some() {
    return None;
  }
  let declared = program::lookup_def_schema(&info.def_ns, &info.name);
  let schema_fn = declared.resolve_to_fn();
  let selected_case = schema_fn
    .as_deref()
    .and_then(|fn_annot| super::super::checked_call_contract::select_fn_case(fn_annot, &info.def_ns, arguments, scope_types));
  let where_bounds = selected_case.as_deref().map(|case| case.where_bounds.clone()).unwrap_or_else(|| {
    if info.where_bounds.is_empty() {
      schema_fn.map_or_else(|| info.where_bounds.clone(), |s| s.where_bounds.clone())
    } else {
      info.where_bounds.clone()
    }
  });
  Some(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: info.generics.clone(),
    where_bounds,
    arg_types: expected_types,
    return_type: contract.return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }))
}

/// Surface and lowered methods share argument proof and result substitution.
pub(super) fn infer_typed_method_result<'a>(
  signature: &CalcitFnTypeAnnotation,
  arguments: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let arguments = arguments.collect::<Vec<_>>();
  let projected;
  let (arguments, signature) = if arguments
    .iter()
    .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    let original = CalcitList::from(arguments.iter().copied().cloned().collect::<Vec<_>>().as_slice());
    let Ok(contract) = super::super::expanded_call_contract(signature, &original) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    projected = contract;
    (projected.0.iter().collect::<Vec<_>>(), &projected.1)
  } else {
    (arguments, signature)
  };
  let arity = signature.call_arity();
  if arguments.len() < arity.min || arity.max.is_some_and(|max| arguments.len() > max) {
    return calcit::DYNAMIC_TYPE.clone();
  }
  let Some(actual_types) = arguments
    .iter()
    .map(|argument| resolve_type_value(argument, scope_types))
    .collect::<Option<Vec<_>>>()
  else {
    return calcit::DYNAMIC_TYPE.clone();
  };
  let Some(receiver_bindings) = actual_types
    .first()
    .and_then(|receiver| method_receiver_bindings(receiver, signature, Some(scope_types)))
  else {
    return calcit::DYNAMIC_TYPE.clone();
  };
  // Freshen every callee variable before binding the receiver. Substituting
  // caller types first could capture a same-named, still-unbound method generic.
  // Implicit trait self variables participate in the same call proof.
  let mut generics = signature.generics.as_ref().clone();
  generics.extend(receiver_bindings.keys().cloned());
  let mut expected_types = signature.arg_types.clone();
  expected_types.extend(signature.rest_type.iter().cloned());
  expected_types.push(signature.return_type.clone());
  let mut proof = scope_types.call_type_proof(&generics, &expected_types, &actual_types);
  prepare_generic_call_inputs(
    &mut proof,
    &generics,
    &signature.arg_types,
    signature.rest_type.as_ref(),
    arguments
      .iter()
      .zip(&actual_types)
      .enumerate()
      .filter_map(|(index, (argument, actual))| {
        let expected = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
        Some((*argument, actual.as_ref(), expected.as_ref()))
      }),
  );
  let mut deferred_empty_args = Vec::new();
  for (index, (argument, actual)) in arguments.iter().zip(&actual_types).enumerate() {
    let Some(expected) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    if super::super::empty_container_has_no_type_evidence(argument, expected.as_ref()) {
      if actual.contains_never() {
        deferred_empty_args.push((actual, expected));
      }
      continue;
    }
    if !proof.prove(actual.as_ref(), expected.as_ref()).is_proven() {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  for (actual, expected) in deferred_empty_args {
    if !proof.prove(actual.as_ref(), expected.as_ref()).is_proven() {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  for bound in signature.where_bounds.iter() {
    let variable = CalcitTypeAnnotation::TypeVar(bound.name.clone());
    if !proof
      .result(&variable)
      .is_some_and(|actual| scope_types.proves_trait_bound(&actual, &bound.as_type_annotation()))
    {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  invocation_return_type(signature, proof.result_or_open(&signature.return_type), false)
}
