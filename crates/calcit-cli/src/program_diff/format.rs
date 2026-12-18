use super::{DiffNode, DiffStatus, ProgramDiffResult, ProgramDiffStats};
use colored::Colorize;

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
