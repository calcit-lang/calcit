use super::*;

#[test]
fn parses_core_metadata_modes() {
  let default_args = ToplevelCalcit::from_args(&["calcit"], &["eval", ", 1"]).expect("parse default core-metadata");
  assert_eq!(default_args.core_metadata, CoreMetadataMode::Auto);

  for (raw, expected) in [
    ("auto", CoreMetadataMode::Auto),
    ("none", CoreMetadataMode::None),
    ("docs", CoreMetadataMode::Docs),
    ("tests", CoreMetadataMode::Tests),
    ("full", CoreMetadataMode::Full),
  ] {
    let parsed = ToplevelCalcit::from_args(&["calcit"], &["--core-metadata", raw, "eval", ", 1"])
      .unwrap_or_else(|e| panic!("failed to parse --core-metadata {raw}: {e:?}"));
    assert_eq!(parsed.core_metadata, expected, "mode {raw}");
  }

  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["--core-metadata", "invalid", "eval", ", 1"]).is_err(),
    "invalid --core-metadata value must be rejected"
  );
}

#[test]
fn parses_check_only_include_tests_flags() {
  let top = ToplevelCalcit::from_args(&["calcit"], &["--check-only", "--all-defs", "--include-tests"])
    .expect("parse top-level --include-tests");
  assert!(top.check_only);
  assert!(top.all_defs);
  assert!(top.include_tests);

  let js =
    ToplevelCalcit::from_args(&["calcit"], &["js", "--check-only", "--include-tests"]).expect("parse js --check-only --include-tests");
  let Some(CalcitCommand::EmitJs(opts)) = js.subcommand else {
    panic!("expected js subcommand");
  };
  assert!(opts.check_only);
  assert!(opts.include_tests);
}

#[test]
fn parses_config_unset_target() {
  let parsed = ToplevelCalcit::from_args(&["calcit"], &["config", "unset", "target"]).expect("parse config unset");
  let Some(CalcitCommand::Config(cmd)) = parsed.subcommand else {
    panic!("expected config subcommand");
  };
  let ConfigSubcommand::Unset(opts) = cmd.subcommand else {
    panic!("expected config unset subcommand");
  };
  assert_eq!(opts.entry, None);
  assert_eq!(opts.key, "target");

  let named = ToplevelCalcit::from_args(&["calcit"], &["config", "unset", "--entry", "server", "target"]).expect("parse named unset");
  let Some(CalcitCommand::Config(cmd)) = named.subcommand else {
    panic!("expected config subcommand");
  };
  let ConfigSubcommand::Unset(opts) = cmd.subcommand else {
    panic!("expected config unset subcommand");
  };
  assert_eq!(opts.entry.as_deref(), Some("server"));
}

