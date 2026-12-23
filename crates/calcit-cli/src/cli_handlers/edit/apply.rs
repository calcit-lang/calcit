//! Atomic in-memory batch structural editing (`calcit edit apply`).
//!
//! Loads the Snapshot once, checks an optional `--expected-revision` guard,
//! executes every operation strictly in memory against a staged clone, and writes
//! `calcit.cirru` atomically only after the entire batch succeeds (unless `--dry-run`).

use crate::cli_args::{BatchInputFormat, EditApplyCommand, SyntaxInputFormat};
use calcit_core::snapshot::{self, Snapshot, render_snapshot_content};
use cirru_edn::{Edn, EdnMapView};
use cirru_parser::Cirru;
use colored::Colorize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;

use super::super::common::{decode_mutation_syntax_input, format_path, parse_path, read_code_input};
use super::super::query::resolve_path_expression;
use super::super::snapshot_scope;
use super::super::structured_output::{StructuredOutputFormat, format_json_value_as_edn};
use super::super::tree::{find_all_leaf_matches, verify_expected_node};
use super::super::tree_mutation::TreeOperation;
use super::apply_verify::{ApplyVerificationReport, ApplyVerifyDiagnostic, ApplyVerifyOptions, verify_staged_snapshot};
use super::definition::{apply_def_in_memory, apply_mv_def_in_memory, apply_rm_def_in_memory};
use super::metadata::{apply_schema_in_memory, parse_examples_input};
use super::transaction::snapshot_content_revision;
use super::tree_ops::{apply_operation_at_path, navigate_to_path};
use super::{get_code_entry_mut, load_snapshot, parse_target};

/// Supported batch operation names for `calcit edit apply`.
pub(crate) const SUPPORTED_APPLY_OPS: &[&str] = &[
  "set-def",
  "add-def",
  "rm-def",
  "mv-def",
  "set-doc",
  "set-schema",
  "set-examples",
  "tree-replace",
  "tree-search-replace",
  "tree-insert-before",
  "tree-insert-after",
  "tree-delete",
  "tree-append",
];

#[derive(Debug, Clone)]
pub(crate) enum ApplyOp {
  SetDef {
    target: String,
    code: Cirru,
    overwrite: bool,
    allow_unknown_head: bool,
  },
  AddDef {
    target: String,
    code: Cirru,
    overwrite: bool,
    allow_unknown_head: bool,
  },
  RmDef {
    target: String,
  },
  MvDef {
    source: String,
    target: String,
  },
  SetDoc {
    target: String,
    doc: String,
  },
  SetSchema {
    target: String,
    schema: Option<Cirru>,
    clear: bool,
    add_feature: Option<String>,
  },
  SetExamples {
    target: String,
    examples: Vec<Cirru>,
  },
  TreeReplace {
    target: String,
    path: Vec<usize>,
    code: Cirru,
    expect: Option<Cirru>,
  },
  TreeSearchReplace {
    target: String,
    pattern: String,
    code: Cirru,
    regex: bool,
    pick: Option<usize>,
    selector: Option<String>,
  },
  TreeInsertBefore {
    target: String,
    path: Vec<usize>,
    code: Cirru,
    expect: Option<Cirru>,
  },
  TreeInsertAfter {
    target: String,
    path: Vec<usize>,
    code: Cirru,
    expect: Option<Cirru>,
  },
  TreeDelete {
    target: String,
    path: Vec<usize>,
    expect: Option<Cirru>,
  },
  TreeAppend {
    target: String,
    path: Vec<usize>,
    code: Cirru,
    expect: Option<Cirru>,
  },
}

impl ApplyOp {
  fn name(&self) -> &'static str {
    match self {
      Self::SetDef { .. } => "set-def",
      Self::AddDef { .. } => "add-def",
      Self::RmDef { .. } => "rm-def",
      Self::MvDef { .. } => "mv-def",
      Self::SetDoc { .. } => "set-doc",
      Self::SetSchema { .. } => "set-schema",
      Self::SetExamples { .. } => "set-examples",
      Self::TreeReplace { .. } => "tree-replace",
      Self::TreeSearchReplace { .. } => "tree-search-replace",
      Self::TreeInsertBefore { .. } => "tree-insert-before",
      Self::TreeInsertAfter { .. } => "tree-insert-after",
      Self::TreeDelete { .. } => "tree-delete",
      Self::TreeAppend { .. } => "tree-append",
    }
  }

  fn target_label(&self) -> String {
    match self {
      Self::SetDef { target, .. }
      | Self::AddDef { target, .. }
      | Self::RmDef { target }
      | Self::SetDoc { target, .. }
      | Self::SetSchema { target, .. }
      | Self::SetExamples { target, .. }
      | Self::TreeReplace { target, .. }
      | Self::TreeSearchReplace { target, .. }
      | Self::TreeInsertBefore { target, .. }
      | Self::TreeInsertAfter { target, .. }
      | Self::TreeDelete { target, .. }
      | Self::TreeAppend { target, .. } => target.clone(),
      Self::MvDef { source, target } => format!("{source} -> {target}"),
    }
  }
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedApplyBatch {
  pub(crate) expected_revision: Option<String>,
  pub(crate) operations: Vec<ApplyOp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyOperationReport {
  pub(crate) index: usize,
  pub(crate) op: String,
  pub(crate) target: String,
  pub(crate) summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyReport {
  pub(crate) schema_version: u8,
  pub(crate) command: &'static str,
  pub(crate) dry_run: bool,
  pub(crate) changed: bool,
  pub(crate) previous_revision: String,
  pub(crate) new_revision: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) scoped_revision: Option<String>,
  pub(crate) applied_count: usize,
  pub(crate) operations: Vec<ApplyOperationReport>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) verification: Option<ApplyVerificationReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyErrorPayload {
  pub(crate) schema_version: u8,
  pub(crate) command: &'static str,
  pub(crate) ok: bool,
  pub(crate) code: &'static str,
  pub(crate) rolled_back: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) dry_run: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) index: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) op: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) target: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) expected_revision: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) current_revision: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) verification: Option<ApplyVerificationReport>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(crate) diagnostics: Vec<ApplyVerifyDiagnostic>,
  pub(crate) message: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ApplyError {
  pub(crate) payload: Box<ApplyErrorPayload>,
}

