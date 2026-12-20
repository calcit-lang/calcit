//! Loading core guidebook, embedded, and module documentation sources.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use super::frontmatter::{GuideDoc, GuideDocScope, parse_doc_knowledge_metadata, parse_guide_doc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefinitionDocLink {
  pub id: String,
  pub path: String,
  pub title: Option<String>,
  pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefinitionDocsLookup {
  pub links: Vec<DefinitionDocLink>,
  pub unreadable_files: Vec<(String, String)>,
}

/// Resolve documentation nodes for a definition by scanning markdown
/// frontmatter (`id`, `title`, `summary`, `code_refs`) in memory.
pub(crate) fn lookup_definition_docs(definition: &str) -> Result<DefinitionDocsLookup, String> {
  let sources = load_core_doc_sources()?;
  let mut links = Vec::new();
  let mut seen_ids: HashMap<String, String> = HashMap::new();
  for entry in sources.entries {
    let metadata = parse_doc_knowledge_metadata(&entry.content);
    let Some(id) = metadata.id else {
      continue;
    };
    if let Some(previous_path) = seen_ids.insert(id.clone(), entry.relative_path.clone()) {
      return Err(format!(
        "Duplicate documentation node id '{id}' in '{previous_path}' and '{}'",
        entry.relative_path
      ));
    }
    if id != definition && !metadata.code_refs.iter().any(|reference| reference == definition) {
      continue;
    }
    links.push(DefinitionDocLink {
      id,
      path: entry.relative_path,
      title: metadata.title,
      summary: metadata.summary,
    });
  }
  links.sort_by(|left, right| left.id.cmp(&right.id).then(left.path.cmp(&right.path)));
  links.dedup_by(|left, right| left.id == right.id && left.path == right.path);
  Ok(DefinitionDocsLookup {
    links,
    unreadable_files: sources.unreadable_files,
  })
}

#[cfg(test)]
pub(super) type TestEmbeddedDocsState = Option<Option<Vec<(String, String)>>>;

#[cfg(test)]
thread_local! {
  pub(super) static TEST_HOME_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
  pub(super) static TEST_EMBEDDED_DOCS_OVERRIDE: std::cell::RefCell<TestEmbeddedDocsState> = const { std::cell::RefCell::new(None) };
}

pub(super) fn calcit_home_dir() -> Result<PathBuf, String> {
  #[cfg(test)]
  if let Some(override_dir) = TEST_HOME_OVERRIDE.with(|slot| slot.borrow().clone()) {
    return Ok(override_dir);
  }
  std::env::var("HOME")
    .map(PathBuf::from)
    .map_err(|_| "Unable to get HOME environment variable".to_string())
}

fn get_guidebook_dir() -> Result<PathBuf, String> {
  let home_dir = calcit_home_dir()?;
  let docs_dir = home_dir.join(".config/calcit/docs");

  if !docs_dir.exists() {
    let calcit_repo_dir = home_dir.join(".config/calcit/calcit");
    return Err(format!(
      "Guidebook documentation directory not found: {docs_dir:?}\n\nDownload the Calcit docs repo with git, then create a symlink for the docs directory:\nmkdir -p ~/.config/calcit\ngit clone https://github.com/calcit-lang/calcit.git {}\nln -s {}/docs {}",
      calcit_repo_dir.display(),
      calcit_repo_dir.display(),
      docs_dir.display()
    ));
  }

  Ok(docs_dir)
}

fn visit_markdown_dir(dir: &Path, base_dir: &Path, docs: &mut Vec<GuideDoc>, scope: &GuideDocScope) -> Result<(), String> {
  for entry in fs::read_dir(dir).map_err(|e| format!("Failed to read directory: {e}"))? {
    let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
    let path = entry.path();

    if path.is_dir() {
      if path.file_name().and_then(|s| s.to_str()).is_some_and(|name| name.starts_with('.')) {
        continue;
      }
      visit_markdown_dir(&path, base_dir, docs, scope)?;
    } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
      let raw_content = fs::read_to_string(&path).map_err(|e| format!("Failed to read file {path:?}: {e}"))?;
      let relative_path = path.strip_prefix(base_dir).map_err(|_| "Unable to get relative path")?;
      let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
      let relative_path_str = relative_path.to_string_lossy().to_string();
      docs.push(parse_guide_doc(filename, relative_path_str, &raw_content, scope.clone())?);
    }
  }
  Ok(())
}

struct RawCoreDocEntry {
  relative_path: String,
  content: String,
}

