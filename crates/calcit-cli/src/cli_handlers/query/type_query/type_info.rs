//! `query type` handler, type shape extraction, trait implementor lookup, and rendering.

use super::super::context::{ContextMethod, context_method, method_contract_fingerprint, render_type_query_methods};
use super::super::{
  QueryRenderFormat, SemanticQueryEnvelope, emit_query_structured, is_core_namespace, load_snapshot_with_entry,
  parse_query_render_format, semantic_revision,
};
use super::models::{CompactTypeMethod, EnumVariantShape, StructFieldShape, TypeQueryData, TypeQueryMethod, TypeShape};
use super::resolve::{
  definition_type_query_target, format_type_query_annotation, is_bare_type_identifier, is_nominal_or_alias_type_entry,
  is_nominal_type_definition_entry, is_trait_definition_entry, parse_type_annotation_query, prepare_program_for_type_query,
  resolve_type_query_target,
};
use crate::cli_args::QueryTypeCommand;
use crate::cli_handlers::common::markdown_fenced_block;
use crate::cli_handlers::stdout::cli_print as print;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::core_snapshot;
use calcit_core::runner;
use calcit_core::snapshot;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

fn format_shape_member_type(annotation: &CalcitTypeAnnotation) -> String {
  format_type_query_annotation(annotation).unwrap_or_else(|_| annotation.describe())
}

fn applied_type_args(annotation: &CalcitTypeAnnotation) -> &[Arc<CalcitTypeAnnotation>] {
  match annotation {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.as_slice()
    }
    _ => &[],
  }
}

fn substitute_shape_type(
  annotation: &Arc<CalcitTypeAnnotation>,
  generics: &[Arc<str>],
  args: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  if generics.is_empty() || args.is_empty() || generics.len() != args.len() {
    return annotation.clone();
  }
  let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = generics.iter().cloned().zip(args.iter().cloned()).collect();
  annotation.substitute_type_vars(&bindings)
}

fn extract_type_shape(annotation: &CalcitTypeAnnotation) -> Option<TypeShape> {
  let args = applied_type_args(annotation);

  if let Some(struct_def) = annotation.resolve_to_struct() {
    let generics = if args.is_empty() {
      struct_def.generics.iter().map(|g| g.to_string()).collect()
    } else {
      vec![]
    };
    let fields = struct_def
      .declaration_fields()
      .iter()
      .filter_map(|field_tag| {
        let idx = struct_def.index_of(field_tag.ref_str())?;
        let field_type = struct_def.field_types.get(idx)?;
        let instantiated = substitute_shape_type(field_type, struct_def.generics.as_slice(), args);
        Some(StructFieldShape {
          name: format!(":{}", field_tag.ref_str()),
          r#type: format_shape_member_type(instantiated.as_ref()),
        })
      })
      .collect();
    return Some(TypeShape::Struct { generics, fields });
  }

  if let Some(enum_def) = annotation.resolve_to_enum() {
    let generics = if args.is_empty() {
      enum_def.generics().iter().map(|g| g.to_string()).collect()
    } else {
      vec![]
    };
    let variants = enum_def
      .variants_in_declaration_order()
      .into_iter()
      .map(|variant| {
        let payload_types = variant
          .payload_types()
          .iter()
          .map(|payload| {
            let instantiated = substitute_shape_type(payload, enum_def.generics(), args);
            format_shape_member_type(instantiated.as_ref())
          })
          .collect();
        EnumVariantShape {
          tag: format!(":{}", variant.tag.ref_str()),
          payload_types,
        }
      })
      .collect();
    return Some(TypeShape::Enum { generics, variants });
  }

  let union_def = match annotation {
    CalcitTypeAnnotation::Union(u) => Some(u.clone()),
    _ => annotation.resolve_to_union(),
  };
  if let Some(union_def) = union_def {
    let members = union_def
      .members()
      .into_iter()
      .map(|member| format_shape_member_type(member.as_ref()))
      .collect();
    return Some(TypeShape::Union { members });
  }

  None
}

fn target_trait_def(annotation: &CalcitTypeAnnotation) -> Option<&Arc<calcit_core::calcit::CalcitTrait>> {
  match annotation {
    CalcitTypeAnnotation::DynTrait(trait_def) => Some(trait_def),
    CalcitTypeAnnotation::TraitSet(traits) => traits.first(),
    _ => None,
  }
}

