use std::fs;
use std::path::Path;
use std::process::Command;

use cirru_edn::Edn;

// `program-ir.cirru` is a file format consumed by external viewers, so the
// artifact shape is checked at the CLI boundary.
fn emit_ir(emit_path: &Path, extra: &[&str]) -> Edn {
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("tests/fixtures/ir-sources.cirru")
    .args(["--emit-path", emit_path.to_str().expect("UTF-8 emit path"), "ir"])
    .args(extra)
    .output()
    .expect("run calcit ir");
  assert!(
    output.status.success(),
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  cirru_edn::parse(&fs::read_to_string(emit_path.join("program-ir.cirru")).expect("IR artifact")).expect("IR should be valid Cirru EDN")
}

fn member(value: &Edn, key: Edn) -> &Edn {
  let Edn::Map(map) = value else { panic!("expected a map: {value}") };
  map.get(&key).unwrap_or_else(|| panic!("missing {key}: {value}"))
}

fn has_member(value: &Edn, key: Edn) -> bool {
  matches!(value, Edn::Map(map) if map.get(&key).is_some())
}

fn path_types(def: &Edn) -> Vec<(String, String)> {
  let Edn::List(items) = member(def, Edn::tag("types")) else {
    panic!("types should be a list")
  };
  items
    .iter()
    .map(|item| match item {
      Edn::List(pair) => match (pair.get(0), pair.get(1)) {
        (Some(Edn::Str(path)), Some(Edn::Str(annotation))) => (path.to_string(), annotation.to_string()),
        _ => panic!("type entry should be [path type]: {item}"),
      },
      _ => panic!("type entry should be a list: {item}"),
    })
    .collect()
}

#[test]
fn ir_sources_carry_source_types_and_dependencies() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &["--sources-only"]);

  assert!(!has_member(&ir, Edn::tag("files")), "--sources-only skips lowered code");
  let meta = member(&ir, Edn::tag("meta"));
  assert_eq!(member(meta, Edn::tag("schema-version")), &Edn::Number(1.0));
  assert_eq!(member(meta, Edn::tag("package")), &Edn::str("app"));
  assert_eq!(member(meta, Edn::tag("calcit-version")), &Edn::str(env!("CARGO_PKG_VERSION")));
  let default_entry = member(member(meta, Edn::tag("entries")), Edn::str("default"));
  assert_eq!(member(default_entry, Edn::tag("init-fn")), &Edn::str("app.main/main!"));
  assert_eq!(member(default_entry, Edn::tag("reload-fn")), &Edn::str("app.main/reload!"));

  let sources = member(&ir, Edn::tag("sources"));
  let app = member(sources, Edn::str("app.main"));
  assert_eq!(member(app, Edn::tag("origin")), &Edn::tag("project"));
  assert_eq!(member(app, Edn::tag("ns-doc")), &Edn::str("IR sources fixture"));
  let defs = member(app, Edn::tag("defs"));

  let double = member(defs, Edn::str("double"));
  assert_eq!(member(double, Edn::tag("doc")), &Edn::str("Twice the input"));
  assert_eq!(member(double, Edn::tag("head")), &Edn::str("defn"));
  assert_eq!(member(double, Edn::tag("kind")), &Edn::tag("fn"));
  assert_eq!(member(double, Edn::tag("schema")), &Edn::str("Fn Number $ -> Number"));
  assert!(matches!(member(double, Edn::tag("source")), Edn::Quote(_)));
  assert!(matches!(member(double, Edn::tag("hash")), Edn::Str(hash) if hash.starts_with("md5:")));
  let types = path_types(double);
  // `twice` in `let (twice $ * n 2)` and the `(* n 2)` call it binds.
  assert!(types.contains(&("3.1.0.0".to_owned(), "Number".to_owned())), "{types:?}");
  assert!(types.contains(&("3.1.0.1".to_owned(), "Number".to_owned())), "{types:?}");

  // The head of a call to a builtin gets the builtin's signature.
  assert!(
    types.iter().any(|(path, t)| path == "3.1.0.1.0" && t.starts_with("Fn Number")),
    "{types:?}"
  );

  let main = member(defs, Edn::str("main!"));
  // The head of a call to another definition gets that definition's type.
  assert!(path_types(main).contains(&("3.0".to_owned(), "Fn Number $ -> Number".to_owned())));
  assert_eq!(
    member(main, Edn::tag("deps")),
    &Edn::List(cirru_edn::EdnListView(vec![Edn::str("app.main/double")]))
  );

  // Definitions the entry never reaches are still compiled for readers.
  let unused = member(defs, Edn::str("unused"));
  assert_eq!(member(unused, Edn::tag("type")), &Edn::str("Fn String $ -> String"));
  assert!(path_types(unused).contains(&("3".to_owned(), "String".to_owned())));

  // Typed decode calls name nominal types through a data-shape handle, not an import.
  let read_point = member(defs, Edn::str("read-point"));
  // Parameters are recorded even when their type is Dynamic.
  assert!(path_types(read_point).contains(&("2.0".to_owned(), "Dynamic".to_owned())));
  // A macro head such as `defstruct` lowers to another call and gets no type.
  assert!(!path_types(member(defs, Edn::str("Point"))).iter().any(|(path, _)| path == "0"));
  // A macro head written as a fully qualified `ns/def` is excluded too.
  assert!(
    !path_types(member(defs, Edn::str("qualified-macro")))
      .iter()
      .any(|(path, _)| path == "3.0")
  );
  assert_eq!(
    member(read_point, Edn::tag("deps")),
    &Edn::List(cirru_edn::EdnListView(vec![Edn::str("app.main/Point")]))
  );

  // A project namespace without definitions keeps its ns form for readers.
  let empty = member(sources, Edn::str("app.empty"));
  assert_eq!(member(empty, Edn::tag("ns-doc")), &Edn::str("Namespace without definitions"));
  assert!(matches!(member(empty, Edn::tag("ns-code")), Edn::Quote(_)));
  assert!(matches!(member(empty, Edn::tag("defs")), Edn::Map(map) if map.0.is_empty()));

  // Library namespaces list the definitions the compiled program holds.
  let core = member(sources, Edn::str("calcit.core"));
  assert_eq!(member(core, Edn::tag("origin")), &Edn::tag("core"));
  assert!(has_member(member(core, Edn::tag("defs")), Edn::str("*")));
  // Core syntax is a runtime stub; `:kind` names it as syntax.
  assert_eq!(
    member(member(member(core, Edn::tag("defs")), Edn::str("defn")), Edn::tag("kind")),
    &Edn::tag("syntax")
  );
}

