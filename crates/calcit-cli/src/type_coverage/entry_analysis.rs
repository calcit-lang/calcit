use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::cli_args::CheckTypesCommand;
use calcit_core::calcit::{
  CalcitProc, CalcitSyntax, CalcitTypeAnnotation, MacroExpansionType, MacroSyntaxType, ParamShape, ParamShapeToken, ProcTypeSignature,
  SchemaKind, SyntaxTypeSignature, validate_definition_schema_shape,
};
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::weak_types::{collect_dynamic_leaves, scan_schema_dynamic_annotation, weak_type_suggestion};
use super::{
  AnalysisScope, CoverageLevel, DefKind, TypeCoverageRow, WeakTypeIntent, WeakTypeKind, parse_coverage_levels, visit_scoped_definitions,
};

fn fn_polymorphism(fn_annot: &calcit_core::calcit::CalcitFnTypeAnnotation) -> (Vec<String>, Vec<String>) {
  let generics = fn_annot.generics.iter().map(|name| format!("'{name}")).collect();
  let where_bounds = fn_annot.where_bounds.iter().map(|bound| bound.to_brief_string()).collect();
  (generics, where_bounds)
}

fn unwrap_singleton_group(mut node: &Cirru) -> &Cirru {
  while let Cirru::List(items) = node
    && items.len() == 1
    && matches!(items.first(), Some(Cirru::List(_)))
  {
    node = &items[0];
  }
  node
}

fn is_cirru_list_head(node: &Cirru) -> bool {
  matches!(node, Cirru::Leaf(head) if head.as_ref() == "[]")
}

/// `T` or `'T`: an uppercase name with at most one leading quote.
fn is_type_variable_leaf(name: &str) -> bool {
  let bare = name.strip_prefix('\'').unwrap_or(name);
  bare.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn entry_polymorphism(entry: &snapshot::CodeEntry) -> (Vec<String>, Vec<String>) {
  if let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref() {
    return fn_polymorphism(fn_annot);
  }
  if let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() {
    return (
      signature.generics.iter().map(|name| format!("'{name}")).collect(),
      signature.where_bounds.iter().map(|bound| bound.to_brief_string()).collect(),
    );
  }

  let Cirru::List(items) = &entry.code else {
    return (vec![], vec![]);
  };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "defstruct" | "defenum")) {
    return (vec![], vec![]);
  }

  // `(:generics T …)` and `(:where (T Debug) …)` clauses (#2700).
  if let Some(Cirru::List(clause)) = items.get(2)
    && matches!(clause.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":generics")
  {
    let generics = clause
      .iter()
      .skip(1)
      .filter_map(|item| match item {
        Cirru::Leaf(name) => Some(format!("'{}", name.trim_start_matches('\''))),
        _ => None,
      })
      .collect();
    let where_bounds = match items.get(3) {
      Some(Cirru::List(clause)) if matches!(clause.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":where") => {
        clause.iter().skip(1).map(render_cirru_inline).collect()
      }
      _ => vec![],
    };
    return (generics, where_bounds);
  }
  let generics = match items.get(2) {
    // Generic parameters are written `[] T` or the older `[] 'T`.
    Some(Cirru::List(vars))
      if vars.iter().any(|item| !is_cirru_list_head(item))
        && vars
          .iter()
          .all(|item| is_cirru_list_head(item) || matches!(item, Cirru::Leaf(name) if is_type_variable_leaf(name))) =>
    {
      vars
        .iter()
        .filter(|item| !is_cirru_list_head(item))
        .filter_map(|item| match item {
          Cirru::Leaf(name) => Some(format!("'{}", name.trim_start_matches('\''))),
          _ => None,
        })
        .collect()
    }
    _ => vec![],
  };
  let where_bounds = items
    .iter()
    .skip(3)
    .find_map(|item| match unwrap_singleton_group(item) {
      Cirru::List(parts) if matches!(parts.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "{}") => {
        Some(parts.iter().skip(1).map(render_cirru_inline).collect::<Vec<_>>())
      }
      _ => None,
    })
    .unwrap_or_default();
  (generics, where_bounds)
}

pub(super) fn schema_has_feature(annotation: &CalcitTypeAnnotation, feature: &str) -> bool {
  matches!(annotation, CalcitTypeAnnotation::Fn(fn_annot) if fn_annot.features.iter().any(|tag| tag.ref_str() == feature))
}

