use std::collections::{BTreeMap, BTreeSet};

use crate::cli_args::WeakTypesCommand;
use crate::cli_handlers::fix::schema_synthesis::{SchemaEvidenceCandidate, collect_schema_evidence_candidates};
use calcit_core::calcit::{CalcitTypeAnnotation, MacroExpansionType, MacroSyntaxType, resolve_type_slot};
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::entry_analysis::schema_has_feature;
use super::weak_scan::{
  QuoteContext, WeakScanState, WeakTypeContext, code_declares_embedded_type_schema, is_raw_adapter_namespace, js_ffi_host_reach,
  nil_return_intent, scan_cirru_weak_types,
};
use super::{
  AnalysisScope, DispatchCandidate, MapShapeCandidate, MapShapeFieldCandidate, StructuralCandidates, WeakTypeIntent, WeakTypeKind,
  WeakTypeOccurrence, WeakTypeRow, format_cirru_path, parse_weak_type_intents, parse_weak_type_kinds, visit_scoped_definitions,
};

pub(super) fn weak_type_detail(kind: WeakTypeKind, detail: &str) -> String {
  format!("{}:{}", kind.as_str(), detail)
}

fn extend_schema_dynamic_detail(detail: &str, segment: &str) -> String {
  format!("{detail}:{segment}")
}

pub(super) fn push_weak_type_occurrence(
  occurrences: &mut Vec<WeakTypeOccurrence>,
  kind: WeakTypeKind,
  detail: impl Into<String>,
  path: impl Into<String>,
) {
  occurrences.push(WeakTypeOccurrence {
    kind,
    intent: WeakTypeIntent::Unresolved,
    detail: detail.into(),
    path: path.into(),
    unsafe_evidence: None,
  });
}

fn apply_fn_open_reason(occurrences: &mut [WeakTypeOccurrence], reason: Option<calcit_core::calcit::FnOpenReason>) {
  let Some(reason) = reason else {
    return;
  };
  for occurrence in occurrences {
    if matches!(occurrence.kind, WeakTypeKind::SchemaDynamic | WeakTypeKind::SchemaOpen)
      && occurrence.intent == WeakTypeIntent::Unresolved
    {
      occurrence.intent = WeakTypeIntent::IntentionalOpen;
      if occurrence.kind == WeakTypeKind::SchemaOpen {
        occurrence.detail = format!("{}:open={}", occurrence.detail, reason.as_str());
      }
    }
  }
}

fn scan_intentional_macro_expr(annotation: &CalcitTypeAnnotation, path: &str, detail: &str, occurrences: &mut Vec<WeakTypeOccurrence>) {
  let start = occurrences.len();
  scan_schema_dynamic_annotation(annotation, path, detail, occurrences);
  for occurrence in &mut occurrences[start..] {
    if occurrence.kind == WeakTypeKind::SchemaDynamic && occurrence.intent == WeakTypeIntent::Unresolved {
      occurrence.intent = WeakTypeIntent::IntentionalMacroSyntax;
    }
  }
}

