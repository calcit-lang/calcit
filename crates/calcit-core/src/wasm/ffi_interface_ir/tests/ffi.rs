use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::Edn;
use cirru_parser::Cirru;

use super::super::*;
use super::{data_entry, diagnostic_codes, function_entry, native_metadata, snapshot};
use crate::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, DYNAMIC_TYPE, SchemaKind};
use crate::snapshot::{CodeEntry, FileInSnapShot, NsEntry, Snapshot};

#[test]
fn exports_supported_functions_in_definition_order() {
  let report = export_snapshot(
    &snapshot(vec![
      (
        "z-last",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::Bool),
          native_metadata("z_last"),
        ),
      ),
      (
        "a-first",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("a_first"),
        ),
      ),
    ]),
    None,
  )
  .expect("export supported FFI definitions");

  assert_eq!(report.interface.version, FFI_INTERFACE_IR_VERSION);
  assert_eq!(report.interface.definitions[0].id, "test.ffi/a-first");
  assert_eq!(report.interface.definitions[1].id, "test.ffi/z-last");
  assert_eq!(report.summary.supported, 2);
  assert_eq!(report.summary.unsupported, 0);
  assert!(report.diagnostics.is_empty());
  assert!(report.revision.starts_with("md5:"));
}

#[test]
fn exports_reachable_struct_enum_option_and_result_declarations() {
  let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
  let outcome = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Outcome"), Arc::new(vec![])));
  let result = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("Result"),
    Arc::new(vec![outcome, Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let report = export_snapshot(
    &snapshot(vec![
      (
        "Person",
        data_entry("defstruct Person (:name 'String) (:nickname (:: 'Option 'String))"),
      ),
      ("Outcome", data_entry("defenum Outcome (:ok Person) (:err 'String)")),
      ("roundtrip", function_entry(vec![person], result, native_metadata("roundtrip"))),
    ]),
    None,
  )
  .expect("export reachable composite declarations");

  assert_eq!(report.summary.supported, 1);
  assert!(report.diagnostics.is_empty());
  assert_eq!(
    report
      .interface
      .declarations
      .iter()
      .map(FfiTypeDeclarationIr::id)
      .collect::<Vec<_>>(),
    ["test.ffi/Outcome", "test.ffi/Person"]
  );
  assert!(matches!(
    report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
    FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/Person" && arguments.is_empty()
  ));
  assert!(matches!(
    report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
    FfiTypeIr::Result { ref ok, ref error }
      if matches!(ok.as_ref(), FfiTypeIr::Enum { id, arguments } if id == "test.ffi/Outcome" && arguments.is_empty())
        && matches!(error.as_ref(), FfiTypeIr::String)
  ));
  let person_declaration = report
    .interface
    .declarations
    .iter()
    .find(|declaration| declaration.id() == "test.ffi/Person")
    .expect("person declaration");
  assert!(matches!(
    person_declaration,
    FfiTypeDeclarationIr::Struct { fields, .. }
      if matches!(fields[1].type_ir, FfiTypeIr::Option { ref item } if matches!(item.as_ref(), FfiTypeIr::String))
  ));
}

#[test]
fn indexes_local_declarations_by_nominal_name_instead_of_binding_name() {
  let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
  let report = export_snapshot(
    &snapshot(vec![
      ("PersonShape", data_entry("defstruct Person (:name 'String)")),
      (
        "read-person",
        function_entry(vec![person], Arc::new(CalcitTypeAnnotation::String), native_metadata("read_person")),
      ),
    ]),
    None,
  )
  .expect("export nominal declaration stored behind a differently named binding");

  assert_eq!(report.summary.supported, 1);
  assert!(report.diagnostics.is_empty());
  assert!(matches!(
    report.interface.declarations.as_slice(),
    [FfiTypeDeclarationIr::Struct { id, name, .. }] if id == "test.ffi/Person" && name == "Person"
  ));
  assert!(matches!(
    report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
    FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/Person" && arguments.is_empty()
  ));
}

#[test]
fn exports_named_union_and_opaque_ffi_resource_in_native_ir_v4() {
  let pattern = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Pattern"), Arc::new(vec![])));
  let regex_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Regex"), Arc::new(vec![])));
  let compile_result = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("Result"),
    Arc::new(vec![regex_ref, Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let report = export_snapshot(
    &snapshot(vec![
      ("Regex", data_entry("defstruct Regex (:source String) (:handle FfiResource)")),
      ("Pattern", data_entry("defunion Pattern String Regex")),
      (
        "compile-regex",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          compile_result,
          native_metadata("compile_regex"),
        ),
      ),
      (
        "is-match",
        function_entry(
          vec![pattern, Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::Bool),
          native_metadata("is_match"),
        ),
      ),
    ]),
    None,
  )
  .expect("export named union and opaque FfiResource");

  assert_eq!(report.summary.supported, 2);
  assert_eq!(report.summary.unsupported, 0);
  assert!(report.diagnostics.is_empty(), "unexpected diagnostics: {:?}", report.diagnostics);

  assert!(report.interface.declarations.iter().any(|decl| matches!(
    decl,
    FfiTypeDeclarationIr::Struct { id, name, fields, .. }
      if id == "test.ffi/Regex"
        && name == "Regex"
        && matches!(
          fields.as_slice(),
          [
            FfiStructFieldIr { name: f0, type_ir: FfiTypeIr::FfiResource },
            FfiStructFieldIr { name: f1, type_ir: FfiTypeIr::String },
          ] if f0 == "handle" && f1 == "source"
        )
  )));
  assert!(report.interface.declarations.iter().any(|decl| matches!(
    decl,
    FfiTypeDeclarationIr::Union { id, name, members, .. }
      if id == "test.ffi/Pattern"
        && name == "Pattern"
        && matches!(
          members.as_slice(),
          [
            FfiTypeIr::String,
            FfiTypeIr::Struct { id: struct_id, arguments }
          ] if struct_id == "test.ffi/Regex" && arguments.is_empty()
        )
  )));
  let is_match = report
    .interface
    .definitions
    .iter()
    .find(|def| def.name == "is-match")
    .expect("is-match definition");
  assert_eq!(
    is_match.signature.as_ref().expect("supported signature").parameters[0].type_ir,
    FfiTypeIr::Union {
      id: "test.ffi/Pattern".to_owned()
    }
  );
}

#[test]
fn rejects_invalid_union_shapes_in_native_ir_v4() {
  let single = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Single"), Arc::new(vec![])));
  let dup = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Dup"), Arc::new(vec![])));
  let bad_dyn = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/BadDyn"), Arc::new(vec![])));
  let applied = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.ffi/ValidUnion"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let report = export_snapshot(
    &snapshot(vec![
      ("Single", data_entry("defunion Single String")),
      ("Dup", data_entry("defunion Dup String String")),
      ("BadDyn", data_entry("defunion BadDyn String Dynamic")),
      ("ValidUnion", data_entry("defunion ValidUnion String Number")),
      (
        "use-single",
        function_entry(vec![single], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_single")),
      ),
      (
        "use-dup",
        function_entry(vec![dup], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_dup")),
      ),
      (
        "use-bad-dyn",
        function_entry(vec![bad_dyn], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_bad_dyn")),
      ),
      (
        "use-applied",
        function_entry(vec![applied], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_applied")),
      ),
    ]),
    None,
  )
  .expect("inventory invalid union shapes");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 4);
  let by_def = |name: &str| {
    report
      .interface
      .definitions
      .iter()
      .find(|def| def.name == name)
      .expect("definition")
      .diagnostic_codes
      .clone()
  };
  assert_eq!(by_def("use-single"), vec!["E_FFI_IR_DECLARATION"]);
  assert_eq!(by_def("use-dup"), vec!["E_FFI_IR_DECLARATION"]);
  assert_eq!(by_def("use-bad-dyn"), vec!["E_FFI_IR_DECLARATION"]);
  assert_eq!(by_def("use-applied"), vec!["E_FFI_IR_DECLARATION"]);
}

#[test]
fn duplicate_nominal_declaration_bindings_are_ambiguous_and_deterministic() {
  let export = |type_name: &str| {
    export_snapshot(
      &snapshot(vec![
        ("PersonText", data_entry("defstruct Person (:value 'String)")),
        ("PersonNumber", data_entry("defstruct Person (:value 'Number)")),
        (
          "read-person",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(type_name), Arc::new(vec![])))],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("read_person"),
          ),
        ),
      ]),
      None,
    )
    .expect("inventory duplicate nominal declarations")
  };
  let report = export("test.ffi/Person");

  assert_eq!(report.summary.unsupported, 1);
  assert!(report.interface.definitions[0].signature.is_none());
  let ambiguity = report
    .diagnostics
    .iter()
    .find(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION")
    .expect("duplicate nominal declarations must be rejected");
  assert!(ambiguity.message.contains("test.ffi/PersonNumber, test.ffi/PersonText"));
  assert_eq!(
    ambiguity.suggestion,
    "Keep exactly one local defstruct/defenum source for this namespace-qualified nominal type."
  );
  assert_eq!(
    report,
    export("test.ffi/Person"),
    "duplicate declaration diagnostics must be deterministic"
  );

  let unqualified = export("Person");
  let unqualified_ambiguity = unqualified
    .diagnostics
    .iter()
    .find(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION")
    .expect("unqualified duplicate nominal declarations must be rejected");
  assert_eq!(
    unqualified_ambiguity.suggestion,
    "Use a namespace-qualified declaration ID; if it remains ambiguous, keep exactly one local defstruct/defenum source for that nominal type."
  );
}

#[test]
fn unresolved_named_type_fails_before_generation() {
  let export = || {
    export_snapshot(
      &snapshot(vec![(
        "read",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("missing/Thing"),
            Arc::new(vec![]),
          ))],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("read"),
        ),
      )]),
      None,
    )
    .expect("inventory unresolved named type")
  };
  let report = export();

  assert_eq!(report.summary.unsupported, 1);
  assert!(report.interface.definitions[0].signature.is_none());
  assert!(diagnostic_codes(&report).contains("E_FFI_IR_DECLARATION"));
  assert_eq!(report, export(), "unresolved declaration diagnostics must be deterministic");
}

