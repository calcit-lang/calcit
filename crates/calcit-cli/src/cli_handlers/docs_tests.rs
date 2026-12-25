use super::{
  AGENT_MUTATION_CONTRACT_VERSION, CirruCheckMode, GuideDoc, GuideDocFrontmatter, GuideDocScope, build_card,
  collect_all_docs_for_project, collect_check_md_module_paths, collect_docs_for_query, collect_search_results,
  extract_agent_mutation_contract, extract_cirru_blocks, find_doc_by_query, format_markdown_cirru_blocks, guidance_for_stem,
  handle_check_md, handle_format_md, list_doc_scopes_for_project, load_agents_document, load_diagnostic_code_records,
  load_entry_snapshot_for_check_md, load_module_docs_for_project, load_module_docs_from_dir, lookup_diagnostic_card,
  parse_doc_frontmatter, parse_doc_knowledge_metadata, run_edn_parse_only, score_doc_query, score_doc_shape, suggest_diagnostic_codes,
  validate_doc_frontmatter,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir(label: &str) -> std::path::PathBuf {
  let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
  std::env::temp_dir().join(format!("calcit-docs-{label}-{nanos}"))
}

fn write_file(path: &Path, content: &str) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).unwrap();
  }
  fs::write(path, content).unwrap();
}

struct TestHome {
  previous: Option<PathBuf>,
}

impl TestHome {
  fn new(path: &Path) -> Self {
    let previous = super::TEST_HOME_OVERRIDE.with(|slot| slot.replace(Some(path.to_path_buf())));
    Self { previous }
  }
}

impl Drop for TestHome {
  fn drop(&mut self) {
    super::TEST_HOME_OVERRIDE.with(|slot| {
      *slot.borrow_mut() = self.previous.take();
    });
  }
}

#[test]
fn cirru_edn_fence_is_extracted_and_validated_as_edn_data() {
  let input = "# Demo\n\n```cirru.edn\n{}\n  :backend :js\n  :kind :function\n```\n";
  let blocks = extract_cirru_blocks(input);

  assert_eq!(blocks.len(), 1);
  let (_, mode, code) = &blocks[0];
  assert_eq!(*mode, CirruCheckMode::Edn);
  assert!(run_edn_parse_only(code).is_ok());
}

#[test]
fn cirru_edn_fence_reports_error_for_unparsable_edn() {
  let broken = "(:a 1";
  assert!(run_edn_parse_only(broken).is_err());
}

#[test]
fn standalone_cirru_edn_check_does_not_require_a_calcit_entry() {
  let root = unique_temp_dir("check-md-edn");
  let doc = root.join("contract.md");
  write_file(&doc, "```cirru.edn\n{} (:backend :js)\n```\n");

  let result = handle_check_md(doc.to_str().unwrap(), "missing-entry.cirru", &[], true, true);
  fs::remove_dir_all(root).unwrap();
  assert!(result.is_ok(), "standalone cirru.edn block should not load an entry: {result:?}");
}

#[test]
fn standalone_cirru_edn_check_reports_the_edn_mode() {
  let root = unique_temp_dir("check-md-invalid-edn");
  let doc = root.join("contract.md");
  write_file(&doc, "```cirru.edn\n(:backend :js\n```\n");

  let error = handle_check_md(doc.to_str().unwrap(), "missing-entry.cirru", &[], true, true).expect_err("invalid EDN should fail");
  fs::remove_dir_all(root).unwrap();
  assert!(error.contains("[edn]"), "error should identify the EDN fence: {error}");
}

#[test]
fn agents_docs_default_to_the_version_matched_embedded_guide() {
  let document = load_agents_document(false).expect("embedded Agents guide should load without network");

  assert!(!document.refreshed);
  assert!(document.display_path.starts_with("embedded:docs/CalcitAgent.md@"));
  assert!(document.content.contains("是 **Cirru EDN 树形 Snapshot**"));
  assert!(document.content.contains("x $ (f a)"));
  assert!(document.content.contains("symbol leaf:    quote new-name"));
  assert!(document.content.contains("calcit cirru parse -e --validate"));
  assert!(document.content.contains("calcit docs search 'cursor'"));
}

#[test]
fn compact_agent_contract_is_versioned_bounded_and_embedded_in_the_full_guide() {
  let embedded = crate::embedded_agents_doc().expect("embedded agents doc should be available in tests");
  let contract = extract_agent_mutation_contract(embedded).expect("embedded guide should contain the mutation contract");
  let repeated = extract_agent_mutation_contract(embedded).expect("contract extraction should be deterministic");

  assert_eq!(AGENT_MUTATION_CONTRACT_VERSION, 1);
  assert_eq!(contract, repeated);
  assert!(contract.digest.starts_with("md5:"), "unexpected digest: {}", contract.digest);
  assert!(contract.content.lines().count() <= 40, "contract should stay cheap to reload");
  assert!(contract.content.len() <= 5_000, "contract should stay compact");
  assert!(embedded.contains(&contract.content));

  for required in [
    "AGENTS.md",
    "绝不能用文本 patch",
    "deps.cirru :calcit-version",
    "写锁串行执行",
    "edit apply",
    "scoped_revision",
    "修改前展示真实 subtree",
    "先用视图读程序",
    "模块仓库",
    "稳定与集中迁移策略",
    "query type/def/context",
    "避开三类动态语言遗留陷阱",
    ":external-object",
    "true <fallback>",
    "--deny-migration-warnings",
    "普通应用修改按一个闭环执行",
    "calcit tree show",
    "calcit tree search-replace",
    "calcit docs agents --full",
    "calcit docs read edit-tree.md 'Atomic Transactions'",
  ] {
    assert!(contract.content.contains(required), "compact contract is missing `{required}`");
  }
}

#[test]
fn collect_check_md_module_paths_merges_entry_modules_with_cli_deps() {
  let root = unique_temp_dir("check-md-modules");
  let entry = root.join("mini.cirru");
  let content = r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ [] |respo.calcit/ |memof/
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ quote (ns mini)) (:examples $ []) (:schema nil)
      :defs $ {}
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote (defn main! () nil)
          :examples $ []
          :schema nil
