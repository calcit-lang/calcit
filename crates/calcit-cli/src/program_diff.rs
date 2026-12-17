use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot::{
  CodeEntry, FileInSnapShot, NsEntry, Snapshot, SnapshotEntry, VerificationConfig, load_historical_snapshot_data, load_snapshot_data,
};
use calcit_core::util::string::strip_shebang;
use cirru_edn::Edn;
use cirru_parser::Cirru;
use colored::Colorize;
use md5::{Digest, Md5};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
  Unchanged,
  Added,
  Removed,
  Modified,
}

impl DiffStatus {
  fn symbol(self) -> &'static str {
    match self {
      DiffStatus::Unchanged => "=",
      DiffStatus::Added => "+",
      DiffStatus::Removed => "-",
      DiffStatus::Modified => "~",
    }
  }

  fn badge(self) -> String {
    match self {
      DiffStatus::Unchanged => self.symbol().dimmed().to_string(),
      DiffStatus::Added => format!(" {} ", self.symbol()).black().on_green().bold().to_string(),
      DiffStatus::Removed => format!(" {} ", self.symbol()).black().on_bright_blue().bold().to_string(),
      DiffStatus::Modified => self.symbol().dimmed().to_string(),
    }
  }

  fn paint(self, text: String) -> String {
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
  fn new(label: impl Into<String>, status: DiffStatus) -> Self {
    DiffNode {
      label: label.into(),
      status,
      detail: None,
      body: None,
      children: vec![],
    }
  }

  fn with_detail(mut self, detail: impl Into<String>) -> Self {
    self.detail = Some(detail.into());
    self
  }

  fn with_children(mut self, children: Vec<DiffNode>) -> Self {
    self.children = children;
    self
  }

  fn with_body(mut self, body: impl Into<String>) -> Self {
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

// A structural-edit suggestion is only useful when a definition is substantial
// enough that locating a smaller subtree saves meaningful work.
const MIN_EDIT_ADVICE_NODES: usize = 32;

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

fn content_revision(content: &str) -> String {
  let mut hasher = Md5::new();
  hasher.update(content.as_bytes());
  format!("md5:{}", hex::encode(hasher.finalize()))
}

fn changed_child<'a>(node: &'a DiffNode, label: &str) -> Option<&'a DiffNode> {
  node
    .children
    .iter()
    .find(|child| child.label == label && child.status != DiffStatus::Unchanged)
}

fn definition_revision(entry: Option<&CodeEntry>) -> Result<Option<String>, String> {
  entry.map(calcit_core::snapshot::definition_revision).transpose()
}

fn collect_semantic_evidence(
  old: &Snapshot,
  new: &Snapshot,
  old_content: &str,
  new_content: &str,
  root: &DiffNode,
  stats: &ProgramDiffStats,
) -> Result<ProgramDiffEvidence, String> {
  let before_revision = content_revision(old_content);
  let after_revision = content_revision(new_content);
  let mut changes = Vec::new();

  for node in &root.children {
    if node.status == DiffStatus::Unchanged || node.label == "files" {
      continue;
    }
    let category = match node.label.as_str() {
      "entries" => "entry-config",
      "verification" => "verification-config",
      _ => "snapshot-config",
    };
    changes.push(SemanticChange {
      category: category.to_owned(),
      path: node.label.clone(),
      definition: None,
      before_revision: Some(before_revision.clone()),
      after_revision: Some(after_revision.clone()),
      semantic_review_required: true,
      schema_direction: None,
      widened_slots: vec![],
      narrowed_slots: vec![],
    });
  }

  if let Some(files) = root.children.iter().find(|child| child.label == "files") {
    for namespace_node in &files.children {
      if namespace_node.status == DiffStatus::Unchanged {
        continue;
      }
      let namespace = namespace_node.label.as_str();
      if changed_child(namespace_node, "ns").is_some() {
        changes.push(SemanticChange {
          category: "namespace-config".to_owned(),
          path: format!("files/{namespace}/ns"),
          definition: None,
          before_revision: Some(before_revision.clone()),
          after_revision: Some(after_revision.clone()),
          semantic_review_required: true,
          schema_direction: None,
          widened_slots: vec![],
          narrowed_slots: vec![],
        });
      }

      let Some(definitions) = namespace_node.children.iter().find(|child| child.label == "defs") else {
        continue;
      };
      for definition_node in &definitions.children {
        if definition_node.status == DiffStatus::Unchanged {
          continue;
        }
        let definition = format!("{namespace}/{}", definition_node.label);
        let old_entry = old.files.get(namespace).and_then(|file| file.defs.get(&definition_node.label));
        let new_entry = new.files.get(namespace).and_then(|file| file.defs.get(&definition_node.label));
        let old_revision = definition_revision(old_entry)?;
        let new_revision = definition_revision(new_entry)?;

        if definition_node.status != DiffStatus::Modified {
          changes.push(SemanticChange {
            category: "definition-lifecycle".to_owned(),
            path: format!("files/{namespace}/defs/{}", definition_node.label),
            definition: Some(definition),
            before_revision: old_revision,
            after_revision: new_revision,
            semantic_review_required: true,
            schema_direction: None,
            widened_slots: vec![],
            narrowed_slots: vec![],
          });
          continue;
        }

        for field in &definition_node.children {
          if field.status == DiffStatus::Unchanged {
            continue;
          }
          let (category, review_required) = match field.label.as_str() {
            "schema" => ("schema-signature", true),
            "code" | "examples" | "tests" => ("executable-expression", true),
            "ffi" => ("runtime-boundary", true),
            "doc" => ("documentation", false),
            "tags" => ("definition-metadata", true),
            _ => ("unclassified", true),
          };
          let schema_change = match (field.label.as_str(), old_entry, new_entry) {
            ("schema", Some(old_entry), Some(new_entry)) => Some(compare_schema(&old_entry.schema, &new_entry.schema)),
            _ => None,
          };
          let (schema_direction, widened_slots, narrowed_slots) = match schema_change {
            Some(change) => (Some(change.direction().to_owned()), change.widened, change.narrowed),
            None => (None, vec![], vec![]),
          };
          changes.push(SemanticChange {
            category: category.to_owned(),
            path: format!("files/{namespace}/defs/{}/{}", definition_node.label, field.label),
            definition: Some(definition.clone()),
            before_revision: old_revision.clone(),
            after_revision: new_revision.clone(),
            semantic_review_required: review_required,
            schema_direction,
            widened_slots,
            narrowed_slots,
          });
        }
      }
    }
  }

  let semantic_review_required = changes.iter().any(|change| change.semantic_review_required);
  let classification = if changes.is_empty() {
    if old_content == new_content {
      "unchanged"
    } else {
      "canonical-format-only"
    }
  } else if semantic_review_required {
    "semantic-change"
  } else {
    "metadata-only"
  };
  let categories = changes
    .iter()
    .map(|change| change.category.clone())
    .collect::<BTreeSet<_>>()
    .into_iter()
    .collect();

  let schema_widening = changes
    .iter()
    .filter(|change| !change.widened_slots.is_empty())
    .filter_map(|change| change.definition.clone())
    .collect();

  Ok(ProgramDiffEvidence {
    classification: classification.to_owned(),
    semantic_review_required,
    before_revision,
    after_revision,
    categories,
    schema_widening,
    changes,
    stats: stats.clone(),
  })
}

/// Direction of one schema change, judged slot by slot with directional proof.
#[derive(Debug, Default, PartialEq, Eq)]
struct SchemaChange {
  widened: Vec<String>,
  narrowed: Vec<String>,
}

impl SchemaChange {
  fn direction(&self) -> &'static str {
    match (self.widened.is_empty(), self.narrowed.is_empty()) {
      (false, true) => "widened",
      (true, false) => "narrowed",
      (false, false) => "mixed",
      (true, true) => "changed",
    }
  }

  fn compare_slot(&mut self, slot: String, old: &CalcitTypeAnnotation, new: &CalcitTypeAnnotation) {
    // Widening: every old value is still accepted, but the new type admits more.
    match (old.is_proven_for(new), new.is_proven_for(old)) {
      (true, false) => self.widened.push(slot),
      (false, true) => self.narrowed.push(slot),
      _ => {}
    }
  }
}

fn compare_schema(old: &Arc<CalcitTypeAnnotation>, new: &Arc<CalcitTypeAnnotation>) -> SchemaChange {
  let mut change = SchemaChange::default();
  match (old.as_ref(), new.as_ref()) {
    (CalcitTypeAnnotation::Fn(old_fn), CalcitTypeAnnotation::Fn(new_fn)) => {
      // Slots are compared by declared precision, not by function subtyping:
      // a parameter relaxed to Dynamic is the loss this report looks for.
      if old_fn.arg_types.len() == new_fn.arg_types.len() {
        for (index, (old_arg, new_arg)) in old_fn.arg_types.iter().zip(&new_fn.arg_types).enumerate() {
          change.compare_slot(format!("args.{index}"), old_arg, new_arg);
        }
      }
      if let (Some(old_rest), Some(new_rest)) = (&old_fn.rest_type, &new_fn.rest_type) {
        change.compare_slot("rest".to_owned(), old_rest, new_rest);
      }
      change.compare_slot("return".to_owned(), &old_fn.return_type, &new_fn.return_type);
    }
    _ => change.compare_slot("schema".to_owned(), old, new),
  }
  change
}

pub fn format_program_diff(result: &ProgramDiffResult) -> String {
  let mut output = String::new();
  output.push_str("# Program Diff\n\n");
  output.push_str(&format!("- ref: {}\n", result.git_ref));
  output.push_str(&format!("- file: {}\n", result.file_path));
  output.push_str(&format!("- classification: {}\n", result.evidence.classification));
  output.push_str(&format!(
    "- semantic review required: {}\n",
    result.evidence.semantic_review_required
  ));
  output.push_str(&format!("- before revision: {}\n", result.evidence.before_revision));
  output.push_str(&format!("- after revision: {}\n", result.evidence.after_revision));
  output.push_str(&format!(
    "- categories: {}\n",
    if result.evidence.categories.is_empty() {
      "(none)".to_owned()
    } else {
      result.evidence.categories.join(", ")
    }
  ));
  if !result.evidence.schema_widening.is_empty() {
    output.push_str(&format!("- schema widening: {}\n", result.evidence.schema_widening.join(", ")));
  }
  output.push_str(&format!(
    "- changes: ~{} +{} -{} ={}\n\n",
    result.stats.modified, result.stats.added, result.stats.removed, result.stats.unchanged
  ));
  output.push_str("## Tree Diff\n\n");
  format_tree_node(&result.root, &mut output, "", true, true, true);
  output
}