struct CoreDocSources {
  entries: Vec<RawCoreDocEntry>,
  unreadable_files: Vec<(String, String)>,
}

fn has_hidden_component(path: &Path, base_dir: &Path) -> bool {
  path
    .strip_prefix(base_dir)
    .is_ok_and(|rel| rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
}

fn load_embedded_guide_entries() -> Option<Vec<(String, String)>> {
  #[cfg(test)]
  if let Some(overridden) = TEST_EMBEDDED_DOCS_OVERRIDE.with(|slot| slot.borrow().clone()) {
    return overridden;
  }
  if let Some(docs) = crate::embedded_guide_docs() {
    return Some(
      docs
        .iter()
        .map(|(path, content)| ((*path).to_owned(), (*content).to_owned()))
        .collect(),
    );
  }
  #[cfg(test)]
  {
    let repo_docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    if repo_docs.is_dir() {
      let mut entries = Vec::new();
      for entry in WalkDir::new(&repo_docs).sort_by_file_name() {
        let Ok(entry) = entry else {
          continue;
        };
        let path = entry.path();
        if has_hidden_component(path, &repo_docs) {
          continue;
        }
        if !entry.file_type().is_file() || path.extension().and_then(|v| v.to_str()) != Some("md") {
          continue;
        }
        if let (Ok(rel), Ok(content)) = (path.strip_prefix(&repo_docs), fs::read_to_string(path)) {
          let rel_str = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
          entries.push((rel_str, content));
        }
      }
      return Some(entries);
    }
  }
  None
}

fn load_core_doc_sources() -> Result<CoreDocSources, String> {
  let embedded = load_embedded_guide_entries();
  let mut entries = Vec::new();
  let mut embedded_paths = HashSet::new();

  if let Some(embedded_docs) = &embedded {
    for (relative_path, content) in embedded_docs {
      embedded_paths.insert(relative_path.clone());
      entries.push(RawCoreDocEntry {
        relative_path: relative_path.clone(),
        content: content.clone(),
      });
    }
  }

  let mut unreadable_files = Vec::new();
  let external_docs_dir = match calcit_home_dir() {
    Ok(home_dir) => {
      let docs_dir = home_dir.join(".config/calcit/docs");
      docs_dir.exists().then_some(docs_dir)
    }
    Err(_) if embedded.is_some() => None,
    Err(err) => return Err(err),
  };

  if let Some(docs_dir) = external_docs_dir {
    for entry in WalkDir::new(&docs_dir).sort_by_file_name() {
      let entry = entry.map_err(|err| format!("Failed to walk documentation directory {docs_dir:?}: {err}"))?;
      let path = entry.path();
      if has_hidden_component(path, &docs_dir) {
        continue;
      }
      if !entry.file_type().is_file() || path.extension().and_then(|value| value.to_str()) != Some("md") {
        continue;
      }
      let relative_path = path
        .strip_prefix(&docs_dir)
        .map_err(|_| format!("Unable to make documentation path relative: {path:?}"))?
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
      // Version-matched embedded docs take precedence over an older external clone
      // on the same relative path, while custom external pages are preserved.
      if embedded_paths.contains(&relative_path) {
        continue;
      }
      match fs::read_to_string(path) {
        Ok(content) => entries.push(RawCoreDocEntry { relative_path, content }),
        Err(err) => unreadable_files.push((relative_path, err.to_string())),
      }
    }
  } else if embedded.is_none() {
    let _ = get_guidebook_dir()?;
  }

  entries.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
  Ok(CoreDocSources { entries, unreadable_files })
}

fn load_guidebook_docs() -> Result<Vec<GuideDoc>, String> {
  let sources = load_core_doc_sources()?;
  if let Some((path, err)) = sources.unreadable_files.first() {
    return Err(format!("Failed to read file {path:?}: {err}"));
  }
  let mut guide_docs = Vec::with_capacity(sources.entries.len());
  for entry in sources.entries {
    let filename = Path::new(&entry.relative_path)
      .file_name()
      .and_then(|s| s.to_str())
      .unwrap_or("unknown")
      .to_string();
    guide_docs.push(parse_guide_doc(filename, entry.relative_path, &entry.content, GuideDocScope::Core)?);
  }
  Ok(guide_docs)
}

pub(super) fn load_module_docs_from_dir(modules_dir: &Path, module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let mut docs = Vec::new();
  let mut seen_modules = HashSet::new();

  for entry in fs::read_dir(modules_dir).map_err(|e| format!("Failed to read modules directory {modules_dir:?}: {e}"))? {
    let entry = entry.map_err(|e| format!("Failed to read modules directory entry: {e}"))?;
    let path = entry.path();
    if !path.is_dir() {
      continue;
    }

    let module_name = match path.file_name().and_then(|s| s.to_str()) {
      Some(name) if !name.starts_with('.') => name.to_string(),
      _ => continue,
    };

    if let Some(filter) = module_filter
      && module_name != filter
    {
      continue;
    }

    seen_modules.insert(module_name.clone());
    let scope = GuideDocScope::Module(module_name.clone());

    let agents_path = path.join("Agents.md");
    if agents_path.exists() {
      let raw_content = fs::read_to_string(&agents_path).map_err(|e| format!("Failed to read file {agents_path:?}: {e}"))?;
      let agents_doc_path = format!("{module_name}/Agents.md");
      docs.push(parse_guide_doc(
        "Agents.md".to_string(),
        agents_doc_path,
        &raw_content,
        scope.clone(),
      )?);
    }

    let docs_path = path.join("docs");
    if docs_path.exists() {
      visit_markdown_dir(&docs_path, &path, &mut docs, &scope)?;
    }
  }

  if let Some(filter) = module_filter
    && !seen_modules.contains(filter)
  {
    return Err(format!(
      "Module '{filter}' not found under {modules_dir:?}. Run `caps` to materialize the current project's .calcit/modules/ view."
    ));
  }

  Ok(docs)
}

fn load_module_docs(module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let project_root = std::env::current_dir().map_err(|e| format!("Unable to get current directory: {e}"))?;
  load_module_docs_for_project(&project_root, module_filter)
}

pub(super) fn load_module_docs_for_project(project_root: &Path, module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let modules_dir = calcit_core::project_module_folder(project_root);
  load_module_docs_from_dir(&modules_dir, module_filter)
}

pub(super) fn collect_docs_for_query(module_filter: Option<&str>) -> Result<Vec<GuideDoc>, String> {
  let mut docs = if module_filter.is_some() {
    load_module_docs(module_filter)?
  } else {
    load_guidebook_docs()?
  };
  docs.sort_by(|a, b| a.path.cmp(&b.path));
  Ok(docs)
}

pub(super) fn collect_all_docs_for_project(project_root: &Path) -> Result<(Vec<String>, Vec<GuideDoc>), String> {
  let scopes = list_doc_scopes_for_project(project_root)?;
  let mut docs = load_guidebook_docs()?;

  let modules_dir = calcit_core::project_module_folder(project_root);
  if modules_dir.is_dir() {
    let mut module_docs = load_module_docs_from_dir(&modules_dir, None)?;
    docs.append(&mut module_docs);
  }

  docs.sort_by(|a, b| a.scope.label().cmp(b.scope.label()).then_with(|| a.path.cmp(&b.path)));
  Ok((scopes, docs))
}

pub(super) fn collect_all_docs_for_query() -> Result<(Vec<String>, Vec<GuideDoc>), String> {
  let project_root = std::env::current_dir().map_err(|e| format!("Unable to get current directory: {e}"))?;
  collect_all_docs_for_project(&project_root)
}

pub(super) fn list_doc_scopes() -> Result<Vec<String>, String> {
  let project_root = std::env::current_dir().map_err(|e| format!("Unable to get current directory: {e}"))?;
  list_doc_scopes_for_project(&project_root)
}

pub(super) fn list_doc_scopes_for_project(project_root: &Path) -> Result<Vec<String>, String> {
  let modules_dir = calcit_core::project_module_folder(project_root);
  list_doc_scopes_from_dir(&modules_dir)
}

fn list_doc_scopes_from_dir(modules_dir: &Path) -> Result<Vec<String>, String> {
  let mut scopes = vec!["calcit".to_string()];

  let read_dir = match fs::read_dir(modules_dir) {
    Ok(entries) => entries,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(scopes),
    Err(err) => return Err(format!("Failed to read modules directory {modules_dir:?}: {err}")),
  };

  for entry in read_dir {
    let entry = entry.map_err(|e| format!("Failed to read modules directory entry: {e}"))?;
    let path = entry.path();
    if !path.is_dir() {
      continue;
    }

    if let Some(name) = path.file_name().and_then(|s| s.to_str())
      && !name.starts_with('.')
    {
      scopes.push(name.to_string());
    }
  }

  scopes.sort();
  scopes.dedup();
  Ok(scopes)
}
