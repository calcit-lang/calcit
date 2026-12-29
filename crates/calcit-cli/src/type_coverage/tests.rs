use std::collections::HashSet;
use std::sync::Arc;

use calcit_core::calcit::{
  CalcitTypeAnnotation, MacroExpansionType, MacroSignature, MacroSyntaxType, clear_type_slots, install_entry_type_slots,
};
use cirru_parser::Cirru;
use std::collections::HashMap;

use super::{
  WeakTypeIntent, WeakTypeKind, classify_unsafe_coerce_source, defexternal_skeleton, entry_schema_issues, is_defexternal_member_name,
  is_raw_adapter_namespace, scan_schema_dynamic_annotation,
};

fn leaf(value: &str) -> Cirru {
  Cirru::Leaf(Arc::from(value))
}

fn list(items: Vec<Cirru>) -> Cirru {
  Cirru::List(items)
}

#[test]
fn ffi_import_origins_reuse_resolver_rules() {
  let rule = |source, kind, local| list(vec![leaf(source), leaf(kind), local]);
  let code = list(vec![
    leaf("ns"),
    leaf("app.main"),
    list(vec![
      leaf(":require"),
      rule("app.lib", ":as", leaf("lib")),
      rule("app.lib", ":refer", list(vec![leaf("increment")])),
      rule("|package", ":as", leaf("npm")),
      rule("\"node:fs", ":as", leaf("fs")),
      rule("|node:fs", ":refer", list(vec![leaf("existsSync")])),
      rule("package-default", ":default", leaf("default-package")),
    ]),
  ]);
  let imports = super::ffi_import_bindings(&code, "app.main").expect("resolver imports should parse");
  assert_eq!(imports.len(), 4);
  assert_eq!(imports["npm"].source, "package");
  assert_eq!(imports["fs"].source, "node:fs");
  assert_eq!(imports["default-package"].member.as_deref(), Some("default"));
  assert_eq!(imports["existsSync"].member.as_deref(), Some("existsSync"));
  assert!(super::ffi_import_bindings(&leaf("invalid-ns"), "app.main").is_err());
}

fn scan(annotation: CalcitTypeAnnotation) -> Vec<super::WeakTypeOccurrence> {
  let mut occurrences = vec![];
  scan_schema_dynamic_annotation(&annotation, "schema", "root", &mut occurrences);
  occurrences
}

fn macro_schema(
  required_inputs: Vec<MacroSyntaxType>,
  rest_input: Option<MacroSyntaxType>,
  expansion: MacroExpansionType,
) -> CalcitTypeAnnotation {
  CalcitTypeAnnotation::Macro(Arc::new(MacroSignature {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    required_inputs: Arc::new(required_inputs),
    optional_inputs: Arc::new(vec![]),
    rest_input,
    expansion,
    capabilities: Arc::new(HashSet::new()),
    features: Arc::new(HashSet::new()),
  }))
}

#[test]
fn defexternal_skeleton_filters_unexpressible_members() {
  assert!(is_defexternal_member_name("textContent"));
  assert!(is_defexternal_member_name("focus!"));
  assert!(!is_defexternal_member_name("0"));
  assert!(!is_defexternal_member_name("|b"));
  assert!(!is_defexternal_member_name(""));

  let skeleton = defexternal_skeleton(
    "QueryHost",
    "browser",
    &["length".to_owned(), "0".to_owned()],
    &["query".to_owned(), "|b".to_owned()],
  );
  assert_eq!(
    skeleton,
    "defexternal QueryHost\n  :target :browser\n  :length 'Dynamic\n  .query $ :: 'Fn $ {} (:args $ [] 'QueryHost) (:return 'Dynamic)"
  );
  // The multi-line skeleton must itself be a valid `defexternal` body.
  let parsed = cirru_parser::parse(&skeleton)
    .expect("skeleton should parse as Cirru")
    .into_iter()
    .next()
    .expect("skeleton should contain one expression");
  calcit_core::snapshot::validate_defexternal_shorthand(&parsed, "demo/QueryHost")
    .expect("generated skeleton should validate as defexternal");

  // No expressible member means no paste-ready skeleton.
  assert_eq!(defexternal_skeleton("QueryHost", "browser", &["0".to_owned()], &[]), "");
  // Unknown targets are omitted rather than guessed.
  assert!(!defexternal_skeleton("QueryHost", "unspecified", &["length".to_owned()], &[]).contains(":target"));
}

#[test]
fn open_expr_positions_in_strict_macros_have_intentional_syntax_intent() {
  let annotation = macro_schema(
    vec![MacroSyntaxType::Expr(Arc::new(CalcitTypeAnnotation::Dynamic))],
    Some(MacroSyntaxType::Expr(Arc::new(CalcitTypeAnnotation::Dynamic))),
    MacroExpansionType::Expr(Arc::new(CalcitTypeAnnotation::Dynamic)),
  );

  let occurrences = scan(annotation.clone());

  assert_eq!(occurrences.len(), 3);
  assert!(
    occurrences
      .iter()
      .all(|occurrence| occurrence.intent == WeakTypeIntent::IntentionalMacroSyntax)
  );
  let issues = entry_schema_issues(
    "app.main",
    "open-macro",
    &list(vec![
      leaf("defmacro"),
      leaf("open-macro"),
      list(vec![leaf("x"), leaf("&"), leaf("xs")]),
      leaf("body"),
    ]),
    &Arc::new(annotation),
  );
  assert!(
    issues.is_empty(),
    "reviewed Expr<Dynamic> boundaries should not be unresolved: {issues:?}"
  );
}

#[test]
fn reasoned_open_signatures_have_intentional_open_intent() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };
  // A reason covers the signature it is written on and everything below it.
  let marked = schema("Fn Dynamic (Fn Dynamic (-> Dynamic)) (-> Dynamic) (:open :intrinsic)");
  let occurrences = scan(marked.as_ref().clone());
  assert_eq!(occurrences.len(), 4);
  assert!(occurrences.iter().all(|it| it.intent == WeakTypeIntent::IntentionalOpen));
  assert_eq!(
    super::downgrade_coverage_for_dynamic_annotation(super::CoverageLevel::Full, marked.as_ref()),
    super::CoverageLevel::Full
  );
  // A reason on the inner callback leaves the outer positions unresolved.
  let inner = schema("Fn Dynamic (Fn Dynamic (-> Dynamic) (:open :reflect)) (-> Number)");
  let intents: Vec<WeakTypeIntent> = scan(inner.as_ref().clone()).iter().map(|it| it.intent).collect();
  assert_eq!(
    intents,
    vec![
      WeakTypeIntent::Unresolved,
      WeakTypeIntent::IntentionalOpen,
      WeakTypeIntent::IntentionalOpen
    ]
  );
  assert_eq!(
    super::downgrade_coverage_for_dynamic_annotation(super::CoverageLevel::Full, inner.as_ref()),
    super::CoverageLevel::Partial
  );
}

