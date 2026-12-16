use std::collections::BTreeSet;
use std::sync::Arc;

use super::super::types::{LocalTypeDeclaration, LocalTypeDeclarations, convert_declaration};
use super::super::*;
use super::{
  async_component_function_entry, component_function_entry, data_entry, function_entry, native_metadata, readable_byte_stream_type,
  snapshot,
};
use crate::calcit::{Calcit, CalcitEnumDef, CalcitNumericRefinement, CalcitStructDef, CalcitTypeAnnotation};

#[test]
fn component_ir_v4_scopes_readable_byte_stream_to_async_export_parameters() {
  let accepted = export_component_snapshot(
    &snapshot(vec![(
      "consume",
      async_component_function_entry(
        "defwasm-export consume (stream) &unit",
        vec![readable_byte_stream_type()],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
    )]),
    None,
  )
  .expect("export scoped byte stream contract");
  assert!(accepted.diagnostics.is_empty(), "stream diagnostics: {:?}", accepted.diagnostics);
  assert_eq!(accepted.interface.version, 4);
  assert_eq!(
    accepted.interface.definitions[0]
      .signature
      .as_ref()
      .expect("supported stream signature")
      .parameters[0]
      .type_ir,
    FfiTypeIr::ReadableByteStream
  );
  let encoded = serde_json::to_value(&accepted.interface).expect("serialize stream contract");
  assert_eq!(
    encoded["definitions"][0]["signature"]["parameters"][0]["type"]["kind"],
    "readable-byte-stream"
  );

  let sync = export_component_snapshot(
    &snapshot(vec![(
      "consume",
      component_function_entry(
        "defwasm-export consume (stream) &unit",
        vec![readable_byte_stream_type()],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
    )]),
    None,
  )
  .expect("reject synchronous stream consumer");
  assert!(sync.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_CONTRACT"));

  let imported = export_component_snapshot(
    &snapshot(vec![(
      "consume",
      async_component_function_entry(
        "defwasm-import consume (stream) |host |consume",
        vec![readable_byte_stream_type()],
        Arc::new(CalcitTypeAnnotation::Unit),
      ),
    )]),
    None,
  )
  .expect("reject imported stream consumer");
  assert!(imported.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_CONTRACT"));

  let escaped = export_component_snapshot(
    &snapshot(vec![(
      "identity",
      async_component_function_entry(
        "defwasm-export identity (stream) stream",
        vec![Arc::new(CalcitTypeAnnotation::List(readable_byte_stream_type()))],
        readable_byte_stream_type(),
      ),
    )]),
    None,
  )
  .expect("reject nested and escaping streams");
  assert!(escaped.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_CONTRACT"));
  assert!(escaped.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_CONTRACT"));
}

#[test]
fn exports_directional_component_contract_deterministically() {
  let build = || {
    export_component_snapshot(
      &snapshot(vec![
        (
          "host-upcase",
          component_function_entry(
            "defwasm-import host-upcase (text) |host |string-upcase",
            vec![Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
        (
          "add",
          component_function_entry(
            "defwasm-export add (a b) (&+ a b)",
            vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)],
            Arc::new(CalcitTypeAnnotation::Number),
          ),
        ),
      ]),
      None,
    )
    .expect("export component contract")
  };
  let report = build();

  assert_eq!(report.interface.version, COMPONENT_INTERFACE_IR_VERSION);
  assert_eq!(report.summary.supported, 2, "component diagnostics: {:?}", report.diagnostics);
  assert!(report.diagnostics.is_empty());
  assert_eq!(report.interface.definitions[0].id, "test.ffi/add");
  assert_eq!(report.interface.definitions[0].direction, ComponentDirection::Export);
  assert_eq!(report.interface.definitions[0].invocation, ComponentInvocation::Sync);
  assert_eq!(report.interface.definitions[0].module, None);
  assert_eq!(report.interface.definitions[0].symbol, "add");
  assert_eq!(report.interface.definitions[1].direction, ComponentDirection::Import);
  assert_eq!(report.interface.definitions[1].invocation, ComponentInvocation::Sync);
  assert_eq!(report.interface.definitions[1].module.as_deref(), Some("host"));
  assert_eq!(report.interface.definitions[1].symbol, "string-upcase");
  assert_eq!(report, build());
}

#[test]
fn preserves_explicit_async_invocation_without_changing_the_signature() {
  let args = vec![Arc::new(CalcitTypeAnnotation::String)];
  let result = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let sync = export_component_snapshot(
    &snapshot(vec![(
      "fetch",
      component_function_entry("defwasm-export fetch (url) url", args.clone(), result.clone()),
    )]),
    None,
  )
  .expect("export sync Component contract");
  let asynchronous = export_component_snapshot(
    &snapshot(vec![(
      "fetch",
      async_component_function_entry("defwasm-export fetch (url) url", args, result),
    )]),
    None,
  )
  .expect("export async Component contract");

  let sync_definition = &sync.interface.definitions[0];
  let async_definition = &asynchronous.interface.definitions[0];
  assert_eq!(sync_definition.invocation, ComponentInvocation::Sync);
  assert_eq!(async_definition.invocation, ComponentInvocation::Async);
  assert_eq!(sync_definition.signature, async_definition.signature);
  assert_ne!(sync_definition.logical_schema, async_definition.logical_schema);
  assert_ne!(sync.revision, asynchronous.revision);
  assert!(format_component_human_report(&asynchronous).contains("invocation=async"));
}

#[test]
fn exports_every_numeric_refinement_without_guessing_from_number() {
  let refinements = [
    CalcitNumericRefinement::Int8,
    CalcitNumericRefinement::UInt8,
    CalcitNumericRefinement::Int16,
    CalcitNumericRefinement::UInt16,
    CalcitNumericRefinement::Int32,
    CalcitNumericRefinement::UInt32,
    CalcitNumericRefinement::Int64,
    CalcitNumericRefinement::UInt64,
    CalcitNumericRefinement::Float32,
    CalcitNumericRefinement::Float64,
  ];
  let report = export_component_snapshot(
    &snapshot(vec![(
      "numeric-widths",
      component_function_entry(
        "defwasm-export numeric-widths (i8 u8 i16 u16 i32 u32 i64 u64 f32 f64 number) number",
        refinements
          .into_iter()
          .map(|kind| Arc::new(CalcitTypeAnnotation::Numeric(kind)))
          .chain(std::iter::once(Arc::new(CalcitTypeAnnotation::Number)))
          .collect(),
        Arc::new(CalcitTypeAnnotation::Number),
      ),
    )]),
    None,
  )
  .expect("export numeric Component contract");

  let signature = report.interface.definitions[0]
    .signature
    .as_ref()
    .expect("supported numeric signature");
  assert_eq!(
    signature.parameters.iter().map(|parameter| &parameter.type_ir).collect::<Vec<_>>(),
    [
      &FfiTypeIr::Int8,
      &FfiTypeIr::UInt8,
      &FfiTypeIr::Int16,
      &FfiTypeIr::UInt16,
      &FfiTypeIr::Int32,
      &FfiTypeIr::UInt32,
      &FfiTypeIr::Int64,
      &FfiTypeIr::UInt64,
      &FfiTypeIr::Float32,
      &FfiTypeIr::Float64,
      &FfiTypeIr::Number,
    ]
  );
  let encoded = serde_json::to_value(&report.interface).expect("serialize numeric Component contract");
  let kinds = encoded["definitions"][0]["signature"]["parameters"]
    .as_array()
    .expect("serialized parameters")
    .iter()
    .map(|parameter| parameter["type"]["kind"].as_str().expect("scalar kind"))
    .collect::<Vec<_>>();
  assert_eq!(
    kinds,
    [
      "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "float64", "number"
    ]
  );
  assert_eq!(encoded["definitions"][0]["signature"]["parameters"][10]["type"]["kind"], "number");
}

#[test]
fn exports_numeric_refinements_recursively_and_fingerprints_width_changes() {
  let packet = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Packet"), Arc::new(vec![])));
  let numeric_report = export_component_snapshot(
    &snapshot(vec![
      (
        "Metrics",
        data_entry("defstruct Metrics (:small Int8) (:samples (:: 'List 'Float32))"),
      ),
      ("Packet", data_entry("defenum Packet (:data Metrics UInt64) (:error String)")),
      (
        "roundtrip",
        component_function_entry(
          "defwasm-export roundtrip (packet) packet",
          vec![packet],
          Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("Result"),
            Arc::new(vec![
              Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt16)),
              Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64)),
            ]),
          )),
        ),
      ),
    ]),
    None,
  )
  .expect("export recursively nested numeric refinements");

  assert!(
    numeric_report.diagnostics.is_empty(),
    "numeric diagnostics: {:?}",
    numeric_report.diagnostics
  );
  let metrics = numeric_report
    .interface
    .declarations
    .iter()
    .find(|declaration| declaration.id() == "test.ffi/Metrics")
    .expect("reachable Metrics declaration");
  let FfiTypeDeclarationIr::Struct { fields, .. } = metrics else {
    panic!("Metrics must remain a Struct declaration")
  };
  assert!(matches!(
    fields.iter().find(|field| field.name == "small").map(|field| &field.type_ir),
    Some(FfiTypeIr::Int8)
  ));
  assert!(matches!(
    fields.iter().find(|field| field.name == "samples").map(|field| &field.type_ir),
    Some(FfiTypeIr::List { item }) if matches!(item.as_ref(), FfiTypeIr::Float32)
  ));
  let packet = numeric_report
    .interface
    .declarations
    .iter()
    .find(|declaration| declaration.id() == "test.ffi/Packet")
    .expect("reachable Packet declaration");
  assert!(matches!(
    packet,
    FfiTypeDeclarationIr::Enum { variants, .. }
      if matches!(variants[0].payload.as_slice(), [FfiTypeIr::Struct { .. }, FfiTypeIr::UInt64])
  ));
  assert!(matches!(
    numeric_report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
    FfiTypeIr::Result { ref ok, ref error }
      if matches!(ok.as_ref(), FfiTypeIr::UInt16) && matches!(error.as_ref(), FfiTypeIr::Float64)
  ));

  let number_report = export_component_snapshot(
    &snapshot(vec![(
      "roundtrip",
      component_function_entry(
        "defwasm-export roundtrip (number) number",
        vec![Arc::new(CalcitTypeAnnotation::Number)],
        Arc::new(CalcitTypeAnnotation::Number),
      ),
    )]),
    None,
  )
  .expect("export Number contract");
  let float64_report = export_component_snapshot(
    &snapshot(vec![(
      "roundtrip",
      component_function_entry(
        "defwasm-export roundtrip (number) number",
        vec![Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64))],
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64)),
      ),
    )]),
    None,
  )
  .expect("export Float64 contract");
  assert_ne!(number_report.revision, float64_report.revision);
}