impl ApplyError {
  fn revision_mismatch(expected: &str, current: &str, message: String) -> Self {
    Self {
      payload: Box::new(ApplyErrorPayload {
        schema_version: 1,
        command: "edit.apply",
        ok: false,
        code: "E_REVISION_MISMATCH",
        rolled_back: true,
        dry_run: None,
        index: None,
        op: None,
        target: None,
        expected_revision: Some(expected.to_owned()),
        current_revision: Some(current.to_owned()),
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }

  fn op_failed(index: usize, op: &str, target: String, detail: String) -> Self {
    let message = format!("Apply operation {index} ({op} on '{target}') failed: {detail}. No changes were written.");
    Self {
      payload: Box::new(ApplyErrorPayload {
        schema_version: 1,
        command: "edit.apply",
        ok: false,
        code: "E_APPLY_OP_FAILED",
        rolled_back: true,
        dry_run: None,
        index: Some(index),
        op: Some(op.to_owned()),
        target: Some(target),
        expected_revision: None,
        current_revision: None,
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }

  fn parse_error(index: Option<usize>, message: String) -> Self {
    Self {
      payload: Box::new(ApplyErrorPayload {
        schema_version: 1,
        command: "edit.apply",
        ok: false,
        code: "E_APPLY_PARSE_ERROR",
        rolled_back: true,
        dry_run: None,
        index,
        op: None,
        target: None,
        expected_revision: None,
        current_revision: None,
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }

  fn verify_failed(snapshot_file: &str, current_revision: String, dry_run: bool, verification: ApplyVerificationReport) -> Self {
    let message = if dry_run {
      format!(
        "Dry-run verification failed ({} error(s), {} warning(s)); no changes were written.",
        verification.error_count, verification.warning_count
      )
    } else {
      format!(
        "Verification failed ({} error(s), {} warning(s)); changes were rolled back and '{snapshot_file}' was not modified.",
        verification.error_count, verification.warning_count
      )
    };
    let diagnostics = verification.diagnostics.clone();
    Self {
      payload: Box::new(ApplyErrorPayload {
        schema_version: 1,
        command: "edit.apply",
        ok: false,
        code: "E_APPLY_VERIFY_FAILED",
        rolled_back: true,
        dry_run: Some(dry_run),
        index: None,
        op: None,
        target: None,
        expected_revision: None,
        current_revision: Some(current_revision),
        verification: Some(verification),
        diagnostics,
        message,
      }),
    }
  }

  fn generic(code: &'static str, message: String) -> Self {
    Self {
      payload: Box::new(ApplyErrorPayload {
        schema_version: 1,
        command: "edit.apply",
        ok: false,
        code,
        rolled_back: true,
        dry_run: None,
        index: None,
        op: None,
        target: None,
        expected_revision: None,
        current_revision: None,
        verification: None,
        diagnostics: Vec::new(),
        message,
      }),
    }
  }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Batch parsing (Cirru EDN & JSON)
// ═══════════════════════════════════════════════════════════════════════════════

fn detect_json(trimmed: &str) -> bool {
  (trimmed.starts_with('[') && !trimmed.starts_with("[]")) || (trimmed.starts_with('{') && !trimmed.starts_with("{}"))
}

pub(crate) fn parse_apply_batch(raw: &str, input_format: BatchInputFormat) -> Result<ParsedApplyBatch, ApplyError> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(ApplyError::parse_error(
      None,
      "Apply batch input is empty. Provide a Cirru EDN (or JSON) list of operation maps.".to_owned(),
    ));
  }

  let use_json = match input_format {
    BatchInputFormat::Json => true,
    BatchInputFormat::Edn => false,
    BatchInputFormat::Auto => detect_json(trimmed),
  };

  let batch = if use_json {
    parse_json_batch(trimmed)?
  } else {
    parse_edn_batch(trimmed)?
  };

  if batch.operations.is_empty() {
    return Err(ApplyError::parse_error(
      None,
      "Apply batch must contain at least one operation.".to_owned(),
    ));
  }

  Ok(batch)
}

// --- Cirru EDN decoding ---

fn edn_map_get<'a>(map: &'a EdnMapView, keys: &[&str]) -> Option<&'a Edn> {
  for (k, v) in &map.0 {
    let key_str = match k {
      Edn::Tag(tag) => tag.ref_str(),
      Edn::Str(s) | Edn::Symbol(s) => s.as_ref(),
      _ => continue,
    };
    if keys.contains(&key_str) {
      return Some(v);
    }
  }
  None
}

fn edn_as_string(value: &Edn, field: &str, index: usize) -> Result<String, ApplyError> {
  match value {
    Edn::Str(s) | Edn::Symbol(s) => Ok(s.to_string()),
    Edn::Tag(tag) => Ok(tag.ref_str().to_owned()),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `{field}` must be a string or tag, got: {other}"),
    )),
  }
}

fn edn_as_bool(value: &Edn, field: &str, index: usize) -> Result<bool, ApplyError> {
  match value {
    Edn::Bool(b) => Ok(*b),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `{field}` must be a boolean, got: {other}"),
    )),
  }
}

fn edn_as_usize(value: &Edn, field: &str, index: usize) -> Result<usize, ApplyError> {
  match value {
    Edn::Number(n) if *n >= 0.0 && n.fract() == 0.0 => Ok(*n as usize),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `{field}` must be a non-negative integer, got: {other}"),
    )),
  }
}

fn edn_as_cirru(value: &Edn, field: &str, index: usize) -> Result<Cirru, ApplyError> {
  match value {
    Edn::Quote(code) => Ok(code.clone()),
    Edn::Str(s) => decode_mutation_syntax_input(s, SyntaxInputFormat::Auto)
      .map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index} field `{field}` invalid syntax: {err}"))),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `{field}` must be quoted Cirru (`quote ...`) or syntax string, got: {other}"),
    )),
  }
}

fn edn_as_path(value: &Edn, index: usize) -> Result<Vec<usize>, ApplyError> {
  match value {
    Edn::Str(s) | Edn::Symbol(s) => {
      parse_path_arg(s).map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index}: {err}")))
    }
    Edn::List(items) => items
      .0
      .iter()
      .map(|item| edn_as_usize(item, "path", index))
      .collect::<Result<Vec<_>, _>>(),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `path` must be a path string (e.g. \"@3.1\") or integer list, got: {other}"),
    )),
  }
}

fn parse_path_arg(raw: &str) -> Result<Vec<usize>, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed == "root" || trimmed == "@" {
    return Ok(vec![]);
  }
  parse_path(trimmed)
}

fn parse_edn_batch(trimmed: &str) -> Result<ParsedApplyBatch, ApplyError> {
  let value =
    cirru_edn::parse(trimmed).map_err(|err| ApplyError::parse_error(None, format!("Failed to parse apply batch Cirru EDN: {err}")))?;

  let (expected_revision, ops_list) = match value {
    Edn::List(items) => (None, items.0),
    Edn::Map(map) => {
      let rev = match edn_map_get(&map, &["expected-revision", "expected_revision", "expect-revision"]) {
        Some(Edn::Str(s)) => Some(s.to_string()),
        Some(Edn::Nil) | None => None,
        Some(other) => {
          return Err(ApplyError::parse_error(
            None,
            format!("Top-level `:expected-revision` must be a string, got: {other}"),
          ));
        }
      };
      let ops = match edn_map_get(&map, &["ops", "operations"]) {
        Some(Edn::List(items)) => items.0.clone(),
        Some(other) => {
          return Err(ApplyError::parse_error(
            None,
            format!("Top-level `:ops` must be a list (`[]`) of operation maps, got: {other}"),
          ));
        }
        None => {
          return Err(ApplyError::parse_error(
            None,
            "Apply batch map must contain an `:ops` list of operation maps.".to_owned(),
          ));
        }
      };
      (rev, ops)
    }
    other => {
      return Err(ApplyError::parse_error(
        None,
        format!("Apply batch Cirru EDN must be a list (`[]`) or map (`{{}}`) with `:ops`, got: {other}"),
      ));
    }
  };

  let mut operations = Vec::with_capacity(ops_list.len());
  for (index, item) in ops_list.iter().enumerate() {
    let Edn::Map(map) = item else {
      return Err(ApplyError::parse_error(
        Some(index),
        format!("Operation {index} must be a map (`{{}}`), got: {item}"),
      ));
    };
    operations.push(parse_edn_op(map, index)?);
  }

  Ok(ParsedApplyBatch {
    expected_revision,
    operations,
  })
}