#[test]
fn full_ir_keeps_lowered_files_next_to_sources() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &[]);

  let files = member(member(&ir, Edn::tag("files")), Edn::str("app.main"));
  let compiled = member(files, Edn::tag("defs"));
  assert!(
    matches!(member(compiled, Edn::str("double")), Edn::List(_)),
    "lowered code keeps its list shape"
  );
  let defs = member(member(member(&ir, Edn::tag("sources")), Edn::str("app.main")), Edn::tag("defs"));
  assert!(matches!(member(defs, Edn::str("double")), Edn::Map(_)));
  assert!(has_member(&ir, Edn::tag("meta")));
}

#[test]
fn ir_subcommand_accepts_emit_path_flag() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .arg("tests/fixtures/ir-sources.cirru")
    .args([
      "ir",
      "--sources-only",
      "--emit-path",
      directory.path().to_str().expect("UTF-8 emit path"),
    ])
    .output()
    .expect("run calcit ir --sources-only --emit-path");
  assert!(
    output.status.success(),
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  let ir_path = directory.path().join("program-ir.cirru");
  assert!(ir_path.is_file(), "expected IR artifact at {}", ir_path.display());
  let ir = cirru_edn::parse(&fs::read_to_string(&ir_path).expect("IR artifact")).expect("IR should be valid Cirru EDN");
  assert!(!has_member(&ir, Edn::tag("files")), "--sources-only skips lowered code");
  assert!(has_member(&ir, Edn::tag("sources")));
}

fn str_list(value: &Edn) -> Vec<String> {
  let Edn::List(items) = value else {
    panic!("expected a list of strings: {value}");
  };
  items
    .iter()
    .map(|item| match item {
      Edn::Str(s) => s.to_string(),
      _ => panic!("expected string item: {item}"),
    })
    .collect()
}

fn tag_list(value: &Edn) -> Vec<String> {
  let Edn::List(items) = value else {
    panic!("expected a list of tags: {value}");
  };
  items
    .iter()
    .map(|item| match item {
      Edn::Tag(t) => t.ref_str().to_owned(),
      _ => panic!("expected tag item: {item}"),
    })
    .collect()
}