pub(super) fn entry_schema_issues(ns: &str, def_name: &str, code: &Cirru, schema: &Arc<CalcitTypeAnnotation>) -> Vec<String> {
  let annotation = schema.as_ref();
  let mut issues = validate_def_vs_schema(ns, def_name, code, annotation);
  let has_js_ffi_feature = match annotation {
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    CalcitTypeAnnotation::Macro(signature) => signature.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    _ => false,
  };
  if matches!(annotation, CalcitTypeAnnotation::Dynamic) {
    if matches!(code, Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defmacro")) {
      let (warning, detail) = if snapshot::schema_annotation_is_missing(schema) {
        ("W_TYPE_COVERAGE_GAPS", "has no declared macro schema")
      } else {
        (
          "W_DYNAMIC_TYPE_DEBT",
          "declares an intentionally untyped whole-Dynamic macro schema",
        )
      };
      issues.push(format!("[{warning}] {ns}/{def_name} {detail}"));
    }
    return issues;
  }

  let has_decode_boundary = schema_has_feature(annotation, calcit_core::calcit::DECODE_BOUNDARY_FEATURE);
  let mut occurrences = vec![];
  scan_schema_dynamic_annotation(annotation, "schema", "root", &mut occurrences);
  for occurrence in occurrences {
    let decode_input = has_decode_boundary
      && occurrence.kind == WeakTypeKind::SchemaDynamic
      && (occurrence.path.starts_with("schema.args.") || occurrence.path.starts_with("schema.rest"));
    if decode_input
      || (has_js_ffi_feature && occurrence.kind == WeakTypeKind::SchemaDynamic)
      || occurrence.intent == WeakTypeIntent::IntentionalMacroSyntax
      || occurrence.intent == WeakTypeIntent::IntentionalOpen
    {
      continue;
    }
    let warning = match occurrence.kind {
      WeakTypeKind::UnresolvedTypeSlot => "W_TYPE_COVERAGE_GAPS",
      WeakTypeKind::SchemaOpen => "W_OPEN_FAMILY",
      _ => "W_DYNAMIC_TYPE_DEBT",
    };
    issues.push(format!(
      "[{warning}] {} is unresolved ({}). Fix: {}",
      occurrence.path,
      occurrence.detail,
      weak_type_suggestion(&occurrence)
    ));
  }
  issues
}

pub(super) fn downgrade_coverage_for_dynamic_annotation(level: CoverageLevel, annotation: &CalcitTypeAnnotation) -> CoverageLevel {
  if level != CoverageLevel::Full {
    return level;
  }
  let mut occurrences = vec![];
  scan_schema_dynamic_annotation(annotation, "schema", "root", &mut occurrences);
  occurrences.retain(|occurrence| occurrence.intent != WeakTypeIntent::IntentionalOpen);
  if occurrences.is_empty() {
    CoverageLevel::Full
  } else {
    CoverageLevel::Partial
  }
}

pub fn collect_type_coverage_rows(options: &CheckTypesCommand, snapshot: &snapshot::Snapshot) -> Result<Vec<TypeCoverageRow>, String> {
  let mut rows: Vec<TypeCoverageRow> = Vec::new();
  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| rows.push(analyze_code_entry(namespace, definition, entry)),
  )?;

  filter_type_coverage_rows(options, &mut rows)?;
  Ok(rows)
}

pub(crate) fn filter_type_coverage_rows(options: &CheckTypesCommand, rows: &mut Vec<TypeCoverageRow>) -> Result<(), String> {
  if let Some(raw) = &options.only {
    let selected = parse_coverage_levels(raw)?;
    rows.retain(|row| selected.contains(&row.level));
  }
  rows.sort_by(|a, b| {
    a.ns
      .cmp(&b.ns)
      .then(a.level.cmp(&b.level))
      .then(a.kind.as_str().cmp(b.kind.as_str()))
      .then(a.def.cmp(&b.def))
  });
  Ok(())
}

