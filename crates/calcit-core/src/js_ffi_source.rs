//! Definition-level JavaScript implementations shared by inline and file assets.

use crate::calcit::CalcitTypeAnnotation;
use crate::snapshot::{CodeEntry, SnapshotTarget, ffi_metadata_value, parse_ffi_target};
use cirru_edn::Edn;
use std::path::{Component, Path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsFfiSource {
  Inline(String),
  File { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFfiImplementation {
  pub source: JsFfiSource,
  pub modules: Vec<(String, String)>,
}

fn field<'a>(value: &'a Edn, name: &str) -> Option<&'a Edn> {
  ffi_metadata_value(value, name)
}

fn string_field(value: &Edn, name: &str) -> Result<Option<String>, String> {
  match field(value, name) {
    None => Ok(None),
    Some(Edn::Str(value)) => Ok(Some(value.to_string())),
    Some(other) => Err(format!("`:js :{name}` must be a string, got `{other}`")),
  }
}

pub fn parse_js_source(ffi: &Edn) -> Result<Option<JsFfiImplementation>, String> {
  let Some(js) = field(ffi, "js") else { return Ok(None) };
  if !matches!(js, Edn::Map(_) | Edn::Struct(_)) {
    return Err(format!("`:ffi :js` must be a map, got `{js}`"));
  }
  let inline = string_field(js, "inline")?;
  let file = string_field(js, "file")?;
  if field(js, "export").is_some() || field(js, "assets").is_some() {
    return Err("`:js :export` and `:assets` are unsupported; a JS file must contain one expression".to_owned());
  }
  let mut modules = match field(js, "modules") {
    None => vec![],
    Some(Edn::Map(entries)) => entries
      .0
      .iter()
      .map(|(alias, specifier)| {
        let Edn::Tag(alias) = alias else {
          return Err("`:js :modules` aliases must be tags".to_owned());
        };
        let Edn::Str(specifier) = specifier else {
          return Err("`:js :modules` specifiers must be strings".to_owned());
        };
        if !is_js_identifier(alias.ref_str())
          || matches!(
            alias.ref_str(),
            "await"
              | "break"
              | "case"
              | "catch"
              | "class"
              | "const"
              | "continue"
              | "debugger"
              | "default"
              | "delete"
              | "do"
              | "else"
              | "export"
              | "extends"
              | "false"
              | "finally"
              | "for"
              | "function"
              | "if"
              | "import"
              | "in"
              | "instanceof"
              | "let"
              | "new"
              | "null"
              | "return"
              | "super"
              | "switch"
              | "this"
              | "throw"
              | "true"
              | "try"
              | "typeof"
              | "var"
              | "void"
              | "while"
              | "with"
              | "yield"
          )
        {
          return Err(format!("invalid JS module alias `{alias}`"));
        }
        if !valid_module_specifier(specifier) {
          return Err(format!("JS module `{specifier}` must be a node: builtin or bare package specifier"));
        }
        Ok((alias.ref_str().to_owned(), specifier.to_string()))
      })
      .collect::<Result<Vec<_>, String>>()?,
    Some(_) => return Err("`:js :modules` must be a map of aliases to module specifiers".to_owned()),
  };
  modules.sort();
  let source = match (inline, file) {
    (Some(source), None) if !source.trim().is_empty() => JsFfiSource::Inline(source),
    (None, Some(path)) => {
      validate_resource_path(&path)?;
      JsFfiSource::File { path }
    }
    _ => return Err("`:ffi :js` requires exactly one of nonempty `:inline` or `:file`".to_owned()),
  };
  Ok(Some(JsFfiImplementation { source, modules }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsAbiPosition {
  Input,
  Output,
}

pub fn validate_js_source(ffi: &Edn, schema: &CalcitTypeAnnotation) -> Result<Option<JsFfiImplementation>, String> {
  validate_js_source_with(ffi, schema, &program_host_matches)
}

pub fn validate_js_source_in(
  ffi: &Edn,
  schema: &std::sync::Arc<CalcitTypeAnnotation>,
  ns: &str,
) -> Result<Option<JsFfiImplementation>, String> {
  validate_js_source_with(ffi, schema, &|value, target, position| {
    let qualified = crate::calcit::type_refs::qualify_namespace_type_refs(std::sync::Arc::new(value.clone()), ns);
    program_host_matches(&qualified, target, position)
  })
}

fn is_core_js_ffi_opaque_struct_ref(def_ref: Option<&str>) -> bool {
  matches!(def_ref, Some("calcit.core/JsCallable" | "calcit.core/JsValue"))
}

fn is_program_core_js_ffi_opaque(value: &CalcitTypeAnnotation) -> bool {
  match value {
    CalcitTypeAnnotation::Struct(struct_def, args) if args.is_empty() => {
      is_core_js_ffi_opaque_struct_ref(struct_def.definition_ref.as_deref())
    }
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      let trimmed = name.trim_start_matches('\'');
      if matches!(trimmed, "calcit.core/JsCallable" | "calcit.core/JsValue") {
        return true;
      }
      value
        .resolve_to_struct()
        .is_some_and(|struct_def| is_core_js_ffi_opaque_struct_ref(struct_def.definition_ref.as_deref()))
    }
    _ => false,
  }
}

fn program_host_matches(value: &CalcitTypeAnnotation, target: SnapshotTarget, position: JsAbiPosition) -> bool {
  if is_program_core_js_ffi_opaque(value) {
    return true;
  }
  if let Some((_, (ns, def))) = value.resolve_to_external_object_trait_with_ref() {
    return crate::program::lookup_def_ffi(&ns, &def).is_some_and(|host| ffi_host_target_matches(&host, target));
  }
  if position == JsAbiPosition::Input
    && let Some(union_def) = value.resolve_to_union().filter(|u| u.is_external_union())
    && let Some((ns, def)) = union_def.definition_ref().and_then(|r| r.rsplit_once('/'))
  {
    return union_def.checked_members().is_ok()
      && union_def.effective_external_target().is_none_or(|inferred| inferred == target)
      && crate::program::lookup_def_ffi(ns, def).is_some_and(|host| ffi_external_union_target_matches(&host, target));
  }
  false
}

pub(crate) fn validate_js_source_with(
  ffi: &Edn,
  schema: &CalcitTypeAnnotation,
  external_object: &impl Fn(&CalcitTypeAnnotation, SnapshotTarget, JsAbiPosition) -> bool,
) -> Result<Option<JsFfiImplementation>, String> {
  let Some(source) = parse_js_source(ffi)? else { return Ok(None) };
  let target = match parse_ffi_target(ffi)? {
    Some(SnapshotTarget::Browser) if source.modules.iter().any(|(_, module)| module.starts_with("node:")) => {
      return Err("`:js :modules` node: imports require the node target".to_owned());
    }
    Some(target @ (SnapshotTarget::Browser | SnapshotTarget::Node)) => target,
    None => return Err("`:ffi :js` requires an explicit browser or node target".to_owned()),
    Some(target) => return Err(format!("`:ffi :js` cannot target {target:?}; use browser or node")),
  };
  let CalcitTypeAnnotation::Fn(signature) = schema else {
    return Err("`:ffi :js` requires an explicit Fn schema".to_owned());
  };
  if !signature.features.iter().any(|feature| feature.ref_str() == "js-ffi") {
    return Err("`:ffi :js` requires `:js-ffi` in the Fn schema features".to_owned());
  }
  if !signature.generics.is_empty() || signature.rest_type.is_some() || signature.is_async_invocation() {
    return Err("`:ffi :js` does not yet support generic, rest, or async signatures".to_owned());
  }
  for (index, argument) in signature.arg_types.iter().enumerate() {
    if !supported_abi_type(argument, target, JsAbiPosition::Input, external_object) {
      return Err(format!(
        "`:ffi :js` argument {} has unsupported ABI type `{}`",
        index + 1,
        argument.to_brief_string()
      ));
    }
  }
  if !supported_abi_type(&signature.return_type, target, JsAbiPosition::Output, external_object) {
    return Err(format!(
      "`:ffi :js` return has unsupported ABI type `{}`",
      signature.return_type.to_brief_string()
    ));
  }
  Ok(Some(source))
}

pub fn ffi_host_type_path<'a>(
  value: &'a CalcitTypeAnnotation,
  owner: &'a str,
  imports: &'a std::collections::HashMap<std::sync::Arc<str>, std::sync::Arc<crate::program::ImportRule>>,
  has_def: impl Fn(&str, &str) -> bool,
) -> Option<(&'a str, &'a str)> {
  use crate::program::ImportRule;
  let name = match value {
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => name.trim_start_matches('\''),
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => return traits[0].definition_ref.as_deref()?.split_once('/'),
    _ => return None,
  };
  if let Some((prefix, def)) = name.split_once('/') {
    if let Some(ImportRule::NsAs(target)) = imports.get(prefix).map(AsRef::as_ref)
      && !has_def(prefix, def)
    {
      return Some((target, def));
    }
    Some((prefix, def))
  } else if !has_def(owner, name)
    && let Some(ImportRule::NsReferDef(ns, def)) = imports.get(name).map(AsRef::as_ref)
  {
    Some((ns, def))
  } else {
    Some((owner, name))
  }
}

fn is_core_js_ffi_named_type_in(
  expected_def: &str,
  value: &CalcitTypeAnnotation,
  owner: &str,
  imports: &std::collections::HashMap<std::sync::Arc<str>, std::sync::Arc<crate::program::ImportRule>>,
  has_def: impl Fn(&str, &str) -> bool,
) -> bool {
  use crate::program::ImportRule;
  let qualified = format!("{}/{expected_def}", crate::calcit::CORE_NS);
  match value {
    CalcitTypeAnnotation::Struct(struct_def, args) if args.is_empty() => {
      struct_def.definition_ref.as_deref() == Some(qualified.as_str())
    }
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      let trimmed = name.trim_start_matches('\'');
      if let Some((prefix, def)) = trimmed.split_once('/') {
        let resolved_ns = match imports.get(prefix).map(AsRef::as_ref) {
          Some(ImportRule::NsAs(target)) if !has_def(prefix, def) => target.as_ref(),
          _ => prefix,
        };
        resolved_ns == crate::calcit::CORE_NS && def == expected_def
      } else if trimmed == expected_def {
        if has_def(owner, expected_def) {
          owner == crate::calcit::CORE_NS
        } else if let Some(ImportRule::NsReferDef(ns, def)) = imports.get(expected_def).map(AsRef::as_ref) {
          ns.as_ref() == crate::calcit::CORE_NS && def.as_ref() == expected_def
        } else {
          true
        }
      } else {
        false
      }
    }
    _ => false,
  }
}

pub fn is_core_js_callable_type_in(
  value: &CalcitTypeAnnotation,
  owner: &str,
  imports: &std::collections::HashMap<std::sync::Arc<str>, std::sync::Arc<crate::program::ImportRule>>,
  has_def: impl Fn(&str, &str) -> bool,
) -> bool {
  is_core_js_ffi_named_type_in("JsCallable", value, owner, imports, has_def)
}

pub fn is_core_js_ffi_opaque_type_in(
  value: &CalcitTypeAnnotation,
  owner: &str,
  imports: &std::collections::HashMap<std::sync::Arc<str>, std::sync::Arc<crate::program::ImportRule>>,
  has_def: impl Fn(&str, &str) -> bool,
) -> bool {
  is_core_js_ffi_named_type_in("JsCallable", value, owner, imports, &has_def)
    || is_core_js_ffi_named_type_in("JsValue", value, owner, imports, &has_def)
}

pub fn ffi_host_target_matches(ffi: &Edn, target: SnapshotTarget) -> bool {
  crate::snapshot::ffi_metadata_is_external_object(ffi)
    && parse_ffi_target(ffi).is_ok_and(|declared| declared.is_none_or(|value| value == target))
}

pub fn ffi_external_union_target_matches(ffi: &Edn, target: SnapshotTarget) -> bool {
  crate::snapshot::ffi_metadata_is_external_union(ffi)
    && parse_ffi_target(ffi).is_ok_and(|declared| declared.is_none_or(|value| value == target))
}

pub fn is_ffi_host_entry(entry: &CodeEntry, target: SnapshotTarget) -> bool {
  matches!(&entry.code, cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if head.as_ref() == "deftrait"))
    && entry.ffi.as_ref().is_some_and(|ffi| ffi_host_target_matches(ffi, target))
}