"#;
  write_file(&entry, content);

  let modules = collect_check_md_module_paths(
    entry.to_str().expect("entry path should be utf-8"),
    &[String::from("lilac/"), String::from("memof/")],
  )
  .expect("collect modules");

  assert_eq!(
    modules,
    vec![String::from("respo.calcit/"), String::from("memof/"), String::from("lilac/")]
  );

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn collect_check_md_module_paths_rejects_retired_configs() {
  let root = unique_temp_dir("check-md-retired-configs");
  let entry = root.join("mini snapshot.cirru");
  let content = r#"{} (:package |mini)
  :configs $ {} (:init-fn |mini/main!) (:reload-fn |mini/main!)
    :modules $ [] |respo.calcit/
  :entries $ {}
  :files $ {}
"#;
  write_file(&entry, content);

  let error = collect_check_md_module_paths(entry.to_str().expect("entry path should be utf-8"), &[])
    .expect_err("docs dependency discovery must reject retired configs");
  assert!(error.contains("Top-level `:configs` is retired"), "error: {error}");
  assert!(error.contains("current Calcit"), "error: {error}");
  assert!(error.contains("Runtime loading remains strict"), "error: {error}");
  assert!(error.contains("mini snapshot.cirru"), "error: {error}");

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn collect_check_md_module_paths_rejects_legacy_code_entries() {
  struct RemoveTempDirOnDrop(std::path::PathBuf);
  impl Drop for RemoveTempDirOnDrop {
    fn drop(&mut self) {
      let _ = fs::remove_dir_all(&self.0);
    }
  }

  let root = unique_temp_dir("check-md-legacy-code");
  let _cleanup = RemoveTempDirOnDrop(root.clone());
  let entry = root.join("mini.cirru");
  let content = r#"{} (:package |mini)
  :version |0.0.0
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |mini/main!) (:reload-fn |mini/main!)
      :modules $ [] |respo.calcit/
  :files $ {}
    |mini $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |) (:code $ %{} :Expr) (:examples $ []) (:schema nil)
      :defs $ {}
"#;
  write_file(&entry, content);

  let error = collect_check_md_module_paths(entry.to_str().expect("entry path should be utf-8"), &[])
    .expect_err("docs dependency discovery must reject legacy code entries");
  assert!(error.contains("Expr"), "error: {error}");
}

#[test]
fn load_entry_snapshot_for_check_md_reads_project_snapshot() {
  struct RemoveTempDirOnDrop(std::path::PathBuf);
  impl Drop for RemoveTempDirOnDrop {
    fn drop(&mut self) {
      let _ = fs::remove_dir_all(&self.0);
    }
  }

  let root = unique_temp_dir("check-md-project-snapshot");
  let _cleanup = RemoveTempDirOnDrop(root.clone());
  let entry = root.join("calcit.cirru");
  let content = r#"{} (:package |respo)
  :about |
  :entries $ {}
    :default $ {} (:init-fn 'respo.core/main!) (:mode :js) (:reload-fn 'respo.core/reload!) (:target :browser)
      :modules $ []
  :files $ {}
    |respo.core $ %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry
        :code $ quote $ ns respo.core
"#;
  write_file(&entry, content);

  let snapshot = load_entry_snapshot_for_check_md(entry.to_str().expect("entry path utf-8")).expect("load project entry");
  assert!(snapshot.files.contains_key("respo.core"));
}

#[test]
fn collect_docs_for_query_uses_guidebook_without_module() {
  match collect_docs_for_query(None) {
    Ok(docs) => {
      assert!(!docs.is_empty());
      assert!(
        docs
          .iter()
          .any(|doc| doc.filename == "CalcitAgent.md" || doc.path.ends_with("CalcitAgent.md"))
      );
    }
    Err(err) => {
      assert!(err.contains("Guidebook documentation directory not found") || err.contains("Failed to read directory"));
    }
  }
}

