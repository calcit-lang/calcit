use std::collections::HashMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  Calcit, CalcitGenericBound, CalcitImpl, CalcitList, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation,
  type_annotation::same_data_schema_annotation,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariant {
  pub tag: EdnTag,
  pub payload_types: Arc<Vec<Arc<CalcitTypeAnnotation>>>,
}

impl EnumVariant {
  pub fn arity(&self) -> usize {
    self.payload_types.len()
  }

  pub fn payload_types(&self) -> &[Arc<CalcitTypeAnnotation>] {
    self.payload_types.as_ref()
  }
}

#[derive(Debug, Clone, Eq)]
pub struct CalcitEnumDef {
  definition_ref: Option<Arc<str>>,
  name: EdnTag,
  generics: Arc<[Arc<str>]>,
  where_bounds: Arc<[CalcitGenericBound]>,
  variants: Arc<[EnumVariant]>,
  /// Original source declaration order of variant tags, when captured from `defenum` / `&enum-def:new`.
  /// Excluded from `PartialEq`/`Eq`/`Hash`/`Ord` so internal runtime equality stays alphabetical.
  declaration_variants: Option<Arc<[EdnTag]>>,
  /// Trait implementations attached to this enum (multiple allowed for composition)
  pub impls: Vec<Arc<CalcitImpl>>,
  /// Precomputed index for O(1) lookup by tag name; avoids linear scans on frequent queries.
  variant_index: Arc<HashMap<String, usize>>,
}

impl PartialEq for CalcitEnumDef {
  fn eq(&self, other: &Self) -> bool {
    self.definition_ref == other.definition_ref
      && self.name == other.name
      && self.generics == other.generics
      && self.where_bounds == other.where_bounds
      && self.variants == other.variants
      && self.impls == other.impls
      && self.variant_index == other.variant_index
  }
}

impl CalcitEnumDef {
  /// Create from a `CalcitStructValue` using the old-style enum definition format.
  /// The struct's fields are variant tags and values are payload type lists.
  pub fn from_struct(struct_value: CalcitStructValue) -> Result<Self, String> {
    Self::from_arc(Arc::new(struct_value))
  }

  pub fn from_arc(struct_value: Arc<CalcitStructValue>) -> Result<Self, String> {
    let (variants, variant_index) = Self::collect_variants(&struct_value)?;
    let name = struct_value.name().to_owned();
    let generics = Arc::from(struct_value.struct_ref.generics.as_slice());
    let where_bounds = Arc::from(struct_value.struct_ref.where_bounds.as_slice());
    let declaration_variants = struct_value
      .struct_ref
      .declaration_fields
      .as_deref()
      .map(|v| Arc::from(v.as_slice()));
    let impls = struct_value.struct_ref.impls.clone();
    Ok(Self {
      definition_ref: struct_value.struct_ref.definition_ref.clone(),
      name,
      generics,
      where_bounds,
      variants: Arc::from(variants),
      declaration_variants,
      impls,
      variant_index: Arc::new(variant_index),
    })
  }

  pub fn name(&self) -> &EdnTag {
    &self.name
  }

  pub fn definition_ref(&self) -> Option<&Arc<str>> {
    self.definition_ref.as_ref()
  }

  pub fn with_definition_ref(mut self, ns: &str, def: &str) -> Self {
    self.definition_ref = Some(Arc::from(format!("{ns}/{def}")));
    self
  }

  /// Namespace portion of `definition_ref`, when present and non-empty.
  pub(crate) fn declaring_ns(&self) -> Option<&str> {
    super::type_annotation::def_ref_ns(self.definition_ref.as_deref())
  }