fn analyze_builtin_syntax(def_name: &str, sig: &SyntaxTypeSignature) -> TypeCoverageRow {
  let params: Vec<String> = sig.param_names.iter().map(|s| s.to_string()).collect();

  let param_annotations: BTreeMap<String, Vec<String>> = sig
    .param_types
    .iter()
    .zip(sig.param_names.iter())
    .map(|(t, name)| {
      let type_str = t.describe();
      (name.to_string(), vec![type_str])
    })
    .collect();

  let return_type_hints = vec![sig.return_type.describe()];

  let typed_count = param_annotations.values().filter(|v| !v.is_empty()).count();
  let level = if params.is_empty() || typed_count == params.len() {
    CoverageLevel::Full
  } else if typed_count > 0 {
    CoverageLevel::Partial
  } else {
    CoverageLevel::None
  };

  TypeCoverageRow {
    ns: calcit_core::calcit::CORE_NS.to_owned(),
    def: def_name.to_owned(),
    kind: DefKind::Syntax,
    level,
    params,
    param_annotations,
    return_type_hints,
    generics: vec![],
    where_bounds: vec![],
    data_type: None,
    schema_issues: vec![],
  }
}

fn analyze_builtin_proc(def_name: &str, sig: &ProcTypeSignature) -> TypeCoverageRow {
  let params: Vec<String> = sig.arg_types.iter().enumerate().map(|(i, _)| format!("arg{i}")).collect();

  let param_annotations: BTreeMap<String, Vec<String>> = sig
    .arg_types
    .iter()
    .enumerate()
    .map(|(i, t)| {
      let name = format!("arg{i}");
      let type_str = t.describe();
      (name, vec![type_str])
    })
    .collect();

  let return_type_hints = vec![sig.return_type.describe()];

  let typed_count = param_annotations.values().filter(|v| !v.is_empty()).count();
  let level = if params.is_empty() || typed_count == params.len() {
    CoverageLevel::Full
  } else if typed_count > 0 {
    CoverageLevel::Partial
  } else {
    CoverageLevel::None
  };

  TypeCoverageRow {
    ns: calcit_core::calcit::CORE_NS.to_owned(),
    def: def_name.to_owned(),
    kind: DefKind::Proc,
    level,
    params,
    param_annotations,
    return_type_hints,
    generics: vec![],
    where_bounds: vec![],
    data_type: None,
    schema_issues: vec![],
  }
}

/// Inventory the same definition/schema contract used by preprocessing.
/// Source Cirru owns only the code-kind and parameter-shape decoding here.
pub fn validate_def_vs_schema(ns: &str, def_name: &str, code: &Cirru, schema: &CalcitTypeAnnotation) -> Vec<String> {
  if matches!(code, Cirru::Leaf(s) if s.as_ref() == "&runtime-implementation") {
    return vec![];
  }
  if !matches!(schema, CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Macro(_)) {
    return vec![];
  }
  let Cirru::List(xs) = code else { return vec![] };
  let code_kind = xs
    .first()
    .and_then(|head| match head {
      Cirru::Leaf(head) => Some(head.as_ref()),
      _ => None,
    })
    .unwrap_or("non-macro definition");
  if matches!(schema, CalcitTypeAnnotation::Fn(_)) && !matches!(code_kind, "defn" | "defmacro") {
    return vec![];
  }
  let code_shape = analyze_param_shape(xs.get(2));
  validate_definition_schema_shape(&format!("{ns}/{def_name}"), code_kind, &code_shape, schema)
}

/// Count required params and detect rest param from a defn/defmacro args form.
pub fn analyze_param_arity(args: Option<&Cirru>) -> (usize, bool) {
  let shape = analyze_param_shape(args);
  (shape.required, shape.has_rest)
}

fn analyze_param_shape(args: Option<&Cirru>) -> ParamShape {
  let Some(Cirru::List(xs)) = args else {
    return ParamShape::from_tokens([]);
  };
  ParamShape::from_tokens(xs.iter().filter_map(|item| match item {
    Cirru::Leaf(s) if matches!(s.as_ref(), "[]" | ",") => None,
    Cirru::Leaf(s) if s.as_ref() == "?" => Some(ParamShapeToken::LegacyOptionalMark),
    Cirru::Leaf(s) if s.as_ref() == "&" => Some(ParamShapeToken::RestMark),
    _ => Some(ParamShapeToken::Binding),
  }))
}