pub fn analyze_cirru_edit_advice(old: &Cirru, new: &Cirru) -> Option<CirruEditAdvice> {
  if count_cirru_nodes(old).max(count_cirru_nodes(new)) < MIN_EDIT_ADVICE_NODES {
    return None;
  }

  if old == new {
    return Some(CirruEditAdvice {
      similarity: 1.0,
      stats: ProgramDiffStats::default(),
      strategy: CirruEditStrategy::Identical,
    });
  }

  let similarity = cirru_similarity(old, new);
  if similarity < 0.58 {
    return None;
  }

  let stats = collect_cirru_change_stats(old, new);
  let total_changed = stats.added + stats.removed + stats.modified;
  if total_changed == 0 {
    return Some(CirruEditAdvice {
      similarity,
      stats,
      strategy: CirruEditStrategy::Identical,
    });
  }

  let added_ratio = stats.added as f64 / total_changed as f64;
  let removed_ratio = stats.removed as f64 / total_changed as f64;
  let modified_ratio = stats.modified as f64 / total_changed as f64;
  let has_mixed_add_remove = stats.added > 0 && stats.removed > 0;
  let mixed_change_floor = stats.added.min(stats.removed);

  let strategy = if has_mixed_add_remove && mixed_change_floor >= 3 {
    CirruEditStrategy::Rewrite
  } else if modified_ratio >= 0.58 && added_ratio <= 0.22 && removed_ratio <= 0.22 {
    CirruEditStrategy::Replace
  } else if added_ratio >= 0.55 && removed_ratio <= 0.10 {
    CirruEditStrategy::Insert
  } else if removed_ratio >= 0.55 && added_ratio <= 0.10 {
    CirruEditStrategy::Delete
  } else {
    CirruEditStrategy::Rewrite
  };

  Some(CirruEditAdvice {
    similarity,
    stats,
    strategy,
  })
}

fn collect_cirru_change_stats(old: &Cirru, new: &Cirru) -> ProgramDiffStats {
  let mut stats = ProgramDiffStats::default();
  tally_cirru_changes(old, new, &mut stats);
  stats
}

fn tally_cirru_changes(old: &Cirru, new: &Cirru, stats: &mut ProgramDiffStats) {
  if old == new {
    stats.unchanged += count_cirru_nodes(new);
    return;
  }

  match (old, new) {
    (Cirru::Leaf(_), Cirru::Leaf(_)) => {
      stats.modified += 1;
    }
    (Cirru::List(old_items), Cirru::List(new_items)) => {
      let edits = align_sequence(old_items, new_items);
      for edit in edits {
        match edit {
          SeqEdit::Match(i, j) => tally_cirru_changes(&old_items[i], &new_items[j], stats),
          SeqEdit::Replace(i, j) => match (&old_items[i], &new_items[j]) {
            (Cirru::Leaf(_), Cirru::Leaf(_)) => {
              stats.modified += 1;
            }
            (Cirru::List(_), Cirru::List(_)) if cirru_similarity(&old_items[i], &new_items[j]) >= 0.58 => {
              tally_cirru_changes(&old_items[i], &new_items[j], stats);
            }
            _ => {
              stats.removed += count_cirru_nodes(&old_items[i]);
              stats.added += count_cirru_nodes(&new_items[j]);
            }
          },
          SeqEdit::Remove(i) => {
            stats.removed += count_cirru_nodes(&old_items[i]);
          }
          SeqEdit::Insert(j) => {
            stats.added += count_cirru_nodes(&new_items[j]);
          }
        }
      }
    }
    _ => {
      stats.removed += count_cirru_nodes(old);
      stats.added += count_cirru_nodes(new);
    }
  }
}

fn count_cirru_nodes(node: &Cirru) -> usize {
  match node {
    Cirru::Leaf(_) => 1,
    Cirru::List(items) => 1 + items.iter().map(count_cirru_nodes).sum::<usize>(),
  }
}

pub(crate) fn resolve_input_path(cwd: &Path, input_path: &str) -> Result<PathBuf, String> {
  let input = Path::new(input_path);
  let full_path = if input.is_absolute() {
    input.to_path_buf()
  } else {
    cwd.join(input)
  };
  calcit_core::validate_snapshot_path(&full_path)?;
  full_path
    .canonicalize()
    .map_err(|e| format!("Failed to resolve input path '{}': {e}", full_path.display()))
}

pub(crate) fn git_root(cwd: &Path) -> Result<PathBuf, String> {
  let output = Command::new("git")
    .current_dir(cwd)
    .args(["rev-parse", "--show-toplevel"])
    .output()
    .map_err(|e| format!("Failed to run git rev-parse: {e}"))?;

  if !output.status.success() {
    let stderr = String::from_utf8_lossy(&output.stderr);
    return Err(format!("Failed to locate git repository root: {}", stderr.trim()));
  }

  let stdout = String::from_utf8(output.stdout).map_err(|e| format!("Failed to decode git output: {e}"))?;
  Ok(PathBuf::from(stdout.trim()))
}

pub(crate) fn repo_relative_path(input_abs: &Path, repo_root: &Path) -> Result<PathBuf, String> {
  input_abs.strip_prefix(repo_root).map(|path| path.to_path_buf()).map_err(|_| {
    format!(
      "Input file '{}' is not inside git repository '{}'",
      input_abs.display(),
      repo_root.display()
    )
  })
}

pub(crate) fn git_show_file(repo_root: &Path, git_ref: &str, repo_rel_path: &Path) -> Result<String, String> {
  let git_path = repo_rel_path.to_string_lossy().replace('\\', "/");
  let object = format!("{git_ref}:{git_path}");
  let output = Command::new("git")
    .current_dir(repo_root)
    .args(["show", &object])
    .output()
    .map_err(|e| format!("Failed to run git show for '{object}': {e}"))?;

  if !output.status.success() {
    let stderr = String::from_utf8_lossy(&output.stderr);
    return Err(format!("Failed to load '{git_path}' from ref '{git_ref}': {}", stderr.trim()));
  }

  String::from_utf8(output.stdout).map_err(|e| format!("Failed to decode git show output: {e}"))
}

pub(crate) fn parse_snapshot(content: &str, error_label: &str, snapshot_path: &str) -> Result<Snapshot, String> {
  let mut content = content.to_string();
  strip_shebang(&mut content);
  let parsed: Edn = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse '{error_label}' as Cirru EDN: {e}"))?;
  load_snapshot_data(&parsed, snapshot_path).map_err(|e| format!("Failed to load snapshot '{error_label}': {e}"))
}

/// Parse a read-only historical Snapshot (a Git revision). Retired type storage is
/// normalized in memory the way `calcit edit format` would write it; the working tree
/// keeps the strict loader because users can format it themselves.
pub(crate) fn parse_historical_snapshot(content: &str, error_label: &str, snapshot_path: &str) -> Result<Snapshot, String> {
  let mut content = content.to_string();
  strip_shebang(&mut content);
  let parsed: Edn = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse '{error_label}' as Cirru EDN: {e}"))?;
  let (snapshot, normalized) =
    load_historical_snapshot_data(&parsed, snapshot_path).map_err(|e| format!("Failed to load snapshot '{error_label}': {e}"))?;
  if normalized {
    eprintln!(
      "note: '{error_label}' uses retired Snapshot storage; compared its `edit format` normalization in memory (history is unchanged)"
    );
  }
  Ok(snapshot)
}

fn diff_snapshot(old: &Snapshot, new: &Snapshot) -> DiffNode {
  let Snapshot {
    package: old_package,
    about: old_about,
    version: old_version,
    entries: old_entries,
    verification: old_verification,
    files: old_files,
    ..
  } = old;
  let Snapshot {
    package: new_package,
    about: new_about,
    version: new_version,
    entries: new_entries,
    verification: new_verification,
    files: new_files,
    ..
  } = new;

  let children = vec![
    diff_string("package", Some(old_package.as_str()), Some(new_package.as_str())),
    diff_optional_string("about", old_about.as_deref(), new_about.as_deref()),
    diff_string("version", Some(old_version.as_str()), Some(new_version.as_str())),
    diff_entries("entries", old_entries, new_entries),
    diff_verification("verification", old_verification, new_verification),
    diff_files("files", old_files, new_files),
  ];

  DiffNode::new("program", aggregate_status(&children)).with_children(children)
}

