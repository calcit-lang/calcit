//! All-bindings collector, return type inference, and human renderer for
//! `query type-at --all-bindings`.

use super::super::SemanticQueryEnvelope;
use super::correlate::semantic_code_path;
use super::models::{AllBindingsEntry, NarrowedBindingEntry, TypeAtAllBindingsData};
use super::resolve::format_type_query_annotation;
use crate::cli_handlers::edit::navigate_to_path;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::Calcit;
use calcit_core::runner;
use calcit_core::snapshot;
use cirru_parser::Cirru;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

fn is_source_binding_local(entry_code: &Cirru, namespace: &str, definition: &str, local: &calcit_core::calcit::CalcitLocal) -> bool {
  if local.info.at_ns.as_ref() != namespace || local.info.at_def.as_ref() != definition {
    return false;
  }
  let Some(coord) = local.location.as_ref() else {
    return false;
  };
  let path = coord.iter().map(|idx| usize::from(*idx)).collect::<Vec<_>>();
  matches!(navigate_to_path(entry_code, &path), Ok(Cirru::Leaf(leaf)) if leaf.as_ref() == local.sym.as_ref())
}

fn is_let_binding_position(entry_code: &Cirru, coord: &[u16]) -> bool {
  if coord.len() < 2 {
    return false;
  }
  let path: Vec<usize> = coord.iter().map(|idx| usize::from(*idx)).collect();
  if *path.last().unwrap_or(&1) != 0 {
    return false;
  }
  let pair_parent = &path[..path.len() - 1];
  if let Some((_, grandparent)) = pair_parent.split_last()
    && let Ok(Cirru::List(items)) = navigate_to_path(entry_code, grandparent)
    && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "&let" | "let"))
  {
    return true;
  }
  if pair_parent.len() >= 2
    && let Some((_, bindings_parent)) = pair_parent.split_last()
    && let Some((_, let_form)) = bindings_parent.split_last()
    && let Ok(Cirru::List(items)) = navigate_to_path(entry_code, let_form)
    && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "let" | "let-sugar"))
  {
    return true;
  }
  false
}

fn format_local_path(local: &calcit_core::calcit::CalcitLocal) -> Option<String> {
  local
    .location
    .as_ref()
    .map(|coord| semantic_code_path(&coord.iter().map(|idx| usize::from(*idx)).collect::<Vec<_>>()))
}

pub(super) struct AllBindingsCollector<'a> {
  entry_code: &'a Cirru,
  namespace: &'a str,
  definition: &'a str,
  pub(super) parameters: Vec<AllBindingsEntry>,
  pub(super) locals: Vec<AllBindingsEntry>,
  pub(super) narrowed: Vec<NarrowedBindingEntry>,
  seen_locals: HashSet<(String, Option<String>)>,
  seen_narrowed: HashSet<(String, String, Option<String>)>,
  scope: BTreeMap<String, String>,
}

impl<'a> AllBindingsCollector<'a> {
  pub(super) fn new(entry_code: &'a Cirru, namespace: &'a str, definition: &'a str) -> Self {
    Self {
      entry_code,
      namespace,
      definition,
      parameters: Vec::new(),
      locals: Vec::new(),
      narrowed: Vec::new(),
      seen_locals: HashSet::new(),
      seen_narrowed: HashSet::new(),
      scope: BTreeMap::new(),
    }
  }

  fn record_local(&mut self, local: &calcit_core::calcit::CalcitLocal) -> Result<String, String> {
    let rendered = format_type_query_annotation(local.type_info.as_ref())?;
    let path = format_local_path(local);
    let key = (local.sym.to_string(), path.clone());
    if self.seen_locals.insert(key) {
      self.locals.push(AllBindingsEntry {
        name: local.sym.to_string(),
        r#type: rendered.clone(),
        path,
      });
    }
    Ok(rendered)
  }