#[test]
fn ir_sources_emit_layer_and_features_metadata() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &["--sources-only"]);

  // `:schema-version` stays 1 and the artifact roundtrips losslessly as Cirru EDN.
  assert_eq!(member(member(&ir, Edn::tag("meta")), Edn::tag("schema-version")), &Edn::Number(1.0));
  let formatted = cirru_edn::format(&ir, true).expect("format IR as Cirru EDN");
  let reparsed = cirru_edn::parse(&formatted).expect("reparse formatted IR");
  assert_eq!(reparsed, ir);

  let sources = member(&ir, Edn::tag("sources"));
  let app_defs = member(member(sources, Edn::str("app.main")), Edn::tag("defs"));
  let macro_defs = member(member(sources, Edn::str("app.macros")), Edn::tag("defs"));

  // Pure static-core function omits `:features`.
  let double = member(app_defs, Edn::str("double"));
  assert_eq!(member(double, Edn::tag("layer")), &Edn::tag("static-core"));
  assert!(!has_member(double, Edn::tag("features")));

  // Effectful static-core function carries sorted `:features` tags.
  let log_and_bump = member(app_defs, Edn::str("log-and-bump!"));
  assert_eq!(member(log_and_bump, Edn::tag("layer")), &Edn::tag("static-core"));
  assert_eq!(tag_list(member(log_and_bump, Edn::tag("features"))), vec!["io", "state"]);

  // JS FFI boundary function carries `:js-ffi-boundary` layer and `:js-ffi` feature.
  let js_now = member(app_defs, Edn::str("js-now"));
  assert_eq!(member(js_now, Edn::tag("layer")), &Edn::tag("js-ffi-boundary"));
  assert_eq!(tag_list(member(js_now, Edn::tag("features"))), vec!["js-ffi"]);

  // Dynamic boundary function carries `:dynamic-boundary` layer and omits `:features`.
  let read_point = member(app_defs, Edn::str("read-point"));
  assert_eq!(member(read_point, Edn::tag("layer")), &Edn::tag("dynamic-boundary"));
  assert!(!has_member(read_point, Edn::tag("features")));

  // Compile-time macro carries `:compile-time-macro` layer.
  let twice = member(macro_defs, Edn::str("twice"));
  assert_eq!(member(twice, Edn::tag("layer")), &Edn::tag("compile-time-macro"));
  assert!(!has_member(twice, Edn::tag("features")));
}

