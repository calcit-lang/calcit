//! Definition-level lowering, export classification, and named nominal def resolution.

use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitList, CalcitProc, CalcitStructDef, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation,
};
use crate::js_ffi_source::parse_js_source;
use crate::program;
use crate::snapshot::{WasmExportBinding, parse_ffi_target, parse_wasm_export_binding};

use super::super::ast::{TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedLiteral};
use super::super::lower_expr::lower_expr;
use super::super::lower_nominal::{coerce_expr_to_expected_type, resolve_trait_def_from_expr};
use super::super::{LoweringNsGuard, normalize_lexical_type_vars, qualify_schema_type_refs_in_ns};
use super::fn_lowering::{extract_embedded_hint_fn_schema, lower_fn_form};
use super::impl_specialize::{lower_impl_new_form, lower_runtime_impl_def, specialize_synthetic_impl_fn};
use super::type_slot_resolve::resolve_type_slots_in_def;

/// Lower a single compiled definition into [`TypedDef`].
pub fn lower_definition(
  ns: &Arc<str>,
  name: &Arc<str>,
  entry: &program::CompiledDef,
  compiled: &program::CompiledProgram,
) -> Result<TypedDef, String> {
  let _ns_guard = LoweringNsGuard::enter(ns);
  let mut schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&entry.schema), ns);
  let mut effects = extract_effects(&schema);
  let code = &entry.preprocessed_code;

  if entry
    .source_code
    .as_ref()
    .and_then(crate::calcit::type_annotation::type_alias_from_code)
    .is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{name}"))
  {
    if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
      schema = Arc::new(CalcitTypeAnnotation::Tag);
    }
    return Ok(TypedDef {
      ns: ns.clone(),
      name: name.clone(),
      schema,
      effects,
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
        location: None,
      }),
    });
  }

  let kind = match code {
    Calcit::StructDef(def) => {
      let mut qualified = def.as_ref().clone();
      if qualified.definition_ref.is_none() {
        qualified.definition_ref = Some(Arc::from(format!("{ns}/{name}")));
      }
      qualified.field_types = Arc::new(def.field_types.iter().map(|ft| qualify_schema_type_refs_in_ns(ft, ns)).collect());
      TypedDefKind::StructDef(Arc::new(qualified))
    }
    Calcit::EnumDef(def) => TypedDefKind::EnumDef(def.clone()),
    Calcit::UnionDef(def) => {
      if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
        schema = Arc::new(CalcitTypeAnnotation::Tag);
      }
      TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(def.name.clone())),
        location: None,
      })
    }
    Calcit::Trait(def) => TypedDefKind::TraitDef(def.clone()),
    Calcit::Impl(impl_def) => TypedDefKind::ImplDef(lower_runtime_impl_def(impl_def, compiled)),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          && let Some(inferred_fn) = extract_embedded_hint_fn_schema(items).or_else(|| {
            crate::runner::preprocess::infer_static_type_from_expr(code).filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Fn(_)))
          })
        {
          schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&inferred_fn), ns);
          effects = extract_effects(&schema);
        }
        let export_kind = classify_export_kind(ns, name, items)?;
        let mut typed_fn = lower_fn_form(items, &schema, export_kind, compiled);
        if let Some(synth_meta) = entry.synthesized_impl.as_ref() {
          specialize_synthetic_impl_fn(ns, synth_meta, &mut typed_fn, &mut schema, compiled);
        }
        TypedDefKind::Function(typed_fn)
      }
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        let mut scope = HashMap::new();
        let mut init = items
          .get(2)
          .map(|expr| lower_expr(expr, &mut scope, compiled))
          .unwrap_or_else(|| TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Unit),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            location: None,
          });
        let value_ty = match schema.as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
            coerce_expr_to_expected_type(&mut init, inner);
            inner.clone()
          }
          _ => init.ty.clone(),
        };
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          || matches!(schema.as_ref(), CalcitTypeAnnotation::Ref(inner, _) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic))
        {
          schema = Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default()));
        }
        TypedDefKind::GlobalRef {
          init: Box::new(init),
          value_ty,
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
        if let Some(struct_def) = resolve_named_struct_def(ns, name, &schema, items) {
          TypedDefKind::StructDef(struct_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
        if let Some(enum_def) = resolve_named_enum_def(ns, name, &schema, items) {
          TypedDefKind::EnumDef(enum_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
          schema = Arc::new(CalcitTypeAnnotation::Tag);
        }
        TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
          location: None,
        })
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
        if let Some(trait_def) = resolve_named_trait_def(ns, name, &schema, items) {
          TypedDefKind::TraitDef(trait_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeImplNew)) => TypedDefKind::ImplDef(lower_impl_new_form(ns, name, items, compiled)),
      _ => lower_const_def_with_schema(code, &mut schema, compiled),
    },
    _ => lower_const_def_with_schema(code, &mut schema, compiled),
  };

  // JS external-object host traits (`:ffi {:backend :js :kind :external-object}`) and
  // external host input unions (`:ffi {:backend :js :kind :external-union}`) belong to `:js-ffi`.
  if program::lookup_def_ffi(ns, name).is_some_and(|ffi| {
    (matches!(kind, TypedDefKind::TraitDef(_)) && crate::snapshot::ffi_metadata_is_external_object(&ffi))
      || crate::snapshot::ffi_metadata_is_external_union(&ffi)
  }) {
    effects.js_ffi = true;
  }

  let mut def = TypedDef {
    ns: ns.clone(),
    name: name.clone(),
    schema,
    effects,
    kind,
  };
  resolve_type_slots_in_def(&mut def);
  Ok(def)
}

