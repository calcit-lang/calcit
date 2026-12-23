use crate::cli_args::EditTransactionCommand;
use calcit_core::snapshot::render_snapshot_content;
use cirru_parser::Cirru;
use md5::{Digest, Md5};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use super::super::atomic_write::stage_atomic_file;
use super::super::common::{guard_snapshot_mutation_toolchain, read_code_input};
use super::super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use super::metadata::restore_untouched_schema_forms;
use super::{load_snapshot, load_snapshot_for_metadata};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct TransactionOperationReport {
  pub(crate) index: usize,
  pub(crate) args: Vec<String>,
  pub(crate) stdout: String,
  pub(crate) stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct TransactionReport {
  schema_version: u8,
  command: &'static str,
  pub(super) dry_run: bool,
  pub(crate) changed: bool,
  pub(crate) original_revision: String,
  pub(crate) new_revision: String,
  /// Pre-edit fingerprints of only the units this transaction changes; pass it
  /// to `--expect-revision` so edits to other definitions do not invalidate it.
  pub(crate) scoped_revision: Option<String>,
  operations: Vec<TransactionOperationReport>,
}

pub(crate) fn snapshot_content_revision(content: &str) -> String {
  let mut hasher = Md5::new();
  hasher.update(content.as_bytes());
  format!("md5:{}", hex::encode(hasher.finalize()))
}

fn transaction_edn_arg(value: &cirru_edn::Edn) -> Result<String, String> {
  match value {
    cirru_edn::Edn::Str(value) | cirru_edn::Edn::Symbol(value) => Ok(value.to_string()),
    cirru_edn::Edn::Tag(value) => Ok(format!(":{}", value.ref_str())),
    cirru_edn::Edn::Bool(value) => Ok(value.to_string()),
    cirru_edn::Edn::Number(value) => Ok(value.to_string()),
    cirru_edn::Edn::Nil => Ok("nil".to_string()),
    cirru_edn::Edn::Quote(code) => {
      let quoted = Cirru::List(vec![Cirru::leaf("quote"), code.clone()]);
      cirru_parser::format(
        std::slice::from_ref(&quoted),
        // Transaction arguments are fed back through `--code`. Inline mode is
        // required for leaf and empty-list payloads: the multiline writer can
        // render `quote ()` as `quote $\n()`, which changes the quoted AST.
        cirru_parser::CirruWriterOptions { use_inline: true },
      )
      .map_err(|error| format!("Failed to format quoted transaction code argument: {error}"))
    }
    other => Err(format!("Transaction arguments must be scalar values or quoted code, got: {other}")),
  }
}

pub(super) fn parse_transaction_operations(raw: &str) -> Result<Vec<Vec<String>>, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err("Transaction input is empty. Provide a Cirru EDN list of command argument lists (JSON is also accepted).".to_string());
  }

  let operations = if trimmed.starts_with('[') && !trimmed.starts_with("[]") {
    serde_json::from_str::<Vec<Vec<String>>>(trimmed)
      .map_err(|error| format!("Failed to parse transaction JSON as a list of argument lists: {error}"))?
  } else {
    let value = cirru_edn::parse(trimmed).map_err(|error| format!("Failed to parse transaction Cirru EDN: {error}"))?;
    let cirru_edn::Edn::List(outer) = value else {
      return Err("Transaction Cirru EDN must be a list (`[]`) of command argument lists.".to_string());
    };
    outer
      .0
      .iter()
      .enumerate()
      .map(|(index, operation)| {
        let cirru_edn::Edn::List(args) = operation else {
          return Err(format!(
            "Transaction operation {} must be a list (`[]`) of CLI arguments.",
            index + 1
          ));
        };
        args.0.iter().map(transaction_edn_arg).collect::<Result<Vec<_>, _>>()
      })
      .collect::<Result<Vec<_>, _>>()?
  };

  if operations.is_empty() {
    return Err("Transaction must contain at least one operation.".to_string());
  }
  for (index, operation) in operations.iter().enumerate() {
    let Some(group) = operation.first().map(String::as_str) else {
      return Err(format!("Transaction operation {} is empty.", index + 1));
    };
    if !matches!(group, "edit" | "tree" | "config") {
      return Err(format!(
        "Transaction operation {} starts with unsupported command group '{group}'. Only edit, tree, and config mutations are allowed.",
        index + 1
      ));
    }
    if group == "edit" && operation.get(1).is_some_and(|subcommand| subcommand == "transaction") {
      return Err(format!(
        "Transaction operation {} cannot contain a nested edit transaction.",
        index + 1
      ));
    }
    let Some(subcommand) = operation.get(1).map(String::as_str) else {
      return Err(format!(
        "Transaction operation {} is missing a subcommand after '{group}'.",
        index + 1
      ));
    };
    let supported = match group {
      "edit" => matches!(
        subcommand,
        "format"
          | "def"
          | "mv-def"
          | "rm-def"
          | "meta"
          | "schema"
          | "ffi"
          | "add-test"
          | "add-ns"
          | "rm-ns"
          | "ns"
          | "imports"
          | "add-import"
          | "rm-import"
          | "rename"
          | "split-def"
      ),
      "tree" => matches!(
        subcommand,
        "rewrite" | "search-replace" | "replace" | "replace-leaf" | "delete" | "insert" | "swap" | "unwrap" | "raise" | "wrap"
      ),
      "config" => matches!(
        subcommand,
        "set" | "unset" | "add-entry" | "add-module" | "rm-module" | "set-type-slot" | "rm-type-slot"
      ),
      _ => false,
    };
    if let Some(error) = super::super::normalize::removed_transaction_operation_error(index, group, subcommand) {
      return Err(error);
    }
    if !supported {
      return Err(format!(
        "Transaction operation {} uses unsupported staged mutation '{group} {subcommand}'. Read-only commands and unsupported edits must run outside the transaction.",
        index + 1
      ));
    }
  }
  Ok(operations)
}