fn parse_edn_op(map: &EdnMapView, index: usize) -> Result<ApplyOp, ApplyError> {
  let op_raw = edn_map_get(map, &["op", "type", "action"])
    .ok_or_else(|| ApplyError::parse_error(Some(index), format!("Operation {index} is missing required `:op` field.")))?;
  let op_name = edn_as_string(op_raw, "op", index)?;

  let req_str = |keys: &[&str], label: &str| -> Result<String, ApplyError> {
    let val = edn_map_get(map, keys).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `{label}` field."),
      )
    })?;
    edn_as_string(val, label, index)
  };
  let opt_bool = |keys: &[&str], label: &str, default: bool| -> Result<bool, ApplyError> {
    match edn_map_get(map, keys) {
      Some(val) => edn_as_bool(val, label, index),
      None => Ok(default),
    }
  };
  let req_cirru = |keys: &[&str], label: &str| -> Result<Cirru, ApplyError> {
    let val = edn_map_get(map, keys).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `{label}` field."),
      )
    })?;
    edn_as_cirru(val, label, index)
  };
  let opt_cirru = |keys: &[&str], label: &str| -> Result<Option<Cirru>, ApplyError> {
    match edn_map_get(map, keys) {
      Some(Edn::Nil) | None => Ok(None),
      Some(val) => edn_as_cirru(val, label, index).map(Some),
    }
  };
  let req_path = || -> Result<Vec<usize>, ApplyError> {
    let val = edn_map_get(map, &["path"]).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `path` field."),
      )
    })?;
    edn_as_path(val, index)
  };

  match op_name.as_str() {
    "set-def" => Ok(ApplyOp::SetDef {
      target: req_str(&["target"], "target")?,
      code: req_cirru(&["code"], "code")?,
      overwrite: opt_bool(&["overwrite"], "overwrite", true)?,
      allow_unknown_head: opt_bool(&["allow-unknown-head", "allow_unknown_head"], "allow-unknown-head", false)?,
    }),
    "add-def" => Ok(ApplyOp::AddDef {
      target: req_str(&["target"], "target")?,
      code: req_cirru(&["code"], "code")?,
      overwrite: opt_bool(&["overwrite"], "overwrite", false)?,
      allow_unknown_head: opt_bool(&["allow-unknown-head", "allow_unknown_head"], "allow-unknown-head", false)?,
    }),
    "rm-def" => Ok(ApplyOp::RmDef {
      target: req_str(&["target"], "target")?,
    }),
    "mv-def" => Ok(ApplyOp::MvDef {
      source: req_str(&["source", "from"], "source")?,
      target: req_str(&["target", "to"], "target")?,
    }),
    "set-doc" => Ok(ApplyOp::SetDoc {
      target: req_str(&["target"], "target")?,
      doc: req_str(&["doc"], "doc")?,
    }),
    "set-schema" => {
      let target = req_str(&["target"], "target")?;
      let clear = opt_bool(&["clear"], "clear", false)?;
      let add_feature = match edn_map_get(map, &["add-feature", "add_feature"]) {
        Some(Edn::Nil) | None => None,
        Some(val) => Some(edn_as_string(val, "add-feature", index)?),
      };
      let schema = opt_cirru(&["schema", "code"], "schema")?;
      Ok(ApplyOp::SetSchema {
        target,
        schema,
        clear,
        add_feature,
      })
    }
    "set-examples" => {
      let target = req_str(&["target"], "target")?;
      let examples_val = edn_map_get(map, &["examples", "code"]).ok_or_else(|| {
        ApplyError::parse_error(
          Some(index),
          format!("Operation {index} (`set-examples`) is missing required `examples` field."),
        )
      })?;
      let examples = match examples_val {
        Edn::List(items) => items
          .0
          .iter()
          .map(|item| edn_as_cirru(item, "examples", index))
          .collect::<Result<Vec<_>, _>>()?,
        Edn::Str(s) => parse_examples_input(s)
          .map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index} (`set-examples`): {err}")))?,
        other => {
          return Err(ApplyError::parse_error(
            Some(index),
            format!("Operation {index} (`set-examples`) `examples` must be a list of quoted Cirru nodes or string, got: {other}"),
          ));
        }
      };
      Ok(ApplyOp::SetExamples { target, examples })
    }
    "tree-replace" => Ok(ApplyOp::TreeReplace {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-search-replace" => {
      let pick = match edn_map_get(map, &["pick"]) {
        Some(Edn::Nil) | None => None,
        Some(val) => Some(edn_as_usize(val, "pick", index)?),
      };
      let selector = match edn_map_get(map, &["selector"]) {
        Some(Edn::Nil) | None => None,
        Some(val) => Some(edn_as_string(val, "selector", index)?),
      };
      Ok(ApplyOp::TreeSearchReplace {
        target: req_str(&["target"], "target")?,
        pattern: req_str(&["pattern"], "pattern")?,
        code: req_cirru(&["code", "replacement"], "code")?,
        regex: opt_bool(&["regex"], "regex", false)?,
        pick,
        selector,
      })
    }
    "tree-insert-before" => Ok(ApplyOp::TreeInsertBefore {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-insert-after" => Ok(ApplyOp::TreeInsertAfter {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-delete" => Ok(ApplyOp::TreeDelete {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-append" => Ok(ApplyOp::TreeAppend {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    unknown => Err(ApplyError::parse_error(
      Some(index),
      format!(
        "Operation {index} uses unsupported op '{unknown}'. Supported ops: {}",
        SUPPORTED_APPLY_OPS.join(", ")
      ),
    )),
  }
}

// --- JSON decoding ---

fn json_map_get<'a>(map: &'a serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> Option<&'a serde_json::Value> {
  for key in keys {
    if let Some(val) = map.get(*key) {
      return Some(val);
    }
  }
  None
}

fn json_ast_value_to_cirru(value: &serde_json::Value) -> Result<Cirru, String> {
  match value {
    serde_json::Value::String(s) => Ok(Cirru::Leaf(Arc::from(s.as_str()))),
    serde_json::Value::Array(items) => items
      .iter()
      .map(json_ast_value_to_cirru)
      .collect::<Result<Vec<_>, _>>()
      .map(Cirru::List),
    other => Err(format!("JSON AST node must contain only strings and arrays, got: {other}")),
  }
}

fn json_as_cirru(value: &serde_json::Value, field: &str, index: usize) -> Result<Cirru, ApplyError> {
  match value {
    serde_json::Value::Array(_) => json_ast_value_to_cirru(value)
      .map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index} field `{field}` invalid JSON AST: {err}"))),
    serde_json::Value::String(s) => decode_mutation_syntax_input(s, SyntaxInputFormat::Auto)
      .map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index} field `{field}` invalid syntax: {err}"))),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `{field}` must be a Cirru string (`quote ...`) or JSON AST array, got: {other}"),
    )),
  }
}

fn json_as_path(value: &serde_json::Value, index: usize) -> Result<Vec<usize>, ApplyError> {
  match value {
    serde_json::Value::String(s) => {
      parse_path_arg(s).map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index}: {err}")))
    }
    serde_json::Value::Array(items) => items
      .iter()
      .map(|item| {
        item
          .as_u64()
          .map(|n| n as usize)
          .ok_or_else(|| ApplyError::parse_error(Some(index), format!("Operation {index} `path` items must be non-negative integers")))
      })
      .collect::<Result<Vec<_>, _>>(),
    other => Err(ApplyError::parse_error(
      Some(index),
      format!("Operation {index} field `path` must be a path string (e.g. \"@3.1\") or integer array, got: {other}"),
    )),
  }
}

fn parse_json_batch(trimmed: &str) -> Result<ParsedApplyBatch, ApplyError> {
  let value: serde_json::Value =
    serde_json::from_str(trimmed).map_err(|err| ApplyError::parse_error(None, format!("Failed to parse apply batch JSON: {err}")))?;

  let (expected_revision, ops_array) = match value {
    serde_json::Value::Array(items) => (None, items),
    serde_json::Value::Object(map) => {
      let rev = match json_map_get(&map, &["expected-revision", "expected_revision", "expect-revision"]) {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(serde_json::Value::Null) | None => None,
        Some(other) => {
          return Err(ApplyError::parse_error(
            None,
            format!("Top-level `expected_revision` must be a string, got: {other}"),
          ));
        }
      };
      let ops = match json_map_get(&map, &["ops", "operations"]) {
        Some(serde_json::Value::Array(items)) => items.clone(),
        Some(other) => {
          return Err(ApplyError::parse_error(
            None,
            format!("Top-level `ops` must be a JSON array of operation objects, got: {other}"),
          ));
        }
        None => {
          return Err(ApplyError::parse_error(
            None,
            "Apply batch JSON object must contain an `ops` array of operation objects.".to_owned(),
          ));
        }
      };
      (rev, ops)
    }
    other => {
      return Err(ApplyError::parse_error(
        None,
        format!("Apply batch JSON must be an array of operations or an object with `ops`, got: {other}"),
      ));
    }
  };

  let mut operations = Vec::with_capacity(ops_array.len());
  for (index, item) in ops_array.iter().enumerate() {
    let Some(map) = item.as_object() else {
      return Err(ApplyError::parse_error(
        Some(index),
        format!("Operation {index} must be a JSON object, got: {item}"),
      ));
    };
    operations.push(parse_json_op(map, index)?);
  }

  Ok(ParsedApplyBatch {
    expected_revision,
    operations,
  })
}