#[test]
fn component_contract_reuses_reachable_types_and_rejects_generic_nominals() {
  let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
  let generic_box = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("test.ffi/Box"),
    Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
  ));
  let report = export_component_snapshot(
    &snapshot(vec![
      ("Person", data_entry("defstruct Person (:name 'String)")),
      ("Box", data_entry("defstruct Box (T) (:value T)")),
      (
        "person-name",
        component_function_entry(
          "defwasm-export person-name (person) (.name person)",
          vec![person],
          Arc::new(CalcitTypeAnnotation::String),
        ),
      ),
      (
        "boxed-name",
        component_function_entry(
          "defwasm-export boxed-name (box) (.value box)",
          vec![generic_box],
          Arc::new(CalcitTypeAnnotation::String),
        ),
      ),
    ]),
    None,
  )
  .expect("export composite component contract");

  assert_eq!(report.summary.supported, 1);
  assert_eq!(report.summary.unsupported, 1);
  assert!(matches!(
    report.interface.declarations.as_slice(),
    [FfiTypeDeclarationIr::Struct { id, .. }] if id == "test.ffi/Person"
  ));
  assert!(
    report
      .diagnostics
      .iter()
      .any(|item| item.code == "E_COMPONENT_IR_CONTRACT" && item.phase == "component-interface-ir")
  );
}

