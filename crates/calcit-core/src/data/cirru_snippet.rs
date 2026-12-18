use cirru_parser::Cirru;

use crate::calcit::NodeLocation;

const MAX_SNIPPET_LINES: usize = 5;
const MAX_LINE_CHARS: usize = 80;
const MAX_INLINE_DEPTH: usize = 3;
const MAX_INLINE_ITEMS: usize = 8;
const MAX_LEAF_HINT_CHARS: usize = 24;

/// Render a concise 3–5 line Cirru context snippet for `location` when its
/// coordinate is non-empty and the definition's raw source AST is available.
pub fn render_location_snippet(location: &NodeLocation) -> Option<String> {
  if location.coord.is_empty() {
    return None;
  }
  let root = crate::program::lookup_def_cirru(&location.ns, &location.def)?;
  render_cirru_coord_snippet(&root, &location.coord)
}

/// Render a compact Cirru context snippet (at most 5 lines) around `coord` in
/// `root`, marking the offending node with `<--`.
///
/// Returns `None` when `coord` is empty or does not resolve to a node in `root`.
pub fn render_cirru_coord_snippet(root: &Cirru, coord: &[u16]) -> Option<String> {
  if coord.is_empty() {
    return None;
  }

  let mut ancestors: Vec<(&[Cirru], usize)> = Vec::with_capacity(coord.len());
  let mut current = root;
  for &step in coord {
    let Cirru::List(items) = current else {
      return None;
    };
    let idx = usize::from(step);
    let next = items.get(idx)?;
    ancestors.push((items.as_slice(), idx));
    current = next;
  }

  let target = current;
  let (focus_depth, leaf_hint) = match target {
    Cirru::Leaf(leaf) => {
      let (parent_items, _) = ancestors[ancestors.len() - 1];
      if is_compact_parent(parent_items) {
        let hint = truncate_chars(&format_leaf(leaf), MAX_LEAF_HINT_CHARS);
        if ancestors.len() == 1 {
          let line = format_cirru_inline(root, true, MAX_INLINE_DEPTH, MAX_LINE_CHARS);
          return Some(if parent_items.len() > 1 {
            format!("{line}  <-- {hint}")
          } else {
            format!("{line}  <--")
          });
        }
        (ancestors.len() - 1, Some(hint))
      } else {
        (ancestors.len(), None)
      }
    }
    Cirru::List(_) => (ancestors.len(), None),
  };

  let (container_items, focus_idx) = ancestors[focus_depth - 1];
  let parent_header = format_container_header(container_items, focus_idx);
  let body_start = parent_header.as_ref().map(|(_, start)| *start).unwrap_or(0);

  let grandparent_header = if focus_depth >= 2 {
    let (gp_items, gp_idx) = ancestors[focus_depth - 2];
    format_container_header(gp_items, gp_idx).map(|(header, _)| header)
  } else {
    None
  };

  let header_lines = usize::from(grandparent_header.is_some()) + usize::from(parent_header.is_some());
  let max_sibling_lines = MAX_SNIPPET_LINES.saturating_sub(header_lines).max(1);

  let mut start_idx = focus_idx;
  let mut end_idx = focus_idx;
  let min_idx = body_start.min(focus_idx);
  let max_idx = container_items.len().saturating_sub(1);

  // Expand symmetrically around `focus_idx` within the line budget so the output
  // stays concise (typically 3–5 lines total) and centered on the failing node.
  while (end_idx - start_idx + 1) < max_sibling_lines {
    let can_prev = start_idx > min_idx;
    let can_next = end_idx < max_idx;
    if !can_prev && !can_next {
      break;
    }
    if can_prev && (end_idx - start_idx + 1) < max_sibling_lines {
      start_idx -= 1;
    }
    if can_next && (end_idx - start_idx + 1) < max_sibling_lines {
      end_idx += 1;
    }
  }

  let mut lines: Vec<String> = Vec::with_capacity(MAX_SNIPPET_LINES);
  let mut indent_level = 0usize;

  if let Some(gp) = grandparent_header {
    lines.push(gp);
    indent_level += 1;
  }
  if let Some((parent, _)) = parent_header {
    lines.push(format!("{}{parent}", "  ".repeat(indent_level)));
    indent_level += 1;
  }

  let sibling_indent = "  ".repeat(indent_level);
  for (idx, node) in container_items.iter().enumerate().take(end_idx + 1).skip(start_idx) {
    let expr = format_cirru_inline(node, true, MAX_INLINE_DEPTH, MAX_LINE_CHARS);
    if idx == focus_idx {
      let show_leaf_hint = leaf_hint
        .as_deref()
        .filter(|_| matches!(node, Cirru::List(items) if items.len() > 1));
      match show_leaf_hint {
        Some(hint) => lines.push(format!("{sibling_indent}{expr}  <-- {hint}")),
        None => lines.push(format!("{sibling_indent}{expr}  <--")),
      }
    } else {
      lines.push(format!("{sibling_indent}{expr}"));
    }
  }

  Some(lines.join("\n"))
}