#[test]
fn parses_public_wasm_commands_with_distinct_targets() {
  let wasm = ToplevelCalcit::from_args(&["calcit"], &["wasm", "app.cirru", "--emit-path", "target/core", "--check-only"])
    .expect("parse calcit wasm");
  let Some(CalcitCommand::EmitWasm(options)) = wasm.subcommand else {
    panic!("expected wasm subcommand");
  };
  assert_eq!(options.input.as_deref(), Some("app.cirru"));
  assert_eq!(options.emit_path.as_deref(), Some("target/core"));
  assert_eq!(options.boundary, "native");
  assert!(options.check_only);

  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasm", "--perceus", "-o", "dist/perceus.wasm"]).is_err(),
    "`wasm --perceus` must be rejected after 0.65.0 compatibility alias retirement"
  );

  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasm", "--legacy-wasm"]).is_err(),
    "`--legacy-wasm` must be rejected after legacy emit_wasm retirement"
  );

  let component =
    ToplevelCalcit::from_args(&["calcit"], &["wasm", "app.cirru", "--boundary", "component"]).expect("parse component boundary");
  let Some(CalcitCommand::EmitWasm(options)) = component.subcommand else {
    panic!("expected wasm subcommand");
  };
  assert_eq!(options.boundary, "component");

  let wasi =
    ToplevelCalcit::from_args(&["calcit"], &["wasi", "command.cirru", "--init-fn", "app.main/main!"]).expect("parse calcit wasi");
  let Some(CalcitCommand::EmitWasi(options)) = wasi.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.input.as_deref(), Some("command.cirru"));
  assert_eq!(options.init_fn.as_deref(), Some("app.main/main!"));
  assert_eq!(options.boundary, "component");
  assert_eq!(options.world, "command");
  assert_eq!(options.output, None);

  let wasi_output = ToplevelCalcit::from_args(
    &["calcit"],
    &["wasi", "app.cirru", "--world", "http", "--output", "build/web_api.wasm"],
  )
  .expect("parse calcit wasi --output");
  let Some(CalcitCommand::EmitWasi(options)) = wasi_output.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "http");
  assert_eq!(options.output.as_deref(), Some("build/web_api.wasm"));

  let wasm_short_output =
    ToplevelCalcit::from_args(&["calcit"], &["wasm", "app.cirru", "-o", "dist/core.wasm"]).expect("parse calcit wasm -o");
  let Some(CalcitCommand::EmitWasm(options)) = wasm_short_output.subcommand else {
    panic!("expected wasm subcommand");
  };
  assert_eq!(options.output.as_deref(), Some("dist/core.wasm"));
  assert!(!options.check_only);

  let http = ToplevelCalcit::from_args(&["calcit"], &["wasi", "http.cirru", "--world", "http"]).expect("parse WASI HTTP proxy world");
  let Some(CalcitCommand::EmitWasi(options)) = http.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.boundary, "component");
  assert_eq!(options.world, "http");
  assert_eq!(options.wasi_version, None);
  assert!(!options.emit_core);

  let http_020 = ToplevelCalcit::from_args(&["calcit"], &["wasi", "http.cirru", "--world", "http", "--wasi-version", "0.2.0"])
    .expect("parse WASI HTTP --wasi-version 0.2.0");
  let Some(CalcitCommand::EmitWasi(options)) = http_020.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "http");
  assert_eq!(options.wasi_version.as_deref(), Some("0.2.0"));

  let emit_core_http = ToplevelCalcit::from_args(&["calcit"], &["wasi", "http.cirru", "--world", "http", "--emit-core"])
    .expect("parse WASI HTTP emit-core flag");
  let Some(CalcitCommand::EmitWasi(options)) = emit_core_http.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "http");
  assert!(options.emit_core);

  let emit_core_cmd =
    ToplevelCalcit::from_args(&["calcit"], &["wasi", "command.cirru", "--emit-core"]).expect("parse WASI command emit-core flag");
  let Some(CalcitCommand::EmitWasi(options)) = emit_core_cmd.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "command");
  assert!(options.emit_core);

  let realtime =
    ToplevelCalcit::from_args(&["calcit"], &["wasi", "server.cirru", "--world", "realtime"]).expect("parse WASI realtime world");
  let Some(CalcitCommand::EmitWasi(options)) = realtime.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.boundary, "component");
  assert_eq!(options.world, "realtime");
  assert!(!options.emit_core);

  let emit_core_realtime = ToplevelCalcit::from_args(&["calcit"], &["wasi", "server.cirru", "--world", "realtime", "--emit-core"])
    .expect("parse WASI realtime emit-core flag");
  let Some(CalcitCommand::EmitWasi(options)) = emit_core_realtime.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "realtime");
  assert!(options.emit_core);

  let component = ToplevelCalcit::from_args(
    &["calcit"],
    &["wasi", "actor.cirru", "--world", "component", "--output", "build/component.wasm"],
  )
  .expect("parse WASI component world");
  let Some(CalcitCommand::EmitWasi(options)) = component.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.boundary, "component");
  assert_eq!(options.world, "component");
  assert_eq!(options.output.as_deref(), Some("build/component.wasm"));
  assert!(!options.emit_core);

  let emit_core_component = ToplevelCalcit::from_args(&["calcit"], &["wasi", "actor.cirru", "--world", "component", "--emit-core"])
    .expect("parse WASI component emit-core flag");
  let Some(CalcitCommand::EmitWasi(options)) = emit_core_component.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.world, "component");
  assert!(options.emit_core);

  let preview1 = ToplevelCalcit::from_args(&["calcit"], &["wasi", "command.cirru", "--boundary", "native"])
    .expect("parse WASI Preview 1 command boundary");
  let Some(CalcitCommand::EmitWasi(options)) = preview1.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.boundary, "native");
  assert!(!options.watch);

  let wasi_watch =
    ToplevelCalcit::from_args(&["calcit"], &["wasi", "-w", "command.cirru", "-o", "out.wasm"]).expect("parse calcit wasi -w");
  let Some(CalcitCommand::EmitWasi(options)) = wasi_watch.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert!(options.watch);
  assert_eq!(options.input.as_deref(), Some("command.cirru"));
  assert_eq!(options.output.as_deref(), Some("out.wasm"));

  let wasm_watch = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasm", "--watch"]).expect("parse calcit wasm --watch");
  let Some(CalcitCommand::EmitWasm(options)) = wasm_watch.subcommand else {
    panic!("expected wasm subcommand");
  };
  assert!(options.watch);
  assert_eq!(wasm_watch.input, "app.cirru");

  let top_wasi_watch = ToplevelCalcit::from_args(&["calcit"], &["-w", "app.cirru", "wasi"]).expect("parse top-level -w wasi");
  assert!(top_wasi_watch.watch);
  assert!(matches!(top_wasi_watch.subcommand, Some(CalcitCommand::EmitWasi(_))));
}