#[test]
fn component_contract_rewrites_diagnostic_versions_in_messages_and_suggestions() {
  let missing_argument = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Box"), Arc::new(vec![])));
  let report = export_component_snapshot(
    &snapshot(vec![
      ("Box", data_entry("defstruct Box (T) (:value T)")),
      (
        "read-box",
        component_function_entry(
          "defwasm-export read-box (box) box",
          vec![missing_argument],
          Arc::new(CalcitTypeAnnotation::String),
        ),
      ),
    ]),
    None,
  )
  .expect("export rejected Component contract");

  let diagnostic = report
    .diagnostics
    .iter()
    .find(|item| item.code == "E_FFI_IR_UNSUPPORTED_TYPE")
    .expect("type argument arity diagnostic");
  assert_eq!(diagnostic.phase, "component-interface-ir");
  assert!(diagnostic.suggestion.contains("Component Interface IR v4"));
  assert!(!diagnostic.suggestion.contains("FFI Interface IR v3"));
  assert!(!diagnostic.suggestion.contains("Component Component"));
}

#[test]
fn bundled_component_schema_matches_interface_version() {
  let schema: serde_json::Value = serde_json::from_str(COMPONENT_INTERFACE_IR_SCHEMA).expect("parse component schema");
  assert_eq!(schema["$id"], COMPONENT_INTERFACE_IR_SCHEMA_ID);
  assert_eq!(schema["properties"]["version"]["const"], COMPONENT_INTERFACE_IR_VERSION);
}