fn parse_json_op(map: &serde_json::Map<String, serde_json::Value>, index: usize) -> Result<ApplyOp, ApplyError> {
  let op_name = json_map_get(map, &["op", "type", "action"])
    .and_then(|v| v.as_str())
    .ok_or_else(|| ApplyError::parse_error(Some(index), format!("Operation {index} is missing required string field `op`.")))?
    .to_owned();

  let req_str = |keys: &[&str], label: &str| -> Result<String, ApplyError> {
    let val = json_map_get(map, keys).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `{label}` field."),
      )
    })?;
    val.as_str().map(str::to_owned).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} field `{label}` must be a string, got: {val}"),
      )
    })
  };
  let opt_bool = |keys: &[&str], label: &str, default: bool| -> Result<bool, ApplyError> {
    match json_map_get(map, keys) {
      Some(serde_json::Value::Bool(b)) => Ok(*b),
      Some(serde_json::Value::Null) | None => Ok(default),
      Some(other) => Err(ApplyError::parse_error(
        Some(index),
        format!("Operation {index} field `{label}` must be a boolean, got: {other}"),
      )),
    }
  };
  let req_cirru = |keys: &[&str], label: &str| -> Result<Cirru, ApplyError> {
    let val = json_map_get(map, keys).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `{label}` field."),
      )
    })?;
    json_as_cirru(val, label, index)
  };
  let opt_cirru = |keys: &[&str], label: &str| -> Result<Option<Cirru>, ApplyError> {
    match json_map_get(map, keys) {
      Some(serde_json::Value::Null) | None => Ok(None),
      Some(val) => json_as_cirru(val, label, index).map(Some),
    }
  };
  let req_path = || -> Result<Vec<usize>, ApplyError> {
    let val = json_map_get(map, &["path"]).ok_or_else(|| {
      ApplyError::parse_error(
        Some(index),
        format!("Operation {index} (`{op_name}`) is missing required `path` field."),
      )
    })?;
    json_as_path(val, index)
  };

  match op_name.as_str() {
    "set-def" => Ok(ApplyOp::SetDef {
      target: req_str(&["target"], "target")?,
      code: req_cirru(&["code"], "code")?,
      overwrite: opt_bool(&["overwrite"], "overwrite", true)?,
      allow_unknown_head: opt_bool(&["allow-unknown-head", "allow_unknown_head"], "allow-unknown-head", false)?,
    }),
    "add-def" => Ok(ApplyOp::AddDef {
      target: req_str(&["target"], "target")?,
      code: req_cirru(&["code"], "code")?,
      overwrite: opt_bool(&["overwrite"], "overwrite", false)?,
      allow_unknown_head: opt_bool(&["allow-unknown-head", "allow_unknown_head"], "allow-unknown-head", false)?,
    }),
    "rm-def" => Ok(ApplyOp::RmDef {
      target: req_str(&["target"], "target")?,
    }),
    "mv-def" => Ok(ApplyOp::MvDef {
      source: req_str(&["source", "from"], "source")?,
      target: req_str(&["target", "to"], "target")?,
    }),
    "set-doc" => Ok(ApplyOp::SetDoc {
      target: req_str(&["target"], "target")?,
      doc: req_str(&["doc"], "doc")?,
    }),
    "set-schema" => {
      let target = req_str(&["target"], "target")?;
      let clear = opt_bool(&["clear"], "clear", false)?;
      let add_feature = match json_map_get(map, &["add-feature", "add_feature"]) {
        Some(serde_json::Value::Null) | None => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(other) => {
          return Err(ApplyError::parse_error(
            Some(index),
            format!("Operation {index} field `add-feature` must be a string, got: {other}"),
          ));
        }
      };
      let schema = opt_cirru(&["schema", "code"], "schema")?;
      Ok(ApplyOp::SetSchema {
        target,
        schema,
        clear,
        add_feature,
      })
    }
    "set-examples" => {
      let target = req_str(&["target"], "target")?;
      let examples_val = json_map_get(map, &["examples", "code"]).ok_or_else(|| {
        ApplyError::parse_error(
          Some(index),
          format!("Operation {index} (`set-examples`) is missing required `examples` field."),
        )
      })?;
      let examples = match examples_val {
        serde_json::Value::Array(items) => items
          .iter()
          .map(|item| json_as_cirru(item, "examples", index))
          .collect::<Result<Vec<_>, _>>()?,
        serde_json::Value::String(s) => parse_examples_input(s)
          .map_err(|err| ApplyError::parse_error(Some(index), format!("Operation {index} (`set-examples`): {err}")))?,
        other => {
          return Err(ApplyError::parse_error(
            Some(index),
            format!("Operation {index} (`set-examples`) `examples` must be an array or string, got: {other}"),
          ));
        }
      };
      Ok(ApplyOp::SetExamples { target, examples })
    }
    "tree-replace" => Ok(ApplyOp::TreeReplace {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-search-replace" => {
      let pick = match json_map_get(map, &["pick"]) {
        Some(serde_json::Value::Null) | None => None,
        Some(val) => Some(val.as_u64().map(|n| n as usize).ok_or_else(|| {
          ApplyError::parse_error(
            Some(index),
            format!("Operation {index} field `pick` must be a non-negative integer, got: {val}"),
          )
        })?),
      };
      let selector = match json_map_get(map, &["selector"]) {
        Some(serde_json::Value::Null) | None => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(other) => {
          return Err(ApplyError::parse_error(
            Some(index),
            format!("Operation {index} field `selector` must be a string, got: {other}"),
          ));
        }
      };
      Ok(ApplyOp::TreeSearchReplace {
        target: req_str(&["target"], "target")?,
        pattern: req_str(&["pattern"], "pattern")?,
        code: req_cirru(&["code", "replacement"], "code")?,
        regex: opt_bool(&["regex"], "regex", false)?,
        pick,
        selector,
      })
    }
    "tree-insert-before" => Ok(ApplyOp::TreeInsertBefore {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-insert-after" => Ok(ApplyOp::TreeInsertAfter {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-delete" => Ok(ApplyOp::TreeDelete {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    "tree-append" => Ok(ApplyOp::TreeAppend {
      target: req_str(&["target"], "target")?,
      path: req_path()?,
      code: req_cirru(&["code"], "code")?,
      expect: opt_cirru(&["expect"], "expect")?,
    }),
    unknown => Err(ApplyError::parse_error(
      Some(index),
      format!(
        "Operation {index} uses unsupported op '{unknown}'. Supported ops: {}",
        SUPPORTED_APPLY_OPS.join(", ")
      ),
    )),
  }
}

// ═══════════════════════════════════════════════════════════════════════════════
// In-memory execution helpers
// ═══════════════════════════════════════════════════════════════════════════════

fn verify_expected_cirru(actual: &Cirru, expected: Option<&Cirru>, path: &[usize]) -> Result<(), String> {
  let Some(expected) = expected else {
    return Ok(());
  };
  if actual == expected {
    return Ok(());
  }
  let quoted = Cirru::List(vec![Cirru::leaf("quote"), expected.clone()]);
  let expected_text = cirru_parser::format(std::slice::from_ref(&quoted), cirru_parser::CirruWriterOptions { use_inline: true })
    .map_err(|err| format!("Failed to format expected node: {err}"))?;
  verify_expected_node(actual, Some(&expected_text), path)
}

fn apply_tree_path_op_in_memory(
  snapshot: &mut Snapshot,
  target: &str,
  path: &[usize],
  operation: TreeOperation,
  new_node: Option<&Cirru>,
  expect: Option<&Cirru>,
) -> Result<(String, String), String> {
  let (namespace, definition) = parse_target(target)?;
  let (resolved_definition, code_entry) = get_code_entry_mut(snapshot, namespace, definition)?;
  let existing_node = navigate_to_path(&code_entry.code, path)?;
  verify_expected_cirru(&existing_node, expect, path)?;
  let updated_code = apply_operation_at_path(&code_entry.code, path, operation, new_node)?;
  snapshot::validate_definition_root(&updated_code, &format!("{namespace}/{resolved_definition}"))?;
  code_entry.code = updated_code;
  let full_target = format!("{namespace}/{resolved_definition}");
  let summary = format!(
    "Applied `{}` at `{}` on '{}'",
    operation.command_form(),
    format_path(path),
    full_target
  );
  Ok((full_target, summary))
}

fn apply_tree_search_replace_in_memory(
  snapshot: &mut Snapshot,
  target: &str,
  pattern: &str,
  replacement: &Cirru,
  use_regex: bool,
  pick: Option<usize>,
  selector: Option<&str>,
) -> Result<(String, String), String> {
  if use_regex {
    regex::Regex::new(pattern).map_err(|err| format!("Invalid regex '{pattern}': {err}"))?;
  }
  let (namespace, definition) = parse_target(target)?;
  let (resolved_definition, code_entry) = get_code_entry_mut(snapshot, namespace, definition)?;

  let (base_path, search_root) = if let Some(sel) = selector {
    let base = resolve_path_expression(&code_entry.code, sel)?;
    let subtree = navigate_to_path(&code_entry.code, &base)?;
    (base, subtree)
  } else {
    (vec![], code_entry.code.clone())
  };

  let matches = find_all_leaf_matches(&search_root, pattern, use_regex, &[]);
  if matches.is_empty() {
    return Err(format!(
      "[E_TREE_SEARCH_REPLACE_LEAF_NOT_FOUND] No leaf nodes matched pattern {pattern:?} in '{namespace}/{resolved_definition}'"
    ));
  }

  let (matched_rel_path, matched_label) = if matches.len() > 1 {
    let Some(pick_index) = pick else {
      return Err(format!(
        "Found {} matches for pattern '{}' in '{namespace}/{resolved_definition}'. Specify `pick` (0-{}) to select one.",
        matches.len(),
        pattern,
        matches.len() - 1
      ));
    };
    if pick_index >= matches.len() {
      return Err(format!(
        "`pick` {pick_index} is out of range (found {} matches, valid indices: 0-{})",
        matches.len(),
        matches.len() - 1
      ));
    }
    (&matches[pick_index].0, format!("occurrence [{pick_index}]"))
  } else {
    (&matches[0].0, "unique occurrence".to_owned())
  };

  let mut full_path = base_path;
  full_path.extend_from_slice(matched_rel_path);

  let updated_code = apply_operation_at_path(&code_entry.code, &full_path, TreeOperation::Replace, Some(replacement))?;
  snapshot::validate_definition_root(&updated_code, &format!("{namespace}/{resolved_definition}"))?;
  code_entry.code = updated_code;

  let full_target = format!("{namespace}/{resolved_definition}");
  let summary = format!(
    "Replaced {matched_label} of '{}' at `{}` in '{full_target}'",
    pattern,
    format_path(&full_path)
  );
  Ok((full_target, summary))
}

fn execute_single_op(
  snapshot: &mut Snapshot,
  snapshot_file: &str,
  index: usize,
  op: &ApplyOp,
) -> Result<ApplyOperationReport, ApplyError> {
  let op_name = op.name();
  let target_label = op.target_label();

  let result: Result<(String, String), String> = match op {
    ApplyOp::SetDef {
      target,
      code,
      overwrite,
      allow_unknown_head,
    }
    | ApplyOp::AddDef {
      target,
      code,
      overwrite,
      allow_unknown_head,
    } => {
      let (namespace, definition) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      apply_def_in_memory(
        snapshot,
        snapshot_file,
        namespace,
        definition,
        code.clone(),
        *overwrite,
        *allow_unknown_head,
        false,
      )
      .map(|(existed, stored_definition)| {
        let full_target = format!("{namespace}/{stored_definition}");
        let verb = if existed { "Updated" } else { "Created" };
        (full_target.clone(), format!("{verb} definition '{full_target}'"))
      })
    }
    ApplyOp::RmDef { target } => {
      let (namespace, definition) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      apply_rm_def_in_memory(snapshot, namespace, definition).map(|resolved| {
        let full_target = format!("{namespace}/{resolved}");
        (full_target.clone(), format!("Deleted definition '{full_target}'"))
      })
    }
    ApplyOp::MvDef { source, target } => {
      let (source_ns, source_def) =
        parse_target(source).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      let (target_ns, target_def) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      apply_mv_def_in_memory(snapshot, snapshot_file, source_ns, source_def, target_ns, target_def).map(|resolved| {
        let label = format!("{source_ns}/{resolved} -> {target_ns}/{target_def}");
        (label.clone(), format!("Moved definition '{label}'"))
      })
    }
    ApplyOp::SetDoc { target, doc } => {
      let (namespace, definition) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      get_code_entry_mut(snapshot, namespace, definition).map(|(resolved, entry)| {
        entry.doc.clone_from(doc);
        let full_target = format!("{namespace}/{resolved}");
        (full_target.clone(), format!("Updated doc for '{full_target}'"))
      })
    }
    ApplyOp::SetSchema {
      target,
      schema,
      clear,
      add_feature,
    } => {
      let (namespace, definition) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      apply_schema_in_memory(snapshot, namespace, definition, schema.clone(), *clear, add_feature.as_deref())
        .map(|(resolved, summary)| (format!("{namespace}/{resolved}"), summary))
    }
    ApplyOp::SetExamples { target, examples } => {
      let (namespace, definition) =
        parse_target(target).map_err(|err| ApplyError::op_failed(index, op_name, target_label.clone(), err))?;
      get_code_entry_mut(snapshot, namespace, definition).map(|(resolved, entry)| {
        entry.examples.clone_from(examples);
        let full_target = format!("{namespace}/{resolved}");
        (
          full_target.clone(),
          format!("Set {} example(s) for '{full_target}'", examples.len()),
        )
      })
    }
    ApplyOp::TreeReplace {
      target,
      path,
      code,
      expect,
    } => apply_tree_path_op_in_memory(snapshot, target, path, TreeOperation::Replace, Some(code), expect.as_ref()),
    ApplyOp::TreeSearchReplace {
      target,
      pattern,
      code,
      regex,
      pick,
      selector,
    } => apply_tree_search_replace_in_memory(snapshot, target, pattern, code, *regex, *pick, selector.as_deref()),
    ApplyOp::TreeInsertBefore {
      target,
      path,
      code,
      expect,
    } => apply_tree_path_op_in_memory(snapshot, target, path, TreeOperation::InsertBefore, Some(code), expect.as_ref()),
    ApplyOp::TreeInsertAfter {
      target,
      path,
      code,
      expect,
    } => apply_tree_path_op_in_memory(snapshot, target, path, TreeOperation::InsertAfter, Some(code), expect.as_ref()),
    ApplyOp::TreeDelete { target, path, expect } => {
      apply_tree_path_op_in_memory(snapshot, target, path, TreeOperation::Delete, None, expect.as_ref())
    }
    ApplyOp::TreeAppend {
      target,
      path,
      code,
      expect,
    } => apply_tree_path_op_in_memory(snapshot, target, path, TreeOperation::AppendChild, Some(code), expect.as_ref()),
  };

  let (resolved_target, summary) = result.map_err(|err| ApplyError::op_failed(index, op_name, target_label, err))?;
  Ok(ApplyOperationReport {
    index,
    op: op_name.to_owned(),
    target: resolved_target,
    summary,
  })
}

/// Run a parsed batch of operations atomically in memory against `snapshot_file`.
pub(crate) fn run_apply_batch(
  snapshot_file: &str,
  operations: &[ApplyOp],
  expected_revision: Option<&str>,
  dry_run: bool,
  verify_options: ApplyVerifyOptions,
) -> Result<ApplyReport, ApplyError> {
  if operations.is_empty() {
    return Err(ApplyError::parse_error(
      None,
      "Apply batch must contain at least one operation.".to_owned(),
    ));
  }

  let original_content = fs::read_to_string(snapshot_file)
    .map_err(|err| ApplyError::generic("E_APPLY_IO_ERROR", format!("Failed to read snapshot '{snapshot_file}': {err}")))?;
  let previous_revision = snapshot_content_revision(&original_content);
  let original_snapshot = load_snapshot(snapshot_file).map_err(|err| ApplyError::generic("E_APPLY_LOAD_ERROR", err))?;
  let original_units =
    snapshot_scope::snapshot_units(&original_snapshot).map_err(|err| ApplyError::generic("E_APPLY_LOAD_ERROR", err))?;

  let guarded_units: Option<BTreeSet<String>> = match expected_revision {
    Some(expected) if snapshot_scope::is_scoped_revision(expected) => {
      let units = snapshot_scope::check_scoped_revision(expected, &original_units)
        .map_err(|err| ApplyError::revision_mismatch(expected, &previous_revision, err))?;
      Some(units)
    }
    Some(expected) if expected != previous_revision => {
      return Err(ApplyError::revision_mismatch(
        expected,
        &previous_revision,
        format!(
          "Snapshot revision mismatch: expected '{expected}', current revision is '{previous_revision}'. Re-run the query and rebuild the batch. No changes were written."
        ),
      ));
    }
    _ => None,
  };

  fn retarget_apply_op(op: &ApplyOp, renamed: &std::collections::HashMap<String, String>) -> ApplyOp {
    let map_target = |t: &String| renamed.get(t).cloned().unwrap_or_else(|| t.clone());
    match op {
      ApplyOp::SetDef {
        target,
        code,
        overwrite,
        allow_unknown_head,
      } => ApplyOp::SetDef {
        target: map_target(target),
        code: code.clone(),
        overwrite: *overwrite,
        allow_unknown_head: *allow_unknown_head,
      },
      ApplyOp::AddDef {
        target,
        code,
        overwrite,
        allow_unknown_head,
      } => ApplyOp::AddDef {
        target: map_target(target),
        code: code.clone(),
        overwrite: *overwrite,
        allow_unknown_head: *allow_unknown_head,
      },
      ApplyOp::RmDef { target } => ApplyOp::RmDef {
        target: map_target(target),
      },
      ApplyOp::MvDef { source, target } => ApplyOp::MvDef {
        source: map_target(source),
        target: map_target(target),
      },
      ApplyOp::SetDoc { target, doc } => ApplyOp::SetDoc {
        target: map_target(target),
        doc: doc.clone(),
      },
      ApplyOp::SetSchema {
        target,
        schema,
        clear,
        add_feature,
      } => ApplyOp::SetSchema {
        target: map_target(target),
        schema: schema.clone(),
        clear: *clear,
        add_feature: add_feature.clone(),
      },
      ApplyOp::SetExamples { target, examples } => ApplyOp::SetExamples {
        target: map_target(target),
        examples: examples.clone(),
      },
      ApplyOp::TreeReplace {
        target,
        path,
        code,
        expect,
      } => ApplyOp::TreeReplace {
        target: map_target(target),
        path: path.clone(),
        code: code.clone(),
        expect: expect.clone(),
      },
      ApplyOp::TreeSearchReplace {
        target,
        pattern,
        code,
        regex,
        pick,
        selector,
      } => ApplyOp::TreeSearchReplace {
        target: map_target(target),
        pattern: pattern.clone(),
        code: code.clone(),
        regex: *regex,
        pick: *pick,
        selector: selector.clone(),
      },
      ApplyOp::TreeInsertBefore {
        target,
        path,
        code,
        expect,
      } => ApplyOp::TreeInsertBefore {
        target: map_target(target),
        path: path.clone(),
        code: code.clone(),
        expect: expect.clone(),
      },
      ApplyOp::TreeInsertAfter {
        target,
        path,
        code,
        expect,
      } => ApplyOp::TreeInsertAfter {
        target: map_target(target),
        path: path.clone(),
        code: code.clone(),
        expect: expect.clone(),
      },
      ApplyOp::TreeDelete { target, path, expect } => ApplyOp::TreeDelete {
        target: map_target(target),
        path: path.clone(),
        expect: expect.clone(),
      },
      ApplyOp::TreeAppend {
        target,
        path,
        code,
        expect,
      } => ApplyOp::TreeAppend {
        target: map_target(target),
        path: path.clone(),
        code: code.clone(),
        expect: expect.clone(),
      },
    }
  }

  let mut staged = original_snapshot;
  let mut reports = Vec::with_capacity(operations.len());
  let mut renamed_targets: std::collections::HashMap<String, String> = std::collections::HashMap::new();
  for (index, op) in operations.iter().enumerate() {
    let effective_op = if renamed_targets.is_empty() {
      op.clone()
    } else {
      retarget_apply_op(op, &renamed_targets)
    };
    let report = execute_single_op(&mut staged, snapshot_file, index, &effective_op)?;
    if let ApplyOp::SetDef { target, .. } | ApplyOp::AddDef { target, .. } = &effective_op
      && report.target != *target
    {
      renamed_targets.insert(target.clone(), report.target.clone());
    }
    reports.push(report);
  }

  let staged_units = snapshot_scope::snapshot_units(&staged).map_err(|err| ApplyError::generic("E_APPLY_RENDER_ERROR", err))?;
  let touched = snapshot_scope::changed_units(&original_units, &staged_units);
  if let Some(guarded) = &guarded_units {
    let unguarded = touched.iter().filter(|unit| !guarded.contains(*unit)).cloned().collect::<Vec<_>>();
    if !unguarded.is_empty() {
      return Err(ApplyError::generic(
        "E_SCOPED_REVISION_CONFLICT",
        format!(
          "Definition conflict: `edit apply` also changes {}, which the scoped revision does not cover. Re-run `--dry-run` and review the new plan. No changes were written.",
          unguarded.join(", ")
        ),
      ));
    }
  }
  let scoped_revision = Some(snapshot_scope::scoped_revision(&original_units, &touched));

  let shebang = calcit_core::util::string::extract_shebang(&original_content);
  let rendered_content = calcit_core::util::string::with_preserved_shebang(
    shebang,
    render_snapshot_content(&staged).map_err(|err| ApplyError::generic("E_APPLY_RENDER_ERROR", err))?,
  );
  let new_revision = snapshot_content_revision(&rendered_content);
  let changed = original_content != rendered_content;

  let verification = if verify_options.enabled() {
    let report = verify_staged_snapshot(&staged, snapshot_file, &touched, verify_options)
      .map_err(|err| ApplyError::generic("E_APPLY_VERIFY_FAILED", err))?;
    if !report.passed() {
      return Err(ApplyError::verify_failed(snapshot_file, previous_revision, dry_run, report));
    }
    Some(report)
  } else {
    None
  };

  if !dry_run && changed {
    let current_content = fs::read_to_string(snapshot_file)
      .map_err(|err| ApplyError::generic("E_APPLY_IO_ERROR", format!("Failed to re-read snapshot '{snapshot_file}': {err}")))?;
    let current_revision = snapshot_content_revision(&current_content);
    if current_revision != previous_revision {
      return Err(ApplyError::revision_mismatch(
        &previous_revision,
        &current_revision,
        format!(
          "Snapshot changed while `edit apply` was running: started at '{previous_revision}', now '{current_revision}'. No changes were written."
        ),
      ));
    }
    calcit_core::util::atomic_write::write_snapshot(snapshot_file, rendered_content.as_bytes())
      .map_err(|err| ApplyError::generic("E_APPLY_IO_ERROR", err))?;
  }

  Ok(ApplyReport {
    schema_version: 1,
    command: "edit.apply",
    dry_run,
    changed,
    previous_revision,
    new_revision,
    scoped_revision,
    applied_count: reports.len(),
    operations: reports,
    verification,
  })
}

pub(super) fn print_human_verification(verification: &ApplyVerificationReport) {
  println!(
    "- verification ({}): **{}** ({} error(s), {} warning(s))",
    verification.mode,
    verification.status.to_uppercase(),
    verification.error_count,
    verification.warning_count
  );
  if let Some(tests) = &verification.tests {
    println!(
      "- tests: `{}` selected, `{}` executed, `{}` passed, `{}` failed",
      tests.selected, tests.executed, tests.passed, tests.failed
    );
  }
  for diag in &verification.diagnostics {
    let loc = diag
      .test
      .as_deref()
      .or(diag.location.as_deref())
      .map(|s| format!(" ({s})"))
      .unwrap_or_default();
    println!("  {} [{}]{loc}: {}", "✗".red(), diag.code, diag.message);
  }
}

fn emit_structured_error(output_format: StructuredOutputFormat, error: &ApplyError) {
  match output_format {
    StructuredOutputFormat::Json => {
      if let Ok(json) = serde_json::to_string(&error.payload) {
        println!("{json}");
      }
    }
    StructuredOutputFormat::Edn => {
      if let Ok(value) = serde_json::to_value(&error.payload)
        && let Ok(edn) = format_json_value_as_edn(&value)
      {
        println!("{edn}");
      }
    }
    StructuredOutputFormat::Human => {
      if let Some(verification) = &error.payload.verification {
        println!("# Edit apply (rolled back)\n");
        print_human_verification(verification);
      }
    }
  }
}

fn resolve_expected_revision<'a>(
  cli_expected: Option<&'a str>,
  cli_expect: Option<&'a str>,
  batch_expected: Option<&'a str>,
) -> Result<Option<&'a str>, String> {
  if let (Some(a), Some(b)) = (cli_expected, cli_expect)
    && a != b
  {
    return Err(format!(
      "Conflicting revision guards: --expected-revision '{a}' vs --expect-revision '{b}'"
    ));
  }
  Ok(cli_expected.or(cli_expect).or(batch_expected))
}

pub(super) fn handle_apply(opts: &EditApplyCommand, snapshot_file: &str) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&opts.format, "edit apply")?;
  let _structured_guard = super::super::common::StructuredMutationOutputGuard::new(output_format != StructuredOutputFormat::Human);
  let _program_output_guard = crate::ProgramOutputGuard::new(output_format != StructuredOutputFormat::Human, false);

  if opts.ops.is_some() && opts.code.is_some() {
    return Err("Cannot specify both --ops and --code for `edit apply`.".to_owned());
  }
  let inline_input = opts.ops.clone().or_else(|| opts.code.clone());
  let raw = read_code_input(&opts.file, &inline_input)?
    .ok_or("Apply batch input required: use --file, --ops/--code, or pipe a Cirru EDN (or JSON) operation list via stdin")?;

  let parsed = match parse_apply_batch(&raw, opts.input_format) {
    Ok(batch) => batch,
    Err(error) => {
      emit_structured_error(output_format, &error);
      return Err(error.payload.message);
    }
  };

  let expected_revision = resolve_expected_revision(
    opts.expected_revision.as_deref(),
    opts.expect_revision.as_deref(),
    parsed.expected_revision.as_deref(),
  )?;

  let verify_options = ApplyVerifyOptions {
    verify: opts.verify,
    verify_tests: opts.verify_tests,
  };
  let report = match run_apply_batch(snapshot_file, &parsed.operations, expected_revision, opts.dry_run, verify_options) {
    Ok(report) => report,
    Err(error) => {
      emit_structured_error(output_format, &error);
      return Err(error.payload.message);
    }
  };

  match output_format {
    StructuredOutputFormat::Json => {
      println!(
        "{}",
        serde_json::to_string(&report).map_err(|err| format!("Failed to serialize edit apply result: {err}"))?
      );
    }
    StructuredOutputFormat::Edn => {
      let value = serde_json::to_value(&report).map_err(|err| format!("Failed to encode edit apply result: {err}"))?;
      println!("{}", format_json_value_as_edn(&value)?);
    }
    StructuredOutputFormat::Human => {
      println!("# Edit apply\n");
      println!("- mode: `{}`", if opts.dry_run { "dry-run" } else { "apply" });
      println!("- previous revision: `{}`", report.previous_revision);
      println!("- new revision: `{}`", report.new_revision);
      if let Some(scoped) = &report.scoped_revision {
        println!("- scoped revision: `{scoped}`");
      }
      println!("- changed: `{}`", report.changed);
      println!("- applied count: `{}`", report.applied_count);
      if let Some(verification) = &report.verification {
        print_human_verification(verification);
      }
      for op in &report.operations {
        println!(
          "  {} [{}] `{}` (`{}`): {}",
          "✓".green(),
          op.index,
          op.op,
          op.target.cyan(),
          op.summary
        );
      }
    }
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::cli_args::{CalcitCommand, EditSubcommand, ToplevelCalcit};
  use crate::cli_handlers::test_support::TestProject;
  use argh::FromArgs;

  #[test]
  fn cli_parses_edit_apply_flags() {
    let parsed = ToplevelCalcit::from_args(
      &["calcit"],
      &[
        "edit",
        "apply",
        "--ops",
        "[]",
        "--input-format",
        "edn",
        "--expected-revision",
        "md5:abc",
        "--dry-run",
        "--verify",
        "--verify-tests",
        "--format",
        "edn",
      ],
    )
    .expect("edit apply flags should parse");
    let Some(CalcitCommand::Edit(edit_cmd)) = parsed.subcommand else {
      panic!("expected Edit subcommand");
    };
    let EditSubcommand::Apply(opts) = edit_cmd.subcommand else {
      panic!("expected EditSubcommand::Apply");
    };
    assert_eq!(opts.ops.as_deref(), Some("[]"));
    assert_eq!(opts.input_format, BatchInputFormat::Edn);
    assert_eq!(opts.expected_revision.as_deref(), Some("md5:abc"));
    assert!(opts.dry_run);
    assert!(opts.verify);
    assert!(opts.verify_tests);
    assert_eq!(opts.format, "edn");
  }

  #[test]
  fn multi_op_atomic_success_cirru_edn() {
    let project = TestProject::from_fixture();
    let path = project.snapshot_string();
    let before_content = fs::read_to_string(&path).expect("read fixture");
    let before_rev = snapshot_content_revision(&before_content);

    let batch_edn = r#"
[]
  {}
    :op :set-def
    :target |app.main/helper
    :code $ quote $ defn helper (x) (+ x 1)
  {}
    :op :tree-search-replace
    :target |app.main/helper
    :pattern |1
    :code $ quote 42
  {}
    :op :set-doc
    :target |app.main/helper
    :doc "|Adds 42 to x"
  {}
    :op :set-schema
    :target |app.main/helper
    :schema $ quote $ Fn Number (-> Number)
  {}
    :op :set-examples
    :target |app.main/helper
    :examples $ [] (quote $ helper 1)
"#;

    let parsed = parse_apply_batch(batch_edn, BatchInputFormat::Auto).expect("parse Cirru EDN batch");
    assert_eq!(parsed.operations.len(), 5);

    let report =
      run_apply_batch(&path, &parsed.operations, Some(&before_rev), false, ApplyVerifyOptions::default()).expect("apply batch");
    assert_eq!(report.command, "edit.apply");
    assert!(!report.dry_run);
    assert!(report.changed);
    assert_eq!(report.previous_revision, before_rev);
    assert_ne!(report.new_revision, before_rev);
    assert_eq!(report.applied_count, 5);
    assert_eq!(report.operations.len(), 5);
    assert_eq!(report.operations[0].op, "set-def");
    assert_eq!(report.operations[1].op, "tree-search-replace");
    assert_eq!(report.operations[2].op, "set-doc");
    assert_eq!(report.operations[3].op, "set-schema");
    assert_eq!(report.operations[4].op, "set-examples");

    // Verify persisted snapshot matches new_revision and contains all mutations.
    let after_content = fs::read_to_string(&path).expect("read updated snapshot");
    assert_eq!(snapshot_content_revision(&after_content), report.new_revision);
    let loaded = load_snapshot(&path).expect("reload updated snapshot");
    let entry = &loaded.files["app.main"].defs["helper"];
    assert_eq!(entry.doc, "Adds 42 to x");
    assert_eq!(entry.examples.len(), 1);
    assert_eq!(entry.code.format_one_liner().expect("format code"), "defn helper (x) $ + x 42");
    assert!(matches!(entry.schema.as_ref(), calcit_core::calcit::CalcitTypeAnnotation::Fn(_)));

    // Verify JSON <-> EDN envelope parity.
    let json_val = serde_json::to_value(&report).expect("serialize JSON");
    let edn_text = format_json_value_as_edn(&json_val).expect("encode EDN");
    let edn_parsed = cirru_edn::parse(&edn_text).expect("parse EDN output");
    let Edn::Map(map) = edn_parsed else {
      panic!("EDN output should be a map");
    };
    assert_eq!(map.get(&Edn::tag("command")), Some(&Edn::str("edit.apply")));
    assert_eq!(map.get(&Edn::tag("applied-count")), Some(&Edn::Number(5.0)));
    assert_eq!(map.get(&Edn::tag("dry-run")), Some(&Edn::Bool(false)));
  }

  #[test]
  fn multi_op_atomic_success_json_with_tree_and_def_ops() {
    let project = TestProject::from_fixture();
    let path = project.snapshot_string();

    let batch_json = r#"[
      {
        "op": "add-def",
        "target": "app.main/temp-fn",
        "code": ["defn", "temp-fn", ["a"], ["+", "a", "1"]]
      },
      {
        "op": "tree-append",
        "target": "app.main/temp-fn",
        "path": "@3",
        "code": "quote 2"
      },
      {
        "op": "tree-insert-before",
        "target": "app.main/temp-fn",
        "path": "@3.2",
        "code": "quote 10"
      },
      {
        "op": "tree-insert-after",
        "target": "app.main/temp-fn",
        "path": "@3.2",
        "code": "quote 20"
      },
      {
        "op": "tree-replace",
        "target": "app.main/temp-fn",
        "path": "@3.1",
        "code": "quote b"
      },
      {
        "op": "tree-delete",
        "target": "app.main/temp-fn",
        "path": "@3.5"
      },
      {
        "op": "mv-def",
        "source": "app.main/temp-fn",
        "target": "app.main/moved-fn"
      },
      {
        "op": "add-def",
        "target": "app.main/disposable",
        "code": "quote $ defn disposable () 0"
      },
      {
        "op": "rm-def",
        "target": "app.main/disposable"
      }
    ]"#;

    let parsed = parse_apply_batch(batch_json, BatchInputFormat::Auto).expect("parse JSON batch");
    let report = run_apply_batch(&path, &parsed.operations, None, false, ApplyVerifyOptions::default()).expect("apply JSON batch");
    assert_eq!(report.applied_count, 9);

    let loaded = load_snapshot(&path).expect("reload snapshot");
    assert!(!loaded.files["app.main"].defs.contains_key("temp-fn"));
    assert!(!loaded.files["app.main"].defs.contains_key("disposable"));
    let moved = &loaded.files["app.main"].defs["moved-fn"];
    assert_eq!(
      moved.code.format_one_liner().expect("format moved"),
      "defn moved-fn (a) $ + b 10 20 1"
    );
  }

  #[test]
  fn atomicity_rolls_back_when_second_op_fails() {
    let project = TestProject::from_fixture();
    let path = project.snapshot_string();
    let before_content = fs::read_to_string(&path).expect("read fixture");

    let batch_edn = r#"
[]
  {}
    :op :set-def
    :target |app.main/new-helper
    :code $ quote $ defn new-helper (x) (+ x x)
  {}
    :op :tree-search-replace
    :target |app.main/new-helper
    :pattern |x
    :code $ quote y
"#;

    let parsed = parse_apply_batch(batch_edn, BatchInputFormat::Edn).expect("parse batch");
    let error =
      run_apply_batch(&path, &parsed.operations, None, false, ApplyVerifyOptions::default()).expect_err("non-unique match must fail");
    assert_eq!(error.payload.code, "E_APPLY_OP_FAILED");
    assert_eq!(error.payload.index, Some(1));
    assert_eq!(error.payload.op.as_deref(), Some("tree-search-replace"));
    assert!(error.payload.message.contains("Apply operation 1"), "{}", error.payload.message);

    // File on disk must be completely untouched.
    let after_content = fs::read_to_string(&path).expect("read fixture after rollback");
    assert_eq!(after_content, before_content);
  }

  #[test]
  fn expected_revision_mismatch_rejects_without_modifying_file() {
    let project = TestProject::from_fixture();
    let path = project.snapshot_string();
    let before_content = fs::read_to_string(&path).expect("read fixture");

    let batch_json = r#"[{"op": "set-doc", "target": "app.main/main!", "doc": "should not write"}]"#;
    let parsed = parse_apply_batch(batch_json, BatchInputFormat::Json).expect("parse batch");

    let error = run_apply_batch(
      &path,
      &parsed.operations,
      Some("md5:00000000000000000000000000000000"),
      false,
      ApplyVerifyOptions::default(),
    )
    .expect_err("wrong revision must fail");
    assert_eq!(error.payload.code, "E_REVISION_MISMATCH");
    assert_eq!(
      error.payload.expected_revision.as_deref(),
      Some("md5:00000000000000000000000000000000")
    );
    assert!(error.payload.current_revision.as_deref().is_some_and(|r| r.starts_with("md5:")));

    let after_content = fs::read_to_string(&path).expect("read fixture after mismatch");
    assert_eq!(after_content, before_content);
  }

  #[test]
  fn dry_run_projects_new_revision_without_writing_file() {
    let project = TestProject::from_fixture();
    let path = project.snapshot_string();
    let before_content = fs::read_to_string(&path).expect("read fixture");
    let before_rev = snapshot_content_revision(&before_content);

    let batch_edn = r#"
[]
  {}
    :op :set-doc
    :target |app.main/main!
    :doc "|Dry-run preview doc"
"#;
    let parsed = parse_apply_batch(batch_edn, BatchInputFormat::Auto).expect("parse batch");

    let preview = run_apply_batch(&path, &parsed.operations, Some(&before_rev), true, ApplyVerifyOptions::default())
      .expect("dry-run should succeed");
    assert!(preview.dry_run);
    assert!(preview.changed);
    assert_eq!(preview.previous_revision, before_rev);
    assert_ne!(preview.new_revision, before_rev);
    assert_eq!(preview.applied_count, 1);

    // File on disk must still be unchanged.
    assert_eq!(fs::read_to_string(&path).expect("read fixture after dry-run"), before_content);

    // Applying for real with the same batch produces the exact projected revision.
    let applied = run_apply_batch(&path, &parsed.operations, Some(&before_rev), false, ApplyVerifyOptions::default())
      .expect("real apply should succeed");
    assert_eq!(applied.new_revision, preview.new_revision);
    assert_eq!(
      snapshot_content_revision(&fs::read_to_string(&path).expect("read fixture after apply")),
      preview.new_revision
    );
  }
}