#[test]
fn classifies_core_host_managed_capabilities_separately_from_missing_declarations() {
  let export = || {
    export_snapshot(
      &snapshot(vec![(
        "serve",
        function_entry(
          vec![
            Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/FfiResponse"),
              Arc::new(vec![]),
            )),
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("NativeAsyncCapability"), Arc::new(vec![]))),
          ],
          Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("FfiTask"), Arc::new(vec![]))),
          native_metadata("serve"),
        ),
      )]),
      None,
    )
    .expect("inventory host-managed core capabilities")
  };
  let report = export();

  assert_eq!(report.summary.unsupported, 1);
  assert_eq!(report.summary.diagnostics, 3);
  assert!(report.interface.definitions[0].signature.is_none());
  assert!(
    report
      .diagnostics
      .iter()
      .all(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION")
  );
  assert_eq!(
    report
      .diagnostics
      .iter()
      .map(|diagnostic| diagnostic.path.as_str())
      .collect::<Vec<_>>(),
    ["signature.parameters.0.type", "signature.parameters.1.type", "signature.result"]
  );
  assert_eq!(report, export(), "host-managed capability diagnostics must be deterministic");
}

#[test]
fn prefers_a_local_declaration_over_the_unqualified_core_capability_name() {
  let report = export_snapshot(
    &snapshot(vec![
      ("FfiTask", data_entry("defstruct FfiTask (:id String)")),
      (
        "read-task",
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("FfiTask"), Arc::new(vec![]))),
          native_metadata("read_task"),
        ),
      ),
    ]),
    None,
  )
  .expect("export local declaration shadowing a core capability name");

  assert_eq!(report.summary.supported, 1);
  assert!(report.diagnostics.is_empty());
  assert!(matches!(
    report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
    FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/FfiTask" && arguments.is_empty()
  ));
}

