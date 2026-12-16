//! Type classification, WASM value type mapping, and nominal struct/enum layout templates.

use super::super::*;

// ---------------------------------------------------------------------------
// Type Mapping & Nominal Layout Registry
// ---------------------------------------------------------------------------

pub(crate) fn is_encoded_data_type(ty: &CalcitTypeAnnotation) -> bool {
  matches!(
    ty,
    CalcitTypeAnnotation::Custom(c)
      if matches!(c.as_ref(), calcit_core::calcit::Calcit::Tag(t) if t.ref_str() == "encoded-data")
  )
}

pub(crate) fn unwrap_schema_alias(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  if is_encoded_data_type(ty) {
    return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    )));
  }
  if let CalcitTypeAnnotation::AssocType(base, assoc, args) = ty {
    let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
    if projected.as_ref() != ty {
      return Some(unwrap_schema_alias(projected.as_ref()).unwrap_or(projected));
    }
    return None;
  }
  let CalcitTypeAnnotation::TypeRef(name, args) = ty else {
    return None;
  };
  let arc_ty = Arc::new(ty.clone());
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&arc_ty);
  if !Arc::ptr_eq(&expanded, &arc_ty) && expanded.as_ref() != ty {
    return Some(calcit_core::typed_ir::resolve_bound_type_slots_in_type(&expanded));
  }
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if !stripped.contains('/') && !matches!(stripped, "Option" | "Result") {
    return ACTIVE_MODULE_NAMESPACES.with(|slot| {
      for ns in slot.borrow().iter() {
        let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{stripped}")), args.clone()));
        let q_exp = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
        if !Arc::ptr_eq(&q_exp, &qualified) && q_exp.as_ref() != qualified.as_ref() {
          return Some(calcit_core::typed_ir::resolve_bound_type_slots_in_type(&q_exp));
        }
      }
      None
    });
  }
  None
}

pub(in crate::perceus_codegen) fn qualify_unqualified_type_refs(
  ty: &Arc<CalcitTypeAnnotation>,
  ns: &str,
  generics: &[Arc<str>],
) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let mapped_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect();
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if !ns.is_empty()
        && !matches!(stripped, "Option" | "Result")
        && !generics.iter().any(|g| g.as_ref() == stripped)
        && let Some((res_ns, res_def)) = calcit_core::program::resolve_type_name_in_ns(ns, stripped)
      {
        return Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{res_ns}/{res_def}")),
          Arc::new(mapped_args),
        ));
      }
      if !stripped.contains('/') && !matches!(stripped, "Option" | "Result") && !generics.iter().any(|g| g.as_ref() == stripped) {
        Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{ns}/{stripped}")),
          Arc::new(mapped_args),
        ))
      } else {
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(mapped_args)))
      }
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(qualify_unqualified_type_refs(inner, ns, generics))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(qualify_unqualified_type_refs(inner, ns, generics))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      qualify_unqualified_type_refs(k, ns, generics),
      qualify_unqualified_type_refs(v, ns, generics),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|it| qualify_unqualified_type_refs(it, ns, generics)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect()),
    )),
    CalcitTypeAnnotation::Enum(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect()),
    )),
    _ => ty.clone(),
  }
}

pub(in crate::perceus_codegen) fn numeric_refinement_for_core_converter(
  name: &str,
) -> Option<calcit_core::calcit::CalcitNumericRefinement> {
  use calcit_core::calcit::CalcitNumericRefinement::*;
  match name {
    "number->int8" => Some(Int8),
    "number->int16" => Some(Int16),
    "number->int32" => Some(Int32),
    "number->int64" => Some(Int64),
    "number->uint8" => Some(UInt8),
    "number->uint16" => Some(UInt16),
    "number->uint32" => Some(UInt32),
    "number->uint64" => Some(UInt64),
    "number->float32" => Some(Float32),
    "number->float64" => Some(Float64),
    _ => None,
  }
}

pub(crate) fn wasm_val_type(ty: &CalcitTypeAnnotation) -> ValType {
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => ValType::F64,
    CalcitTypeAnnotation::TypeRef(..) | CalcitTypeAnnotation::AssocType(..) => unwrap_schema_alias(ty)
      .map(|expanded| wasm_val_type(expanded.as_ref()))
      .unwrap_or(ValType::I32),
    _ => ValType::I32,
  }
}

#[derive(Clone, Debug)]
pub(crate) struct UserFnInfo {
  pub(crate) func_idx: u32,
  pub(crate) param_types: Vec<ValType>,
  pub(crate) borrowed_heap_params: Vec<bool>,
  pub(crate) ret_type: ValType,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct ClosureLayout {
  pub(in crate::perceus_codegen) desc_id: i32,
  pub(in crate::perceus_codegen) captures: Vec<(ValType, RcOwnershipClass)>,
  pub(in crate::perceus_codegen) total_bytes: i32,
  pub(in crate::perceus_codegen) kind_and_size: i32,
}

impl ClosureLayout {
  pub(in crate::perceus_codegen) fn has_heap_captures(&self) -> bool {
    self.captures.iter().any(|(_, own)| own.is_heap_managed())
  }

