//! Markdown frontmatter and knowledge-metadata parsing for documentation files.

use serde::{Deserialize, Serialize};

const VALID_DOC_CATEGORIES: &[&str] = &[
  "run",
  "features",
  "installation",
  "data",
  "intro",
  "syntax",
  "tools",
  "ecosystem",
  "reference",
  "docs",
];

#[derive(Debug, Clone)]
pub struct GuideDoc {
  pub(super) filename: String,
  pub(super) path: String,
  pub(super) content: String,
  pub(super) scope: GuideDocScope,
  pub(super) frontmatter: GuideDocFrontmatter,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GuideDocFrontmatter {
  pub(super) title: Option<String>,
  pub(super) summary: Option<String>,
  pub(super) scope: Option<String>,
  pub(super) kind: Option<String>,
  pub(super) category: Option<String>,
  pub(super) aliases: Vec<String>,
  pub(super) entry_for: Vec<String>,
  pub(super) code_refs: Vec<String>,
}

/// Structured knowledge metadata kept separate from the legacy search metadata.
///
/// This lets existing `GuideDoc` callers remain source-compatible while the
/// knowledge-index schema grows independently from the original frontmatter
/// ranking fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub(crate) struct DocKnowledgeMetadata {
  pub title: Option<String>,
  pub summary: Option<String>,
  pub id: Option<String>,
  pub code_refs: Vec<String>,
  pub parent: Option<String>,
  pub related: Vec<String>,
  pub requires: Vec<String>,
  pub leads_to: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GuideDocScope {
  Core,
  Module(String),
}

impl GuideDocScope {
  pub(super) fn label(&self) -> &str {
    match self {
      GuideDocScope::Core => "calcit",
      GuideDocScope::Module(name) => name.as_str(),
    }
  }

  pub(super) fn module_name(&self) -> Option<&str> {
    match self {
      GuideDocScope::Core => None,
      GuideDocScope::Module(name) => Some(name.as_str()),
    }
  }
}

impl GuideDoc {
  pub(super) fn display_title(&self) -> String {
    let base_title = self.frontmatter.title.as_deref().unwrap_or(&self.filename);
    match &self.scope {
      GuideDocScope::Core => base_title.to_string(),
      GuideDocScope::Module(module) => format!("{base_title} [module:{module}]"),
    }
  }
}

pub(super) fn parse_guide_doc(filename: String, path: String, raw_content: &str, scope: GuideDocScope) -> Result<GuideDoc, String> {
  let (frontmatter, content) = parse_doc_frontmatter(raw_content);
  validate_doc_frontmatter(&path, &frontmatter)?;
  Ok(GuideDoc {
    filename,
    path,
    content,
    scope,
    frontmatter,
  })
}

fn trim_frontmatter_value(raw: &str) -> String {
  let value = raw.trim();
  if value.len() >= 2 {
    let first = value.chars().next().unwrap_or_default();
    let last = value.chars().last().unwrap_or_default();
    if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
      return value[1..value.len() - 1].to_string();
    }
  }
  value.to_string()
}

pub(super) fn validate_doc_frontmatter(path: &str, frontmatter: &GuideDocFrontmatter) -> Result<(), String> {
  if let Some(category) = frontmatter.category.as_deref()
    && !VALID_DOC_CATEGORIES.contains(&category)
  {
    return Err(format!(
      "Invalid frontmatter category '{category}' in {path}. Use one of: {}. See docs/docs-indexing.md.",
      VALID_DOC_CATEGORIES.join(", ")
    ));
  }

  Ok(())
}

