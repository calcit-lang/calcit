//! Program- and module-level lowering into `TypedProgram`.

mod def_lowering;
mod fn_lowering;
mod impl_specialize;
mod option_padding;
mod type_slot_resolve;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CALCIT_INTERNAL_NS, CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImport, CalcitStructDef, CalcitSyntax, CalcitTrait,
  CalcitTypeAnnotation,
};
use crate::program;

use super::ast::{TypedExpr, TypedExprKind, TypedModule, TypedProgram};
use super::call_inference::lookup_import_type_by_ns_def;
use super::{normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};

pub use def_lowering::lower_definition;
pub(super) use def_lowering::{
  data_def_args_need_runtime_eval, peel_non_compact_quotes_in_data_def, resolve_named_enum_def, resolve_named_struct_def,
  resolve_named_trait_def,
};
pub(super) use fn_lowering::{
  expr_has_direct_await, extract_embedded_hint_fn_schema, fn_type_from_typed_fn, fn_type_from_typed_fn_full,
  fn_type_from_typed_fn_with_hint, is_hint_fn_form, lower_fn_form_with_scope, lower_runtime_fn,
};
pub(super) use impl_specialize::{extract_tag_from_calcit, lower_runtime_impl_def};
pub use type_slot_resolve::resolve_bound_type_slots_in_type;

fn is_defmacro_calcit(code: &Calcit) -> bool {
  match code {
    Calcit::Macro { .. } | Calcit::Syntax(CalcitSyntax::Defmacro, _) => true,
    Calcit::Thunk(thunk) => is_defmacro_calcit(thunk.get_code()),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro" => true,
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "defmacro" => true,
      Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def" => items.get(2).is_some_and(is_defmacro_calcit),
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "def" => {
        items.get(2).is_some_and(is_defmacro_calcit)
      }
      _ => false,
    },
    _ => false,
  }
}

fn is_compile_time_only_def(ns: &str, def_name: &str, entry: &program::CompiledDef) -> bool {
  matches!(entry.kind, program::CompiledDefKind::Macro | program::CompiledDefKind::Syntax)
    || is_defmacro_calcit(&entry.preprocessed_code)
    || entry.source_code.as_ref().is_some_and(is_defmacro_calcit)
    || entry
      .source_code
      .as_ref()
      .and_then(crate::calcit::type_annotation::type_alias_from_code)
      .is_some()
    || crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code).is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{def_name}"))
    || program::lookup_def_code(ns, def_name)
      .is_some_and(|code| is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some())
}

fn encode_type_alias_for_external_schemas(
  ns: &str,
  alias: &crate::calcit::type_annotation::TypeAliasDecl,
) -> Arc<CalcitTypeAnnotation> {
  let var_args: Vec<Arc<CalcitTypeAnnotation>> = alias
    .generics
    .iter()
    .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
    .collect();
  let expanded_body = alias.expand(ns, &var_args);
  let qualified_body = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&expanded_body), ns);
  let normalized_generics: Vec<Arc<str>> = alias
    .generics
    .iter()
    .map(|g| Arc::from(CalcitTypeAnnotation::canonical_type_var_name(g)))
    .collect();
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    normalized_generics,
    vec![],
    None,
    qualified_body,
    HashSet::new(),
  ))))
}

pub(super) fn qualify_struct_def_in_ns(raw: &CalcitStructDef, ns: &str, def_name: &str) -> Arc<CalcitStructDef> {
  Arc::new(raw.with_qualified_fields(ns, def_name, |ft| {
    qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(ft), ns)
  }))
}

pub(super) fn qualify_enum_def_in_ns(raw: &CalcitEnumDef, ns: &str, def_name: &str) -> Arc<CalcitEnumDef> {
  Arc::new(raw.with_qualified_payloads(ns, def_name, |pt| {
    qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(pt), ns)
  }))
}

pub(super) fn qualify_trait_def_in_ns(raw: &CalcitTrait, ns: &str, def_name: &str) -> Arc<CalcitTrait> {
  Arc::new(raw.with_qualified_methods(ns, def_name, |mt| {
    qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(mt), ns)
  }))
}

