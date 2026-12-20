//! CLI integration tests for `query type` bidirectional Type <-> Trait <-> Shape
//! topology, `--compact`, and `--filter` (#3660).

use cirru_edn::Edn;
use std::process::{Command, Output};

fn run_query_type(snapshot: Option<&str>, args: &[&str]) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_calcit"));
  cmd.env("NO_COLOR", "1").args(["--tips-level", "none"]);
  if let Some(path) = snapshot {
    cmd.arg(path);
  }
  cmd.args(["query", "type"]).args(args);
  let output = cmd.output().expect("calcit query type should run");
  assert!(
    output.status.success(),
    "query type {:?} failed\nstdout:\n{}\nstderr:\n{}",
    args,
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  output
}

fn query_type_json(snapshot: Option<&str>, args: &[&str]) -> (String, serde_json::Value) {
  let mut full_args = args.to_vec();
  full_args.extend(["--format", "json"]);
  let output = run_query_type(snapshot, &full_args);
  let stdout = String::from_utf8(output.stdout).expect("stdout should be utf-8");
  let value = serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("invalid json: {error}\n{stdout}"));
  (stdout, value)
}

fn query_type_edn(snapshot: Option<&str>, args: &[&str]) -> (String, Edn) {
  let mut full_args = args.to_vec();
  full_args.extend(["--format", "edn"]);
  let output = run_query_type(snapshot, &full_args);
  let stdout = String::from_utf8(output.stdout).expect("stdout should be utf-8");
  let edn = cirru_edn::parse(&stdout).unwrap_or_else(|error| panic!("invalid edn: {error}\n{stdout}"));
  (stdout, edn)
}

fn edn_map_get<'a>(edn: &'a Edn, key: &str) -> Option<&'a Edn> {
  let Edn::Map(map) = edn else {
    return None;
  };
  map.0.get(&Edn::tag(key))
}

fn edn_string_list(edn: &Edn) -> Vec<String> {
  let Edn::List(items) = edn else {
    panic!("expected Edn::List, got {edn:?}");
  };
  items
    .0
    .iter()
    .map(|item| match item {
      Edn::Str(text) => text.to_string(),
      other => panic!("expected Edn::Str, got {other:?}"),
    })
    .collect()
}

#[test]
fn query_type_list_edn_includes_sorted_traits() {
  let (_, edn) = query_type_edn(None, &["List"]);
  let data = edn_map_get(&edn, "data").expect("envelope should have :data");
  assert_eq!(edn_map_get(data, "kind"), Some(&Edn::str("builtin")));
  let traits = edn_string_list(edn_map_get(data, "traits").expect("List should include :traits"));
  let mut sorted = traits.clone();
  sorted.sort();
  assert_eq!(traits, sorted, ":traits must be sorted");
  for expected in ["calcit.core/Countable", "calcit.core/Eq", "calcit.core/Mappable"] {
    assert!(
      traits.iter().any(|t| t == expected),
      "List :traits should contain {expected}, got {traits:?}"
    );
  }
  assert!(edn_map_get(data, "shape").is_none(), "builtin List should not emit :shape");
}

