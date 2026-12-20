//! Lowering classification, inference evidence, bindings collection,
//! confidence levels, and diagnostics conversion for `query type-at`.

use super::super::context::ContextDiagnostic;
use super::correlate::semantic_code_path;
use super::models::{TypeAtBinding, TypeAtEvidence, TypeAtLowering};
use super::resolve::format_type_query_annotation;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::runner;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn type_at_evidence(node: &Calcit, path: &str, used_preprocessed: bool) -> TypeAtEvidence {
  let kind = match node {
    Calcit::Number(_) | Calcit::Str(_) | Calcit::Bool(_) | Calcit::Nil | Calcit::Tag(_) => "literal",
    Calcit::Local(_) => "local-binding",
    Calcit::Import(_) | Calcit::Symbol { .. } => "definition-schema",
    Calcit::Proc(_) => "proc-signature",
    Calcit::Fn { .. } => "function-schema",
    Calcit::List(items) => match items.first() {
      Some(Calcit::Proc(calcit_core::CalcitProc::List | calcit_core::CalcitProc::Set | calcit_core::CalcitProc::NativeMap)) => {
        "collection-literal"
      }
      Some(Calcit::Proc(_)) => "proc-return",
      Some(Calcit::Import(_) | Calcit::Symbol { .. }) => "definition-return",
      Some(Calcit::Local(_)) => "local-function-return",
      Some(Calcit::Method(_, _)) => "method-dispatch",
      Some(Calcit::Syntax(_, _)) => "syntax-rule",
      _ => "expression-synthesis",
    },
    _ => "value-shape",
  };
  TypeAtEvidence {
    kind: kind.to_owned(),
    detail: if used_preprocessed {
      "inferred from preprocessed code and lexical type metadata".to_owned()
    } else {
      "inferred from the selected source subtree; lexical bindings were unavailable".to_owned()
    },
    path: Some(path.to_owned()),
  }
}

/// Find the definition the compiler resolved for one source symbol. Lexically
/// bound names never produce a resolved usage, and a source leaf that a macro
/// resolved to different definitions stays unresolved.
pub(super) fn type_at_definition_reference_cached(
  namespace: &str,
  definition: &str,
  path: &[usize],
  cached_usages: &mut Option<Vec<runner::preprocess::ResolvedSourceUsage>>,
) -> Option<runner::preprocess::ResolvedSourceUsage> {
  let usages = cached_usages.get_or_insert_with(|| {
    runner::preprocess::trace_definition_source_usages(namespace, definition, &RefCell::new(vec![]), &CallStackList::default())
      .unwrap_or_default()
  });
  let mut matching = usages.iter().filter(|usage| {
    usage.location.as_ref().is_some_and(|location| {
      location.ns.as_ref() == namespace
        && location.def.as_ref() == definition
        && location.coord.iter().map(|index| usize::from(*index)).eq(path.iter().copied())
    })
  });
  let selected = matching.next()?;
  matching
    .all(|usage| usage.target_ns == selected.target_ns && usage.target_def == selected.target_def)
    .then(|| selected.clone())
}

pub(super) fn type_at_definition_reference_evidence(reference: &runner::preprocess::ResolvedSourceUsage, path: &str) -> TypeAtEvidence {
  let macro_origin = if reference.macro_origin.is_empty() {
    String::new()
  } else {
    format!(" inside the expansion of {}", reference.macro_origin.join(" -> "))
  };
  TypeAtEvidence {
    kind: "definition-schema".to_owned(),
    detail: format!(
      "declared contract of `{}/{}`, which the compiler resolved at this source path{macro_origin}; it describes the definition, not a call-site instantiation proof",
      reference.target_ns, reference.target_def
    ),
    path: Some(path.to_owned()),
  }
}

pub(super) fn type_at_call_head(node: &Calcit) -> Option<&Calcit> {
  match node {
    Calcit::List(items) => match (items.first(), items.get(1)) {
      (Some(head @ Calcit::Method(..)), _) => Some(head),
      (_, Some(head @ Calcit::Method(..))) => Some(head),
      (head, _) => head,
    },
    _ => None,
  }
}

pub(super) fn type_at_head_label(head: &Calcit) -> Option<String> {
  match head {
    Calcit::Proc(proc) => Some(proc.to_string()),
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, .. } | Calcit::Local(calcit_core::calcit::CalcitLocal { sym, .. }) => Some(sym.to_string()),
    Calcit::Method(..) => Some(head.turn_string()),
    Calcit::Tag(tag) => Some(format!(":{tag}")),
    Calcit::Syntax(syntax, _) => Some(syntax.to_string()),
    Calcit::StructDef(definition) => Some(definition.name.to_string()),
    Calcit::EnumDef(definition) => Some(definition.name().to_string()),
    Calcit::Fn { info, .. } => Some(info.name.to_string()),
    Calcit::Registered(name) => Some(name.to_string()),
    _ => None,
  }
}