#[test]
fn bundled_component_schema_scopes_streams_to_async_export_parameters() {
  let schema: serde_json::Value = serde_json::from_str(COMPONENT_INTERFACE_IR_SCHEMA).expect("parse component schema");
  let signature_branch = &schema["$defs"]["definition"]["allOf"][0];

  assert_eq!(signature_branch["if"]["properties"]["direction"]["const"], "export");
  assert_eq!(signature_branch["if"]["properties"]["invocation"]["const"], "async");
  assert_eq!(
    signature_branch["then"]["properties"]["signature"]["oneOf"][1]["$ref"],
    "#/$defs/asyncExportFunctionSignature"
  );
  assert_eq!(
    signature_branch["else"]["properties"]["signature"]["oneOf"][1]["$ref"],
    "ffi-interface-ir-v3.schema.json#/$defs/functionSignature"
  );
  assert_eq!(
    schema["$defs"]["asyncExportFunctionSignature"]["properties"]["result"]["$ref"],
    "ffi-interface-ir-v3.schema.json#/$defs/type"
  );
  assert_eq!(
    schema["$defs"]["asyncExportFunctionSignature"]["properties"]["parameters"]["items"]["$ref"],
    "#/$defs/parameter"
  );
}

#[test]
fn component_contract_rejects_duplicate_symbols_and_non_fixed_arity() {
  let report = export_component_snapshot(
    &snapshot(vec![
      (
        "host-one",
        component_function_entry(
          "defwasm-import host-one (value) |host |same",
          vec![Arc::new(CalcitTypeAnnotation::Number)],
          Arc::new(CalcitTypeAnnotation::Number),
        ),
      ),
      (
        "host-two",
        component_function_entry(
          "defwasm-import host-two (value) |host |same",
          vec![Arc::new(CalcitTypeAnnotation::Number)],
          Arc::new(CalcitTypeAnnotation::Number),
        ),
      ),
      (
        "optional",
        component_function_entry(
          "defwasm-export optional (value ? fallback) value",
          vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)],
          Arc::new(CalcitTypeAnnotation::Number),
        ),
      ),
    ]),
    None,
  )
  .expect("export rejected component boundaries");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 3);
  assert_eq!(
    report
      .diagnostics
      .iter()
      .filter(|item| item.code == "E_COMPONENT_IR_CONTRACT")
      .count(),
    3
  );
  assert_eq!(
    report
      .diagnostics
      .iter()
      .filter(|item| item.code == "E_COMPONENT_IR_CONTRACT" && item.message.contains("Duplicate "))
      .count(),
    2
  );
  assert!(
    report
      .diagnostics
      .iter()
      .any(|item| item.code == "E_COMPONENT_IR_CONTRACT" && item.message.contains("Optional and rest parameters"))
  );
}