pub fn analyze_code_entry(ns: &str, def_name: &str, entry: &snapshot::CodeEntry) -> TypeCoverageRow {
  // First check if this is a builtin proc in calcit.core
  if ns == calcit_core::calcit::CORE_NS {
    if let Ok(proc) = (*def_name).parse::<CalcitProc>()
      && let Some(sig) = proc.get_type_signature()
    {
      return analyze_builtin_proc(def_name, sig);
    }
    // Then check if this is a builtin syntax
    if let Ok(syntax) = (*def_name).parse::<CalcitSyntax>()
      && let Some(sig) = syntax.get_type_signature()
    {
      return analyze_builtin_syntax(def_name, &sig);
    }
  }

  if let CalcitTypeAnnotation::Macro(signature) = entry.schema.as_ref() {
    let contract_label = |contract: &MacroSyntaxType| match contract {
      MacroSyntaxType::Syntax => "Syntax".to_owned(),
      MacroSyntaxType::SyntaxSymbol => "SyntaxSymbol".to_owned(),
      MacroSyntaxType::SyntaxList => "SyntaxList".to_owned(),
      MacroSyntaxType::Expr(semantic) => format!("Expr<{}>", semantic.to_brief_string()),
    };
    let mut params = vec![];
    let mut param_annotations = BTreeMap::new();
    for (idx, contract) in signature.required_inputs.iter().enumerate() {
      let name = format!("arg-{}", idx + 1);
      params.push(name.clone());
      param_annotations.insert(name, vec![contract_label(contract)]);
    }
    for (idx, contract) in signature.optional_inputs.iter().enumerate() {
      let name = format!("optional-{}", idx + 1);
      params.push(name.clone());
      param_annotations.insert(name, vec![contract_label(contract)]);
    }
    if let Some(contract) = &signature.rest_input {
      params.push("rest".to_owned());
      param_annotations.insert("rest".to_owned(), vec![contract_label(contract)]);
    }
    let expansion = match &signature.expansion {
      MacroExpansionType::Dynamic => "Dynamic".to_owned(),
      MacroExpansionType::Expr(semantic) => format!("Expr<{}>", semantic.to_brief_string()),
      MacroExpansionType::Definition(semantic) => format!("Definition<{}>", semantic.to_brief_string()),
      MacroExpansionType::Declarations => "Declarations".to_owned(),
    };
    let level = if !matches!(signature.expansion, MacroExpansionType::Dynamic) {
      CoverageLevel::Full
    } else {
      CoverageLevel::Partial
    };
    return TypeCoverageRow {
      ns: ns.to_owned(),
      def: def_name.to_owned(),
      kind: DefKind::Macro,
      level: downgrade_coverage_for_dynamic_annotation(level, entry.schema.as_ref()),
      params,
      param_annotations,
      return_type_hints: vec![expansion],
      generics: signature.generics.iter().map(|name| format!("'{name}")).collect(),
      where_bounds: signature.where_bounds.iter().map(|bound| bound.to_brief_string()).collect(),
      data_type: None,
      schema_issues: entry_schema_issues(ns, def_name, &entry.code, &entry.schema),
    };
  }

  // Function schemas are the canonical source for top-level callable coverage.
  // Definition payloads may use `fn` values instead of `defn`, so relying on
  // the source head alone incorrectly classifies typed functions as `other`.
  if let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref()
    && let Ok(schema) = snapshot::schema_edn_to_cirru(&fn_annot.to_schema_edn())
    && let Some((params, param_annotations, return_type_hints, level)) = extract_fn_schema_hints(&schema)
  {
    let level = downgrade_coverage_for_dynamic_annotation(level, entry.schema.as_ref());
    let (generics, where_bounds) = fn_polymorphism(fn_annot);
    return TypeCoverageRow {
      ns: ns.to_owned(),
      def: def_name.to_owned(),
      kind: match fn_annot.fn_kind {
        SchemaKind::Fn => DefKind::Fn,
        SchemaKind::Macro => DefKind::Macro,
      },
      level,
      params,
      param_annotations,
      return_type_hints,
      generics,
      where_bounds,
      data_type: None,
      schema_issues: entry_schema_issues(ns, def_name, &entry.code, &entry.schema),
    };
  }

  fn type_form_contains_dynamic(form: &Cirru) -> bool {
    match form {
      Cirru::Leaf(value) => value.as_ref() == ":dynamic",
      Cirru::List(items) => items.iter().any(type_form_contains_dynamic),
    }
  }

  fn embedded_type_declaration_coverage(head: &str, items: &[Cirru]) -> CoverageLevel {
    let mut typed_slots = 0usize;
    let mut dynamic_slots = 0usize;

    fn entry_parts(node: &Cirru, prefix: char) -> Option<&[Cirru]> {
      match unwrap_singleton_group(node) {
        Cirru::List(parts) if matches!(parts.first(), Some(Cirru::Leaf(name)) if name.starts_with(prefix)) => Some(parts.as_slice()),
        _ => None,
      }
    }

    match head {
      "defstruct" => {
        let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
        for field in items.iter().skip(2 + clauses) {
          let Some(parts) = entry_parts(field, ':') else {
            continue;
          };
          let field_type = parts.get(1);
          match field_type {
            Some(form) if !type_form_contains_dynamic(form) => typed_slots += 1,
            _ => dynamic_slots += 1,
          }
        }
      }
      "defenum" => {
        let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
        for variant in items.iter().skip(2 + clauses) {
          let Some(parts) = entry_parts(variant, ':') else {
            continue;
          };
          for payload_type in parts.iter().skip(1) {
            if type_form_contains_dynamic(payload_type) {
              dynamic_slots += 1;
            } else {
              typed_slots += 1;
            }
          }
        }
      }
      "defunion" | "deftype" => {
        let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
        for member in items.iter().skip(2 + clauses) {
          let mut dynamic_leaves = vec![];
          collect_dynamic_leaves(member, &mut vec![], &mut dynamic_leaves);
          if dynamic_leaves.is_empty() {
            typed_slots += 1;
          } else {
            dynamic_slots += 1;
            // A structured alias still declares its outer type, even when a
            // nested slot is Dynamic. A bare Dynamic alias has no such coverage.
            if head == "deftype" && matches!(unwrap_singleton_group(member), Cirru::List(parts) if parts.len() > 1) {
              typed_slots += 1;
            }
          }
        }
      }
      "deftrait" => {
        for method in items.iter().skip(2) {
          if entry_parts(method, '.').is_none() {
            continue;
          }
          if type_form_contains_dynamic(method) {
            dynamic_slots += 1;
          } else {
            typed_slots += 1;
          }
        }
      }
      "defexternal" => {
        let clauses = snapshot::data_definition_clause_count(&items[2.min(items.len())..]);
        for member in items.iter().skip(2 + clauses) {
          if entry_parts(member, '.').is_none() && entry_parts(member, ':').is_none() {
            continue;
          }
          if type_form_contains_dynamic(member) {
            dynamic_slots += 1;
          } else {
            typed_slots += 1;
          }
        }
      }
      "defimpl" => {
        for method in items.iter().skip(3) {
          if entry_parts(method, '.').is_none() {
            continue;
          }
          if type_form_contains_dynamic(method) {
            dynamic_slots += 1;
          } else {
            typed_slots += 1;
          }
        }
      }
      _ => {}
    }

    if dynamic_slots == 0 {
      CoverageLevel::Full
    } else if typed_slots > 0 || matches!(head, "defstruct" | "defenum") {
      CoverageLevel::Partial
    } else {
      CoverageLevel::None
    }
  }

  fn explicit_data_schema(annotation: &CalcitTypeAnnotation) -> Option<(String, CoverageLevel)> {
    if matches!(annotation, CalcitTypeAnnotation::Dynamic) {
      return None;
    }
    let description = annotation.describe();
    if matches!(description.as_str(), "dynamic" | "unknown") {
      return None;
    }
    let mut dynamic_parts = vec![];
    scan_schema_dynamic_annotation(annotation, "schema", "root", &mut dynamic_parts);
    dynamic_parts.retain(|occurrence| occurrence.intent != WeakTypeIntent::IntentionalOpen);
    let level = if dynamic_parts.is_empty() {
      CoverageLevel::Full
    } else {
      CoverageLevel::Partial
    };
    Some((description, level))
  }

  let (kind, params, param_annotations, return_type_hints, data_type, level) = match &entry.code {
    Cirru::List(xs) => match xs.first() {
      Some(Cirru::Leaf(head))
        if matches!(
          head.as_ref(),
          "defstruct" | "defenum" | "defunion" | "defexternal-union" | "deftype" | "deftrait" | "defimpl" | "defexternal"
        ) =>
      {
        (
          DefKind::Data,
          Vec::new(),
          BTreeMap::new(),
          Vec::new(),
          Some(head.trim_start_matches("def").to_owned()),
          embedded_type_declaration_coverage(head, xs),
        )
      }
      Some(Cirru::Leaf(head)) if &**head == "defn" => {
        if let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref()
          && let Ok(schema) = snapshot::schema_edn_to_cirru(&fn_annot.to_schema_edn())
          && let Some((params, param_annotations, return_type_hints, level)) = extract_fn_schema_hints(&schema)
        {
          let level = downgrade_coverage_for_dynamic_annotation(level, entry.schema.as_ref());
          let (generics, where_bounds) = fn_polymorphism(fn_annot);
          return TypeCoverageRow {
            ns: ns.to_owned(),
            def: def_name.to_owned(),
            kind: DefKind::Fn,
            level,
            params,
            param_annotations,
            return_type_hints,
            generics,
            where_bounds,
            data_type: None,
            schema_issues: entry_schema_issues(ns, def_name, &entry.code, &entry.schema),
          };
        }

        let args = xs.get(2);
        let body = &xs[3..];
        let params = extract_param_symbols(args);
        let param_annotations = extract_assert_type_annotations(body);
        let return_type_hints = extract_return_type_hints(body);
        let typed_count = count_typed_params(&params, &param_annotations);
        let ret_typed = !return_type_hints.is_empty();
        let level = if ret_typed && (params.is_empty() || typed_count == params.len()) {
          CoverageLevel::Full
        } else if ret_typed || typed_count > 0 {
          CoverageLevel::Partial
        } else {
          CoverageLevel::None
        };
        (DefKind::Fn, params, param_annotations, return_type_hints, None, level)
      }
      Some(Cirru::Leaf(head)) if &**head == "defmacro" => {
        let args = xs.get(2);
        let body = &xs[3..];
        let params = extract_param_symbols(args);
        let param_annotations = extract_assert_type_annotations(body);
        let typed_count = count_typed_params(&params, &param_annotations);
        let level = if typed_count > 0 {
          CoverageLevel::Partial
        } else {
          CoverageLevel::None
        };
        (DefKind::Macro, params, param_annotations, Vec::new(), None, level)
      }
      Some(Cirru::Leaf(head)) if &**head == "def" => {
        let inferred = xs.get(2).and_then(infer_data_type);
        let explicit = explicit_data_schema(entry.schema.as_ref());
        let data_type = inferred.or_else(|| explicit.as_ref().map(|(data_type, _)| data_type.clone()));
        let level = explicit.map(|(_, level)| level).unwrap_or_else(|| {
          if data_type.is_some() {
            CoverageLevel::Full
          } else {
            CoverageLevel::None
          }
        });
        (DefKind::Data, Vec::new(), BTreeMap::new(), Vec::new(), data_type, level)
      }
      Some(Cirru::Leaf(head)) if head.as_ref() == "defref" => {
        let explicit = explicit_data_schema(entry.schema.as_ref());
        let (data_type, level) = explicit.unwrap_or_else(|| ("ref<dynamic>".to_owned(), CoverageLevel::Partial));
        (DefKind::Data, Vec::new(), BTreeMap::new(), Vec::new(), Some(data_type), level)
      }
      _ => match explicit_data_schema(entry.schema.as_ref()) {
        Some((data_type, level)) => (DefKind::Data, Vec::new(), BTreeMap::new(), Vec::new(), Some(data_type), level),
        None => (DefKind::Other, Vec::new(), BTreeMap::new(), Vec::new(), None, CoverageLevel::None),
      },
    },
    _ => match explicit_data_schema(entry.schema.as_ref()) {
      Some((data_type, level)) => (DefKind::Data, Vec::new(), BTreeMap::new(), Vec::new(), Some(data_type), level),
      None => (DefKind::Other, Vec::new(), BTreeMap::new(), Vec::new(), None, CoverageLevel::None),
    },
  };
  let (generics, where_bounds) = entry_polymorphism(entry);

  TypeCoverageRow {
    ns: ns.to_owned(),
    def: def_name.to_owned(),
    kind,
    level,
    params,
    param_annotations,
    return_type_hints,
    generics,
    where_bounds,
    data_type,
    schema_issues: entry_schema_issues(ns, def_name, &entry.code, &entry.schema),
  }
}

