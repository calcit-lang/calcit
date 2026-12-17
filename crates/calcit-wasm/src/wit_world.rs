//! Automatic WIT world assembly for generic `defwasm-import` interfaces.
//!
//! Converts validated Canonical ABI `defwasm-import` adapters (`CabiImportAdapter`)
//! into `wit_parser` packages, interfaces, nominal types, resources, and world
//! imports so `calcit wasi --world http` can package components directly against
//! standard WASI / wasmCloud capability interfaces (`wasi:logging/logging`,
//! `wasi:config/store`, `wasi:keyvalue/store`, `wasmcloud:messaging/consumer`,
//! and custom WIT interfaces) without requiring `--emit-core` or handwritten WIT.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use calcit_core::calcit::CalcitNumericRefinement;
use wit_parser::{
  Case, Docs, Enum, EnumCase, Field, Function, FunctionKind, Handle, Interface, InterfaceId, Package, PackageName, Param, Record,
  Resolve, Result_, Span, Stability, Tuple, Type, TypeDef, TypeDefKind, TypeId, TypeOwner, Variant, WorldId, WorldItem, WorldKey,
};

use crate::perceus_component::{CabiImportAdapter, CabiType};

/// Parsed WIT interface path `<namespace>:<package>/<interface>[@<semver>]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedWitInterface {
  pub(crate) namespace: String,
  pub(crate) package: String,
  pub(crate) interface: String,
  pub(crate) version: Option<semver::Version>,
}

impl ParsedWitInterface {
  pub(crate) fn package_name(&self) -> PackageName {
    PackageName {
      namespace: self.namespace.clone(),
      name: self.package.clone(),
      version: self.version.clone(),
    }
  }
}

/// Parsed WIT canonical function symbol inside an imported interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedWitSymbol<'a> {
  Freestanding { name: &'a str },
  Constructor { resource: &'a str },
  Method { resource: &'a str, method: &'a str },
  Static { resource: &'a str, method: &'a str },
}

/// Parse and validate a WIT interface path `<namespace>:<package>/<interface>[@<semver>]`.
pub(crate) fn parse_wit_interface_path(module: &str) -> Result<ParsedWitInterface, String> {
  if module.is_empty()
    || module.chars().any(char::is_whitespace)
    || module.contains('#')
    || module.contains('[')
    || module.contains(']')
  {
    return Err(format!(
      "invalid WIT interface `{module}`; expected `<namespace>:<package>/<interface>[@<semver>]`"
    ));
  }
  let (path, version) = match module.split_once('@') {
    Some((lhs, ver_str)) => {
      if ver_str.contains('@') || ver_str.is_empty() {
        return Err(format!(
          "invalid WIT interface version in `{module}`; expected valid semver after `@`"
        ));
      }
      let ver = semver::Version::parse(ver_str).map_err(|e| format!("invalid WIT semver `{ver_str}` in `{module}`: {e}"))?;
      (lhs, Some(ver))
    }
    None => (module, None),
  };
  let Some((pkg_part, iface_part)) = path.split_once('/') else {
    return Err(format!(
      "invalid WIT interface `{module}`; expected `<namespace>:<package>/<interface>[@<semver>]`"
    ));
  };
  if iface_part.contains('/') || iface_part.contains(':') {
    return Err(format!(
      "invalid WIT interface `{module}`; expected `<namespace>:<package>/<interface>[@<semver>]`"
    ));
  }
  let Some((ns_part, pkg_name)) = pkg_part.split_once(':') else {
    return Err(format!(
      "invalid WIT interface `{module}`; expected `<namespace>:<package>/<interface>[@<semver>]`"
    ));
  };
  if pkg_name.contains(':') {
    return Err(format!(
      "invalid WIT interface `{module}`; expected `<namespace>:<package>/<interface>[@<semver>]`"
    ));
  }
  wit_parser::validate_id(ns_part).map_err(|e| format!("invalid WIT namespace `{ns_part}` in `{module}`: {e}"))?;
  wit_parser::validate_id(pkg_name).map_err(|e| format!("invalid WIT package `{pkg_name}` in `{module}`: {e}"))?;
  wit_parser::validate_id(iface_part).map_err(|e| format!("invalid WIT interface `{iface_part}` in `{module}`: {e}"))?;
  Ok(ParsedWitInterface {
    namespace: ns_part.to_owned(),
    package: pkg_name.to_owned(),
    interface: iface_part.to_owned(),
    version,
  })
}

/// Parse and validate a WIT canonical import function symbol.
pub(crate) fn parse_wit_import_symbol(symbol: &str) -> Result<ParsedWitSymbol<'_>, String> {
  if let Some(res) = symbol.strip_prefix("[constructor]") {
    wit_parser::validate_id(res).map_err(|e| format!("invalid WIT resource constructor symbol `{symbol}`: {e}"))?;
    return Ok(ParsedWitSymbol::Constructor { resource: res });
  }
  if let Some(rest) = symbol.strip_prefix("[method]") {
    let Some((res, method)) = rest.split_once('.') else {
      return Err(format!(
        "invalid WIT resource method symbol `{symbol}`; expected `[method]<resource>.<method>`"
      ));
    };
    if method.contains('.') {
      return Err(format!(
        "invalid WIT resource method symbol `{symbol}`; expected `[method]<resource>.<method>`"
      ));
    }
    wit_parser::validate_id(res).map_err(|e| format!("invalid WIT resource name `{res}` in `{symbol}`: {e}"))?;
    wit_parser::validate_id(method).map_err(|e| format!("invalid WIT method name `{method}` in `{symbol}`: {e}"))?;
    return Ok(ParsedWitSymbol::Method { resource: res, method });
  }
  if let Some(rest) = symbol.strip_prefix("[static]") {
    let Some((res, method)) = rest.split_once('.') else {
      return Err(format!(
        "invalid WIT resource static symbol `{symbol}`; expected `[static]<resource>.<method>`"
      ));
    };
    if method.contains('.') {
      return Err(format!(
        "invalid WIT resource static symbol `{symbol}`; expected `[static]<resource>.<method>`"
      ));
    }
    wit_parser::validate_id(res).map_err(|e| format!("invalid WIT resource name `{res}` in `{symbol}`: {e}"))?;
    wit_parser::validate_id(method).map_err(|e| format!("invalid WIT static method name `{method}` in `{symbol}`: {e}"))?;
    return Ok(ParsedWitSymbol::Static { resource: res, method });
  }
  if symbol.starts_with('[') {
    return Err(format!(
      "unsupported WIT canonical import symbol `{symbol}`; expected a freestanding function name or `[constructor]`/`[method]`/`[static]` member"
    ));
  }
  wit_parser::validate_id(symbol).map_err(|e| format!("invalid WIT function name `{symbol}`: {e}"))?;
  Ok(ParsedWitSymbol::Freestanding { name: symbol })
}

