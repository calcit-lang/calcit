//! Serializable data models for `query type` and `query type-at` outputs.

use super::super::context::ContextMethod;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct StructFieldShape {
  pub(crate) name: String,
  pub(crate) r#type: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EnumVariantShape {
  pub(crate) tag: String,
  pub(crate) payload_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum TypeShape {
  Struct {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    generics: Vec<String>,
    fields: Vec<StructFieldShape>,
  },
  Enum {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    generics: Vec<String>,
    variants: Vec<EnumVariantShape>,
  },
  Union {
    members: Vec<String>,
  },
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CompactTypeMethod {
  pub(crate) name: String,
  pub(crate) origin: String,
  pub(crate) status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) parameter_types: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) rest_type: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) return_type: Option<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(crate) generics: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(crate) bounds: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(crate) features: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) definition: Option<String>,
}

impl From<ContextMethod> for CompactTypeMethod {
  fn from(method: ContextMethod) -> Self {
    Self {
      name: method.name,
      origin: method.origin,
      status: method.status,
      parameter_types: method.parameter_types,
      rest_type: method.rest_type,
      return_type: method.return_type,
      generics: method.generics,
      bounds: method.bounds,
      features: method.features,
      definition: method.definition,
    }
  }
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub(crate) enum TypeQueryMethod {
  Full(ContextMethod),
  Compact(CompactTypeMethod),
}

#[derive(Debug, Serialize)]
pub(crate) struct TypeQueryData {
  pub(crate) target: String,
  pub(crate) canonical_type: String,
  pub(crate) resolved_from: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) kind: Option<&'static str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) traits: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) shape: Option<TypeShape>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) requires: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) implementors: Option<Vec<String>>,
  pub(crate) methods: Option<Vec<TypeQueryMethod>>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TypeAtEvidence {
  pub(crate) kind: String,
  pub(crate) detail: String,
  pub(crate) path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TypeAtBinding {
  pub(crate) name: String,
  pub(crate) r#type: String,
  pub(crate) path: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct TypeAtLowering {
  pub(crate) status: &'static str,
  pub(crate) kind: &'static str,
  pub(crate) source_head: Option<String>,
  pub(crate) lowered_head: Option<String>,
  pub(crate) detail: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct TypeAtData {
  pub(crate) id: String,
  pub(crate) path: String,
  pub(crate) expression: String,
  pub(crate) tree: serde_json::Value,
  pub(crate) inferred_type: Option<String>,
  pub(crate) expected_type: Option<String>,
  pub(crate) expected_from: Option<String>,
  pub(crate) confidence: &'static str,
  pub(crate) dynamic_intent: Option<&'static str>,
  pub(crate) evidence: Vec<TypeAtEvidence>,
  pub(crate) bindings: Vec<TypeAtBinding>,
  pub(crate) bindings_complete: bool,
  pub(crate) static_methods: Option<Vec<ContextMethod>>,
  pub(crate) lowering: TypeAtLowering,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum TypeAtBatchItem {
  Ok(Box<TypeAtData>),
  Error { id: String, path: String, error: String },
}

#[derive(Debug, Serialize)]
pub(crate) struct TypeAtBatchData {
  pub(crate) id: String,
  pub(crate) count: usize,
  pub(crate) items: Vec<TypeAtBatchItem>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AllBindingsEntry {
  pub(crate) name: String,
  pub(crate) r#type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct NarrowedBindingEntry {
  pub(crate) name: String,
  pub(crate) r#type: String,
  pub(crate) from_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) path: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct TypeAtAllBindingsData {
  pub(crate) id: String,
  pub(crate) parameters: Vec<AllBindingsEntry>,
  pub(crate) locals: Vec<AllBindingsEntry>,
  pub(crate) narrowed: Vec<NarrowedBindingEntry>,
  pub(crate) return_type: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) declared_return_type: Option<String>,
}