/// Lower a compiled program snapshot into [`TypedProgram`].
///
/// When `namespaces` is `Some`, only those namespaces are lowered; otherwise
/// all non-core namespaces in `compiled` are lowered in deterministic order.
pub fn lower_compiled_program(
  compiled: &program::CompiledProgram,
  namespaces: Option<&HashSet<String>>,
) -> Result<TypedProgram, String> {
  let mut modules = BTreeMap::new();
  for (ns, file_info) in compiled.iter() {
    if let Some(filter) = namespaces {
      if !filter.contains(ns.as_ref()) {
        if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
          let mut synthetic_defs = BTreeMap::new();
          for (def_name, entry) in file_info.defs.iter() {
            if is_compile_time_only_def(ns, def_name, entry) {
              continue;
            }
            if entry.synthesized_impl.is_some()
              || def_name.starts_with("&calcit:test:")
              || def_name.as_ref() == "&calcit:check-examples"
            {
              let lowered = lower_definition(ns, def_name, entry, compiled)?;
              synthetic_defs.insert(def_name.clone(), lowered);
            }
          }
          if !synthetic_defs.is_empty() {
            modules.insert(
              ns.clone(),
              TypedModule {
                namespace: ns.clone(),
                defs: synthetic_defs,
              },
            );
          }
        }
        continue;
      }
    } else if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      let bundled_defs = crate::core_runtime_snapshot()
        .ok()
        .and_then(|s| s.files.get(ns.as_ref()))
        .map(|f| &f.defs);
      let mut synthetic_defs = BTreeMap::new();
      for (def_name, entry) in file_info.defs.iter() {
        if is_compile_time_only_def(ns, def_name, entry) {
          continue;
        }
        let is_non_bundled = bundled_defs.is_none_or(|b| !b.contains_key(def_name.as_ref()));
        if def_name.starts_with("&calcit:test:") || def_name.as_ref() == "&calcit:check-examples" || is_non_bundled {
          let lowered = lower_definition(ns, def_name, entry, compiled)?;
          synthetic_defs.insert(def_name.clone(), lowered);
        }
      }
      if !synthetic_defs.is_empty() {
        modules.insert(
          ns.clone(),
          TypedModule {
            namespace: ns.clone(),
            defs: synthetic_defs,
          },
        );
      }
      continue;
    }
    let mut defs = BTreeMap::new();
    for (def_name, entry) in file_info.defs.iter() {
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
      let lowered = lower_definition(ns, def_name, entry, compiled)?;
      defs.insert(def_name.clone(), lowered);
    }
    modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs,
      },
    );
  }

  let mut external_schemas = BTreeMap::new();
  let print_schema = CalcitTypeAnnotation::core_io_print_schema();
  for builtin_io in ["println", "eprintln", "echo"] {
    external_schemas.insert((Arc::from(CORE_NS), Arc::from(builtin_io)), print_schema.clone());
  }

  // Record compile-time type aliases (`deftype`), closed unions (`defunion`), and
  // external definition schemas from `compiled` and `PROGRAM_CODE_DATA` so `CoreLint`
  // remains 100% self-contained without consulting frontend caches.
  let deftype_marker: Arc<str> = Arc::from("#deftype");
  let union_marker: Arc<str> = Arc::from("#union-members");

  for (ns, file_info) in compiled.iter() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) || ns.as_ref() == CALCIT_INTERNAL_NS {
      continue;
    }
    for (def_name, entry) in file_info.defs.iter() {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if let Some(alias) = entry
        .source_code
        .as_ref()
        .and_then(crate::calcit::type_annotation::type_alias_from_code)
        .or_else(|| crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code))
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(ns, &alias),
        );
      }
      if let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&entry.preprocessed_code)
        .or_else(|| {
          entry
            .source_code
            .as_ref()
            .and_then(crate::calcit::type_annotation::resolve_type_def_from_code)
        })
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref())) {
        continue;
      }
      let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(ns, def_name, compiled));
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name.clone()), ty);
      }
    }
  }

  type ProgramDefEntrySnapshot = (Arc<str>, Calcit, Arc<CalcitTypeAnnotation>);
  let program_entries_snapshot: Vec<(Arc<str>, Vec<ProgramDefEntrySnapshot>)> = {
    if let Ok(prgm) = program::PROGRAM_CODE_DATA.read() {
      prgm
        .iter()
        .filter(|(ns, _)| !crate::calcit::is_bundled_core_ns(ns.as_ref()) && ns.as_ref() != CALCIT_INTERNAL_NS)
        .map(|(ns, file)| {
          let defs = file
            .defs
            .iter()
            .map(|(def_name, entry)| (def_name.clone(), entry.code.clone(), entry.schema.clone()))
            .collect();
          (ns.clone(), defs)
        })
        .collect()
    } else {
      Vec::new()
    }
  };

  for (ns, defs) in program_entries_snapshot {
    for (def_name, code, raw_schema) in defs {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if !external_schemas.contains_key(&(deftype_marker.clone(), full_key.clone()))
        && let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(&code)
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(&ns, &alias),
        );
      }
      if !external_schemas.contains_key(&(union_marker.clone(), full_key.clone()))
        && let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&code)
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), &ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some() {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref()))
        || external_schemas.contains_key(&(ns.clone(), def_name.clone()))
      {
        continue;
      }
      let resolved_ty = if let Some(resolved_def) = crate::calcit::type_annotation::resolve_type_def_from_code(&code) {
        match resolved_def {
          Calcit::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(&s, &ns, &def_name))),
          Calcit::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(&e, &ns, &def_name))),
          Calcit::UnionDef(u) => Arc::new(CalcitTypeAnnotation::Union(Arc::new(
            u.as_ref().clone().with_definition_ref(&ns, &def_name),
          ))),
          _ => normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns)),
        }
      } else if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(&ns, &def_name) {
        Arc::new(CalcitTypeAnnotation::trait_bound(qualify_trait_def_in_ns(
          &trait_def, &ns, &def_name,
        )))
      } else {
        let looked_up = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ns, &def_name, compiled));
        if !matches!(looked_up.as_ref(), CalcitTypeAnnotation::Dynamic) {
          looked_up
        } else {
          normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns))
        }
      };
      if !matches!(resolved_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name), resolved_ty);
      }
    }
  }

  let mut referenced_externals = BTreeSet::new();
  for module in modules.values() {
    for def in module.defs.values() {
      def.for_each_root_expr(|expr| {
        collect_external_targets_in_expr(expr, &modules, &mut referenced_externals);
      });
    }
  }
  for (ext_ns, ext_def) in referenced_externals {
    if external_schemas.contains_key(&(ext_ns.clone(), ext_def.clone())) {
      continue;
    }
    let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ext_ns, &ext_def, compiled));
    if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      external_schemas.insert((ext_ns, ext_def), ty);
    }
  }
  // Eagerly resolve all bound `TypeSlot` references inside external schemas too,
  // guaranteeing that every `TypedProgram` boundary is free of bound `TypeSlot`s.
  for ext_ty in external_schemas.values_mut() {
    *ext_ty = resolve_bound_type_slots_in_type(ext_ty);
  }
  let mut program = TypedProgram { modules, external_schemas };
  option_padding::pad_trailing_option_calls_in_program(&mut program, compiled);
  super::desugar::desugar_typed_program(&mut program);
  Ok(program)
}

fn collect_external_targets_in_expr(
  expr: &TypedExpr,
  modules: &BTreeMap<Arc<str>, TypedModule>,
  out: &mut BTreeSet<(Arc<str>, Arc<str>)>,
) {
  let target = match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => Some((ns, def)),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => Some((callee_ns, callee_def)),
    _ => None,
  };
  if let Some((ns, def)) = target
    && !modules.contains_key(ns.as_ref())
    && !crate::calcit::is_bundled_core_ns(ns.as_ref())
    && ns.as_ref() != CALCIT_INTERNAL_NS
  {
    out.insert((ns.clone(), def.clone()));
  }
  expr.for_each_child(|child| collect_external_targets_in_expr(child, modules, out));
}