fn is_block_head(head: &str) -> bool {
  matches!(
    head,
    "defn"
      | "defmacro"
      | "fn"
      | "let"
      | "do"
      | "cond"
      | "case"
      | "case-default"
      | "defstruct"
      | "defenum"
      | "deftrait"
      | "defimpl"
      | "defunion"
      | "ns"
      | "[]"
      | "{}"
  )
}

fn is_compact_parent(items: &[Cirru]) -> bool {
  if items.is_empty() || items.len() > 6 {
    return false;
  }
  if let Some(Cirru::Leaf(head)) = items.first()
    && is_block_head(head)
  {
    return false;
  }
  let formatted = format_list_inline(items, true, 2, MAX_LINE_CHARS);
  !formatted.ends_with("...")
}

fn format_container_header(items: &[Cirru], focus_idx: usize) -> Option<(String, usize)> {
  if items.is_empty() || focus_idx == 0 {
    return None;
  }
  if let Cirru::Leaf(head) = &items[0] {
    if matches!(head.as_ref(), "defn" | "defmacro") && focus_idx >= 3 && items.len() >= 3 {
      let name = format_cirru_inline(&items[1], false, 1, 32);
      let args = format_cirru_inline(&items[2], false, 1, 32);
      return Some((truncate_chars(&format!("{head} {name} {args}"), MAX_LINE_CHARS), 3));
    }
    if matches!(head.as_ref(), "fn" | "def") && focus_idx >= 2 && items.len() >= 2 {
      let second = format_cirru_inline(&items[1], false, 1, 48);
      return Some((truncate_chars(&format!("{head} {second}"), MAX_LINE_CHARS), 2));
    }
  }
  let head_str = format_cirru_inline(&items[0], true, 1, MAX_LINE_CHARS);
  Some((head_str, 1))
}

fn format_leaf(leaf: &str) -> String {
  cirru_parser::generate_leaf(leaf).replace('\n', "\\n")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
  let count = text.chars().count();
  if count <= max_chars {
    return text.to_owned();
  }
  if max_chars <= 3 {
    return ".".repeat(max_chars);
  }
  let prefix: String = text.chars().take(max_chars - 3).collect();
  format!("{prefix}...")
}

fn format_cirru_inline(node: &Cirru, is_line_root: bool, depth: usize, max_chars: usize) -> String {
  match node {
    Cirru::Leaf(s) => truncate_chars(&format_leaf(s), max_chars),
    Cirru::List(items) => format_list_inline(items, is_line_root, depth, max_chars),
  }
}