#[test]
fn component_ir_v4_still_rejects_named_union_and_native_ffi_resource() {
  let value = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Value"), Arc::new(vec![])));
  let report = export_component_snapshot(
    &snapshot(vec![
      ("Value", data_entry("defunion Value String Number")),
      (
        "read-value",
        component_function_entry(
          "defwasm-export read-value (v) |ok",
          vec![value],
          Arc::new(CalcitTypeAnnotation::String),
        ),
      ),
      (
        "take-resource",
        component_function_entry(
          "defwasm-export take-resource (r) |ok",
          vec![Arc::new(CalcitTypeAnnotation::FfiResource)],
          Arc::new(CalcitTypeAnnotation::String),
        ),
      ),
    ]),
    None,
  )
  .expect("inventory component union and resource rejections");

  assert_eq!(report.summary.supported, 0);
  assert_eq!(report.summary.unsupported, 2);
  for def in &report.interface.definitions {
    assert_eq!(def.diagnostic_codes, vec!["E_FFI_IR_UNSUPPORTED_TYPE"]);
  }
}

#[test]
fn component_boundary_preserves_declaration_order_while_native_stays_alphabetical() {
  let datetime_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Datetime"), Arc::new(vec![])));
  let status_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Status"), Arc::new(vec![])));
  let snap = snapshot(vec![
    ("Datetime", data_entry("defstruct Datetime (:seconds UInt64) (:nanoseconds UInt32)")),
    ("Status", data_entry("defenum Status (:zebra String) (:alpha UInt32) (:middle)")),
    (
      "echo-pair",
      component_function_entry(
        "defwasm-export echo-pair (dt status) dt",
        vec![datetime_ref.clone(), status_ref.clone()],
        datetime_ref,
      ),
    ),
    (
      "native-pair",
      function_entry(
        vec![
          Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Datetime"), Arc::new(vec![]))),
          status_ref,
        ],
        Arc::new(CalcitTypeAnnotation::Unit),
        native_metadata("native_pair"),
      ),
    ),
  ]);

  let component_report = export_component_snapshot(&snap, None).expect("component boundary export");
  let component_dt_fields: Vec<&str> = component_report
    .interface
    .declarations
    .iter()
    .find_map(|decl| match decl {
      FfiTypeDeclarationIr::Struct { id, fields, .. } if id == "test.ffi/Datetime" => {
        Some(fields.iter().map(|f| f.name.as_str()).collect())
      }
      _ => None,
    })
    .expect("Datetime in component IR");
  assert_eq!(component_dt_fields, vec!["seconds", "nanoseconds"]);

  let component_status_variants: Vec<&str> = component_report
    .interface
    .declarations
    .iter()
    .find_map(|decl| match decl {
      FfiTypeDeclarationIr::Enum { id, variants, .. } if id == "test.ffi/Status" => {
        Some(variants.iter().map(|v| v.name.as_str()).collect())
      }
      _ => None,
    })
    .expect("Status in component IR");
  assert_eq!(component_status_variants, vec!["zebra", "alpha", "middle"]);

  let native_report = export_snapshot(&snap, None).expect("native boundary export");
  let native_dt_fields: Vec<&str> = native_report
    .interface
    .declarations
    .iter()
    .find_map(|decl| match decl {
      FfiTypeDeclarationIr::Struct { id, fields, .. } if id == "test.ffi/Datetime" => {
        Some(fields.iter().map(|f| f.name.as_str()).collect())
      }
      _ => None,
    })
    .expect("Datetime in native IR");
  assert_eq!(native_dt_fields, vec!["nanoseconds", "seconds"]);

  let native_status_variants: Vec<&str> = native_report
    .interface
    .declarations
    .iter()
    .find_map(|decl| match decl {
      FfiTypeDeclarationIr::Enum { id, variants, .. } if id == "test.ffi/Status" => {
        Some(variants.iter().map(|v| v.name.as_str()).collect())
      }
      _ => None,
    })
    .expect("Status in native IR");
  assert_eq!(native_status_variants, vec!["alpha", "middle", "zebra"]);

  let fallback_struct = Arc::new(CalcitStructDef {
    name: cirru_edn::EdnTag::new("FallbackStruct"),
    definition_ref: Some(Arc::from("test.ffi/FallbackStruct")),
    fields: Arc::new(vec![cirru_edn::EdnTag::new("alpha"), cirru_edn::EdnTag::new("zebra")]),
    declaration_fields: None,
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
    ]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  });
  let fallback_enum_proto = crate::calcit::CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      name: cirru_edn::EdnTag::new("FallbackEnum"),
      definition_ref: Some(Arc::from("test.ffi/FallbackEnum")),
      fields: Arc::new(vec![
        cirru_edn::EdnTag::new("alpha"),
        cirru_edn::EdnTag::new("middle"),
        cirru_edn::EdnTag::new("zebra"),
      ]),
      declaration_fields: None,
      field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 3]),
      field_defaults: Default::default(),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![
      Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
        CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32).to_calcit(),
      ]))),
      Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![]))),
      Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
        CalcitTypeAnnotation::String.to_calcit(),
      ]))),
    ],
  );
  let fallback_enum = Arc::new(CalcitEnumDef::from_struct(fallback_enum_proto).expect("valid fallback enum"));
  let empty_decls = LocalTypeDeclarations::default();
  let mut required = BTreeSet::new();
  let fallback_struct_ir = convert_declaration(
    &LocalTypeDeclaration::Struct {
      id: "test.ffi/FallbackStruct".to_owned(),
      source_id: "test.ffi/FallbackStruct".to_owned(),
      namespace: "test.ffi".to_owned(),
      nominal: (*fallback_struct).clone(),
    },
    "test.ffi/use-fallback",
    &empty_decls,
    &mut required,
    false,
    true,
  )
  .expect("fallback struct IR");
  let FfiTypeDeclarationIr::Struct { fields, .. } = fallback_struct_ir else {
    panic!("expected Struct IR");
  };
  assert_eq!(fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["alpha", "zebra"]);

  let fallback_enum_ir = convert_declaration(
    &LocalTypeDeclaration::Enum {
      id: "test.ffi/FallbackEnum".to_owned(),
      source_id: "test.ffi/FallbackEnum".to_owned(),
      namespace: "test.ffi".to_owned(),
      nominal: (*fallback_enum).clone(),
    },
    "test.ffi/use-fallback",
    &empty_decls,
    &mut required,
    false,
    true,
  )
  .expect("fallback enum IR");
  let FfiTypeDeclarationIr::Enum { variants, .. } = fallback_enum_ir else {
    panic!("expected Enum IR");
  };
  assert_eq!(
    variants.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
    vec!["alpha", "middle", "zebra"]
  );
}

