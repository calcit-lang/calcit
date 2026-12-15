//! Read-only standard library index built from the immutable bundled `calcit.core` snapshot.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTraitMemberKind,
  CalcitTypeAnnotation, SchemaKind, type_annotation::resolve_type_def_from_code,
};
use crate::data::cirru::code_to_calcit;

use super::subtype::canonical_type_var_name;

pub(super) type MethodTargetMap = HashMap<(String, String), (Arc<str>, Arc<str>)>;

pub(super) type TypeAliasEntry = (Vec<Arc<str>>, Arc<CalcitTypeAnnotation>);
pub(super) type TypeAliasMap = HashMap<String, TypeAliasEntry>;

pub(super) struct CoreStdlibIndex {
  pub(super) schemas: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  pub(super) structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) unions: HashMap<String, Vec<Arc<CalcitTypeAnnotation>>>,
  pub(super) type_aliases: TypeAliasMap,
  pub(super) traits: HashMap<String, Arc<CalcitTrait>>,
  /// Maps `("&core-list-methods", "includes?") -> ("calcit.core", "&list:includes?")`.
  pub(super) method_targets: MethodTargetMap,
}

pub(super) static CORE_STDLIB_INDEX: LazyLock<CoreStdlibIndex> = LazyLock::new(CoreStdlibIndex::build);

impl CoreStdlibIndex {
  fn build() -> Self {
    let mut index = Self {
      schemas: HashMap::new(),
      structs: HashMap::new(),
      enums: HashMap::new(),
      unions: HashMap::new(),
      type_aliases: HashMap::new(),
      traits: HashMap::new(),
      method_targets: HashMap::new(),
    };

    let Ok(snapshot) = crate::core_snapshot() else {
      return index;
    };

    for (ns, file) in &snapshot.files {
      let ns_arc: Arc<str> = Arc::from(ns.as_str());
      let file_imports = if ns == CORE_NS {
        crate::program::extract_import_map(&file.ns.code, ns).unwrap_or_default()
      } else {
        HashMap::new()
      };
      for (def_name, entry) in &file.defs {
        let def_arc: Arc<str> = Arc::from(def_name.as_str());
        let schema = with_core_proc_runtime_arity(qualify_core_type_refs(&entry.schema, file), def_name, &entry.code);
        index.schemas.insert((ns_arc.clone(), def_arc), schema);

        if let Ok(calcit_code) = code_to_calcit(&entry.code, ns, def_name, vec![]) {
          let full_key = format!("{ns}/{def_name}");
          if let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(&calcit_code) {
            let norm_generics: Vec<Arc<str>> = alias.generics.iter().map(|g| Arc::from(canonical_type_var_name(g))).collect();
            let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
              &crate::calcit::declared_type_form(&alias.body),
              &alias.generics,
            );
            let qualified = qualify_core_type_refs(&parsed, file);
            index.type_aliases.insert(full_key.clone(), (norm_generics, qualified));
          }
          if let Some(resolved) = resolve_type_def_from_code(&calcit_code) {
            match resolved {
              Calcit::StructDef(s) => {
                let qualified = qualify_struct_def(&s, ns, def_name, file);
                index.structs.insert(full_key, qualified);
              }
              Calcit::EnumDef(e) => {
                let qualified = qualify_enum_def(&e, ns, def_name, file);
                index.enums.insert(full_key, qualified);
              }
              Calcit::UnionDef(u) => {
                let members: Vec<Arc<CalcitTypeAnnotation>> =
                  u.members().into_iter().map(|m| qualify_core_type_refs(&m, file)).collect();
                index.unions.insert(full_key, members);
              }
              _ => {}
            }
          }
          if let Some(trait_def) = parse_deftrait_from_calcit(&calcit_code, ns, def_name, file) {
            index.traits.insert(format!("{ns}/{def_name}"), trait_def);
          }
        }

        if ns == CORE_NS && def_name.starts_with("&core-") && def_name.ends_with("-methods") {
          collect_core_method_targets(def_name, &entry.code, &file_imports, &mut index.method_targets);
        }
      }
    }

    let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let mut io_features = HashSet::new();
    io_features.insert(EdnTag::new("io"));
    let print_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: Some(t_var.clone()),
      features: Arc::new(io_features),
    })));
    for io_name in ["println", "eprintln", "echo"] {
      index.schemas.insert((Arc::from(CORE_NS), Arc::from(io_name)), print_schema.clone());
    }
    let thunk_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: t_var.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let handler_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::String)],
      return_type: t_var.clone(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let try_catch_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![thunk_ty, handler_ty],
      return_type: t_var,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    index
      .schemas
      .insert((Arc::from(CORE_NS), Arc::from("&try-catch")), try_catch_schema);

    index
  }
}

/// Core definitions implemented by a builtin proc (`&runtime-implementation` or a bare proc
/// symbol such as `&read-dir`) accept the proc's runtime arity, which may make trailing schema
/// parameters optional (e.g. `read-dir`, `trim`).
pub(super) fn with_core_proc_runtime_arity(
  schema: Arc<CalcitTypeAnnotation>,
  def_name: &str,
  code: &Cirru,
) -> Arc<CalcitTypeAnnotation> {
  let proc_name = match code {
    Cirru::Leaf(leaf) if leaf.as_ref() == "&runtime-implementation" => def_name,
    Cirru::Leaf(leaf) => leaf.as_ref(),
    _ => return schema,
  };
  let Ok(proc) = CalcitProc::from_str(proc_name) else {
    return schema;
  };
  let Some(arity) = proc.arity() else {
    return schema;
  };
  match schema.as_ref() {
    CalcitTypeAnnotation::Fn(sig) if sig.runtime_arity.is_none() && sig.cases.is_empty() => {
      let mut sig = sig.as_ref().clone();
      sig.runtime_arity = Some(arity);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(sig)))
    }
    _ => schema,
  }
}