fn schema_to_map(schema: &Cirru) -> Option<BTreeMap<&str, &Cirru>> {
  let Cirru::List(items) = schema else {
    return None;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return None;
  };

  let mut data = BTreeMap::new();
  match &**head {
    "&{}" => {
      if (items.len() - 1) % 2 != 0 {
        return None;
      }
      for idx in (1..items.len()).step_by(2) {
        let key = match &items[idx] {
          Cirru::Leaf(s) if s.starts_with(':') => s.as_ref(),
          _ => return None,
        };
        data.insert(key, &items[idx + 1]);
      }
    }
    "{}" => {
      for pair in items.iter().skip(1) {
        let Cirru::List(xs) = pair else {
          return None;
        };
        if xs.len() != 2 {
          return None;
        }
        let key = match &xs[0] {
          Cirru::Leaf(s) if s.starts_with(':') => s.as_ref(),
          _ => return None,
        };
        data.insert(key, &xs[1]);
      }
    }
    _ => return None,
  }
  Some(data)
}

fn is_schema_list_annotation(node: &Cirru) -> bool {
  match node {
    Cirru::Leaf(s) => s.as_ref() == ":list",
    Cirru::List(xs) => {
      matches!(xs.first(), Some(Cirru::Leaf(head)) if &**head == "::")
        && matches!(xs.get(1), Some(Cirru::Leaf(tag)) if &**tag == ":list")
    }
  }
}

