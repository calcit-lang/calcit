mod component;
mod ffi;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::Edn;
use cirru_parser::Cirru;

use super::FfiExportReport;
use crate::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, DYNAMIC_TYPE, SchemaKind};
use crate::snapshot::{CodeEntry, FileInSnapShot, NsEntry, Snapshot};

pub(super) fn function_entry(args: Vec<Arc<CalcitTypeAnnotation>>, result: Arc<CalcitTypeAnnotation>, ffi: Edn) -> CodeEntry {
  CodeEntry {
    doc: "test binding".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: Cirru::List(vec![]),
    schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: args,
      return_type: result,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))),
    ffi: Some(ffi),
  }
}

pub(super) fn component_function_entry(
  source: &str,
  args: Vec<Arc<CalcitTypeAnnotation>>,
  result: Arc<CalcitTypeAnnotation>,
) -> CodeEntry {
  let mut entry = function_entry(args, result, Edn::Nil);
  entry.ffi = None;
  entry.code = cirru_parser::parse(source)
    .expect("parse component boundary fixture")
    .into_iter()
    .next()
    .expect("one component boundary fixture");
  entry
}

pub(super) fn async_component_function_entry(
  source: &str,
  args: Vec<Arc<CalcitTypeAnnotation>>,
  result: Arc<CalcitTypeAnnotation>,
) -> CodeEntry {
  let mut entry = component_function_entry(source, args, result);
  let CalcitTypeAnnotation::Fn(signature) = entry.schema.as_ref() else {
    unreachable!("component function fixture must carry a function schema")
  };
  entry.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
  entry
}

pub(super) fn data_entry(code: &str) -> CodeEntry {
  let parsed = cirru_parser::parse(code).expect("parse data declaration fixture");
  CodeEntry {
    doc: "test declaration".to_owned(),
    examples: vec![],
    tests: vec![],
    tags: HashSet::new(),
    code: parsed.into_iter().next().expect("one data declaration fixture"),
    schema: DYNAMIC_TYPE.clone(),
    ffi: None,
  }
}

pub(super) fn readable_byte_stream_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/ReadableByteStream"),
    Arc::new(vec![]),
  ))
}

pub(super) fn snapshot(definitions: Vec<(&str, CodeEntry)>) -> Snapshot {
  Snapshot {
    package: "test-package".to_owned(),
    about: None,
    version: "0.1.0".to_owned(),
    targets: Vec::new(),
    entries: HashMap::new(),
    verification: crate::snapshot::VerificationConfig::default(),
    files: HashMap::from([(
      "test.ffi".to_owned(),
      FileInSnapShot {
        ns: NsEntry {
          doc: String::new(),
          code: Cirru::List(vec![]),
        },
        defs: definitions.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect(),
      },
    )]),
    active_entry: "default".to_owned(),
  }
}

pub(super) fn native_metadata(symbol: &str) -> Edn {
  Edn::map_from_iter([
    (Edn::tag("backend"), Edn::tag("native")),
    (Edn::tag("invoke"), Edn::tag("sync")),
    (Edn::tag("kind"), Edn::tag("dylib-method")),
    (Edn::tag("symbol"), Edn::str(symbol)),
    (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
  ])
}

pub(super) fn diagnostic_codes(report: &FfiExportReport) -> HashSet<&str> {
  report.diagnostics.iter().map(|diagnostic| diagnostic.code.as_str()).collect()
}