pub(super) fn parse_doc_frontmatter(raw: &str) -> (GuideDocFrontmatter, String) {
  if !raw.starts_with("---\n") {
    return (GuideDocFrontmatter::default(), raw.to_string());
  }

  let mut frontmatter = GuideDocFrontmatter::default();
  let mut body_lines = Vec::new();
  let mut in_frontmatter = true;
  let mut saw_closing = false;
  let mut active_list: Option<&str> = None;

  for (index, line) in raw.lines().enumerate() {
    if index == 0 {
      continue;
    }

    if in_frontmatter {
      if line.trim() == "---" {
        in_frontmatter = false;
        saw_closing = true;
        active_list = None;
        continue;
      }

      let trimmed = line.trim();
      if let Some(item) = trimmed.strip_prefix("- ") {
        let value = trim_frontmatter_value(item);
        match active_list {
          Some("aliases") => frontmatter.aliases.push(value),
          Some("entry_for") => frontmatter.entry_for.push(value),
          Some("code_refs") => frontmatter.code_refs.push(value),
          _ => {}
        }
        continue;
      }

      if let Some((key, value)) = trimmed.split_once(':') {
        let key = key.trim();
        let value = value.trim();
        active_list = None;
        match key {
          "title" => frontmatter.title = Some(trim_frontmatter_value(value)),
          "summary" => frontmatter.summary = Some(trim_frontmatter_value(value)),
          "scope" => frontmatter.scope = Some(trim_frontmatter_value(value)),
          "kind" => frontmatter.kind = Some(trim_frontmatter_value(value)),
          "category" => frontmatter.category = Some(trim_frontmatter_value(value)),
          "aliases" if value.is_empty() => active_list = Some("aliases"),
          "entry_for" if value.is_empty() => active_list = Some("entry_for"),
          "code_ref" => frontmatter.code_refs.push(trim_frontmatter_value(value)),
          "code_refs" if value.is_empty() => active_list = Some("code_refs"),
          "aliases" => frontmatter.aliases.push(trim_frontmatter_value(value)),
          "entry_for" => frontmatter.entry_for.push(trim_frontmatter_value(value)),
          "code_refs" => frontmatter.code_refs.push(trim_frontmatter_value(value)),
          _ => {}
        }
        continue;
      }

      active_list = None;
    } else {
      body_lines.push(line);
    }
  }

  if !saw_closing {
    return (GuideDocFrontmatter::default(), raw.to_string());
  }

  let body = body_lines.join("\n").trim_start_matches('\n').to_string();
  (frontmatter, body)
}

/// Parse the stable, graph-oriented part of document frontmatter.
///
/// This parser intentionally accepts only the first version of the schema;
/// unknown fields remain ignored by the legacy parser and can be added later
/// under an extension namespace without changing current search behavior.
pub(crate) fn parse_doc_knowledge_metadata(raw: &str) -> DocKnowledgeMetadata {
  if !raw.starts_with("---\n") {
    return DocKnowledgeMetadata::default();
  }

  let mut metadata = DocKnowledgeMetadata::default();
  let mut active_list: Option<&str> = None;
  let mut saw_closing = false;

  for (index, line) in raw.lines().enumerate() {
    if index == 0 {
      continue;
    }
    if line.trim() == "---" {
      saw_closing = true;
      break;
    }

    let trimmed = line.trim();
    if let Some(item) = trimmed.strip_prefix("- ") {
      let value = trim_frontmatter_value(item);
      match active_list {
        Some("related") => metadata.related.push(value),
        Some("requires") => metadata.requires.push(value),
        Some("leads_to") => metadata.leads_to.push(value),
        Some("code_refs") => metadata.code_refs.push(value),
        _ => {}
      }
      continue;
    }

    let Some((key, value)) = trimmed.split_once(':') else {
      active_list = None;
      continue;
    };
    let key = key.trim();
    let value = value.trim();
    active_list = None;
    match key {
      "title" => metadata.title = Some(trim_frontmatter_value(value)),
      "summary" => metadata.summary = Some(trim_frontmatter_value(value)),
      "id" => metadata.id = Some(trim_frontmatter_value(value)),
      "code_ref" => metadata.code_refs.push(trim_frontmatter_value(value)),
      "code_refs" if value.is_empty() => active_list = Some("code_refs"),
      "code_refs" => metadata.code_refs.push(trim_frontmatter_value(value)),
      "parent" => metadata.parent = Some(trim_frontmatter_value(value)),
      "related" if value.is_empty() => active_list = Some("related"),
      "requires" if value.is_empty() => active_list = Some("requires"),
      "leads_to" if value.is_empty() => active_list = Some("leads_to"),
      "related" => metadata.related.push(trim_frontmatter_value(value)),
      "requires" => metadata.requires.push(trim_frontmatter_value(value)),
      "leads_to" => metadata.leads_to.push(trim_frontmatter_value(value)),
      _ => {}
    }
  }

  if saw_closing { metadata } else { DocKnowledgeMetadata::default() }
}