#[test]
fn rejects_declaration_type_argument_arity_mismatch() {
  let report = export_snapshot(
    &snapshot(vec![
      ("Box", data_entry("defstruct Box (T) (:value T)")),
      (
        "read-box",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Box"), Arc::new(vec![])))],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("read_box"),
        ),
      ),
    ]),
    None,
  )
  .expect("inventory declaration with wrong type argument arity");

  assert_eq!(report.summary.unsupported, 1);
  assert!(report.interface.definitions[0].signature.is_none());
  assert!(diagnostic_codes(&report).contains("E_FFI_IR_DECLARATION"));
}

#[test]
fn preserves_generic_declaration_parameters_with_monomorphic_application() {
  let report = export_snapshot(
    &snapshot(vec![
      ("Box", data_entry("defstruct Box (T) (:value T)")),
      (
        "read-box",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("test.ffi/Box"),
            Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
          ))],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("read_box"),
        ),
      ),
    ]),
    None,
  )
  .expect("export generic declaration with monomorphic call site");

  assert_eq!(report.summary.supported, 1);
  assert!(matches!(
    &report.interface.declarations[0],
    FfiTypeDeclarationIr::Struct { type_parameters, fields, .. }
      if type_parameters == &["T"]
        && matches!(fields[0].type_ir, FfiTypeIr::TypeParameter { ref name } if name == "T")
  ));
  assert!(matches!(
    report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
    FfiTypeIr::Struct { ref arguments, .. } if matches!(arguments.as_slice(), [FfiTypeIr::Number])
  ));
}