#[test]
fn parses_keep_going_check_report_options() {
  let command = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "--check-only", "--keep-going", "--format", "edn"])
    .expect("parse keep-going strict check");
  assert_eq!(command.input, "app.cirru");
  assert!(command.check_only);
  assert!(command.keep_going);
  assert_eq!(command.format, "edn");
}

#[test]
fn parses_incremental_check_only_option() {
  let command =
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "--check-only", "--incremental"]).expect("parse incremental strict check");
  assert_eq!(command.input, "app.cirru");
  assert!(command.check_only);
  assert!(command.incremental);
  assert!(!command.keep_going);
}

#[test]
fn parses_all_defs_check_only_option() {
  let command = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "--check-only", "--all-defs", "--format", "edn"])
    .expect("parse all-definitions strict check");
  assert!(command.check_only);
  assert!(command.all_defs);
  assert!(!command.summary_only);
  assert_eq!(command.format, "edn");
}

#[test]
fn parses_all_defs_summary_only_check_only_option() {
  let command = ToplevelCalcit::from_args(
    &["calcit"],
    &["app.cirru", "--check-only", "--all-defs", "--summary-only", "--format", "edn"],
  )
  .expect("parse all-definitions summary-only strict check");
  assert!(command.check_only);
  assert!(command.all_defs);
  assert!(command.summary_only);
  assert_eq!(command.format, "edn");
}

#[test]
fn parses_js_emit_path_and_rejects_retired_typed_ir_alias() {
  let command =
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "js", "--emit-path", "dist/typed-js"]).expect("parse js --emit-path");
  assert_eq!(command.input, "app.cirru");
  let Some(CalcitCommand::EmitJs(options)) = command.subcommand else {
    panic!("expected js subcommand");
  };
  assert_eq!(options.emit_path.as_deref(), Some("dist/typed-js"));
  assert!(!options.watch);
  assert!(!options.check_only);

  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "js", "--typed-ir"]).is_err(),
    "`js --typed-ir` must be rejected after 0.65.0 compatibility alias retirement"
  );
  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["--skip-arity-check", "app.cirru", "js"]).is_err(),
    "`--skip-arity-check` must be rejected after 0.65.0 retirement"
  );

  let default_js = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "js"]).expect("parse default js");
  let Some(CalcitCommand::EmitJs(default_options)) = default_js.subcommand else {
    panic!("expected js subcommand");
  };
  assert_eq!(default_options.emit_path, None);
}

#[test]
fn parses_js_check_only_all_defs_and_structured_options() {
  let command = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "app.cirru",
      "js",
      "--check-only",
      "--all-defs",
      "--summary-only",
      "--root-cause-only",
      "--include-schemas",
      "--format",
      "edn",
    ],
  )
  .expect("parse js --check-only --all-defs");
  let Some(CalcitCommand::EmitJs(options)) = command.subcommand else {
    panic!("expected js subcommand");
  };
  assert!(options.check_only);
  assert!(options.all_defs);
  assert!(options.summary_only);
  assert!(options.root_cause_only);
  assert!(options.include_schemas);
  assert_eq!(options.format.as_deref(), Some("edn"));
}