pub(super) fn scan_schema_dynamic_annotation(
  annotation: &CalcitTypeAnnotation,
  path: &str,
  detail: &str,
  occurrences: &mut Vec<WeakTypeOccurrence>,
) {
  match annotation {
    CalcitTypeAnnotation::Dynamic => {
      push_weak_type_occurrence(
        occurrences,
        WeakTypeKind::SchemaDynamic,
        weak_type_detail(WeakTypeKind::SchemaDynamic, detail),
        path.to_owned(),
      );
    }
    CalcitTypeAnnotation::TypeSlot(name) => match resolve_type_slot(name) {
      Some(resolved) => {
        let start = occurrences.len();
        scan_schema_dynamic_annotation(&resolved, path, detail, occurrences);
        for occurrence in &mut occurrences[start..] {
          if occurrence.intent == WeakTypeIntent::Unresolved && occurrence.kind != WeakTypeKind::UnresolvedTypeSlot {
            occurrence.intent = WeakTypeIntent::IntentionalTypeSlotDynamic;
          }
        }
      }
      None => push_weak_type_occurrence(
        occurrences,
        WeakTypeKind::UnresolvedTypeSlot,
        weak_type_detail(WeakTypeKind::UnresolvedTypeSlot, &format!("{detail}:{name}")),
        path.to_owned(),
      ),
    },
    CalcitTypeAnnotation::Ref(inner, open_reason) => {
      let nested_detail = extend_schema_dynamic_detail(detail, "ref-item");
      let occurrence_start = occurrences.len();
      scan_schema_dynamic_annotation(inner, &format!("{path}.item"), &nested_detail, occurrences);
      apply_fn_open_reason(&mut occurrences[occurrence_start..], open_reason.0);
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => {
      let segment = match annotation {
        CalcitTypeAnnotation::List(_) => "list-item",
        CalcitTypeAnnotation::Set(_) => "set-item",
        CalcitTypeAnnotation::Variadic(_) => "variadic-item",
        CalcitTypeAnnotation::Nullable(_) => "js-nullish-item",
        CalcitTypeAnnotation::JsPromise(_) => "js-promise-item",
        _ => unreachable!("composite item annotation should be covered by the match arm"),
      };
      let nested_detail = extend_schema_dynamic_detail(detail, segment);
      let occurrence_start = occurrences.len();
      scan_schema_dynamic_annotation(inner, &format!("{path}.item"), &nested_detail, occurrences);
      if matches!(annotation, CalcitTypeAnnotation::Nullable(_) | CalcitTypeAnnotation::JsPromise(_)) {
        for occurrence in &mut occurrences[occurrence_start..] {
          if occurrence.kind == WeakTypeKind::SchemaDynamic && occurrence.intent == WeakTypeIntent::Unresolved {
            occurrence.intent = WeakTypeIntent::IntentionalJsFfi;
          }
        }
      }
    }
    CalcitTypeAnnotation::Map(key, value) => {
      let key_detail = extend_schema_dynamic_detail(detail, "map-key");
      let value_detail = extend_schema_dynamic_detail(detail, "map-value");
      scan_schema_dynamic_annotation(key, &format!("{path}.key"), &key_detail, occurrences);
      scan_schema_dynamic_annotation(value, &format!("{path}.value"), &value_detail, occurrences);
    }
    CalcitTypeAnnotation::Fn(fn_annot) => {
      let occurrence_start = occurrences.len();
      for (idx, arg) in fn_annot.arg_types.iter().enumerate() {
        let arg_detail = extend_schema_dynamic_detail(detail, "fn-arg");
        scan_schema_dynamic_annotation(arg, &format!("{path}.args.{idx}"), &arg_detail, occurrences);
      }
      let return_detail = extend_schema_dynamic_detail(detail, "fn-return");
      scan_schema_dynamic_annotation(&fn_annot.return_type, &format!("{path}.return"), &return_detail, occurrences);
      if let Some(rest) = &fn_annot.rest_type {
        let rest_detail = extend_schema_dynamic_detail(detail, "fn-rest");
        scan_schema_dynamic_annotation(rest, &format!("{path}.rest"), &rest_detail, occurrences);
      }
      // A stated `(:open …)` reason covers every open position below it.
      apply_fn_open_reason(&mut occurrences[occurrence_start..], fn_annot.open_reason.0);
    }
    CalcitTypeAnnotation::Macro(signature) => {
      for (idx, contract) in signature.required_inputs.iter().chain(signature.optional_inputs.iter()).enumerate() {
        if let MacroSyntaxType::Expr(semantic) = contract {
          scan_intentional_macro_expr(semantic, &format!("{path}.inputs.{idx}.expr"), detail, occurrences);
        }
      }
      if let Some(MacroSyntaxType::Expr(semantic)) = &signature.rest_input {
        scan_intentional_macro_expr(semantic, &format!("{path}.rest.expr"), detail, occurrences);
      }
      match &signature.expansion {
        MacroExpansionType::Expr(semantic) => {
          scan_intentional_macro_expr(semantic, &format!("{path}.expansion"), detail, occurrences);
        }
        MacroExpansionType::Definition(semantic) => {
          scan_schema_dynamic_annotation(semantic, &format!("{path}.expansion"), detail, occurrences);
        }
        MacroExpansionType::Dynamic => {
          scan_schema_dynamic_annotation(&CalcitTypeAnnotation::Dynamic, &format!("{path}.expansion"), detail, occurrences)
        }
        MacroExpansionType::Declarations => {}
      }
    }
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      for (idx, arg) in args.iter().enumerate() {
        let type_arg_detail = extend_schema_dynamic_detail(detail, "type-arg");
        scan_schema_dynamic_annotation(arg, &format!("{path}.type-arg.{idx}"), &type_arg_detail, occurrences);
      }
    }
    CalcitTypeAnnotation::Tuple(items) => {
      for (idx, item) in items.iter().enumerate() {
        let item_detail = extend_schema_dynamic_detail(detail, "item");
        scan_schema_dynamic_annotation(item, &format!("{path}.item.{idx}"), &item_detail, occurrences);
      }
    }
    _ if annotation.open_family_name().is_some() => {
      let family = annotation.open_family_name().expect("open_family_name matched Some");
      push_weak_type_occurrence(
        occurrences,
        WeakTypeKind::SchemaOpen,
        weak_type_detail(WeakTypeKind::SchemaOpen, &format!("{family}:{detail}")),
        path.to_owned(),
      );
    }
    _ => {}
  }
}