#[test]
fn namespace_qualified_declaration_ids_do_not_collide() {
  let file = |definitions: Vec<(&str, CodeEntry)>| FileInSnapShot {
    ns: NsEntry {
      doc: String::new(),
      code: Cirru::List(vec![]),
    },
    defs: definitions.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect(),
  };
  let source = Snapshot {
    package: "test-package".to_owned(),
    about: None,
    version: "0.1.0".to_owned(),
    targets: Vec::new(),
    entries: HashMap::new(),
    verification: crate::snapshot::VerificationConfig::default(),
    files: HashMap::from([
      (
        "alpha.ffi".to_owned(),
        file(vec![
          ("Person", data_entry("defstruct Person (:name 'String)")),
          (
            "read",
            function_entry(
              vec![Arc::new(CalcitTypeAnnotation::TypeRef(
                Arc::from("alpha.ffi/Person"),
                Arc::new(vec![]),
              ))],
              Arc::new(CalcitTypeAnnotation::Unit),
              native_metadata("alpha_read"),
            ),
          ),
        ]),
      ),
      (
        "beta.ffi".to_owned(),
        file(vec![
          ("Person", data_entry("defstruct Person (:name 'String)")),
          (
            "read",
            function_entry(
              vec![Arc::new(CalcitTypeAnnotation::TypeRef(
                Arc::from("beta.ffi/Person"),
                Arc::new(vec![]),
              ))],
              Arc::new(CalcitTypeAnnotation::Unit),
              native_metadata("beta_read"),
            ),
          ),
        ]),
      ),
    ]),
    active_entry: "default".to_owned(),
  };
  let report = export_snapshot(&source, None).expect("export same-name declarations from two namespaces");

  assert_eq!(report.summary.supported, 2);
  assert_eq!(
    report
      .interface
      .declarations
      .iter()
      .map(FfiTypeDeclarationIr::id)
      .collect::<Vec<_>>(),
    ["alpha.ffi/Person", "beta.ffi/Person"]
  );
}

#[test]
fn unrelated_declarations_do_not_change_interface_revision() {
  let binding = || {
    function_entry(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::String),
      native_metadata("read"),
    )
  };
  let without_declaration = export_snapshot(&snapshot(vec![("read", binding())]), None).expect("baseline export");
  let with_declaration = export_snapshot(
    &snapshot(vec![
      ("Unused", data_entry("defstruct Unused (:value 'Dynamic)")),
      ("read", binding()),
    ]),
    None,
  )
  .expect("export with unrelated declaration");

  assert!(with_declaration.interface.declarations.is_empty());
  assert_eq!(without_declaration.revision, with_declaration.revision);
}

#[test]
fn emits_deterministic_diagnostics_without_dynamic_fallback() {
  let report = export_snapshot(
    &snapshot(vec![(
      "dynamic-call",
      function_entry(
        vec![DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()))],
        DYNAMIC_TYPE.clone(),
        Edn::map_from_iter([(Edn::tag("symbol"), Edn::str("dynamic_call"))]),
      ),
    )]),
    None,
  )
  .expect("export unsupported FFI definition inventory");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 1);
  assert!(report.interface.definitions[0].signature.is_none());
  let codes = diagnostic_codes(&report);
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert_eq!(
    report
      .diagnostics
      .iter()
      .filter(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION")
      .map(|diagnostic| diagnostic.path.as_str())
      .collect::<Vec<_>>(),
    [
      "signature.parameters.0.type",
      "signature.parameters.1.type.item",
      "signature.result",
      "lowering.backend"
    ]
  );
}