fn lower_const_def_with_schema(
  code: &Calcit,
  schema: &mut Arc<CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) -> TypedDefKind {
  let mut scope = HashMap::new();
  let mut lowered_const = lower_expr(code, &mut scope, compiled);
  if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    coerce_expr_to_expected_type(&mut lowered_const, schema);
  } else if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
    *schema = lowered_const.ty.clone();
  }
  TypedDefKind::Const(lowered_const)
}

fn extract_effects(schema: &CalcitTypeAnnotation) -> TypedEffects {
  let Some(fn_ty) = schema.resolve_to_fn() else {
    return TypedEffects::default();
  };
  let mut effects = TypedEffects::default();
  for feature in fn_ty.features.iter() {
    match feature.ref_str() {
      "state" => effects.state = true,
      "io" => effects.io = true,
      "js-ffi" => effects.js_ffi = true,
      _ => {}
    }
  }
  effects
}

fn classify_export_kind(ns: &str, name: &str, items: &CalcitList) -> Result<TypedExportKind, String> {
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _)) => {
      let owner = format!("{ns}/{name}");
      let binding: WasmExportBinding = match program::lookup_def_ffi(ns, name) {
        Some(ffi) => parse_wasm_export_binding(&ffi, &owner)?.unwrap_or_default(),
        None => WasmExportBinding::default(),
      };
      Ok(TypedExportKind::WasmExport {
        interface: binding.interface,
        symbol: binding.symbol.unwrap_or_else(|| name.to_owned()),
      })
    }
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => {
      let mut str_args = items.iter().skip(3).filter_map(|it| match it {
        Calcit::Str(s) => Some(s.to_string()),
        _ => None,
      });
      let module = str_args.next().unwrap_or_default();
      let symbol = str_args.next().unwrap_or_else(|| name.to_owned());
      Ok(TypedExportKind::WasmImport { module, symbol })
    }
    Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => {
      if let Some(ffi) = program::lookup_def_ffi(ns, name)
        && let Some(js_impl) = parse_js_source(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?
      {
        let target = parse_ffi_target(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?;
        return Ok(TypedExportKind::JsFfi {
          source: js_impl.source,
          modules: js_impl.modules,
          target,
        });
      }
      Ok(TypedExportKind::Normal)
    }
    _ => Ok(TypedExportKind::Normal),
  }
}