fn is_dynamic_type_leaf(text: &str) -> bool {
  matches!(text, "Dynamic" | "'Dynamic" | ":dynamic")
}

pub(super) fn collect_dynamic_leaves(node: &Cirru, path: &mut Vec<usize>, found: &mut Vec<Vec<usize>>) {
  match node {
    Cirru::Leaf(text) if is_dynamic_type_leaf(text) => found.push(path.clone()),
    Cirru::Leaf(_) => {}
    Cirru::List(items) => {
      for (idx, item) in items.iter().enumerate() {
        path.push(idx);
        collect_dynamic_leaves(item, path, found);
        path.pop();
      }
    }
  }
}

/// `Dynamic` written in the member types of a `defstruct`, `defenum`,
/// `defunion` (#2553), or `deftype` alias. Generic parameter lists such as
/// `([] T)` and leading clause pairs such as `(:generics T)` are skipped.
fn scan_data_declaration_dynamic(code: &Cirru, occurrences: &mut Vec<WeakTypeOccurrence>) {
  let Cirru::List(items) = code else {
    return;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return;
  };
  let head = head.as_ref();
  if !matches!(head, "defstruct" | "defenum" | "defunion" | "deftype") {
    return;
  }
  let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
  let body_start = 2 + clauses;
  for (idx, item) in items.iter().enumerate().skip(body_start) {
    let mut found = vec![];
    let label = match (head, item) {
      ("defunion", _) => {
        let mut path = vec![idx];
        collect_dynamic_leaves(item, &mut path, &mut found);
        format!("union-member:{}", idx - body_start)
      }
      ("deftype", _) => {
        let mut path = vec![idx];
        collect_dynamic_leaves(item, &mut path, &mut found);
        format!("type-alias:{}", idx - body_start)
      }
      (_, Cirru::List(parts)) => {
        let Some(Cirru::Leaf(name)) = parts.first() else {
          continue;
        };
        if !name.starts_with(':') {
          continue;
        }
        for (part_idx, part) in parts.iter().enumerate().skip(1) {
          let mut path = vec![idx, part_idx];
          collect_dynamic_leaves(part, &mut path, &mut found);
        }
        let member = name.trim_start_matches(':');
        if head == "defstruct" {
          format!("struct-field:{member}")
        } else {
          format!("enum-payload:{member}")
        }
      }
      _ => continue,
    };
    for path in found {
      push_weak_type_occurrence(
        occurrences,
        WeakTypeKind::DataDynamic,
        weak_type_detail(WeakTypeKind::DataDynamic, &label),
        format_cirru_path("code", &path),
      );
    }
  }
}