  fn record_narrowed(&mut self, name: &str, narrowed_type: &str, from_type: &str, path: Option<String>) {
    let key = (name.to_owned(), narrowed_type.to_owned(), path.clone());
    if self.seen_narrowed.insert(key) {
      self.narrowed.push(NarrowedBindingEntry {
        name: name.to_owned(),
        r#type: narrowed_type.to_owned(),
        from_type: from_type.to_owned(),
        path,
      });
    }
  }

  pub(super) fn walk(&mut self, node: &Calcit, is_root: bool) -> Result<(), String> {
    match node {
      Calcit::List(items) => {
        if let Some(Calcit::Syntax(
          calcit_core::CalcitSyntax::Defn
          | calcit_core::CalcitSyntax::Defmacro
          | calcit_core::CalcitSyntax::DefWasmExport
          | calcit_core::CalcitSyntax::DefWasmImport,
          _,
        )) = items.first()
        {
          let mut saved: Vec<(String, Option<String>)> = Vec::new();
          if let Some(Calcit::List(params)) = items.get(2) {
            for param in params.iter() {
              if let Calcit::Local(local) = param {
                let rendered = format_type_query_annotation(local.type_info.as_ref())?;
                let path = format_local_path(local);
                if is_root {
                  self.parameters.push(AllBindingsEntry {
                    name: local.sym.to_string(),
                    r#type: rendered.clone(),
                    path,
                  });
                } else if is_source_binding_local(self.entry_code, self.namespace, self.definition, local) {
                  let _ = self.record_local(local)?;
                }
                let prev = self.scope.insert(local.sym.to_string(), rendered);
                saved.push((local.sym.to_string(), prev));
              }
            }
          }
          for body_expr in items.iter().skip(3) {
            self.walk(body_expr, false)?;
          }
          for (name, prev) in saved.into_iter().rev() {
            match prev {
              Some(v) => {
                self.scope.insert(name, v);
              }
              None => {
                self.scope.remove(&name);
              }
            }
          }
          return Ok(());
        }

        if matches!(items.first(), Some(Calcit::Syntax(calcit_core::CalcitSyntax::CoreLet, _)))
          && let Some(Calcit::List(pair)) = items.get(1)
          && let Some(Calcit::Local(local)) = pair.first()
        {
          if let Some(init_expr) = pair.get(1) {
            self.walk(init_expr, false)?;
          }
          let is_narrowing_rebind = matches!(
            pair.get(1),
            Some(Calcit::Local(prev)) if prev.sym == local.sym
          );
          let rendered = format_type_query_annotation(local.type_info.as_ref())?;
          let mut saved_scope: Option<(String, Option<String>)> = None;
          let is_non_let_narrowing = !is_narrowing_rebind
            && self.scope.contains_key(local.sym.as_ref())
            && !local
              .location
              .as_ref()
              .is_some_and(|coord| is_let_binding_position(self.entry_code, coord));

          if is_narrowing_rebind || is_non_let_narrowing {
            if let Some(outer_type) = self.scope.get(local.sym.as_ref()).cloned()
              && outer_type != rendered
              && !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
            {
              self.record_narrowed(local.sym.as_ref(), &rendered, &outer_type, format_local_path(local));
              let prev = self.scope.insert(local.sym.to_string(), rendered);
              saved_scope = Some((local.sym.to_string(), prev));
            }
          } else if is_source_binding_local(self.entry_code, self.namespace, self.definition, local) {
            let _ = self.record_local(local)?;
            let prev = self.scope.insert(local.sym.to_string(), rendered);
            saved_scope = Some((local.sym.to_string(), prev));
          }

          for body_expr in items.iter().skip(2) {
            self.walk(body_expr, false)?;
          }

          if let Some((name, prev)) = saved_scope {
            match prev {
              Some(v) => {
                self.scope.insert(name, v);
              }
              None => {
                self.scope.remove(&name);
              }
            }
          }
          return Ok(());
        }

        for child in items.iter() {
          self.walk(child, false)?;
        }
      }
      Calcit::Local(local) => {
        if is_source_binding_local(self.entry_code, self.namespace, self.definition, local)
          && !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
          && let Some(outer_type) = self.scope.get(local.sym.as_ref()).cloned()
        {
          let rendered = format_type_query_annotation(local.type_info.as_ref())?;
          if rendered != outer_type {
            self.record_narrowed(local.sym.as_ref(), &rendered, &outer_type, format_local_path(local));
          }
        }
      }
      _ => {}
    }
    Ok(())
  }
}