#[test]
fn weak_type_rows_apply_the_root_open_reason() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };
  let row_intents = |text: &str| {
    let mut entry = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse("defn f (x) x").expect("parse code").remove(0));
    entry.schema = schema(text);
    super::analyze_weak_types_entry("app.main", "f", &entry, &WeakTypeKind::collected())
      .map(|row| {
        row
          .occurrences
          .iter()
          .filter(|it| it.kind == WeakTypeKind::SchemaDynamic)
          .map(|it| it.intent)
          .collect::<Vec<_>>()
      })
      .unwrap_or_default()
  };
  let reasoned = row_intents("Fn Dynamic (-> Dynamic) (:open :reflect)");
  assert_eq!(reasoned.len(), 2);
  assert!(reasoned.iter().all(|intent| *intent == WeakTypeIntent::IntentionalOpen));
  let plain = row_intents("Fn Dynamic (-> Dynamic)");
  assert_eq!(plain, vec![WeakTypeIntent::Unresolved, WeakTypeIntent::Unresolved]);
}

#[test]
fn schema_open_reports_open_family_types_with_reason_and_filter() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };
  let mut reasoned_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn client-option-callback (k) None")
      .expect("parse code")
      .remove(0),
  );
  reasoned_entry.schema = schema("Fn Number (-> (Option AnyFn)) (:open :decode)");

  let reasoned_row = super::analyze_weak_types_entry("app.main", "client-option-callback", &reasoned_entry, &WeakTypeKind::all())
    .expect("Option AnyFn with (:open :decode) must appear in weak-types");
  assert_eq!(reasoned_row.occurrences.len(), 1);
  let occ = &reasoned_row.occurrences[0];
  assert_eq!(occ.kind, WeakTypeKind::SchemaOpen);
  assert_eq!(occ.intent, WeakTypeIntent::IntentionalOpen);
  assert_eq!(occ.path, "schema.return.type-arg.0");
  assert_eq!(occ.detail, "schema-open:AnyFn:return:type-arg:open=decode");

  let dynamic_only = super::analyze_weak_types_entry(
    "app.main",
    "client-option-callback",
    &reasoned_entry,
    &super::parse_weak_type_kinds("schema-dynamic").expect("filter parses"),
  );
  assert!(
    dynamic_only.is_none(),
    "schema-dynamic filter must keep SchemaDynamic counts unchanged"
  );

  let mut plain_entry = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse("defn f (x) x").expect("parse code").remove(0));
  plain_entry.schema = schema("Fn AnyFn (-> AnyStruct)");
  let plain_row = super::analyze_weak_types_entry("app.main", "f", &plain_entry, &WeakTypeKind::all())
    .expect("AnyFn/AnyStruct must appear in weak-types");
  assert_eq!(plain_row.occurrences.len(), 2);
  assert!(plain_row.occurrences.iter().all(|it| it.kind == WeakTypeKind::SchemaOpen));
  assert!(plain_row.occurrences.iter().all(|it| it.intent == WeakTypeIntent::Unresolved));
  assert_eq!(plain_row.occurrences[0].detail, "schema-open:AnyFn:arg");
  assert_eq!(plain_row.occurrences[1].detail, "schema-open:AnyStruct:return");

  // Inner (:open ...) keeps its own reason while outer (:open ...) covers outer open families.
  let mut nested_entry =
    calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse("defn wrap (cb) cb").expect("parse code").remove(0));
  nested_entry.schema = schema("Fn (Fn AnyFn (-> Unit) (:open :reflect)) (-> AnyStruct) (:open :host)");
  let nested_row = super::analyze_weak_types_entry("app.main", "wrap", &nested_entry, &WeakTypeKind::all())
    .expect("nested schema-open should be recorded");
  assert_eq!(nested_row.occurrences.len(), 2);
  assert_eq!(nested_row.occurrences[0].detail, "schema-open:AnyFn:arg:fn-arg:open=reflect");
  assert_eq!(nested_row.occurrences[1].detail, "schema-open:AnyStruct:return:open=host");
}

#[test]
fn whole_dynamic_macro_expansions_and_definitions_remain_unresolved() {
  let dynamic_expansion = scan(macro_schema(vec![], None, MacroExpansionType::Dynamic));
  let dynamic_definition = scan(macro_schema(
    vec![],
    None,
    MacroExpansionType::Definition(Arc::new(CalcitTypeAnnotation::Dynamic)),
  ));

  assert_eq!(dynamic_expansion.len(), 1);
  assert_eq!(dynamic_expansion[0].intent, WeakTypeIntent::Unresolved);
  assert_eq!(dynamic_definition.len(), 1);
  assert_eq!(dynamic_definition[0].intent, WeakTypeIntent::Unresolved);
}

#[test]
fn nested_unresolved_slots_keep_unresolved_intent() {
  clear_type_slots();
  install_entry_type_slots(HashMap::from([(
    Arc::from("outer"),
    Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from(
      "inner",
    ))))),
  )]));

  let occurrences = scan(CalcitTypeAnnotation::TypeSlot(Arc::from("outer")));

  assert_eq!(occurrences.len(), 1);
  assert_eq!(occurrences[0].kind, WeakTypeKind::UnresolvedTypeSlot);
  assert_eq!(occurrences[0].intent, WeakTypeIntent::Unresolved);
  clear_type_slots();
}

#[test]
fn js_ffi_host_reach_follows_let_bindings_and_tail_positions() {
  let code = cirru_parser::parse(
      "defn adapter (node props ? extra & items)\n  let\n      el $ .-el node\n      label $ get props :label\n    if (some? extra) (.!append el label) (to-calcit-data el)",
    )
    .expect("parse adapter")
    .remove(0);
  let reach = super::js_ffi_host_reach(&code).expect("defn reach");

  // `label` feeds `.!append`, so `props` reaches the host through it.
  assert_eq!(reach.params, vec![true, true, false]);
  assert_eq!(reach.rest, Some(false));
  assert!(reach.ret);
  assert!(reach.schema_path_reaches_host("schema.args.1.value"));
  assert!(!reach.schema_path_reaches_host("schema.args.2"));
  assert!(!reach.schema_path_reaches_host("schema.rest.item"));

  // Postfix access names the receiver inside one leaf; `[]` is a legacy list marker.
  let postfix = cirru_parser::parse("defn adapter ([] node label) (node.!focus) (println label) node.-value")
    .expect("parse adapter")
    .remove(0);
  let postfix_reach = super::js_ffi_host_reach(&postfix).expect("defn reach");
  assert_eq!(postfix_reach.params, vec![true, false]);
  assert!(postfix_reach.ret);

  let plain = cirru_parser::parse("defn adapter (node) (.!focus node) nil")
    .expect("parse adapter")
    .remove(0);
  assert!(!super::js_ffi_host_reach(&plain).expect("defn reach").ret);

  let comp = cirru_parser::parse("defcomp comp-codearea (states props) (div ({}))")
    .expect("parse comp")
    .remove(0);
  let comp_reach = super::js_ffi_host_reach(&comp).expect("defcomp reach");
  assert_eq!(comp_reach.params, vec![false, false]);
  assert!(!comp_reach.ret);

  let comp_host = cirru_parser::parse("defcomp comp-preview (states props) (println states) props.-hostNode")
    .expect("parse comp")
    .remove(0);
  let comp_host_reach = super::js_ffi_host_reach(&comp_host).expect("defcomp host reach");
  assert_eq!(comp_host_reach.params, vec![false, true]);
  assert!(comp_host_reach.ret);
}