fn type_at_source_method(node: &Calcit) -> Option<String> {
  let Calcit::List(items) = node else {
    return None;
  };
  items.iter().take(2).find_map(|item| match item {
    Calcit::Method(name, calcit_core::calcit::MethodKind::Invoke(_)) => Some(format!(".{name}")),
    _ => None,
  })
}

fn is_typed_collection_target(head: &Calcit) -> bool {
  match head {
    Calcit::Proc(proc) => {
      let name = proc.as_ref();
      name.starts_with("&list:")
        || name.starts_with("&map:")
        || name.starts_with("&set:")
        || name.starts_with("&str:")
        || name.starts_with("&enum:")
    }
    Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => {
      let name = import.def.as_ref();
      name.starts_with("&list:") || name.starts_with("&map:") || name.starts_with("&set:")
    }
    _ => false,
  }
}

pub(in super::super) fn type_at_lowering(source: &Calcit, processed: Option<&Calcit>) -> TypeAtLowering {
  let source_head = type_at_call_head(source).and_then(type_at_head_label);
  let Some(processed) = processed else {
    return TypeAtLowering {
      status: "unavailable",
      kind: "preprocess-unavailable",
      source_head,
      lowered_head: None,
      detail: "No source-correlated preprocessed node was produced; inspect diagnostics before relying on runtime dispatch.".to_owned(),
    };
  };
  let processed_head = type_at_call_head(processed);
  let lowered_head = processed_head.and_then(type_at_head_label);
  let source_method = type_at_source_method(source);

  let (status, kind, detail) = match processed_head {
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStructNth)) => (
      "specialized",
      "nominal-struct-field",
      "The typed Struct field access was validated and lowered to indexed field access.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStructGet)) => (
      "specialized",
      "struct-field",
      "The Struct field access was lowered to the core Struct primitive; indexed access needs a resolved nominal field layout.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStruct)) => (
      "specialized",
      "nominal-struct-constructor",
      "The Struct constructor was checked against its nominal definition and lowered to the core constructor primitive.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeNamedEnumNew)) => (
      "specialized",
      "nominal-enum-constructor",
      "The Enum variant and payload were checked against the nominal definition and lowered to the core constructor primitive.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeEnum)) => (
      "specialized",
      "anonymous-enum-constructor",
      "The anonymous Enum constructor was lowered to the core constructor primitive.",
    ),
    Some(head) if is_typed_collection_target(head) && source_head != lowered_head => (
      "specialized",
      "typed-polymorphic-call",
      "Static receiver type selected a collection-specific primitive or core implementation, removing generic runtime dispatch.",
    ),
    Some(Calcit::Method(
      _,
      calcit_core::calcit::MethodKind::ExternalAccess(_)
      | calcit_core::calcit::MethodKind::ExternalGet(_)
      | calcit_core::calcit::MethodKind::ExternalSet(_)
      | calcit_core::calcit::MethodKind::ExternalInvoke(_),
    )) => (
      "specialized",
      "typed-external-operation",
      "Static external-object type selected a backend-native property or method operation.",
    ),
    Some(Calcit::Method(_, calcit_core::calcit::MethodKind::Invoke(receiver)))
      if matches!(receiver.as_ref(), CalcitTypeAnnotation::Dynamic) =>
    {
      (
        "dynamic",
        "dynamic-method-dispatch",
        "The receiver type is still Dynamic, so the method cannot be lowered to a direct callable.",
      )
    }
    Some(Calcit::Method(_, calcit_core::calcit::MethodKind::Invoke(_))) => (
      "dynamic",
      "typed-method-dispatch",
      "The receiver type is known, but this method remains on the explicit dispatch path because no stable direct callable was selected.",
    ),
    Some(_) if source_method.is_some() && source_head != lowered_head => (
      "specialized",
      "static-method-call",
      "The typed method was resolved during preprocessing and lowered to a direct callable.",
    ),
    Some(_) if source_head != lowered_head => (
      "resolved",
      "static-call-resolution",
      "Preprocessing resolved the callable head, but no type-directed specialization was identified.",
    ),
    Some(_) => (
      "unchanged",
      "core-expression",
      "The expression already uses its final callable shape; no additional type-directed lowering was needed.",
    ),
    None if source_method.is_some() => (
      "specialized",
      "static-method-call",
      "The typed method was resolved and folded into a non-call expression during preprocessing.",
    ),
    None => (
      "resolved",
      "preprocessed-value",
      "Preprocessing produced a value rather than a callable expression.",
    ),
  };

  TypeAtLowering {
    status,
    kind,
    source_head: source_method.or(source_head),
    lowered_head,
    detail: detail.to_owned(),
  }
}