pub fn is_ffi_host_input_entry(entry: &CodeEntry, target: SnapshotTarget) -> bool {
  is_ffi_host_entry(entry, target)
    || (matches!(&entry.code, cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if head.as_ref() == "defunion"))
      && entry.ffi.as_ref().is_some_and(|ffi| ffi_external_union_target_matches(ffi, target)))
}

pub fn validate_js_definition_with(
  entry: &CodeEntry,
  external_object: &impl Fn(&CalcitTypeAnnotation, SnapshotTarget, JsAbiPosition) -> bool,
) -> Result<Option<JsFfiImplementation>, String> {
  let Some(ffi) = &entry.ffi else { return Ok(None) };
  let source = validate_js_source_with(ffi, entry.schema.as_ref(), external_object)?;
  if source.is_some()
    && !matches!(&entry.code, cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if head.as_ref() == "defn"))
  {
    return Err("`:ffi :js` requires a `defn` declaration".to_owned());
  }
  Ok(source)
}

fn supported_abi_type(
  value: &CalcitTypeAnnotation,
  target: SnapshotTarget,
  position: JsAbiPosition,
  external_object: &impl Fn(&CalcitTypeAnnotation, SnapshotTarget, JsAbiPosition) -> bool,
) -> bool {
  match value {
    CalcitTypeAnnotation::Bool
    | CalcitTypeAnnotation::Number
    | CalcitTypeAnnotation::String
    | CalcitTypeAnnotation::Unit
    | CalcitTypeAnnotation::Buffer
    | CalcitTypeAnnotation::JsObject => true,
    CalcitTypeAnnotation::Nullable(inner) | CalcitTypeAnnotation::JsPromise(inner) => {
      supported_abi_type(inner, target, position, external_object)
    }
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      matches!(name.trim_start_matches('\''), "calcit.core/JsCallable" | "calcit.core/JsValue")
        || external_object(value, target, position)
    }
    CalcitTypeAnnotation::Struct(struct_def, args) if args.is_empty() => {
      is_core_js_ffi_opaque_struct_ref(struct_def.definition_ref.as_deref())
    }
    CalcitTypeAnnotation::TraitSet(traits) if traits.len() == 1 => external_object(value, target, position),
    _ => false,
  }
}