#[test]
fn parses_wasi_output_and_rejects_retired_perceus_alias() {
  let command = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasi", "-o", "dist/app.wasm"]).expect("parse wasi -o");
  assert_eq!(command.input, "app.cirru");
  let Some(CalcitCommand::EmitWasi(options)) = command.subcommand else {
    panic!("expected wasi subcommand");
  };
  assert_eq!(options.output.as_deref(), Some("dist/app.wasm"));

  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasi", "--perceus", "-o", "dist/app.wasm"]).is_err(),
    "`wasi --perceus` must be rejected after 0.65.0 compatibility alias retirement"
  );
  assert!(
    ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "wasi", "--legacy-wasm"]).is_err(),
    "`--legacy-wasm` must be rejected after legacy emit_wasm retirement"
  );
}

#[test]
fn parses_strict_typed_ir_flag() {
  let strict = ToplevelCalcit::from_args(&["calcit"], &["--strict-typed-ir", "app.cirru"]).expect("parse --strict-typed-ir");
  assert!(strict.strict_typed_ir);
  assert_eq!(strict.input, "app.cirru");

  let default_cmd = ToplevelCalcit::from_args(&["calcit"], &["app.cirru"]).expect("parse default");
  assert!(!default_cmd.strict_typed_ir);
}

#[test]
fn parses_analyze_typed_ir_summary_only_flag() {
  let cmd = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "app.cirru",
      "analyze",
      "typed-ir",
      "--ns",
      "app.domain",
      "--strict",
      "--summary-only",
      "--format",
      "edn",
    ],
  )
  .expect("parse analyze typed-ir --summary-only");
  let Some(CalcitCommand::Analyze(AnalyzeCommand {
    subcommand: AnalyzeSubcommand::TypedIr(typed_ir),
  })) = cmd.subcommand
  else {
    panic!("expected analyze typed-ir subcommand");
  };
  assert_eq!(typed_ir.ns.as_deref(), Some("app.domain"));
  assert!(typed_ir.strict);
  assert!(typed_ir.summary_only);
  assert_eq!(typed_ir.format, "edn");
}

#[test]
fn parses_query_search_ns_alias_and_rejects_filter_conflict() {
  let via_ns = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "query", "search", "foo", "--ns", "app.main"])
    .expect("parse query search --ns");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::Search(search_ns),
  })) = via_ns.subcommand
  else {
    panic!("expected query search subcommand");
  };
  assert_eq!(search_ns.ns.as_deref(), Some("app.main"));
  assert_eq!(search_ns.filter, None);
  assert_eq!(search_ns.effective_filter().expect("effective filter"), Some("app.main"));

  let via_filter = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "query", "search", "foo", "--filter", "app.main"])
    .expect("parse query search --filter");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::Search(search_filter),
  })) = via_filter.subcommand
  else {
    panic!("expected query search subcommand");
  };
  assert_eq!(search_filter.effective_filter().expect("effective filter"), Some("app.main"));

  let both = ToplevelCalcit::from_args(
    &["calcit"],
    &["app.cirru", "query", "search", "foo", "--filter", "app.main", "--ns", "app.other"],
  )
  .expect("argh parses both flags before conflict check");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::Search(search_both),
  })) = both.subcommand
  else {
    panic!("expected query search subcommand");
  };
  let err = search_both
    .effective_filter()
    .expect_err("passing both --filter and --ns must fail");
  assert!(err.contains("--filter") && err.contains("--ns"), "{err}");

  let expr_via_ns = ToplevelCalcit::from_args(&["calcit"], &["app.cirru", "query", "search-expr", "+ 1", "--ns", "app.main"])
    .expect("parse query search-expr --ns");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::SearchExpr(search_expr),
  })) = expr_via_ns.subcommand
  else {
    panic!("expected query search-expr subcommand");
  };
  assert_eq!(search_expr.effective_filter().expect("effective filter"), Some("app.main"));
}