fn collect_type_at_bindings(node: &Calcit, values: &mut BTreeMap<String, (Arc<CalcitTypeAnnotation>, Option<String>)>) {
  match node {
    Calcit::Local(local) => {
      let path = local
        .location
        .as_ref()
        .map(|coord| semantic_code_path(&coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>()));
      let should_replace = values
        .get(local.sym.as_ref())
        .is_none_or(|(current, _)| matches!(current.as_ref(), CalcitTypeAnnotation::Dynamic));
      if should_replace {
        values.insert(local.sym.to_string(), (local.type_info.clone(), path));
      }
    }
    Calcit::List(items) => {
      for child in items.iter() {
        collect_type_at_bindings(child, values);
      }
    }
    _ => {}
  }
}

pub(in super::super) fn format_type_at_bindings(
  processed_root: Option<&Calcit>,
  target: Option<&Calcit>,
) -> Result<Vec<TypeAtBinding>, String> {
  let mut values: BTreeMap<String, (Arc<CalcitTypeAnnotation>, Option<String>)> = BTreeMap::new();
  if let Some(Calcit::List(root_items)) = processed_root
    && let Some(Calcit::List(params)) = root_items.get(2)
  {
    collect_type_at_bindings(&Calcit::List(params.clone()), &mut values);
  }
  if let Some(target) = target {
    collect_type_at_bindings(target, &mut values);
  }

  values
    .into_iter()
    .map(|(name, (annotation, path))| {
      Ok(TypeAtBinding {
        name,
        r#type: format_type_query_annotation(annotation.as_ref())?,
        path,
      })
    })
    .collect()
}

pub fn type_at_confidence(annotation: Option<&CalcitTypeAnnotation>) -> &'static str {
  let Some(annotation) = annotation else {
    return "unknown";
  };
  if matches!(annotation, CalcitTypeAnnotation::Dynamic) {
    return "unknown";
  }
  let rendered = annotation.to_brief_string();
  if rendered.contains("dynamic")
    || matches!(
      annotation,
      CalcitTypeAnnotation::DynFn
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::TraitDef(_)
        | CalcitTypeAnnotation::ImplDef(_)
        | CalcitTypeAnnotation::OpenFamily(_)
    )
  {
    "partial"
  } else if annotation.contains_type_var() {
    "generic"
  } else {
    "exact"
  }
}

pub(in super::super) fn warning_matches_type_at(warning: &LocatedWarning, namespace: &str, definition: &str, path: &[usize]) -> bool {
  let location = warning.location();
  if location.ns.as_ref() != namespace || location.def.as_ref() != definition {
    return false;
  }
  let warning_path = location.coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>();
  warning_path.starts_with(path) || path.starts_with(&warning_path)
}

pub(in super::super) fn warning_to_context_diagnostic(warning: &LocatedWarning) -> ContextDiagnostic {
  ContextDiagnostic {
    code: warning.code().unwrap_or("W_PREPROCESS").to_owned(),
    phase: "type-check",
    severity: "warning",
    message: warning.message().to_owned(),
    path: Some(semantic_code_path(
      &warning.location().coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>(),
    )),
    intent: None,
    provenance: vec![],
  }
}

pub(in super::super) fn type_at_expected_mismatch_diagnostic(
  actual: &CalcitTypeAnnotation,
  required: &CalcitTypeAnnotation,
  source: &str,
  path: &str,
) -> Option<ContextDiagnostic> {
  if actual.is_compatible_with(required) {
    return None;
  }
  Some(ContextDiagnostic {
    code: "W_TYPE_AT_UNRESOLVED".to_owned(),
    phase: "type-check",
    severity: "warning",
    message: format!(
      "Inferred type `{}` does not satisfy expected type `{}` from {source}",
      actual.to_brief_string(),
      required.to_brief_string()
    ),
    path: Some(path.to_owned()),
    intent: None,
    provenance: vec![],
  })
}

pub(super) fn compile_error_to_diagnostic(error: &calcit_core::calcit::CalcitErr) -> ContextDiagnostic {
  ContextDiagnostic {
    code: error
      .code
      .clone()
      .unwrap_or_else(|| format!("E_{}", error.kind.to_string().to_uppercase())),
    phase: "preprocess",
    severity: "error",
    message: error.msg.clone(),
    path: error
      .location
      .as_ref()
      .map(|location| semantic_code_path(&location.coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>())),
    intent: None,
    provenance: (*error.provenance).clone(),
  }
}