#[test]
fn load_module_docs_from_dir_reads_agents_and_docs() {
  let root = unique_temp_dir("modules-read");
  let modules_dir = root.join("modules");
  write_file(&modules_dir.join("respo.calcit/Agents.md"), "# Respo Agent\n");
  write_file(&modules_dir.join("respo.calcit/docs/api.md"), "# API\nrender!\n");
  write_file(&modules_dir.join("memof/Agents.md"), "# Memof Agent\n");

  let docs = load_module_docs_from_dir(&modules_dir, Some("respo.calcit")).unwrap();
  assert_eq!(docs.len(), 2);
  assert!(docs.iter().any(|doc| doc.path == "respo.calcit/Agents.md"));
  assert!(docs.iter().any(|doc| doc.path == "docs/api.md"));

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn load_module_docs_from_dir_errors_on_missing_module() {
  let root = unique_temp_dir("modules-missing");
  let modules_dir = root.join("modules");
  fs::create_dir_all(&modules_dir).unwrap();

  let err = load_module_docs_from_dir(&modules_dir, Some("missing.module")).unwrap_err();
  assert!(err.contains("Module 'missing.module' not found"));

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn module_docs_do_not_fall_back_to_a_global_modules_directory() {
  let root = unique_temp_dir("project-module-docs");
  let _home = TestHome::new(&root);
  let global_modules = root.join(".config/calcit/modules");
  write_file(&global_modules.join("global-only/Agents.md"), "# Global module\n");
  fs::create_dir_all(calcit_core::project_module_folder(&root)).unwrap();

  let err = load_module_docs_for_project(&root, Some("global-only")).unwrap_err();
  assert!(err.contains("Module 'global-only' not found"));
  assert_eq!(list_doc_scopes_for_project(&root).unwrap(), vec!["calcit"]);

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn collect_search_results_prefers_heading_matches_over_example_mentions() {
  let docs = vec![
    GuideDoc {
      filename: "docs-indexing.md".to_string(),
      path: "docs-indexing.md".to_string(),
      content: "# Documentation Indexing\n\n```bash\ncr docs search polymorphism\n```\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter::default(),
    },
    GuideDoc {
      filename: "features.md".to_string(),
      path: "features.md".to_string(),
      content: "# Polymorphism\n\nPolymorphism allows generic behavior.\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter::default(),
    },
  ];

  let results = collect_search_results(&docs, "polymorphism", 2, None);
  assert_eq!(results.len(), 2);
  assert_eq!(docs[results[0].doc_index].filename, "features.md");
}

#[test]
fn collect_search_results_prefers_filename_matches() {
  let docs = vec![
    GuideDoc {
      filename: "traits.md".to_string(),
      path: "traits.md".to_string(),
      content: "# Notes\n\nTraits discussion appears here.\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter::default(),
    },
    GuideDoc {
      filename: "guide.md".to_string(),
      path: "guide.md".to_string(),
      content: "# Traits\n\nTraits overview.\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter::default(),
    },
  ];

  let results = collect_search_results(&docs, "traits", 2, None);
  assert_eq!(results.len(), 2);
  assert_eq!(docs[results[0].doc_index].filename, "traits.md");
}

#[test]
fn parse_doc_frontmatter_extracts_lists_and_strips_header() {
  let raw = "---\ntitle: \"Run Calcit\"\nkind: hub\ncategory: run\naliases:\n  - watch mode\n  - eval\nentry_for:\n  - calcit eval\n---\n# Run Calcit\n\nBody text.\n";
  let (frontmatter, body) = parse_doc_frontmatter(raw);

  assert_eq!(frontmatter.title.as_deref(), Some("Run Calcit"));
  assert_eq!(frontmatter.scope.as_deref(), None);
  assert_eq!(frontmatter.kind.as_deref(), Some("hub"));
  assert_eq!(frontmatter.category.as_deref(), Some("run"));
  assert_eq!(frontmatter.aliases, vec!["watch mode", "eval"]);
  assert_eq!(frontmatter.entry_for, vec!["calcit eval"]);
  assert!(body.starts_with("# Run Calcit"));
}

#[test]
fn parse_doc_knowledge_metadata_extracts_graph_fields() {
  let raw = "---\nid: api/list/nth\nparent: structure/list\nrelated:\n  - api/list/get\nrequires: concept/indexing\nleads_to:\n  - example/list-access\n---\n# List nth\n";
  let metadata = parse_doc_knowledge_metadata(raw);

  assert_eq!(metadata.id.as_deref(), Some("api/list/nth"));
  assert_eq!(metadata.parent.as_deref(), Some("structure/list"));
  assert_eq!(metadata.related, vec!["api/list/get"]);
  assert_eq!(metadata.requires, vec!["concept/indexing"]);
  assert_eq!(metadata.leads_to, vec!["example/list-access"]);
}

#[test]
fn parse_doc_knowledge_metadata_supports_scalar_and_repeated_edges() {
  let raw = "---\nid: concept/list\nrelated: structure/sequence\nrelated:\n  - api/list/map\n  - api/list/foldl\nrequires: concept/collection\n---\n# List\n";
  let metadata = parse_doc_knowledge_metadata(raw);

  assert_eq!(metadata.id.as_deref(), Some("concept/list"));
  assert_eq!(metadata.related, vec!["structure/sequence", "api/list/map", "api/list/foldl"]);
  assert_eq!(metadata.requires, vec!["concept/collection"]);
}

#[test]
fn parse_doc_knowledge_metadata_ignores_legacy_fields_and_requires_closing_marker() {
  let legacy = "---\ntitle: List\naliases:\n  - sequence\nentry_for:\n  - list access\n---\n# List\n";
  let legacy_metadata = parse_doc_knowledge_metadata(legacy);
  assert_eq!(legacy_metadata.title.as_deref(), Some("List"));
  assert!(legacy_metadata.id.is_none());
  assert!(legacy_metadata.related.is_empty());

  let unterminated = "---\nid: broken\nparent: structure/list\n";
  assert_eq!(parse_doc_knowledge_metadata(unterminated), Default::default());
}

#[test]
fn repository_sample_docs_form_a_navigable_learning_chain() {
  let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
  let sample_paths = [
    "docs/CalcitAgent.md",
    "docs/docs.md",
    "docs/docs-indexing.md",
    "docs/features.md",
    "docs/features/list.md",
    "docs/features/api-roles.md",
    "docs/run.md",
    "docs/run/query.md",
    "docs/run/edit-tree.md",
    "docs/run/workflow-entrypoints.md",
  ];

  let mut metadata = Vec::new();
  for relative_path in sample_paths {
    let content = fs::read_to_string(root.join(relative_path)).expect("sample doc should be readable");
    metadata.push((relative_path, parse_doc_knowledge_metadata(&content)));
  }

  let find = |id: &str| {
    metadata
      .iter()
      .find(|(_, item)| item.id.as_deref() == Some(id))
      .map(|(_, item)| item)
  };
  assert!(find("core/agent").unwrap().leads_to.contains(&"core/run/quick-start".to_string()));
  assert!(find("core/docs").unwrap().leads_to.contains(&"core/docs/indexing".to_string()));
  assert_eq!(find("core/docs/indexing").unwrap().parent.as_deref(), Some("core/docs"));
  assert!(
    find("core/features/list")
      .unwrap()
      .related
      .contains(&"core/features/hashmap".to_string())
  );
  assert!(find("core/run/query").unwrap().leads_to.contains(&"core/run/edit-tree".to_string()));
  assert!(
    find("core/features")
      .unwrap()
      .leads_to
      .contains(&"core/features/api-roles".to_string())
  );
  assert_eq!(find("core/features/api-roles").unwrap().parent.as_deref(), Some("core/features"));
  assert_eq!(find("core/run/query").unwrap().parent.as_deref(), Some("core/run"));
  assert_eq!(find("core/run/edit-tree").unwrap().requires, vec!["core/run/query"]);
  assert_eq!(find("core/run/workflow-entrypoints").unwrap().parent.as_deref(), Some("core/run"));

  let list_content = fs::read_to_string(root.join("docs/features/list.md")).expect("list doc should be readable");
  let (list_frontmatter, _) = parse_doc_frontmatter(&list_content);
  assert!(list_frontmatter.entry_for.iter().any(|entry| entry == "calcit.core/nth"));
  assert!(list_frontmatter.entry_for.iter().any(|entry| entry == "calcit.core/append"));
}

#[test]
fn repository_query_doc_frontmatter_keeps_search_metadata_separate() {
  let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/run/query.md");
  let content = fs::read_to_string(path).expect("query doc should be readable");
  let (frontmatter, _) = parse_doc_frontmatter(&content);
  let knowledge = parse_doc_knowledge_metadata(&content);

  assert_eq!(frontmatter.title.as_deref(), Some("Querying Definitions"));
  assert!(
    frontmatter
      .summary
      .as_deref()
      .is_some_and(|summary| summary.contains("calcit query"))
  );
  assert_eq!(knowledge.id.as_deref(), Some("core/run/query"));
}

#[test]
fn repository_caps_extraction_contract_uses_registered_frontmatter() {
  let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/run/caps-extraction-contract.md");
  let content = fs::read_to_string(path).expect("caps extraction contract should be readable");
  let (frontmatter, _) = parse_doc_frontmatter(&content);

  assert_eq!(frontmatter.category.as_deref(), Some("run"));
  validate_doc_frontmatter("docs/run/caps-extraction-contract.md", &frontmatter)
    .expect("caps extraction contract should remain loadable by calcit docs");
}

#[test]
fn collect_search_results_uses_alias_matches_without_body_hits() {
  let docs = vec![GuideDoc {
    filename: "edit-tree.md".to_string(),
    path: "run/edit-tree.md".to_string(),
    content: "# CLI Code Editing\n\nFocused chapter for tree editing.\n".to_string(),
    scope: GuideDocScope::Core,
    frontmatter: GuideDocFrontmatter {
      title: Some("CLI Code Editing".to_string()),
      summary: None,
      scope: Some("core".to_string()),
      kind: Some("guide".to_string()),
      category: Some("run".to_string()),
      aliases: vec!["search-replace".to_string(), "tree replace".to_string()],
      entry_for: vec!["calcit tree search-replace".to_string()],
      code_refs: vec![],
    },
  }];

  let results = collect_search_results(&docs, "search-replace", 2, None);
  assert_eq!(results.len(), 1);
  assert_eq!(docs[results[0].doc_index].filename, "edit-tree.md");
}

#[test]
fn collect_search_results_prefers_guide_over_spec_on_same_metadata_hit() {
  let docs = vec![
    GuideDoc {
      filename: "docs-indexing.md".to_string(),
      path: "docs-indexing.md".to_string(),
      content: "# Documentation Indexing Spec\n\nBody.\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter {
        title: Some("Documentation Indexing Spec".to_string()),
        summary: None,
        scope: Some("core".to_string()),
        kind: Some("spec".to_string()),
        category: Some("docs".to_string()),
        aliases: vec!["search-replace".to_string()],
        entry_for: vec![],
        code_refs: vec![],
      },
    },
    GuideDoc {
      filename: "edit-tree.md".to_string(),
      path: "run/edit-tree.md".to_string(),
      content: "# CLI Code Editing\n\nBody.\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter {
        title: Some("CLI Code Editing".to_string()),
        summary: None,
        scope: Some("core".to_string()),
        kind: Some("guide".to_string()),
        category: Some("run".to_string()),
        aliases: vec!["search-replace".to_string()],
        entry_for: vec![],
        code_refs: vec![],
      },
    },
  ];

  let results = collect_search_results(&docs, "search-replace", 2, None);
  assert_eq!(docs[results[0].doc_index].filename, "edit-tree.md");
}

#[test]
fn score_doc_shape_prefers_guides_to_specs() {
  let guide = GuideDoc {
    filename: "guide.md".to_string(),
    path: "guide.md".to_string(),
    content: "# Guide\n".to_string(),
    scope: GuideDocScope::Core,
    frontmatter: GuideDocFrontmatter {
      title: None,
      summary: None,
      scope: Some("core".to_string()),
      kind: Some("guide".to_string()),
      category: Some("run".to_string()),
      aliases: vec![],
      entry_for: vec![],
      code_refs: vec![],
    },
  };
  let spec = GuideDoc {
    filename: "spec.md".to_string(),
    path: "spec.md".to_string(),
    content: "# Spec\n".to_string(),
    scope: GuideDocScope::Core,
    frontmatter: GuideDocFrontmatter {
      title: None,
      summary: None,
      scope: Some("core".to_string()),
      kind: Some("spec".to_string()),
      category: Some("docs".to_string()),
      aliases: vec![],
      entry_for: vec![],
      code_refs: vec![],
    },
  };

  assert!(score_doc_shape(&guide) > score_doc_shape(&spec));
}

#[test]
fn parse_doc_frontmatter_reads_scope_field() {
  let raw = "---\ntitle: \"Module API\"\nscope: \"module\"\nkind: reference\ncategory: api\n---\n# Module API\n";
  let (frontmatter, body) = parse_doc_frontmatter(raw);
  assert_eq!(frontmatter.scope.as_deref(), Some("module"));
  assert_eq!(frontmatter.kind.as_deref(), Some("reference"));
  assert!(body.starts_with("# Module API"));
}

#[test]
fn find_doc_by_query_matches_aliases_and_titles() {
  let docs = vec![
    GuideDoc {
      filename: "edit-tree.md".to_string(),
      path: "run/edit-tree.md".to_string(),
      content: "# CLI Code Editing\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter {
        title: Some("CLI Code Editing".to_string()),
        summary: None,
        scope: Some("core".to_string()),
        kind: Some("guide".to_string()),
        category: Some("run".to_string()),
        aliases: vec!["search-replace".to_string()],
        entry_for: vec!["calcit tree search-replace".to_string()],
        code_refs: vec![],
      },
    },
    GuideDoc {
      filename: "docs-indexing.md".to_string(),
      path: "docs-indexing.md".to_string(),
      content: "# Documentation Indexing Spec\n".to_string(),
      scope: GuideDocScope::Core,
      frontmatter: GuideDocFrontmatter {
        title: Some("Documentation Indexing Spec".to_string()),
        summary: None,
        scope: Some("core".to_string()),
        kind: Some("spec".to_string()),
        category: Some("docs".to_string()),
        aliases: vec!["search indexing".to_string()],
        entry_for: vec![],
        code_refs: vec![],
      },
    },
  ];

  assert_eq!(find_doc_by_query(&docs, "search-replace").unwrap().filename, "edit-tree.md");
  assert_eq!(find_doc_by_query(&docs, "CLI Code Editing").unwrap().filename, "edit-tree.md");
  assert_eq!(score_doc_query(&docs[0], "missing-agent-task-xyz.md"), 0);
  let error = find_doc_by_query(&docs, "missing-agent-task-xyz.md").unwrap_err();
  assert!(error.contains("not found"));
  assert!(error.contains("calcit docs list"));
}