fn type_query_kind(annotation: &CalcitTypeAnnotation, shape: Option<&TypeShape>) -> Option<&'static str> {
  if target_trait_def(annotation).is_some() {
    return Some("trait");
  }
  if let Some(shape) = shape {
    return Some(match shape {
      TypeShape::Struct { .. } => "struct",
      TypeShape::Enum { .. } => "enum",
      TypeShape::Union { .. } => "union",
    });
  }
  match annotation {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::OpenFamily(_) => None,
    _ => Some("builtin"),
  }
}

fn find_trait_implementors(snapshot: &snapshot::Snapshot, target_trait: &calcit_core::calcit::CalcitTrait) -> Vec<String> {
  use calcit_core::calcit::DYNAMIC_TYPE;

  let target_label = target_trait.origin_label();
  let mut implementors = BTreeSet::new();

  let builtin_candidates: [(&str, CalcitTypeAnnotation); 17] = [
    ("Any", CalcitTypeAnnotation::Any),
    ("Bool", CalcitTypeAnnotation::Bool),
    ("BufList", CalcitTypeAnnotation::BufList(DYNAMIC_TYPE.clone())),
    ("Buffer", CalcitTypeAnnotation::Buffer),
    ("CirruQuote", CalcitTypeAnnotation::CirruQuote),
    ("Fn", CalcitTypeAnnotation::DynFn),
    ("List", CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())),
    ("Map", CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
    ("Nil", CalcitTypeAnnotation::Nil),
    ("Number", CalcitTypeAnnotation::Number),
    ("Ref", CalcitTypeAnnotation::from_tag_name("Ref")),
    ("Set", CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone())),
    ("String", CalcitTypeAnnotation::String),
    ("Symbol", CalcitTypeAnnotation::Symbol),
    ("Tag", CalcitTypeAnnotation::Tag),
    ("Tuple", CalcitTypeAnnotation::Tuple(Arc::new(vec![DYNAMIC_TYPE.clone()]))),
    ("Unit", CalcitTypeAnnotation::Unit),
  ];

  for (name, ty) in &builtin_candidates {
    if runner::preprocess::static_implemented_traits(ty)
      .is_some_and(|traits| traits.iter().any(|trait_name| trait_name == &target_label))
    {
      implementors.insert((*name).to_owned());
    }
  }

  for (namespace, file) in &snapshot.files {
    if namespace == "calcit.$meta" {
      continue;
    }
    for (def_name, entry) in &file.defs {
      if def_name.starts_with('&') || !is_nominal_type_definition_entry(entry) {
        continue;
      }
      let qualified = format!("{namespace}/{def_name}");
      let type_ref = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(vec![]));
      if runner::preprocess::static_implemented_traits(&type_ref)
        .is_some_and(|traits| traits.iter().any(|trait_name| trait_name == &target_label))
      {
        implementors.insert(qualified);
      }
    }
  }

  implementors.into_iter().collect()
}

fn core_entry_is_trait(core: &snapshot::Snapshot, def_name: &str) -> bool {
  core
    .files
    .get(calcit_core::calcit::CORE_NS)
    .and_then(|file| file.defs.get(def_name))
    .is_some_and(is_trait_definition_entry)
}

fn core_entry_is_nominal_or_alias(core: &snapshot::Snapshot, def_name: &str) -> bool {
  core
    .files
    .get(calcit_core::calcit::CORE_NS)
    .and_then(|file| file.defs.get(def_name))
    .is_some_and(is_nominal_or_alias_type_entry)
}

fn type_expr_needs_project_snapshot(core: &snapshot::Snapshot, trimmed: &str) -> bool {
  for raw_token in trimmed.split_whitespace() {
    let token = raw_token.trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'));
    let token = token.trim_start_matches('\'');
    if token.is_empty() || token.starts_with(':') || token.starts_with('$') {
      continue;
    }
    if let Some((ns, _)) = token.split_once('/') {
      if !is_core_namespace(ns) {
        return true;
      }
      continue;
    }
    if token.starts_with(|c: char| c.is_ascii_uppercase())
      && CalcitTypeAnnotation::canonical_type_symbol_name(token).is_none()
      && !core_entry_is_nominal_or_alias(core, token)
    {
      return true;
    }
  }
  false
}