pub(super) fn weak_type_suggestion(occurrence: &WeakTypeOccurrence) -> &'static str {
  if occurrence.kind == WeakTypeKind::DataDynamic {
    return "Give this field, payload or union member a concrete type; use a type parameter on the declaration when the content varies by use, or a union when it takes a few known shapes. Keep `Dynamic` only for data that is checked at a documented decode boundary.";
  }
  if occurrence.kind == WeakTypeKind::UnsafeCoerce {
    if occurrence.unsafe_evidence.as_ref().is_some_and(|evidence| !evidence.js_ffi_feature) {
      return "Declare `:features $ #{} :js-ffi` on this adapter first, then keep the assertion narrow, validate or normalize untrusted runtime data before application code consumes it, and add positive and negative runtime-contract tests.";
    }
    return "Keep this assertion at a small trusted boundary, validate or normalize untrusted runtime data into Option, Result, a struct, or an enum before it reaches application code, and add positive and negative runtime-contract tests.";
  }
  if occurrence.intent == WeakTypeIntent::IntentionalJsFfi {
    if occurrence.kind == WeakTypeKind::CodeNil {
      return "This nil is kept at a reviewed JS FFI JsNullish boundary; keep it isolated at the host boundary and convert incoming values with `js-nullish->option` or `js-present?` before typed code consumes them.";
    }
    return "Keep the dynamic value isolated at the declared FFI boundary (JS or native) and validate or convert it before typed code consumes it.";
  }
  if occurrence.intent == WeakTypeIntent::JsFfiNonHost {
    return "This position is inside a `:js-ffi` function but does not reach a host operation. Give it a concrete Calcit type, or a named external-object type if it is passed to another adapter.";
  }
  if occurrence.intent == WeakTypeIntent::IntentionalMacroSyntax {
    return "This Dynamic is an explicit open expression boundary inside a strict MacroSignature. Narrow the Expr semantic type when the macro contract guarantees more, but do not replace the phase-aware signature with whole-Dynamic.";
  }
  if occurrence.intent == WeakTypeIntent::IntentionalDecode {
    return "This Dynamic is the input of a reviewed `:decode-boundary` function. Keep the function small: check the value and return a concrete type, and cover rejected inputs with tests.";
  }
  if occurrence.intent == WeakTypeIntent::IntentionalOpen {
    if occurrence.kind == WeakTypeKind::SchemaOpen {
      return "This open family type (`AnyFn` / `AnyStruct`) sits in a signature that states why it stays open with `(:open …)`. Keep the reason accurate; replace it with a concrete type, `:generics` type parameter, or trait `:where` bound once callers need more than the open contract.";
    }
    return "This Dynamic sits in a signature that states why it stays open with `(:open …)`. Keep the reason accurate; replace it with a concrete type or type parameter once callers need more than the open contract.";
  }
  if occurrence.intent == WeakTypeIntent::IntentionalTypeSlotDynamic {
    return "This slot intentionally resolves to Dynamic for the selected entry. Keep that boundary documented and narrow or validate the value before typed code relies on it.";
  }

  if occurrence.kind == WeakTypeKind::CodeNil {
    return match occurrence.intent {
      WeakTypeIntent::DeclaredUnit if occurrence.detail.contains("nil-macro") => {
        "The legacy `;nil` form returns Nil, not Unit. Replace it with `&unit`, or end the body with an effect that already returns Unit."
      }
      WeakTypeIntent::DeclaredUnit => {
        "The declared return is Unit, so replace this nil with `&unit`, or end the body with an effect that already returns Unit."
      }
      _ => {
        "Declare Unit for a no-value result and remove explicit nil/`;nil` when possible; use Option/Result for application absence or failure, or mark a reviewed JS host null argument with `(assert-type nil (JsNullish T))`."
      }
    };
  }
  if occurrence.kind == WeakTypeKind::UnresolvedTypeSlot {
    return "Bind this slot in the selected entry with `calcit config set-type-slot <slot> <namespace/definition>`; a `Dynamic` binding does not count as bound.";
  }
  if occurrence.kind == WeakTypeKind::SchemaOpen {
    return "Replace `AnyFn` / `AnyStruct` with a concrete type, a `:generics` type parameter, or a trait `:where` bound; if this signature is intentionally open, document why with `(:open :reflect)`, `(:open :decode)`, or `(:open :host)`.";
  }
  if occurrence.kind == WeakTypeKind::CodeDynamic {
    return "Replace this `Dynamic` with a concrete type; use a declared type variable when input and output types are related, or a trait plus `:where` when only a capability is required. Keep `Dynamic` only at a documented boundary.";
  }
  if occurrence.detail.contains("ref-item") {
    return "Replace a bare `Ref` with `quote $ Ref T`; use a declared type variable for a polymorphic ref, or a named enum for intentionally heterogeneous state.";
  }
  if occurrence.detail.contains("list-item") {
    return "Replace a bare `List` with `quote $ List T`; use a declared type variable for a homogeneous polymorphic list, or a named enum for heterogeneous items.";
  }
  if occurrence.detail.contains("set-item") {
    return "Replace a bare `Set` with `quote $ Set T` and choose a concrete type or a declared type variable.";
  }
  if occurrence.detail.contains("map-key") || occurrence.detail.contains("map-value") {
    return "Use `quote $ Map K V` and replace each unresolved slot with a concrete type or a declared type variable.";
  }
  "Replace `Dynamic` with a concrete type, a declared type variable, or a trait-bounded variable; add `(:features :js-ffi)` to the `Fn` schema only for an intentional JS or native FFI boundary."
}