#[test]
fn classifies_typed_and_untyped_callbacks_with_stable_paths() {
  let callback = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![Arc::new(CalcitTypeAnnotation::String)],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let export = || {
    export_snapshot(
      &snapshot(vec![(
        "watch",
        function_entry(
          vec![callback.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("watch"),
        ),
      )]),
      None,
    )
    .expect("inventory callback boundaries")
  };
  let report = export();

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 1);
  assert_eq!(report.summary.diagnostics, 2);
  assert!(
    report
      .diagnostics
      .iter()
      .all(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION")
  );
  assert_eq!(
    report
      .diagnostics
      .iter()
      .map(|diagnostic| diagnostic.path.as_str())
      .collect::<Vec<_>>(),
    ["signature.parameters.0.type", "signature.parameters.1.type"]
  );
  assert_eq!(report, export(), "callback diagnostics must be deterministic");
}

#[test]
fn preserves_macro_kind_when_classifying_nested_function_annotations() {
  let macro_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![DYNAMIC_TYPE.clone()],
    return_type: DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Macro,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  let report = export_snapshot(
    &snapshot(vec![(
      "expand",
      function_entry(vec![macro_schema], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("expand")),
    )]),
    None,
  )
  .expect("inventory nested macro schema");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 1);
  assert_eq!(report.summary.diagnostics, 1);
  assert_eq!(report.diagnostics[0].code, "E_FFI_IR_DECLARATION");
  assert_eq!(report.diagnostics[0].path, "signature.parameters.0.type");
  assert!(report.diagnostics[0].message.contains("macro schema"));
  assert!(
    report.diagnostics[0]
      .suggestion
      .contains("Keep macros outside runtime FFI signatures")
  );
}

#[test]
fn ignores_snapshot_placeholders_and_capability_only_metadata() {
  let report = export_snapshot(
    &snapshot(vec![
      (
        "empty-wrapper",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          Edn::map_from_iter(Vec::<(Edn, Edn)>::new()),
        ),
      ),
      (
        "capability-wrapper",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          Edn::map_from_iter([(Edn::tag("features"), Edn::tag("js-ffi"))]),
        ),
      ),
      (
        "external-object-contract",
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([
            (Edn::tag("backend"), Edn::tag("js")),
            (Edn::tag("kind"), Edn::tag("external-object")),
            (Edn::tag("target"), Edn::tag("browser")),
            (Edn::tag("names"), Edn::map_from_iter([(Edn::tag("read"), Edn::str("readValue"))])),
          ]),
        ),
      ),
    ]),
    None,
  )
  .expect("ignore non-lowering and external-object FFI metadata");

  assert_eq!(report.summary.definitions, 0);
  assert!(report.diagnostics.is_empty());
}

#[test]
fn reports_malformed_non_container_metadata() {
  let report = export_snapshot(
    &snapshot(vec![(
      "malformed",
      function_entry(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
        Edn::str("native"),
      ),
    )]),
    None,
  )
  .expect("inventory malformed FFI metadata");

  let codes = diagnostic_codes(&report);
  assert_eq!(report.summary.unsupported, 1);
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
}

#[test]
fn rejects_incomplete_native_lowering_before_generation() {
  let report = export_snapshot(
    &snapshot(vec![(
      "incomplete",
      function_entry(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
        Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("native"))]),
      ),
    )]),
    None,
  )
  .expect("inventory incomplete native metadata");

  let codes = diagnostic_codes(&report);
  assert_eq!(report.summary.unsupported, 1);
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert_eq!(
    report.diagnostics.iter().map(|item| item.path.as_str()).collect::<Vec<_>>(),
    ["lowering.symbol", "lowering.invoke", "lowering.transport"]
  );
}