fn render_schema_param_type(ty_node: Option<&Cirru>, wrap_rest_as_list: bool) -> String {
  let Some(ty_node) = ty_node else {
    return ":dynamic".to_owned();
  };

  let rendered = render_cirru_inline(ty_node);
  if !wrap_rest_as_list || rendered == ":dynamic" || is_schema_list_annotation(ty_node) {
    rendered
  } else {
    format!(":: :list {rendered}")
  }
}

fn read_schema_param_wrapped(item: &Cirru, default_name: &str, wrap_rest_as_list: bool) -> Option<(String, String)> {
  match item {
    Cirru::Leaf(_) => Some((default_name.to_owned(), render_schema_param_type(Some(item), wrap_rest_as_list))),
    Cirru::List(xs) => {
      let Some(Cirru::Leaf(head)) = xs.first() else {
        return None;
      };
      if &**head != "[]" && &**head != "::" {
        return None;
      }

      match xs.len() {
        2 => {
          let ty = render_schema_param_type(xs.get(1), wrap_rest_as_list);
          Some((default_name.to_owned(), ty))
        }
        3 => {
          let ty_node = match xs.get(1) {
            Some(Cirru::Leaf(name)) if name.starts_with('\'') => xs.get(2),
            _ => Some(item),
          };
          let ty = render_schema_param_type(ty_node, wrap_rest_as_list);
          Some((default_name.to_owned(), ty))
        }
        _ => None,
      }
    }
  }
}