#[test]
fn ir_sources_emit_nominal_shape_traits_and_implementors() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &["--sources-only"]);

  let defs = member(member(member(&ir, Edn::tag("sources")), Edn::str("app.main")), Edn::tag("defs"));

  // Non-nominal functions omit `:shape`, `:traits`, and `:implementors`.
  let double = member(defs, Edn::str("double"));
  assert!(!has_member(double, Edn::tag("shape")));
  assert!(!has_member(double, Edn::tag("traits")));
  assert!(!has_member(double, Edn::tag("implementors")));

  // Non-generic `defstruct` omits `:generics` and reports fields + traits.
  let point = member(defs, Edn::str("Point"));
  let point_shape = member(point, Edn::tag("shape"));
  assert_eq!(member(point_shape, Edn::tag("kind")), &Edn::tag("struct"));
  assert!(!has_member(point_shape, Edn::tag("generics")));
  assert_eq!(
    member(point_shape, Edn::tag("fields")),
    &Edn::List(cirru_edn::EdnListView(vec![Edn::map_from_iter([
      (Edn::tag("name"), Edn::str("x")),
      (Edn::tag("type"), Edn::str("Number")),
    ])]))
  );
  let point_traits = str_list(member(point, Edn::tag("traits")));
  assert!(point_traits.contains(&"calcit.core/Eq".to_owned()), "{point_traits:?}");
  assert!(!has_member(point, Edn::tag("implementors")));

  // Generic `defstruct` implementing a custom trait reports `:generics`, `:fields`, and sorted `:traits`.
  let boxed = member(defs, Edn::str("Boxed"));
  let boxed_shape = member(boxed, Edn::tag("shape"));
  assert_eq!(member(boxed_shape, Edn::tag("kind")), &Edn::tag("struct"));
  assert_eq!(str_list(member(boxed_shape, Edn::tag("generics"))), vec!["T"]);
  assert_eq!(
    member(boxed_shape, Edn::tag("fields")),
    &Edn::List(cirru_edn::EdnListView(vec![Edn::map_from_iter([
      (Edn::tag("name"), Edn::str("value")),
      (Edn::tag("type"), Edn::str("T")),
    ])]))
  );
  let boxed_traits = str_list(member(boxed, Edn::tag("traits")));
  let mut sorted_boxed_traits = boxed_traits.clone();
  sorted_boxed_traits.sort();
  assert_eq!(boxed_traits, sorted_boxed_traits);
  assert!(boxed_traits.contains(&"app.main/Labelled".to_owned()), "{boxed_traits:?}");

  // Generic `defenum` reports `:generics`, `:variants` with `:tag`/`:payload`, and `:traits`.
  let choice = member(defs, Edn::str("Choice"));
  let choice_shape = member(choice, Edn::tag("shape"));
  assert_eq!(member(choice_shape, Edn::tag("kind")), &Edn::tag("enum"));
  assert_eq!(str_list(member(choice_shape, Edn::tag("generics"))), vec!["T"]);
  assert_eq!(
    member(choice_shape, Edn::tag("variants")),
    &Edn::List(cirru_edn::EdnListView(vec![
      Edn::map_from_iter([
        (Edn::tag("tag"), Edn::tag("some")),
        (Edn::tag("payload"), Edn::List(cirru_edn::EdnListView(vec![Edn::str("T")]))),
      ]),
      Edn::map_from_iter([
        (Edn::tag("tag"), Edn::tag("none")),
        (Edn::tag("payload"), Edn::List(cirru_edn::EdnListView(vec![]))),
      ]),
    ]))
  );
  let choice_traits = str_list(member(choice, Edn::tag("traits")));
  assert!(choice_traits.contains(&"app.main/Labelled".to_owned()), "{choice_traits:?}");

  // `defunion` reports `:kind :union`, `:members`, omits `:generics`, and reports shared `:traits`.
  let scalar = member(defs, Edn::str("Scalar"));
  let scalar_shape = member(scalar, Edn::tag("shape"));
  assert_eq!(member(scalar_shape, Edn::tag("kind")), &Edn::tag("union"));
  assert!(!has_member(scalar_shape, Edn::tag("generics")));
  assert_eq!(str_list(member(scalar_shape, Edn::tag("members"))), vec!["String", "Number"]);
  let scalar_traits = str_list(member(scalar, Edn::tag("traits")));
  assert!(scalar_traits.contains(&"calcit.core/Eq".to_owned()), "{scalar_traits:?}");

  // `deftype` nominal alias reports instantiated `:shape` (no `:generics`) and `:traits`.
  let num_box = member(defs, Edn::str("NumBox"));
  let num_box_shape = member(num_box, Edn::tag("shape"));
  assert_eq!(member(num_box_shape, Edn::tag("kind")), &Edn::tag("struct"));
  assert!(!has_member(num_box_shape, Edn::tag("generics")));
  assert_eq!(
    member(num_box_shape, Edn::tag("fields")),
    &Edn::List(cirru_edn::EdnListView(vec![Edn::map_from_iter([
      (Edn::tag("name"), Edn::str("value")),
      (Edn::tag("type"), Edn::str("Number")),
    ])]))
  );
  let num_box_traits = str_list(member(num_box, Edn::tag("traits")));
  assert!(num_box_traits.contains(&"app.main/Labelled".to_owned()), "{num_box_traits:?}");

  // `deftrait` reports `:kind :trait`, `:methods`, and sorted `:implementors`, omitting `:traits`.
  let labelled = member(defs, Edn::str("Labelled"));
  let labelled_shape = member(labelled, Edn::tag("shape"));
  assert_eq!(member(labelled_shape, Edn::tag("kind")), &Edn::tag("trait"));
  let Edn::List(methods) = member(labelled_shape, Edn::tag("methods")) else {
    panic!("expected trait methods list");
  };
  assert_eq!(methods.len(), 1);
  let method0 = methods.get(0).expect("first trait method");
  assert_eq!(member(method0, Edn::tag("name")), &Edn::str("label"));
  assert!(
    matches!(member(method0, Edn::tag("type")), Edn::Str(t) if t.contains("Fn Self") && t.contains("-> String")),
    "unexpected method type: {method0}"
  );
  assert_eq!(
    str_list(member(labelled, Edn::tag("implementors"))),
    vec!["app.main/Boxed", "app.main/Choice"]
  );
  assert!(!has_member(labelled, Edn::tag("traits")));
}

fn opt_str_list(value: &Edn, key: &str) -> Vec<String> {
  if has_member(value, Edn::tag(key)) {
    str_list(member(value, Edn::tag(key)))
  } else {
    vec![]
  }
}