/// Validate that a `CabiType` is representable in a WIT value position.
fn validate_wit_value_type(ty: &CabiType, context: &str) -> Result<(), String> {
  match ty {
    CabiType::Unit => Err(format!(
      "{context}: `Unit` is only allowed as a function return type or `Result` ok/err payload in WIT"
    )),
    CabiType::Bool | CabiType::Char | CabiType::Number | CabiType::Numeric(_) | CabiType::String | CabiType::Buffer => Ok(()),
    CabiType::List(inner) | CabiType::Option(inner) => validate_wit_value_type(inner, context),
    CabiType::Tuple(items) => {
      if items.is_empty() {
        return Err(format!("{context}: WIT tuple must have at least one element"));
      }
      for item in items {
        validate_wit_value_type(item, context)?;
      }
      Ok(())
    }
    CabiType::Result(ok, err) => {
      if !matches!(ok.as_ref(), CabiType::Unit) {
        validate_wit_value_type(ok, context)?;
      }
      if !matches!(err.as_ref(), CabiType::Unit) {
        validate_wit_value_type(err, context)?;
      }
      Ok(())
    }
    CabiType::Struct { base_key, wit_fields, .. } => {
      if wit_fields.is_empty() {
        return Err(format!("{context}: WIT record `{base_key}` must declare at least one field"));
      }
      for (tag, field_ty) in wit_fields {
        let field_name = wit_kebab_ident(tag.ref_str(), "field");
        wit_parser::validate_id(&field_name)
          .map_err(|e| format!("{context}: invalid WIT record field `{}` in `{base_key}`: {e}", tag.ref_str()))?;
        validate_wit_value_type(field_ty, context)?;
      }
      Ok(())
    }
    CabiType::Enum {
      base_key, wit_variants, ..
    } => {
      if wit_variants.is_empty() {
        return Err(format!("{context}: WIT enum/variant `{base_key}` must declare at least one case"));
      }
      for (tag, payloads) in wit_variants {
        let case_name = wit_kebab_ident(tag.ref_str(), "case");
        wit_parser::validate_id(&case_name)
          .map_err(|e| format!("{context}: invalid WIT case `{}` in `{base_key}`: {e}", tag.ref_str()))?;
        for pt in payloads {
          validate_wit_value_type(pt, context)?;
        }
      }
      Ok(())
    }
    CabiType::Resource { interface, resource, .. } => {
      parse_wit_interface_path(interface)?;
      wit_parser::validate_id(resource).map_err(|e| format!("{context}: invalid WIT resource name `{resource}`: {e}"))?;
      Ok(())
    }
  }
}

/// Validate a custom `defwasm-import` adapter for automatic WIT world assembly.
pub(crate) fn validate_custom_wit_import(owner: &str, adapter: &CabiImportAdapter) -> Result<(), String> {
  parse_wit_interface_path(&adapter.module)?;
  let sym = parse_wit_import_symbol(&adapter.symbol)?;
  let context = format!("`{owner}` (`{}#{}`)", adapter.module, adapter.symbol);

  for (idx, (p_ty, _)) in adapter.params.iter().enumerate() {
    validate_wit_value_type(p_ty, &format!("{context} parameter {idx}"))?;
  }
  if !matches!(adapter.result.0, CabiType::Unit) {
    validate_wit_value_type(&adapter.result.0, &format!("{context} return type"))?;
  }

  match sym {
    ParsedWitSymbol::Constructor { resource } => match &adapter.result.0 {
      CabiType::Resource {
        interface,
        resource: ret_res,
        owned: true,
        ..
      } if interface == &adapter.module && ret_res == resource => Ok(()),
      _ => Err(format!(
        "{context}: WIT resource constructor must return owned resource `{resource}` from `{}`",
        adapter.module
      )),
    },
    ParsedWitSymbol::Method { resource, .. } => match adapter.params.first().map(|(t, _)| t) {
      Some(CabiType::Resource {
        interface,
        resource: p0_res,
        owned: false,
        ..
      }) if interface == &adapter.module && p0_res == resource => Ok(()),
      _ => Err(format!(
        "{context}: WIT resource method must take borrowed resource `{resource}` from `{}` as parameter 0",
        adapter.module
      )),
    },
    ParsedWitSymbol::Static { .. } | ParsedWitSymbol::Freestanding { .. } => Ok(()),
  }
}

