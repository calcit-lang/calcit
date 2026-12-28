//! Source-to-preprocessed AST correlation, expected type inference, and
//! path formatting helpers for `query type-at` and static consumers.

#[cfg(test)]
use crate::cli_handlers::common::parse_path;
use crate::cli_handlers::edit::navigate_to_path;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, CalcitFnTypeAnnotation};
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use std::sync::Arc;

#[cfg(test)]
pub(in super::super) fn parse_type_at_path(raw: &str) -> Result<Vec<usize>, String> {
  let path = raw.strip_prefix("code").unwrap_or(raw);
  parse_path(path)
}

pub(in super::super) fn semantic_code_path(path: &[usize]) -> String {
  if path.is_empty() {
    "code".to_owned()
  } else {
    format!("code@{}", path.iter().map(usize::to_string).collect::<Vec<_>>().join("."))
  }
}

pub fn format_cirru_expression(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(value) => cirru_parser::generate_leaf(value),
    Cirru::List(_) => cirru_parser::format(std::slice::from_ref(node), true.into())
      .map(|text| text.trim().to_owned())
      .unwrap_or_else(|_| format!("{node:?}")),
  }
}

fn calcit_direct_source_path(node: &Calcit, namespace: &str, definition: &str) -> Option<Vec<usize>> {
  let location = node.get_location()?;
  if location.ns.as_ref() != namespace || location.def.as_ref() != definition {
    return None;
  }
  Some(location.coord.iter().map(|idx| *idx as usize).collect())
}

/// Recover the source path represented by a preprocessed expression. Imports, procs and literals
/// do not carry locations, so list paths are derived from the nearest direct child that does.
/// Reader shorthand such as `'T` or `@x` expands one leaf into a two-item list whose located
/// child keeps the leaf's own coordinate, so that list takes the coordinate unchanged.
pub(in super::super) fn calcit_expression_source_path(
  node: &Calcit,
  source: &Cirru,
  namespace: &str,
  definition: &str,
) -> Option<Vec<usize>> {
  if let Some(path) = calcit_direct_source_path(node, namespace, definition) {
    return Some(path);
  }
  let Calcit::List(items) = node else {
    return None;
  };
  for (index, child) in items.iter().enumerate() {
    if let Some(mut child_path) = calcit_expression_source_path(child, source, namespace, definition) {
      let reader_expansion = items.len() == 2
        && index == 1
        && calcit_direct_source_path(child, namespace, definition).is_some()
        && source_leaf_expands_to_list(source, &child_path, namespace, definition);
      if !reader_expansion {
        child_path.pop();
      }
      return Some(child_path);
    }
  }
  None
}

fn source_leaf_expands_to_list(source: &Cirru, path: &[usize], namespace: &str, definition: &str) -> bool {
  matches!(navigate_to_path(source, path), Ok(leaf @ Cirru::Leaf(_))
    if matches!(code_to_calcit(&leaf, namespace, definition, vec![]), Ok(Calcit::List(_))))
}

pub(crate) fn find_preprocessed_node_at_path<'a>(
  node: &'a Calcit,
  source: &Cirru,
  namespace: &str,
  definition: &str,
  target_path: &[usize],
  target_is_list: bool,
) -> Option<&'a Calcit> {
  let shape_matches = matches!(node, Calcit::List(_)) == target_is_list;
  if shape_matches
    && calcit_expression_source_path(node, source, namespace, definition)
      .as_deref()
      .is_some_and(|path| path == target_path)
  {
    return Some(node);
  }

  if let Calcit::List(items) = node {
    for child in items.iter() {
      if let Some(found) = find_preprocessed_node_at_path(child, source, namespace, definition, target_path, target_is_list) {
        return Some(found);
      }
    }
  }
  None
}

#[derive(Debug, Clone)]
struct StaticCallableSignature {
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  rest_type: Option<Arc<CalcitTypeAnnotation>>,
}

impl StaticCallableSignature {
  fn from_fn_annotation(annotation: &CalcitFnTypeAnnotation) -> Self {
    Self {
      arg_types: annotation.arg_types.clone(),
      rest_type: annotation.rest_type.clone(),
    }
  }

  fn expected_arg(&self, index: usize) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(value) = self.arg_types.get(index) {
      return match value.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => Some(inner.clone()),
        _ => Some(value.clone()),
      };
    }
    self.rest_type.clone().or_else(|| {
      self.arg_types.last().and_then(|value| match value.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => Some(inner.clone()),
        _ => None,
      })
    })
  }
}

