use std::collections::{HashMap, HashSet};

use calcit_core::builtins::{self, proc_tags};
use calcit_core::calcit::{Calcit, CalcitProc, CalcitSyntax};
use calcit_core::program::lookup_def_code;

use super::analyzer::{HIDDEN_CORE_SYNTAX_TAGS, TagIndex, extract_state_target, record_state_operator};
use super::render::{format_schema_edn_lines, parse_schema_segment, schema_should_embed, truncate_summary};
use super::schema::{
  MAX_SCHEMA_DEPTH, expand_type_ref_path, extract_defref_init_from_code, find_best_struct_template, resolve_type_ref_path,
  summarize_init_expr,
};
use super::*;

fn core_kinds(index: &TagIndex, name: &str) -> Vec<String> {
  classify_call(name, index.tags_for(name))
}

fn strings(items: &[&str]) -> Vec<String> {
  items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn truncate_summary_respects_char_boundaries() {
  let short = "短文档".to_string();
  assert_eq!(truncate_summary(short.clone(), 120), short);
  // 200 three-byte chars: byte slicing at 117 would land mid-char and panic.
  let long: String = "中".repeat(200);
  let cut = truncate_summary(long, 120);
  assert_eq!(cut.chars().count(), 118);
  assert!(cut.ends_with('…'));
  let mixed: String = format!("{}{}", "a".repeat(116), "文".repeat(10));
  assert_eq!(truncate_summary(mixed, 120), format!("{}文…", "a".repeat(116)));
  let ascii = "x".repeat(120);
  assert_eq!(truncate_summary(ascii.clone(), 120), ascii);
}

#[test]
fn core_effects_come_from_declared_tags() {
  let index = TagIndex::load().expect("load core tags");
  assert_eq!(core_kinds(&index, "read-file"), strings(&["io/file"]));
  assert_eq!(core_kinds(&index, "&read-file"), strings(&["io/file"]));
  assert_eq!(core_kinds(&index, "&read-dir"), strings(&["io/file"]));
  for name in ["monotonic-time-ms", "unix-time-ms", "wait-ms", "read-stdin-text", "generate-id!"] {
    assert_eq!(core_kinds(&index, name), strings(&["io"]), "{name}");
  }
  assert_eq!(core_kinds(&index, "get-env"), strings(&["env"]));
  assert_eq!(core_kinds(&index, "quit!"), strings(&["control"]));
  for name in ["unreachable!", "&unreachable!"] {
    assert_eq!(core_kinds(&index, name), strings(&["control"]), "{name}");
  }
  assert_eq!(core_kinds(&index, "try-read-dir"), strings(&["io/file"]));
  assert_eq!(core_kinds(&index, "&init-builtin-impls!"), strings(&["effect"]));
  assert_eq!(core_kinds(&index, "&reset-gensym-index!"), strings(&["effect"]));
}

#[test]
fn unmarked_lifecycle_methods_are_effects_through_core_impl_tags() {
  let index = TagIndex::load().expect("load core tags");
  for method in ["cancel!", "cancel-with!", "resolve!", "reject!"] {
    assert_eq!(index.core_methods.get(method), Some(&strings(&["effect"])), "{method}");
  }
  for method in ["write-text!", "read-text", "read-dir", "walk-dir"] {
    assert_eq!(index.core_methods.get(method), Some(&strings(&["io/file"])), "{method}");
  }
  // `empty?` / `contains?` include inline enum/struct impls; they inherit the owner's tags.
  for method in ["map", "get", "unwrap", "to-string", "empty?", "contains?"] {
    assert_eq!(index.core_methods.get(method), Some(&vec![]), "{method}");
  }
}

#[test]
fn name_spelling_no_longer_decides_effects() {
  let index = TagIndex::load().expect("load core tags");
  // These names contain `init` / `load`, which used to be reported as `io`.
  for name in ["data-definition-form", "enum-definition", "&struct:definition", "&enum:definition"] {
    assert!(core_kinds(&index, name).is_empty(), "{name}");
  }
  // An undeclared target is `unknown`, whatever its spelling.
  for name in ["load-config", "setup-app!", "render!"] {
    assert_eq!(classify_call(name, None), strings(&[UNKNOWN_EFFECT_KIND]), "{name}");
  }
}

#[test]
fn registered_procs_use_descriptor_tags_or_report_unknown() {
  fn noop(_xs: Vec<Calcit>, _call_stack: &calcit_core::call_stack::CallStackList) -> Result<Calcit, calcit_core::calcit::CalcitErr> {
    Ok(Calcit::Nil)
  }
  let tagged = "effects-graph-test-tagged-proc";
  let untagged = "effects-graph-test-untagged-proc";
  builtins::register_import_proc_with_descriptor(
    tagged,
    noop,
    builtins::RegisteredProcDescriptor {
      tags: proc_tags(["log", "io"]),
      ..Default::default()
    },
  );
  builtins::register_import_proc_with_descriptor(untagged, noop, builtins::RegisteredProcDescriptor::default());
  assert_eq!(classify_call(tagged, None), strings(&["console"]));
  assert_eq!(classify_call(untagged, None), strings(&[UNKNOWN_EFFECT_KIND]));
}

#[test]
fn core_procs_and_syntax_declare_effect_tags() {
  use strum::IntoEnumIterator;
  let snapshot = calcit_core::load_core_snapshot().expect("load core");
  let core = snapshot.files.get("calcit.core").expect("calcit.core");
  let internal_procs: HashSet<&str> = CalcitProc::COMPILER_INTERNAL_PROCS.iter().map(|proc| proc.as_ref()).collect();
  for proc in CalcitProc::iter() {
    let name = proc.as_ref();
    assert_eq!(proc.is_compiler_internal(), internal_procs.contains(name));
    assert_eq!(
      core.defs.contains_key(name),
      !proc.is_compiler_internal(),
      "proc `{proc}` needs exactly one effect declaration: a calcit.core entry or CalcitProc::COMPILER_INTERNAL_PROCS"
    );
  }
  let hidden_syntax: HashSet<String> = HIDDEN_CORE_SYNTAX_TAGS.iter().map(|(syntax, _)| syntax.to_string()).collect();
  for syntax in CalcitSyntax::iter() {
    let name = syntax.to_string();
    assert_eq!(
      core.defs.contains_key(&name),
      !hidden_syntax.contains(&name),
      "syntax `{name}` needs exactly one effect declaration: a calcit.core entry or HIDDEN_CORE_SYNTAX_TAGS"
    );
  }
}

fn collect_node_effects(node: &EffectsGraphNode, out: &mut HashMap<String, Vec<(String, String)>>) {
  if !node.circular && !node.seen {
    out
      .entry(node.def.clone())
      .or_insert_with(|| node.effects.iter().map(|e| (e.kind.clone(), e.target.clone())).collect());
  }
  for child in &node.children {
    collect_node_effects(child, out);
  }
}

#[test]
fn fixture_reports_declared_effects_and_unknown_targets() {
  let _global_guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
  let _guard = calcit_core::program::lock_program_test_state();
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../calcit/test-effects-graph.cirru");
  let content = std::fs::read_to_string(&path).expect("read effects-graph fixture");
  let data = cirru_edn::parse(&content).expect("parse fixture");
  let mut snapshot = calcit_core::snapshot::load_snapshot_data(&data, path.to_string_lossy().as_ref()).expect("load fixture");
  let core = calcit_core::load_core_snapshot().expect("load core");
  for (k, v) in core.files {
    snapshot.files.insert(k, v);
  }
  {
    let mut program = calcit_core::program::PROGRAM_CODE_DATA.write().expect("program data");
    *program = calcit_core::program::extract_program_data(&snapshot).expect("extract program");
  }

  let result =
    analyze_effects_graph("test-effects-graph.main", "main!", false, 0, None, EffectsGraphDetail::Summary).expect("analyze fixture");
  let mut effects = HashMap::new();
  collect_node_effects(&result.tree, &mut effects);
  let pair = |kind: &str, target: &str| vec![(kind.to_string(), target.to_string())];

  assert_eq!(effects["io-helper"], pair("io/file", "read-file"));
  // Neither a `load-` prefix nor a trailing `!` makes a pure definition effectful.
  assert_eq!(effects["load-config"], vec![]);
  assert_eq!(effects["setup!"], vec![]);
  // Unmarked writes are found through core tags.
  assert_eq!(effects["cancel-helper"], pair("effect", ".cancel!"));
  assert_eq!(effects["write-helper"], pair("io/file", ".write-text!"));
  // Calling a parameter calls a function value supplied by the caller.
  assert_eq!(effects["call-through"], pair(UNKNOWN_EFFECT_KIND, "f"));
  assert_eq!(effects["js-helper"], pair("interop/js", "js/console.log"));
  assert_eq!(effects["native-method-helper"], pair("interop/js", ".!focus"));
  assert_eq!(effects["missing-helper"], pair(UNKNOWN_EFFECT_KIND, "missing.ns/thing"));
  // Core collection methods stay declared when the project has no same-name defimpl.
  assert_eq!(effects["collection-helper"], vec![]);
  // Only `(:async true)` in a `hint-fn` schema declares async.
  assert_eq!(effects["sync-hint-helper"], vec![]);
  assert_eq!(effects["async-hint-helper"], pair("async", "hint-fn"));
  // Parameter lists, binding pairs and `case` clauses that start with a parameter are not calls.
  assert_eq!(effects["binding-helper"], vec![]);
  // An async callback type in `:args` does not make the enclosing function async.
  assert_eq!(effects["nested-async-hint-helper"], vec![]);
  // A parameter of an inner `fn` is scoped to that `fn`; the outer call still reaches the definition.
  assert_eq!(effects["scope-helper"], pair(UNKNOWN_EFFECT_KIND, "io-helper"));
  let scope_node = find_node(&result.tree, "scope-helper").expect("scope-helper node");
  assert_eq!(scope_node.effects[0].count, 1);
  assert!(
    scope_node
      .transform
      .calls
      .contains(&"test-effects-graph.main/io-helper".to_string())
  );
  // `let`, `let[]` and `&doseq` bindings shadow parameters; only `&doseq`'s own tag remains.
  assert_eq!(effects["shadow-helper"], pair("effect", "&doseq"));
  // `:tags` on a project definition is an explicit declaration, reported at its call sites;
  // the callee's own pure body adds nothing.
  assert_eq!(
    effects["declared-caller"],
    pair("effect", "test-effects-graph.main/declared-helper")
  );
  assert_eq!(effects["declared-helper"], vec![]);
  // A non-effect tag is ignored; an effect tag next to it is recorded; a definition in another
  // namespace is reported as `ns/def`. Rows come out sorted by kind.
  assert_eq!(
    effects["tag-caller"],
    vec![
      ("console".to_string(), "test-effects-graph.main/mixed-tagged".to_string()),
      ("io/file".to_string(), "test-effects-graph.lib/lib-effect".to_string()),
    ]
  );
  assert_eq!(effects["deprecated-only"], vec![]);
  assert_eq!(effects["mixed-tagged"], vec![]);
}

fn find_node<'a>(node: &'a EffectsGraphNode, def: &str) -> Option<&'a EffectsGraphNode> {
  if node.def == def && !node.seen {
    return Some(node);
  }
  node.children.iter().find_map(|child| find_node(child, def))
}

