//! Read-only standard library index built from the immutable bundled `calcit.core` snapshot.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation as Ty,
  type_annotation::resolve_type_def_from_code,
};
use crate::data::cirru::code_to_calcit;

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
    let mut idx = Self::default();
    let Ok(snapshot) = crate::core_snapshot() else { return idx };

    for (ns, file) in &snapshot.files {
      let ns_arc: Arc<str> = Arc::from(ns.as_str());
      let imports = (ns == CORE_NS)
        .then(|| crate::program::extract_import_map(&file.ns.code, ns).ok())
        .flatten()
        .unwrap_or_default();
      for (name, entry) in &file.defs {
        let schema = with_core_proc_runtime_arity(qualify_core_type_refs(&entry.schema, file), name, &entry.code);
        idx.schemas.insert((ns_arc.clone(), Arc::from(name.as_str())), schema);
        if let Ok(code) = code_to_calcit(&entry.code, ns, name, vec![]) {
          let key = format!("{ns}/{name}");
          if let Some(a) = crate::calcit::type_annotation::type_alias_from_code(&code) {
            let gs = a.generics.iter().map(|g| Arc::from(Ty::canonical_type_var_name(g))).collect();
            let body = Ty::parse_type_annotation_form_with_generics(&crate::calcit::declared_type_form(&a.body), &a.generics);
            idx.type_aliases.insert(key.clone(), (gs, qualify_core_type_refs(&body, file)));
          }
          match resolve_type_def_from_code(&code) {
            Some(Calcit::StructDef(s)) => {
              let mut c = if s.definition_ref.is_none() {
                s.as_ref().clone().with_definition_ref(ns, name)
              } else {
                s.as_ref().clone()
              };
              c.field_types = Arc::new(c.field_types.iter().map(|ft| qualify_core_type_refs(ft, file)).collect());
              idx.structs.insert(key.clone(), Arc::new(c));
            }
            Some(Calcit::EnumDef(e)) => {
              let mut m = e.map_payload_types(|pt| qualify_core_type_refs(pt, file));
              if m.definition_ref().is_none() {
                m = m.with_definition_ref(ns, name);
              }
              idx.enums.insert(key.clone(), Arc::new(m));
            }
            Some(Calcit::UnionDef(u)) => {
              idx.unions.insert(
                key.clone(),
                u.members().into_iter().map(|m| qualify_core_type_refs(&m, file)).collect(),
              );
            }
            _ => {}
          }
          if let Some(td) = parse_deftrait_from_calcit(&code, ns, name, file) {
            idx.traits.insert(key, td);
          }
        }
        if ns == CORE_NS && name.starts_with("&core-") && name.ends_with("-methods") {
          collect_core_method_targets(name, &entry.code, &imports, &mut idx.method_targets);
        }
      }
    }

    let t = Arc::new(Ty::TypeVar(Arc::from("T")));
    let mk = |g, args, rest, ret, feats| Arc::new(Ty::Fn(Arc::new(CalcitFnTypeAnnotation::simple(g, args, rest, ret, feats))));
    let io = HashSet::from([EdnTag::new("io")]);
    let print_s = mk(vec![Arc::from("T")], vec![], Some(t.clone()), Arc::new(Ty::Unit), io);
    for name in ["println", "eprintln", "echo"] {
      idx.schemas.insert((Arc::from(CORE_NS), Arc::from(name)), print_s.clone());
    }
    let thunk = mk(vec![], vec![], None, t.clone(), HashSet::new());
    let handler = mk(vec![], vec![Arc::new(Ty::String)], None, t.clone(), HashSet::new());
    let tc = mk(vec![Arc::from("T")], vec![thunk, handler], None, t, HashSet::new());
    idx.schemas.insert((Arc::from(CORE_NS), Arc::from("&try-catch")), tc);
    idx
  }
}

fn with_core_proc_runtime_arity(schema: Arc<Ty>, def_name: &str, code: &Cirru) -> Arc<Ty> {
  let Cirru::Leaf(leaf) = code else { return schema };
  let proc_name = if leaf.as_ref() == "&runtime-implementation" {
    def_name
  } else {
    leaf.as_ref()
  };
  if let (Ok(proc), Ty::Fn(sig)) = (CalcitProc::from_str(proc_name), schema.as_ref())
    && sig.runtime_arity.is_none()
    && sig.cases.is_empty()
    && let Some(arity) = proc.arity()
  {
    let mut s = sig.as_ref().clone();
    s.runtime_arity = Some(arity);
    return Arc::new(Ty::Fn(Arc::new(s)));
  }
  schema
}

fn qualify_core_type_refs(ty: &Arc<Ty>, file: &crate::snapshot::FileInSnapShot) -> Arc<Ty> {
  crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
    let s = name.trim_start_matches('\'');
    let q = if !s.contains('/') && file.defs.contains_key(s) {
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
  file: &crate::snapshot::FileInSnapShot,
) -> Option<Arc<CalcitTrait>> {
  let Calcit::List(items) = code else { return None };
  match items.first()? {
    Calcit::Symbol { sym, .. } if sym.as_ref() == "def" => return parse_deftrait_from_calcit(items.get(2)?, ns, def_name, file),
    Calcit::Symbol { sym, .. } if sym.as_ref() == "quote" => return parse_deftrait_from_calcit(items.get(1)?, ns, def_name, file),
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
  let (mut methods, mut m_tys) = (Vec::new(), Vec::new());
  for clause in items.iter().skip(2) {
    let Calcit::List(pair) = clause else { continue };
    let (Some(first), Some(ty_form)) = (pair.first(), pair.get(1)) else {
      continue;
    };
    let raw = match first {
      Calcit::Method(m, _) | Calcit::Symbol { sym: m, .. } | Calcit::Str(m) => m.trim_start_matches(['.', ':']),
      Calcit::Tag(t) => t.ref_str(),
      _ => continue,
    };
    if raw != "requires" {
      methods.push(EdnTag::from(raw));
      let parsed = Ty::parse_type_annotation_form_with_generics(ty_form, &self_g);
      m_tys.push(qualify_core_type_refs(&parsed, file));
    }
  }
  Some(Arc::new(CalcitTrait::new(name, methods, m_tys).with_definition_ref(ns, def_name)))
}

pub(super) fn collect_core_method_targets(
  def_name: &str,
  code: &Cirru,
  imports: &HashMap<Arc<str>, Arc<crate::program::ImportRule>>,
  out: &mut MethodTargetMap,
) {
  let Cirru::List(items) = code else { return };
  for item in items {
    if let Cirru::List(pair) = item
      && let [Cirru::Leaf(h), Cirru::Leaf(m), Cirru::Leaf(t)] = pair.as_slice()
      && h.as_ref() == "::"
    {
      let t_raw = t.as_ref();
      let target = if let Some((p, rest)) = t_raw.split_once('/') {
        let r_ns = match imports.get(p).map(AsRef::as_ref) {
          Some(crate::program::ImportRule::NsAs(ns)) => ns.clone(),
          _ => Arc::from(p),
        };
        (r_ns, Arc::from(rest))
      } else if let Some(crate::program::ImportRule::NsReferDef(ns, d)) = imports.get(t_raw).map(AsRef::as_ref) {
        (ns.clone(), d.clone())
      } else {
        (Arc::from(CORE_NS), Arc::from(t_raw))
      };
      out.insert((def_name.to_owned(), m.trim_start_matches([':', '.']).to_owned()), target);
    } else {
      collect_core_method_targets(def_name, item, imports, out);
    }
  }
}