#[test]
fn query_type_struct_enum_and_union_include_shape_and_traits() {
  // 1. Project defstruct with custom trait impls
  let (_, struct_report) = query_type_json(Some("calcit/test-traits.cirru"), &["test-traits.assoc/NumberPair"]);
  let data = &struct_report["data"];
  assert_eq!(data["kind"], "struct");
  assert_eq!(data["shape"]["kind"], "struct");
  assert_eq!(
    data["shape"]["fields"],
    serde_json::json!([
      { "name": ":a", "type": "Number" },
      { "name": ":b", "type": "Number" },
    ])
  );
  let struct_traits: Vec<&str> = data["traits"]
    .as_array()
    .expect("struct traits")
    .iter()
    .filter_map(serde_json::Value::as_str)
    .collect();
  assert!(struct_traits.contains(&"calcit.core/Lookup"), "{struct_traits:?}");
  assert!(struct_traits.contains(&"calcit.core/Sequence"), "{struct_traits:?}");
  assert!(struct_traits.contains(&"calcit.core/Eq"), "{struct_traits:?}");

  // 2. Instantiated defenum (Option Number)
  let (_, enum_report) = query_type_json(None, &["Option Number"]);
  let enum_data = &enum_report["data"];
  assert_eq!(enum_data["kind"], "enum");
  assert_eq!(enum_data["shape"]["kind"], "enum");
  assert_eq!(
    enum_data["shape"]["variants"],
    serde_json::json!([
      { "tag": ":some", "payload_types": ["Number"] },
      { "tag": ":none", "payload_types": [] },
    ])
  );
  let enum_traits: Vec<&str> = enum_data["traits"]
    .as_array()
    .expect("enum traits")
    .iter()
    .filter_map(serde_json::Value::as_str)
    .collect();
  assert!(enum_traits.contains(&"calcit.core/Mappable"), "{enum_traits:?}");
  assert!(enum_traits.contains(&"calcit.core/OptionOps"), "{enum_traits:?}");

  // 3. Project defunion
  let (_, union_report) = query_type_json(Some("calcit/test-union.cirru"), &["test-union.main/CssValue"]);
  let union_data = &union_report["data"];
  assert_eq!(union_data["kind"], "union");
  assert_eq!(union_data["shape"]["kind"], "union");
  assert_eq!(union_data["shape"]["members"], serde_json::json!(["String", "Number"]));
  let union_traits: Vec<&str> = union_data["traits"]
    .as_array()
    .expect("union traits")
    .iter()
    .filter_map(serde_json::Value::as_str)
    .collect();
  assert!(union_traits.contains(&"calcit.core/Eq"), "{union_traits:?}");
  assert!(union_traits.contains(&"calcit.core/Debug"), "{union_traits:?}");
  assert!(!union_traits.contains(&"calcit.core/Countable"), "{union_traits:?}");
}

#[test]
fn query_type_trait_lists_implementors_and_required_methods() {
  // Bare core trait name
  let (_, edn) = query_type_edn(None, &["Countable"]);
  let data = edn_map_get(&edn, "data").expect("envelope should have :data");
  assert_eq!(edn_map_get(data, "kind"), Some(&Edn::str("trait")));
  assert_eq!(edn_map_get(data, "resolved-from"), Some(&Edn::str("source trait definition")));
  let implementors = edn_string_list(edn_map_get(data, "implementors").expect("Countable should list :implementors"));
  let mut sorted = implementors.clone();
  sorted.sort();
  assert_eq!(implementors, sorted, ":implementors must be sorted");
  for expected in ["List", "Map", "Set", "String", "Tuple", "calcit.core/Option", "calcit.core/Result"] {
    assert!(
      implementors.iter().any(|item| item == expected),
      "Countable :implementors should contain {expected}, got {implementors:?}"
    );
  }

  // Project trait with project implementors
  let (_, proj_trait) = query_type_json(Some("calcit/test-traits.cirru"), &["test-traits.assoc/Container"]);
  let proj_data = &proj_trait["data"];
  assert_eq!(proj_data["kind"], "trait");
  let proj_impls: Vec<&str> = proj_data["implementors"]
    .as_array()
    .expect("project trait implementors")
    .iter()
    .filter_map(serde_json::Value::as_str)
    .collect();
  assert!(proj_impls.contains(&"test-traits.assoc/GenericBox"), "{proj_impls:?}");
  assert!(proj_impls.contains(&"test-traits.assoc/IntBox"), "{proj_impls:?}");
  assert!(proj_impls.contains(&"test-traits.assoc/TextBox"), "{proj_impls:?}");
  let methods: Vec<&str> = proj_data["methods"]
    .as_array()
    .expect("trait methods")
    .iter()
    .filter_map(|m| m["name"].as_str())
    .collect();
  assert_eq!(methods, vec![".first-item"]);

  // Qualified core trait queried against a project snapshot includes both core and project implementors
  let (_, lookup) = query_type_json(Some("calcit/test-traits.cirru"), &["calcit.core/Lookup"]);
  let lookup_impls: Vec<&str> = lookup["data"]["implementors"]
    .as_array()
    .expect("Lookup implementors")
    .iter()
    .filter_map(serde_json::Value::as_str)
    .collect();
  assert!(lookup_impls.contains(&"List"), "{lookup_impls:?}");
  assert!(lookup_impls.contains(&"Map"), "{lookup_impls:?}");
  assert!(lookup_impls.contains(&"test-traits.assoc/NumberPair"), "{lookup_impls:?}");
}