fn parse_ref_call(head: &str, args: &[&str]) -> Calcit {
  let mut items = vec![cirru_parser::Cirru::leaf(head)];
  items.extend(args.iter().map(|a| cirru_parser::Cirru::leaf(*a)));
  calcit_core::data::cirru::code_to_calcit(&cirru_parser::Cirru::List(items), "app.main", "demo", vec![]).expect("parse ref call")
}

#[test]
fn ref_constructors_read_initializer_at_their_own_position() {
  for (head, args, name) in [("ref", vec!["1"], "?"), ("defref", vec!["*counter", "1"], "*counter")] {
    let code = parse_ref_call(head, &args);
    let Calcit::List(list) = &code else {
      panic!("expected list for {head}");
    };
    let target = extract_state_target(Some(list), head);
    assert_eq!(target, name, "target for {head}");
    let mut state = vec![];
    record_state_operator(head, &target, Some(list), "app.main", &mut state);
    assert_eq!(state.len(), 1);
    assert_eq!(state[0].kind, "atom-def");
    assert_eq!(state[0].type_hint.as_deref(), Some(":number  init=1"), "state hint for {head}");
    assert_eq!(
      extract_defref_init_from_code(&code, "app.main").as_deref(),
      Some(":number  init=1"),
      "schema hint for {head}"
    );
  }
}