#[test]
fn nested_js_nullish_dynamic_keeps_ffi_intent() {
  clear_type_slots();
  install_entry_type_slots(HashMap::from([(
    Arc::from("outer"),
    Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Dynamic))),
  )]));

  let occurrences = scan(CalcitTypeAnnotation::TypeSlot(Arc::from("outer")));

  assert_eq!(occurrences.len(), 1);
  assert_eq!(occurrences[0].kind, WeakTypeKind::SchemaDynamic);
  assert_eq!(occurrences[0].intent, WeakTypeIntent::IntentionalJsFfi);
  // The shared `:js-ffi` feature also marks native FFI boundaries (#581), so the
  // suggestion must not send native modules looking for a JS adapter (#2434).
  let suggestion = super::weak_type_suggestion(&occurrences[0]);
  assert!(suggestion.contains("FFI boundary (JS or native)"), "{suggestion}");
  assert!(!suggestion.contains("declared JS FFI"), "{suggestion}");
  clear_type_slots();
}

#[test]
fn resolved_dynamic_slots_receive_slot_intent() {
  clear_type_slots();
  install_entry_type_slots(HashMap::from([(Arc::from("slot"), Arc::new(CalcitTypeAnnotation::Dynamic))]));

  let occurrences = scan(CalcitTypeAnnotation::TypeSlot(Arc::from("slot")));

  assert_eq!(occurrences.len(), 1);
  assert_eq!(occurrences[0].kind, WeakTypeKind::SchemaDynamic);
  assert_eq!(occurrences[0].intent, WeakTypeIntent::IntentionalTypeSlotDynamic);
  clear_type_slots();
}

#[test]
fn unsafe_coerce_source_forms_and_adapter_names_are_static_and_distinct() {
  assert_eq!(
    classify_unsafe_coerce_source(&[Cirru::leaf("unsafe-coerce"), Cirru::leaf("js/window"), Cirru::leaf("Number")]),
    "raw-js-value"
  );
  assert_eq!(
    classify_unsafe_coerce_source(&[
      Cirru::leaf("unsafe-coerce"),
      Cirru::List(vec![Cirru::leaf("js/fetch"), Cirru::leaf("url")]),
      Cirru::leaf("Response"),
    ]),
    "raw-js-operation"
  );
  assert_eq!(
    classify_unsafe_coerce_source(&[
      Cirru::leaf("unsafe-coerce"),
      Cirru::List(vec![Cirru::leaf("aget"), Cirru::leaf("host"), Cirru::leaf("key")]),
      Cirru::leaf("String"),
    ]),
    "host-member-operation"
  );
  assert_eq!(
    classify_unsafe_coerce_source(&[Cirru::leaf("unsafe-coerce"), Cirru::leaf("value"), Cirru::leaf("String")]),
    "value"
  );
  assert!(is_raw_adapter_namespace("js-ffi.raw.node"));
  assert!(is_raw_adapter_namespace("app.js-ffi.raw.browser"));
  assert!(!is_raw_adapter_namespace("app.js-ffi.host.browser"));
}

#[test]
fn wrapped_def_nominal_types_and_core_syntax_forms_are_not_counted_as_unresolved() {
  let mut enum_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("def Wrapped\n  defenum Wrapped (:a) (:b Number)")
      .expect("parse wrapped defenum")
      .remove(0),
  );
  enum_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  assert!(
    super::analyze_weak_types_entry("calcit.core", "Wrapped", &enum_entry, &WeakTypeKind::all()).is_none(),
    "wrapped (def Name (defenum ...)) without internal Dynamic must not report schema-dynamic"
  );

  let mut syntax_entry = calcit_core::snapshot::CodeEntry::from_code(Cirru::leaf("&runtime-implementation"));
  syntax_entry.tags.insert(cirru_edn::EdnTag::from("syntax"));
  syntax_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  let syntax_row = super::analyze_weak_types_entry("calcit.core", "recur", &syntax_entry, &WeakTypeKind::all())
    .expect("syntax-tagged core form retains SchemaDynamic record");
  assert_eq!(syntax_row.occurrences.len(), 1);
  assert_eq!(syntax_row.occurrences[0].intent, WeakTypeIntent::IntentionalMacroSyntax);

  let mut plain_core_entry = calcit_core::snapshot::CodeEntry::from_code(Cirru::leaf("&runtime-implementation"));
  plain_core_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  let plain_row = super::analyze_weak_types_entry("calcit.core", "untyped-core-op", &plain_core_entry, &WeakTypeKind::all())
    .expect("untagged Dynamic core entry should still report");
  assert_eq!(plain_row.occurrences[0].intent, WeakTypeIntent::Unresolved);

  let mut deftype_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("deftype Pair (:generics A B) (Tuple A B)")
      .expect("parse deftype")
      .remove(0),
  );
  deftype_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  assert!(
    super::analyze_weak_types_entry("app.main", "Pair", &deftype_entry, &WeakTypeKind::all()).is_none(),
    "clean deftype without internal Dynamic must not report unresolved schema-dynamic"
  );
  let deftype_cov = super::analyze_code_entry("app.main", "Pair", &deftype_entry);
  assert_eq!(deftype_cov.level, super::CoverageLevel::Full);

  let mut open_deftype_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("deftype OpenMap (Map Tag Dynamic)")
      .expect("parse open deftype")
      .remove(0),
  );
  open_deftype_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  assert_eq!(
    super::analyze_code_entry("app.main", "OpenMap", &open_deftype_entry).level,
    super::CoverageLevel::Partial
  );
  for source in ["deftype OpenList (List Dynamic)", "deftype OpenMap (Map Dynamic Dynamic)"] {
    let entry = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse(source).expect("parse structured alias").remove(0));
    assert_eq!(
      super::analyze_code_entry("app.main", "Open", &entry).level,
      super::CoverageLevel::Partial
    );
  }
  for source in [
    "deftype Anything Dynamic",
    "deftype Anything (Dynamic)",
    "deftype Anything ((Dynamic))",
  ] {
    let bare_dynamic = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse(source).expect("parse bare alias").remove(0));
    assert_eq!(
      super::analyze_code_entry("app.main", "Anything", &bare_dynamic).level,
      super::CoverageLevel::None,
      "{source}"
    );
  }

  let open_deftype_row = super::analyze_weak_types_entry("app.main", "OpenMap", &open_deftype_entry, &WeakTypeKind::all())
    .expect("deftype containing Dynamic must still report schema-dynamic");
  assert!(
    open_deftype_row
      .occurrences
      .iter()
      .any(|occ| occ.kind == WeakTypeKind::SchemaDynamic && occ.path == "schema"),
    "got: {:?}",
    open_deftype_row.occurrences
  );
  let data_dynamic_row = super::analyze_weak_types_entry(
    "app.main",
    "OpenMap",
    &open_deftype_entry,
    &std::collections::BTreeSet::from([super::WeakTypeKind::DataDynamic]),
  )
  .expect("deftype containing Dynamic must report data-dynamic when selected");
  assert!(
    data_dynamic_row
      .occurrences
      .iter()
      .any(|occ| occ.kind == super::WeakTypeKind::DataDynamic && occ.detail == "data-dynamic:type-alias:0"),
    "got: {:?}",
    data_dynamic_row.occurrences
  );

  let mut external_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defexternal DomHost (:target :browser) (:label String)")
      .expect("parse defexternal")
      .remove(0),
  );
  external_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);
  assert!(
    super::analyze_weak_types_entry("app.main", "DomHost", &external_entry, &WeakTypeKind::all()).is_none(),
    "clean defexternal without Dynamic must not report unresolved schema-dynamic"
  );
  let external_cov = super::analyze_code_entry("app.main", "DomHost", &external_entry);
  assert_eq!(external_cov.level, super::CoverageLevel::Full);
}

