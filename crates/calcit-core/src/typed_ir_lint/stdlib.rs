//! Read-only standard library index built from the immutable bundled `calcit.core` snapshot.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTraitMemberKind, CalcitTypeAnnotation as Ty,
  type_annotation::resolve_type_def_from_code,
};
use crate::data::cirru::code_to_calcit;

use super::subtype::{canonical_type_var_name, simple_fn_sig};

pub(super) type MethodTargetMap = HashMap<(String, String), (Arc<str>, Arc<str>)>;
pub(super) type TypeAliasEntry = (Vec<Arc<str>>, Arc<Ty>);
pub(super) type TypeAliasMap = HashMap<String, TypeAliasEntry>;

#[derive(Default)]
pub(super) struct CoreStdlibIndex {
  pub(super) schemas: HashMap<(Arc<str>, Arc<str>), Arc<Ty>>,
  pub(super) structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) unions: HashMap<String, Vec<Arc<Ty>>>,
  pub(super) type_aliases: TypeAliasMap,
  pub(super) traits: HashMap<String, Arc<CalcitTrait>>,
  pub(super) method_targets: MethodTargetMap,
}

pub(super) static CORE_STDLIB_INDEX: LazyLock<CoreStdlibIndex> = LazyLock::new(CoreStdlibIndex::build);

impl CoreStdlibIndex {
  fn build() -> Self {
    let mut index = Self::default();
    let Ok(snapshot) = crate::core_snapshot() else { return index };

    for (ns, file) in &snapshot.files {
      let ns_arc: Arc<str> = Arc::from(ns.as_str());
      let file_imports = if ns == CORE_NS {
        crate::program::extract_import_map(&file.ns.code, ns).unwrap_or_default()
      } else {
        HashMap::new()
      };
      for (def_name, entry) in &file.defs {
        let schema = with_core_proc_runtime_arity(qualify_core_type_refs(&entry.schema, file), def_name, &entry.code);
        index.schemas.insert((ns_arc.clone(), Arc::from(def_name.as_str())), schema);

        if let Ok(code) = code_to_calcit(&entry.code, ns, def_name, vec![]) {
          let key = format!("{ns}/{def_name}");
          if let Some(a) = crate::calcit::type_annotation::type_alias_from_code(&code) {
            let norm_g = a.generics.iter().map(|g| Arc::from(canonical_type_var_name(g))).collect();
            let parsed = Ty::parse_type_annotation_form_with_generics(&crate::calcit::declared_type_form(&a.body), &a.generics);
            index
              .type_aliases
              .insert(key.clone(), (norm_g, qualify_core_type_refs(&parsed, file)));
          }
          match resolve_type_def_from_code(&code) {
            Some(Calcit::StructDef(s)) => {
              let mut c = if s.definition_ref.is_some() {
                s.as_ref().clone()
              } else {
                s.as_ref().clone().with_definition_ref(ns, def_name)
              };
              c.field_types = Arc::new(c.field_types.iter().map(|ft| qualify_core_type_refs(ft, file)).collect());
              index.structs.insert(key.clone(), Arc::new(c));
            }
            Some(Calcit::EnumDef(e)) => {
              let mut m = e.map_payload_types(|pt| qualify_core_type_refs(pt, file));
              if m.definition_ref().is_none() {
                m = m.with_definition_ref(ns, def_name);
              }
              index.enums.insert(key.clone(), Arc::new(m));
            }
            Some(Calcit::UnionDef(u)) => {
              index.unions.insert(
                key.clone(),
                u.members().into_iter().map(|m| qualify_core_type_refs(&m, file)).collect(),
              );
            }
            _ => {}
          }
          if let Some(td) = parse_deftrait_from_calcit(&code, ns, def_name, file) {
            index.traits.insert(key, td);
          }
        }
        if ns == CORE_NS && def_name.starts_with("&core-") && def_name.ends_with("-methods") {
          collect_core_method_targets(def_name, &entry.code, &file_imports, &mut index.method_targets);
        }
      }
    }

    let t = Arc::new(Ty::TypeVar(Arc::from("T")));
    let mk_fn = |g, args, rest, ret, feats| Arc::new(Ty::Fn(Arc::new(simple_fn_sig(g, args, rest, ret, feats))));
    let print_s = mk_fn(
      vec![Arc::from("T")],
      vec![],
      Some(t.clone()),
      Arc::new(Ty::Unit),
      HashSet::from([EdnTag::new("io")]),
    );
    for name in ["println", "eprintln", "echo"] {
      index.schemas.insert((Arc::from(CORE_NS), Arc::from(name)), print_s.clone());
    }
    let thunk = mk_fn(vec![], vec![], None, t.clone(), HashSet::new());
    let handler = mk_fn(vec![], vec![Arc::new(Ty::String)], None, t.clone(), HashSet::new());
    index.schemas.insert(
      (Arc::from(CORE_NS), Arc::from("&try-catch")),
      mk_fn(vec![Arc::from("T")], vec![thunk, handler], None, t, HashSet::new()),
    );
    index
  }
}