  pub(in crate::perceus_codegen) fn capture_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct LambdaEntry {
  pub(in crate::perceus_codegen) owner: String,
  pub(in crate::perceus_codegen) func: PerceusFn,
  pub(in crate::perceus_codegen) captures: Vec<(PerceusParam, ValType, Arc<CalcitTypeAnnotation>)>,
  pub(in crate::perceus_codegen) ret_eff_ty: Arc<CalcitTypeAnnotation>,
  pub(in crate::perceus_codegen) closure_layout_idx: usize,
  pub(in crate::perceus_codegen) table_idx: u32,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct GlobalFnWrapper {
  pub(in crate::perceus_codegen) target_ns: String,
  pub(in crate::perceus_codegen) target_def: String,
  pub(in crate::perceus_codegen) table_idx: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct StructFieldLayout {
  pub(crate) tag: EdnTag,
  pub(crate) ty: Arc<CalcitTypeAnnotation>,
  pub(crate) val_type: ValType,
  pub(crate) ownership: RcOwnershipClass,
}

#[derive(Clone, Debug)]
pub(crate) struct StructLayout {
  pub(crate) desc_id: i32,
  pub(crate) base_key: String,
  pub(crate) short_name_tag_id: i32,
  pub(crate) struct_def_id: i32,
  pub(crate) field_tag_ids: Vec<i32>,
  pub(crate) fields: Vec<StructFieldLayout>,
  pub(crate) total_bytes: i32,
  pub(crate) kind_and_size: i32,
}

impl StructLayout {
  pub(crate) fn has_heap_fields(&self) -> bool {
    self.fields.iter().any(|f| f.ownership.is_heap_managed())
  }

  pub(crate) fn field_offset(&self, index: usize) -> u64 {
    let base = if self.base_key == "calcit.core/Tuple" { 16 } else { 8 };
    base + (index as u64) * 8
  }

  pub(crate) fn nominal_field_offset(index: usize) -> u64 {
    8 + (index as u64) * 8
  }

  pub(crate) fn resolve_field_index(&self, field: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.fields.get(idx).is_some_and(|f| &f.tag == field)
    {
      return Some(idx);
    }
    self.fields.iter().position(|f| &f.tag == field)
  }
}

#[derive(Clone, Debug)]
pub(crate) struct EnumVariantLayout {
  pub(crate) tag: EdnTag,
  pub(crate) payload_types: Vec<Arc<CalcitTypeAnnotation>>,
  pub(crate) payloads: Vec<(ValType, RcOwnershipClass)>,
}

#[derive(Clone, Debug)]
pub(crate) struct EnumLayout {
  pub(crate) desc_id: i32,
  pub(crate) enum_def_id: i32,
  pub(crate) base_key: String,
  pub(crate) variants: Vec<EnumVariantLayout>,
  pub(crate) total_bytes: i32,
  pub(crate) kind_and_size: i32,
}

impl EnumLayout {
  pub(crate) fn has_heap_payloads(&self) -> bool {
    self
      .variants
      .iter()
      .any(|v| v.payloads.iter().any(|(_, own)| own.is_heap_managed()))
  }

  pub(crate) fn payload_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }

  pub(crate) fn resolve_variant_index(&self, tag: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.variants.get(idx).is_some_and(|v| &v.tag == tag)
    {
      return Some(idx);
    }
    self.variants.iter().position(|v| &v.tag == tag)
  }
}

#[derive(Clone, Debug)]
pub(crate) struct StructFieldTemplate {
  pub(crate) tag: EdnTag,
  pub(crate) ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(crate) struct StructTemplate {
  pub(crate) base_key: String,
  pub(crate) generics: Vec<Arc<str>>,
  pub(crate) fields: Vec<StructFieldTemplate>,
}

pub(in crate::perceus_codegen) struct CoreBuiltinTemplates {
  pub(in crate::perceus_codegen) structs: HashMap<String, StructTemplate>,
  pub(in crate::perceus_codegen) enums: HashMap<String, EnumTemplate>,
}

pub(in crate::perceus_codegen) static CORE_BUILTIN_TEMPLATES: LazyLock<CoreBuiltinTemplates> =
  LazyLock::new(CoreBuiltinTemplates::build);

impl CoreBuiltinTemplates {
  pub(in crate::perceus_codegen) fn build() -> Self {
    let mut structs = HashMap::new();
    let mut enums = HashMap::new();
    let Ok(snapshot) = calcit_core::core_snapshot() else {
      return Self { structs, enums };
    };
    let Some(core_file) = snapshot.files.get(CORE_NS) else {
      return Self { structs, enums };
    };
    for (def_name, entry) in &core_file.defs {
      let Ok(calcit_code) = calcit_core::data::cirru::code_to_calcit(&entry.code, CORE_NS, def_name, vec![]) else {
        continue;
      };
      let Some(resolved) = resolve_type_def_from_code(&calcit_code) else {
        continue;
      };
      let qualified = format!("{CORE_NS}/{def_name}");
      match resolved {
        calcit_core::Calcit::StructDef(def) => {
          let tmpl = StructTemplate::from_def(&def, Some(CORE_NS));
          structs.insert(qualified, tmpl.clone());
          structs.insert(def_name.clone(), tmpl);
        }
        calcit_core::Calcit::EnumDef(def) => {
          let tmpl = EnumTemplate::from_def(&def, Some(CORE_NS));
          enums.insert(qualified, tmpl.clone());
          enums.insert(def_name.clone(), tmpl);
        }
        _ => {}
      }
    }
    Self { structs, enums }
  }
}

impl StructTemplate {
  pub(in crate::perceus_codegen) fn from_def(def: &CalcitStructDef, fallback_ns: Option<&str>) -> Self {
    let base_key = def
      .definition_ref
      .as_deref()
      .map(str::to_owned)
      .or_else(|| fallback_ns.map(|ns| format!("{ns}/{}", def.name.ref_str())))
      .unwrap_or_else(|| def.name.ref_str().to_owned());
    let def_ns = base_key.split_once('/').map(|(ns, _)| ns);
    let fields = def
      .fields
      .iter()
      .enumerate()
      .map(|(i, tag)| {
        let raw_ty = def
          .field_types
          .get(i)
          .cloned()
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
        let ty = if let Some(ns) = def_ns {
          qualify_unqualified_type_refs(&raw_ty, ns, def.generics.as_ref())
        } else {
          raw_ty
        };
        StructFieldTemplate { tag: tag.clone(), ty }
      })
      .collect();
    Self {
      base_key,
      generics: def.generics.as_ref().clone(),
      fields,
    }
  }

  pub(crate) fn builtin_core_struct(stripped: &str) -> Option<Self> {
    CORE_BUILTIN_TEMPLATES.structs.get(stripped).cloned()
  }
}

#[derive(Clone, Debug)]
pub(crate) struct EnumVariantTemplate {
  pub(crate) tag: EdnTag,
  pub(crate) payload_types: Vec<Arc<CalcitTypeAnnotation>>,
}

#[derive(Clone, Debug)]
pub(crate) struct EnumTemplate {
  pub(crate) base_key: String,
  pub(crate) generics: Vec<Arc<str>>,
  pub(crate) variants: Vec<EnumVariantTemplate>,
}

impl EnumTemplate {
  pub(in crate::perceus_codegen) fn from_def(def: &CalcitEnumDef, fallback_ns: Option<&str>) -> Self {
    let raw_base_owned;
    let raw_base = if let Some(r) = def.definition_ref() {
      r.as_ref()
    } else if let Some(ns) = fallback_ns {
      raw_base_owned = format!("{ns}/{}", def.name().ref_str());
      raw_base_owned.as_str()
    } else {
      def.name().ref_str()
    };
    let variant_names: Vec<&str> = def.variants().iter().map(|v| v.tag.ref_str()).collect();
    let base_key = if matches!(raw_base, "Option" | "calcit.core/Option")
      && (variant_names == ["none", "some"] || variant_names == ["some", "none"])
    {
      "calcit.core/Option".to_owned()
    } else if matches!(raw_base, "Result" | "calcit.core/Result") && (variant_names == ["err", "ok"] || variant_names == ["ok", "err"])
    {
      "calcit.core/Result".to_owned()
    } else {
      raw_base.to_owned()
    };
    let def_ns = raw_base.split_once('/').map(|(ns, _)| ns);
    let variants = def
      .variants()
      .iter()
      .map(|v| EnumVariantTemplate {
        tag: v.tag.clone(),
        payload_types: v
          .payload_types
          .iter()
          .map(|pt| {
            if let Some(ns) = def_ns {
              qualify_unqualified_type_refs(pt, ns, def.generics())
            } else {
              pt.clone()
            }
          })
          .collect(),
      })
      .collect();
    Self {
      base_key,
      generics: def.generics().to_vec(),
      variants,
    }
  }

  pub(crate) fn builtin_core_enum(stripped: &str) -> Option<Self> {
    CORE_BUILTIN_TEMPLATES.enums.get(stripped).cloned()
  }
}