pub fn analyze_weak_types_entry(
  ns: &str,
  def_name: &str,
  entry: &snapshot::CodeEntry,
  selected: &BTreeSet<WeakTypeKind>,
) -> Option<WeakTypeRow> {
  let mut occurrences: Vec<WeakTypeOccurrence> = vec![];

  let selected_schema_annotations = selected.contains(&WeakTypeKind::SchemaDynamic)
    || selected.contains(&WeakTypeKind::SchemaOpen)
    || selected.contains(&WeakTypeKind::UnresolvedTypeSlot);
  if matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    if selected.contains(&WeakTypeKind::SchemaDynamic) && !code_declares_embedded_type_schema(&entry.code) {
      let intent = if ns == calcit_core::calcit::CORE_NS && entry.tags.iter().any(|tag| tag.ref_str() == "syntax") {
        WeakTypeIntent::IntentionalMacroSyntax
      } else {
        WeakTypeIntent::Unresolved
      };
      occurrences.push(WeakTypeOccurrence {
        kind: WeakTypeKind::SchemaDynamic,
        intent,
        detail: weak_type_detail(WeakTypeKind::SchemaDynamic, "root"),
        path: "schema".to_owned(),
        unsafe_evidence: None,
      });
    }
  } else if let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref() {
    if selected_schema_annotations {
      for (idx, arg) in fn_annot.arg_types.iter().enumerate() {
        scan_schema_dynamic_annotation(arg, &format!("schema.args.{idx}"), "arg", &mut occurrences);
      }
      scan_schema_dynamic_annotation(&fn_annot.return_type, "schema.return", "return", &mut occurrences);
      if let Some(rest) = &fn_annot.rest_type {
        scan_schema_dynamic_annotation(rest, "schema.rest", "rest", &mut occurrences);
      }
      // The root signature's `(:open …)` reason covers its positions too.
      apply_fn_open_reason(&mut occurrences, fn_annot.open_reason.0);
    }
  } else if selected_schema_annotations {
    let before = occurrences.len();
    scan_schema_dynamic_annotation(entry.schema.as_ref(), "schema", "root", &mut occurrences);

    if occurrences.len() == before
      && selected.contains(&WeakTypeKind::SchemaDynamic)
      && let Ok(schema_cirru) = snapshot::schema_edn_to_cirru(&entry.schema.to_type_edn())
    {
      let mut path = vec![];
      scan_cirru_weak_types(
        &schema_cirru,
        "schema",
        &mut path,
        None,
        WeakScanState::default(),
        selected,
        &mut occurrences,
      );
    }
  }

  let mut code_path = vec![];
  scan_cirru_weak_types(
    &entry.code,
    "code",
    &mut code_path,
    None,
    WeakScanState {
      nil_return_intent: Some(nil_return_intent(entry.schema.as_ref())),
      nil_from_js_nullish_assert: false,
      in_match_branch: false,
      quote_context: QuoteContext::default(),
      type_context: WeakTypeContext::Code,
    },
    selected,
    &mut occurrences,
  );

  if selected.contains(&WeakTypeKind::DataDynamic) {
    scan_data_declaration_dynamic(&entry.code, &mut occurrences);
  }

  occurrences.retain(|occurrence| selected.contains(&occurrence.kind));

  let has_js_ffi_feature = match entry.schema.as_ref() {
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    CalcitTypeAnnotation::Macro(signature) => signature.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    _ => false,
  };
  if has_js_ffi_feature {
    let reach = js_ffi_host_reach(&entry.code);
    for occurrence in &mut occurrences {
      if matches!(occurrence.kind, WeakTypeKind::SchemaDynamic | WeakTypeKind::CodeDynamic) {
        let reaches_host = occurrence.kind != WeakTypeKind::SchemaDynamic
          || reach.as_ref().is_none_or(|reach| reach.schema_path_reaches_host(&occurrence.path));
        occurrence.intent = if reaches_host {
          WeakTypeIntent::IntentionalJsFfi
        } else {
          WeakTypeIntent::JsFfiNonHost
        };
      }
    }
  }
  // A reviewed decode boundary keeps its Dynamic input and the open values its
  // body checks; they are reported apart from unresolved Dynamic.
  if schema_has_feature(entry.schema.as_ref(), calcit_core::calcit::DECODE_BOUNDARY_FEATURE) {
    for occurrence in &mut occurrences {
      let decode_position = match occurrence.kind {
        WeakTypeKind::SchemaDynamic => occurrence.path.starts_with("schema.args.") || occurrence.path.starts_with("schema.rest"),
        WeakTypeKind::CodeDynamic => true,
        _ => false,
      };
      if decode_position && occurrence.intent == WeakTypeIntent::Unresolved {
        occurrence.intent = WeakTypeIntent::IntentionalDecode;
      }
    }
  }
  for occurrence in &mut occurrences {
    if let Some(evidence) = &mut occurrence.unsafe_evidence {
      evidence.js_ffi_feature = has_js_ffi_feature;
      evidence.raw_adapter_namespace = is_raw_adapter_namespace(ns);
    }
  }

  if occurrences.is_empty() {
    None
  } else {
    Some(WeakTypeRow {
      ns: ns.to_owned(),
      def: def_name.to_owned(),
      occurrences,
    })
  }
}