type FnSchemaHints = (Vec<String>, BTreeMap<String, Vec<String>>, Vec<String>, CoverageLevel);

pub fn extract_fn_schema_hints(schema: &Cirru) -> Option<FnSchemaHints> {
  let schema = schema_to_map(schema)?;

  let mut params: Vec<String> = Vec::new();
  let mut param_annotations: BTreeMap<String, Vec<String>> = BTreeMap::new();

  if let Some(args_node) = schema.get(":args")
    && let Cirru::List(items) = args_node
    && matches!(items.first(), Some(Cirru::Leaf(head)) if &**head == "[]")
  {
    for (idx, item) in items.iter().skip(1).enumerate() {
      if let Some((name, ty)) = read_schema_param_wrapped(item, &format!("arg{idx}"), false) {
        params.push(name.clone());
        param_annotations.entry(name).or_default().push(ty);
      }
    }
  }

  if let Some(rest_node) = schema.get(":rest")
    && let Some((name, ty)) = read_schema_param_wrapped(rest_node, "rest", true)
  {
    params.push(name.clone());
    param_annotations.entry(name).or_default().push(ty);
  }

  let return_type_hints = vec![
    schema
      .get(":return")
      .map_or_else(|| ":dynamic".to_owned(), |v| render_cirru_inline(v)),
  ];

  let typed_count = params
    .iter()
    .filter(|name| {
      param_annotations
        .get(*name)
        .is_some_and(|hints| hints.iter().any(|hint| hint != ":dynamic"))
    })
    .count();

  let ret_typed = return_type_hints.iter().any(|hint| hint != ":dynamic");
  let level = if ret_typed && (params.is_empty() || typed_count == params.len()) {
    CoverageLevel::Full
  } else if ret_typed || typed_count > 0 {
    CoverageLevel::Partial
  } else {
    CoverageLevel::None
  };

  Some((params, param_annotations, return_type_hints, level))
}

fn extract_param_symbols(args: Option<&Cirru>) -> Vec<String> {
  let mut out: Vec<String> = vec![];
  if let Some(node) = args {
    collect_param_symbols(node, &mut out);
  }
  dedup_keep_order(out)
}