#[test]
fn declaration_order_metadata_does_not_affect_struct_or_enum_equality_or_hash() {
  use std::cmp::Ordering;
  use std::collections::hash_map::DefaultHasher;
  use std::hash::{Hash, Hasher};

  let make_struct = |decl: Option<Vec<&str>>| CalcitStructDef {
    name: cirru_edn::EdnTag::new("Datetime"),
    definition_ref: Some(Arc::from("test.ffi/Datetime")),
    fields: Arc::new(vec![cirru_edn::EdnTag::new("nanoseconds"), cirru_edn::EdnTag::new("seconds")]),
    declaration_fields: decl.map(|names| Arc::new(names.into_iter().map(cirru_edn::EdnTag::new).collect())),
    field_types: Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
      Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
    ]),
    field_defaults: Default::default(),
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    impls: vec![],
  };
  let s_decl = make_struct(Some(vec!["seconds", "nanoseconds"]));
  let s_alpha = make_struct(Some(vec!["nanoseconds", "seconds"]));
  let s_none = make_struct(None);

  assert_eq!(s_decl, s_alpha);
  assert_eq!(s_decl, s_none);

  let cs_decl = Calcit::StructDef(Arc::new(s_decl.clone()));
  let cs_alpha = Calcit::StructDef(Arc::new(s_alpha.clone()));
  let cs_none = Calcit::StructDef(Arc::new(s_none.clone()));
  assert_eq!(cs_decl, cs_alpha);
  assert_eq!(cs_decl, cs_none);
  assert_eq!(cs_decl.cmp(&cs_alpha), Ordering::Equal);
  assert_eq!(cs_decl.cmp(&cs_none), Ordering::Equal);

  let hash_struct = |s: &CalcitStructDef| {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
  };
  assert_eq!(hash_struct(&s_decl), hash_struct(&s_alpha));
  assert_eq!(hash_struct(&s_decl), hash_struct(&s_none));

  let make_enum = |decl: Option<Vec<&str>>| {
    let proto = crate::calcit::CalcitStructValue::from_values(
      Arc::new(CalcitStructDef {
        name: cirru_edn::EdnTag::new("Status"),
        definition_ref: Some(Arc::from("test.ffi/Status")),
        fields: Arc::new(vec![
          cirru_edn::EdnTag::new("alpha"),
          cirru_edn::EdnTag::new("middle"),
          cirru_edn::EdnTag::new("zebra"),
        ]),
        declaration_fields: decl.map(|names| Arc::new(names.into_iter().map(cirru_edn::EdnTag::new).collect())),
        field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 3]),
        field_defaults: Default::default(),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      vec![
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
          CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32).to_calcit(),
        ]))),
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![]))),
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
          CalcitTypeAnnotation::String.to_calcit(),
        ]))),
      ],
    );
    CalcitEnumDef::from_struct(proto).expect("valid Status enum")
  };
  let e_decl = make_enum(Some(vec!["zebra", "alpha", "middle"]));
  let e_alpha = make_enum(Some(vec!["alpha", "middle", "zebra"]));
  let e_none = make_enum(None);
  assert_eq!(e_decl, e_alpha);
  assert_eq!(e_decl, e_none);

  let c_decl = Calcit::EnumDef(Arc::new(e_decl));
  let c_alpha = Calcit::EnumDef(Arc::new(e_alpha));
  let c_none = Calcit::EnumDef(Arc::new(e_none));
  assert_eq!(c_decl, c_alpha);
  assert_eq!(c_decl, c_none);
  assert_eq!(c_decl.cmp(&c_alpha), Ordering::Equal);
  assert_eq!(c_decl.cmp(&c_none), Ordering::Equal);

  let hash_calcit = |c: &Calcit| {
    let mut h = DefaultHasher::new();
    c.hash(&mut h);
    h.finish()
  };
  assert_eq!(hash_calcit(&c_decl), hash_calcit(&c_alpha));
  assert_eq!(hash_calcit(&c_decl), hash_calcit(&c_none));
}