pub(crate) fn filter_weak_type_rows(options: &WeakTypesCommand, rows: &mut Vec<WeakTypeRow>) -> Result<(), String> {
  let selected = options
    .only
    .as_deref()
    .map(parse_weak_type_kinds)
    .transpose()?
    .unwrap_or_else(WeakTypeKind::all);
  let selected_intents = options
    .intent
    .as_deref()
    .map(parse_weak_type_intents)
    .transpose()?
    .unwrap_or_else(WeakTypeIntent::all);
  for row in rows.iter_mut() {
    row
      .occurrences
      .retain(|occurrence| selected.contains(&occurrence.kind) && selected_intents.contains(&occurrence.intent));
  }
  rows.retain(|row| !row.occurrences.is_empty());
  rows.sort_by(|a, b| a.ns.cmp(&b.ns).then(a.def.cmp(&b.def)));
  Ok(())
}

pub fn collect_weak_type_rows(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<Vec<WeakTypeRow>, String> {
  let mut rows: Vec<WeakTypeRow> = vec![];

  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| {
      if let Some(row) = analyze_weak_types_entry(namespace, definition, entry, &WeakTypeKind::collected()) {
        rows.push(row);
      }
    },
  )?;
  filter_weak_type_rows(options, &mut rows)?;
  Ok(rows)
}