fn format_list_inline(items: &[Cirru], is_line_root: bool, depth: usize, max_chars: usize) -> String {
  if items.is_empty() {
    return "()".to_owned();
  }
  if depth == 0 {
    return if is_line_root { "...".to_owned() } else { "(...)".to_owned() };
  }

  let inner_budget = if is_line_root { max_chars } else { max_chars.saturating_sub(2) };
  let mut parts: Vec<String> = Vec::new();
  let mut used = 0usize;
  let mut truncated = false;

  for (idx, item) in items.iter().enumerate() {
    if idx >= MAX_INLINE_ITEMS {
      truncated = true;
      break;
    }
    let sep = usize::from(!parts.is_empty());
    let remaining = inner_budget.saturating_sub(used + sep);
    if remaining < 4 {
      truncated = true;
      break;
    }
    let child_budget = remaining.min(48);
    let piece = format_cirru_inline(item, false, depth - 1, child_budget);
    let piece_len = piece.chars().count();
    let has_more = idx + 1 < items.len();
    let reserve = if has_more { 4 } else { 0 };
    if used + sep + piece_len + reserve > inner_budget {
      if parts.is_empty() {
        parts.push(truncate_chars(&piece, inner_budget.saturating_sub(reserve)));
      }
      truncated = true;
      break;
    }
    used += sep + piece_len;
    parts.push(piece);
  }

  if truncated {
    parts.push("...".to_owned());
  }

  let joined = parts.join(" ");
  if is_line_root { joined } else { format!("({joined})") }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn parse_one(source: &str) -> Cirru {
    cirru_parser::parse(source)
      .expect("fixture should parse")
      .into_iter()
      .next()
      .expect("fixture should contain one top-level form")
  }

  #[test]
  fn renders_nested_expr_with_surrounding_siblings() {
    let root = parse_one("defn demo (x)\n  println |before\n  + x |bad\n  println |after");
    let snippet = render_cirru_coord_snippet(&root, &[4]).expect("snippet should render");
    let lines: Vec<&str> = snippet.lines().collect();
    assert!(lines.len() >= 3 && lines.len() <= 5, "snippet:\n{snippet}");
    assert_eq!(lines[0], "defn demo (x)");
    assert!(snippet.contains("println |before"), "snippet:\n{snippet}");
    assert!(snippet.contains("+ x |bad  <--"), "snippet:\n{snippet}");
    assert!(snippet.contains("println |after"), "snippet:\n{snippet}");
  }

  #[test]
  fn renders_leaf_target_with_enclosing_call_context() {
    let root = parse_one("defn add (a b)\n  let\n      x (+ a 1)\n    + x |bad");
    // [3] = let, [3, 2] = (+ x |bad), [3, 2, 2] = |bad
    let snippet = render_cirru_coord_snippet(&root, &[3, 2, 2]).expect("snippet should render");
    let lines: Vec<&str> = snippet.lines().collect();
    assert!(lines.len() >= 3 && lines.len() <= 5, "snippet:\n{snippet}");
    assert_eq!(lines[0], "defn add (a b)");
    assert!(snippet.contains("let"), "snippet:\n{snippet}");
    assert!(snippet.contains("+ x |bad  <-- |bad"), "snippet:\n{snippet}");
  }

  #[test]
  fn truncates_deep_and_wide_subtrees_safely() {
    let wide_items: Vec<Cirru> = (0..40).map(|i| Cirru::leaf(format!("arg-{i}"))).collect();
    let deep = (0..12).fold(Cirru::leaf("innermost"), |acc, i| {
      Cirru::List(vec![Cirru::leaf(format!("wrap-{i}")), acc])
    });
    let root = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf("huge"),
      Cirru::List(vec![]),
      Cirru::List(wide_items),
      deep,
    ]);
    let snippet = render_cirru_coord_snippet(&root, &[4]).expect("snippet should render");
    let lines: Vec<&str> = snippet.lines().collect();
    assert!(lines.len() <= 5, "snippet:\n{snippet}");
    assert!(snippet.contains("..."), "expected truncation ellipsis:\n{snippet}");
    assert!(snippet.contains("<--"), "expected pointer:\n{snippet}");
    for line in lines {
      assert!(line.chars().count() <= 120, "line too long ({}): {line}", line.chars().count());
    }
  }

  #[test]
  fn returns_none_for_empty_or_invalid_coords() {
    let root = parse_one("defn demo (x)\n  + x 1");
    assert_eq!(render_cirru_coord_snippet(&root, &[]), None);
    assert_eq!(render_cirru_coord_snippet(&root, &[99]), None);
    assert_eq!(render_cirru_coord_snippet(&root, &[0, 0]), None);
    assert_eq!(render_cirru_coord_snippet(&root, &[3, 10]), None);
  }
}