fn load_snapshot_for_type_query(
  input_path: &str,
  target: &str,
  entry: Option<&str>,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  let core = core_snapshot()?;
  match definition_type_query_target(target) {
    Some((namespace, def_name)) if is_core_namespace(namespace) => {
      if core_entry_is_trait(core, def_name) && Path::new(input_path).exists() {
        load_snapshot_with_entry(input_path, entry).map(Cow::Owned)
      } else {
        Ok(Cow::Borrowed(core))
      }
    }
    Some(_) => load_snapshot_with_entry(input_path, entry).map(Cow::Owned),
    None => {
      let trimmed = target.trim();
      let needs_project_snapshot = if !trimmed.chars().any(char::is_whitespace) {
        if parse_type_annotation_query(trimmed).is_ok() {
          false
        } else if is_bare_type_identifier(trimmed) {
          core_entry_is_trait(core, trimmed) || !core_entry_is_nominal_or_alias(core, trimmed)
        } else {
          false
        }
      } else {
        type_expr_needs_project_snapshot(core, trimmed)
      };
      if needs_project_snapshot && Path::new(input_path).exists() {
        load_snapshot_with_entry(input_path, entry).map(Cow::Owned)
      } else {
        Ok(Cow::Borrowed(core))
      }
    }
  }
}

fn format_compact_method_signature(method: &ContextMethod) -> String {
  let mut sig = String::new();
  if !method.generics.is_empty() {
    let generics = method.generics.iter().map(|name| format!("'{name}")).collect::<Vec<_>>();
    let _ = write!(&mut sig, "for<{}> ", generics.join(", "));
  }
  if let (Some(args), Some(result)) = (&method.parameter_types, &method.return_type) {
    let mut parameters = args.clone();
    if let Some(rest) = &method.rest_type {
      parameters.push(format!("...{rest}"));
    }
    let _ = write!(&mut sig, "({}) -> {result}", parameters.join(", "));
  } else {
    sig.push('-');
  }
  sig
}

fn render_compact_type_query_methods(methods: &[ContextMethod]) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "Count: {}\n", methods.len());
  let _ = writeln!(&mut out, "| Method | Signature | Status | Origin |");
  let _ = writeln!(&mut out, "| --- | --- | --- | --- |");
  for method in methods {
    let sig = format_compact_method_signature(method);
    let _ = writeln!(
      &mut out,
      "| `{}` | `{}` | {} | `{}` |",
      method.name, sig, method.status, method.origin
    );
  }
  out
}