#[test]
fn query_type_filter_and_compact_reduce_output_and_omit_empty_fields() {
  let (default_edn, _) = query_type_edn(None, &["List"]);
  let (compact_edn, _) = query_type_edn(None, &["List", "--compact"]);
  let (filtered_compact_edn, filtered_parsed) = query_type_edn(None, &["List", "--filter", "MAP", "--compact"]);

  assert!(
    compact_edn.len() * 100 < default_edn.len() * 65,
    "expected --compact EDN ({}) to be <65% of default EDN ({})",
    compact_edn.len(),
    default_edn.len()
  );
  assert!(
    filtered_compact_edn.len() * 10 < default_edn.len(),
    "expected --filter map --compact EDN ({}) to be <10% of default EDN ({})",
    filtered_compact_edn.len(),
    default_edn.len()
  );

  let data = edn_map_get(&filtered_parsed, "data").expect(":data");
  let Edn::List(methods) = edn_map_get(data, "methods").expect(":methods") else {
    panic!("expected :methods list");
  };
  assert!(!methods.0.is_empty(), "List --filter MAP should match methods");
  for method in &methods.0 {
    let Some(Edn::Str(name)) = edn_map_get(method, "name") else {
      panic!("method should have :name");
    };
    assert!(
      name.to_ascii_lowercase().contains("map"),
      "filtered method `{name}` should contain `map`"
    );
    assert!(edn_map_get(method, "bounds").is_none(), "compact method should omit empty :bounds");
    assert!(
      edn_map_get(method, "features").is_none(),
      "compact method should omit empty :features"
    );
    assert!(
      edn_map_get(method, "rest-type").is_none(),
      "compact method should omit nil :rest-type"
    );
    assert!(edn_map_get(method, "detail").is_none(), "compact method should omit :detail");
    assert!(
      edn_map_get(method, "call-types").is_none(),
      "compact method should omit :call-types"
    );
  }

  // Human compact table output
  let compact_human = run_query_type(None, &["List", "--filter", "map", "--compact"]);
  let compact_human_text = String::from_utf8(compact_human.stdout).expect("utf-8");
  assert!(compact_human_text.contains("| Method | Signature | Status | Origin |"));
  assert!(compact_human_text.contains("| `.map` |"));
  assert!(!compact_human_text.contains("implementation reference, not a second recommended call form"));
}

#[test]
fn query_type_help_replaces_legacy_type_syntax_example() {
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .args(["query", "type", "--help"])
    .output()
    .expect("query type --help should run");
  assert!(output.status.success());
  let help = String::from_utf8(output.stdout).expect("utf-8");
  assert!(!help.contains(":: 'List 'Number"), "help should not show retired syntax:\n{help}");
  assert!(help.contains("List Number"), "help should show modern type syntax:\n{help}");
  assert!(help.contains("calcit.core/Countable"), "help should show trait example:\n{help}");
  assert!(help.contains("--compact"), "help should document --compact:\n{help}");
  assert!(help.contains("--filter"), "help should document --filter:\n{help}");
}