#[test]
fn rejects_invalid_native_symbol_and_protocol_pair() {
  let metadata = Edn::map_from_iter([
    (Edn::tag("backend"), Edn::tag("native")),
    (Edn::tag("invoke"), Edn::tag("async")),
    (Edn::tag("symbol"), Edn::str("not-portable!")),
    (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
  ]);
  let report = export_snapshot(
    &snapshot(vec![(
      "invalid",
      function_entry(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
        metadata,
      ),
    )]),
    None,
  )
  .expect("inventory invalid native metadata");

  let codes = diagnostic_codes(&report);
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
}

#[test]
fn rejects_protocol_suffixed_native_base_symbols() {
  let definitions = [
    ("sync", "edn-buffer-v1", "read_calcit_ffi_v1"),
    ("async", "async-task-v1", "watch_calcit_ffi_async_v1"),
    ("blocking-callback", "blocking-host-v1", "read_lines_calcit_ffi_blocking_v1"),
  ]
  .into_iter()
  .map(|(invoke, transport, symbol)| {
    (
      invoke,
      function_entry(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
        Edn::map_from_iter([
          (Edn::tag("backend"), Edn::tag("native")),
          (Edn::tag("invoke"), Edn::tag(invoke)),
          (Edn::tag("symbol"), Edn::str(symbol)),
          (Edn::tag("transport"), Edn::tag(transport)),
        ]),
      ),
    )
  })
  .collect();
  let report = export_snapshot(&snapshot(definitions), None).expect("inventory protocol-suffixed symbols");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 3);
  assert!(diagnostic_codes(&report).contains("E_FFI_IR_DECLARATION"));
}

#[test]
fn accepts_each_published_native_protocol_pair() {
  let definitions = [
    ("sync", "edn-buffer-v1"),
    ("async", "async-task-v1"),
    ("blocking-callback", "blocking-host-v1"),
  ]
  .into_iter()
  .map(|(invoke, transport)| {
    (
      invoke,
      function_entry(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
        Edn::map_from_iter([
          (Edn::tag("backend"), Edn::tag("native")),
          (Edn::tag("invoke"), Edn::tag(invoke)),
          (Edn::tag("symbol"), Edn::str(invoke.replace('-', "_"))),
          (Edn::tag("transport"), Edn::tag(transport)),
        ]),
      ),
    )
  })
  .collect();
  let report = export_snapshot(&snapshot(definitions), None).expect("export published native protocol pairs");

  assert_eq!(report.summary.supported, 3);
  assert_eq!(report.summary.unsupported, 0);
  assert!(report.diagnostics.is_empty());
}

#[test]
fn rejects_unknown_lowering_values_and_backend_targets() {
  let definitions = vec![
    (
      "native-target",
      function_entry(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
        Edn::map_from_iter([
          (Edn::tag("backend"), Edn::tag("native")),
          (Edn::tag("invoke"), Edn::tag("future")),
          (Edn::tag("symbol"), Edn::str("native_target")),
          (Edn::tag("target"), Edn::tag("browser")),
          (Edn::tag("transport"), Edn::tag("rust-abi")),
        ]),
      ),
    ),
    (
      "js-target",
      function_entry(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
        Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("js")), (Edn::tag("target"), Edn::tag("worker"))]),
      ),
    ),
    (
      "unknown-backend",
      function_entry(
        vec![],
        Arc::new(CalcitTypeAnnotation::Unit),
        Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("python"))]),
      ),
    ),
  ];
  let report = export_snapshot(&snapshot(definitions), None).expect("inventory unknown lowering values");

  let codes = diagnostic_codes(&report);
  assert_eq!(report.summary.unsupported, 3);
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
  assert!(codes.contains("E_FFI_IR_DECLARATION"));
}

#[test]
fn invalid_lowering_diagnostics_and_revision_are_repeatable() {
  let metadata = || {
    Edn::map_from_iter([
      (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
      (Edn::tag("backend"), Edn::tag("native")),
      (Edn::tag("symbol"), Edn::str("not-portable!")),
      (Edn::tag("invoke"), Edn::tag("async")),
    ])
  };
  let make_report = || {
    export_snapshot(
      &snapshot(vec![(
        "invalid",
        function_entry(vec![], Arc::new(CalcitTypeAnnotation::Unit), metadata()),
      )]),
      None,
    )
    .expect("export repeatable invalid lowering")
  };

  assert_eq!(make_report(), make_report());
}

#[test]
fn namespace_filter_is_exact_and_revision_is_stable() {
  let source = snapshot(vec![(
    "read",
    function_entry(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::String),
      native_metadata("read"),
    ),
  )]);
  let first = export_snapshot(&source, Some("test.ffi")).expect("first export");
  let second = export_snapshot(&source, Some("test.ffi")).expect("second export");
  let empty = export_snapshot(&source, Some("test.other")).expect("filtered export");

  assert_eq!(first, second);
  assert_eq!(empty.summary.definitions, 0);
}