#[test]
fn score_doc_query_prefers_filename_exact_match() {
  let doc = GuideDoc {
    filename: "polymorphism.md".to_string(),
    path: "features/polymorphism.md".to_string(),
    content: "# Polymorphism\n".to_string(),
    scope: GuideDocScope::Core,
    frontmatter: GuideDocFrontmatter {
      title: Some("Polymorphism".to_string()),
      summary: None,
      scope: Some("core".to_string()),
      kind: Some("guide".to_string()),
      category: Some("features".to_string()),
      aliases: vec!["trait dispatch".to_string()],
      entry_for: vec![],
      code_refs: vec![],
    },
  };

  assert!(score_doc_query(&doc, "polymorphism.md") > score_doc_query(&doc, "trait dispatch"));
}

#[test]
fn find_doc_by_query_can_resolve_module_agents_title() {
  let docs = vec![GuideDoc {
    filename: "Agents.md".to_string(),
    path: "respo.calcit/Agents.md".to_string(),
    content: "# Respo Development Guide for LLM Agents\n".to_string(),
    scope: GuideDocScope::Module("respo.calcit".to_string()),
    frontmatter: GuideDocFrontmatter {
      title: Some("Respo-Agent.md".to_string()),
      summary: None,
      scope: Some("module".to_string()),
      kind: Some("agent".to_string()),
      category: Some("docs".to_string()),
      aliases: vec!["Respo-Agent".to_string()],
      entry_for: vec!["render!".to_string()],
      code_refs: vec![],
    },
  }];

  assert_eq!(find_doc_by_query(&docs, "Respo-Agent").unwrap().path, "respo.calcit/Agents.md");
}