pub(super) fn infer_definition_return_type(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
) -> Result<(Option<String>, Option<String>), String> {
  let declared_return_type = if !snapshot::schema_annotation_is_missing(&entry.schema)
    && let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref()
  {
    Some(format_type_query_annotation(fn_annot.return_type.as_ref())?)
  } else {
    None
  };

  let inferred_annotation = processed_root.and_then(|root| match root {
    Calcit::List(items)
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          calcit_core::CalcitSyntax::Defn
            | calcit_core::CalcitSyntax::Defmacro
            | calcit_core::CalcitSyntax::DefWasmExport
            | calcit_core::CalcitSyntax::DefWasmImport,
          _,
        ))
      ) && items.len() >= 4 =>
    {
      items.iter().last().and_then(runner::preprocess::infer_static_type_from_expr)
    }
    other => runner::preprocess::infer_static_type_from_expr(other),
  });

  let inferred_rendered = inferred_annotation
    .as_ref()
    .map(|annotation| format_type_query_annotation(annotation.as_ref()))
    .transpose()?;
  let return_type = inferred_rendered.or_else(|| declared_return_type.clone());
  Ok((return_type, declared_return_type))
}

pub(super) fn render_type_at_all_bindings_human(envelope: &SemanticQueryEnvelope<TypeAtAllBindingsData>) -> String {
  let data = &envelope.data;
  let mut out = String::new();
  let _ = writeln!(&mut out, "# All bindings for `{}`\n", data.id);
  let _ = writeln!(&mut out, "- Revision: `{}`", envelope.revision);
  match (&data.return_type, &data.declared_return_type) {
    (Some(inferred), Some(declared)) if inferred != declared => {
      let _ = writeln!(&mut out, "- Return type: `{inferred}` (declared: `{declared}`)");
    }
    (Some(inferred), _) => {
      let _ = writeln!(&mut out, "- Return type: `{inferred}`");
    }
    (None, Some(declared)) => {
      let _ = writeln!(&mut out, "- Return type: `unknown` (declared: `{declared}`)");
    }
    (None, None) => {
      let _ = writeln!(&mut out, "- Return type: `unknown`");
    }
  }

  let _ = writeln!(&mut out, "\n## Parameters\n");
  if data.parameters.is_empty() {
    let _ = writeln!(&mut out, "_None._");
  } else {
    for param in &data.parameters {
      let location = param.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}`{}", param.name, param.r#type, location);
    }
  }

  let _ = writeln!(&mut out, "\n## Locals\n");
  if data.locals.is_empty() {
    let _ = writeln!(&mut out, "_None._");
  } else {
    for local in &data.locals {
      let location = local.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}`{}", local.name, local.r#type, location);
    }
  }

  if !data.narrowed.is_empty() {
    let _ = writeln!(&mut out, "\n## Narrowed bindings\n");
    for item in &data.narrowed {
      let location = item.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}` → `{}`{}", item.name, item.from_type, item.r#type, location);
    }
  }

  if !envelope.diagnostics.is_empty() {
    let _ = writeln!(&mut out, "\n## Diagnostics\n\nCount: {}.", envelope.diagnostics.len());
    for diagnostic in &envelope.diagnostics {
      let location = diagnostic.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(
        &mut out,
        "- **{}** `{}`{}: {}",
        diagnostic.severity, diagnostic.code, location, diagnostic.message
      );
    }
  }

  out
}