/// Convert an arbitrary Calcit identifier (PascalCase, camelCase, snake_case, kebab-case)
/// into a valid lowercase WIT kebab-case identifier.
fn wit_kebab_ident(raw: &str, fallback: &str) -> String {
  let short = raw.rsplit_once('/').map_or(raw, |(_, name)| name);
  let mut out = String::with_capacity(short.len() + 4);
  let chars: Vec<char> = short.chars().collect();
  for (i, &ch) in chars.iter().enumerate() {
    if ch.is_ascii_uppercase() {
      if i > 0 {
        let prev = chars[i - 1];
        let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if (prev.is_ascii_lowercase() || prev.is_ascii_digit() || (prev.is_ascii_uppercase() && next_lower))
          && !out.ends_with('-')
          && !out.is_empty()
        {
          out.push('-');
        }
      }
      out.push(ch.to_ascii_lowercase());
    } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
      out.push(ch);
    } else if !out.is_empty() && !out.ends_with('-') {
      out.push('-');
    }
  }
  while out.ends_with('-') {
    out.pop();
  }
  if out.is_empty() {
    return fallback.to_owned();
  }
  if !out.as_bytes()[0].is_ascii_alphabetic() {
    out = format!("{fallback}-{out}");
  }
  if wit_parser::validate_id(&out).is_ok() {
    out
  } else {
    fallback.to_owned()
  }
}

fn ensure_unique_wit_name(base: &str, used: &mut HashSet<String>) -> String {
  if used.insert(base.to_owned()) {
    return base.to_owned();
  }
  for idx in 2u32.. {
    let candidate = format!("{base}-v{idx}");
    if used.insert(candidate.clone()) {
      return candidate;
    }
  }
  unreachable!("exhausted u32 suffix space")
}

fn collect_cabi_resource_refs(ty: &CabiType, out: &mut BTreeSet<(String, String)>) {
  match ty {
    CabiType::Resource { interface, resource, .. } => {
      out.insert((interface.clone(), resource.clone()));
    }
    CabiType::List(inner) | CabiType::Option(inner) => collect_cabi_resource_refs(inner, out),
    CabiType::Tuple(items) => {
      for item in items {
        collect_cabi_resource_refs(item, out);
      }
    }
    CabiType::Result(ok, err) => {
      collect_cabi_resource_refs(ok, out);
      collect_cabi_resource_refs(err, out);
    }
    CabiType::Struct { wit_fields, .. } => {
      for (_, ft) in wit_fields {
        collect_cabi_resource_refs(ft, out);
      }
    }
    CabiType::Enum { wit_variants, .. } => {
      for (_, payloads) in wit_variants {
        for pt in payloads {
          collect_cabi_resource_refs(pt, out);
        }
      }
    }
    CabiType::Unit
    | CabiType::Bool
    | CabiType::Char
    | CabiType::Number
    | CabiType::Numeric(_)
    | CabiType::String
    | CabiType::Buffer => {}
  }
}

fn ensure_interface_in_resolve(
  resolve: &mut Resolve,
  iface_by_id: &mut HashMap<String, InterfaceId>,
  module: &str,
) -> Result<InterfaceId, String> {
  if let Some(&existing) = iface_by_id.get(module) {
    return Ok(existing);
  }
  let parsed = parse_wit_interface_path(module)?;
  let pkg_name = parsed.package_name();
  let pkg_id = if let Some(&id) = resolve.package_names.get(&pkg_name) {
    id
  } else {
    let id = resolve.packages.alloc(Package {
      name: pkg_name.clone(),
      docs: Docs::default(),
      interfaces: Default::default(),
      worlds: Default::default(),
    });
    resolve.package_names.insert(pkg_name, id);
    id
  };

  if let Some(&existing_iface) = resolve.packages[pkg_id].interfaces.get(&parsed.interface) {
    iface_by_id.insert(module.to_owned(), existing_iface);
    return Ok(existing_iface);
  }

  let iface_id = resolve.interfaces.alloc(Interface {
    name: Some(parsed.interface.clone()),
    types: Default::default(),
    functions: Default::default(),
    docs: Docs::default(),
    stability: Stability::Unknown,
    package: Some(pkg_id),
    span: Span::default(),
    clone_of: None,
  });
  resolve.packages[pkg_id].interfaces.insert(parsed.interface, iface_id);
  iface_by_id.insert(module.to_owned(), iface_id);
  Ok(iface_id)
}

struct InterfaceTypeLowerer<'a> {
  resolve: &'a mut Resolve,
  iface_id: InterfaceId,
  iface_name: &'a str,
  resource_origins: &'a HashMap<(String, String), TypeId>,
  named_cache: HashMap<CabiType, TypeId>,
  resource_aliases: HashMap<(String, String), TypeId>,
  used_names: HashSet<String>,
}

impl<'a> InterfaceTypeLowerer<'a> {
  fn new(
    resolve: &'a mut Resolve,
    iface_id: InterfaceId,
    iface_name: &'a str,
    resource_origins: &'a HashMap<(String, String), TypeId>,
  ) -> Self {
    let used_names: HashSet<String> = resolve.interfaces[iface_id].types.keys().cloned().collect();
    Self {
      resolve,
      iface_id,
      iface_name,
      resource_origins,
      named_cache: HashMap::new(),
      resource_aliases: HashMap::new(),
      used_names,
    }
  }

  fn alloc_anon_type(&mut self, kind: TypeDefKind) -> TypeId {
    self.resolve.types.alloc(TypeDef {
      name: None,
      kind,
      owner: TypeOwner::None,
      docs: Docs::default(),
      stability: Stability::Unknown,
      span: Span::default(),
      external_id: None,
    })
  }

