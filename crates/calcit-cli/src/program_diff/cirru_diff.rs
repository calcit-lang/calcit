use super::DiffStatus;
use cirru_parser::Cirru;
use colored::Colorize;

pub(super) fn render_text(text: &str) -> String {
  let escaped = text.replace('\n', "⏎");
  let shortened = if escaped.chars().count() > 72 {
    let head = escaped.chars().take(69).collect::<String>();
    format!("{head}...")
  } else {
    escaped
  };
  format!("{shortened:?}")
}

pub(super) fn render_cirru_leaf_value(text: &str) -> String {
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

pub(super) fn format_cirru_preview(node: &Cirru) -> String {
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

pub(super) fn render_cirru_diff(old: &Cirru, new: &Cirru, coord: &str, depth: usize, starts_expression: bool) -> String {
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

pub(super) fn render_change_block(kind: &str, coord: &str, node: &Cirru, depth: usize) -> String {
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

pub(super) fn cirru_similarity(old: &Cirru, new: &Cirru) -> f64 {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeqEdit {
  Match(usize, usize),
  Replace(usize, usize),
  Remove(usize),
  Insert(usize),
}

pub(super) fn align_sequence<T: Eq>(old: &[T], new: &[T]) -> Vec<SeqEdit> {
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