#[test]
fn collect_search_results_prefers_module_style_guide_for_defstyle_query() {
  let docs = vec![
    GuideDoc {
      filename: "styles.md".to_string(),
      path: "docs/guide/styles.md".to_string(),
      content: "## Styles\n\nStatic style guide for Respo.\n".to_string(),
      scope: GuideDocScope::Module("respo.calcit".to_string()),
      frontmatter: GuideDocFrontmatter {
        title: Some("Styles".to_string()),
        summary: None,
        scope: Some("module".to_string()),
        kind: Some("guide".to_string()),
        category: Some("ecosystem".to_string()),
        aliases: vec!["defstyle".to_string(), ":class-name".to_string(), "style map".to_string()],
        entry_for: vec!["style extraction".to_string(), "static styles".to_string()],
        code_refs: vec![],
      },
    },
    GuideDoc {
      filename: "api.md".to_string(),
      path: "docs/api.md".to_string(),
      content: "## Respo API\n\ndefcomp render! clear-cache!\n".to_string(),
      scope: GuideDocScope::Module("respo.calcit".to_string()),
      frontmatter: GuideDocFrontmatter {
        title: Some("Respo API".to_string()),
        summary: None,
        scope: Some("module".to_string()),
        kind: Some("overview".to_string()),
        category: Some("reference".to_string()),
        aliases: vec!["respo api".to_string()],
        entry_for: vec!["api reference".to_string()],
        code_refs: vec![],
      },
    },
  ];

  let results = collect_search_results(&docs, "defstyle", 2, None);
  assert_eq!(results.len(), 1);
  assert_eq!(docs[results[0].doc_index].filename, "styles.md");
}

#[test]
fn find_doc_by_query_matches_module_entry_for_terms() {
  let docs = vec![GuideDoc {
    filename: "server-rendering.md".to_string(),
    path: "docs/guide/server-rendering.md".to_string(),
    content: "## Server Rendering\n\nSSR flow for Respo.\n".to_string(),
    scope: GuideDocScope::Module("respo.calcit".to_string()),
    frontmatter: GuideDocFrontmatter {
      title: Some("Server Rendering".to_string()),
      summary: None,
      scope: Some("module".to_string()),
      kind: Some("guide".to_string()),
      category: Some("ecosystem".to_string()),
      aliases: vec!["SSR".to_string(), "server side rendering".to_string()],
      entry_for: vec!["realize-ssr!".to_string(), "hydrate app".to_string()],
      code_refs: vec![],
    },
  }];

  assert_eq!(
    find_doc_by_query(&docs, "server side rendering").unwrap().filename,
    "server-rendering.md"
  );
  assert_eq!(find_doc_by_query(&docs, "hydrate app").unwrap().filename, "server-rendering.md");
}

#[test]
fn find_doc_by_query_matches_symbol_aliases_for_module_docs() {
  let docs = vec![GuideDoc {
    filename: "pick-states.md".to_string(),
    path: "docs/apis/pick-states.md".to_string(),
    content: "## >>\n\nPick nested states.\n".to_string(),
    scope: GuideDocScope::Module("respo.calcit".to_string()),
    frontmatter: GuideDocFrontmatter {
      title: Some(">>".to_string()),
      summary: None,
      scope: Some("module".to_string()),
      kind: Some("reference".to_string()),
      category: Some("reference".to_string()),
      aliases: vec!["pick-states".to_string(), ">>".to_string(), "states cursor".to_string()],
      entry_for: vec!["state cursor".to_string(), "local states".to_string()],
      code_refs: vec![],
    },
  }];

  assert_eq!(find_doc_by_query(&docs, ">>").unwrap().filename, "pick-states.md");
  assert_eq!(find_doc_by_query(&docs, "state cursor").unwrap().filename, "pick-states.md");
}