fn with_core_proc_runtime_arity(schema: Arc<Ty>, def_name: &str, code: &Cirru) -> Arc<Ty> {
  let Cirru::Leaf(leaf) = code else { return schema };
  let proc_name = if leaf.as_ref() == "&runtime-implementation" {
    def_name
  } else {
    leaf.as_ref()
  };
  let Ok(proc) = CalcitProc::from_str(proc_name) else { return schema };
  let Some(arity) = proc.arity() else { return schema };
  match schema.as_ref() {
    Ty::Fn(sig) if sig.runtime_arity.is_none() && sig.cases.is_empty() => {
      let mut s = sig.as_ref().clone();
      s.runtime_arity = Some(arity);
      Arc::new(Ty::Fn(Arc::new(s)))
    }
    _ => schema,
  }
}

fn qualify_core_type_refs(ty: &Arc<Ty>, core_file: &crate::snapshot::FileInSnapShot) -> Arc<Ty> {
  crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
    let s = name.trim_start_matches('\'');
    let q = if !s.contains('/') && core_file.defs.contains_key(s) {
      Arc::from(format!("{CORE_NS}/{s}"))
    } else {
      Arc::from(s)
    };
    Arc::new(Ty::TypeRef(q, args))
  })
}

fn parse_deftrait_from_calcit(
  code: &Calcit,
  ns: &str,
  def_name: &str,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Option<Arc<CalcitTrait>> {
  let Calcit::List(items) = code else { return None };
  match items.first()? {
    Calcit::Symbol { sym, .. } if sym.as_ref() == "def" => return parse_deftrait_from_calcit(items.get(2)?, ns, def_name, core_file),
    Calcit::Symbol { sym, .. } if sym.as_ref() == "quote" => return parse_deftrait_from_calcit(items.get(1)?, ns, def_name, core_file),
    Calcit::Symbol { sym, .. } if sym.as_ref() == "deftrait" => {}
    Calcit::Proc(CalcitProc::NativeTraitNew) => {}
    _ => return None,
  }
  let name = match items.get(1)? {
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => EdnTag::from(sym.trim_start_matches(':')),
    Calcit::Tag(t) => t.clone(),
    _ => return None,
  };
  let self_g = [Arc::from("Self")];
  let (mut methods, mut method_types) = (Vec::new(), Vec::new());
  for clause in items.iter().skip(2) {
    let Calcit::List(pair) = clause else { continue };
    let (Some(first), Some(type_form)) = (pair.first(), pair.get(1)) else {
      continue;
    };
    let raw = match first {
      Calcit::Method(m, _) | Calcit::Symbol { sym: m, .. } | Calcit::Str(m) => m.trim_start_matches('.').trim_start_matches(':'),
      Calcit::Tag(t) => t.ref_str(),
      _ => continue,
    };
    if raw != "requires" {
      methods.push(EdnTag::from(raw));
      method_types.push(qualify_core_type_refs(
        &Ty::parse_type_annotation_form_with_generics(type_form, &self_g),
        core_file,
      ));
    }
  }
  let n = methods.len();
  Some(Arc::new(CalcitTrait {
    runtime_id: None,
    definition_ref: Some(Arc::from(format!("{ns}/{def_name}"))),
    name,
    methods: Arc::new(methods),
    defaults: Arc::new(vec![None; n]),
    method_types: Arc::new(method_types),
    member_kinds: Arc::new(vec![CalcitTraitMemberKind::Method; n]),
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
  let Cirru::List(items) = code else { return };
  for item in items {
    let Cirru::List(pair) = item else { continue };
    if let [Cirru::Leaf(head), Cirru::Leaf(m_leaf), Cirru::Leaf(t_leaf)] = pair.as_slice()
      && head.as_ref() == "::"
    {
      let m_name = m_leaf.trim_start_matches(':').trim_start_matches('.').to_owned();
      let t_raw = t_leaf.as_ref();
      let target = if let Some((prefix, rest)) = t_raw.split_once('/') {
        let r_ns = match imports.get(prefix).map(AsRef::as_ref) {
          Some(crate::program::ImportRule::NsAs(t)) => t.clone(),
          _ => Arc::from(prefix),
        };
        (r_ns, Arc::from(rest))
      } else if let Some(crate::program::ImportRule::NsReferDef(t_ns, t_def)) = imports.get(t_raw).map(AsRef::as_ref) {
        (t_ns.clone(), t_def.clone())
      } else {
        (Arc::from(CORE_NS), Arc::from(t_raw))
      };
      out.insert((def_name.to_owned(), m_name), target);
    } else {
      collect_core_method_targets(def_name, item, imports, out);
    }
  }
}