pub(in super::super) fn handle_type(input_path: &str, opts: &QueryTypeCommand, entry: Option<&str>) -> Result<(), String> {
  let format = parse_query_render_format(&opts.format)?;
  let snapshot = load_snapshot_for_type_query(input_path, &opts.target, entry)?;
  prepare_program_for_type_query(&snapshot)?;
  let (annotation, source) = resolve_type_query_target(&snapshot, &opts.target)?;
  let rendered_type = format_type_query_annotation(annotation.as_ref())?;
  let shape = extract_type_shape(annotation.as_ref());
  let trait_def = target_trait_def(annotation.as_ref());
  let kind = type_query_kind(annotation.as_ref(), shape.as_ref());
  let traits = if trait_def.is_none() {
    runner::preprocess::static_implemented_traits(annotation.as_ref())
  } else {
    None
  };
  let requires = trait_def.and_then(|t| {
    if t.requires.is_empty() {
      None
    } else {
      let mut parents: Vec<String> = t.requires.iter().map(|parent| parent.origin_label()).collect();
      parents.sort();
      parents.dedup();
      Some(parents)
    }
  });
  let implementors = trait_def.map(|t| find_trait_implementors(&snapshot, t.as_ref()));

  let mut raw_methods = runner::preprocess::static_method_contracts(annotation.as_ref()).map(|items| {
    items
      .into_iter()
      .map(|(method, contract)| context_method(method, contract))
      .collect::<Vec<_>>()
  });
  if let Some(filter) = opts.filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let needle = filter.to_ascii_lowercase();
    if let Some(methods) = raw_methods.as_mut() {
      methods.retain(|method| method.name.to_ascii_lowercase().contains(&needle));
    }
  }

  let method_fingerprint = method_contract_fingerprint(&raw_methods)?;
  let source_revision = definition_type_query_target(&opts.target)
    .and_then(|(namespace, definition)| snapshot.files.get(namespace).and_then(|file| file.defs.get(definition)))
    .map(snapshot::definition_revision)
    .transpose()?
    .unwrap_or_default();
  let revision = semantic_revision(&[&rendered_type, &method_fingerprint, &source_revision]);

  let structured_methods = raw_methods.as_ref().map(|items| {
    items
      .iter()
      .cloned()
      .map(|method| {
        if opts.compact {
          TypeQueryMethod::Compact(CompactTypeMethod::from(method))
        } else {
          TypeQueryMethod::Full(method)
        }
      })
      .collect::<Vec<_>>()
  });

  let data = TypeQueryData {
    target: opts.target.clone(),
    canonical_type: rendered_type,
    resolved_from: source,
    kind,
    traits,
    shape,
    requires,
    implementors,
    methods: structured_methods,
  };
  let diagnostics = vec![];

  if format != QueryRenderFormat::Human {
    let envelope = SemanticQueryEnvelope {
      schema_version: 1,
      command: "query.type",
      revision,
      data,
      diagnostics,
      next: vec![],
    };
    return emit_query_structured(&envelope, format, "type query result");
  }

  if let Some(kind) = data.kind {
    println!(
      "# Type\n\n- Resolved from: `{}`\n- Kind: `{kind}`\n- Revision: `{revision}`\n",
      data.resolved_from
    );
  } else {
    println!("# Type\n\n- Resolved from: `{}`\n- Revision: `{revision}`\n", data.resolved_from);
  }
  print!("{}", markdown_fenced_block("cirru", &data.canonical_type));

  if let Some(shape) = &data.shape {
    println!("\n## Shape\n");
    match shape {
      TypeShape::Struct { generics, fields } => {
        if !generics.is_empty() {
          println!("- Generics: `{}`", generics.join(", "));
        }
        for field in fields {
          println!("- `{}`: `{}`", field.name, field.r#type);
        }
      }
      TypeShape::Enum { generics, variants } => {
        if !generics.is_empty() {
          println!("- Generics: `{}`", generics.join(", "));
        }
        for variant in variants {
          if variant.payload_types.is_empty() {
            println!("- `{}`", variant.tag);
          } else {
            println!("- `{}`: `({})`", variant.tag, variant.payload_types.join(", "));
          }
        }
      }
      TypeShape::Union { members } => {
        for member in members {
          println!("- `{member}`");
        }
      }
    }
  }

  if let Some(traits) = &data.traits
    && !traits.is_empty()
  {
    println!("\n## Traits\n");
    if opts.compact {
      println!("{}", traits.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", "));
    } else {
      for trait_name in traits {
        println!("- `{trait_name}`");
      }
    }
  }

  if let Some(requires) = &data.requires
    && !requires.is_empty()
  {
    println!("\n## Requires\n");
    for parent in requires {
      println!("- `{parent}`");
    }
  }

  if let Some(implementors) = &data.implementors {
    println!("\n## Implementors\n");
    if implementors.is_empty() {
      println!("_No static implementors found._");
    } else if opts.compact {
      println!("{}", implementors.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", "));
    } else {
      for imp in implementors {
        println!("- `{imp}`");
      }
    }
  }

  println!("\n## Methods\n");
  if !opts.compact {
    println!(
      "Call a method on a typed receiver. Each entry shows its origin, proof status and available type contract. A definition path is its implementation reference, not a second recommended call form. `open` or `ambiguous` does not prove a typed call; use `query def` for constructors and `docs read api-roles.md` for API roles.\n"
    );
  }
  match raw_methods {
    Some(methods) if methods.is_empty() => {
      if opts.filter.as_deref().is_some_and(|f| !f.trim().is_empty()) {
        println!("_No methods matched the filter._");
      } else {
        println!("_No methods registered for this type._");
      }
    }
    Some(methods) => {
      if opts.compact {
        print!("{}", render_compact_type_query_methods(&methods));
      } else {
        print!("{}", render_type_query_methods(&methods));
      }
    }
    None => {
      println!("_This type has no statically resolvable method metadata._");
    }
  }

  Ok(())
}