#[test]
fn ref_open_host_boundary_has_intentional_open_intent_and_full_coverage() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };
  let mut cached_entry =
    calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse("defref *cache $ {}").expect("parse defref").remove(0));
  cached_entry.schema = schema("Ref Dynamic (:open :host)");

  let cached_cov = super::analyze_code_entry("app.main", "*cache", &cached_entry);
  assert_eq!(cached_cov.level, super::CoverageLevel::Full);
  assert!(
    cached_cov.schema_issues.is_empty(),
    "reviewed Ref cache must not fail schema audit: {:?}",
    cached_cov.schema_issues
  );

  let cached_row = super::analyze_weak_types_entry("app.main", "*cache", &cached_entry, &WeakTypeKind::all())
    .expect("open ref still surfaces under explicit weak-types query");
  assert!(
    cached_row
      .occurrences
      .iter()
      .all(|occ| occ.intent == WeakTypeIntent::IntentionalOpen),
    "got: {:?}",
    cached_row.occurrences
  );

  let mut plain_entry =
    calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse("defref *plain $ {}").expect("parse defref").remove(0));
  plain_entry.schema = schema("Ref Dynamic");
  let plain_cov = super::analyze_code_entry("app.main", "*plain", &plain_entry);
  assert_eq!(plain_cov.level, super::CoverageLevel::Partial);
  let plain_row =
    super::analyze_weak_types_entry("app.main", "*plain", &plain_entry, &WeakTypeKind::all()).expect("unmarked Ref Dynamic");
  assert!(
    plain_row.occurrences.iter().all(|occ| occ.intent == WeakTypeIntent::Unresolved),
    "got: {:?}",
    plain_row.occurrences
  );
}