pub(crate) fn collect_schema_candidates(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
) -> Result<Vec<SchemaEvidenceCandidate>, String> {
  if !options.schema_evidence {
    return Ok(Vec::new());
  }
  let rows = collect_weak_type_rows(options, snapshot)?;
  let package_prefix = format!("{}.", snapshot.package);
  let mut targets = rows
    .iter()
    .filter(|row| options.deps || row.ns == snapshot.package || row.ns.starts_with(&package_prefix))
    .filter(|row| {
      row
        .occurrences
        .iter()
        .any(|occurrence| occurrence.kind == WeakTypeKind::SchemaDynamic)
    })
    .map(|row| (row.ns.clone(), row.def.clone()))
    .collect::<Vec<_>>();
  targets.sort();
  targets.dedup();

  let mut project_definitions = snapshot
    .files
    .iter()
    .filter(|(namespace, _)| options.deps || namespace.as_str() == snapshot.package || namespace.starts_with(&package_prefix))
    .filter(|(namespace, _)| !namespace.ends_with(".$meta"))
    .flat_map(|(namespace, file)| file.defs.keys().map(|definition| (namespace.clone(), definition.clone())))
    .collect::<Vec<_>>();
  project_definitions.sort();
  collect_schema_evidence_candidates(snapshot, &project_definitions, &targets)
}

fn syntactic_value_type(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(value) if value.as_ref() == "true" || value.as_ref() == "false" => "Bool".to_owned(),
    Cirru::Leaf(value) if value.starts_with('|') => "String".to_owned(),
    Cirru::Leaf(value) if value.starts_with(':') => "Tag".to_owned(),
    Cirru::Leaf(value) if value.parse::<f64>().is_ok() => "Number".to_owned(),
    Cirru::List(items) => match items.first() {
      Some(Cirru::Leaf(head)) if head.as_ref() == "[]" => "List".to_owned(),
      Some(Cirru::Leaf(head)) if head.as_ref() == "{}" || head.as_ref() == "&{}" => "Map".to_owned(),
      Some(Cirru::Leaf(head)) if head.as_ref() == "#{}" => "Set".to_owned(),
      Some(Cirru::Leaf(head)) if head.as_ref() == "::" => "TupleOrEnum".to_owned(),
      Some(Cirru::Leaf(head)) if head.as_ref() == "fn" => "Fn".to_owned(),
      _ => "Unknown".to_owned(),
    },
    Cirru::Leaf(_) => "Unknown".to_owned(),
  }
}

#[derive(Default)]
struct MapShapeAggregate {
  fields: BTreeMap<String, BTreeSet<String>>,
  paths: Vec<String>,
}