#[test]
fn query_refs_subcommand_parses_inline_and_flag_options() {
  let inline = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "app.cirru",
      "query",
      "refs",
      "app.schema/User:email",
      "--ns",
      "app.main",
      "--limit",
      "10",
      "--summary-only",
      "--format",
      "edn",
    ],
  )
  .expect("parse query refs inline member");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::Refs(refs),
  })) = inline.subcommand
  else {
    panic!("expected query refs subcommand");
  };
  assert_eq!(refs.target, "app.schema/User:email");
  assert_eq!(refs.ns.as_deref(), Some("app.main"));
  assert_eq!(refs.limit, 10);
  assert!(refs.summary_only);
  assert_eq!(refs.format, "edn");
  assert_eq!(refs.field, None);

  let flagged = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "app.cirru",
      "query",
      "refs",
      "app.traits/Render",
      "--method",
      ".render",
      "--deps",
      "--transitive",
      "--max-depth",
      "3",
    ],
  )
  .expect("parse query refs --method");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::Refs(refs_flagged),
  })) = flagged.subcommand
  else {
    panic!("expected query refs subcommand");
  };
  assert!(refs_flagged.transitive);
  assert_eq!(refs_flagged.max_depth, Some(3));
  assert_eq!(refs_flagged.target, "app.traits/Render");
  assert_eq!(refs_flagged.method.as_deref(), Some(".render"));
  assert!(refs_flagged.deps);
}

#[test]
fn parses_test_backend_and_scope_flags() {
  let default_cmd = ToplevelCalcit::from_args(&["calcit"], &["test"]).expect("parse default test");
  let Some(CalcitCommand::Test(opts)) = default_cmd.subcommand else {
    panic!("expected test subcommand");
  };
  assert_eq!(opts.backend, "native");
  assert_eq!(opts.entry, None);
  assert_eq!(opts.ns, None);
  assert_eq!(opts.definition, None);
  assert_eq!(opts.format, "human");

  let all_cmd = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "app.cirru",
      "test",
      "--entry",
      "server",
      "--ns",
      "app.main",
      "--def",
      "add",
      "--backend",
      "all",
      "--tag",
      "unit",
      "--require-match",
      "--summary-only",
      "--format",
      "edn",
    ],
  )
  .expect("parse test --backend all");
  let Some(CalcitCommand::Test(opts)) = all_cmd.subcommand else {
    panic!("expected test subcommand");
  };
  assert_eq!(opts.entry.as_deref(), Some("server"));
  assert_eq!(opts.backend, "all");
  assert_eq!(opts.ns.as_deref(), Some("app.main"));
  assert_eq!(opts.definition.as_deref(), Some("add"));
  assert_eq!(opts.tag, vec!["unit".to_owned()]);
  assert!(opts.require_match);
  assert!(opts.summary_only);
  assert_eq!(opts.format, "edn");
}

#[test]
fn parses_edit_merge_positional_and_setup_git_forms() {
  let positional = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "edit",
      "merge",
      "base.cirru",
      "ours.cirru",
      "theirs.cirru",
      "--output",
      "merged.cirru",
      "--format",
      "edn",
    ],
  )
  .expect("parse positional edit merge");
  let Some(CalcitCommand::Edit(edit_cmd)) = positional.subcommand else {
    panic!("expected edit subcommand");
  };
  let EditSubcommand::Merge(opts) = edit_cmd.subcommand else {
    panic!("expected edit merge subcommand");
  };
  assert_eq!(opts.files, vec!["base.cirru", "ours.cirru", "theirs.cirru"]);
  assert_eq!(opts.output.as_deref(), Some("merged.cirru"));
  assert_eq!(opts.format, "edn");
  assert!(!opts.setup_git);

  let setup = ToplevelCalcit::from_args(&["calcit"], &["edit", "merge", "--setup-git", "--format", "json"])
    .expect("parse edit merge --setup-git");
  let Some(CalcitCommand::Edit(edit_cmd)) = setup.subcommand else {
    panic!("expected edit subcommand");
  };
  let EditSubcommand::Merge(opts) = edit_cmd.subcommand else {
    panic!("expected edit merge subcommand");
  };
  assert!(opts.setup_git);
  assert!(opts.files.is_empty());
  assert_eq!(opts.format, "json");

  let legacy = ToplevelCalcit::from_args(
    &["calcit"],
    &["ours.cirru", "edit", "merge", "--base", "base.cirru", "--theirs", "theirs.cirru"],
  )
  .expect("parse legacy edit merge");
  assert_eq!(legacy.input, "ours.cirru");
  let Some(CalcitCommand::Edit(edit_cmd)) = legacy.subcommand else {
    panic!("expected edit subcommand");
  };
  let EditSubcommand::Merge(opts) = edit_cmd.subcommand else {
    panic!("expected edit merge subcommand");
  };
  assert_eq!(opts.base.as_deref(), Some("base.cirru"));
  assert_eq!(opts.theirs.as_deref(), Some("theirs.cirru"));
}

