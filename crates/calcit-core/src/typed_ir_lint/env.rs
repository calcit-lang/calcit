//! Per-program self-contained lint environment: declaration indexing, harvesting,
//! alias unfolding, closed-union resolution, and structural type identity keys.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation as Ty,
  type_id::canonical_type_key_with_union_resolver,
};
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedJsHostOp, TypedMatchPattern, TypedProgram,
  TypedTypeValue,
};

use super::generics::{build_type_var_subst, insert_type_var_binding};
use super::stdlib::{CORE_STDLIB_INDEX, TypeAliasEntry, TypeAliasMap};
use super::subtype::canonical_type_var_name;

pub(super) fn def_owner_ns(def_ref: Option<&str>) -> &str {
  def_ref.and_then(|r| r.rsplit_once('/').map(|(n, _)| n)).unwrap_or("")
}

fn lookup_entry_in_ns<'m, V>(
  local: &'m HashMap<String, V>,
  stdlib: &'m HashMap<String, V>,
  raw_name: &str,
  current_ns: &str,
  fallback_bare: bool,
) -> Option<(&'m String, &'m V)> {
  let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
  if name.contains('/') {
    return local.get_key_value(name).or_else(|| stdlib.get_key_value(name));
  }
  (!current_ns.is_empty())
    .then(|| local.get_key_value(&format!("{current_ns}/{name}")))
    .flatten()
    .or_else(|| stdlib.get_key_value(&format!("{CORE_NS}/{name}")))
    .or_else(|| fallback_bare.then(|| local.get_key_value(name)).flatten())
}

fn register_named<V: Clone>(
  map: &mut HashMap<String, V>,
  explicit_key: Option<&str>,
  def_ref: Option<&str>,
  anon_fallback: Option<(&str, &str)>,
  val: &V,
) {
  if let Some(key) = explicit_key {
    map.insert(key.to_owned(), val.clone());
  }
  if let Some(r) = def_ref {
    map.entry(r.to_owned()).or_insert_with(|| val.clone());
  } else if let Some((ns, name)) = anon_fallback
    && !ns.is_empty()
  {
    map.entry(format!("{ns}/{name}")).or_insert_with(|| val.clone());
  }
}

pub(super) struct CoreLintEnv<'a> {
  pub(super) external_schemas: &'a BTreeMap<(Arc<str>, Arc<str>), Arc<Ty>>,
  pub(super) defs: HashMap<(Arc<str>, Arc<str>), &'a TypedDef>,
  pub(super) structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) unions: HashMap<String, Vec<Arc<Ty>>>,
  pub(super) type_aliases: TypeAliasMap,
  pub(super) traits: HashMap<String, Arc<CalcitTrait>>,
  pub(super) impls: Vec<(&'a str, &'a TypedImplDef)>,
}