#[test]
fn summarize_number_init_expr() {
  let init = Calcit::Number(0.0);
  assert_eq!(summarize_init_expr(&init, "app.main").as_deref(), Some(":number  init=0"));
}

#[test]
fn expand_store_schema_when_msg_buffer_available() {
  let _global_guard = crate::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
  let _guard = calcit_core::program::lock_program_test_state();
  let path = std::path::Path::new("/Users/jon.chen/repo/termina/msg-buffer/calcit.cirru");
  if !path.exists() {
    return;
  }
  let content = std::fs::read_to_string(path).expect("read msg-buffer snapshot");
  let data = cirru_edn::parse(&content).expect("parse snapshot");
  let mut snapshot = calcit_core::snapshot::load_snapshot_data(&data, path.to_string_lossy().as_ref()).expect("load snapshot");
  let core = calcit_core::load_core_snapshot().expect("load core");
  for (k, v) in core.files {
    snapshot.files.insert(k, v);
  }
  {
    let mut prgm = calcit_core::program::PROGRAM_CODE_DATA.write().expect("program data");
    *prgm = calcit_core::program::extract_program_data(&snapshot).expect("extract program");
  }

  let resolved = resolve_type_ref_path("schema/store", "app.main").expect("resolve schema/store");
  assert_eq!(resolved.0, "app.schema");
  assert_eq!(resolved.1, "store");

  let code = lookup_def_code(&resolved.0, &resolved.1).expect("lookup store code");
  let template = find_best_struct_template(&code);
  assert!(template.is_some(), "struct template not found in code: {code:?}");

  let expanded = expand_type_ref_path("schema/store", "app.main", MAX_SCHEMA_DEPTH).expect("expand schema/store");
  assert!(expanded.contains(":states"), "expected store fields, got: {expanded}");
}