fn assert_call_graph_invariants(ir: &Edn) {
  use std::collections::{BTreeMap, BTreeSet};

  let Edn::Map(sources) = member(ir, Edn::tag("sources")) else {
    panic!("expected :sources map");
  };

  let mut defs_by_id: BTreeMap<String, &Edn> = BTreeMap::new();
  for (ns_key, ns_val) in &sources.0 {
    let Edn::Str(ns) = ns_key else {
      panic!("expected string namespace key: {ns_key}");
    };
    let Edn::Map(defs) = member(ns_val, Edn::tag("defs")) else {
      panic!("expected :defs map in {ns}");
    };
    for (def_key, def_val) in &defs.0 {
      let Edn::Str(def) = def_key else {
        panic!("expected string def key in {ns}: {def_key}");
      };
      defs_by_id.insert(format!("{ns}/{def}"), def_val);
    }
  }

  for (id, def_val) in &defs_by_id {
    let deps = str_list(member(def_val, Edn::tag("deps")));
    let calls = opt_str_list(def_val, "calls");
    let callers = opt_str_list(def_val, "callers");
    let referenced_by = opt_str_list(def_val, "referenced-by");

    for (label, list) in [
      ("deps", &deps),
      ("calls", &calls),
      ("callers", &callers),
      ("referenced-by", &referenced_by),
    ] {
      let unique: Vec<String> = list.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
      assert_eq!(list, &unique, "{id} :{label} must be strictly sorted and deduplicated");
      assert!(!list.contains(id), "{id} :{label} must exclude self-reference");
    }

    let dep_set: BTreeSet<&String> = deps.iter().collect();
    for callee in &calls {
      assert!(dep_set.contains(callee), "{id}: callee {callee} must also appear in :deps");
      if let Some(target_def) = defs_by_id.get(callee) {
        let target_callers = opt_str_list(target_def, "callers");
        assert!(
          target_callers.contains(id),
          "{id} calls {callee}, so {callee} :callers must contain {id}: {target_callers:?}"
        );
      }
    }

    for dep in &deps {
      if let Some(target_def) = defs_by_id.get(dep) {
        let target_refs = opt_str_list(target_def, "referenced-by");
        assert!(
          target_refs.contains(id),
          "{id} depends on {dep}, so {dep} :referenced-by must contain {id}: {target_refs:?}"
        );
      }
    }

    let ref_set: BTreeSet<&String> = referenced_by.iter().collect();
    for caller in &callers {
      assert!(ref_set.contains(caller), "{id}: caller {caller} must also appear in :referenced-by");
      let caller_def = defs_by_id
        .get(caller)
        .unwrap_or_else(|| panic!("{id} :callers references unknown def {caller}"));
      assert!(
        opt_str_list(caller_def, "calls").contains(id),
        "{caller} is in {id} :callers, so {caller} :calls must contain {id}"
      );
    }

    for referrer in &referenced_by {
      let referrer_def = defs_by_id
        .get(referrer)
        .unwrap_or_else(|| panic!("{id} :referenced-by references unknown def {referrer}"));
      assert!(
        str_list(member(referrer_def, Edn::tag("deps"))).contains(id),
        "{referrer} is in {id} :referenced-by, so {referrer} :deps must contain {id}"
      );
    }
  }
}