impl<'a> CoreLintEnv<'a> {
  pub(super) fn build(program: &'a TypedProgram) -> Self {
    let mut env = Self {
      external_schemas: &program.external_schemas,
      defs: HashMap::new(),
      structs: HashMap::new(),
      enums: HashMap::new(),
      unions: HashMap::new(),
      type_aliases: HashMap::new(),
      traits: HashMap::new(),
      impls: Vec::new(),
    };

    for ((ext_ns, ext_name), ext_ty) in &program.external_schemas {
      match ext_ns.as_ref() {
        "#deftype" => {
          if let Ty::Fn(sig) = ext_ty.as_ref() {
            let generics = sig.generics.iter().map(|g| Arc::from(canonical_type_var_name(g))).collect();
            env.harvest_type(&sig.return_type, def_owner_ns(Some(ext_name)));
            env.type_aliases.insert(ext_name.to_string(), (generics, sig.return_type.clone()));
          }
        }
        "#union-members" => {
          if let Ty::Tuple(members) = ext_ty.as_ref() {
            let decl_ns = def_owner_ns(Some(ext_name));
            members.iter().for_each(|m| env.harvest_type(m, decl_ns));
            env.unions.insert(ext_name.to_string(), members.to_vec());
          }
        }
        _ => {
          let full_key = format!("{ext_ns}/{ext_name}");
          match ext_ty.as_ref() {
            Ty::StructDef(s) | Ty::Struct(s, _) => env.register_struct(Some(&full_key), None, s),
            Ty::EnumDef(e) | Ty::Enum(e, _) => env.register_enum(Some(&full_key), None, e),
            Ty::TraitSet(ts) if ts.len() == 1 => env.register_trait(Some(&full_key), None, &ts[0]),
            _ => {}
          }
          env.harvest_type(ext_ty, ext_ns);
        }
      }
    }

    for (ns, module) in &program.modules {
      for (name, def) in &module.defs {
        env.defs.insert((ns.clone(), name.clone()), def);
        let full_key = format!("{ns}/{name}");
        env.harvest_type(&def.schema, ns);
        match &def.kind {
          TypedDefKind::StructDef(s) => env.register_struct(Some(&full_key), None, s),
          TypedDefKind::EnumDef(e) => env.register_enum(Some(&full_key), None, e),
          TypedDefKind::TraitDef(t) => env.register_trait(Some(&full_key), None, t),
          TypedDefKind::ImplDef(imp) => {
            if let Some(origin) = &imp.origin {
              env.register_trait(None, None, origin);
            }
            imp.methods.iter().for_each(|(_, m)| env.harvest_expr(m, ns));
            env.impls.push((ns.as_ref(), imp));
          }
          TypedDefKind::Function(f) => env.harvest_fn(f, ns),
          TypedDefKind::GlobalRef { init, value_ty } => {
            env.harvest_type(value_ty, ns);
            env.harvest_expr(init, ns);
          }
          TypedDefKind::Const(expr) => {
            match (&expr.kind, expr.ty.as_ref()) {
              (TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)), _) | (_, Ty::StructDef(s)) => {
                env.register_struct(Some(&full_key), None, s)
              }
              (TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)), _) | (_, Ty::EnumDef(e)) => {
                env.register_enum(Some(&full_key), None, e)
              }
              _ => {}
            }
            env.harvest_expr(expr, ns);
          }
        }
      }
    }
    env
  }

  fn register_struct(&mut self, explicit_key: Option<&str>, anon_ns: Option<&str>, s: &Arc<CalcitStructDef>) {
    let dr = s.definition_ref.as_deref();
    register_named(&mut self.structs, explicit_key, dr, anon_ns.map(|ns| (ns, s.name.ref_str())), s);
    let owner_ns = def_owner_ns(dr);
    s.field_types.iter().for_each(|ft| self.harvest_type(ft, owner_ns));
  }

  fn register_enum(&mut self, explicit_key: Option<&str>, anon_ns: Option<&str>, e: &Arc<CalcitEnumDef>) {
    let dr = e.definition_ref().map(AsRef::as_ref);
    register_named(&mut self.enums, explicit_key, dr, anon_ns.map(|ns| (ns, e.name().ref_str())), e);
    let owner_ns = def_owner_ns(dr).to_owned();
    e.variants()
      .iter()
      .flat_map(|v| v.payload_types())
      .for_each(|pt| self.harvest_type(pt, &owner_ns));
  }

  fn register_trait(&mut self, explicit_key: Option<&str>, anon_ns: Option<&str>, t: &Arc<CalcitTrait>) {
    let dr = t.definition_ref.as_deref();
    register_named(&mut self.traits, explicit_key, dr, anon_ns.map(|ns| (ns, t.name.ref_str())), t);
    t.requires.iter().for_each(|req| self.register_trait(None, None, req));
  }

  pub(super) fn qualify_type_refs_in_ns(&self, ty: &Arc<Ty>, owner_ns: &str) -> Arc<Ty> {
    if owner_ns.is_empty() {
      return ty.clone();
    }
    let is_known = |k: &str| {
      self.structs.contains_key(k)
        || self.enums.contains_key(k)
        || self.unions.contains_key(k)
        || self.traits.contains_key(k)
        || self.type_aliases.contains_key(k)
    };
    crate::calcit::type_refs::map_type_references(ty.clone(), &|name, new_args| {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if !stripped.contains('/') {
        for prefix in [owner_ns, CORE_NS] {
          let cand = format!("{prefix}/{stripped}");
          if is_known(&cand) {
            return Arc::new(Ty::TypeRef(Arc::from(cand), new_args));
          }
        }
      }
      if !is_known(stripped)
        && let Some((r_ns, r_def)) = crate::program::resolve_type_name_in_ns(owner_ns, stripped)
      {
        return Arc::new(Ty::TypeRef(Arc::from(format!("{r_ns}/{r_def}")), new_args));
      }
      Arc::new(Ty::TypeRef(name.clone(), new_args))
    })
  }

  fn harvest_fn(&mut self, f: &TypedFn, ns: &str) {
    f.params
      .iter()
      .chain(f.rest_param.iter())
      .for_each(|p| self.harvest_type(&p.ty, ns));
    self.harvest_type(&f.return_ty, ns);
    f.body.iter().for_each(|expr| self.harvest_expr(expr, ns));
  }

  fn harvest_type(&mut self, ty: &Ty, ns: &str) {
    ty.walk_components(&mut |node| {
      match node {
        Ty::Struct(s, _) | Ty::StructDef(s) => self.register_struct(None, Some(ns), s),
        Ty::Enum(e, _) | Ty::EnumDef(e) => self.register_enum(None, Some(ns), e),
        Ty::DynTrait(t) => self.register_trait(None, Some(ns), t),
        Ty::TraitSet(ts) => ts.iter().for_each(|t| self.register_trait(None, Some(ns), t)),
        _ => {}
      }
      true
    });
  }

  fn harvest_expr(&mut self, expr: &TypedExpr, ns: &str) {
    self.harvest_type(&expr.ty, ns);
    match &expr.kind {
      TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)) => self.register_struct(None, None, s),
      TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => self.register_enum(None, None, e),
      TypedExprKind::TypeValue(TypedTypeValue::Trait(t))
      | TypedExprKind::TraitCall { trait_def: Some(t), .. }
      | TypedExprKind::DynBox { trait_def: t, .. }
      | TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCast { trait_def: t, .. } | TypedJsHostOp::TryJsCast { trait_def: t, .. }) => {
        self.register_trait(None, None, t)
      }
      TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)) => imp.origin.iter().for_each(|o| self.register_trait(None, None, o)),
      TypedExprKind::Let { binding, .. } => self.harvest_type(&binding.ty, ns),
      TypedExprKind::StructConstruct { struct_def: Some(s), .. } => self.register_struct(None, Some(ns), s),
      TypedExprKind::EnumConstruct { enum_def: Some(e), .. } => self.register_enum(None, Some(ns), e),
      TypedExprKind::Match { enum_def, arms, .. } => {
        enum_def.iter().for_each(|e| self.register_enum(None, Some(ns), e));
        for arm in arms {
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            bindings.iter().for_each(|b| self.harvest_type(&b.ty, ns));
          }
        }
      }
      TypedExprKind::ListLiteral { elem_ty, .. } | TypedExprKind::SetLiteral { elem_ty, .. } => self.harvest_type(elem_ty, ns),
      TypedExprKind::MapLiteral { key_ty, val_ty, .. } => {
        self.harvest_type(key_ty, ns);
        self.harvest_type(val_ty, ns);
      }
      TypedExprKind::AnyDowncast { target_ty, .. } => self.harvest_type(target_ty, ns),
      TypedExprKind::Lambda(f) => {
        self.harvest_fn(f, ns);
        return;
      }
      TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCastFn { fn_sig, .. }) => {
        fn_sig
          .arg_types
          .iter()
          .chain(std::iter::once(&fn_sig.return_type))
          .for_each(|a| self.harvest_type(a, ns));
      }
      _ => {}
    }
    expr.for_each_child(|child| self.harvest_expr(child, ns));
  }

  pub(super) fn lookup_struct_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitStructDef>> {
    lookup_entry_in_ns(&self.structs, &CORE_STDLIB_INDEX.structs, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_enum_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitEnumDef>> {
    lookup_entry_in_ns(&self.enums, &CORE_STDLIB_INDEX.enums, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_trait_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitTrait>> {
    lookup_entry_in_ns(&self.traits, &CORE_STDLIB_INDEX.traits, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_type_alias(&self, raw: &str, ns: &str) -> Option<(String, &TypeAliasEntry)> {
    lookup_entry_in_ns(&self.type_aliases, &CORE_STDLIB_INDEX.type_aliases, raw, ns, false).map(|(k, v)| (k.clone(), v))
  }
  pub(super) fn lookup_union_key_and_raw_members(&self, raw: &str, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    lookup_entry_in_ns(&self.unions, &CORE_STDLIB_INDEX.unions, raw, ns, false).map(|(k, v)| (k.clone(), v.clone()))
  }

  pub(super) fn syntactic_type_digest_128(ty: &Arc<Ty>, current_ns: &str) -> (u64, u64) {
    fn hash2(disc: std::mem::Discriminant<Ty>, f: impl Fn(&mut std::collections::hash_map::DefaultHasher)) -> (u64, u64) {
      let run = |seed: u64| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, disc).hash(&mut h);
        f(&mut h);
        h.finish()
      };
      (run(0x9e37_79b9_7f4a_7c15), run(0xc2b2_ae3d_27d4_eb4f))
    }
    fn digest(ty: &Arc<Ty>, ns: &str, memo: &mut HashMap<usize, (u64, u64)>) -> (u64, u64) {
      let ptr = Arc::as_ptr(ty) as usize;
      if let Some(&cached) = memo.get(&ptr) {
        return cached;
      }
      let disc = std::mem::discriminant(ty.as_ref());
      let hs = |s1: &str, s2: &str| hash2(disc, |h| (s1, s2).hash(h));
      let mix = |a: (u64, u64), b: (u64, u64)| hash2(disc, |h| (a, b).hash(h));
      let fold = |init, xs: &[Arc<Ty>], m: &mut HashMap<usize, (u64, u64)>| xs.iter().fold(init, |a, x| mix(a, digest(x, ns, m)));
      let out = match ty.as_ref() {
        Ty::List(e) | Ty::Set(e) | Ty::Ref(e, _) | Ty::Variadic(e) | Ty::Nullable(e) => mix(hs(ns, ""), digest(e, ns, memo)),
        Ty::Map(k, v) => mix(digest(k, ns, memo), digest(v, ns, memo)),
        Ty::Tuple(xs) => fold(hs(ns, &xs.len().to_string()), xs, memo),
        Ty::TypeRef(name, args) => fold(hs(ns, name), args, memo),
        Ty::Struct(s, args) => fold(hs(s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()), args, memo),
        Ty::Enum(e, args) => fold(hs(e.definition_ref().map_or(ns, AsRef::as_ref), e.name().ref_str()), args, memo),
        Ty::StructDef(s) => hs(s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()),
        Ty::EnumDef(e) => hs(e.definition_ref().map_or(ns, AsRef::as_ref), e.name().ref_str()),
        Ty::DynTrait(t) | Ty::TraitDef(t) => hs(t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        Ty::TraitSet(ts) => ts.iter().fold(hs(ns, &ts.len().to_string()), |a, t| {
          mix(a, hs(t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()))
        }),
        Ty::AssocType(b, a, args) => fold(mix(digest(b, ns, memo), hs(ns, a.ref_str())), args, memo),
        Ty::Fn(f) => {
          let acc = fold(hs(ns, &f.generics.join(",")), &f.arg_types, memo);
          mix(
            f.rest_type.as_ref().map_or(acc, |r| mix(acc, digest(r, ns, memo))),
            digest(&f.return_type, ns, memo),
          )
        }
        Ty::Union(u) => fold(hs(ns, u.name.ref_str()), &u.members(), memo),
        Ty::ImplDef(i) => hs(
          ns,
          i.origin
            .as_ref()
            .and_then(|t| t.definition_ref.as_deref())
            .unwrap_or_else(|| i.name.ref_str()),
        ),
        _ => hs(ns, &ty.to_brief_string()),
      };
      memo.insert(ptr, out);
      out
    }
    digest(ty, current_ns, &mut HashMap::new())
  }

  pub(super) fn structural_type_identity_key(&self, ty: &Arc<Ty>, current_ns: &str) -> String {
    struct KeyCtx<'e, 'p> {
      env: &'e CoreLintEnv<'p>,
      active: HashSet<String>,
      budget: usize,
    }
    impl KeyCtx<'_, '_> {
      fn limit(prefix: &str, t: &Arc<Ty>, ns: &str) -> String {
        let (h1, h2) = CoreLintEnv::syntactic_type_digest_128(t, ns);
        format!("{prefix}#{h1:016x}{h2:016x}")
      }
      fn join(&mut self, items: &[Arc<Ty>], sep: &str, ns: &str, d: usize) -> String {
        items.iter().map(|a| self.key(a, ns, d)).collect::<Vec<_>>().join(sep)
      }
      fn nom(tag: &str, dr: Option<&str>, name: &str, args: Option<String>) -> String {
        let r = dr.unwrap_or("<anon>");
        match args {
          Some(a) => format!("{tag}<{r}#{name}<{a}>>"),
          None => format!("{tag}<{r}#{name}>"),
        }
      }
      fn key(&mut self, ty: &Arc<Ty>, current_ns: &str, mut d: usize) -> String {
        if self.budget == 0 {
          return Self::limit("budget_limit", ty, current_ns);
        }
        let (mut cur, mut active_ns, mut pushed) = (ty.clone(), current_ns.to_owned(), Vec::new());
        let cycle_key: Option<String> = loop {
          let Ty::TypeRef(name, args) = cur.as_ref() else { break None };
          let Some((ak, (gens, body))) = self.env.lookup_type_alias(name, &active_ns) else {
            break None;
          };
          if gens.len() != args.len() {
            break None;
          }
          let mut arg_keys = Vec::with_capacity(args.len());
          for a in args.iter() {
            let k = self.key(a, &active_ns, d);
            self.budget = self.budget.saturating_sub(k.len());
            if self.budget == 0 {
              break;
            }
            arg_keys.push(k);
          }
          if self.budget == 0 {
            break Some(Self::limit("budget_limit", &cur, &active_ns));
          }
          let sig = format!("alias:{ak}<{}>", arg_keys.join(","));
          if !self.active.insert(sig.clone()) {
            break Some(format!("rec<{sig}>"));
          }
          if d >= 64 || sig.len() >= self.budget {
            self.active.remove(&sig);
            self.budget = 0;
            break Some(Self::limit("unfold_limit", &cur, &active_ns));
          }
          d += 1;
          pushed.push(sig);
          def_owner_ns(Some(&ak)).clone_into(&mut active_ns);
          cur = if gens.is_empty() {
            body.clone()
          } else {
            let mut subst = HashMap::new();
            for (g, ak) in gens.iter().zip(&arg_keys) {
              insert_type_var_binding(&mut subst, g, Arc::new(Ty::TypeVar(Arc::from(format!("#prekeyed:{ak}")))));
            }
            body.substitute_type_vars(&subst)
          };
        };
        if let Some(rec) = cycle_key {
          pushed.iter().for_each(|k| {
            self.active.remove(k);
          });
          return rec;
        }
        let ns = active_ns.as_str();
        let tid = |t: &CalcitTrait| {
          format!(
            "{}#{}@{:?}",
            t.definition_ref.as_deref().unwrap_or("<anon>"),
            t.name.ref_str(),
            t.runtime_id
          )
        };
        let out = match cur.as_ref() {
          Ty::TypeVar(v) => v
            .strip_prefix("#prekeyed:")
            .map_or_else(|| format!("tv:{}", canonical_type_var_name(v)), str::to_owned),
          Ty::AssocType(b, a, args) => {
            let p = Ty::project_associated_type_with_args(b.clone(), a.clone(), args.clone());
            if p.as_ref() != cur.as_ref() {
              self.key(&p, ns, d + 1)
            } else {
              format!("assoc<{}::{}<{}>", self.key(b, ns, d), a.ref_str(), self.join(args, ",", ns, d))
            }
          }
          Ty::List(i) => format!("list<{}>", self.key(i, ns, d)),
          Ty::Set(i) => format!("set<{}>", self.key(i, ns, d)),
          Ty::Ref(i, _) => format!("ref<{}>", self.key(i, ns, d)),
          Ty::Variadic(i) => format!("var<{}>", self.key(i, ns, d)),
          Ty::Nullable(i) => format!("null<{}>", self.key(i, ns, d)),
          Ty::Map(k, v) => format!("map<{},{}>", self.key(k, ns, d), self.key(v, ns, d)),
          Ty::Tuple(xs) => format!("tuple<[{}]>", self.join(xs, ",", ns, d)),
          Ty::Struct(s, args) => Self::nom(
            "struct",
            s.definition_ref.as_deref(),
            s.name.ref_str(),
            Some(self.join(args, ",", ns, d)),
          ),
          Ty::StructDef(s) => Self::nom("struct_def", s.definition_ref.as_deref(), s.name.ref_str(), None),
          Ty::Enum(e, args) => Self::nom(
            "enum",
            e.definition_ref().map(AsRef::as_ref),
            e.name().ref_str(),
            Some(self.join(args, ",", ns, d)),
          ),
          Ty::EnumDef(e) => Self::nom("enum_def", e.definition_ref().map(AsRef::as_ref), e.name().ref_str(), None),
          Ty::DynTrait(t) => format!("dyn_trait<{}>", tid(t)),
          Ty::TraitSet(ts) => format!("traits<[{}]>", ts.iter().map(|t| tid(t)).collect::<Vec<_>>().join("+")),
          Ty::TypeRef(name, args) => {
            let a = self.join(args, ",", ns, d);
            if let Some(s) = self.env.lookup_struct_by_name(name, ns) {
              Self::nom(
                "struct_ref",
                Some(s.definition_ref.as_deref().unwrap_or(name)),
                s.name.ref_str(),
                Some(a),
              )
            } else if let Some(e) = self.env.lookup_enum_by_name(name, ns) {
              Self::nom(
                "enum_ref",
                Some(e.definition_ref().map_or_else(|| name.as_ref(), AsRef::as_ref)),
                e.name().ref_str(),
                Some(a),
              )
            } else {
              format!("typeref<{ns}::{name}<{a}>>")
            }
          }
          Ty::Fn(f) => {
            let rest = f
              .rest_type
              .as_ref()
              .map_or_else(String::new, |r| format!("..{}", self.key(r, ns, d)));
            format!(
              "fn<({}{rest})->{}>",
              self.join(&f.arg_types, ",", ns, d),
              self.key(&f.return_type, ns, d)
            )
          }
          Ty::Union(u) => format!("union_custom<{}[{}]>", u.name.ref_str(), self.join(&u.members(), "|", ns, d)),
          Ty::TraitDef(t) => format!("trait_def<{}>", t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str())),
          Ty::ImplDef(i) => format!(
            "impl_def<{}>",
            i.origin
              .as_ref()
              .and_then(|t| t.definition_ref.as_deref())
              .unwrap_or_else(|| i.name.ref_str())
          ),
          Ty::OpenFamily(f) => format!("open_family<{}>", f.tag_name()),
          _ => cur.to_brief_string(),
        };
        pushed.iter().for_each(|k| {
          self.active.remove(k);
        });
        self.budget = self.budget.saturating_sub(out.len());
        if self.budget == 0 {
          Self::limit("budget_limit", &cur, ns)
        } else {
          out
        }
      }
    }
    KeyCtx {
      env: self,
      active: HashSet::new(),
      budget: 65_536,
    }
    .key(ty, current_ns, 0)
  }

  pub(super) fn resolve_closed_union_members(&self, ty: &Ty, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    match ty {
      Ty::TypeRef(name, args) if args.is_empty() => self.resolve_union_members_flat(name, ns),
      Ty::Union(u) => {
        if u.name.ref_str() != "BranchJoin"
          && let Some(def_ref) = u.definition_ref()
          && let Some(resolved) = self.resolve_union_members_flat(def_ref, ns)
        {
          return Some(resolved);
        }
        let decl_ns = u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n)).unwrap_or(ns);
        let mut members = Vec::new();
        for raw_m in u.members() {
          let unfolded = self.unfold_type_alias(&self.qualify_type_refs_in_ns(&raw_m, decl_ns), decl_ns);
          if let Some((_, nested)) = self.resolve_closed_union_members(&unfolded, decl_ns) {
            members.extend(nested);
          } else {
            members.push(unfolded);
          }
        }
        let prefix = if u.name.ref_str() == "BranchJoin" {
          "BranchJoin".to_owned()
        } else {
          u.definition_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("UnionDef:{}", u.name.ref_str()))
        };
        let keys: Vec<_> = members.iter().map(|m| self.structural_type_identity_key(m, decl_ns)).collect();
        Some((format!("{prefix}:[{}]", keys.join(",")), members))
      }
      _ => None,
    }
  }

  pub(super) fn resolve_union_members_flat(&self, raw_name: &str, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    fn collect(env: &CoreLintEnv<'_>, key: &str, ns: &str, visited: &mut HashSet<String>, out: &mut Vec<Arc<Ty>>) {
      if !visited.insert(key.to_owned()) {
        return;
      }
      let decl_ns = key.rsplit_once('/').map_or(ns, |(n, _)| n);
      if let Some((_, raw_members)) = env.lookup_union_key_and_raw_members(key, decl_ns) {
        for m in raw_members {
          let u = env.unfold_type_alias(&m, decl_ns);
          if let Ty::TypeRef(nn, na) = u.as_ref()
            && na.is_empty()
            && let Some((nk, _)) = env.lookup_union_key_and_raw_members(nn, decl_ns)
          {
            collect(env, &nk, decl_ns, visited, out);
          } else {
            out.push(u);
          }
        }
      }
    }
    let (root_key, _) = self.lookup_union_key_and_raw_members(raw_name, ns)?;
    let (mut visited, mut out) = (HashSet::new(), Vec::new());
    collect(self, &root_key, ns, &mut visited, &mut out);
    Some((root_key, out))
  }

  /// Unfold `deftype` / non-constructor value-schema `TypeRef` aliases without consulting `PROGRAM_CODE_DATA`.
  pub(super) fn unfold_type_alias(&self, ty: &Arc<Ty>, current_ns: &str) -> Arc<Ty> {
    let (mut cur, mut active_ns, mut visited) = (ty.clone(), current_ns.to_owned(), Vec::new());
    for _ in 0..64 {
      let Ty::TypeRef(name, args) = cur.as_ref() else { return cur };
      if let Some((ak, (gens, body))) = self.lookup_type_alias(name, &active_ns) {
        if gens.len() != args.len() {
          return cur;
        }
        let sig = format!("alias:{ak}:{}", cur.to_brief_string());
        if visited.contains(&sig) {
          return cur;
        }
        visited.push(sig);
        def_owner_ns(Some(&ak)).clone_into(&mut active_ns);
        cur = if gens.is_empty() {
          body.clone()
        } else {
          body.substitute_type_vars(&build_type_var_subst(gens, args))
        };
        continue;
      }
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if args.is_empty()
        && self.lookup_struct_by_name(stripped, &active_ns).is_none()
        && self.lookup_enum_by_name(stripped, &active_ns).is_none()
        && self.lookup_union_key_and_raw_members(stripped, &active_ns).is_none()
        && self.lookup_trait_by_name(stripped, &active_ns).is_none()
      {
        let (c_ns, c_def) = match stripped.split_once('/') {
          Some((n, d)) => (n, d),
          None if !active_ns.is_empty() => (active_ns.as_str(), stripped),
          None => (CORE_NS, stripped),
        };
        let key = (Arc::from(c_ns), Arc::from(c_def));
        let val_schema = self
          .defs
          .get(&key)
          .and_then(|d| matches!(d.kind, TypedDefKind::Const(_) | TypedDefKind::Function(_)).then_some(&d.schema))
          .or_else(|| self.external_schemas.get(&key));
        if let Some(s) = val_schema
          && !matches!(
            s.as_ref(),
            Ty::Dynamic
              | Ty::StructDef(_)
              | Ty::EnumDef(_)
              | Ty::TraitDef(_)
              | Ty::ImplDef(_)
              | Ty::OpenFamily(_)
              | Ty::Macro(_)
              | Ty::Syntax(_)
              | Ty::TraitSet(_)
          )
        {
          let sig = format!("val:{c_ns}/{c_def}");
          if !visited.contains(&sig) {
            visited.push(sig);
            active_ns = c_ns.to_owned();
            cur = s.clone();
            continue;
          }
        }
      }
      return cur;
    }
    cur
  }

  pub(super) fn unfold_raw(&self, ty: &Ty, ns: &str) -> Arc<Ty> {
    match ty {
      Ty::TypeRef(_, _) => self.unfold_type_alias(&Arc::new(ty.clone()), ns),
      _ => Arc::new(ty.clone()),
    }
  }

  pub(super) fn resolve_to_fn(&self, ty: &Ty, ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.unfold_raw(ty, ns).resolve_to_fn()
  }

  pub(super) fn resolve_struct(&self, ty: &Ty, ns: &str) -> Option<(Arc<CalcitStructDef>, Vec<Arc<Ty>>)> {
    match self.unfold_raw(ty, ns).as_ref() {
      Ty::Struct(s, args) => Some((s.clone(), args.as_ref().clone())),
      Ty::TypeRef(name, args) => Some((self.lookup_struct_by_name(name, ns)?, args.as_ref().clone())),
      _ => None,
    }
  }

  pub(super) fn resolve_enum(&self, ty: &Ty, ns: &str) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<Ty>>)> {
    match self.unfold_raw(ty, ns).as_ref() {
      Ty::Enum(e, args) => Some((e.clone(), args.as_ref().clone())),
      Ty::TypeRef(name, args) => Some((self.lookup_enum_by_name(name, ns)?, args.as_ref().clone())),
      _ => None,
    }
  }

  pub(super) fn resolve_trait(&self, ty: &Ty, ns: &str) -> Option<Arc<CalcitTrait>> {
    match self.unfold_raw(ty, ns).as_ref() {
      Ty::DynTrait(t) => Some(t.clone()),
      Ty::TraitSet(ts) if ts.len() == 1 => Some(ts[0].clone()),
      Ty::TypeRef(name, args) if args.is_empty() => self.lookup_trait_by_name(name, ns),
      _ => None,
    }
  }

  fn normalize_for_type_id(&self, ty: &Arc<Ty>, ns: &str) -> Arc<Ty> {
    crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
      let unfolded = self.unfold_type_alias(&Arc::new(Ty::TypeRef(name.clone(), args)), ns);
      match unfolded.as_ref() {
        Ty::TypeRef(uname, uargs) => self
          .lookup_struct_by_name(uname, ns)
          .map(|s| Arc::new(Ty::Struct(s, uargs.clone())))
          .or_else(|| self.lookup_enum_by_name(uname, ns).map(|e| Arc::new(Ty::Enum(e, uargs.clone()))))
          .unwrap_or(unfolded),
        _ => self.normalize_for_type_id(&unfolded, ns),
      }
    })
  }

  pub(super) fn canonical_type_key(&self, ty: &Arc<Ty>, ns: &str) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let normalized = self.normalize_for_type_id(ty, ns);
    let resolve_union = |name: &str| {
      self
        .resolve_union_members_flat(name, ns)
        .map(|(k, ms)| (k, ms.iter().map(|m| self.normalize_for_type_id(m, ns)).collect()))
    };
    canonical_type_key_with_union_resolver(&normalized, None, Some(&resolve_union))
  }
}