#[test]
fn parses_opt_in_verify_and_test_addressing_flags() {
  let default_replace = ToplevelCalcit::from_args(
    &["calcit"],
    &["tree", "replace", "app.main/demo", "--path", "test:basic@1", "--code", "quote 2"],
  )
  .expect("parse default tree replace");
  let Some(CalcitCommand::Tree(TreeCommand {
    subcommand: TreeSubcommand::Replace(opts),
  })) = default_replace.subcommand
  else {
    panic!("expected tree replace");
  };
  assert!(!opts.verify, "--verify must default to false");
  assert_eq!(opts.path, "test:basic@1");

  let verified_replace = ToplevelCalcit::from_args(
    &["calcit"],
    &["tree", "replace", "app.main/demo", "--path", "@1", "--code", "quote 2", "--verify"],
  )
  .expect("parse tree replace --verify");
  let Some(CalcitCommand::Tree(TreeCommand {
    subcommand: TreeSubcommand::Replace(opts),
  })) = verified_replace.subcommand
  else {
    panic!("expected tree replace");
  };
  assert!(opts.verify);

  let default_def = ToplevelCalcit::from_args(&["calcit"], &["edit", "def", "app.main/demo", "--code", "quote $ def demo 1"])
    .expect("parse default edit def");
  let Some(CalcitCommand::Edit(EditCommand {
    subcommand: EditSubcommand::Def(def_opts),
  })) = default_def.subcommand
  else {
    panic!("expected edit def");
  };
  assert!(!def_opts.verify, "edit def --verify must default to false");

  let verified_def = ToplevelCalcit::from_args(
    &["calcit"],
    &["edit", "def", "app.main/demo", "--code", "quote $ def demo 1", "--verify"],
  )
  .expect("parse edit def --verify");
  let Some(CalcitCommand::Edit(EditCommand {
    subcommand: EditSubcommand::Def(def_opts),
  })) = verified_def.subcommand
  else {
    panic!("expected edit def");
  };
  assert!(def_opts.verify);

  let search_expr = ToplevelCalcit::from_args(
    &["calcit"],
    &[
      "query",
      "search-expr",
      "+ 1 2",
      "--filter",
      "app.main/demo",
      "--test",
      "basic",
      "--set-cursor",
      "0",
    ],
  )
  .expect("parse query search-expr --test");
  let Some(CalcitCommand::Query(QueryCommand {
    subcommand: QuerySubcommand::SearchExpr(search_opts),
  })) = search_expr.subcommand
  else {
    panic!("expected query search-expr");
  };
  assert_eq!(search_opts.test.as_deref(), Some("basic"));
  assert_eq!(search_opts.set_cursor, Some(0));

  let cursor_set = ToplevelCalcit::from_args(
    &["calcit"],
    &["cursor", "set", "app.main/demo", "--test", "basic", "--path", "@2.1"],
  )
  .expect("parse cursor set --test");
  let Some(CalcitCommand::Cursor(CursorCommand {
    subcommand: CursorSubcommand::Set(set_opts),
  })) = cursor_set.subcommand
  else {
    panic!("expected cursor set");
  };
  assert_eq!(set_opts.test.as_deref(), Some("basic"));
  assert_eq!(set_opts.path, "@2.1");
}
