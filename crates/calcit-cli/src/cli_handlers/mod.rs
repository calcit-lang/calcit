//! CLI handlers for standalone commands that don't need full program loading
//!
//! These handlers implement: query, docs (including remote libraries), cirru, edit, tree subcommands

mod api_diff;
mod atomic_write;
mod call_graph_diff;
mod chunk_display;
mod cirru;
mod cirru_validator;
mod command_echo;
mod common;
mod config;
mod cursor;
mod docs;
pub mod edit;
mod ffi;
pub mod fix;
mod init;
mod libs;
mod markdown_read;
mod normalize;
mod ns_view;
mod program_diff;
mod query;
mod scaffold;
mod snapshot_scope;
mod stdout;
mod structural_pattern;
mod structured_output;
#[cfg(test)]
mod test_support;
mod tips;
mod tree;
mod tree_mutation;

pub use api_diff::handle_api_diff_command;
pub use call_graph_diff::handle_call_graph_diff_command;
pub use cirru::handle_cirru_command;
pub use command_echo::{print_command_echo, should_echo_command};
pub use common::markdown_fenced_block;
pub use common::{set_verbose_mutation_output, warn_on_global_temp_snapshot_path};
pub use config::handle_config_command;
pub use cursor::{handle_cursor_command, set_cursor_after_mode};
pub use docs::handle_docs_command;
pub use edit::handle_edit_command;
pub use ffi::handle_ffi_command;
pub use fix::handle_fix_command;
pub use init::handle_init_command;
pub use normalize::{AnalyzeView, normalize_consolidated_views, removed_command_error};
pub use normalize::{VIEW_INFERRED_DYNAMIC, VIEW_LEGACY_MIGRATION, VIEW_OPTION_NIL_ROUNDTRIP};
pub use program_diff::handle_program_diff_command;
pub use query::handle_query_command;
pub use query::{
  format_cirru_expression, format_type_query_annotation, load_main_snapshot, load_module_with_sources_silent,
  load_snapshot_for_static_analysis, prepare_program_code_data_for_query, prepare_program_for_type_query, source_expression_type_at,
  type_at_confidence,
};
pub(crate) use query::{format_definition_schema_oneline, lookup_special_builtin_schema_oneline};
pub use scaffold::handle_scaffold_command;
pub use structured_output::{StructuredOutputFormat, format_json_value_as_edn};
pub use tips::{set_tips_level, suppress_command_guidance};
pub use tree::handle_tree_command;
// Re-export when needed by other modules; keep internal for now to avoid unused-import warnings