  fn resolve_local_resource_type(&mut self, res_iface: &str, res_name: &str) -> Result<TypeId, String> {
    let key = (res_iface.to_owned(), res_name.to_owned());
    let origin_id = *self
      .resource_origins
      .get(&key)
      .ok_or_else(|| format!("internal WIT assembly error: missing pre-registered resource `{res_iface}.{res_name}`"))?;
    if res_iface == self.iface_name {
      return Ok(origin_id);
    }
    if let Some(&alias_id) = self.resource_aliases.get(&key) {
      return Ok(alias_id);
    }
    let alias_name = ensure_unique_wit_name(res_name, &mut self.used_names);
    let alias_id = self.resolve.types.alloc(TypeDef {
      name: Some(alias_name.clone()),
      kind: TypeDefKind::Type(Type::Id(origin_id)),
      owner: TypeOwner::Interface(self.iface_id),
      docs: Docs::default(),
      stability: Stability::Unknown,
      span: Span::default(),
      external_id: None,
    });
    self.resolve.interfaces[self.iface_id].types.insert(alias_name, alias_id);
    self.resource_aliases.insert(key, alias_id);
    Ok(alias_id)
  }

  fn lower_type(&mut self, ty: &CabiType) -> Result<Type, String> {
    match ty {
      CabiType::Unit => Err("`Unit` cannot be lowered as a WIT value type".to_owned()),
      CabiType::Bool => Ok(Type::Bool),
      CabiType::Char => Ok(Type::Char),
      CabiType::Number => Ok(Type::F64),
      CabiType::Numeric(kind) => Ok(match kind {
        CalcitNumericRefinement::Int8 => Type::S8,
        CalcitNumericRefinement::UInt8 => Type::U8,
        CalcitNumericRefinement::Int16 => Type::S16,
        CalcitNumericRefinement::UInt16 => Type::U16,
        CalcitNumericRefinement::Int32 => Type::S32,
        CalcitNumericRefinement::UInt32 => Type::U32,
        CalcitNumericRefinement::Int64 => Type::S64,
        CalcitNumericRefinement::UInt64 => Type::U64,
        CalcitNumericRefinement::Float32 => Type::F32,
        CalcitNumericRefinement::Float64 => Type::F64,
        CalcitNumericRefinement::Char => Type::Char,
      }),
      CabiType::String => Ok(Type::String),
      CabiType::Buffer => Ok(Type::Id(self.alloc_anon_type(TypeDefKind::List(Type::U8)))),
      CabiType::List(inner) => {
        let inner_ty = self.lower_type(inner)?;
        Ok(Type::Id(self.alloc_anon_type(TypeDefKind::List(inner_ty))))
      }
      CabiType::Tuple(items) => {
        let mut types = Vec::with_capacity(items.len());
        for item in items {
          types.push(self.lower_type(item)?);
        }
        Ok(Type::Id(self.alloc_anon_type(TypeDefKind::Tuple(Tuple { types }))))
      }
      CabiType::Option(inner) => {
        let inner_ty = self.lower_type(inner)?;
        Ok(Type::Id(self.alloc_anon_type(TypeDefKind::Option(inner_ty))))
      }
      CabiType::Result(ok, err) => {
        let ok_ty = if matches!(ok.as_ref(), CabiType::Unit) {
          None
        } else {
          Some(self.lower_type(ok)?)
        };
        let err_ty = if matches!(err.as_ref(), CabiType::Unit) {
          None
        } else {
          Some(self.lower_type(err)?)
        };
        Ok(Type::Id(
          self.alloc_anon_type(TypeDefKind::Result(Result_ { ok: ok_ty, err: err_ty })),
        ))
      }
      CabiType::Struct { base_key, wit_fields, .. } => {
        if let Some(&cached) = self.named_cache.get(ty) {
          return Ok(Type::Id(cached));
        }
        let mut fields = Vec::with_capacity(wit_fields.len());
        for (tag, field_cabi) in wit_fields {
          let field_name = wit_kebab_ident(tag.ref_str(), "field");
          let field_ty = self.lower_type(field_cabi)?;
          fields.push(Field {
            name: field_name,
            ty: field_ty,
            docs: Docs::default(),
            span: Span::default(),
          });
        }
        let base_name = wit_kebab_ident(base_key, "record");
        let wit_name = ensure_unique_wit_name(&base_name, &mut self.used_names);
        let ty_id = self.resolve.types.alloc(TypeDef {
          name: Some(wit_name.clone()),
          kind: TypeDefKind::Record(Record { fields }),
          owner: TypeOwner::Interface(self.iface_id),
          docs: Docs::default(),
          stability: Stability::Unknown,
          span: Span::default(),
          external_id: None,
        });
        self.resolve.interfaces[self.iface_id].types.insert(wit_name, ty_id);
        self.named_cache.insert(ty.clone(), ty_id);
        Ok(Type::Id(ty_id))
      }
      CabiType::Enum {
        base_key, wit_variants, ..
      } => {
        if let Some(&cached) = self.named_cache.get(ty) {
          return Ok(Type::Id(cached));
        }
        let all_unit = wit_variants.iter().all(|(_, payloads)| payloads.is_empty());
        let kind = if all_unit {
          let cases = wit_variants
            .iter()
            .map(|(tag, _)| EnumCase {
              name: wit_kebab_ident(tag.ref_str(), "case"),
              docs: Docs::default(),
              span: Span::default(),
            })
            .collect();
          TypeDefKind::Enum(Enum { cases })
        } else {
          let mut cases = Vec::with_capacity(wit_variants.len());
          for (tag, payloads) in wit_variants {
            let case_ty = match payloads.as_slice() {
              [] => None,
              [single] => Some(self.lower_type(single)?),
              many => {
                let mut tuple_tys = Vec::with_capacity(many.len());
                for pt in many {
                  tuple_tys.push(self.lower_type(pt)?);
                }
                Some(Type::Id(self.alloc_anon_type(TypeDefKind::Tuple(Tuple { types: tuple_tys }))))
              }
            };
            cases.push(Case {
              name: wit_kebab_ident(tag.ref_str(), "case"),
              ty: case_ty,
              docs: Docs::default(),
              span: Span::default(),
            });
          }
          TypeDefKind::Variant(Variant { cases })
        };
        let base_name = wit_kebab_ident(base_key, if all_unit { "enum" } else { "variant" });
        let wit_name = ensure_unique_wit_name(&base_name, &mut self.used_names);
        let ty_id = self.resolve.types.alloc(TypeDef {
          name: Some(wit_name.clone()),
          kind,
          owner: TypeOwner::Interface(self.iface_id),
          docs: Docs::default(),
          stability: Stability::Unknown,
          span: Span::default(),
          external_id: None,
        });
        self.resolve.interfaces[self.iface_id].types.insert(wit_name, ty_id);
        self.named_cache.insert(ty.clone(), ty_id);
        Ok(Type::Id(ty_id))
      }
      CabiType::Resource {
        interface,
        resource,
        owned,
        ..
      } => {
        let local_res_id = self.resolve_local_resource_type(interface, resource)?;
        let handle = if *owned {
          Handle::Own(local_res_id)
        } else {
          Handle::Borrow(local_res_id)
        };
        Ok(Type::Id(self.alloc_anon_type(TypeDefKind::Handle(handle))))
      }
    }
  }
}