#[cfg(test)]
pub(super) fn run_staged_transaction_with<F>(
  snapshot_file: &Path,
  operations: &[Vec<String>],
  expected_revision: Option<&str>,
  dry_run: bool,
  run_operation: F,
) -> Result<TransactionReport, String>
where
  F: FnMut(&Path, usize, &[String]) -> Result<TransactionOperationReport, String>,
{
  run_staged_transaction_with_options(snapshot_file, operations, expected_revision, dry_run, false, run_operation)
}

fn run_staged_transaction_with_preserving_schemas<F>(
  snapshot_file: &Path,
  operations: &[Vec<String>],
  expected_revision: Option<&str>,
  dry_run: bool,
  run_operation: F,
) -> Result<TransactionReport, String>
where
  F: FnMut(&Path, usize, &[String]) -> Result<TransactionOperationReport, String>,
{
  run_staged_transaction_with_options(snapshot_file, operations, expected_revision, dry_run, true, run_operation)
}

pub(crate) fn run_staged_transaction_with_options<F>(
  snapshot_file: &Path,
  operations: &[Vec<String>],
  expected_revision: Option<&str>,
  dry_run: bool,
  preserve_untouched_schemas: bool,
  mut run_operation: F,
) -> Result<TransactionReport, String>
where
  F: FnMut(&Path, usize, &[String]) -> Result<TransactionOperationReport, String>,
{
  let original_content =
    fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to read snapshot '{}': {error}", snapshot_file.display()))?;
  let original_revision = snapshot_content_revision(&original_content);
  // Legacy snapshots that only `edit format` can read have no unit view.
  let original_units = load_snapshot_for_metadata(&snapshot_file.to_string_lossy())
    .ok()
    .map(|snapshot| super::super::snapshot_scope::snapshot_units(&snapshot))
    .transpose()?;
  // A scoped revision guards only the units the previewed transaction touched.
  let guarded_units = match expected_revision {
    Some(expected) if super::super::snapshot_scope::is_scoped_revision(expected) => {
      let units = original_units
        .as_ref()
        .ok_or("A scoped revision needs a Snapshot the current CLI can load; use the full revision instead.")?;
      Some(super::super::snapshot_scope::check_scoped_revision(expected, units)?)
    }
    Some(expected) if expected != original_revision => {
      return Err(format!(
        "Snapshot revision mismatch: expected '{expected}', current revision is '{original_revision}'. Re-run the query and rebuild the transaction."
      ));
    }
    _ => None,
  };

  let staged = stage_atomic_file(snapshot_file, original_content.as_bytes(), "transaction snapshot")?;
  let mut operation_reports = Vec::with_capacity(operations.len());
  for (index, operation) in operations.iter().enumerate() {
    operation_reports.push(run_operation(staged.path(), index, operation)?);
  }

  let staged_path = staged.path().to_string_lossy();
  let staged_snapshot = load_snapshot(&staged_path)?;
  let staged_units = super::super::snapshot_scope::snapshot_units(&staged_snapshot)?;
  // Namespace views describe semantic edits, not a request to canonicalize
  // retained root fields or source layout. Explicit format/schema commands
  // keep their existing canonicalization behavior.
  let unchanged_namespace_views = operations
    .iter()
    .all(|operation| operation.first().is_some_and(|group| group == "edit") && operation.get(1).is_some_and(|name| name == "ns"))
    && original_units.as_ref().is_some_and(|units| units == &staged_units);
  let staged_content = if unchanged_namespace_views {
    original_content.clone()
  } else {
    let rendered_content = calcit_core::util::string::with_preserved_shebang(
      calcit_core::util::string::extract_shebang(&original_content),
      render_snapshot_content(&staged_snapshot)?,
    );
    if preserve_untouched_schemas
      && !operations.iter().any(|operation| {
        operation.first().is_some_and(|group| group == "edit") && operation.get(1).is_some_and(|name| name == "format")
      })
    {
      restore_untouched_schema_forms(&original_content, &rendered_content, &staged_snapshot, &staged_path, operations)?
    } else {
      rendered_content
    }
  };
  staged.write_and_sync(staged_content.as_bytes(), "transaction snapshot")?;

  let new_revision = snapshot_content_revision(&staged_content);
  let changed = original_content != staged_content;
  let touched = original_units
    .as_ref()
    .map(|units| (units, super::super::snapshot_scope::changed_units(units, &staged_units)));
  if let (Some(guarded), Some((_, touched))) = (&guarded_units, &touched) {
    let unguarded = touched.iter().filter(|unit| !guarded.contains(*unit)).cloned().collect::<Vec<_>>();
    if !unguarded.is_empty() {
      return Err(format!(
        "Definition conflict: the transaction now also changes {}, which the scoped revision does not cover. Re-run the dry-run and review the new plan.",
        unguarded.join(", ")
      ));
    }
  }
  let scoped_revision = touched.map(|(units, touched)| super::super::snapshot_scope::scoped_revision(units, &touched));

  let current_content =
    fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to re-read snapshot '{}': {error}", snapshot_file.display()))?;
  let current_revision = snapshot_content_revision(&current_content);
  if current_revision != original_revision {
    return Err(format!(
      "Snapshot changed while transaction was running: started at '{original_revision}', now '{current_revision}'. No transaction changes were written."
    ));
  }

  if !dry_run && changed {
    staged.commit()?;
  }

  Ok(TransactionReport {
    schema_version: 1,
    command: "edit.transaction",
    dry_run,
    changed,
    original_revision,
    new_revision,
    scoped_revision,
    operations: operation_reports,
  })
}