#[test]
fn reviewed_js_nullish_assert_type_classifies_code_nil_as_intentional_js_ffi() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };
  let code_nil_only = std::collections::BTreeSet::from([WeakTypeKind::CodeNil]);

  // Reviewed JSON.stringify replacer and npm hud! null arguments (#3189):
  // still counted as code-nil for total visibility, but classified as intentional-js-ffi.
  let mut reviewed_stringify = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn format-json (value)\n  js/JSON.stringify value (assert-type nil (JsNullish JsObject)) 2")
      .expect("parse format-json")
      .remove(0),
  );
  reviewed_stringify.schema = schema("Fn JsObject (-> String) (:features :js-ffi)");
  let row = super::analyze_weak_types_entry("app.main", "format-json", &reviewed_stringify, &code_nil_only)
    .expect("reviewed js nullish still surfaces as code-nil");
  assert_eq!(row.occurrences.len(), 1);
  assert_eq!(row.occurrences[0].kind, WeakTypeKind::CodeNil);
  assert_eq!(row.occurrences[0].intent, WeakTypeIntent::IntentionalJsFfi);
  assert_eq!(row.occurrences[0].detail, "code-nil:assert-type");
  let suggestion = super::weak_type_suggestion(&row.occurrences[0]);
  assert!(suggestion.contains("JsNullish"), "{suggestion}");

  // Quoted, legacy `:: :js-nullish`, and nested conditional result spellings all keep
  // `code-nil:assert-type` detail and `intentional-js-ffi` intent.
  for code in [
    "defn reload! ()\n  hud! |ok~ (assert-type nil (quote (JsNullish String)))\n  , &unit",
    "defn reload! ()\n  hud! |ok~ (assert-type nil (:: :js-nullish :string))\n  , &unit",
    "defn reload! (ok? msg)\n  hud! |ok~ (assert-type (if ok? msg nil) (JsNullish String))\n  , &unit",
  ] {
    let mut entry = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse(code).expect("parse reload!").remove(0));
    entry.schema = schema("Fn (-> Unit)");
    let row = super::analyze_weak_types_entry("app.main", "reload!", &entry, &code_nil_only).expect("code-nil reported");
    assert_eq!(row.occurrences.len(), 1, "code: {code}");
    assert_eq!(row.occurrences[0].intent, WeakTypeIntent::IntentionalJsFfi, "code: {code}");
    assert_eq!(row.occurrences[0].detail, "code-nil:assert-type", "code: {code}");
  }

  // `match` branch bodies under `(assert-type ... (JsNullish ...))` inherit both intent and
  // `code-nil:assert-type` provenance, while scrutinee and patterns stay unresolved.
  let mut match_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn reload! (flag)\n  hud! |ok~ (assert-type (match flag (true nil) (_ nil)) (JsNullish String))\n  , &unit")
      .expect("parse match reload!")
      .remove(0),
  );
  match_entry.schema = schema("Fn Bool (-> Unit)");
  let match_row = super::analyze_weak_types_entry("app.main", "reload!", &match_entry, &code_nil_only).expect("match nils reported");
  assert_eq!(match_row.occurrences.len(), 2);
  for occ in &match_row.occurrences {
    assert_eq!(occ.intent, WeakTypeIntent::IntentionalJsFfi);
    assert_eq!(occ.detail, "code-nil:assert-type");
  }

  // A regular `JsNullish`-returning function without `assert-type` keeps its structural detail.
  let mut js_return_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn maybe-label (ok?)\n  if ok? |ok nil")
      .expect("parse maybe-label")
      .remove(0),
  );
  js_return_entry.schema = schema("Fn Bool (-> (JsNullish String)) (:features :js-ffi)");
  let js_return_row =
    super::analyze_weak_types_entry("app.main", "maybe-label", &js_return_entry, &code_nil_only).expect("return nil reported");
  assert_eq!(js_return_row.occurrences.len(), 1);
  assert_eq!(js_return_row.occurrences[0].intent, WeakTypeIntent::IntentionalJsFfi);
  assert_eq!(js_return_row.occurrences[0].detail, "code-nil:if-else");

  // Unreviewed host calls, non-JsNullish assertions, and non-result positions stay unresolved.
  for code in [
    "defn unreviewed-stringify (value)\n  js/JSON.stringify value nil 2",
    "defn unreviewed-hud! ()\n  hud! |ok~ nil\n  , &unit",
    "defn wrong-assert ()\n  hud! |ok~ (assert-type nil Nil)\n  , &unit",
    "defn non-tail-nil ()\n  hud! |ok~ (assert-type (let ((x nil)) |ok) (JsNullish String))\n  , &unit",
    "defn match-scrutinee-nil ()\n  hud! |ok~ (assert-type (match nil (true |ok) (_ |no)) (JsNullish String))\n  , &unit",
    "defn match-pattern-nil (flag)\n  hud! |ok~ (assert-type (match flag (nil |ok) (_ |no)) (JsNullish String))\n  , &unit",
  ] {
    let mut entry = calcit_core::snapshot::CodeEntry::from_code(cirru_parser::parse(code).expect("parse unreviewed").remove(0));
    entry.schema = schema("Fn (-> Unit) (:features :js-ffi)");
    let row = super::analyze_weak_types_entry("app.main", "unreviewed", &entry, &code_nil_only).expect("code-nil reported");
    assert_eq!(row.occurrences.len(), 1, "code: {code}");
    assert_eq!(row.occurrences[0].intent, WeakTypeIntent::Unresolved, "code: {code}");
    if !code.contains("wrong-assert") {
      assert_ne!(row.occurrences[0].detail, "code-nil:assert-type", "code: {code}");
    }
  }

  // JSON report preserves total code-nil count while excluding reviewed JsNullish from W_NIL_TYPE_DEBT.
  let mut snapshot = calcit_core::snapshot::Snapshot {
    package: "app".to_owned(),
    ..Default::default()
  };
  let mut file = calcit_core::snapshot::FileInSnapShot {
    ns: calcit_core::snapshot::NsEntry {
      doc: String::new(),
      code: cirru_parser::parse("ns app.main").expect("parse ns").remove(0),
    },
    defs: std::collections::HashMap::new(),
  };
  file.defs.insert("format-json".to_owned(), reviewed_stringify);
  let mut mixed_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      "defn mixed (value)\n  let ((fallback nil))\n    js/JSON.stringify value (assert-type nil (JsNullish JsObject)) 2",
    )
    .expect("parse mixed")
    .remove(0),
  );
  mixed_entry.schema = schema("Fn JsObject (-> String) (:features :js-ffi)");
  file.defs.insert("mixed".to_owned(), mixed_entry);
  snapshot.files.insert("app.main".to_owned(), file);

  let options = crate::cli_args::WeakTypesCommand {
    ns: Some("app.main".to_owned()),
    ns_prefix: None,
    only: Some("code-nil".to_owned()),
    intent: None,
    coverage_level: None,
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
    format: "json".to_owned(),
  };
  let json: serde_json::Value =
    serde_json::from_str(&super::format_weak_types_json(&options, &snapshot).expect("format json")).expect("parse json");
  assert_eq!(json["data"]["summary"]["kinds"]["code-nil"], 3);
  assert_eq!(json["data"]["summary"]["intents"]["intentional-js-ffi"], 2);
  assert_eq!(json["data"]["summary"]["intents"]["unresolved"], 1);
  let nil_debt = json["diagnostics"]
    .as_array()
    .expect("diagnostics array")
    .iter()
    .find(|diag| diag["code"] == "W_NIL_TYPE_DEBT")
    .expect("one unresolved nil produces W_NIL_TYPE_DEBT");
  assert!(
    nil_debt["message"].as_str().is_some_and(|msg| msg.contains("1 nil occurrence(s)")),
    "expected only the 1 unreviewed nil in debt, got: {nil_debt}"
  );
}

#[test]
fn hygiene_inventory_detects_all_four_categories_and_preserves_weak_type_summary() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };

  let mut try_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn handle-errors (x try-shadow)
  ; $ try (unreachable!) (fn (e) e)
  try (do x) (fn (e) e)
  calcit.core/try (do x) (fn (e) e)
  try-js (do x)
  try-js-cast x WidgetHost
  quote $ try (unreachable!) (fn (e) e)
  let ((try (fn (a b) a)))
    try x x
"#,
    )
    .expect("parse try entry")
    .remove(0),
  );
  try_entry.schema = schema("Fn Number Number (-> Number)");

  let mut unwrap_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn unwrap-values (opt res)
  .unwrap opt
  opt .unwrap
  -> opt .unwrap
  opt.unwrap
  option:unwrap opt
  calcit.core/result:unwrap res
  .unwrap-or opt 0
  .unwrap-or-else opt (fn () 0)
  option:unwrap-or opt 0
  result:unwrap-or res 0
"#,
    )
    .expect("parse unwrap entry")
    .remove(0),
  );
  unwrap_entry.schema = schema("Fn (Option Number) (Result Number String) (-> Number)");
  unwrap_entry.tests = vec![calcit_core::snapshot::TestEntry {
    name: "unwrap-in-test".to_owned(),
    code: cirru_parser::parse("do\n  assert= 1 $ .unwrap (Some 1)\n  assert= 2 $ option:unwrap (Some 2)")
      .expect("parse tests")
      .remove(0),
    tags: Default::default(),
    expect_trap: None,
  }];
  unwrap_entry.examples = cirru_parser::parse(".unwrap (Some 1)\nresult:unwrap (Result :ok 2)").expect("parse examples");

  let mut open_predicates_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn inspect-open (x map?)
  if (map? x) :map
    if (list? x) :list
      if (set? x) :set
        if (number? x) :number
          if (string? x) :string
            if (bool? x) :bool
              if (tag? x) :tag
                if (fn? x) :fn
                  if (struct? x) :struct
                    if (enum? x) :enum
                      if (nil? x) :nil
                        if (non-nil? x) :non-nil :other
