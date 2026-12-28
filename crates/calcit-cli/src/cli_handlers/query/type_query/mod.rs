//! `query type` and `query type-at` handlers and static type inspection helpers.

mod all_bindings;
mod correlate;
mod lowering;
mod models;
mod resolve;
mod type_at;
mod type_info;

#[cfg(test)]
pub(super) use correlate::parse_type_at_path;
#[allow(unused_imports)]
pub(super) use correlate::{calcit_expression_source_path, expected_type_at_path, semantic_code_path};
pub(crate) use correlate::{find_preprocessed_node_at_path, infer_type_at_target};
pub use correlate::{format_cirru_expression, source_expression_type_at};

pub use lowering::type_at_confidence;
#[allow(unused_imports)]
pub(super) use lowering::{
  format_type_at_bindings, type_at_expected_mismatch_diagnostic, type_at_lowering, warning_matches_type_at,
  warning_to_context_diagnostic,
};

#[allow(unused_imports)]
pub(super) use models::{
  AllBindingsEntry, CompactTypeMethod, EnumVariantShape, NarrowedBindingEntry, StructFieldShape, TypeAtAllBindingsData,
  TypeAtBatchData, TypeAtBatchItem, TypeAtBinding, TypeAtData, TypeAtEvidence, TypeAtLowering, TypeQueryData, TypeQueryMethod,
  TypeShape,
};

pub(crate) use resolve::resolve_definition_type_query;
pub use resolve::{format_type_query_annotation, prepare_program_code_data_for_query, prepare_program_for_type_query};
#[allow(unused_imports)]
pub(super) use resolve::{
  is_nominal_or_alias_type_entry, is_nominal_type_definition_entry, is_trait_definition_entry, is_type_alias_definition_entry,
  parse_type_annotation_query, resolve_type_query_target,
};

#[allow(unused_imports)]
pub(super) use type_at::{handle_type_at, render_type_at_human};
pub(super) use type_info::handle_type;
