use super::{DiffNode, DiffStatus, ProgramDiffEvidence, ProgramDiffStats, SemanticChange};
use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot::{CodeEntry, Snapshot};
use md5::{Digest, Md5};
use std::collections::BTreeSet;
use std::sync::Arc;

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

pub(super) fn collect_semantic_evidence(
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
pub(super) struct SchemaChange {
  pub(super) widened: Vec<String>,
  pub(super) narrowed: Vec<String>,
}

impl SchemaChange {
  pub(super) fn direction(&self) -> &'static str {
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

pub(super) fn compare_schema(old: &Arc<CalcitTypeAnnotation>, new: &Arc<CalcitTypeAnnotation>) -> SchemaChange {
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
