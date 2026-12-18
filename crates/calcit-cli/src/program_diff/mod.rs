mod cirru_diff;
mod edit_advice;
mod evidence;
mod format;
mod git_io;
mod snapshot_diff;

#[cfg(test)]
mod tests;

use colored::Colorize;
use serde::Serialize;
use std::env;
use std::fs;

pub use edit_advice::analyze_cirru_edit_advice;
pub use format::format_program_diff;
pub(crate) use format::{collect_stats, format_tree_node};
pub(crate) use git_io::{git_root, git_show_file, parse_historical_snapshot, parse_snapshot, repo_relative_path, resolve_input_path};
pub(crate) use snapshot_diff::diff_code_entry;

use evidence::collect_semantic_evidence;
use snapshot_diff::diff_snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
  Unchanged,
  Added,
  Removed,
  Modified,
}

impl DiffStatus {
  pub(super) fn symbol(self) -> &'static str {
    match self {
      DiffStatus::Unchanged => "=",
      DiffStatus::Added => "+",
      DiffStatus::Removed => "-",
      DiffStatus::Modified => "~",
    }
  }

  pub(super) fn badge(self) -> String {
    match self {
      DiffStatus::Unchanged => self.symbol().dimmed().to_string(),
      DiffStatus::Added => format!(" {} ", self.symbol()).black().on_green().bold().to_string(),
      DiffStatus::Removed => format!(" {} ", self.symbol()).black().on_bright_blue().bold().to_string(),
      DiffStatus::Modified => self.symbol().dimmed().to_string(),
    }
  }

  pub(super) fn paint(self, text: String) -> String {
    match self {
      DiffStatus::Unchanged => text.dimmed().to_string(),
      DiffStatus::Added => text.green().to_string(),
      DiffStatus::Removed => text.cyan().to_string(),
      DiffStatus::Modified => text.dimmed().to_string(),
    }
  }
}

#[derive(Debug, Clone)]
pub struct DiffNode {
  pub label: String,
  pub status: DiffStatus,
  pub detail: Option<String>,
  pub body: Option<String>,
  pub children: Vec<DiffNode>,
}

impl DiffNode {
  pub(super) fn new(label: impl Into<String>, status: DiffStatus) -> Self {
    DiffNode {
      label: label.into(),
      status,
      detail: None,
      body: None,
      children: vec![],
    }
  }

  pub(super) fn with_detail(mut self, detail: impl Into<String>) -> Self {
    self.detail = Some(detail.into());
    self
  }

  pub(super) fn with_children(mut self, children: Vec<DiffNode>) -> Self {
    self.children = children;
    self
  }

  pub(super) fn with_body(mut self, body: impl Into<String>) -> Self {
    self.body = Some(body.into());
    self
  }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProgramDiffStats {
  pub unchanged: usize,
  pub added: usize,
  pub removed: usize,
  pub modified: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SemanticChange {
  pub category: String,
  pub path: String,
  pub definition: Option<String>,
  pub before_revision: Option<String>,
  pub after_revision: Option<String>,
  pub semantic_review_required: bool,
  /// Schema changes only: `widened`, `narrowed`, `mixed` or `changed`.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub schema_direction: Option<String>,
  /// Schema slots (`schema`, `args.0`, `rest`, `return`) whose new type accepts strictly more values.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub widened_slots: Vec<String>,
  /// Schema slots whose new type accepts strictly fewer values.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub narrowed_slots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgramDiffEvidence {
  pub classification: String,
  pub semantic_review_required: bool,
  pub before_revision: String,
  pub after_revision: String,
  pub categories: Vec<String>,
  /// Definitions whose schema widened at least one slot in this diff.
  pub schema_widening: Vec<String>,
  pub changes: Vec<SemanticChange>,
  pub stats: ProgramDiffStats,
}

#[derive(Debug, Clone)]
pub struct ProgramDiffResult {
  pub git_ref: String,
  pub file_path: String,
  pub root: DiffNode,
  pub stats: ProgramDiffStats,
  pub evidence: ProgramDiffEvidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CirruEditStrategy {
  Identical,
  Replace,
  Insert,
  Delete,
  Rewrite,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CirruEditAdvice {
  pub similarity: f64,
  pub stats: ProgramDiffStats,
  pub strategy: CirruEditStrategy,
}

pub fn analyze_program_diff(git_ref: &str, base_ref: Option<&str>, input_path: &str) -> Result<ProgramDiffResult, String> {
  let cwd = env::current_dir().map_err(|e| format!("Failed to read current directory: {e}"))?;
  let input_abs = resolve_input_path(&cwd, input_path)?;
  let repo_search_dir = input_abs.parent().unwrap_or(cwd.as_path());
  let repo_root = git_root(repo_search_dir)?;
  let repo_rel_path = repo_relative_path(&input_abs, &repo_root)?;

  let snapshot_path = repo_rel_path.to_string_lossy().to_string();

  match base_ref {
    Some(base) => {
      // Two-ref mode: both sides from git history
      let base_content = git_show_file(&repo_root, base, &repo_rel_path)?;
      let base_label = format!("{base}:{}", repo_rel_path.display());
      let base_snapshot = parse_historical_snapshot(&base_content, &base_label, &snapshot_path)?;

      let target_content = git_show_file(&repo_root, git_ref, &repo_rel_path)?;
      let target_label = format!("{git_ref}:{}", repo_rel_path.display());
      let target_snapshot = parse_historical_snapshot(&target_content, &target_label, &snapshot_path)?;

      let root = diff_snapshot(&base_snapshot, &target_snapshot);
      let stats = collect_stats(&root);
      let evidence = collect_semantic_evidence(&base_snapshot, &target_snapshot, &base_content, &target_content, &root, &stats)?;

      Ok(ProgramDiffResult {
        git_ref: format!("{base}..{git_ref}"),
        file_path: repo_rel_path.to_string_lossy().to_string(),
        root,
        stats,
        evidence,
      })
    }
    None => {
      // Single-ref mode: working tree vs git ref (backward-compatible)
      let current_content = fs::read_to_string(&input_abs).map_err(|e| format!("Failed to read {}: {e}", input_abs.display()))?;
      let current_snapshot = parse_snapshot(&current_content, input_path, &snapshot_path)?;

      let historical_content = git_show_file(&repo_root, git_ref, &repo_rel_path)?;
      let historical_label = format!("{git_ref}:{}", repo_rel_path.display());
      let historical_snapshot = parse_historical_snapshot(&historical_content, &historical_label, &snapshot_path)?;

      let root = diff_snapshot(&historical_snapshot, &current_snapshot);
      let stats = collect_stats(&root);
      let evidence = collect_semantic_evidence(
        &historical_snapshot,
        &current_snapshot,
        &historical_content,
        &current_content,
        &root,
        &stats,
      )?;

      Ok(ProgramDiffResult {
        git_ref: git_ref.to_string(),
        file_path: repo_rel_path.to_string_lossy().to_string(),
        root,
        stats,
        evidence,
      })
    }
  }
}