#[test]
fn schema_hint_parses_segment_to_edn() {
  let hint = "{ :records :list [], :base :nil, :stopped? :bool }";
  let edn = parse_schema_segment(hint).expect("parse struct");
  let lines = format_schema_edn_lines(&edn);
  let joined = lines.join("\n");
  assert!(joined.contains(":records"));
  assert!(joined.contains(":list"));
  assert!(joined.contains(":base"));
}

#[test]
fn schema_edn_preserves_indentation() {
  let hint = "{ :base { :cursor :list [], :count :number }, :store :nil }";
  let edn = parse_schema_segment(hint).expect("parse nested struct");
  let raw = cirru_edn::format(&edn, true).expect("format edn");
  assert!(
    raw.lines().any(|line| line.starts_with(' ') || line.starts_with('\t')),
    "expected cirru edn indent, got:\n{raw}"
  );

  let lines = format_schema_edn_lines(&edn);
  assert!(
    lines.iter().any(|line| line.starts_with(' ') || line.starts_with('\t')),
    "expected preserved indent, got:\n{}",
    lines.join("\n")
  );
}

#[test]
fn long_schema_renders_as_indented_subtree() {
  let hint = "reel-schema/reel = { :records :list [], :base :nil, :store :nil, :pointer :nil, :stopped? :bool, :display? :bool, :merged? :bool } { :base { :states { :cursor :list [] }, :sessions :list [] }, :store { :states { :cursor :list [] } } }";
  assert!(schema_should_embed(hint));

  let result = EffectsGraphResult {
    entry: "app.main/main!".into(),
    tree: EffectsGraphNode {
      ns: "app.main".into(),
      def: "main!".into(),
      fqn: "app.main/main!".into(),
      doc: None,
      source: "project".into(),
      state: vec![StateItem {
        kind: "watch".into(),
        name: "*reel".into(),
        type_hint: Some(hint.to_string()),
      }],
      transform: TransformInfo::default(),
      effects: vec![],
      children: vec![],
      circular: false,
      seen: false,
      depth_exceeded: false,
    },
    stats: EffectsGraphStats {
      reachable_count: 1,
      effect_sites: 0,
      state_items: 1,
      max_depth: 0,
      subgraph_count: 1,
    },
    display: EffectsGraphDisplayMeta {
      max_depth_limit: 2,
      detail: "summary".into(),
      include_core: false,
      ns_prefix: None,
      package_root: Some("app".into()),
    },
  };

  let text = format_as_ste_tree(&result, false);
  assert!(text.contains("watch    *reel\n"));
  assert!(!text.contains("schema: reel-schema"));
  assert!(text.contains("└── schema"));
  assert!(text.contains("reel-schema/reel ="));
  assert!(text.contains(":records"));
  assert!(text.contains(":base"));
}