#[test]
fn metadata_map_order_does_not_change_raw_output_or_revision() {
  let metadata_a = Edn::map_from_iter([
    (Edn::tag("backend"), Edn::tag("native")),
    (Edn::tag("symbol"), Edn::str("read")),
    (Edn::tag("target"), Edn::tag("native")),
  ]);
  let metadata_b = Edn::map_from_iter([
    (Edn::tag("target"), Edn::tag("native")),
    (Edn::tag("symbol"), Edn::str("read")),
    (Edn::tag("backend"), Edn::tag("native")),
  ]);
  let make_report = |metadata| {
    export_snapshot(
      &snapshot(vec![(
        "read",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          metadata,
        ),
      )]),
      None,
    )
    .expect("export canonically ordered metadata")
  };

  let first = make_report(metadata_a);
  let second = make_report(metadata_b);
  assert_eq!(
    first.interface.definitions[0].lowering.raw,
    "({} (:backend :native) (:symbol |read) (:target :native))"
  );
  assert_eq!(
    first.interface.definitions[0].lowering.raw,
    second.interface.definitions[0].lowering.raw
  );
  assert_eq!(first.revision, second.revision);
}

#[test]
fn bundled_json_schema_matches_interface_version() {
  let schema: serde_json::Value = serde_json::from_str(FFI_INTERFACE_IR_SCHEMA).expect("parse bundled FFI Interface IR schema");

  assert_eq!(schema["$id"], FFI_INTERFACE_IR_SCHEMA_ID);
  assert_eq!(schema["properties"]["version"]["const"], FFI_INTERFACE_IR_VERSION);
  assert!(
    schema["required"]
      .as_array()
      .expect("top-level required properties")
      .iter()
      .any(|property| property == "declarations")
  );
  assert!(!FFI_INTERFACE_IR_SCHEMA.contains("\"const\": \"named\""));
}

#[test]
fn nominal_impls_clauses_do_not_leak_as_fields_or_variants_in_ir_v4() {
  let regex_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Regex"), Arc::new(vec![])));
  let status_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Status"), Arc::new(vec![])));
  let report = export_snapshot(
    &snapshot(vec![
      (
        "Regex",
        data_entry("defstruct Regex (:handle FfiResource) (:impls RegexTrait ExtraTrait)"),
      ),
      ("Status", data_entry("defenum Status (:ok String) (:err String) (:impls ShowTrait)")),
      (
        "compile-regex",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          regex_ref,
          native_metadata("compile_regex"),
        ),
      ),
      (
        "check-status",
        function_entry(
          vec![status_ref],
          Arc::new(CalcitTypeAnnotation::Bool),
          native_metadata("check_status"),
        ),
      ),
    ]),
    None,
  )
  .expect("export nominal types carrying (:impls ...) clauses");

  assert_eq!(report.summary.supported, 2);
  assert_eq!(report.summary.unsupported, 0);
  assert!(report.diagnostics.is_empty(), "unexpected diagnostics: {:?}", report.diagnostics);
  assert!(report.interface.declarations.iter().any(|decl| matches!(
    decl,
    FfiTypeDeclarationIr::Struct { id, fields, .. }
      if id == "test.ffi/Regex"
        && matches!(
          fields.as_slice(),
          [FfiStructFieldIr { name, type_ir: FfiTypeIr::FfiResource }] if name == "handle"
        )
  )));
  assert!(report.interface.declarations.iter().any(|decl| matches!(
    decl,
    FfiTypeDeclarationIr::Enum { id, variants, .. }
      if id == "test.ffi/Status"
        && matches!(
          variants.as_slice(),
          [
            FfiEnumVariantIr { name: t0, payload: p0 },
            FfiEnumVariantIr { name: t1, payload: p1 },
          ] if t0 == "err" && p0.len() == 1 && t1 == "ok" && p1.len() == 1
        )
  )));
}