fn scan_structural_candidates(
  node: &Cirru,
  definition: &str,
  path: &mut Vec<usize>,
  map_shapes: &mut BTreeMap<Vec<String>, MapShapeAggregate>,
  dispatch: &mut Vec<DispatchCandidate>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    Cirru::List(_) => None,
  });
  if matches!(head, Some("quote" | "quasiquote")) {
    return;
  }
  if head == Some("{}") {
    let mut fields = BTreeMap::<String, String>::new();
    let mut valid = true;
    for pair in items.iter().skip(1) {
      let Cirru::List(pair_items) = pair else {
        valid = false;
        break;
      };
      let (Some(Cirru::Leaf(key)), Some(value)) = (pair_items.first(), pair_items.get(1)) else {
        valid = false;
        break;
      };
      if pair_items.len() != 2 || !key.starts_with(':') {
        valid = false;
        break;
      }
      fields.insert(key.to_string(), syntactic_value_type(value));
    }
    if valid && fields.len() >= 2 {
      let key = fields.keys().cloned().collect::<Vec<_>>();
      let aggregate = map_shapes.entry(key).or_default();
      for (field, observed) in fields {
        aggregate.fields.entry(field).or_default().insert(observed);
      }
      aggregate.paths.push(format!("{definition}:{}", format_cirru_path("code", path)));
    }
  }
  if head == Some("match") && items.len() >= 4 {
    let mut variants = Vec::new();
    for branch in items.iter().skip(2) {
      let Cirru::List(branch_items) = branch else {
        continue;
      };
      let pattern = match branch_items.first() {
        Some(Cirru::List(pattern)) => pattern,
        Some(Cirru::Leaf(tag)) if tag.starts_with(':') => branch_items,
        _ => continue,
      };
      if let Some(Cirru::Leaf(tag)) = pattern.first()
        && tag.starts_with(':')
      {
        variants.push(tag.to_string());
      }
    }
    variants.sort();
    variants.dedup();
    if variants.len() >= 2 {
      dispatch.push(DispatchCandidate {
        diagnostic_code: "I_SCHEMA_CANDIDATE_EVIDENCE",
        suggested_name: format!("{}-dispatch", definition.rsplit('/').next().unwrap_or(definition)),
        confidence: "usage-derived",
        variants,
        evidence_paths: vec![format!("{definition}:{}", format_cirru_path("code", path))],
        contract_status: "review-required",
      });
    }
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    scan_structural_candidates(child, definition, path, map_shapes, dispatch);
    path.pop();
  }
}

pub(crate) fn collect_structural_candidates(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
) -> Result<StructuralCandidates, String> {
  if !options.schema_evidence {
    return Ok(StructuralCandidates::default());
  }
  let mut shapes = BTreeMap::<Vec<String>, MapShapeAggregate>::new();
  let mut dispatch = Vec::new();
  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| {
      let id = format!("{namespace}/{definition}");
      if let Cirru::List(items) = &entry.code
        && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "quote")
        && let Some(body) = items.get(1)
      {
        scan_structural_candidates(body, &id, &mut vec![1], &mut shapes, &mut dispatch);
      } else {
        scan_structural_candidates(&entry.code, &id, &mut Vec::new(), &mut shapes, &mut dispatch);
      }
    },
  )?;
  let mut map_shapes = shapes
    .into_iter()
    .filter(|(_, aggregate)| aggregate.paths.len() >= 2)
    .map(|(field_names, mut aggregate)| {
      aggregate.paths.sort();
      aggregate.paths.dedup();
      let fields = field_names
        .into_iter()
        .map(|name| MapShapeFieldCandidate {
          observed_types: aggregate.fields.remove(&name).unwrap_or_default().into_iter().collect(),
          name,
        })
        .collect::<Vec<_>>();
      let has_conflict = fields.iter().any(|field| field.observed_types.len() > 1);
      let has_unknown = fields
        .iter()
        .any(|field| field.observed_types.iter().any(|observed| observed == "Unknown"));
      MapShapeCandidate {
        diagnostic_code: "I_SCHEMA_CANDIDATE_EVIDENCE",
        suggested_name: format!(
          "record-{}",
          fields
            .iter()
            .map(|field| field.name.trim_start_matches(':'))
            .collect::<Vec<_>>()
            .join("-")
        ),
        confidence: if has_conflict {
          "conflict"
        } else if has_unknown {
          "boundary-unknown"
        } else {
          "usage-derived"
        },
        fields,
        evidence_paths: aggregate.paths,
        contract_status: "review-required",
      }
    })
    .collect::<Vec<_>>();
  map_shapes.sort_by(|left, right| left.suggested_name.cmp(&right.suggested_name));
  dispatch.sort_by(|left, right| left.evidence_paths.cmp(&right.evidence_paths));
  Ok(StructuralCandidates { map_shapes, dispatch })
}