fn callable_signature_from_head(head: &Calcit) -> Option<StaticCallableSignature> {
  match head {
    Calcit::Proc(proc) => {
      let signature = proc.get_type_signature()?;
      Some(StaticCallableSignature {
        arg_types: signature.arg_types.clone(),
        rest_type: None,
      })
    }
    Calcit::Fn { info, .. } => Some(StaticCallableSignature {
      arg_types: info.arg_types.clone(),
      rest_type: info.rest_type.clone(),
    }),
    Calcit::Local(local) => local
      .type_info
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    Calcit::Import(import) => program::lookup_def_schema(&import.ns, &import.def)
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    Calcit::Symbol { sym, info, .. } => program::lookup_def_schema(&info.at_ns, sym)
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    _ => None,
  }
}

/// Infer the type required by the target's parent context and describe the
/// source of that expectation for diagnostics.
pub(in super::super) fn expected_type_at_path(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  namespace: &str,
  definition: &str,
  target_path: &[usize],
) -> Option<(Arc<CalcitTypeAnnotation>, String)> {
  let (&target_index, parent_path) = target_path.split_last()?;
  let parent_node = navigate_to_path(&entry.code, parent_path).ok()?;
  let Cirru::List(parent_items) = parent_node else {
    return None;
  };
  let head_name = parent_items.first().and_then(|head| match head {
    Cirru::Leaf(name) => Some(name.as_ref()),
    Cirru::List(_) => None,
  });

  if parent_path.is_empty()
    && matches!(head_name, Some("defn" | "fn"))
    && target_index == parent_items.len().saturating_sub(1)
    && let CalcitTypeAnnotation::Fn(annotation) = entry.schema.as_ref()
  {
    return Some((annotation.return_type.clone(), "definition return schema".to_owned()));
  }
  if matches!(head_name, Some("if" | "&if")) && target_index == 1 {
    return Some((Arc::new(CalcitTypeAnnotation::Bool), "if condition".to_owned()));
  }
  if matches!(head_name, Some("if" | "&if")) && matches!(target_index, 2 | 3) {
    return expected_type_at_path(entry, processed_root, namespace, definition, parent_path)
      .map(|(expected, source)| (expected, format!("if branch inherited from {source}")));
  }

  let processed_parent = processed_root.and_then(|root| {
    find_preprocessed_node_at_path(root, &entry.code, namespace, definition, parent_path, true).and_then(|node| match node {
      Calcit::List(items) => Some(items),
      _ => None,
    })
  })?;

  if matches!(
    processed_parent.first(),
    Some(Calcit::Syntax(calcit_core::CalcitSyntax::AssertType, _))
  ) && target_index == 1
    && let Some(type_form) = processed_parent.get(2)
  {
    return Some((
      CalcitTypeAnnotation::parse_type_annotation_form(type_form),
      "assert-type annotation".to_owned(),
    ));
  }

  let signature = callable_signature_from_head(processed_parent.first()?)?;
  let arg_index = target_index.checked_sub(1)?;
  signature
    .expected_arg(arg_index)
    .map(|expected| (expected, "callable parameter".to_owned()))
}

/// Prefer processed static evidence. Unresolved source symbols cannot borrow
/// a same-named global schema.
pub(crate) fn infer_type_at_target(source: &Calcit, processed: Option<&Calcit>) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Calcit::Symbol { .. } = source {
    // A source symbol has no lexical resolution. A same-named definition is
    // not evidence when preprocessing failed or could not correlate the node.
    return processed
      .filter(|node| !matches!(node, Calcit::Symbol { .. }))
      .and_then(runner::preprocess::infer_static_type_from_expr);
  }
  processed
    .and_then(runner::preprocess::infer_static_type_from_expr)
    .or_else(|| runner::preprocess::infer_static_type_from_expr(source))
}

/// Reuse type-at's lexical evidence for a read-only source inventory. A lowered
/// child is not evidence for a source call; calls need a unique compiler trace.
pub fn source_expression_type_at(
  root: &Cirru,
  source: &Cirru,
  namespace: &str,
  definition: &str,
  path: &[usize],
  evidence: &[runner::preprocess::SourceExpressionEvidence],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(expression) = runner::preprocess::unique_source_expression_at_path(evidence, namespace, definition, path) {
    return expression.inferred_type.clone();
  }
  if matches!(source, Cirru::List(_)) {
    return None;
  }
  let source = code_to_calcit(
    source,
    namespace,
    definition,
    path.iter().map(|index| u16::try_from(*index)).collect::<Result<Vec<_>, _>>().ok()?,
  )
  .ok()?;
  if matches!(source, Calcit::List(_)) {
    return None;
  }
  let compiled = program::lookup_compiled_def(namespace, definition);
  let processed = compiled
    .as_ref()
    .and_then(|compiled| find_preprocessed_node_at_path(&compiled.preprocessed_code, root, namespace, definition, path, false));
  infer_type_at_target(&source, processed)
}