#[test]
fn query_type_resolves_bare_core_types_and_parameterized_expressions() {
  // 1. Bare Option --compact in human, edn, and json
  let option_human = run_query_type(Some("calcit/test.cirru"), &["Option", "--compact"]);
  let option_human_text = String::from_utf8(option_human.stdout).expect("utf-8");
  assert!(option_human_text.contains("- Kind: `enum`"), "{option_human_text}");
  assert!(option_human_text.contains("| `.unwrap-or` |"), "{option_human_text}");

  let (_, option_edn) = query_type_edn(Some("calcit/test.cirru"), &["Option", "--compact"]);
  let option_edn_data = edn_map_get(&option_edn, "data").expect(":data");
  assert_eq!(edn_map_get(option_edn_data, "kind"), Some(&Edn::str("enum")));
  assert_eq!(
    edn_map_get(option_edn_data, "resolved-from"),
    Some(&Edn::str("resolved core nominal definition"))
  );

  let (_, option_json) = query_type_json(Some("calcit/test.cirru"), &["Option", "--compact"]);
  assert_eq!(option_json["data"]["kind"], "enum");
  assert_eq!(option_json["data"]["shape"]["generics"], serde_json::json!(["T"]));

  // 2. Bare Result --compact
  let (_, result_json) = query_type_json(Some("calcit/test.cirru"), &["Result", "--compact"]);
  assert_eq!(result_json["data"]["kind"], "enum");
  assert_eq!(result_json["data"]["shape"]["generics"], serde_json::json!(["T", "E"]));

  // 3. Parameterized Option Number --compact and Result String Number --compact
  let (_, opt_num_json) = query_type_json(Some("calcit/test.cirru"), &["Option Number", "--compact"]);
  assert_eq!(opt_num_json["data"]["kind"], "enum");
  assert_eq!(opt_num_json["data"]["canonical_type"], "calcit.core/Option Number");
  assert_eq!(
    opt_num_json["data"]["shape"]["variants"],
    serde_json::json!([
      { "tag": ":some", "payload_types": ["Number"] },
      { "tag": ":none", "payload_types": [] },
    ])
  );

  let (_, res_str_num_json) = query_type_json(Some("calcit/test.cirru"), &["Result String Number", "--compact"]);
  assert_eq!(res_str_num_json["data"]["kind"], "enum");
  assert_eq!(res_str_num_json["data"]["canonical_type"], "calcit.core/Result String Number");
  assert_eq!(
    res_str_num_json["data"]["shape"]["variants"],
    serde_json::json!([
      { "tag": ":ok", "payload_types": ["String"] },
      { "tag": ":err", "payload_types": ["Number"] },
    ])
  );

  // 4. Bare FsPath --compact
  let (_, fspath_json) = query_type_json(Some("calcit/test.cirru"), &["FsPath", "--compact"]);
  assert_eq!(fspath_json["data"]["kind"], "struct");
  let fspath_methods: Vec<&str> = fspath_json["data"]["methods"]
    .as_array()
    .expect("FsPath methods")
    .iter()
    .filter_map(|m| m["name"].as_str())
    .collect();
  assert!(fspath_methods.contains(&".read-text"), "{fspath_methods:?}");

  // 5. Unknown bare type and unknown parameterized type fail cleanly
  let unknown = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "calcit/test.cirru", "query", "type", "Banana"])
    .output()
    .expect("unknown query type should run");
  assert!(!unknown.status.success(), "unknown type must fail");
  let unknown_stderr = String::from_utf8_lossy(&unknown.stderr);
  assert!(unknown_stderr.contains("Unknown type `Banana`"), "{unknown_stderr}");

  let suggestion = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none", "calcit/test-traits.cirru", "query", "type", "numberpair"])
    .output()
    .expect("case-insensitive suggestion query type should run");
  assert!(!suggestion.status.success(), "wrong-case type must fail");
  let suggestion_stderr = String::from_utf8_lossy(&suggestion.stderr);
  assert!(suggestion_stderr.contains("`test-traits.assoc/NumberPair`"), "{suggestion_stderr}");
}
