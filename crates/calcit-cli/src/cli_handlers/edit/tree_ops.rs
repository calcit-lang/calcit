use cirru_parser::Cirru;

use super::super::common::format_path;
use super::super::tree_mutation::TreeOperation;

/// Process a node by replacing placeholders with references to original node or its branches
pub(crate) fn process_node_with_references(
  node: &Cirru,
  references: &std::collections::BTreeMap<String, Cirru>,
) -> Result<Cirru, String> {
  match node {
    Cirru::Leaf(s) => {
      // Check if this leaf matches any of the placeholders
      if let Some(replacement) = references.get(s.as_ref()) {
        return Ok(replacement.clone());
      }
      Ok(node.clone())
    }
    Cirru::List(items) => {
      let processed_items: Result<Vec<Cirru>, String> =
        items.iter().map(|item| process_node_with_references(item, references)).collect();
      Ok(Cirru::List(processed_items?))
    }
  }
}

pub(crate) fn apply_operation_at_path(
  code: &Cirru,
  path: &[usize],
  operation: TreeOperation,
  new_node: Option<&Cirru>,
) -> Result<Cirru, String> {
  if path.is_empty() {
    // Operating on root
    return match operation {
      TreeOperation::Replace => {
        let node = new_node.ok_or("Code input required for replace operation")?;
        Ok(node.clone())
      }
      TreeOperation::Delete => Err("Cannot delete root node".to_string()),
      _ => Err(format!(
        "`{}` is not supported at the definition root; use a non-empty --path",
        operation.command_form()
      )),
    };
  }

  // Navigate to parent and operate on child
  apply_operation_recursive(code, path, 0, operation, new_node)
}

fn apply_operation_recursive(
  code: &Cirru,
  path: &[usize],
  depth: usize,
  operation: TreeOperation,
  new_node: Option<&Cirru>,
) -> Result<Cirru, String> {
  match code {
    Cirru::Leaf(_) => Err(format!("Cannot navigate into leaf node at depth {depth}")),
    Cirru::List(items) => {
      let idx = path[depth];
      if idx >= items.len() {
        return Err(format!("Path index {} out of bounds (list has {} items)", idx, items.len()));
      }

      if depth == path.len() - 1 {
        // At target position, apply operation
        let mut new_items = items.clone();

        match operation {
          TreeOperation::Delete => {
            new_items.remove(idx);
          }
          TreeOperation::Replace => {
            let newn = new_node.ok_or("Code input required for replace operation")?;
            new_items[idx] = newn.clone();
          }
          TreeOperation::InsertBefore => {
            let newn = new_node.ok_or_else(|| format!("Code input required for `{}`", TreeOperation::InsertBefore.command_form()))?;
            new_items.insert(idx, newn.clone());
          }
          TreeOperation::InsertAfter => {
            let newn = new_node.ok_or_else(|| format!("Code input required for `{}`", TreeOperation::InsertAfter.command_form()))?;
            new_items.insert(idx + 1, newn.clone());
          }
          TreeOperation::InsertChild => {
            // Insert as first child of the node at idx
            let newn = new_node.ok_or_else(|| format!("Code input required for `{}`", TreeOperation::InsertChild.command_form()))?;
            match &new_items[idx] {
              Cirru::List(children) => {
                let mut new_children = vec![newn.clone()];
                new_children.extend(children.clone());
                new_items[idx] = Cirru::List(new_children);
              }
              Cirru::Leaf(_) => {
                return Err("Cannot insert child into leaf node".to_string());
              }
            }
          }
          TreeOperation::AppendChild => {
            // Insert as last child of the node at idx
            let newn = new_node.ok_or_else(|| format!("Code input required for `{}`", TreeOperation::AppendChild.command_form()))?;
            match &new_items[idx] {
              Cirru::List(children) => {
                let mut new_children = children.clone();
                new_children.push(newn.clone());
                new_items[idx] = Cirru::List(new_children);
              }
              Cirru::Leaf(_) => {
                return Err("Cannot append child to leaf node".to_string());
              }
            }
          }
          TreeOperation::SwapNextSibling => {
            // Swap current node with next sibling
            if idx + 1 >= new_items.len() {
              return Err(format!("Cannot swap: no next sibling at index {idx}"));
            }
            new_items.swap(idx, idx + 1);
          }
          TreeOperation::SwapPrevSibling => {
            // Swap current node with previous sibling
            if idx == 0 {
              return Err("Cannot swap: no previous sibling at index 0".to_string());
            }
            new_items.swap(idx - 1, idx);
          }
        }

        Ok(Cirru::List(new_items))
      } else {
        // Continue navigating
        let mut new_items = items.clone();
        new_items[idx] = apply_operation_recursive(&items[idx], path, depth + 1, operation, new_node)?;
        Ok(Cirru::List(new_items))
      }
    }
  }
}

pub(crate) fn navigate_to_path(code: &Cirru, path: &[usize]) -> Result<Cirru, String> {
  if path.is_empty() {
    return Ok(code.clone());
  }

  let mut current = code;
  for (depth, &idx) in path.iter().enumerate() {
    match current {
      Cirru::Leaf(_) => {
        let partial = format_path(&path[..depth]);
        return Err(format!(
          "Cannot navigate into leaf node at depth {depth}\n   Valid path stops at: {}\n   Tip: Use 'calcit tree show --path {}' to explore the tree structure (use dot-separated indices, e.g. '@2.1.0')",
          format_path(&path[..depth]),
          partial,
        ));
      }
      Cirru::List(items) => {
        if idx >= items.len() {
          let partial = format_path(&path[..depth]);
          return Err(format!(
            "Path index {} out of bounds at depth {} (list has {} items)\n   Attempted path: {}\n   Valid path up to: {}\n   Valid index range at this level: 0-{}\n   Tip: Use 'calcit tree show --path {}' to see available children",
            idx,
            depth,
            items.len(),
            format_path(path),
            format_path(&path[..depth]),
            items.len().saturating_sub(1),
            partial,
          ));
        }
        current = &items[idx];
      }
    }
  }

  Ok(current.clone())
}

// ═══════════════════════════════════════════════════════════════════════════════