pub fn validate_resource_path(path: &str) -> Result<(), String> {
  let resource = Path::new(path);
  if resource.is_absolute()
    || path.is_empty()
    || path.contains('\\')
    || path.contains(':')
    || path
      .split('/')
      .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    || resource.components().any(|component| !matches!(component, Component::Normal(_)))
    || !matches!(resource.extension().and_then(|value| value.to_str()), Some("js" | "mjs"))
  {
    return Err(format!(
      "JS FFI resource `{path}` must be a module-root-relative .js/.mjs path without traversal"
    ));
  }
  Ok(())
}

fn is_js_identifier(value: &str) -> bool {
  let mut chars = value.chars();
  matches!(chars.next(), Some(c) if c == '_' || c == '$' || c.is_ascii_alphabetic())
    && chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

fn valid_module_specifier(value: &str) -> bool {
  if let Some(builtin) = value.strip_prefix("node:") {
    return !builtin.is_empty()
      && !builtin.contains(['\\', ':'])
      && !builtin.chars().any(char::is_whitespace)
      && builtin.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
  }
  matches!(value.chars().next(), Some('@') | Some('a'..='z') | Some('A'..='Z'))
    && !value.contains(['\\', ':'])
    && !value.chars().any(char::is_whitespace)
    && value.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitFnTypeAnnotation, SchemaKind};
  use cirru_edn::EdnTag;
  use std::collections::HashSet;
  use std::sync::Arc;

  fn ffi(js: Edn) -> Edn {
    Edn::map_from_iter([(Edn::tag("target"), Edn::tag("node")), (Edn::tag("js"), js)])
  }

  #[test]
  fn parses_inline_and_file_sources() {
    let inline = ffi(Edn::map_from_iter([(Edn::tag("inline"), Edn::str("(x) => x + 1"))]));
    assert_eq!(
      parse_js_source(&inline).unwrap(),
      Some(JsFfiImplementation {
        source: JsFfiSource::Inline("(x) => x + 1".to_owned()),
        modules: vec![]
      })
    );

    let file = ffi(Edn::map_from_iter([(Edn::tag("file"), Edn::str("js/math.mjs"))]));
    assert_eq!(
      parse_js_source(&file).unwrap(),
      Some(JsFfiImplementation {
        source: JsFfiSource::File {
          path: "js/math.mjs".to_owned()
        },
        modules: vec![]
      })
    );
  }

  #[test]
  fn rejects_ambiguous_or_escaping_files() {
    for path in ["../secret.mjs", "/tmp/file.mjs", "js/../../file.mjs", "file.txt", ""] {
      let file = ffi(Edn::map_from_iter([(Edn::tag("file"), Edn::str(path))]));
      assert!(parse_js_source(&file).is_err(), "path should fail: {path}");
    }
    let both = ffi(Edn::map_from_iter([
      (Edn::tag("inline"), Edn::str("() => 1")),
      (Edn::tag("file"), Edn::str("js/file.mjs")),
    ]));
    assert!(parse_js_source(&both).is_err());
    let legacy = ffi(Edn::map_from_iter([
      (Edn::tag("file"), Edn::str("js/file.mjs")),
      (Edn::tag("export"), Edn::str("run")),
    ]));
    assert!(parse_js_source(&legacy).is_err());
  }

  #[test]
  fn explicit_modules_reject_relative_paths() {
    let source = |specifier| {
      ffi(Edn::map_from_iter([
        (Edn::tag("file"), Edn::str("js/file.js")),
        (Edn::tag("modules"), Edn::map_from_iter([(Edn::tag("path"), Edn::str(specifier))])),
      ]))
    };
    assert_eq!(
      parse_js_source(&source("node:path")).unwrap(),
      Some(JsFfiImplementation {
        source: JsFfiSource::File {
          path: "js/file.js".to_owned()
        },
        modules: vec![("path".to_owned(), "node:path".to_owned())],
      })
    );
    for specifier in [
      "./helper.js",
      "../helper.js",
      "/tmp/helper.js",
      "file:///tmp/helper.js",
      "https://example.com/x.js",
      "node:",
      "#private",
    ] {
      assert!(parse_js_source(&source(specifier)).is_err(), "specifier should fail: {specifier}");
    }
  }

  #[test]
  fn source_requires_lexical_feature_and_supported_abi() {
    let source = ffi(Edn::map_from_iter([(Edn::tag("inline"), Edn::str("(x) => x + 1"))]));
    let signature = |features: HashSet<EdnTag>, argument: CalcitTypeAnnotation| {
      CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(argument)],
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(features),
      }))
    };
    assert!(validate_js_source(&source, &CalcitTypeAnnotation::Dynamic).is_err());
    assert!(validate_js_source(&source, &signature(HashSet::new(), CalcitTypeAnnotation::Number)).is_err());
    let features = HashSet::from([EdnTag::new("js-ffi")]);
    assert!(
      validate_js_source(
        &source,
        &signature(features.clone(), CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))
      )
      .is_err()
    );
    assert!(
      validate_js_source(&source, &signature(features, CalcitTypeAnnotation::Number))
        .unwrap()
        .is_some()
    );
    let native = Edn::map_from_iter([
      (Edn::tag("target"), Edn::tag("native")),
      (Edn::tag("js"), Edn::map_from_iter([(Edn::tag("inline"), Edn::str("(x) => x"))])),
    ]);
    assert!(
      validate_js_source(
        &native,
        &signature(HashSet::from([EdnTag::new("js-ffi")]), CalcitTypeAnnotation::Number)
      )
      .is_err()
    );
  }

  #[test]
  fn js_callable_abi_requires_core_nominal_identity() {
    let source = ffi(Edn::map_from_iter([(Edn::tag("inline"), Edn::str("(f) => 1"))]));
    let features = HashSet::from([EdnTag::new("js-ffi")]);
    let sig_with = |arg: CalcitTypeAnnotation| {
      CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(arg)],
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(features.clone()),
      }))
    };
    let bare = sig_with(CalcitTypeAnnotation::TypeRef(Arc::from("JsCallable"), Arc::new(vec![])));
    let qualified = sig_with(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsCallable"), Arc::new(vec![])));
    let imports = std::collections::HashMap::new();

    // Unshadowed bare `JsCallable` resolves to `calcit.core/JsCallable` and is accepted.
    assert!(
      validate_js_source_with(&source, &bare, &|ty, _, _| {
        is_core_js_callable_type_in(ty, "app.main", &imports, |_, _| false)
      })
      .unwrap()
      .is_some()
    );

    // Shadowed local `app.main/JsCallable` must NOT be accepted as `calcit.core/JsCallable`.
    assert!(
      validate_js_source_with(&source, &bare, &|ty, _, _| {
        is_core_js_callable_type_in(ty, "app.main", &imports, |ns, def| ns == "app.main" && def == "JsCallable")
      })
      .is_err()
    );

    // Explicitly qualified `calcit.core/JsCallable` is still accepted even when shadowed locally.
    assert!(
      validate_js_source_with(&source, &qualified, &|ty, _, _| {
        is_core_js_callable_type_in(ty, "app.main", &imports, |ns, def| ns == "app.main" && def == "JsCallable")
      })
      .unwrap()
      .is_some()
    );
  }

  #[test]
  fn buffer_abi_is_supported_in_input_and_output_positions() {
    let source = ffi(Edn::map_from_iter([(Edn::tag("inline"), Edn::str("(buf) => buf"))]));
    let features = HashSet::from([EdnTag::new("js-ffi")]);
    let make_sig = |arg: CalcitTypeAnnotation, ret: CalcitTypeAnnotation| {
      CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(arg)],
        return_type: Arc::new(ret),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(features.clone()),
      }))
    };

    assert!(
      validate_js_source(&source, &make_sig(CalcitTypeAnnotation::Buffer, CalcitTypeAnnotation::Buffer))
        .unwrap()
        .is_some()
    );
    assert!(
      validate_js_source(
        &source,
        &make_sig(
          CalcitTypeAnnotation::Nullable(Arc::new(CalcitTypeAnnotation::Buffer)),
          CalcitTypeAnnotation::JsPromise(Arc::new(CalcitTypeAnnotation::Buffer))
        )
      )
      .unwrap()
      .is_some()
    );
  }
}
