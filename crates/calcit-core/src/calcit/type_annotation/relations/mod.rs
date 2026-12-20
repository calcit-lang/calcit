mod bounds;
mod call_proof;
mod generics;
mod guards;
mod joins;
mod plain;
mod subtype;

pub(crate) use bounds::{TraitImplContext, family_of_bound_trait, proves_trait_bound, type_implements_trait_with};
pub(crate) use call_proof::CallTypeProof;
pub(super) use generics::type_variable_names;
pub(crate) use generics::{
  GenericBindContext, bind_generic_vars_with, build_type_var_subst, collect_bare_type_var_names, collect_raw_type_var_names,
  collect_template_type_var_names, finalize_nominal_generic_args, free_type_variable_names, insert_type_var_binding,
  instantiate_nominal_member_type, instantiate_poly_fn_with, lexical_type_variables_in_forms, lookup_type_var_binding,
  lookup_type_var_bounds, mentions_any_type_var, synthesize_fs_read_dir_type_from_prototypes, synthesize_fs_read_dir_type_with,
  unsolved_generic_names,
};
pub(super) use guards::{
  TYPE_DIAGNOSTIC_DEPTH_LIMIT, TYPE_RELATION_NODE_LIMIT, UnionRelationKey, UnionTraitKey, consume_compatibility_relation_visit,
  enter_alias_relation, enter_compatibility_relation, enter_union_relation_assumption, enter_union_trait_assumption,
  render_bounded_type_list, type_ref_arity_resolution_key, with_type_relation_symbol,
};
pub(crate) use joins::{
  OpenPeerJoinOptions, StructuralJoinContext, StructuralJoinOutcome, join_nominal_family, join_open_peer_supertype,
  join_structural_with, join_type_slices_with,
};
pub(crate) use plain::same_data_schema_annotation;
pub(super) use plain::{PlainRelationMode, bounded_plain_type_relation};
pub use plain::{TypeBoundaryReason, TypeProof};
pub(crate) use subtype::{SubtypeContext, is_subtype_with, types_equivalent_with};