pub(super) fn qualify_core_type_refs(
  ty: &Arc<CalcitTypeAnnotation>,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Arc<CalcitTypeAnnotation> {
  crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
    let stripped = name.trim_start_matches('\'');
    let qualified = if !stripped.contains('/') && core_file.defs.contains_key(stripped) {
      Arc::from(format!("{CORE_NS}/{stripped}"))
    } else {
      Arc::from(stripped)
    };
    Arc::new(CalcitTypeAnnotation::TypeRef(qualified, args))
  })
}

pub(super) fn qualify_struct_def(
  raw: &CalcitStructDef,
  ns: &str,
  def_name: &str,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Arc<CalcitStructDef> {
  let mut cloned = if raw.definition_ref.is_some() {
    raw.clone()
  } else {
    raw.clone().with_definition_ref(ns, def_name)
  };
  let qualified_fields: Vec<Arc<CalcitTypeAnnotation>> =
    cloned.field_types.iter().map(|ft| qualify_core_type_refs(ft, core_file)).collect();
  cloned.field_types = Arc::new(qualified_fields);
  Arc::new(cloned)
}

pub(super) fn qualify_enum_def(
  raw: &CalcitEnumDef,
  ns: &str,
  def_name: &str,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Arc<CalcitEnumDef> {
  let mut mapped = raw.map_payload_types(|pt| qualify_core_type_refs(pt, core_file));
  if mapped.definition_ref().is_none() {
    mapped = mapped.with_definition_ref(ns, def_name);
  }
  Arc::new(mapped)
}

pub(super) fn parse_deftrait_from_calcit(
  code: &Calcit,
  ns: &str,
  def_name: &str,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Option<Arc<CalcitTrait>> {
  let Calcit::List(items) = code else {
    return None;
  };
  let head = items.first()?;
  if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def" || sym.as_ref() == "quote") {
    let target = if matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "def") {
      items.get(2)?
    } else {
      items.get(1)?
    };
    return parse_deftrait_from_calcit(target, ns, def_name, core_file);
  }
  let is_deftrait = matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deftrait")
    || matches!(head, Calcit::Proc(CalcitProc::NativeTraitNew));
  if !is_deftrait {
    return None;
  }
  let name_tag = match items.get(1)? {
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::from(sym.trim_start_matches(':')),
    Calcit::Tag(t) => t.clone(),
    _ => return None,
  };

  let self_generics = [Arc::from("Self")];
  let mut methods = Vec::new();
  let mut method_types = Vec::new();
  let mut member_kinds = Vec::new();
  let mut defaults = Vec::new();

  for clause in items.iter().skip(2) {
    let Calcit::List(pair) = clause else {
      continue;
    };
    if pair.len() < 2 {
      continue;
    }
    let raw_method_name = match pair.first()? {
      Calcit::Method(m, _) | Calcit::Symbol { sym: m, .. } | Calcit::Str(m) => m.trim_start_matches('.').trim_start_matches(':'),
      Calcit::Tag(t) => t.ref_str(),
      _ => continue,
    };
    if raw_method_name == "requires" {
      continue;
    }
    if let Some(type_form) = pair.get(1) {
      let parsed_ty = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &self_generics);
      let qualified_ty = qualify_core_type_refs(&parsed_ty, core_file);
      methods.push(EdnTag::from(raw_method_name));
      method_types.push(qualified_ty);
      member_kinds.push(CalcitTraitMemberKind::Method);
      defaults.push(None);
    }
  }

  Some(Arc::new(CalcitTrait {
    runtime_id: None,
    definition_ref: Some(Arc::from(format!("{ns}/{def_name}"))),
    name: name_tag,
    methods: Arc::new(methods),
    defaults: Arc::new(defaults),
    method_types: Arc::new(method_types),
    member_kinds: Arc::new(member_kinds),
    associated_types: Arc::new(vec![]),
    requires: Arc::new(vec![]),
  }))
}

pub(super) fn collect_core_method_targets(
  def_name: &str,
  code: &Cirru,
  imports: &HashMap<Arc<str>, Arc<crate::program::ImportRule>>,
  out: &mut MethodTargetMap,
) {
  let Cirru::List(items) = code else {
    return;
  };
  for item in items {
    if let Cirru::List(pair) = item {
      let is_tuple_pair = pair.len() == 3 && matches!(&pair[0], Cirru::Leaf(head) if head.as_ref() == "::");
      if is_tuple_pair && let (Cirru::Leaf(method_leaf), Cirru::Leaf(target_leaf)) = (&pair[1], &pair[2]) {
        let method_name = method_leaf.trim_start_matches(':').trim_start_matches('.').to_owned();
        let target_raw = target_leaf.as_ref();
        let (target_ns, target_def) = if let Some((prefix, rest)) = target_raw.split_once('/') {
          let resolved_ns = match imports.get(prefix).map(AsRef::as_ref) {
            Some(crate::program::ImportRule::NsAs(target)) => target.clone(),
            _ => Arc::from(prefix),
          };
          (resolved_ns, Arc::from(rest))
        } else if let Some(crate::program::ImportRule::NsReferDef(target_ns, target_def)) = imports.get(target_raw).map(AsRef::as_ref) {
          (target_ns.clone(), target_def.clone())
        } else {
          (Arc::from(CORE_NS), Arc::from(target_raw))
        };
        out.insert((def_name.to_owned(), method_name), (target_ns, target_def));
      } else {
        collect_core_method_targets(def_name, item, imports, out);
      }
    }
  }
}
