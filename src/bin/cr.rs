#[cfg(test)]
use std::cell::RefCell;
#[cfg(test)]
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;

#[cfg(all(test, not(target_arch = "wasm32")))]
use calcit_cli::injection;
#[cfg(test)]
use calcit_cli::{
  GLOBAL_TEST_LOCK, apply_strict_feature_policy_defaults, attach_missing_core_namespaces, cached_core_snapshot, public_api_check,
  type_coverage,
};

#[cfg(test)]
use calcit::calcit::{CalcitTypeAnnotation, LocatedWarning};
#[cfg(test)]
use calcit::call_stack::CallStackList;
#[cfg(test)]
use calcit::cli_args::{CalcitCommand, CheckTypesCommand, TestCommand, WeakTypesCommand};
#[cfg(test)]
use calcit::{ProgramEntries, builtins, cli_args, codegen, program, runner, snapshot, util};
#[cfg(test)]
use cirru_edn::EdnTag;
#[cfg(test)]
use cirru_parser::Cirru;

#[path = "cr/advisories.rs"]
mod advisories;
#[path = "cr/analyze.rs"]
mod analyze;
#[path = "cr/check_only.rs"]
mod check_only;
#[path = "cr/codegen_run.rs"]
mod codegen_run;
#[path = "cr/dispatch.rs"]
mod dispatch;
#[path = "cr/examples.rs"]
mod examples;
#[path = "cr/snapshot_load.rs"]
mod snapshot_load;
#[path = "cr/standalone.rs"]
mod standalone;
#[path = "cr/test_runner/mod.rs"]
mod test_runner;
#[path = "cr/watch.rs"]
mod watch;

#[cfg(test)]
#[path = "cr_tests/type_fail.rs"]
mod cr_type_fail_tests;

#[cfg(test)]
#[path = "cr_tests/cirru_suite.rs"]
mod cr_cirru_suite_tests;

#[cfg(test)]
#[path = "cr/tests.rs"]
mod tests;

#[cfg(test)]
#[allow(unused_imports)]
use advisories::{
  push_broad_type_advisories, push_open_without_reason_advisories, push_snapshot_level_advisories, reject_legacy_quoted_declarations,
  report_broad_type_errors,
};
#[cfg(test)]
#[allow(unused_imports)]
use analyze::{
  analysis_program_entries, collect_dynamic_method_findings, run_call_graph, run_check_types, run_count_calls, run_deprecated,
  run_dynamic_methods, run_effects_graph, run_public_check, run_weak_types,
};
#[cfg(test)]
#[allow(unused_imports)]
use check_only::{
  compile_entries, configure_js_namespace_sources_for_incremental_check, run_check_only, run_check_only_with_output,
  run_check_only_without_proof, run_entry_proof_preflight, run_js_check_only, run_js_check_only_if_eligible,
  run_strict_typed_ir_check_only,
};
#[cfg(test)]
#[allow(unused_imports)]
use codegen_run::{CodegenTarget, js_codegen_target, resolved_js_emit_path, run_codegen, run_codegen_with_timeout};
#[cfg(test)]
#[allow(unused_imports)]
use examples::{check_examples_schema, generated_zero_arg_fn_schema, js_examples_runner_source, run_check_examples};
#[cfg(test)]
#[allow(unused_imports)]
use snapshot_load::inherit_eval_dep_type_slots;
#[cfg(all(test, feature = "wasm"))]
#[allow(unused_imports)]
use standalone::resolve_public_wasm_options;
#[cfg(test)]
#[allow(unused_imports)]
use test_runner::{RunnableTest, make_test_report, run_tests};
#[cfg(test)]
#[allow(unused_imports)]
use watch::{collect_js_ffi_watch_files, recall_program, should_emit_js, watch_files};

/// Stack size of the codegen thread, see the note where it is spawned.
pub(crate) const CODEGEN_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Stack size of the thread that runs the CLI; on macOS `build.rs` reserves the same size for the main thread.
pub(crate) const CLI_STACK_SIZE: usize = 32 * 1024 * 1024;

pub(crate) mod embedded_docs {
  include!(concat!(env!("OUT_DIR"), "/embedded_docs.rs"));
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
  // AppKit event loops must be created and driven on the process main thread.
  // The macOS binary reserves the same 32 MiB stack in build.rs, so running
  // the CLI here preserves both the GUI contract and preprocessing headroom.
  dispatch::run_cli()
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), String> {
  let worker = std::thread::Builder::new()
    .name("calcit-cli".to_owned())
    .stack_size(CLI_STACK_SIZE)
    .spawn(dispatch::run_cli)
    .map_err(|error| format!("Failed to start Calcit CLI worker: {error}"))?;

  match worker.join() {
    Ok(result) => result,
    Err(payload) => std::panic::resume_unwind(payload),
  }
}