fn collect_param_symbols(node: &Cirru, out: &mut Vec<String>) {
  match node {
    Cirru::Leaf(s) => {
      let name = s.as_ref();
      if name == "&" || name == "?" || name == "[]" || name == "," {
        return;
      }
      if name.starts_with('|') || name.starts_with(':') || name.chars().all(|c| c.is_ascii_digit()) {
        return;
      }
      out.push(name.to_string());
    }
    Cirru::List(xs) => {
      for x in xs {
        collect_param_symbols(x, out);
      }
    }
  }
}

fn extract_assert_type_annotations(nodes: &[Cirru]) -> BTreeMap<String, Vec<String>> {
  let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
  for node in nodes {
    collect_assert_type_annotations(node, &mut out);
  }

  for items in out.values_mut() {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    items.retain(|v| seen.insert(v.to_owned()));
  }

  out
}

fn collect_assert_type_annotations(node: &Cirru, out: &mut BTreeMap<String, Vec<String>>) {
  match node {
    Cirru::Leaf(_) => {}
    Cirru::List(xs) => {
      if let Some(Cirru::Leaf(head)) = xs.first()
        && &**head == "assert-type"
        && let Some(Cirru::Leaf(symbol)) = xs.get(1)
        && let Some(ty_node) = xs.get(2)
      {
        out.entry(symbol.to_string()).or_default().push(render_cirru_inline(ty_node));
      }

      for x in xs {
        collect_assert_type_annotations(x, out);
      }
    }
  }
}

fn extract_return_type_hints(nodes: &[Cirru]) -> Vec<String> {
  let mut out: Vec<String> = Vec::new();
  for node in nodes {
    collect_return_type_hints(node, &mut out);
  }

  let mut seen: BTreeSet<String> = BTreeSet::new();
  out.retain(|v| seen.insert(v.to_owned()));
  out
}

fn collect_return_type_hints(node: &Cirru, out: &mut Vec<String>) {
  match node {
    Cirru::Leaf(_) => {}
    Cirru::List(xs) => {
      if let Some(Cirru::Leaf(head)) = xs.first()
        && &**head == "return-type"
        && let Some(ty_node) = xs.get(1)
      {
        out.push(render_cirru_inline(ty_node));
      }

      for x in xs {
        collect_return_type_hints(x, out);
      }
    }
  }
}

pub fn count_typed_params(params: &[String], annotations: &BTreeMap<String, Vec<String>>) -> usize {
  params
    .iter()
    .filter(|name| annotations.get(*name).is_some_and(|items| !items.is_empty()))
    .count()
}

fn dedup_keep_order(items: Vec<String>) -> Vec<String> {
  let mut seen: BTreeSet<String> = BTreeSet::new();
  let mut out: Vec<String> = Vec::new();
  for item in items {
    if seen.insert(item.to_owned()) {
      out.push(item);
    }
  }
  out
}

pub(super) fn render_cirru_inline(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(s) => s.to_string(),
    Cirru::List(xs) => {
      let parts = xs.iter().map(render_cirru_inline).collect::<Vec<_>>().join(" ");
      format!("({parts})")
    }
  }
}

fn infer_data_type(node: &Cirru) -> Option<String> {
  match node {
    Cirru::Leaf(s) => {
      let raw = s.as_ref();
      if raw == "nil" {
        Some("nil".to_string())
      } else if raw == "true" || raw == "false" {
        Some("bool".to_string())
      } else if raw.starts_with('|') {
        Some("string".to_string())
      } else if raw.starts_with(':') {
        Some("tag".to_string())
      } else if raw.parse::<f64>().is_ok() {
        Some("number".to_string())
      } else {
        None
      }
    }
    Cirru::List(xs) => match xs.first() {
      Some(Cirru::Leaf(head)) if &**head == "[]" => Some("list".to_string()),
      Some(Cirru::Leaf(head)) if &**head == "{}" || &**head == "&{}" => Some("map".to_string()),
      Some(Cirru::Leaf(head)) if &**head == "#{}" => Some("set".to_string()),
      Some(Cirru::Leaf(head)) if &**head == "::" => Some("tuple".to_string()),
      Some(Cirru::Leaf(head)) if &**head == "defn" || &**head == "fn" => Some("fn".to_string()),
      Some(Cirru::Leaf(head)) if &**head == "defmacro" => Some("macro".to_string()),
      _ => None,
    },
  }
}