pub(in crate::typed_ir) fn resolve_named_struct_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitStructDef>> {
  if let Some(Calcit::StructDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::Struct(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  // Handle `(&struct-def:impl-traits base impl1 ...)` by recursing into `base`.
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_struct_def(ns, name, schema, base_items);
  }
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_struct() {
    return Some(Arc::new(if def.definition_ref.is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructNew))) {
    if let Some(Calcit::StructDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, None))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::StructDef(def)) = crate::builtins::structs::new_struct(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

pub(in crate::typed_ir) fn data_def_args_need_runtime_eval(items: &CalcitList) -> bool {
  fn inner_needs_eval(expr: &Calcit) -> bool {
    match expr {
      Calcit::Local(_) => true,
      Calcit::List(xs) => {
        if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
        {
          return false;
        }
        xs.iter().any(inner_needs_eval)
      }
      Calcit::Map(m) => m.iter().any(|(k, v)| inner_needs_eval(k) || inner_needs_eval(v)),
      Calcit::Set(s) => s.iter().any(inner_needs_eval),
      _ => false,
    }
  }
  items.iter().skip(1).any(inner_needs_eval)
}

fn peel_non_compact_quote_form(form: &Calcit) -> Calcit {
  if let Calcit::List(xs) = form
    && xs.len() == 2
    && (matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      || matches!(xs.first(), Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "quote"))
    && crate::calcit::type_expr::desugar_quoted_form(form).is_none()
  {
    return xs[1].clone();
  }
  form.clone()
}

fn resolve_static_trait_imports_in_form(form: &Calcit, compiled: Option<&program::CompiledProgram>) -> Calcit {
  match form {
    Calcit::Import(_) => {
      if let Some(prog) = compiled
        && let Some(t) = resolve_trait_def_from_expr(form, prog)
      {
        return Calcit::Trait(t);
      }
      form.clone()
    }
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      {
        return form.clone();
      }
      Calcit::from(
        xs.iter()
          .map(|child| resolve_static_trait_imports_in_form(child, compiled))
          .collect::<Vec<_>>(),
      )
    }
    _ => form.clone(),
  }
}

pub(in crate::typed_ir) fn peel_non_compact_quotes_in_data_def(
  items: &CalcitList,
  compiled: Option<&program::CompiledProgram>,
) -> Calcit {
  let mut out: Vec<Calcit> = Vec::with_capacity(items.len());
  for (idx, item) in items.iter().enumerate() {
    if idx >= 2
      && let Calcit::List(pair) = item
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
    {
      let rest: Vec<&Calcit> = pair.iter().skip(1).collect();
      if rest.len().is_multiple_of(2) && rest.first().is_some_and(|first| !matches!(first, Calcit::List(_))) {
        let mut map_items = Vec::with_capacity(1 + rest.len() / 2);
        map_items.push(Calcit::Proc(CalcitProc::NativeMap));
        for kv in rest.as_chunks::<2>().0 {
          let k = peel_non_compact_quote_form(kv[0]);
          let v = resolve_static_trait_imports_in_form(kv[1], compiled);
          map_items.push(Calcit::from(vec![k, v]));
        }
        out.push(Calcit::from(map_items));
        continue;
      }
      out.push(resolve_static_trait_imports_in_form(item, compiled));
    } else if idx >= 2
      && let Calcit::List(pair) = item
      && pair.len() >= 3
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List)))
    {
      let mut new_pair: Vec<Calcit> = pair.iter().cloned().collect();
      new_pair[2] = resolve_static_trait_imports_in_form(&peel_non_compact_quote_form(&new_pair[2]), compiled);
      out.push(Calcit::from(new_pair));
    } else {
      out.push(item.clone());
    }
  }
  Calcit::from(out)
}

pub(in crate::typed_ir) fn resolve_named_enum_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitEnumDef>> {
  if let Some(Calcit::EnumDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::Enum(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_enum_def(ns, name, schema, base_items);
  }
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_enum() {
    return Some(Arc::new(if def.definition_ref().is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumNew))) {
    if let Some(Calcit::EnumDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&Calcit::List(Arc::new(items.clone())))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::EnumDef(def)) = crate::builtins::structs::new_enum(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

pub(in crate::typed_ir) fn resolve_named_trait_def(
  ns: &str,
  name: &str,
  schema: &CalcitTypeAnnotation,
  items: &CalcitList,
) -> Option<Arc<CalcitTrait>> {
  if let Some(Calcit::Trait(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::DynTrait(def) => return Some(def.clone()),
    CalcitTypeAnnotation::TraitSet(ts) if ts.len() == 1 => return Some(ts[0].clone()),
    CalcitTypeAnnotation::TraitDef(def) => return Some(def.clone()),
    _ => {}
  }
  if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(ns, name) {
    return Some(Arc::new(trait_def.with_definition_ref(ns, name)));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitNew))) {
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::Trait(def)) = crate::builtins::meta::trait_new(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}