"#,
    )
    .expect("parse open predicates")
    .remove(0),
  );
  open_predicates_entry.schema = schema("Fn AnyFn Number (-> Tag) (:open :reflect)");

  let mut fn_type_open_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn inspect-fn-type-open (xs)
  fn-type $ Fn AnyFn (-> Bool) (:open :decode)
  filter xs non-nil?
"#,
    )
    .expect("parse fn-type open")
    .remove(0),
  );
  fn_type_open_entry.schema = schema("Fn AnyFn (-> AnyFn) (:open :decode)");

  let mut closed_predicates_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn closed-fn (x)
  and (map? x) (list? x) (nil? x)
"#,
    )
    .expect("parse closed predicates")
    .remove(0),
  );
  closed_predicates_entry.schema = schema("Fn Number (-> Bool)");

  let mut js_access_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn bare-js (obj aget)
  .-width obj
  obj .-height
  obj.-depth
  .!focus obj
  obj .!blur
  obj.!click
  calcit.js/aget obj |k
  aset obj |k 1
  js-get obj |k
  calcit.js/js-set obj |k 2
  aget obj |shadowed
  .unwrap-or (try-js-cast obj WidgetHost) obj
  .?!optional obj
  .?-maybe obj
  , "|.-not-code" :.-not-tag
"#,
    )
    .expect("parse js access")
    .remove(0),
  );
  js_access_entry.schema = schema("Fn JsObject Number (-> JsObject) (:features :js-ffi)");

  let mut trait_decl_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
deftrait CustomTrait
  .unwrap $ Fn CustomTrait (-> Number)
"#,
    )
    .expect("parse trait decl")
    .remove(0),
  );
  trait_decl_entry.schema = Arc::new(CalcitTypeAnnotation::Dynamic);

  let mut snapshot = calcit_core::snapshot::Snapshot {
    package: "app".to_owned(),
    ..Default::default()
  };
  let mut file = calcit_core::snapshot::FileInSnapShot {
    ns: calcit_core::snapshot::NsEntry {
      doc: String::new(),
      code: cirru_parser::parse("ns app.main").expect("parse ns").remove(0),
    },
    defs: HashMap::new(),
  };
  file.defs.insert("handle-errors".to_owned(), try_entry);
  file.defs.insert("unwrap-values".to_owned(), unwrap_entry);
  file.defs.insert("inspect-open".to_owned(), open_predicates_entry);
  file.defs.insert("inspect-fn-type-open".to_owned(), fn_type_open_entry);
  file.defs.insert("closed-fn".to_owned(), closed_predicates_entry);
  file.defs.insert("bare-js".to_owned(), js_access_entry);
  file.defs.insert("CustomTrait".to_owned(), trait_decl_entry);
  snapshot.files.insert("app.main".to_owned(), file);

  let options = crate::cli_args::WeakTypesCommand {
    ns: Some("app.main".to_owned()),
    ns_prefix: None,
    only: None,
    intent: None,
    coverage_level: None,
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
    format: "json".to_owned(),
  };

  let json_text = super::format_weak_types_json(&options, &snapshot).expect("format json");
  let json: serde_json::Value = serde_json::from_str(&json_text).expect("parse json");

  // `summary.hits`, `summary.kinds`, and `summary.intents` stay untouched by hygiene findings.
  assert_eq!(json["data"]["summary"]["hits"], 3);
  assert_eq!(json["data"]["summary"]["kinds"]["schema-open"], 3);
  assert_eq!(json["data"]["summary"]["intents"]["intentional-open"], 3);

  // Hygiene summary counts:
  // - deprecated_try: 2 (`try`, `calcit.core/try`)
  // - unsafe_unwrap: 6 (`.unwrap` prefix, infix, pipe, postfix, `option:unwrap`, `calcit.core/result:unwrap`; excludes `:tests` & `:examples` & `deftrait`)
  // - runtime_type_predicate: 12 (11 in `inspect-open` because `map?` is shadowed by param + 1 `non-nil?` in `inspect-fn-type-open`; 0 in `closed-fn`)
  // - untyped_js_access: 10 (`.-width`, `.-height`, `.-depth`, `.!focus`, `.!blur`, `.!click`, `calcit.js/aget`, `aset`, `js-get`, `calcit.js/js-set`; excludes shadowed `aget`, `.?-`, `.?!`, strings/tags)
  let hygiene = &json["data"]["summary"]["hygiene"];
  assert_eq!(hygiene["deprecated_try"], 2, "json hygiene: {hygiene}");
  assert_eq!(hygiene["unsafe_unwrap"], 6, "json hygiene: {hygiene}");
  assert_eq!(hygiene["runtime_type_predicate"], 12, "json hygiene: {hygiene}");
  assert_eq!(hygiene["untyped_js_access"], 10, "json hygiene: {hygiene}");
  assert_eq!(hygiene["total"], 30, "json hygiene: {hygiene}");

  let findings = json["data"]["hygiene_findings"].as_array().expect("hygiene_findings array");
  assert_eq!(findings.len(), 30);

  // EDN format is semantically equivalent to JSON.
  let edn_text = crate::cli_handlers::format_json_value_as_edn(&json).expect("convert to edn");
  let edn_value = cirru_edn::parse(&edn_text).expect("parse edn");
  let cirru_edn::Edn::Map(root_map) = edn_value else {
    panic!("expected EDN map root");
  };
  let Some(cirru_edn::Edn::Map(data_map)) = root_map.get(&cirru_edn::Edn::tag("data")) else {
    panic!("expected :data map");
  };
  let Some(cirru_edn::Edn::Map(summary_map)) = data_map.get(&cirru_edn::Edn::tag("summary")) else {
    panic!("expected :summary map");
  };
  let Some(cirru_edn::Edn::Map(hygiene_map)) = summary_map.get(&cirru_edn::Edn::tag("hygiene")) else {
    panic!("expected :hygiene map");
  };
  assert_eq!(
    hygiene_map.get(&cirru_edn::Edn::tag("deprecated-try")),
    Some(&cirru_edn::Edn::Number(2.0))
  );
  assert_eq!(
    hygiene_map.get(&cirru_edn::Edn::tag("unsafe-unwrap")),
    Some(&cirru_edn::Edn::Number(6.0))
  );
  assert_eq!(
    hygiene_map.get(&cirru_edn::Edn::tag("runtime-type-predicate")),
    Some(&cirru_edn::Edn::Number(12.0))
  );
  assert_eq!(
    hygiene_map.get(&cirru_edn::Edn::tag("untyped-js-access")),
    Some(&cirru_edn::Edn::Number(10.0))
  );
  assert_eq!(hygiene_map.get(&cirru_edn::Edn::tag("total")), Some(&cirru_edn::Edn::Number(30.0)));
  let Some(cirru_edn::Edn::List(edn_findings)) = data_map.get(&cirru_edn::Edn::tag("hygiene-findings")) else {
    panic!("expected :hygiene-findings list");
  };
  assert_eq!(edn_findings.len(), 30);

  // Human format renders summary and findings, and respects --summary-only.
  let human = super::format_weak_types(&options, &snapshot).expect("format human");
  assert!(
    human.contains("- hygiene: deprecated-try=2 unsafe-unwrap=6 runtime-type-predicate=12 untyped-js-access=10 total=30"),
    "human output:\n{human}"
  );
  assert!(human.contains("## Hygiene findings"), "human output:\n{human}");

  let mut summary_options = options;
  summary_options.summary_only = true;
  let summary_human = super::format_weak_types(&summary_options, &snapshot).expect("format summary human");
  assert!(
    summary_human.contains("- hygiene: deprecated-try=2 unsafe-unwrap=6 runtime-type-predicate=12 untyped-js-access=10 total=30"),
    "summary human output:\n{summary_human}"
  );
  assert!(
    !summary_human.contains("## Hygiene findings"),
    "summary human output:\n{summary_human}"
  );

  let summary_json: serde_json::Value =
    serde_json::from_str(&super::format_weak_types_json(&summary_options, &snapshot).expect("format summary json"))
      .expect("parse summary json");
  assert_eq!(summary_json["data"]["summary"]["hygiene"]["total"], 30);
  assert_eq!(summary_json["data"]["hygiene_findings"], serde_json::json!([]));
}

