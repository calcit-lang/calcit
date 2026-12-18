use super::cirru_diff::{SeqEdit, align_sequence, cirru_similarity};
use super::{CirruEditAdvice, CirruEditStrategy, ProgramDiffStats};
use cirru_parser::Cirru;

// A structural-edit suggestion is only useful when a definition is substantial
// enough that locating a smaller subtree saves meaningful work.
const MIN_EDIT_ADVICE_NODES: usize = 32;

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

pub(super) fn count_cirru_nodes(node: &Cirru) -> usize {
  match node {
    Cirru::Leaf(_) => 1,
    Cirru::List(items) => 1 + items.iter().map(count_cirru_nodes).sum::<usize>(),
  }
}