/// Returns `true` if `custom_imports` contains any interface not already defined
/// in the pinned base HTTP service metadata (`calcit:http/upstream@0.1.0`,
/// `calcit:db/sql@0.1.0`, `calcit:db/kv@0.1.0`).
pub(crate) fn has_dynamic_wit_imports(custom_imports: &[&CabiImportAdapter]) -> bool {
  custom_imports.iter().any(|adapter| {
    !matches!(
      adapter.module.as_str(),
      "calcit:http/upstream@0.1.0" | "calcit:db/sql@0.1.0" | "calcit:db/kv@0.1.0"
    )
  })
}

/// Assemble custom `defwasm-import` interfaces into an existing `wit_parser::Resolve` and `WorldId`.
///
/// Interfaces already present in `resolve` (such as `calcit:http/upstream@0.1.0`,
/// `calcit:db/sql@0.1.0`, and `calcit:db/kv@0.1.0`) are preserved unchanged.
/// All other valid WIT interfaces are synthesized deterministically and added to `world.imports`.
pub(crate) fn assemble_custom_imports_into_world(
  resolve: &mut Resolve,
  world: WorldId,
  custom_imports: &[&CabiImportAdapter],
) -> Result<(), String> {
  if custom_imports.is_empty() {
    return Ok(());
  }

  let mut iface_by_id: HashMap<String, InterfaceId> = HashMap::new();
  let mut pre_existing_ifaces: HashSet<String> = HashSet::new();
  for (iface_id, _) in resolve.interfaces.iter() {
    if let Some(id_str) = resolve.id_of(iface_id) {
      pre_existing_ifaces.insert(id_str.clone());
      iface_by_id.insert(id_str, iface_id);
    }
  }

  let mut grouped: BTreeMap<&str, BTreeMap<&str, &CabiImportAdapter>> = BTreeMap::new();
  for &adapter in custom_imports {
    if pre_existing_ifaces.contains(adapter.module.as_str()) {
      continue;
    }
    validate_custom_wit_import(&adapter.symbol, adapter)?;
    let entry = grouped.entry(adapter.module.as_str()).or_default();
    if let Some(&prev) = entry.get(adapter.symbol.as_str()) {
      let same_params =
        prev.params.len() == adapter.params.len() && prev.params.iter().zip(adapter.params.iter()).all(|((a, _), (b, _))| a == b);
      if !same_params || prev.result.0 != adapter.result.0 {
        return Err(format!(
          "E_COMPONENT_IR_CONTRACT: conflicting WIT signatures for import `{}#{}`",
          adapter.module, adapter.symbol
        ));
      }
      continue;
    }
    entry.insert(adapter.symbol.as_str(), adapter);
  }

  if grouped.is_empty() {
    return Ok(());
  }

  // Pass 1: Pre-register all WIT resources in their owning interfaces first so that
  // cross-interface resource `use` declarations always reference an already-imported interface.
  let mut all_resources: BTreeSet<(String, String)> = BTreeSet::new();
  for (module, fns) in &grouped {
    for (symbol, adapter) in fns {
      match parse_wit_import_symbol(symbol)? {
        ParsedWitSymbol::Constructor { resource }
        | ParsedWitSymbol::Method { resource, .. }
        | ParsedWitSymbol::Static { resource, .. } => {
          all_resources.insert(((*module).to_owned(), resource.to_owned()));
        }
        ParsedWitSymbol::Freestanding { .. } => {}
      }
      for (p_ty, _) in &adapter.params {
        collect_cabi_resource_refs(p_ty, &mut all_resources);
      }
      collect_cabi_resource_refs(&adapter.result.0, &mut all_resources);
    }
  }

  let mut resource_origins: HashMap<(String, String), TypeId> = HashMap::new();
  let mut imported_iface_order: Vec<InterfaceId> = Vec::new();
  let mut imported_iface_seen: HashSet<InterfaceId> = HashSet::new();

  for (res_iface, res_name) in all_resources {
    let iface_id = ensure_interface_in_resolve(resolve, &mut iface_by_id, &res_iface)?;
    if imported_iface_seen.insert(iface_id) {
      imported_iface_order.push(iface_id);
    }
    let ty_id = if let Some(&existing) = resolve.interfaces[iface_id].types.get(&res_name) {
      existing
    } else {
      let id = resolve.types.alloc(TypeDef {
        name: Some(res_name.clone()),
        kind: TypeDefKind::Resource,
        owner: TypeOwner::Interface(iface_id),
        docs: Docs::default(),
        stability: Stability::Unknown,
        span: Span::default(),
        external_id: None,
      });
      resolve.interfaces[iface_id].types.insert(res_name.clone(), id);
      id
    };
    resource_origins.insert((res_iface, res_name), ty_id);
  }

  // Pass 2: Lower each custom interface's nominal types and functions.
  for (module, fns) in grouped {
    let iface_id = ensure_interface_in_resolve(resolve, &mut iface_by_id, module)?;
    if imported_iface_seen.insert(iface_id) {
      imported_iface_order.push(iface_id);
    }
    let mut lowerer = InterfaceTypeLowerer::new(resolve, iface_id, module, &resource_origins);
    for (symbol, adapter) in fns {
      let parsed_sym = parse_wit_import_symbol(symbol)?;
      let kind = match parsed_sym {
        ParsedWitSymbol::Freestanding { .. } => FunctionKind::Freestanding,
        ParsedWitSymbol::Constructor { resource } => {
          let res_id = lowerer.resolve_local_resource_type(module, resource)?;
          FunctionKind::Constructor(res_id)
        }
        ParsedWitSymbol::Method { resource, .. } => {
          let res_id = lowerer.resolve_local_resource_type(module, resource)?;
          FunctionKind::Method(res_id)
        }
        ParsedWitSymbol::Static { resource, .. } => {
          let res_id = lowerer.resolve_local_resource_type(module, resource)?;
          FunctionKind::Static(res_id)
        }
      };

      let is_method = matches!(kind, FunctionKind::Method(_));
      let mut used_param_names: HashSet<String> = HashSet::new();
      let mut params = Vec::with_capacity(adapter.params.len());
      for (idx, (p_cabi, _)) in adapter.params.iter().enumerate() {
        let param_name = if is_method && idx == 0 {
          used_param_names.insert("self".to_owned());
          "self".to_owned()
        } else {
          let raw = adapter.param_names.get(idx).map(String::as_str).unwrap_or("");
          let base = wit_kebab_ident(raw, &format!("arg-{idx}"));
          ensure_unique_wit_name(&base, &mut used_param_names)
        };
        let param_ty = lowerer.lower_type(p_cabi)?;
        params.push(Param {
          name: param_name,
          ty: param_ty,
          span: Span::default(),
        });
      }

      let result = if matches!(adapter.result.0, CabiType::Unit) {
        None
      } else {
        Some(lowerer.lower_type(&adapter.result.0)?)
      };

      let func = Function {
        name: symbol.to_owned(),
        kind,
        params,
        result,
        docs: Docs::default(),
        stability: Stability::Unknown,
        span: Span::default(),
        external_id: None,
      };
      lowerer.resolve.interfaces[iface_id].functions.insert(symbol.to_owned(), func);
    }
  }

  // Pass 3: Import every assembled interface into the target world.
  for iface_id in imported_iface_order {
    resolve.worlds[world]
      .imports
      .entry(WorldKey::Interface(iface_id))
      .or_insert(WorldItem::Interface {
        id: iface_id,
        stability: Stability::Unknown,
        external_id: None,
        docs: Docs::default(),
        span: Span::default(),
      });
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
  use cirru_edn::EdnTag;

  use super::*;

  fn dummy_ann() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Unit)
  }

  fn mk_adapter(module: &str, symbol: &str, param_names: &[&str], params: Vec<CabiType>, result: CabiType) -> CabiImportAdapter {
    CabiImportAdapter {
      module: module.to_owned(),
      symbol: symbol.to_owned(),
      is_async: false,
      param_names: param_names.iter().map(|s| (*s).to_owned()).collect(),
      params: params.into_iter().map(|t| (t, dummy_ann())).collect(),
      result: (result, dummy_ann()),
      host_import_idx: 0,
    }
  }

  fn decode_http_base_world() -> (Resolve, WorldId) {
    let decoded = wit_component::decode(include_bytes!("http-service.section")).expect("decode embedded HTTP service WIT");
    match decoded {
      wit_component::DecodedWasm::Component(resolve, world) => (resolve, world),
      wit_component::DecodedWasm::WitPackage(resolve, pkg_id) => {
        let world = resolve.select_world(&[pkg_id], Some("outgoing")).expect("select outgoing world");
        (resolve, world)
      }
    }
  }

  #[test]
  fn parses_valid_and_rejects_invalid_wit_interface_paths() {
    let ok_ver = parse_wit_interface_path("wasi:logging/logging@0.1.0-draft").expect("valid prerelease WIT interface");
    assert_eq!(ok_ver.namespace, "wasi");
    assert_eq!(ok_ver.package, "logging");
    assert_eq!(ok_ver.interface, "logging");
    assert_eq!(ok_ver.version.as_ref().map(ToString::to_string).as_deref(), Some("0.1.0-draft"));

    let ok_unver = parse_wit_interface_path("wasi:logging/logging").expect("valid unversioned WIT interface");
    assert!(ok_unver.version.is_none());

    for bad in [
      "",
      "env",
      "raw_host",
      "wasi:logging",
      "wasi/logging",
      "wasi:logging/logging@not-a-semver",
      "wasi:logging/logging@",
      "wasi:logging/bad_iface@0.1.0",
      "bad:pkg:extra/iface@0.1.0",
      "wasi:logging/logging#log",
    ] {
      assert!(parse_wit_interface_path(bad).is_err(), "expected `{bad}` to be rejected");
    }
  }

  #[test]
  fn converts_pascal_and_snake_names_to_wit_kebab_case() {
    assert_eq!(wit_kebab_ident("app.main/DigestInfo", "rec"), "digest-info");
    assert_eq!(wit_kebab_ident("app.main/BrokerMessage", "rec"), "broker-message");
    assert_eq!(wit_kebab_ident("app.main/HTTPHeader", "rec"), "http-header");
    assert_eq!(wit_kebab_ident("app.main/Level", "enum"), "level");
    assert_eq!(wit_kebab_ident("reply_to", "arg"), "reply-to");
    assert_eq!(wit_kebab_ident("no-such-store", "case"), "no-such-store");
  }

  #[test]
  fn assembles_standard_cloud_native_capabilities_into_valid_wit_world() {
    let (mut resolve, world) = decode_http_base_world();

    let log_level = CabiType::Enum {
      base_key: "app.main/Level".to_owned(),
      desc_id: 10,
      wit_variants: vec![
        (EdnTag::new("trace"), vec![]),
        (EdnTag::new("debug"), vec![]),
        (EdnTag::new("info"), vec![]),
        (EdnTag::new("warn"), vec![]),
        (EdnTag::new("error"), vec![]),
        (EdnTag::new("critical"), vec![]),
      ],
    };
    let log_adapter = mk_adapter(
      "wasi:logging/logging@0.1.0-draft",
      "log",
      &["level", "context", "message"],
      vec![log_level, CabiType::String, CabiType::String],
      CabiType::Unit,
    );

    let config_err = CabiType::Enum {
      base_key: "app.main/Error".to_owned(),
      desc_id: 11,
      wit_variants: vec![
        (EdnTag::new("upstream"), vec![CabiType::String]),
        (EdnTag::new("io"), vec![CabiType::String]),
      ],
    };
    let config_get = mk_adapter(
      "wasi:config/store@0.2.0-draft",
      "get",
      &["key"],
      vec![CabiType::String],
      CabiType::Result(Box::new(CabiType::Option(Box::new(CabiType::String))), Box::new(config_err)),
    );

    let kv_err = CabiType::Enum {
      base_key: "app.main/KvError".to_owned(),
      desc_id: 12,
      wit_variants: vec![
        (EdnTag::new("no-such-store"), vec![]),
        (EdnTag::new("access-denied"), vec![]),
        (EdnTag::new("other"), vec![CabiType::String]),
      ],
    };
    let own_bucket = CabiType::Resource {
      base_key: "app.main/Bucket".to_owned(),
      desc_id: 13,
      interface: "wasi:keyvalue/store@0.2.0-draft".to_owned(),
      resource: "bucket".to_owned(),
      owned: true,
    };
    let borrow_bucket = CabiType::Resource {
      base_key: "app.main/Bucket".to_owned(),
      desc_id: 13,
      interface: "wasi:keyvalue/store@0.2.0-draft".to_owned(),
      resource: "bucket".to_owned(),
      owned: false,
    };
    let kv_open = mk_adapter(
      "wasi:keyvalue/store@0.2.0-draft",
      "open",
      &["identifier"],
      vec![CabiType::String],
      CabiType::Result(Box::new(own_bucket), Box::new(kv_err.clone())),
    );
    let kv_get = mk_adapter(
      "wasi:keyvalue/store@0.2.0-draft",
      "[method]bucket.get",
      &["b", "key"],
      vec![borrow_bucket.clone(), CabiType::String],
      CabiType::Result(Box::new(CabiType::Option(Box::new(CabiType::Buffer))), Box::new(kv_err.clone())),
    );
    let kv_set = mk_adapter(
      "wasi:keyvalue/store@0.2.0-draft",
      "[method]bucket.set",
      &["b", "key", "value"],
      vec![borrow_bucket, CabiType::String, CabiType::Buffer],
      CabiType::Result(Box::new(CabiType::Unit), Box::new(kv_err)),
    );

    let broker_msg = CabiType::Struct {
      base_key: "app.main/BrokerMessage".to_owned(),
      desc_id: 14,
      wit_fields: vec![
        (EdnTag::new("subject"), CabiType::String),
        (EdnTag::new("body"), CabiType::Buffer),
        (EdnTag::new("reply-to"), CabiType::Option(Box::new(CabiType::String))),
      ],
    };
    let msg_publish = mk_adapter(
      "wasmcloud:messaging/consumer@0.2.0",
      "publish",
      &["msg"],
      vec![broker_msg],
      CabiType::Result(Box::new(CabiType::Unit), Box::new(CabiType::String)),
    );

    let custom_helper = mk_adapter(
      "acme:analytics/counter@0.1.0",
      "record",
      &["count"],
      vec![CabiType::Numeric(CalcitNumericRefinement::UInt64)],
      CabiType::Unit,
    );

    assemble_custom_imports_into_world(
      &mut resolve,
      world,
      &[&log_adapter, &config_get, &kv_open, &kv_get, &kv_set, &msg_publish, &custom_helper],
    )
    .expect("assemble standard cloud-native capabilities");

    resolve.assert_valid();

    // Round-trip through wit_component::metadata::encode and print WIT text to verify structure.
    let encoded = wit_component::metadata::encode(&resolve, world, wit_component::StringEncoding::UTF8, None)
      .expect("encode assembled WIT metadata");
    let decoded = wit_component::decode(&encoded).expect("decode assembled WIT metadata");
    let (res, w) = match decoded {
      wit_component::DecodedWasm::Component(res, w) => (res, w),
      wit_component::DecodedWasm::WitPackage(res, pkg_id) => {
        let w = res.select_world(&[pkg_id], Some("outgoing")).expect("select outgoing world");
        (res, w)
      }
    };
    res.assert_valid();
    let imported: Vec<String> = res.worlds[w]
      .imports
      .keys()
      .filter_map(|k| match k {
        WorldKey::Interface(id) => res.id_of(*id),
        WorldKey::Name(n) => Some(n.clone()),
      })
      .collect();
    for expected in [
      "wasi:logging/logging@0.1.0-draft",
      "wasi:config/store@0.2.0-draft",
      "wasi:keyvalue/store@0.2.0-draft",
      "wasmcloud:messaging/consumer@0.2.0",
      "acme:analytics/counter@0.1.0",
    ] {
      assert!(
        imported.iter().any(|i| i == expected),
        "missing assembled import `{expected}` in {imported:?}"
      );
    }

    // Verify all-unit Calcit Enum maps to WIT `enum`, while payload-bearing Enum maps to WIT `variant`.
    let logging_iface = res
      .interfaces
      .iter()
      .find_map(|(id, _)| (res.id_of(id).as_deref() == Some("wasi:logging/logging@0.1.0-draft")).then_some(id))
      .expect("logging interface");
    let level_ty_id = res.interfaces[logging_iface].types["level"];
    assert!(matches!(res.types[level_ty_id].kind, TypeDefKind::Enum(_)));

    let config_iface = res
      .interfaces
      .iter()
      .find_map(|(id, _)| (res.id_of(id).as_deref() == Some("wasi:config/store@0.2.0-draft")).then_some(id))
      .expect("config interface");
    let config_err_ty_id = res.interfaces[config_iface].types["error"];
    assert!(matches!(res.types[config_err_ty_id].kind, TypeDefKind::Variant(_)));

    let mut printer = wit_component::WitPrinter::default();
    printer
      .print(&res, res.worlds[w].package.expect("world pkg"), &[])
      .expect("print wit");
    let wit_printer_text = printer.output.to_string();
    assert!(
      wit_printer_text.contains("import wasi:logging/logging@0.1.0-draft;"),
      "{wit_printer_text}"
    );
    assert!(
      wit_printer_text.contains("import wasi:config/store@0.2.0-draft;"),
      "{wit_printer_text}"
    );
    assert!(
      wit_printer_text.contains("import wasi:keyvalue/store@0.2.0-draft;"),
      "{wit_printer_text}"
    );
    assert!(
      wit_printer_text.contains("import wasmcloud:messaging/consumer@0.2.0;"),
      "{wit_printer_text}"
    );
  }

  #[test]
  fn handles_unversioned_interfaces_name_collisions_and_conflicts() {
    let (mut resolve, world) = decode_http_base_world();
    let s1 = CabiType::Struct {
      base_key: "app.a/Payload".to_owned(),
      desc_id: 30,
      wit_fields: vec![(EdnTag::new("name"), CabiType::String)],
    };
    let s2 = CabiType::Struct {
      base_key: "app.b/Payload".to_owned(),
      desc_id: 31,
      wit_fields: vec![(EdnTag::new("code"), CabiType::Numeric(CalcitNumericRefinement::UInt32))],
    };
    let f1 = mk_adapter("wasi:logging/logging", "emit-a", &["p"], vec![s1], CabiType::Unit);
    let f2 = mk_adapter("wasi:logging/logging", "emit-b", &["p"], vec![s2], CabiType::Unit);
    assemble_custom_imports_into_world(&mut resolve, world, &[&f1, &f2]).expect("assemble unversioned + colliding names");
    resolve.assert_valid();

    let iface_id = resolve
      .interfaces
      .iter()
      .find_map(|(id, _)| (resolve.id_of(id).as_deref() == Some("wasi:logging/logging")).then_some(id))
      .expect("unversioned wasi:logging/logging");
    assert!(resolve.interfaces[iface_id].types.contains_key("payload"));
    assert!(resolve.interfaces[iface_id].types.contains_key("payload-v2"));

    // Conflicting duplicate import signature must be rejected.
    let dup_a = mk_adapter("acme:dup/api@0.1.0", "ping", &["x"], vec![CabiType::String], CabiType::Bool);
    let dup_b = mk_adapter("acme:dup/api@0.1.0", "ping", &["x"], vec![CabiType::Bool], CabiType::Bool);
    let (mut r2, w2) = decode_http_base_world();
    let conflict_err = assemble_custom_imports_into_world(&mut r2, w2, &[&dup_a, &dup_b]).expect_err("must reject conflict");
    assert!(conflict_err.contains("conflicting WIT signatures"), "{conflict_err}");

    // Unit parameter must be rejected.
    let bad_unit = mk_adapter("acme:dup/api@0.1.0", "bad", &["u"], vec![CabiType::Unit], CabiType::Unit);
    assert!(validate_custom_wit_import("app.main/bad", &bad_unit).is_err());
  }

  #[test]
  fn supports_cross_interface_resource_use_and_validates_method_receivers() {
    let (mut resolve, world) = decode_http_base_world();
    let borrow_bucket = CabiType::Resource {
      base_key: "app.main/Bucket".to_owned(),
      desc_id: 20,
      interface: "wasi:keyvalue/store@0.2.0-draft".to_owned(),
      resource: "bucket".to_owned(),
      owned: false,
    };
    let helper_inspect = mk_adapter(
      "demo:inspector/tools@0.1.0",
      "inspect",
      &["b", "key"],
      vec![borrow_bucket, CabiType::String],
      CabiType::Bool,
    );
    assemble_custom_imports_into_world(&mut resolve, world, &[&helper_inspect])
      .expect("cross-interface resource use should assemble cleanly");
    resolve.assert_valid();

    // A `[method]` without a borrowed resource receiver must be rejected cleanly.
    let bad_method = mk_adapter(
      "wasi:keyvalue/store@0.2.0-draft",
      "[method]bucket.get",
      &["key"],
      vec![CabiType::String],
      CabiType::Bool,
    );
    let err = validate_custom_wit_import("app.main/bad-get", &bad_method).expect_err("must reject bad method receiver");
    assert!(err.contains("borrowed resource `bucket`"), "{err}");
  }
}