fn diff_verification(label: &str, old: &VerificationConfig, new: &VerificationConfig) -> DiffNode {
  let profile_strings = |config: &VerificationConfig| {
    config
      .profiles
      .iter()
      .map(|(name, profile)| {
        let checks = profile.checks.iter().map(|check| check.as_str()).collect::<Vec<_>>().join(",");
        (
          name.clone(),
          format!(
            "entries=[{}];checks=[{}];on-failure={}",
            profile.entries.join(","),
            checks,
            profile.on_failure.as_str()
          ),
        )
      })
      .collect::<HashMap<_, _>>()
  };
  let old_profiles = profile_strings(old);
  let new_profiles = profile_strings(new);
  let old_schema_version = old.schema_version.to_string();
  let new_schema_version = new.schema_version.to_string();
  let children = vec![
    diff_string("schema-version", Some(&old_schema_version), Some(&new_schema_version)),
    diff_string_map("host-requirements", &old.host_requirements, &new.host_requirements),
    diff_string_list("external-gates", &old.external_gates, &new.external_gates),
    diff_string_map("profiles", &old_profiles, &new_profiles),
  ];
  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_entry(label: &str, old: Option<&SnapshotEntry>, new: Option<&SnapshotEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let SnapshotEntry {
        mode: old_mode,
        init_fn: old_init_fn,
        reload_fn: old_reload_fn,
        description: old_description,
        modules: old_modules,
        type_slots: old_type_slots,
        feature_policy: old_feature_policy,
        target: old_target,
      } = old;
      let SnapshotEntry {
        mode: new_mode,
        init_fn: new_init_fn,
        reload_fn: new_reload_fn,
        description: new_description,
        modules: new_modules,
        type_slots: new_type_slots,
        feature_policy: new_feature_policy,
        target: new_target,
      } = new;

      let old_feature_policy = feature_policy_strings(old_feature_policy);
      let new_feature_policy = feature_policy_strings(new_feature_policy);

      let children = vec![
        diff_string("mode", Some(old_mode.as_str()), Some(new_mode.as_str())),
        diff_string("init-fn", Some(old_init_fn.as_str()), Some(new_init_fn.as_str())),
        diff_string("reload-fn", Some(old_reload_fn.as_str()), Some(new_reload_fn.as_str())),
        diff_string("description", Some(old_description.as_str()), Some(new_description.as_str())),
        diff_string_list("modules", old_modules, new_modules),
        diff_string_map("type-slots", old_type_slots, new_type_slots),
        diff_string_map("feature-policy", &old_feature_policy, &new_feature_policy),
        diff_string(
          "target",
          old_target.map(|value| value.as_str()),
          new_target.map(|value| value.as_str()),
        ),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_entry_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_entry_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_entries(label: &str, old: &HashMap<String, SnapshotEntry>, new: &HashMap<String, SnapshotEntry>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_entry(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_files(label: &str, old: &HashMap<String, FileInSnapShot>, new: &HashMap<String, FileInSnapShot>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_file(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_file(label: &str, old: Option<&FileInSnapShot>, new: Option<&FileInSnapShot>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_ns_entry("ns", Some(&old.ns), Some(&new.ns)),
        diff_defs("defs", &old.defs, &new.defs),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_file_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_file_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_ns_entry(label: &str, old: Option<&NsEntry>, new: Option<&NsEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_string("doc", Some(old.doc.as_str()), Some(new.doc.as_str())),
        diff_cirru("code", Some(&old.code), Some(&new.code), "0"),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_ns_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_ns_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_defs(label: &str, old: &HashMap<String, CodeEntry>, new: &HashMap<String, CodeEntry>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| diff_code_entry(&key, old.get(&key), new.get(&key)))
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

pub(crate) fn diff_code_entry(label: &str, old: Option<&CodeEntry>, new: Option<&CodeEntry>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) => {
      let children = vec![
        diff_string("doc", Some(old.doc.as_str()), Some(new.doc.as_str())),
        diff_schema("schema", &old.schema, &new.schema),
        diff_tag_set("tags", &old.tags, &new.tags),
        diff_optional_edn("ffi", old.ffi.as_ref(), new.ffi.as_ref()),
        diff_cirru_list("examples", &old.examples, &new.examples),
        diff_tests("tests", &old.tests, &new.tests),
        diff_cirru("code", Some(&old.code), Some(&new.code), "0"),
      ];
      DiffNode::new(label, aggregate_status(&children)).with_children(children)
    }
    (None, Some(value)) => build_code_entry_tree(label, value, DiffStatus::Added),
    (Some(value), None) => build_code_entry_tree(label, value, DiffStatus::Removed),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

/// Match Snapshot schema serialization, including omission versus explicit Dynamic.
fn persisted_schema(schema: &Arc<CalcitTypeAnnotation>) -> Option<Edn> {
  (!calcit_core::snapshot::schema_annotation_is_missing(schema))
    .then(|| calcit_core::snapshot::schema_annotation_to_edn(schema.as_ref()))
}

/// Source spelling of a schema for review output: the compact payload that
/// Snapshot files write after `quote $` (e.g. `Fn String (-> String)`), or the
/// canonical EDN when no compact spelling round-trips.
fn schema_display(schema: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  if calcit_core::snapshot::schema_annotation_is_missing(schema) {
    return None;
  }
  Some(match calcit_core::snapshot::schema_annotation_to_storage_edn(schema.as_ref()) {
    Edn::Quote(compact) => calcit_core::snapshot::render_cirru_inline(&compact),
    other => other.to_string(),
  })
}

/// Compare schemas by their persisted EDN; display them in source spelling.
fn diff_schema(label: &str, old: &Arc<CalcitTypeAnnotation>, new: &Arc<CalcitTypeAnnotation>) -> DiffNode {
  let status = match (persisted_schema(old), persisted_schema(new)) {
    (Some(a), Some(b)) if a == b => DiffStatus::Unchanged,
    (Some(_), Some(_)) => DiffStatus::Modified,
    (None, Some(_)) => DiffStatus::Added,
    (Some(_), None) => DiffStatus::Removed,
    (None, None) => return DiffNode::new(label, DiffStatus::Unchanged),
  };
  let (old_text, new_text) = (schema_display(old), schema_display(new));
  let node = DiffNode::new(label, status);
  match status {
    DiffStatus::Modified => node.with_detail(format!(
      "{:?} -> {:?}",
      old_text.unwrap_or_default().replace('\n', "⏎"),
      new_text.unwrap_or_default().replace('\n', "⏎")
    )),
    DiffStatus::Removed => node.with_detail(render_text(&old_text.unwrap_or_default())),
    _ => node.with_detail(render_text(&new_text.unwrap_or_default())),
  }
}

/// Compare persisted metadata structurally; display text is only for review.
fn diff_optional_edn(label: &str, old: Option<&Edn>, new: Option<&Edn>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => DiffNode::new(label, DiffStatus::Unchanged).with_detail(render_text(&old.to_string())),
    (Some(old), Some(new)) => DiffNode::new(label, DiffStatus::Modified).with_detail(format!(
      "{:?} -> {:?}",
      old.to_string().replace('\n', "⏎"),
      new.to_string().replace('\n', "⏎")
    )),
    (None, Some(new)) => DiffNode::new(label, DiffStatus::Added).with_detail(render_text(&new.to_string())),
    (Some(old), None) => DiffNode::new(label, DiffStatus::Removed).with_detail(render_text(&old.to_string())),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_tests(label: &str, old: &[calcit_core::snapshot::TestEntry], new: &[calcit_core::snapshot::TestEntry]) -> DiffNode {
  let mut names = BTreeSet::new();
  names.extend(old.iter().map(|test| test.name.as_str()));
  names.extend(new.iter().map(|test| test.name.as_str()));
  let children = names
    .into_iter()
    .map(|name| {
      let old_test = old.iter().find(|test| test.name == name);
      let new_test = new.iter().find(|test| test.name == name);
      match (old_test, new_test) {
        (Some(old_test), Some(new_test)) => {
          let mut children = vec![
            diff_tag_set("tags", &old_test.tags, &new_test.tags),
            diff_cirru("code", Some(&old_test.code), Some(&new_test.code), name),
          ];
          if old_test.expect_trap.is_some() || new_test.expect_trap.is_some() {
            children.push(diff_optional_string(
              "expect-trap",
              old_test.expect_trap.as_deref(),
              new_test.expect_trap.as_deref(),
            ));
          }
          DiffNode::new(name, aggregate_status(&children)).with_children(children)
        }
        (None, Some(test)) => build_test_entry_tree(test, DiffStatus::Added),
        (Some(test), None) => build_test_entry_tree(test, DiffStatus::Removed),
        (None, None) => unreachable!(),
      }
    })
    .collect::<Vec<_>>();
  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_string(label: &str, old: Option<&str>, new: Option<&str>) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => DiffNode::new(label, DiffStatus::Unchanged).with_detail(render_text(old)),
    (Some(old), Some(new)) => {
      DiffNode::new(label, DiffStatus::Modified).with_detail(format!("{} -> {}", render_text(old), render_text(new)))
    }
    (None, Some(new)) => DiffNode::new(label, DiffStatus::Added).with_detail(render_text(new)),
    (Some(old), None) => DiffNode::new(label, DiffStatus::Removed).with_detail(render_text(old)),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn diff_optional_string(label: &str, old: Option<&str>, new: Option<&str>) -> DiffNode {
  diff_string(label, old, new)
}

fn diff_tag_set(
  label: &str,
  old: &std::collections::HashSet<cirru_edn::EdnTag>,
  new: &std::collections::HashSet<cirru_edn::EdnTag>,
) -> DiffNode {
  let mut old_tags: Vec<String> = old.iter().map(|tag| tag.ref_str().to_string()).collect();
  let mut new_tags: Vec<String> = new.iter().map(|tag| tag.ref_str().to_string()).collect();
  old_tags.sort();
  new_tags.sort();
  diff_string_list(label, &old_tags, &new_tags)
}

fn diff_string_list(label: &str, old: &[String], new: &[String]) -> DiffNode {
  let edits = align_sequence(old, new);
  let mut children = Vec::with_capacity(edits.len());

  for edit in edits {
    match edit {
      SeqEdit::Match(i, _) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Unchanged).with_detail(render_text(&old[i])));
      }
      SeqEdit::Replace(i, j) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Modified).with_detail(format!(
          "{} -> {}",
          render_text(&old[i]),
          render_text(&new[j])
        )));
      }
      SeqEdit::Remove(i) => {
        children.push(DiffNode::new(format!("[{i}]"), DiffStatus::Removed).with_detail(render_text(&old[i])));
      }
      SeqEdit::Insert(j) => {
        children.push(DiffNode::new(format!("[{j}]"), DiffStatus::Added).with_detail(render_text(&new[j])));
      }
    }
  }

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_string_map(label: &str, old: &HashMap<String, String>, new: &HashMap<String, String>) -> DiffNode {
  let mut keys = BTreeSet::new();
  keys.extend(old.keys().cloned());
  keys.extend(new.keys().cloned());

  let children = keys
    .into_iter()
    .map(|key| {
      diff_string(
        &format!(":{key}"),
        old.get(&key).map(String::as_str),
        new.get(&key).map(String::as_str),
      )
    })
    .collect::<Vec<_>>();

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_cirru_list(label: &str, old: &[Cirru], new: &[Cirru]) -> DiffNode {
  let edits = align_sequence(old, new);
  let mut children = Vec::with_capacity(edits.len());

  for edit in edits {
    match edit {
      SeqEdit::Match(i, _) => children.push(diff_cirru(&format!("[{i}]"), Some(&old[i]), Some(&old[i]), &i.to_string())),
      SeqEdit::Replace(i, j) => children.push(diff_cirru(&format!("[{i}]"), Some(&old[i]), Some(&new[j]), &i.to_string())),
      SeqEdit::Remove(i) => children.push(build_cirru_tree(&format!("[{i}]"), &old[i], DiffStatus::Removed, &i.to_string())),
      SeqEdit::Insert(j) => children.push(build_cirru_tree(&format!("[{j}]"), &new[j], DiffStatus::Added, &j.to_string())),
    }
  }

  DiffNode::new(label, aggregate_status(&children)).with_children(children)
}

fn diff_cirru(label: &str, old: Option<&Cirru>, new: Option<&Cirru>, coord: &str) -> DiffNode {
  match (old, new) {
    (Some(old), Some(new)) if old == new => build_cirru_tree(label, new, DiffStatus::Unchanged, coord),
    (Some(old_node), Some(new_node)) => {
      DiffNode::new(label, DiffStatus::Modified).with_body(render_cirru_diff(old_node, new_node, coord, 0, true))
    }
    (None, Some(value)) => build_cirru_tree(label, value, DiffStatus::Added, coord),
    (Some(value), None) => build_cirru_tree(label, value, DiffStatus::Removed, coord),
    (None, None) => DiffNode::new(label, DiffStatus::Unchanged),
  }
}

fn build_entry_tree(label: &str, value: &SnapshotEntry, status: DiffStatus) -> DiffNode {
  let SnapshotEntry {
    mode,
    init_fn,
    reload_fn,
    description,
    modules,
    type_slots,
    feature_policy,
    target,
  } = value;

  let feature_policy = feature_policy_strings(feature_policy);

  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("mode", status).with_detail(render_text(mode.as_str())),
    DiffNode::new("init-fn", status).with_detail(render_text(init_fn)),
    DiffNode::new("reload-fn", status).with_detail(render_text(reload_fn)),
    DiffNode::new("description", status).with_detail(render_text(description)),
    build_string_list_tree("modules", modules, status),
    DiffNode::new("target", status).with_detail(render_text(target.map(|value| value.as_str()).unwrap_or(""))),
    build_string_map_tree("type-slots", type_slots, status),
    build_string_map_tree("feature-policy", &feature_policy, status),
  ])
}

fn feature_policy_strings(policies: &HashMap<String, calcit_core::snapshot::FeaturePolicy>) -> HashMap<String, String> {
  policies
    .iter()
    .map(|(feature, policy)| (feature.clone(), policy.as_str().to_owned()))
    .collect()
}

fn build_string_list_tree(label: &str, items: &[String], status: DiffStatus) -> DiffNode {
  let children = items
    .iter()
    .enumerate()
    .map(|(idx, item)| DiffNode::new(format!("[{idx}]"), status).with_detail(render_text(item)))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_string_map_tree(label: &str, values: &HashMap<String, String>, status: DiffStatus) -> DiffNode {
  let mut keys = values.keys().collect::<Vec<_>>();
  keys.sort();
  let children = keys
    .into_iter()
    .map(|key| DiffNode::new(format!(":{key}"), status).with_detail(render_text(&values[key])))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_file_tree(label: &str, value: &FileInSnapShot, status: DiffStatus) -> DiffNode {
  DiffNode::new(label, status).with_children(vec![
    build_ns_tree("ns", &value.ns, status),
    build_defs_tree("defs", &value.defs, status),
  ])
}

fn build_defs_tree(label: &str, defs: &HashMap<String, CodeEntry>, status: DiffStatus) -> DiffNode {
  let mut keys = defs.keys().cloned().collect::<Vec<_>>();
  keys.sort();
  let children = keys
    .into_iter()
    .map(|key| build_code_entry_tree(&key, defs.get(&key).expect("definition exists"), status))
    .collect::<Vec<_>>();
  DiffNode::new(label, status).with_children(children)
}

fn build_ns_tree(label: &str, value: &NsEntry, status: DiffStatus) -> DiffNode {
  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("doc", status).with_detail(render_text(&value.doc)),
    build_cirru_tree("code", &value.code, status, "0"),
  ])
}

fn build_code_entry_tree(label: &str, value: &CodeEntry, status: DiffStatus) -> DiffNode {
  let examples = value
    .examples
    .iter()
    .enumerate()
    .map(|(idx, node)| build_cirru_tree(&format!("[{idx}]"), node, status, &idx.to_string()))
    .collect::<Vec<_>>();

  let mut tags: Vec<String> = value.tags.iter().map(|tag| tag.ref_str().to_string()).collect();
  tags.sort();

  DiffNode::new(label, status).with_children(vec![
    DiffNode::new("doc", status).with_detail(render_text(&value.doc)),
    DiffNode::new("schema", status)
      .with_detail(schema_display(&value.schema).map_or_else(|| "(none)".to_owned(), |text| render_text(&text))),
    build_string_list_tree("tags", &tags, status),
    DiffNode::new("ffi", status).with_detail(value.ffi.as_ref().map_or_else(|| "(none)".to_owned(), ToString::to_string)),
    DiffNode::new("examples", status).with_children(examples),
    DiffNode::new("tests", status).with_children(value.tests.iter().map(|test| build_test_entry_tree(test, status)).collect()),
    build_cirru_tree("code", &value.code, status, "0"),
  ])
}

fn build_test_entry_tree(test: &calcit_core::snapshot::TestEntry, status: DiffStatus) -> DiffNode {
  let mut tags = test.tags.iter().map(|tag| tag.ref_str().to_owned()).collect::<Vec<_>>();
  tags.sort();
  let mut children = vec![
    build_string_list_tree("tags", &tags, status),
    build_cirru_tree("code", &test.code, status, &test.name),
  ];
  if let Some(expect_trap) = &test.expect_trap {
    let detail = if expect_trap.is_empty() {
      "true".to_owned()
    } else {
      render_text(expect_trap)
    };
    children.push(DiffNode::new("expect-trap", status).with_detail(detail));
  }
  DiffNode::new(&test.name, status).with_children(children)
}

fn build_cirru_tree(label: &str, node: &Cirru, status: DiffStatus, coord: &str) -> DiffNode {
  match (status, node) {
    (DiffStatus::Added, _) => DiffNode::new(label, status)
      .with_detail(format_cirru_preview(node))
      .with_body(render_change_block("NEW", coord, node, 0)),
    (DiffStatus::Removed, _) => DiffNode::new(label, status)
      .with_detail(format_cirru_preview(node))
      .with_body(render_change_block("OLD", coord, node, 0)),
    (_, Cirru::Leaf(text)) => DiffNode::new(label, status).with_detail(format!(", {}", render_cirru_leaf_value(text))),
    (_, Cirru::List(_)) => DiffNode::new(label, status).with_detail(format_cirru_preview(node)),
  }
}

fn render_text(text: &str) -> String {
  let escaped = text.replace('\n', "⏎");
  let shortened = if escaped.chars().count() > 72 {
    let head = escaped.chars().take(69).collect::<String>();
    format!("{head}...")
  } else {
    escaped
  };
  format!("{shortened:?}")
}

fn render_cirru_leaf_value(text: &str) -> String {
  truncate_preview(&cirru_parser::generate_leaf(text), 72)
}

fn cirru_list_summary(items: &[Cirru]) -> String {
  let head = list_head(items).unwrap_or_else(|| "list".to_string());
  format!("list {head} ({} item(s))", items.len())
}

fn list_head(items: &[Cirru]) -> Option<String> {
  items.first().map(|node| match node.as_leaf_str() {
    Some(text) => render_cirru_leaf_value(text),
    None => "<list>".to_string(),
  })
}

fn format_cirru_preview(node: &Cirru) -> String {
  if let Some(text) = node.as_leaf_str() {
    format!(", {}", render_cirru_leaf_value(text))
  } else if let Cirru::List(items) = node {
    format_cirru_list_preview(items)
  } else {
    unreachable!()
  }
}

fn format_cirru_list_preview(items: &[Cirru]) -> String {
  cirru_parser::format_expr_one_liner(&Cirru::List(items.to_vec()))
    .map(|text| truncate_preview(&text, 96))
    .unwrap_or_else(|_| cirru_list_summary(items))
}

fn format_cirru_block(node: &Cirru) -> String {
  cirru_parser::format(std::slice::from_ref(node), cirru_parser::CirruWriterOptions { use_inline: false })
    .map(|text| text.trim().to_string())
    .unwrap_or_else(|_| format_cirru_preview(node))
}

fn render_cirru_diff(old: &Cirru, new: &Cirru, coord: &str, depth: usize, starts_expression: bool) -> String {
  if old == new {
    return render_context_node(new, depth, 3, starts_expression).join("\n");
  }

  match (old, new) {
    (Cirru::Leaf(_), Cirru::Leaf(_)) => {
      let mut lines = vec![];
      lines.extend(render_change_lines(
        "OLD",
        coord,
        &format_cirru_block_for_role(old, starts_expression),
        DiffStatus::Removed,
        depth,
      ));
      lines.extend(render_change_lines(
        "NEW",
        coord,
        &format_cirru_block_for_role(new, starts_expression),
        DiffStatus::Added,
        depth,
      ));
      lines.join("\n")
    }
    (Cirru::List(old_items), Cirru::List(new_items)) => {
      let edits = align_sequence(old_items, new_items);
      if should_show_as_whole_cirru_change(old_items, new_items, &edits) {
        let mut lines = vec![];
        lines.extend(render_change_lines(
          "OLD",
          coord,
          &format_cirru_block(old),
          DiffStatus::Removed,
          depth,
        ));
        lines.extend(render_change_lines(
          "NEW",
          coord,
          &format_cirru_block(new),
          DiffStatus::Added,
          depth,
        ));
        return lines.join("\n");
      }

      let mut lines = vec![];
      let mut cursor = 0usize;

      while cursor < edits.len() {
        match edits[cursor] {
          SeqEdit::Match(start_old, _) => {
            let mut run_len = 1usize;
            cursor += 1;
            while cursor < edits.len() {
              match edits[cursor] {
                SeqEdit::Match(next_old, _) if next_old == start_old + run_len => {
                  run_len += 1;
                  cursor += 1;
                }
                _ => break,
              }
            }

            let shown = run_len.min(6);
            lines.extend(render_context_children(
              &old_items[start_old..start_old + shown],
              start_old,
              depth + 1,
              2,
            ));
            if run_len > shown {
              lines.push(indent(depth + 1, &"...".dimmed().to_string()));
            }
          }
          SeqEdit::Replace(i, j) => {
            let old_child = &old_items[i];
            let new_child = &new_items[j];
            let child_starts_expression = child_starts_expression(i, old_child) || child_starts_expression(j, new_child);
            let child_depth = nested_child_depth(depth, child_starts_expression);
            lines.push(render_cirru_diff(
              old_child,
              new_child,
              &join_coord(coord, i),
              child_depth,
              child_starts_expression,
            ));
            cursor += 1;
          }
          SeqEdit::Remove(i) => {
            let child = &old_items[i];
            let child_starts_expression = child_starts_expression(i, child);
            lines.extend(render_change_lines(
              "OLD",
              &join_coord(coord, i),
              &format_cirru_block_for_role(child, child_starts_expression),
              DiffStatus::Removed,
              nested_child_depth(depth, child_starts_expression),
            ));
            cursor += 1;
          }
          SeqEdit::Insert(j) => {
            let child = &new_items[j];
            let child_starts_expression = child_starts_expression(j, child);
            lines.extend(render_change_lines(
              "NEW",
              &join_coord(coord, j),
              &format_cirru_block_for_role(child, child_starts_expression),
              DiffStatus::Added,
              nested_child_depth(depth, child_starts_expression),
            ));
            cursor += 1;
          }
        }
      }

      lines.join("\n")
    }
    _ => {
      let mut lines = vec![];
      lines.extend(render_change_lines(
        "OLD",
        coord,
        &format_cirru_block_for_role(old, starts_expression),
        DiffStatus::Removed,
        depth,
      ));
      lines.extend(render_change_lines(
        "NEW",
        coord,
        &format_cirru_block_for_role(new, starts_expression),
        DiffStatus::Added,
        depth,
      ));
      lines.join("\n")
    }
  }
}

fn render_change_block(kind: &str, coord: &str, node: &Cirru, depth: usize) -> String {
  render_change_lines(
    kind,
    coord,
    &format_cirru_block(node),
    if kind == "OLD" { DiffStatus::Removed } else { DiffStatus::Added },
    depth,
  )
  .join("\n")
}

fn render_change_lines(kind: &str, coord: &str, body: &str, status: DiffStatus, depth: usize) -> Vec<String> {
  let mut lines = vec![indent(depth, &status.paint(format!("{kind}@{coord}")))];
  for line in body.lines() {
    lines.push(indent(depth + 1, &status.paint(line.to_string())));
  }
  lines
}

fn render_context_node(node: &Cirru, depth: usize, expand_depth: usize, starts_expression: bool) -> Vec<String> {
  if let Some(text) = node.as_leaf_str() {
    return vec![indent(depth, &format_cirru_leaf(text, starts_expression).dimmed().to_string())];
  }
  let Cirru::List(items) = node else { unreachable!() };
  if expand_depth == 0 || items.is_empty() {
    return vec![indent(depth, &format_cirru_list_preview(items).dimmed().to_string())];
  }
  let max_children = if depth <= 1 { 8 } else { 4 };
  let shown = items.len().min(max_children);
  let mut lines = render_context_children(&items[..shown], 0, depth + 1, expand_depth - 1);
  if items.len() > shown {
    lines.push(indent(depth + 1, &"...".dimmed().to_string()));
  }
  lines
}

fn render_context_children(children: &[Cirru], start_index: usize, depth: usize, expand_depth: usize) -> Vec<String> {
  let mut lines = vec![];
  let mut cursor = 0usize;

  while cursor < children.len() {
    let child_index = start_index + cursor;
    let child = &children[cursor];

    if let Some(text) = child.as_leaf_str()
      && !child_starts_expression(child_index, child)
    {
      let mut parts = vec![render_cirru_leaf_value(text)];
      cursor += 1;

      while cursor < children.len() {
        let sibling_index = start_index + cursor;
        let sibling = &children[cursor];
        if !child_starts_expression(sibling_index, sibling)
          && let Some(sib_text) = sibling.as_leaf_str()
        {
          parts.push(render_cirru_leaf_value(sib_text));
          cursor += 1;
          continue;
        }
        break;
      }

      lines.push(indent(depth + 1, &format!(", {}", parts.join(" ")).dimmed().to_string()));
      continue;
    }

    lines.extend(render_context_node(
      child,
      depth,
      expand_depth,
      child_starts_expression(child_index, child),
    ));
    cursor += 1;
  }

  lines
}

fn child_starts_expression(index: usize, node: &Cirru) -> bool {
  index == 0 || node.is_list()
}

fn nested_child_depth(parent_depth: usize, starts_expression: bool) -> usize {
  parent_depth + if starts_expression { 1 } else { 2 }
}

fn format_cirru_leaf(text: &str, starts_expression: bool) -> String {
  let rendered = render_cirru_leaf_value(text);
  if starts_expression { rendered } else { format!(", {rendered}") }
}

fn format_cirru_block_for_role(node: &Cirru, starts_expression: bool) -> String {
  match node.as_leaf_str() {
    Some(text) => format_cirru_leaf(text, starts_expression),
    None => format_cirru_block(node),
  }
}

fn join_coord(parent: &str, index: usize) -> String {
  if parent.is_empty() {
    index.to_string()
  } else {
    format!("{parent}.{index}")
  }
}

fn indent(depth: usize, line: &str) -> String {
  format!("{}{}", "  ".repeat(depth), line)
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
  if text.chars().count() <= max_chars {
    text.to_string()
  } else {
    let head = text.chars().take(max_chars.saturating_sub(3)).collect::<String>();
    format!("{head}...")
  }
}

fn aggregate_status(children: &[DiffNode]) -> DiffStatus {
  if children.iter().all(|child| child.status == DiffStatus::Unchanged) {
    DiffStatus::Unchanged
  } else {
    DiffStatus::Modified
  }
}

fn should_show_as_whole_cirru_change(old_items: &[Cirru], new_items: &[Cirru], edits: &[SeqEdit]) -> bool {
  // Keep the common prefix and suffix from sequence alignment visible as context.
  if matches!(edits.first(), Some(SeqEdit::Match(..))) || matches!(edits.last(), Some(SeqEdit::Match(..))) {
    return false;
  }

  let changed_edits = edits
    .iter()
    .filter(|edit| !matches!(edit, SeqEdit::Match(_, _)))
    .collect::<Vec<_>>();
  let changed_children = changed_edits.len();
  let total_children = old_items.len().max(new_items.len());
  if !(changed_children > 3 && changed_children * 2 > total_children) {
    return false;
  }

  let similarity_sum = changed_edits
    .iter()
    .map(|edit| match edit {
      SeqEdit::Replace(i, j) => cirru_similarity(&old_items[*i], &new_items[*j]),
      SeqEdit::Remove(_) | SeqEdit::Insert(_) => 0.0,
      SeqEdit::Match(_, _) => 1.0,
    })
    .sum::<f64>();
  let avg_similarity = similarity_sum / changed_children as f64;
  avg_similarity < 0.45
}

fn cirru_similarity(old: &Cirru, new: &Cirru) -> f64 {
  if old == new {
    return 1.0;
  }

  match (old, new) {
    (Cirru::Leaf(a), Cirru::Leaf(b)) => {
      if a == b {
        1.0
      } else if a.starts_with('|') && b.starts_with('|') {
        0.6
      } else if (a.starts_with('"') && b.starts_with('|')) || (a.starts_with('|') && b.starts_with('"')) {
        0.55
      } else {
        0.0
      }
    }
    (Cirru::List(a), Cirru::List(b)) => {
      let same_head = match (a.first(), b.first()) {
        (Some(Cirru::Leaf(x)), Some(Cirru::Leaf(y))) if x == y => 0.35,
        (Some(Cirru::List(_)), Some(Cirru::List(_))) => 0.2,
        _ => 0.0,
      };
      let len_score = 1.0 - ((a.len() as isize - b.len() as isize).unsigned_abs() as f64 / a.len().max(b.len()).max(1) as f64);
      let pair_count = a.len().min(b.len()).min(6);
      let child_score = if pair_count == 0 {
        0.0
      } else {
        (0..pair_count).map(|idx| cirru_similarity(&a[idx], &b[idx])).sum::<f64>() / pair_count as f64
      };
      (same_head + 0.2 * len_score + 0.45 * child_score).min(1.0)
    }
    _ => 0.0,
  }
}

pub(crate) fn collect_stats(root: &DiffNode) -> ProgramDiffStats {
  fn walk(node: &DiffNode, stats: &mut ProgramDiffStats, include_self: bool) {
    if include_self {
      match node.status {
        DiffStatus::Unchanged => stats.unchanged += 1,
        DiffStatus::Added => stats.added += 1,
        DiffStatus::Removed => stats.removed += 1,
        DiffStatus::Modified => stats.modified += 1,
      }
    }
    for child in &node.children {
      walk(child, stats, true);
    }
  }

  let mut stats = ProgramDiffStats::default();
  walk(root, &mut stats, false);
  stats
}

fn descendant_count(node: &DiffNode) -> usize {
  node.children.iter().map(|child| 1 + descendant_count(child)).sum()
}

pub(crate) fn format_tree_node(node: &DiffNode, output: &mut String, prefix: &str, is_last: bool, expand: bool, is_root: bool) {
  let is_old_new_block = node.label.starts_with("OLD@") || node.label.starts_with("NEW@");
  let connector = if is_root || is_old_new_block {
    ""
  } else if is_last {
    "└── "
  } else {
    "├── "
  };
  let mut line = if is_root {
    node.label.bold().to_string()
  } else {
    format!("{} {}", node.status.badge(), node.label)
  };

  if let Some(detail) = &node.detail {
    line.push(' ');
    line.push_str(detail);
  }

  if !expand && !node.children.is_empty() {
    line.push_str(&format!(" {}", format!("({} folded)", descendant_count(node)).dimmed()));
  }

  let rendered_line = if is_root { line } else { node.status.paint(line) };
  let line_prefix = if is_old_new_block {
    prefix.replace('│', " ")
  } else {
    prefix.to_string()
  };
  output.push_str(&format!("{line_prefix}{connector}{rendered_line}\n"));

  let child_prefix = if is_root {
    String::new()
  } else if is_old_new_block {
    format!("{}    ", prefix.replace('│', " "))
  } else {
    format!("{}{}   ", prefix, if is_last { " " } else { "│" })
  };

  if let Some(body) = &node.body {
    for line in body.lines() {
      output.push_str(&format!("{child_prefix}{line}\n"));
    }
  }

  if !expand {
    return;
  }

  for (idx, child) in node.children.iter().enumerate() {
    let child_expand = child.status != DiffStatus::Unchanged;
    format_tree_node(child, output, &child_prefix, idx + 1 == node.children.len(), child_expand, false);
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeqEdit {
  Match(usize, usize),
  Replace(usize, usize),
  Remove(usize),
  Insert(usize),
}

fn align_sequence<T: Eq>(old: &[T], new: &[T]) -> Vec<SeqEdit> {
  let mut prefix = 0usize;
  while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
    prefix += 1;
  }

  let mut suffix = 0usize;
  while suffix < old.len().saturating_sub(prefix)
    && suffix < new.len().saturating_sub(prefix)
    && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
  {
    suffix += 1;
  }

  let old_mid_end = old.len() - suffix;
  let new_mid_end = new.len() - suffix;
  let old_mid = &old[prefix..old_mid_end];
  let new_mid = &new[prefix..new_mid_end];

  let mut edits = Vec::new();
  for i in 0..prefix {
    edits.push(SeqEdit::Match(i, i));
  }

  let mut dp = vec![vec![0usize; new_mid.len() + 1]; old_mid.len() + 1];

  for (i, row) in dp.iter_mut().enumerate().take(old_mid.len() + 1) {
    row[0] = i;
  }
  for (j, cell) in dp[0].iter_mut().enumerate().take(new_mid.len() + 1) {
    *cell = j;
  }

  for i in 1..=old_mid.len() {
    for j in 1..=new_mid.len() {
      let replace_cost = if old_mid[i - 1] == new_mid[j - 1] { 0 } else { 2 };
      let replace = dp[i - 1][j - 1] + replace_cost;
      let remove = dp[i - 1][j] + 1;
      let insert = dp[i][j - 1] + 1;
      dp[i][j] = replace.min(remove.min(insert));
    }
  }

  let mut middle = vec![];
  let mut i = old_mid.len();
  let mut j = new_mid.len();

  while i > 0 || j > 0 {
    if i > 0 && j > 0 {
      let replace_cost = if old_mid[i - 1] == new_mid[j - 1] { 0 } else { 2 };
      if dp[i][j] == dp[i - 1][j - 1] + replace_cost {
        middle.push(if replace_cost == 0 {
          SeqEdit::Match(prefix + i - 1, prefix + j - 1)
        } else {
          SeqEdit::Replace(prefix + i - 1, prefix + j - 1)
        });
        i -= 1;
        j -= 1;
        continue;
      }
    }

    if i > 0 && dp[i][j] == dp[i - 1][j] + 1 {
      middle.push(SeqEdit::Remove(prefix + i - 1));
      i -= 1;
      continue;
    }

    if j > 0 {
      middle.push(SeqEdit::Insert(prefix + j - 1));
      j -= 1;
    }
  }

  middle.reverse();
  edits.extend(middle);

  for offset in 0..suffix {
    let old_idx = old_mid_end + offset;
    let new_idx = new_mid_end + offset;
    edits.push(SeqEdit::Match(old_idx, new_idx));
  }

  edits
}

#[cfg(test)]
mod tests {
  use super::{
    CirruEditStrategy, DiffNode, DiffStatus, SeqEdit, align_sequence, analyze_cirru_edit_advice, build_entry_tree, cirru_similarity,
    collect_semantic_evidence, collect_stats, count_cirru_nodes, diff_cirru, diff_code_entry, diff_entries, diff_entry, diff_schema,
    diff_snapshot, parse_snapshot, render_cirru_diff, render_text,
  };
  use calcit_core::calcit::DYNAMIC_TYPE;
  use calcit_core::snapshot::{CodeEntry, SnapshotEntry, SnapshotRunMode, TestEntry};
  use cirru_edn::{Edn, EdnTag};
  use cirru_parser::Cirru;
  use std::collections::{HashMap, HashSet};

  fn leaf(text: &str) -> Cirru {
    Cirru::Leaf(text.into())
  }

  fn list(items: Vec<Cirru>) -> Cirru {
    Cirru::List(items)
  }

  fn flat_list_with_node_count(node_count: usize, last: &str) -> Cirru {
    assert!(node_count >= 4, "fixture needs room for a head, name, and tail");
    let mut items = vec![leaf("defn"), leaf("demo")];
    while items.len() + 2 < node_count {
      items.push(leaf(&format!("arg-{}", items.len())));
    }
    items.push(leaf(last));
    let tree = list(items);
    assert_eq!(count_cirru_nodes(&tree), node_count);
    tree
  }

  fn large_list(last: &str) -> Cirru {
    flat_list_with_node_count(32, last)
  }

  fn entry_with_type_slots(slots: &[(&str, &str)]) -> SnapshotEntry {
    SnapshotEntry {
      mode: SnapshotRunMode::Native,
      init_fn: "app.main/main!".to_owned(),
      reload_fn: "app.main/reload!".to_owned(),
      description: String::new(),
      modules: vec![],
      type_slots: slots
        .iter()
        .map(|(slot, type_path)| ((*slot).to_owned(), (*type_path).to_owned()))
        .collect(),
      feature_policy: HashMap::new(),
      target: None,
    }
  }

  fn child<'a>(node: &'a DiffNode, label: &str) -> &'a DiffNode {
    node
      .children
      .iter()
      .find(|child| child.label == label)
      .unwrap_or_else(|| panic!("missing `{label}` in diff node `{}`", node.label))
  }

  #[test]
  fn semantic_evidence_recognizes_canonical_format_only_changes() {
    let snapshot = parse_snapshot(
      include_str!("../../../tests/fixtures/ffi-boundary-evidence.cirru"),
      "fixture",
      "calcit.cirru",
    )
    .expect("fixture should parse");
    let root = diff_snapshot(&snapshot, &snapshot);
    let stats = collect_stats(&root);
    let evidence =
      collect_semantic_evidence(&snapshot, &snapshot, "old layout", "new layout", &root, &stats).expect("evidence should collect");

    assert_eq!(evidence.classification, "canonical-format-only");
    assert!(!evidence.semantic_review_required);
    assert!(evidence.changes.is_empty());
  }

  #[test]
  fn semantic_evidence_classifies_entry_schema_and_expression_changes() {
    let old = parse_snapshot(
      include_str!("../../../tests/fixtures/ffi-boundary-evidence.cirru"),
      "fixture",
      "calcit.cirru",
    )
    .expect("fixture should parse");
    let mut new = old.clone();
    new.entries.get_mut("default").expect("default entry should exist").description = "Changed entry".to_owned();
    let definition = new
      .files
      .get_mut("ffi-evidence.main")
      .expect("namespace should exist")
      .defs
      .get_mut("main!")
      .expect("definition should exist");
    definition.schema = DYNAMIC_TYPE.clone();
    definition.code = leaf("changed-expression");

    let root = diff_snapshot(&old, &new);
    let stats = collect_stats(&root);
    let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");

    assert_eq!(evidence.classification, "semantic-change");
    assert!(evidence.semantic_review_required);
    assert_eq!(
      evidence.categories,
      vec!["entry-config", "executable-expression", "schema-signature"]
    );
    assert!(
      evidence
        .changes
        .iter()
        .any(|change| change.definition.as_deref() == Some("ffi-evidence.main/main!") && change.category == "schema-signature")
    );
  }

  #[test]
  fn schema_changes_are_displayed_in_source_spelling() {
    let node = diff_schema("schema", &schema("Fn String (-> String)"), &schema("Fn Number (-> String)"));
    assert_eq!(node.status, DiffStatus::Modified);
    assert_eq!(
      node.detail.as_deref(),
      Some(r#""Fn String (-> String)" -> "Fn Number (-> String)""#)
    );

    let same = diff_schema("schema", &schema("Fn String (-> String)"), &schema("Fn String (-> String)"));
    assert_eq!(same.status, DiffStatus::Unchanged);
    assert_eq!(same.detail.as_deref(), Some(r#""Fn String (-> String)""#));
  }

  fn schema(text: &str) -> std::sync::Arc<calcit_core::calcit::CalcitTypeAnnotation> {
    let form = if text.contains(' ') {
      cirru_parser::parse(text)
        .expect("schema should parse")
        .into_iter()
        .next()
        .expect("one schema form")
    } else {
      leaf(text)
    };
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema should be valid")
  }

  #[test]
  fn persisted_schema_changes_are_not_hidden_by_diagnostic_display() {
    use calcit_core::calcit::CalcitTypeAnnotation;
    use std::sync::Arc;

    let fixture = parse_snapshot(
      include_str!("../../../tests/fixtures/ffi-boundary-evidence.cirru"),
      "fixture",
      "calcit.cirru",
    )
    .expect("fixture should parse");
    let mut number = Arc::new(CalcitTypeAnnotation::Number);
    let mut string = Arc::new(CalcitTypeAnnotation::String);
    for _ in 0..48 {
      number = Arc::new(CalcitTypeAnnotation::List(number));
      string = Arc::new(CalcitTypeAnnotation::List(string));
    }
    for (old_schema, new_schema, expect_display_collision) in [
      (schema("'Struct"), schema("'StructDef"), false),
      (schema("'Trait"), schema("'StructDef"), false),
      (schema("'StructDef"), schema("'EnumDef"), false),
      (
        schema(":: 'Fn $ {} (:args $ []) (:return 'Unit)"),
        schema(":: 'Fn $ {} (:args $ []) (:return 'Unit) (:features $ #{} :js-ffi)"),
        true,
      ),
      (DYNAMIC_TYPE.clone(), schema("'Dynamic"), true),
      (number, string, true),
    ] {
      if expect_display_collision {
        assert_eq!(
          old_schema.to_string(),
          new_schema.to_string(),
          "fixture must exercise a lossy display collision"
        );
      } else {
        assert_ne!(
          old_schema.to_string(),
          new_schema.to_string(),
          "OpenTypeFamily variants should display distinctly"
        );
      }
      let mut old = fixture.clone();
      let mut new = fixture.clone();
      old
        .files
        .get_mut("ffi-evidence.main")
        .unwrap()
        .defs
        .get_mut("main!")
        .unwrap()
        .schema = old_schema;
      new
        .files
        .get_mut("ffi-evidence.main")
        .unwrap()
        .defs
        .get_mut("main!")
        .unwrap()
        .schema = new_schema;
      let root = diff_snapshot(&old, &new);
      let stats = collect_stats(&root);
      let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");
      assert_eq!(evidence.classification, "semantic-change");
      assert!(evidence.semantic_review_required);
      assert_eq!(evidence.categories, vec!["schema-signature"]);
      assert!(evidence.schema_widening.is_empty());
      assert_eq!(evidence.changes.len(), 1);
      let change = &evidence.changes[0];
      assert_eq!(change.definition.as_deref(), Some("ffi-evidence.main/main!"));
      assert_eq!(change.path, "files/ffi-evidence.main/defs/main!/schema");
      assert_eq!(change.schema_direction.as_deref(), Some("changed"));
      assert!(change.widened_slots.is_empty() && change.narrowed_slots.is_empty());
      assert_ne!(change.before_revision, change.after_revision);
      let definition_diff = diff_code_entry(
        "main!",
        old.files["ffi-evidence.main"].defs.get("main!"),
        new.files["ffi-evidence.main"].defs.get("main!"),
      );
      let schema_diff = child(&definition_diff, "schema");
      if schema_diff.status == DiffStatus::Modified {
        let detail = schema_diff.detail.as_deref().expect("changed schema must have review detail");
        let (before, after) = detail.split_once(" -> ").expect("changed schema must display both values");
        assert_ne!(before, after, "human review must expose the actual schema difference: {detail}");
        assert!(!detail.contains('\n'), "schema review detail must remain one line");
      }
    }
  }

  #[test]
  fn persisted_schema_rendering_preserves_kinds_and_ignores_set_order() {
    let entry = |schema| CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: leaf("nil"),
      schema,
      ffi: None,
    };
    let original = entry(schema("'Struct"));
    let updated = entry(schema("'StructDef"));
    let diff = diff_code_entry("demo", Some(&original), Some(&updated));
    let rendered = child(&diff, "schema").detail.as_deref().expect("changed schemas must be readable");
    assert!(rendered.contains("StructDef") && rendered.contains("Struct"), "{rendered}");
    let added = diff_code_entry("demo", None, Some(&updated));
    assert!(child(&added, "schema").detail.as_deref().unwrap().contains("StructDef"));

    let forward = entry(schema(
      ":: 'Fn $ {} (:args $ []) (:return 'Unit) (:features $ #{} :feature-a :feature-b)",
    ));
    let reverse = entry(schema(
      ":: 'Fn $ {} (:features $ #{} :feature-b :feature-a) (:return 'Unit) (:args $ [])",
    ));
    let unchanged = diff_code_entry("demo", Some(&forward), Some(&reverse));
    assert_eq!(child(&unchanged, "schema").status, DiffStatus::Unchanged);
    assert_eq!(unchanged.status, DiffStatus::Unchanged);
  }

  #[test]
  fn schema_changes_report_widening_and_narrowing_per_slot() {
    let fn_schema = |arg: &str, ret: &str| schema(&format!("::  'Fn $ {{}} (:args $ [] {arg}) (:return {ret})"));
    for (old, new, direction, widened, narrowed) in [
      (
        fn_schema("'Number", "'Number"),
        fn_schema("'Number", "'Dynamic"),
        "widened",
        vec!["return"],
        vec![],
      ),
      (
        fn_schema("(:: 'List 'Number)", "'Number"),
        fn_schema("(:: 'List 'Dynamic)", "'Number"),
        "widened",
        vec!["args.0"],
        vec![],
      ),
      (
        fn_schema("(:: 'Map 'Tag 'Number)", "'Number"),
        fn_schema("'Map", "'Number"),
        "widened",
        vec!["args.0"],
        vec![],
      ),
      (
        fn_schema("'Number", "'Dynamic"),
        fn_schema("'Number", "'Number"),
        "narrowed",
        vec![],
        vec!["return"],
      ),
      (
        fn_schema("'Dynamic", "'Number"),
        fn_schema("'Number", "'Dynamic"),
        "mixed",
        vec!["return"],
        vec!["args.0"],
      ),
      (schema("'Number"), schema("'String"), "changed", vec![], vec![]),
    ] {
      let change = super::compare_schema(&old, &new);
      assert_eq!(change.direction(), direction, "{old} -> {new}");
      assert_eq!(change.widened, widened, "{old} -> {new}");
      assert_eq!(change.narrowed, narrowed, "{old} -> {new}");
    }
  }

  #[test]
  fn semantic_evidence_lists_definitions_with_widened_schemas() {
    let old = parse_snapshot(
      include_str!("../../../tests/fixtures/ffi-boundary-evidence.cirru"),
      "fixture",
      "calcit.cirru",
    )
    .expect("fixture should parse");
    let mut new = old.clone();
    let main = |snapshot: &mut calcit_core::snapshot::Snapshot| {
      snapshot
        .files
        .get_mut("ffi-evidence.main")
        .expect("namespace should exist")
        .defs
        .get_mut("main!")
        .expect("definition should exist")
        .schema = schema("::  'Fn $ {} (:args $ []) (:return 'Number)");
    };
    let mut old = old;
    main(&mut old);
    new
      .files
      .get_mut("ffi-evidence.main")
      .unwrap()
      .defs
      .get_mut("main!")
      .unwrap()
      .schema = schema("::  'Fn $ {} (:args $ []) (:return 'Dynamic)");

    let root = diff_snapshot(&old, &new);
    let stats = collect_stats(&root);
    let evidence = collect_semantic_evidence(&old, &new, "old", "new", &root, &stats).expect("evidence should collect");
    assert_eq!(evidence.schema_widening, vec!["ffi-evidence.main/main!"]);
    let change = evidence
      .changes
      .iter()
      .find(|change| change.category == "schema-signature")
      .expect("schema change");
    assert_eq!(change.schema_direction.as_deref(), Some("widened"));
    assert_eq!(change.widened_slots, vec!["return"]);
    assert!(change.semantic_review_required);

    // An unchanged schema with a changed body reports no direction.
    let mut body_only = old.clone();
    body_only
      .files
      .get_mut("ffi-evidence.main")
      .unwrap()
      .defs
      .get_mut("main!")
      .unwrap()
      .code = leaf("changed-expression");
    let root = diff_snapshot(&old, &body_only);
    let stats = collect_stats(&root);
    let evidence = collect_semantic_evidence(&old, &body_only, "old", "new", &root, &stats).expect("evidence should collect");
    assert!(evidence.schema_widening.is_empty());
    assert!(evidence.changes.iter().all(|change| change.schema_direction.is_none()));
  }

  #[test]
  fn diffs_type_slots_in_default_entry() {
    let old = entry_with_type_slots(&[("dispatch-op", "app.schema/ClientOp"), ("removed-op", "app.schema/RemovedOp")]);
    let new = entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp"), ("added-op", "app.schema/AddedOp")]);

    let diff = diff_entry("default", Some(&old), Some(&new));
    assert_eq!(diff.status, DiffStatus::Modified);

    let type_slots = child(&diff, "type-slots");
    assert_eq!(type_slots.status, DiffStatus::Modified);
    assert_eq!(child(type_slots, ":added-op").status, DiffStatus::Added);
    assert_eq!(child(type_slots, ":dispatch-op").status, DiffStatus::Modified);
    assert_eq!(child(type_slots, ":removed-op").status, DiffStatus::Removed);
  }

  #[test]
  fn diffs_entry_description() {
    let old = entry_with_type_slots(&[]);
    let mut new = old.clone();
    new.description = "Runs the HTTP server".to_owned();

    let diff = diff_entry("default", Some(&old), Some(&new));
    assert_eq!(child(&diff, "description").status, DiffStatus::Modified);
  }

  #[test]
  fn diffs_type_slots_in_named_entries() {
    let old = HashMap::from([(
      "server".to_owned(),
      entry_with_type_slots(&[("dispatch-op", "app.schema/ClientOp")]),
    )]);
    let new = HashMap::from([(
      "server".to_owned(),
      entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp")]),
    )]);

    let diff = diff_entries("entries", &old, &new);
    assert_eq!(diff.status, DiffStatus::Modified);
    assert_eq!(child(&diff, "server").status, DiffStatus::Modified);
    assert_eq!(
      child(child(child(&diff, "server"), "type-slots"), ":dispatch-op").status,
      DiffStatus::Modified
    );
  }

  #[test]
  fn includes_type_slots_when_an_entry_is_added() {
    let entry = entry_with_type_slots(&[("dispatch-op", "app.schema/ServerOp")]);
    let diff = build_entry_tree("server", &entry, DiffStatus::Added);

    let type_slots = child(&diff, "type-slots");
    assert_eq!(type_slots.status, DiffStatus::Added);
    assert_eq!(child(type_slots, ":dispatch-op").status, DiffStatus::Added);
  }

  #[test]
  fn ffi_metadata_is_compared_structurally_not_by_display_order() {
    let keys: Vec<String> = (0..24).map(|index| format!("(:key-{index} |value-{index})")).collect();
    let forward = cirru_edn::parse(&format!("{{}} {}", keys.join(" "))).expect("forward ffi map");
    let backward =
      cirru_edn::parse(&format!("{{}} {}", keys.iter().rev().cloned().collect::<Vec<_>>().join(" "))).expect("reversed ffi map");
    assert_eq!(forward, backward, "fixture maps must be structurally equal");

    let entry = |ffi: Option<Edn>| CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: leaf("nil"),
      schema: DYNAMIC_TYPE.clone(),
      ffi,
    };
    let unchanged = diff_code_entry("demo", Some(&entry(Some(forward.clone()))), Some(&entry(Some(backward))));
    assert_eq!(child(&unchanged, "ffi").status, DiffStatus::Unchanged);
    assert_eq!(unchanged.status, DiffStatus::Unchanged);

    let changed = cirru_edn::parse("{} (:key-0 |other)").expect("changed ffi map");
    let modified = diff_code_entry("demo", Some(&entry(Some(forward.clone()))), Some(&entry(Some(changed))));
    assert_eq!(child(&modified, "ffi").status, DiffStatus::Modified);
    let added = diff_code_entry("demo", Some(&entry(None)), Some(&entry(Some(forward))));
    assert_eq!(child(&added, "ffi").status, DiffStatus::Added);
  }

  #[test]
  fn diffs_named_test_code_and_tags() {
    let old = CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![TestEntry {
        name: "identity".to_owned(),
        code: leaf("true"),
        tags: HashSet::from([EdnTag::new("unit")]),
        expect_trap: None,
      }],
      tags: HashSet::new(),
      code: leaf("nil"),
      schema: DYNAMIC_TYPE.clone(),
      ffi: None,
    };
    let mut new = old.clone();
    new.tests[0].code = leaf("false");
    new.tests[0].tags.insert(EdnTag::new("fast"));

    let diff = diff_code_entry("demo", Some(&old), Some(&new));
    let test = child(child(&diff, "tests"), "identity");
    assert_eq!(test.status, DiffStatus::Modified);
    assert_eq!(child(test, "tags").status, DiffStatus::Modified);
    assert_eq!(child(test, "code").status, DiffStatus::Modified);
  }

  #[test]
  fn aligns_insert_without_turning_everything_into_replace() {
    let old = vec![1, 2, 3];
    let new = vec![1, 4, 2, 3];
    let edits = align_sequence(&old, &new);
    assert_eq!(edits.len(), 4);
  }

  #[test]
  fn preserves_prefix_and_suffix_in_long_lists() {
    let old = vec![1, 2, 3, 4, 5, 6, 7, 8];
    let new = vec![1, 2, 3, 40, 50, 6, 7, 8];
    let edits = align_sequence(&old, &new);
    let matched = edits.iter().filter(|edit| matches!(edit, SeqEdit::Match(_, _))).count();
    assert!(matched >= 6);
  }

  #[test]
  fn renders_shared_expression_edges_as_context_after_major_rewrites() {
    colored::control::set_override(false);
    let cases = [
      (
        "do shared-prefix a b c d e shared-tail done",
        "do shared-prefix v w x y z extra shared-tail done",
        "    do\n      , shared-prefix\n",
        "      , shared-tail done",
      ),
      ("do a b c d e", "do v w x y z", "    do\n", ""),
      ("first a b c d e done", "second v w x y z extra done", "", "      , done"),
    ];

    for (before, after, prefix, suffix) in cases {
      let wrap = |source: &str| list(vec![leaf("outer"), list(source.split_whitespace().map(leaf).collect())]);
      let rendered = render_cirru_diff(&wrap(before), &wrap(after), "0", 0, true);
      assert!(
        !rendered.lines().any(|line| matches!(line.trim(), "OLD@0.1" | "NEW@0.1")),
        "{rendered}"
      );
      assert!(rendered.contains("OLD@0.1.") && rendered.contains("NEW@0.1."), "{rendered}");
      assert!(rendered.contains(prefix) && rendered.ends_with(suffix), "{rendered}");
    }
  }

  #[test]
  fn still_renders_unrelated_expressions_as_whole_changes() {
    colored::control::set_override(false);
    let old = list("do a b c d".split_whitespace().map(leaf).collect());
    let new = list("let v w x y".split_whitespace().map(leaf).collect());
    let rendered = render_cirru_diff(&old, &new, "0", 0, true);
    assert!(rendered.starts_with("OLD@0\n"), "{rendered}");
    assert!(rendered.contains("\nNEW@0\n"), "{rendered}");
  }

  #[test]
  fn keeps_structurally_similar_lists_out_of_whole_change_mode() {
    let old = list(vec![
      leaf("{}"),
      list(vec![leaf(":title"), leaf("\"A")]),
      list(vec![leaf(":url"), leaf("\"/a")]),
    ]);
    let new = list(vec![
      leaf("{}"),
      list(vec![leaf(":title"), leaf("|A")]),
      list(vec![leaf(":url"), leaf("|/a")]),
    ]);
    assert!(cirru_similarity(&old, &new) > 0.45);
  }

  #[test]
  fn diffs_leaf_change() {
    colored::control::set_override(false);
    let diff = diff_cirru("code", Some(&leaf("a")), Some(&leaf("b")), "0");
    assert_eq!(diff.status, DiffStatus::Modified);
    assert!(diff.body.is_some());
  }

  #[test]
  fn diffs_list_change_recursively() {
    colored::control::set_override(false);
    let old = list(vec![leaf("defn"), leaf("foo"), leaf("x")]);
    let new = list(vec![leaf("defn"), leaf("foo"), leaf("y")]);
    let diff = diff_cirru("code", Some(&old), Some(&new), "0");
    assert_eq!(diff.status, DiffStatus::Modified);
    assert!(diff.body.is_some());
  }

  #[test]
  fn classifies_additive_similar_edits_as_insert_strategy() {
    let old = large_list("x");
    let mut new_items = match old.clone() {
      Cirru::List(items) => items,
      Cirru::Leaf(_) => unreachable!("large_list always returns a list"),
    };
    new_items.push(leaf("y"));
    let new = list(new_items);
    let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for similar edit");
    assert_eq!(advice.strategy, CirruEditStrategy::Insert);
  }

  #[test]
  fn classifies_leaf_updates_as_replace_strategy() {
    let old = large_list("x");
    let new = large_list("y");
    let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for similar edit");
    assert_eq!(advice.strategy, CirruEditStrategy::Replace);
  }

  #[test]
  fn reports_identical_trees() {
    let old = large_list("x");
    let advice = analyze_cirru_edit_advice(&old, &old).expect("expected advice for identical trees");
    assert_eq!(advice.strategy, CirruEditStrategy::Identical);
  }

  #[test]
  fn omits_advice_for_small_trees() {
    let old = list(vec![leaf("defn"), leaf("demo"), leaf("x")]);
    let new = list(vec![leaf("defn"), leaf("demo"), leaf("y")]);

    assert!(analyze_cirru_edit_advice(&old, &new).is_none());
    assert!(analyze_cirru_edit_advice(&old, &old).is_none());
  }

  #[test]
  fn respects_edit_advice_node_threshold_boundaries() {
    let below_old = flat_list_with_node_count(31, "x");
    let below_new = flat_list_with_node_count(31, "y");
    assert!(analyze_cirru_edit_advice(&below_old, &below_new).is_none());

    let at_old = flat_list_with_node_count(32, "x");
    let at_new = flat_list_with_node_count(32, "y");
    let replacement = analyze_cirru_edit_advice(&at_old, &at_new).expect("32-node trees should receive advice");
    assert_eq!(replacement.strategy, CirruEditStrategy::Replace);

    let insertion = analyze_cirru_edit_advice(&below_old, &at_old).expect("new tree at threshold should receive advice");
    assert_eq!(insertion.strategy, CirruEditStrategy::Insert);

    let deletion = analyze_cirru_edit_advice(&at_old, &below_old).expect("old tree at threshold should receive advice");
    assert_eq!(deletion.strategy, CirruEditStrategy::Delete);
  }

  #[test]
  fn classifies_large_mixed_add_remove_as_rewrite_strategy() {
    let old = list(vec![
      leaf("defn"),
      leaf("main!"),
      list(vec![]),
      list(vec![leaf("println"), leaf("|a")]),
      list(vec![leaf("println"), leaf("|b")]),
      list(vec![leaf("println"), leaf("|c")]),
      list(vec![leaf("println"), leaf("|d")]),
      list(vec![leaf("println"), leaf("|e")]),
      list(vec![leaf("println"), leaf("|f")]),
      list(vec![leaf("println"), leaf("|g")]),
      list(vec![leaf("println"), leaf("|h")]),
      list(vec![leaf("println"), leaf("|i")]),
      list(vec![leaf("do"), leaf("true")]),
    ]);
    let new = list(vec![
      leaf("defn"),
      leaf("main!"),
      list(vec![]),
      list(vec![leaf("println"), leaf("|a")]),
      list(vec![leaf("println"), leaf("|extra-1")]),
      list(vec![leaf("println"), leaf("|extra-2")]),
      list(vec![leaf("println"), leaf("|extra-3")]),
      list(vec![leaf("println"), leaf("|extra-4")]),
      list(vec![leaf("println"), leaf("|extra-5")]),
      list(vec![leaf("println"), leaf("|extra-6")]),
      list(vec![leaf("println"), leaf("|g")]),
      list(vec![leaf("println"), leaf("|h")]),
      list(vec![leaf("println"), leaf("|i")]),
      list(vec![leaf("do"), leaf("true")]),
    ]);
    let advice = analyze_cirru_edit_advice(&old, &new).expect("expected advice for mixed structural edit");
    assert_eq!(advice.strategy, CirruEditStrategy::Rewrite);
  }

  #[test]
  fn truncates_rendered_text() {
    colored::control::set_override(false);
    let rendered = render_text(&"x".repeat(100));
    assert!(rendered.contains("..."));
  }

  #[test]
  fn omits_comma_for_expression_head_leaf_in_list_diff() {
    colored::control::set_override(false);
    let old = list(vec![
      leaf("def"),
      leaf("entries"),
      list(vec![leaf("{}"), leaf(":sites"), leaf("nil")]),
    ]);
    let new = list(vec![
      leaf("def"),
      leaf("entries"),
      list(vec![leaf("{}"), leaf(":sites"), leaf("[]")]),
    ]);
    let rendered = render_cirru_diff(&old, &new, "0", 0, true);
    assert!(rendered.contains("  def\n    , entries\n"), "unexpected render:\n{rendered}");
    assert!(rendered.contains("    {}\n      , :sites\n"), "unexpected render:\n{rendered}");
    assert!(rendered.contains("NEW@0.2.2\n        , []"), "unexpected render:\n{rendered}");
  }

  #[test]
  fn keeps_comma_for_non_head_leaf_change() {
    colored::control::set_override(false);
    let old = list(vec![leaf("def"), leaf("a")]);
    let new = list(vec![leaf("def"), leaf("b")]);
    let rendered = render_cirru_diff(&old, &new, "0", 0, true);
    assert!(rendered.contains("OLD@0.1\n      , a"), "unexpected render:\n{rendered}");
    assert!(rendered.contains("NEW@0.1\n      , b"), "unexpected render:\n{rendered}");
    assert!(rendered.starts_with("  def\n"), "unexpected render:\n{rendered}");
  }

  #[test]
  fn merges_consecutive_comma_siblings_into_one_line() {
    colored::control::set_override(false);
    let node = list(vec![
      leaf("str-spaced"),
      leaf("css/global"),
      leaf("css/fullscreen"),
      leaf("css/column"),
    ]);
    let rendered = render_cirru_diff(&node, &node, "0", 0, true);
    assert!(
      rendered.contains("  str-spaced\n    , css/global css/fullscreen css/column"),
      "unexpected render:\n{rendered}"
    );
  }

  #[test]
  fn uses_cirru_leaf_quoting_rules() {
    assert_eq!(cirru_parser::generate_leaf("defn"), "defn");
    assert_eq!(cirru_parser::generate_leaf("hello world"), "\"hello world\"");
    assert_eq!(cirru_parser::generate_leaf("line\nbreak"), "\"line\\nbreak\"");
  }
}