#[test]
fn duplicate_atom_reads_merge_in_display() {
  let result = EffectsGraphResult {
    entry: "app.main/render!".into(),
    tree: EffectsGraphNode {
      ns: "app.main".into(),
      def: "render!".into(),
      fqn: "app.main/render!".into(),
      doc: None,
      source: "project".into(),
      state: vec![
        StateItem {
          kind: "atom-read".into(),
          name: "*reel".into(),
          type_hint: None,
        },
        StateItem {
          kind: "atom-read".into(),
          name: "*reel".into(),
          type_hint: None,
        },
      ],
      transform: TransformInfo::default(),
      effects: vec![],
      children: vec![],
      circular: false,
      seen: false,
      depth_exceeded: false,
    },
    stats: EffectsGraphStats {
      reachable_count: 1,
      effect_sites: 0,
      state_items: 2,
      max_depth: 0,
      subgraph_count: 1,
    },
    display: EffectsGraphDisplayMeta {
      max_depth_limit: 2,
      detail: "summary".into(),
      include_core: false,
      ns_prefix: None,
      package_root: Some("app".into()),
    },
  };

  let text = format_as_ste_tree(&result, false);
  assert_eq!(text.matches("atom     *reel (read)").count(), 1);
  assert!(text.contains("(×2)"));
}

#[test]
fn ste_tree_shows_inputs_and_output_sections() {
  let result = EffectsGraphResult {
    entry: "app.main/main!".into(),
    tree: EffectsGraphNode {
      ns: "app.main".into(),
      def: "dispatch!".into(),
      fqn: "app.main/dispatch!".into(),
      doc: None,
      source: "project".into(),
      state: vec![
        StateItem {
          kind: "param".into(),
          name: "event".into(),
          type_hint: Some(":map".into()),
        },
        StateItem {
          kind: "return".into(),
          name: "return".into(),
          type_hint: Some(":nil".into()),
        },
      ],
      transform: TransformInfo::default(),
      effects: vec![],
      children: vec![],
      circular: false,
      seen: false,
      depth_exceeded: false,
    },
    stats: EffectsGraphStats {
      reachable_count: 1,
      effect_sites: 0,
      state_items: 2,
      max_depth: 0,
      subgraph_count: 1,
    },
    display: EffectsGraphDisplayMeta {
      max_depth_limit: 2,
      detail: "summary".into(),
      include_core: false,
      ns_prefix: None,
      package_root: Some("app".into()),
    },
  };

  let text = format_as_ste_tree(&result, false);
  assert!(text.contains("├── Inputs"));
  assert!(text.contains("in       event"));
  assert!(text.contains("├── Output"));
  assert!(text.contains("out      :nil"));
}

#[test]
fn ste_tree_contains_core_sections() {
  let result = EffectsGraphResult {
    entry: "app.main/main!".into(),
    tree: EffectsGraphNode {
      ns: "app.main".into(),
      def: "main!".into(),
      fqn: "app.main/main!".into(),
      doc: None,
      source: "project".into(),
      state: vec![],
      transform: TransformInfo::default(),
      effects: vec![EffectItem {
        kind: "console".into(),
        target: "println".into(),
        count: 1,
      }],
      children: vec![EffectsGraphNode {
        ns: "app.main".into(),
        def: "dispatch!".into(),
        fqn: "app.main/dispatch!".into(),
        doc: Some("state update handler".into()),
        source: "project".into(),
        state: vec![],
        transform: TransformInfo::default(),
        effects: vec![],
        children: vec![],
        circular: false,
        seen: false,
        depth_exceeded: false,
      }],
      circular: false,
      seen: false,
      depth_exceeded: false,
    },
    stats: EffectsGraphStats {
      reachable_count: 2,
      effect_sites: 1,
      state_items: 0,
      max_depth: 1,
      subgraph_count: 1,
    },
    display: EffectsGraphDisplayMeta {
      max_depth_limit: 2,
      detail: "summary".into(),
      include_core: false,
      ns_prefix: None,
      package_root: Some("app".into()),
    },
  };

  let text = format_as_ste_tree(&result, false);
  assert!(text.contains("# Effects Graph"));
  assert!(text.contains("main/main!"));
  assert!(!text.contains("app.main/main!"));
  assert!(text.contains("console"));
  assert!(text.contains("println"));
  assert!(text.contains("[program]"));
}