fn run_transaction_child(stage_path: &Path, index: usize, args: &[String]) -> Result<TransactionOperationReport, String> {
  let executable = std::env::current_exe().map_err(|error| format!("Failed to locate current calcit executable: {error}"))?;
  let output = Command::new(&executable)
    .arg("--tips-level")
    .arg("none")
    .env("CALCIT_CURSOR_MAINTENANCE", "disabled")
    .arg(stage_path)
    .args(args)
    .output()
    .map_err(|error| format!("Failed to run transaction operation {} ({args:?}): {error}", index + 1))?;
  let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
  let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
  if !output.status.success() {
    return Err(format!(
      "Transaction operation {} failed: {}\nstdout:\n{}\nstderr:\n{}",
      index + 1,
      args.join(" "),
      stdout.trim_end(),
      stderr.trim_end()
    ));
  }
  Ok(TransactionOperationReport {
    index,
    args: args.to_vec(),
    stdout,
    stderr,
  })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedFixReport {
  pub(crate) changed: bool,
  pub(crate) original_revision: String,
  pub(crate) new_revision: String,
}

pub(crate) fn run_staged_fix_transaction(
  snapshot_file: &Path,
  operations: &[Vec<String>],
  expected_revision: Option<&str>,
  dry_run: bool,
  validation_entry: &str,
  validation_args: &[String],
  allowed_warning_identities: Option<&[String]>,
) -> Result<StagedFixReport, String> {
  if operations.is_empty() {
    let content =
      fs::read_to_string(snapshot_file).map_err(|error| format!("Failed to read snapshot '{}': {error}", snapshot_file.display()))?;
    let revision = snapshot_content_revision(&content);
    if let Some(expected) = expected_revision
      && expected != revision
    {
      return Err(format!(
        "Snapshot revision mismatch: expected '{expected}', current revision is '{revision}'. Re-run `calcit fix` and review the new plan."
      ));
    }
    return Ok(StagedFixReport {
      changed: false,
      original_revision: revision.clone(),
      new_revision: revision,
    });
  }

  guard_snapshot_mutation_toolchain(&snapshot_file.to_string_lossy())?;
  let operation_count = operations.len();
  let report = run_staged_transaction_with_preserving_schemas(
    snapshot_file,
    operations,
    expected_revision,
    dry_run,
    |stage_path, index, args| {
      let operation = run_transaction_child(stage_path, index, args)?;
      if index + 1 == operation_count {
        validate_staged_fix(stage_path, validation_entry, validation_args, allowed_warning_identities)?;
      }
      Ok(operation)
    },
  )?;
  Ok(StagedFixReport {
    changed: report.changed,
    original_revision: report.original_revision,
    new_revision: report.new_revision,
  })
}

fn validate_staged_fix(
  stage_path: &Path,
  validation_entry: &str,
  validation_args: &[String],
  allowed_warning_identities: Option<&[String]>,
) -> Result<(), String> {
  let executable = std::env::current_exe().map_err(|error| format!("Failed to locate current calcit executable: {error}"))?;
  let output = Command::new(&executable)
    .args(staged_fix_validation_args(stage_path, validation_entry, validation_args))
    .env("CALCIT_FIX_VALIDATE_ONLY", "1")
    .output()
    .map_err(|error| format!("Failed to validate staged fixes: {error}"))?;
  if output.status.success() {
    if let Some(allowed) = allowed_warning_identities {
      let current = serde_json::from_slice::<Vec<String>>(&output.stdout).map_err(|error| {
        format!(
          "Staged fix validation returned invalid warning evidence: {error}\nstdout:\n{}\nstderr:\n{}",
          String::from_utf8_lossy(&output.stdout).trim_end(),
          String::from_utf8_lossy(&output.stderr).trim_end()
        )
      })?;
      let unexpected = staged_warning_difference(allowed, &current);
      if !unexpected.is_empty() {
        return Err(format!(
          "Staged fix introduced compiler warnings; no changes were written:\n{}",
          unexpected.join("\n")
        ));
      }
    }
    Ok(())
  } else {
    Err(format!(
      "Staged fixes failed preprocessing; no changes were written.\nstdout:\n{}\nstderr:\n{}",
      String::from_utf8_lossy(&output.stdout).trim_end(),
      String::from_utf8_lossy(&output.stderr).trim_end()
    ))
  }
}

/// Recreate the top-level entry selection before invoking staged `fix` validation.
pub(super) fn staged_fix_validation_args(stage_path: &Path, validation_entry: &str, validation_args: &[String]) -> Vec<OsString> {
  let mut args = vec![
    OsString::from("--tips-level"),
    OsString::from("none"),
    OsString::from("--entry"),
    OsString::from(validation_entry),
    stage_path.as_os_str().to_owned(),
    OsString::from("fix"),
  ];
  args.extend(validation_args.iter().map(OsString::from));
  args
}

/// Return warning identities whose staged multiplicity exceeds the pre-edit baseline.
pub(super) fn staged_warning_difference(allowed: &[String], current: &[String]) -> Vec<String> {
  let mut remaining = BTreeMap::<&str, usize>::new();
  for warning in allowed {
    *remaining.entry(warning).or_default() += 1;
  }
  let mut unexpected = Vec::new();
  for warning in current {
    match remaining.get_mut(warning.as_str()) {
      Some(count) if *count > 0 => *count -= 1,
      _ => unexpected.push(warning.clone()),
    }
  }
  unexpected
}

pub(super) fn handle_transaction(opts: &EditTransactionCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&opts.format, "transaction")?;
  let _structured_guard = super::super::common::StructuredMutationOutputGuard::new(output_format != StructuredOutputFormat::Human);
  let raw = read_code_input(&opts.file, &opts.code)?.ok_or(
    "Transaction input required: use --file, --code, or pipe a Cirru EDN list of argument lists via stdin (JSON is also accepted)",
  )?;
  let operations = parse_transaction_operations(&raw)?;
  let report = run_staged_transaction_with_preserving_schemas(
    Path::new(snapshot_file),
    &operations,
    opts.expect_revision.as_deref(),
    opts.dry_run,
    run_transaction_child,
  )?;

  match output_format {
    StructuredOutputFormat::Json => println!(
      "{}",
      serde_json::to_string(&report).map_err(|error| format!("Failed to serialize transaction result: {error}"))?
    ),
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(&report).map_err(|error| format!("Failed to encode transaction result: {error}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      println!("# Edit transaction\n");
      println!("- mode: `{}`", if opts.dry_run { "preview" } else { "apply" });
      println!("- original revision: `{}`", report.original_revision);
      println!("- new revision: `{}`", report.new_revision);
      if let Some(scoped) = &report.scoped_revision {
        println!("- scoped revision: `{scoped}`");
      }
      println!("- changed: `{}`", report.changed);
      println!("- operations: `{}`", report.operations.len());
      for operation in &report.operations {
        println!("\n## Operation {}\n", operation.index + 1);
        println!("```text");
        println!("{}", operation.args.join(" "));
        println!("```");
      }
    }
  }
  Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