  /// Return the core stdlib helper namespace prefix (`"option"` or `"result"`)
  /// when this nominal enum is `calcit.core/Option` or `calcit.core/Result`.
  pub(crate) fn core_helper_prefix(&self) -> Option<&'static str> {
    match self.definition_ref().map(AsRef::as_ref) {
      Some("calcit.core/Option") => Some("option"),
      Some("calcit.core/Result") => Some("result"),
      _ => None,
    }
  }

  /// Whether a `TypeRef` name refers to this enum definition by qualified
  /// `definition_ref` or short name fallback.
  pub(crate) fn matches_type_ref(&self, ref_name: &str) -> bool {
    let clean_ref = ref_name.trim_start_matches('\'');
    if let Some(def_ref) = self.definition_ref().map(AsRef::as_ref)
      && clean_ref.contains('/')
    {
      return def_ref == clean_ref;
    }
    let short_ref = clean_ref.rsplit('/').next().unwrap_or(clean_ref);
    self.name().ref_str() == short_ref
  }

  /// Collect substituted payload types across all variants at a specific payload
  /// `slot` (0-based, excluding the variant tag) or across all slots when `slot` is `None`.
  pub(crate) fn payload_types_at_slot(
    &self,
    slot: Option<usize>,
    subst: &super::type_annotation::TypeBindings,
  ) -> Vec<Arc<CalcitTypeAnnotation>> {
    self
      .variants
      .iter()
      .flat_map(|v| match slot {
        Some(k) => v.payload_types().get(k).into_iter().collect::<Vec<_>>(),
        None => v.payload_types().iter().collect(),
      })
      .map(|p| CalcitTypeAnnotation::subst_type_vars_opt(p, subst))
      .collect()
  }

  /// Resolve substituted payload types for `&enum:nth` given `applied_args` and an
  /// optional 1-based slot index (`Some(k)` with `k >= 1`, or `None` for a dynamic index).
  /// Returns `None` when the index is dynamic on a multi-variant or payloadless enum.
  pub(crate) fn nth_payload_slot_types(
    &self,
    applied_args: &[Arc<CalcitTypeAnnotation>],
    nth_index: Option<usize>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    let subst = super::type_annotation::build_type_var_subst(self.generics(), applied_args);
    match nth_index {
      Some(k) if k >= 1 => Some(self.payload_types_at_slot(Some(k - 1), &subst)),
      Some(_) => None,
      None if self.variants().len() == 1 && !self.variants()[0].payload_types().is_empty() => {
        Some(self.payload_types_at_slot(None, &subst))
      }
      None => None,
    }
  }

  /// Return a cloned enum definition with every variant payload annotation transformed
  /// directly, preserving parameterized container payloads (`List<T>`, `Map<K, V>`, `Set<T>`,
  /// `Tuple`, `Ref`, etc.) without a lossy `Calcit` serialization roundtrip.
  pub fn map_payload_types<F>(&self, mut f: F) -> Self
  where
    F: FnMut(&Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>,
  {
    let variants: Vec<EnumVariant> = self
      .variants
      .iter()
      .map(|variant| EnumVariant {
        tag: variant.tag.clone(),
        payload_types: Arc::new(variant.payload_types.iter().map(&mut f).collect()),
      })
      .collect();
    Self {
      definition_ref: self.definition_ref.clone(),
      name: self.name.clone(),
      generics: self.generics.clone(),
      where_bounds: self.where_bounds.clone(),
      variants: Arc::from(variants),
      declaration_variants: self.declaration_variants.clone(),
      impls: self.impls.clone(),
      variant_index: self.variant_index.clone(),
    }
  }

  /// Transform every variant payload type and attach `ns/def` as `definition_ref` when absent.
  pub fn with_qualified_payloads(
    &self,
    ns: &str,
    def: &str,
    map_type: impl FnMut(&Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>,
  ) -> Self {
    let mapped = self.map_payload_types(map_type);
    if mapped.definition_ref().is_none() {
      mapped.with_definition_ref(ns, def)
    } else {
      mapped
    }
  }

  /// Compare nominal data identity without attached method implementations.
  pub fn same_nominal_definition(&self, other: &Self) -> bool {
    match (&self.definition_ref, &other.definition_ref) {
      (Some(actual), Some(expected)) => {
        actual == expected
          && self.name == other.name
          && self.generics == other.generics
          && self.where_bounds == other.where_bounds
          && self.variants.len() == other.variants.len()
          && self.variants.iter().zip(other.variants.iter()).all(|(actual, expected)| {
            actual.tag == expected.tag
              && actual.payload_types.len() == expected.payload_types.len()
              && actual
                .payload_types
                .iter()
                .zip(expected.payload_types.iter())
                .all(|(actual, expected)| same_data_schema_annotation(actual, expected))
          })
      }
      _ => false,
    }
  }

  /// Lightweight structural/nominal identity check shared by elaboration and CoreLint.
  pub fn same_identity(a: &Arc<Self>, b: &Arc<Self>) -> bool {
    Arc::ptr_eq(a, b)
      || match (a.definition_ref(), b.definition_ref()) {
        (Some(ra), Some(rb)) if ra.as_ref() == "calcit.core/AnonymousEnum" || rb.as_ref() == "calcit.core/AnonymousEnum" => {
          ra == rb && a.variants() == b.variants()
        }
        (Some(ra), Some(rb)) => ra == rb && a.name() == b.name() && a.variants().len() == b.variants().len(),
        _ => a.name() == b.name() && a.variants().len() == b.variants().len() && a.generics().len() == b.generics().len(),
      }
  }

  /// Whether two local (`definition_ref == None`) enum descriptors share the
  /// exact underlying definition allocations across `impl-traits` decoration.
  pub fn shares_local_definition_storage(&self, other: &Self) -> bool {
    self.definition_ref.is_none()
      && other.definition_ref.is_none()
      && self.name == other.name
      && Arc::ptr_eq(&self.generics, &other.generics)
      && Arc::ptr_eq(&self.where_bounds, &other.where_bounds)
      && Arc::ptr_eq(&self.variants, &other.variants)
  }

  pub fn generics(&self) -> &[Arc<str>] {
    self.generics.as_ref()
  }

  pub fn where_bounds(&self) -> &[CalcitGenericBound] {
    self.where_bounds.as_ref()
  }

  /// Reconstruct a `CalcitStructValue` prototype from the enum's data.
  /// Used for serialization and backwards-compatibility paths that expect a struct.
  pub fn to_struct_prototype(&self) -> CalcitStructValue {
    let fields: Vec<EdnTag> = self.variants.iter().map(|v| v.tag.clone()).collect();
    let values: Vec<Calcit> = self
      .variants
      .iter()
      .map(|v| {
        if v.payload_types.is_empty() {
          Calcit::Nil
        } else {
          let items: Vec<Calcit> = v.payload_types.iter().map(|t| t.to_calcit()).collect();
          Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
        }
      })
      .collect();
    let struct_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: self.definition_ref.clone(),
      name: self.name.clone(),
      fields: Arc::new(fields),
      declaration_fields: self.declaration_variants.as_deref().map(|v| Arc::new(v.to_vec())),
      field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); values.len()]),
      generics: Arc::new(self.generics.to_vec()),
      where_bounds: Arc::new(self.where_bounds.to_vec()),
      impls: self.impls.clone(),
    };
    CalcitStructValue::from_values(Arc::new(struct_def), values)
  }

  pub fn impls(&self) -> &[Arc<CalcitImpl>] {
    &self.impls
  }

  pub fn set_impls(&mut self, impls: Vec<Arc<CalcitImpl>>) {
    self.impls = impls;
  }

  pub fn variants(&self) -> &[EnumVariant] {
    &self.variants
  }

  /// Variants ordered by original source declaration order, falling back to alphabetical `variants` when absent.
  pub fn variants_in_declaration_order(&self) -> Vec<&EnumVariant> {
    if let Some(tags) = &self.declaration_variants
      && tags.len() == self.variants.len()
    {
      let ordered: Vec<&EnumVariant> = tags.iter().filter_map(|tag| self.find_variant(tag)).collect();
      if ordered.len() == self.variants.len() {
        return ordered;
      }
    }
    self.variants.iter().collect()
  }

  pub fn find_variant(&self, tag: &EdnTag) -> Option<&EnumVariant> {
    self.variant_index.get(tag.ref_str()).map(|idx| &self.variants[*idx])
  }

  pub fn find_variant_by_name(&self, name: &str) -> Option<&EnumVariant> {
    self.variant_index.get(name).map(|idx| &self.variants[*idx])
  }

  /// Return the stable declaration-order slot for a variant tag.
  ///
  /// Preprocessed enum matches use this index to select an already validated
  /// branch directly instead of scanning every branch tag at runtime.
  pub fn variant_index(&self, tag: &EdnTag) -> Option<usize> {
    self.variant_index.get(tag.ref_str()).copied()
  }

  fn collect_variants(struct_value: &CalcitStructValue) -> Result<(Vec<EnumVariant>, HashMap<String, usize>), String> {
    let mut variants: Vec<EnumVariant> = Vec::with_capacity(struct_value.fields().len());
    let mut index: HashMap<String, usize> = HashMap::with_capacity(struct_value.fields().len());
    let generics = struct_value.struct_ref.generics.as_ref();

    for (idx, tag) in struct_value.fields().iter().enumerate() {
      let payloads = Self::parse_payloads(
        struct_value.values.get(idx).ok_or_else(|| {
          format!(
            "enum `{}` is missing payload description for variant `{}`",
            struct_value.name(),
            tag
          )
        })?,
        tag,
        generics,
      )?;

      let key = tag.ref_str().to_owned();
      if index.contains_key(&key) {
        return Err(format!("duplicated enum variant `{}` in `{}`", tag, struct_value.name()));
      }

      let variant = EnumVariant {
        tag: tag.to_owned(),
        payload_types: Arc::new(payloads),
      };
      index.insert(key, variants.len());
      variants.push(variant);
    }

    Ok((variants, index))
  }

  fn parse_payloads(value: &Calcit, tag: &EdnTag, generics: &[Arc<str>]) -> Result<Vec<Arc<CalcitTypeAnnotation>>, String> {
    match value {
      Calcit::List(items) => {
        let mut payloads: Vec<Arc<CalcitTypeAnnotation>> = Vec::with_capacity(items.len());
        for item in items.iter() {
          let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(item, generics);
          parsed
            .validate_applied_type_args()
            .map_err(|e| format!("enum variant `{tag}` has invalid payload type annotation: {e}"))?;
          payloads.push(parsed);
        }
        Ok(payloads)
      }
      Calcit::Nil => Ok(vec![]),
      other => Err(format!(
        "enum variant `{tag}` expects a list of payload type hints, but received: {other}"
      )),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitEnumValue, CalcitList, CalcitStructDef, CalcitSymbolInfo, CalcitTypeAnnotation};

  fn symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("test.sum-type"),
        at_def: Arc::from("sum-type-tests"),
      }),
      location: None,
    }
  }

  fn empty_list() -> Calcit {
    Calcit::List(Arc::new(CalcitList::Vector(vec![])))
  }

  fn list_from(items: Vec<Calcit>) -> Calcit {
    Calcit::List(Arc::new(CalcitList::Vector(items)))
  }

  fn sample_enum_struct() -> CalcitStructValue {
    CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("Result"),
        vec![EdnTag::new("err"), EdnTag::new("ok")],
      )),
      vec![list_from(vec![Calcit::tag("string")]), empty_list()],
    )
  }

  #[test]
  fn parses_enum_prototype() {
    let struct_value = sample_enum_struct();
    let enum_proto = CalcitEnumDef::from_struct(struct_value).expect("valid enum");

    assert_eq!(enum_proto.name(), &EdnTag::new("Result"));
    let err_variant = enum_proto.find_variant_by_name("err").expect("err variant");
    assert_eq!(err_variant.arity(), 1);
    match err_variant.payload_types().first().map(|t| t.as_ref()) {
      Some(CalcitTypeAnnotation::String) => {}
      other => panic!("unexpected payload annotation: {other:?}"),
    }
    assert_eq!(enum_proto.find_variant_by_name("ok").unwrap().arity(), 0);
  }

  #[test]
  fn parses_generic_enum_prototype() {
    let struct_value = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("Result"),
        fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
        declaration_fields: None,
        field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
        generics: Arc::new(vec![Arc::from("T"), Arc::from("E")]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      vec![list_from(vec![symbol("E")]), list_from(vec![symbol("T")])],
    );

    let enum_proto = CalcitEnumDef::from_struct(struct_value).expect("valid generic enum");
    assert_eq!(enum_proto.generics(), &[Arc::from("T"), Arc::from("E")]);
    assert!(matches!(
      enum_proto.find_variant_by_name("ok").and_then(|v| v.payload_types().first()).map(|t| t.as_ref()),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"
    ));
    assert!(matches!(
      enum_proto.find_variant_by_name("err").and_then(|v| v.payload_types().first()).map(|t| t.as_ref()),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "E"
    ));
  }

  #[test]
  fn rejects_non_generic_struct_type_args_in_payloads() {
    let pair = CalcitStructDef::from_fields(EdnTag::new("Pair"), vec![EdnTag::new("left"), EdnTag::new("right")]);
    let applied_pair = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::StructDef(Arc::new(pair))),
      extra: vec![Calcit::tag("number"), Calcit::tag("string")].into(),
      sum_type: None,
    });
    let struct_value = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("Wrapped"), vec![EdnTag::new("pair")])),
      vec![list_from(vec![applied_pair])],
    );

    let err = CalcitEnumDef::from_struct(struct_value).expect_err("non-generic struct should reject type args in enum payloads");
    assert!(
      err.contains("enum variant `pair` has invalid payload type annotation")
        && err.contains("struct `Pair` is not generic but received 2 type argument(s)"),
      "unexpected error: {err}"
    );
  }

  fn nested_struct(namespace: &str) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Struct(
      Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: Some(Arc::from(format!("{namespace}/Item"))),
        name: EdnTag::new("Item"),
        fields: Arc::new(vec![]),
        declaration_fields: None,
        field_types: Arc::new(vec![]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      Arc::new(vec![]),
    ))
  }

  fn wrapper_enum(payload: Arc<CalcitTypeAnnotation>) -> CalcitEnumDef {
    CalcitEnumDef {
      definition_ref: Some(Arc::from("app/Wrapper")),
      name: EdnTag::new("Wrapper"),
      generics: Arc::from([]),
      where_bounds: Arc::from([]),
      variants: Arc::from([EnumVariant {
        tag: EdnTag::new("item"),
        payload_types: Arc::new(vec![payload]),
      }]),
      declaration_variants: None,
      impls: vec![],
      variant_index: Arc::new(HashMap::from([(String::from("item"), 0)])),
    }
  }

  #[test]
  fn local_definition_storage_distinguishes_clones_from_fresh_declarations() {
    let declaration = || CalcitEnumDef::from_struct(sample_enum_struct()).expect("valid enum");
    let result_enum = declaration();
    assert!(result_enum.shares_local_definition_storage(&result_enum.clone()));
    assert!(!result_enum.shares_local_definition_storage(&declaration()));
  }

  #[test]
  fn nested_nominal_payload_identity_keeps_qualified_definition() {
    let left = wrapper_enum(nested_struct("alpha.models"));
    let right = wrapper_enum(nested_struct("beta.models"));

    assert!(!left.same_nominal_definition(&right));
  }

  #[test]
  fn map_payload_types_preserves_parameterized_containers() {
    let edn_ref = || Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("EdnValue"), Arc::new(vec![])));
    let qualified_ref = || Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(vec![])));
    let enum_proto = CalcitEnumDef {
      definition_ref: None,
      name: EdnTag::new("EdnValue"),
      generics: Arc::from([]),
      where_bounds: Arc::from([]),
      variants: Arc::from([
        EnumVariant {
          tag: EdnTag::new("list"),
          payload_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(edn_ref()))]),
        },
        EnumVariant {
          tag: EdnTag::new("map"),
          payload_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Map(edn_ref(), edn_ref()))]),
        },
        EnumVariant {
          tag: EdnTag::new("set"),
          payload_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Set(edn_ref()))]),
        },
      ]),
      declaration_variants: None,
      impls: vec![],
      variant_index: Arc::new(HashMap::from([
        (String::from("list"), 0),
        (String::from("map"), 1),
        (String::from("set"), 2),
      ])),
    };
    let mapped = enum_proto
      .map_payload_types(|ty| {
        crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
          if name.as_ref() == "EdnValue" {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), args))
          } else {
            Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args))
          }
        })
      })
      .with_definition_ref("calcit.core", "EdnValue");

    assert_eq!(
      mapped.find_variant_by_name("list").expect("list").payload_types(),
      &[Arc::new(CalcitTypeAnnotation::List(qualified_ref()))]
    );
    assert_eq!(
      mapped.find_variant_by_name("map").expect("map").payload_types(),
      &[Arc::new(CalcitTypeAnnotation::Map(qualified_ref(), qualified_ref()))]
    );
    assert_eq!(
      mapped.find_variant_by_name("set").expect("set").payload_types(),
      &[Arc::new(CalcitTypeAnnotation::Set(qualified_ref()))]
    );
  }
}