#[test]
fn hygiene_inventory_reports_when_weak_type_hits_are_zero() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };

  let mut clean_typed_unwrap = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn read-first (xs)\n  .unwrap $ first xs")
      .expect("parse read-first")
      .remove(0),
  );
  clean_typed_unwrap.schema = schema("Fn (List Number) (-> Number)");
  clean_typed_unwrap.tests = vec![calcit_core::snapshot::TestEntry {
    name: "unwrap-in-test".to_owned(),
    code: cirru_parser::parse("assert= 1 $ .unwrap (Some 1)").expect("parse tests").remove(0),
    tags: Default::default(),
    expect_trap: None,
  }];
  clean_typed_unwrap.examples = cirru_parser::parse(".unwrap (Some 1)").expect("parse examples");

  let mut snapshot = calcit_core::snapshot::Snapshot {
    package: "app".to_owned(),
    ..Default::default()
  };
  let mut file = calcit_core::snapshot::FileInSnapShot {
    ns: calcit_core::snapshot::NsEntry {
      doc: String::new(),
      code: cirru_parser::parse("ns app.clean").expect("parse ns").remove(0),
    },
    defs: HashMap::new(),
  };
  file.defs.insert("read-first".to_owned(), clean_typed_unwrap);
  snapshot.files.insert("app.clean".to_owned(), file);

  let options = crate::cli_args::WeakTypesCommand {
    ns: Some("app.clean".to_owned()),
    ns_prefix: None,
    only: None,
    intent: None,
    coverage_level: None,
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
    format: "json".to_owned(),
  };

  let json: serde_json::Value =
    serde_json::from_str(&super::format_weak_types_json(&options, &snapshot).expect("format json")).expect("parse json");
  assert_eq!(json["data"]["summary"]["hits"], 0);
  assert_eq!(json["data"]["summary"]["definitions"], 0);
  assert!(
    json["data"]["summary"]["kinds"]
      .as_object()
      .expect("kinds")
      .values()
      .all(|v| v == 0)
  );
  assert!(
    json["data"]["summary"]["intents"]
      .as_object()
      .expect("intents")
      .values()
      .all(|v| v == 0)
  );
  assert_eq!(json["data"]["summary"]["hygiene"]["unsafe_unwrap"], 1);
  assert_eq!(json["data"]["summary"]["hygiene"]["total"], 1);

  let human = super::format_weak_types(&options, &snapshot).expect("format human");
  assert!(human.contains("- hygiene: deprecated-try=0 unsafe-unwrap=1 runtime-type-predicate=0 untyped-js-access=0 total=1"));
  assert!(human.contains("## Hygiene findings"));
  assert!(!human.contains("No weak type usage found"));
}

#[test]
fn hygiene_inventory_covers_extended_runtime_type_predicates_in_open_boundaries() {
  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };

  let mut entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse("defn inspect-open (x)\n  do\n    symbol? x\n    tuple? x\n    buffer? x\n    data-view x\n    &type-of x")
      .expect("parse inspect-open")
      .remove(0),
  );
  entry.schema = schema("Fn Dynamic (-> Dynamic) (:open :reflect)");

  let mut snapshot = calcit_core::snapshot::Snapshot {
    package: "app".to_owned(),
    ..Default::default()
  };
  let mut file = calcit_core::snapshot::FileInSnapShot {
    ns: calcit_core::snapshot::NsEntry {
      doc: String::new(),
      code: cirru_parser::parse("ns app.reflect").expect("parse ns").remove(0),
    },
    defs: HashMap::new(),
  };
  file.defs.insert("inspect-open".to_owned(), entry);
  snapshot.files.insert("app.reflect".to_owned(), file);

  let options = crate::cli_args::WeakTypesCommand {
    ns: Some("app.reflect".to_owned()),
    ns_prefix: None,
    only: None,
    intent: None,
    coverage_level: None,
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
    format: "json".to_owned(),
  };

  let json: serde_json::Value =
    serde_json::from_str(&super::format_weak_types_json(&options, &snapshot).expect("format json")).expect("parse json");
  assert_eq!(json["data"]["summary"]["hygiene"]["runtime_type_predicate"], 5);
  let symbols: Vec<&str> = json["data"]["hygiene_findings"]
    .as_array()
    .expect("hygiene_findings")
    .iter()
    .filter_map(|row| row["symbol"].as_str())
    .collect();
  for expected in ["symbol?", "tuple?", "buffer?", "data-view", "&type-of"] {
    assert!(symbols.contains(&expected), "missing {expected} in {symbols:?}");
  }
}

#[test]
fn hygiene_inventory_enriches_js_set_suggestion_for_writable_external_object_fields() {
  use std::collections::HashSet;

  let schema = |text: &str| {
    let form = cirru_parser::parse(text).expect("parse schema").remove(0);
    calcit_core::snapshot::parse_schema_annotation_for_write(&form).expect("schema parses")
  };

  // 1. `defexternal` shorthand with `:writable $ #{} :text-content` (and read-only `:id`).
  let dom_host_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defexternal DomElementHost
  :target :browser
  :writable $ #{} :text-content
  :text-content String
  :id String
"#,
    )
    .expect("parse DomElementHost")
    .remove(0),
  );

  // 2. Child `defexternal` inheriting `:writable :text-content` via `(requires DomElementHost)`.
  let canvas_host_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defexternal DomCanvasHost
  :target :browser
  requires DomElementHost
  :width Number