#[test]
fn ir_sources_emit_call_graph_and_reverse_references() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &["--sources-only"]);

  assert_call_graph_invariants(&ir);

  let sources = member(&ir, Edn::tag("sources"));
  let app_defs = member(member(sources, Edn::str("app.main")), Edn::tag("defs"));
  let macro_defs = member(member(sources, Edn::str("app.macros")), Edn::tag("defs"));

  // Direct call edge: `main!` -> `double`.
  let main = member(app_defs, Edn::str("main!"));
  assert_eq!(str_list(member(main, Edn::tag("calls"))), vec!["app.main/double"]);
  assert!(!has_member(main, Edn::tag("callers")));
  assert!(!has_member(main, Edn::tag("referenced-by")));

  // Higher-order value reference (`map-double` passes `double` to `map`) appears in
  // `:deps` / `:referenced-by` without polluting `:calls` / `:callers`.
  let map_double = member(app_defs, Edn::str("map-double"));
  assert_eq!(str_list(member(map_double, Edn::tag("calls"))), vec!["calcit.core/&list:map"]);
  assert_eq!(
    str_list(member(map_double, Edn::tag("deps"))),
    vec!["app.main/double", "calcit.core/&list:map"]
  );

  let double = member(app_defs, Edn::str("double"));
  assert_eq!(str_list(member(double, Edn::tag("calls"))), vec!["calcit.core/*"]);
  assert_eq!(str_list(member(double, Edn::tag("callers"))), vec!["app.main/main!"]);
  assert_eq!(
    str_list(member(double, Edn::tag("referenced-by"))),
    vec!["app.main/main!", "app.main/map-double"]
  );

  // Macro call edge survives preprocessing: `qualified-macro` -> `app.macros/twice`.
  let qualified_macro = member(app_defs, Edn::str("qualified-macro"));
  assert_eq!(str_list(member(qualified_macro, Edn::tag("calls"))), vec!["app.macros/twice"]);
  assert_eq!(str_list(member(qualified_macro, Edn::tag("deps"))), vec!["app.macros/twice"]);

  let twice = member(macro_defs, Edn::str("twice"));
  assert_eq!(str_list(member(twice, Edn::tag("callers"))), vec!["app.main/qualified-macro"]);
  assert_eq!(str_list(member(twice, Edn::tag("referenced-by"))), vec!["app.main/qualified-macro"]);

  // Schema-only and typed-decode nominal references flow into `Point`'s `:referenced-by`.
  let point_x = member(app_defs, Edn::str("point-x"));
  assert!(!has_member(point_x, Edn::tag("calls")));
  assert_eq!(str_list(member(point_x, Edn::tag("deps"))), vec!["app.main/Point"]);

  let point = member(app_defs, Edn::str("Point"));
  assert!(!has_member(point, Edn::tag("callers")));
  assert_eq!(
    str_list(member(point, Edn::tag("referenced-by"))),
    vec!["app.main/point-x", "app.main/read-point"]
  );

  // Mutable state ref usage appears in `:referenced-by` without `:callers`.
  let counter = member(app_defs, Edn::str("*counter"));
  assert!(!has_member(counter, Edn::tag("callers")));
  assert_eq!(str_list(member(counter, Edn::tag("referenced-by"))), vec!["app.main/log-and-bump!"]);

  // Nominal/impl/alias cross-references.
  let boxed = member(app_defs, Edn::str("Boxed"));
  assert_eq!(
    str_list(member(boxed, Edn::tag("referenced-by"))),
    vec!["app.main/BoxedLabelledImpl", "app.main/NumBox"]
  );
  let num_box = member(app_defs, Edn::str("NumBox"));
  assert_eq!(str_list(member(num_box, Edn::tag("deps"))), vec!["app.main/Boxed"]);
  let labelled = member(app_defs, Edn::str("Labelled"));
  assert_eq!(
    str_list(member(labelled, Edn::tag("referenced-by"))),
    vec![
      "app.main/Boxed",
      "app.main/BoxedLabelledImpl",
      "app.main/Choice",
      "app.main/ChoiceLabelledImpl"
    ]
  );

  // Self-recursive definition excludes itself from `:calls`, `:callers`, `:deps`, `:referenced-by`.
  let countdown = member(app_defs, Edn::str("countdown"));
  assert!(!opt_str_list(countdown, "calls").contains(&"app.main/countdown".to_owned()));
  assert!(!has_member(countdown, Edn::tag("callers")));
  assert!(!has_member(countdown, Edn::tag("referenced-by")));

  // Unreferenced definition omits `:callers` and `:referenced-by`.
  let unused = member(app_defs, Edn::str("unused"));
  assert!(!has_member(unused, Edn::tag("callers")));
  assert!(!has_member(unused, Edn::tag("referenced-by")));
}

#[test]
fn full_ir_also_emits_call_graph_and_reverse_references() {
  let directory = tempfile::tempdir().expect("create emit directory");
  let ir = emit_ir(directory.path(), &[]);

  assert!(has_member(&ir, Edn::tag("files")));
  assert_call_graph_invariants(&ir);

  let app_defs = member(member(member(&ir, Edn::tag("sources")), Edn::str("app.main")), Edn::tag("defs"));
  assert_eq!(
    str_list(member(member(app_defs, Edn::str("double")), Edn::tag("callers"))),
    vec!["app.main/main!"]
  );
  assert_eq!(
    str_list(member(member(app_defs, Edn::str("Point")), Edn::tag("referenced-by"))),
    vec!["app.main/point-x", "app.main/read-point"]
  );
}