#[test]
fn validate_doc_frontmatter_accepts_registered_category() {
  let frontmatter = GuideDocFrontmatter {
    title: Some("Styles".to_string()),
    summary: None,
    scope: Some("module".to_string()),
    kind: Some("guide".to_string()),
    category: Some("ecosystem".to_string()),
    aliases: vec![],
    entry_for: vec![],
    code_refs: vec![],
  };

  validate_doc_frontmatter("docs/guide/styles.md", &frontmatter).unwrap();
}

#[test]
fn validate_doc_frontmatter_rejects_unknown_category() {
  let frontmatter = GuideDocFrontmatter {
    title: Some("Broken".to_string()),
    summary: None,
    scope: Some("core".to_string()),
    kind: Some("guide".to_string()),
    category: Some("api".to_string()),
    aliases: vec![],
    entry_for: vec![],
    code_refs: vec![],
  };

  let err = validate_doc_frontmatter("docs/broken.md", &frontmatter).unwrap_err();
  assert!(err.contains("Invalid frontmatter category 'api'"));
  assert!(err.contains("docs/docs-indexing.md"));
}

#[test]
fn load_module_docs_from_dir_rejects_invalid_category() {
  let root = unique_temp_dir("modules-invalid-category");
  let modules_dir = root.join("modules");
  write_file(
    &modules_dir.join("respo.calcit/docs/api.md"),
    "---\ntitle: \"API\"\nscope: \"module\"\nkind: reference\ncategory: api\n---\n# API\n",
  );

  let err = load_module_docs_from_dir(&modules_dir, Some("respo.calcit")).unwrap_err();
  assert!(err.contains("Invalid frontmatter category 'api'"));

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn format_markdown_cirru_blocks_formats_only_supported_fences() {
  let input = "# Demo\n\n```cirru\ndeftrait Demo\n  .show $ :: :fn $ {}\n    :args $ [] 'T\n    :return 'String\n```\n\n```rust\nfn main() {}\n```\n\n```cirru.no-check\ndefimpl :Legacy :Marker\n  .show $ fn (x) x\n```\n";

  let formatted = format_markdown_cirru_blocks(input).expect("markdown formatting should succeed");

  assert_eq!(formatted.total_blocks, 2);
  assert_eq!(formatted.changed_blocks, 2);
  assert!(formatted.content.contains("```rust\nfn main() {}\n```"));
  assert!(
    formatted
      .content
      .contains("```cirru.no-check\ndefimpl :Legacy :Marker $ .show $ fn (x) x\n```"),
    "formatted markdown:\n{}",
    formatted.content
  );
  assert_eq!(
    format_markdown_cirru_blocks(&formatted.content)
      .expect("canonical markdown should format")
      .changed_blocks,
    0
  );
}

#[test]
fn format_markdown_cirru_blocks_preserves_edn_fences_verbatim() {
  let input = "```cirru.edn\n{} (:backend :js)\n\n  :kind :external-object\n```\n";
  let formatted = format_markdown_cirru_blocks(input).expect("EDN fence should not be parsed as Cirru code");

  assert_eq!(formatted.total_blocks, 1);
  assert_eq!(formatted.changed_blocks, 0);
  assert_eq!(formatted.content, input);
}

#[test]
fn format_markdown_cirru_blocks_keeps_multiple_roots_and_reports_parse_lines() {
  let input = "before\n```cirru\nassert= 1 1\nassert= 2 2\n```\nafter\n";
  let formatted = format_markdown_cirru_blocks(input).expect("multiple roots should format");

  assert!(
    formatted.content.contains("assert= 1 1\n\nassert= 2 2"),
    "formatted markdown:\n{}",
    formatted.content
  );

  let invalid = "```cirru\nfoo (\n```\n";
  let error = format_markdown_cirru_blocks(invalid).expect_err("invalid Cirru should fail");
  assert!(error.contains("line 2"), "error: {error}");
}

#[test]
fn format_md_check_does_not_write_and_format_is_idempotent() {
  let root = unique_temp_dir("format-md");
  let path = root.join("guide.md");
  let original = "```cirru\ndefimpl :Legacy :Marker\n  .show $ fn (x) x\n```\n";
  write_file(&path, original);
  let path_text = path.to_str().expect("temporary path should be utf-8");

  let error = handle_format_md(path_text, true).expect_err("check should reject non-canonical block");
  assert!(error.contains("need formatting"), "error: {error}");
  assert_eq!(fs::read_to_string(&path).expect("read original markdown"), original);

  handle_format_md(path_text, false).expect("format should write canonical markdown");
  let canonical = fs::read_to_string(&path).expect("read canonical markdown");
  assert_ne!(canonical, original);
  handle_format_md(path_text, true).expect("canonical markdown should pass check");

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn lookup_definition_docs_surfaces_unreadable_files_and_duplicate_ids() {
  let root = unique_temp_dir("lookup-docs");
  let docs_dir = root.join(".config/calcit/docs");
  write_file(
    &docs_dir.join("features/readable.md"),
    "---\nid: guide/readable\ntitle: Readable\nsummary: Matches demo def\ncode_refs:\n  - app.main/demo\n---\n# Readable\n",
  );
  write_file(
    &docs_dir.join("features/other.md"),
    "---\nid: guide/other\ntitle: Other\n---\n# Other\n",
  );
  // Write invalid UTF-8 bytes so fs::read_to_string fails reliably across platforms.
  fs::write(docs_dir.join("features/broken.md"), [0xff_u8, 0xfe, 0xfd]).unwrap();

  let _home = TestHome::new(&root);
  let lookup = super::lookup_definition_docs("app.main/demo").expect("readable links and skipped path should be returned");
  assert_eq!(lookup.links.len(), 1);
  assert_eq!(lookup.links[0].id, "guide/readable");
  assert_eq!(lookup.unreadable_files.len(), 1);
  assert_eq!(lookup.unreadable_files[0].0, "features/broken.md");

  let unmatched = super::lookup_definition_docs("app.main/unused").expect("unmatched lookup should still succeed");
  assert!(unmatched.links.is_empty());
  assert_eq!(unmatched.unreadable_files.len(), 1);

  fs::remove_file(docs_dir.join("features/broken.md")).unwrap();
  let clean = super::lookup_definition_docs("app.main/unused").expect("clean non-matching docs produce no errors");
  assert!(clean.links.is_empty());
  assert!(clean.unreadable_files.is_empty());

  // Duplicate IDs across unrelated pages must be rejected before filtering by definition.
  write_file(
    &docs_dir.join("drafts/dup.md"),
    "---\nid: guide/other\ntitle: Duplicate\n---\n# Duplicate\n",
  );
  let error = super::lookup_definition_docs("app.main/demo").expect_err("duplicate doc id must fail");
  assert!(
    error.contains("Duplicate documentation node id 'guide/other'")
      && error.contains("drafts/dup.md")
      && error.contains("features/other.md"),
    "error: {error}"
  );

  fs::remove_dir_all(root).unwrap();
}

struct TestEmbeddedDocs {
  previous: super::TestEmbeddedDocsState,
}

impl TestEmbeddedDocs {
  fn new(docs: Option<Vec<(String, String)>>) -> Self {
    let previous = super::TEST_EMBEDDED_DOCS_OVERRIDE.with(|slot| slot.replace(Some(docs)));
    Self { previous }
  }
}

impl Drop for TestEmbeddedDocs {
  fn drop(&mut self) {
    super::TEST_EMBEDDED_DOCS_OVERRIDE.with(|slot| {
      *slot.borrow_mut() = self.previous.take();
    });
  }
}

#[test]
fn embedded_core_docs_load_offline_with_empty_home_and_no_guidebook_clone() {
  let empty_home = unique_temp_dir("empty-home-offline");
  fs::create_dir_all(&empty_home).unwrap();
  let _home = TestHome::new(&empty_home);

  let docs = collect_docs_for_query(None).expect("embedded docs should load with an empty HOME");
  assert!(docs.iter().any(|doc| doc.path == "core-language.md"));
  assert!(docs.iter().any(|doc| doc.path == "diagnostic-codes.md"));
  assert!(docs.iter().any(|doc| doc.path == "features/list.md"));

  let core_doc = find_doc_by_query(&docs, "core-language.md").expect("core-language.md should resolve");
  assert_eq!(core_doc.path, "core-language.md");

  let diag_doc = find_doc_by_query(&docs, "diagnostic-codes.md").expect("diagnostic-codes.md should resolve");
  assert_eq!(diag_doc.path, "diagnostic-codes.md");

  let lookup = super::lookup_definition_docs("calcit.core/nth").expect("definition docs should resolve offline");
  assert!(
    lookup.links.iter().any(|link| link.path == "features/list.md"),
    "expected features/list.md in {:?}",
    lookup.links
  );

  fs::remove_dir_all(empty_home).unwrap();
}

#[test]
fn embedded_docs_take_precedence_over_older_external_guide_while_keeping_custom_pages() {
  let root = unique_temp_dir("embedded-precedence");
  let external_docs = root.join(".config/calcit/docs");
  write_file(
    &external_docs.join("core-language.md"),
    "---\ntitle: Stale External Core\n---\n# Stale External Core\nOld version content.\n",
  );
  write_file(
    &external_docs.join("custom-team-guide.md"),
    "---\ntitle: Custom Team Guide\n---\n# Custom Team Guide\nLocal custom notes.\n",
  );

  let _home = TestHome::new(&root);
  let _embedded = TestEmbeddedDocs::new(Some(vec![(
    "core-language.md".to_string(),
    "---\ntitle: Versioned Embedded Core\n---\n# Versioned Embedded Core\nCurrent version content.\n".to_string(),
  )]));

  let docs = collect_docs_for_query(None).expect("merged docs should load");
  let core_doc = find_doc_by_query(&docs, "core-language.md").expect("core-language.md should exist");
  assert!(core_doc.content.contains("Current version content."));
  assert!(!core_doc.content.contains("Old version content."));

  let custom_doc = find_doc_by_query(&docs, "custom-team-guide.md").expect("custom external page should be preserved");
  assert!(custom_doc.content.contains("Local custom notes."));

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn list_doc_scopes_succeeds_without_project_modules_directory() {
  let root = unique_temp_dir("scopes-no-modules");
  fs::create_dir_all(&root).unwrap();

  let scopes = list_doc_scopes_for_project(&root).expect("core scope should remain available without .calcit/modules");
  assert_eq!(scopes, vec!["calcit"]);

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn code_refs_only_page_is_searchable_and_consistent_with_definition_doc_links() {
  let root = unique_temp_dir("code-refs-search");
  fs::create_dir_all(&root).unwrap();
  let _home = TestHome::new(&root);
  let _embedded = TestEmbeddedDocs::new(Some(vec![(
    "features/custom-ref.md".to_string(),
    "---\nid: core/features/custom-ref\ntitle: Custom Ref Guide\nsummary: Explains demo symbol\ncode_refs:\n  - calcit.core/demo-only-ref\n---\n# Custom Ref Guide\n\n## Usage\n\nGeneral explanation.\n"
      .to_string(),
  )]));

  let docs = collect_docs_for_query(None).expect("docs should load");
  let search_hits = collect_search_results(&docs, "calcit.core/demo-only-ref", 2, None);
  assert_eq!(search_hits.len(), 1);
  assert_eq!(docs[search_hits[0].doc_index].path, "features/custom-ref.md");

  let lookup = super::lookup_definition_docs("calcit.core/demo-only-ref").expect("definition lookup should succeed");
  assert_eq!(lookup.links.len(), 1);
  assert_eq!(lookup.links[0].path, "features/custom-ref.md");

  fs::remove_dir_all(root).unwrap();
}

#[test]
fn search_results_identify_matching_section_and_format_read_command() {
  let docs = vec![GuideDoc {
    filename: "core-language.md".to_string(),
    path: "core-language.md".to_string(),
    content: "# Core Language\n\nIntro.\n\n## 1. Boundaries\n\n### Typed Core\n\nTyped Core details here.\n".to_string(),
    scope: GuideDocScope::Core,
    frontmatter: GuideDocFrontmatter::default(),
  }];

  let results = collect_search_results(&docs, "typed core", 2, None);
  assert_eq!(results.len(), 1);
  assert_eq!(results[0].matched_section.as_deref(), Some("Typed Core"));
  assert_eq!(
    super::format_docs_read_command("core-language.md", results[0].matched_section.as_deref(), None),
    "calcit docs read core-language.md 'Typed Core'"
  );
  assert_eq!(
    super::format_docs_read_command("docs/api.md", Some("Node's API"), Some("respo.calcit")),
    "calcit docs read --module respo.calcit docs/api.md 'Node'\\''s API'"
  );
}

#[test]
fn diagnostic_codes_index_parses_all_codes_with_explicit_guidance_and_existing_docs() {
  let records = load_diagnostic_code_records();
  assert_eq!(
    records.len(),
    113,
    "expected all 113 diagnostic codes from docs/diagnostic-codes.md"
  );

  let docs_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
  for record in &records {
    let stem = record.code.get(2..).expect("code should have 2-char channel prefix");
    assert!(
      guidance_for_stem(stem).is_some(),
      "diagnostic code {} (stem {stem}) is missing explicit quick-fix guidance",
      record.code
    );
    let card = build_card(record);
    assert!(
      docs_dir.join(&card.related_doc).is_file(),
      "related_doc '{}' for {} does not exist under docs/",
      card.related_doc,
      card.code
    );
    let compact_len = card.summary.len() + card.typical_cause.len() + card.canonical_fix.len();
    assert!(
      compact_len <= 600,
      "quick-fix card for {} should stay concise (got {compact_len} bytes)",
      card.code
    );
  }
}

#[test]
fn diagnostic_code_lookup_supports_case_insensitive_and_fuzzy_suggestions() {
  let card = lookup_diagnostic_card("e_call_argument_unproven").expect("lowercase lookup should succeed");
  assert_eq!(card.code, "E_CALL_ARGUMENT_UNPROVEN");
  assert_eq!(card.category, "type");
  assert_eq!(card.severity, "error");
  assert_eq!(card.read_command, "calcit docs read type-guidance.md");

  let warn_card = lookup_diagnostic_card("W_RUNTIME_TYPE_PREDICATE").expect("warning lookup should succeed");
  assert_eq!(warn_card.category, "boundary");
  assert_eq!(warn_card.severity, "warning");
  assert!(warn_card.typical_cause.contains("--deny-migration-warnings"));
  assert!(warn_card.canonical_fix.contains("JsValue"));

  let js_untyped = lookup_diagnostic_card("W_JS_FFI_UNTYPED_ACCESS").expect("W_JS_FFI_UNTYPED_ACCESS lookup should succeed");
  assert_eq!(js_untyped.category, "boundary");
  assert!(js_untyped.canonical_fix.contains(":external-object"));

  let js_contract = lookup_diagnostic_card("E_JS_FFI_CONTRACT").expect("E_JS_FFI_CONTRACT lookup should succeed");
  assert_eq!(js_contract.category, "boundary");
  assert!(js_contract.summary.contains("JsObject"));

  let exhaustive = lookup_diagnostic_card("E_MATCH_NOT_EXHAUSTIVE").expect("E_MATCH_NOT_EXHAUSTIVE lookup should succeed");
  assert_eq!(exhaustive.category, "type");
  assert!(exhaustive.summary.contains("cond"));
  assert!(exhaustive.canonical_fix.contains("true <fallback>"));

  let records = load_diagnostic_code_records();
  let suggestions = suggest_diagnostic_codes("E_CALL_ARG_UNPROVEN", &records, 5);
  assert!(
    suggestions.iter().any(|item| item == "E_CALL_ARGUMENT_UNPROVEN"),
    "suggestions should include E_CALL_ARGUMENT_UNPROVEN: {suggestions:?}"
  );

  let err = lookup_diagnostic_card("E_CALL_ARG_UNPROVEN").expect_err("unknown code should fail");
  assert!(err.contains("E_CALL_ARGUMENT_UNPROVEN"), "{err}");
  assert!(err.contains("calcit docs error --list"), "{err}");
}

#[test]
fn collect_all_docs_for_project_combines_core_and_installed_modules() {
  let root = unique_temp_dir("search-all-scopes");
  write_file(
    &root.join(".calcit/modules/alpha.mod/docs/guide.md"),
    "---\ntitle: Alpha Guide\nsummary: Alpha helper docs\n---\n# Alpha Guide\nSharedKeyword alpha detail.\n",
  );
  write_file(
    &root.join(".calcit/modules/beta.mod/Agents.md"),
    "# Beta Agents\nSharedKeyword beta detail.\n",
  );

  let _home = TestHome::new(&root);
  let _embedded = TestEmbeddedDocs::new(Some(vec![(
    "core-language.md".to_string(),
    "---\ntitle: Core Language\nsummary: Core guide\n---\n# Core Language\nSharedKeyword core detail.\n".to_string(),
  )]));

  let (scopes, docs) = collect_all_docs_for_project(&root).expect("all-scope doc collection should succeed");
  assert_eq!(scopes, vec!["alpha.mod", "beta.mod", "calcit"]);

  let hits = collect_search_results(&docs, "sharedkeyword", 2, None);
  assert_eq!(hits.len(), 3);
  let hit_scopes: Vec<&str> = hits.iter().map(|hit| docs[hit.doc_index].scope.label()).collect();
  assert!(hit_scopes.contains(&"calcit"), "{hit_scopes:?}");
  assert!(hit_scopes.contains(&"alpha.mod"), "{hit_scopes:?}");
  assert!(hit_scopes.contains(&"beta.mod"), "{hit_scopes:?}");

  fs::remove_dir_all(root).unwrap();
}