"#,
    )
    .expect("parse DomCanvasHost")
    .remove(0),
  );

  // 3. `deftrait` with normalized `:ffi` metadata declaring `:writable #{:value}`.
  let mut input_host_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
deftrait InputHost
  :value String
  :disabled Bool
"#,
    )
    .expect("parse InputHost")
    .remove(0),
  );
  input_host_entry.ffi = Some(cirru_edn::Edn::Map(cirru_edn::EdnMapView(HashMap::from([
    (cirru_edn::Edn::tag("backend"), cirru_edn::Edn::tag("js")),
    (cirru_edn::Edn::tag("kind"), cirru_edn::Edn::tag("external-object")),
    (
      cirru_edn::Edn::tag("writable"),
      cirru_edn::Edn::Set(cirru_edn::EdnSetView(HashSet::from([cirru_edn::Edn::tag("value")]))),
    ),
  ]))));

  // Positive cases: writable fields on typed `:external-object` receivers.
  let mut positive_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn update-hosts! (host child input raw label)
  calcit.js/js-set host :text-content label
  calcit.js/js-set child :text-content label
  js-set input |value |ok
  calcit.js/js-set (js-cast raw DomElementHost) :text-content label
  let-some?
      narrowed $ try-js-cast raw DomElementHost
    calcit.js/js-set narrowed :text-content label
"#,
    )
    .expect("parse update-hosts!")
    .remove(0),
  );
  positive_entry.schema = schema("Fn DomElementHost DomCanvasHost InputHost JsObject String (-> Unit) (:features :js-ffi)");

  // Applying the recommended `calcit.js/set! (.-field host) value` produces zero hygiene findings.
  let mut migrated_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn update-host-clean! (host label)
  calcit.js/set! (.-text-content host) label
"#,
    )
    .expect("parse update-host-clean!")
    .remove(0),
  );
  migrated_entry.schema = schema("Fn DomElementHost String (-> Unit) (:features :js-ffi)");

  // Negative cases: non-writable field, bare JsObject, dynamic non-literal key.
  let mut negative_entry = calcit_core::snapshot::CodeEntry::from_code(
    cirru_parser::parse(
      r#"
defn negative-cases! (host raw dynamic-key label)
  calcit.js/js-set host :id label
  calcit.js/js-set raw :text-content label
  calcit.js/js-set host dynamic-key label
"#,
    )
    .expect("parse negative-cases!")
    .remove(0),
  );
  negative_entry.schema = schema("Fn DomElementHost JsObject String String (-> Unit) (:features :js-ffi)");

  let mut snapshot = calcit_core::snapshot::Snapshot {
    package: "app".to_owned(),
    ..Default::default()
  };
  let mut file = calcit_core::snapshot::FileInSnapShot {
    ns: calcit_core::snapshot::NsEntry {
      doc: String::new(),
      code: cirru_parser::parse("ns app.dom").expect("parse ns").remove(0),
    },
    defs: HashMap::new(),
  };
  file.defs.insert("DomElementHost".to_owned(), dom_host_entry);
  file.defs.insert("DomCanvasHost".to_owned(), canvas_host_entry);
  file.defs.insert("InputHost".to_owned(), input_host_entry);
  file.defs.insert("update-hosts!".to_owned(), positive_entry);
  file.defs.insert("update-host-clean!".to_owned(), migrated_entry);
  file.defs.insert("negative-cases!".to_owned(), negative_entry);
  snapshot.files.insert("app.dom".to_owned(), file);

  let options = crate::cli_args::WeakTypesCommand {
    ns: Some("app.dom".to_owned()),
    ns_prefix: None,
    only: None,
    intent: None,
    coverage_level: None,
    deps: false,
    ffi_evidence: false,
    schema_evidence: false,
    summary_only: false,
    incremental: false,
    format: "json".to_owned(),
  };

  let json: serde_json::Value =
    serde_json::from_str(&super::format_weak_types_json(&options, &snapshot).expect("format json")).expect("parse json");
  let findings = json["data"]["hygiene_findings"].as_array().expect("hygiene_findings array");

  // 5 positive + 3 negative = 8 findings; `update-host-clean!` has 0 findings.
  assert_eq!(findings.len(), 8, "findings: {findings:?}");
  assert!(
    findings.iter().all(|f| f["name"].as_str() != Some("update-host-clean!")),
    "migrated `calcit.js/set! (.-text-content host) label` should have zero hygiene findings: {findings:?}"
  );

  let positive_suggestions: Vec<&str> = findings
    .iter()
    .filter(|f| f["name"].as_str() == Some("update-hosts!"))
    .map(|f| f["suggestion"].as_str().expect("suggestion string"))
    .collect();
  assert_eq!(positive_suggestions.len(), 5, "positive suggestions: {positive_suggestions:?}");
  assert!(
    positive_suggestions[0].contains("calcit.js/set! (.-text-content host) label"),
    "got: {}",
    positive_suggestions[0]
  );
  assert!(
    positive_suggestions[1].contains("calcit.js/set! (.-text-content child) label"),
    "inherited writable field should suggest set!: {}",
    positive_suggestions[1]
  );
  assert!(
    positive_suggestions[2].contains("calcit.js/set! (.-value input) |ok"),
    "deftrait :ffi writable field should suggest set!: {}",
    positive_suggestions[2]
  );
  assert!(
    positive_suggestions[3].contains("calcit.js/set! (.-text-content (js-cast raw DomElementHost)) label"),
    "inline js-cast receiver should suggest set!: {}",
    positive_suggestions[3]
  );
  assert!(
    positive_suggestions[4].contains("calcit.js/set! (.-text-content narrowed) label"),
    "let-some? try-js-cast receiver should suggest set!: {}",
    positive_suggestions[4]
  );

  let negative_suggestions: Vec<&str> = findings
    .iter()
    .filter(|f| f["name"].as_str() == Some("negative-cases!"))
    .map(|f| f["suggestion"].as_str().expect("suggestion string"))
    .collect();
  assert_eq!(negative_suggestions.len(), 3, "negative suggestions: {negative_suggestions:?}");
  for suggestion in &negative_suggestions {
    assert!(
      !suggestion.contains("calcit.js/set!"),
      "negative case must NOT falsely suggest `calcit.js/set!`: {suggestion}"
    );
    assert!(
      suggestion.contains("Replace bare dynamic JS access"),
      "negative case should retain generic untyped-js-access guidance: {suggestion}"
    );
  }

  // Human report also renders the targeted remediation.
  let human = super::format_weak_types(&options, &snapshot).expect("format human");
  assert!(
    human.contains("calcit.js/set! (.-text-content host) label"),
    "human output:\n{human}"
  );
}
