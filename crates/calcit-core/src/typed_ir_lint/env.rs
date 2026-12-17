//! Per-program self-contained lint environment: declaration indexing, harvesting,
//! alias unfolding, closed-union resolution, and structural type identity keys.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation,
  type_id::canonical_type_key_with_union_resolver,
};
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedMatchPattern, TypedProgram, TypedTypeValue,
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
  if !current_ns.is_empty()
    && let Some(found) = local.get_key_value(&format!("{current_ns}/{name}"))
  {
    return Some(found);
  }
  stdlib
    .get_key_value(&format!("{CORE_NS}/{name}"))
    .or_else(|| fallback_bare.then(|| local.get_key_value(name)).flatten())
}

pub(super) struct CoreLintEnv<'a> {
  pub(super) external_schemas: &'a BTreeMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  pub(super) defs: HashMap<(Arc<str>, Arc<str>), &'a TypedDef>,
  pub(super) structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) unions: HashMap<String, Vec<Arc<CalcitTypeAnnotation>>>,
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
          if let CalcitTypeAnnotation::Fn(sig) = ext_ty.as_ref() {
            let generics = sig.generics.iter().map(|g| Arc::from(canonical_type_var_name(g))).collect();
            env.harvest_type(&sig.return_type, def_owner_ns(Some(ext_name)));
            env.type_aliases.insert(ext_name.to_string(), (generics, sig.return_type.clone()));
          }
        }
        "#union-members" => {
          if let CalcitTypeAnnotation::Tuple(members) = ext_ty.as_ref() {
            let decl_ns = def_owner_ns(Some(ext_name));
            for m in members.iter() {
              env.harvest_type(m, decl_ns);
            }
            env.unions.insert(ext_name.to_string(), members.to_vec());
          }
        }
        _ => {
          let full_key = format!("{ext_ns}/{ext_name}");
          match ext_ty.as_ref() {
            CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::Struct(s, _) => env.register_struct(Some(&full_key), s),
            CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::Enum(e, _) => env.register_enum(Some(&full_key), e),
            CalcitTypeAnnotation::TraitSet(ts) if ts.len() == 1 => env.register_trait(Some(&full_key), &ts[0]),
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
          TypedDefKind::StructDef(s) => env.register_struct(Some(&full_key), s),
          TypedDefKind::EnumDef(e) => env.register_enum(Some(&full_key), e),
          TypedDefKind::TraitDef(t) => env.register_trait(Some(&full_key), t),
          TypedDefKind::ImplDef(imp) => {
            if let Some(origin) = &imp.origin {
              env.register_trait(None, origin);
            }
            for (_, m_expr) in &imp.methods {
              env.harvest_expr(m_expr, ns);
            }
            env.impls.push((ns.as_ref(), imp));
          }
          TypedDefKind::Function(f) => env.harvest_fn(f, ns),
          TypedDefKind::GlobalRef { init, value_ty } => {
            env.harvest_type(value_ty, ns);
            env.harvest_expr(init, ns);
          }
          TypedDefKind::Const(expr) => {
            match (&expr.kind, expr.ty.as_ref()) {
              (TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)), _) | (_, CalcitTypeAnnotation::StructDef(s)) => {
                env.register_struct(Some(&full_key), s);
              }
              (TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)), _) | (_, CalcitTypeAnnotation::EnumDef(e)) => {
                env.register_enum(Some(&full_key), e);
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

  fn insert_anon_fallback<V: Clone>(map: &mut HashMap<String, V>, has_def_ref: bool, ns: &str, name: &str, val: &V) {
    if !has_def_ref && !ns.is_empty() {
      map.entry(format!("{ns}/{name}")).or_insert_with(|| val.clone());
    }
  }

  pub(super) fn register_struct(&mut self, explicit_key: Option<&str>, s: &Arc<CalcitStructDef>) {
    if let Some(key) = explicit_key {
      self.structs.insert(key.to_owned(), s.clone());
    }
    if let Some(def_ref) = s.definition_ref.as_deref() {
      self.structs.entry(def_ref.to_owned()).or_insert_with(|| s.clone());
    }
    let owner_ns = def_owner_ns(s.definition_ref.as_deref());
    for ft in s.field_types.iter() {
      self.harvest_type(ft, owner_ns);
    }
  }

  pub(super) fn register_enum(&mut self, explicit_key: Option<&str>, e: &Arc<CalcitEnumDef>) {
    if let Some(key) = explicit_key {
      self.enums.insert(key.to_owned(), e.clone());
    }
    if let Some(def_ref) = e.definition_ref() {
      self.enums.entry(def_ref.to_string()).or_insert_with(|| e.clone());
    }
    let owner_ns = def_owner_ns(e.definition_ref().map(AsRef::as_ref)).to_owned();
    for v in e.variants() {
      for pt in v.payload_types() {
        self.harvest_type(pt, &owner_ns);
      }
    }
  }

  pub(super) fn register_trait(&mut self, explicit_key: Option<&str>, t: &Arc<CalcitTrait>) {
    if let Some(key) = explicit_key {
      self.traits.insert(key.to_owned(), t.clone());
    }
    if let Some(def_ref) = t.definition_ref.as_deref() {
      self.traits.entry(def_ref.to_owned()).or_insert_with(|| t.clone());
    }
    for req in t.requires.iter() {
      self.register_trait(None, req);
    }
  }

  fn register_nominal_in_ns(&mut self, ns: &str, ty: &CalcitTypeAnnotation) {
    match ty {
      CalcitTypeAnnotation::Struct(s, _) | CalcitTypeAnnotation::StructDef(s) => {
        Self::insert_anon_fallback(&mut self.structs, s.definition_ref.is_some(), ns, s.name.ref_str(), s);
        self.register_struct(None, s);
      }
      CalcitTypeAnnotation::Enum(e, _) | CalcitTypeAnnotation::EnumDef(e) => {
        Self::insert_anon_fallback(&mut self.enums, e.definition_ref().is_some(), ns, e.name().ref_str(), e);
        self.register_enum(None, e);
      }
      CalcitTypeAnnotation::DynTrait(t) => {
        Self::insert_anon_fallback(&mut self.traits, t.definition_ref.is_some(), ns, t.name.ref_str(), t);
        self.register_trait(None, t);
      }
      CalcitTypeAnnotation::TraitSet(ts) => {
        for t in ts.iter() {
          Self::insert_anon_fallback(&mut self.traits, t.definition_ref.is_some(), ns, t.name.ref_str(), t);
          self.register_trait(None, t);
        }
      }
      _ => {}
    }
  }

  pub(super) fn qualify_type_refs_in_ns(&self, ty: &Arc<CalcitTypeAnnotation>, owner_ns: &str) -> Arc<CalcitTypeAnnotation> {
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
            return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(cand), new_args));
          }
        }
      }
      if !is_known(stripped)
        && let Some((r_ns, r_def)) = crate::program::resolve_type_name_in_ns(owner_ns, stripped)
      {
        return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{r_ns}/{r_def}")), new_args));
      }
      Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), new_args))
    })
  }

  pub(super) fn harvest_fn(&mut self, f: &TypedFn, ns: &str) {
    for p in f.params.iter().chain(f.rest_param.iter()) {
      self.harvest_type(&p.ty, ns);
    }
    self.harvest_type(&f.return_ty, ns);
    for expr in &f.body {
      self.harvest_expr(expr, ns);
    }
  }

  pub(super) fn harvest_type(&mut self, ty: &CalcitTypeAnnotation, ns: &str) {
    ty.walk_components(&mut |node| {
      self.register_nominal_in_ns(ns, node);
      true
    });
  }

  pub(super) fn harvest_expr(&mut self, expr: &TypedExpr, ns: &str) {
    self.harvest_type(&expr.ty, ns);
    match &expr.kind {
      TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)) => self.register_struct(None, s),
      TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => self.register_enum(None, e),
      TypedExprKind::TypeValue(TypedTypeValue::Trait(t))
      | TypedExprKind::TraitCall { trait_def: Some(t), .. }
      | TypedExprKind::DynBox { trait_def: t, .. }
      | TypedExprKind::JsHostBoundary(
        crate::typed_ir::TypedJsHostOp::JsCast { trait_def: t, .. } | crate::typed_ir::TypedJsHostOp::TryJsCast { trait_def: t, .. },
      ) => self.register_trait(None, t),
      TypedExprKind::TypeValue(TypedTypeValue::Impl(imp)) => {
        if let Some(origin) = &imp.origin {
          self.register_trait(None, origin);
        }
      }
      TypedExprKind::Let { binding, .. } => self.harvest_type(&binding.ty, ns),
      TypedExprKind::StructConstruct { struct_def: Some(s), .. } => {
        Self::insert_anon_fallback(&mut self.structs, s.definition_ref.is_some(), ns, s.name.ref_str(), s);
        self.register_struct(None, s);
      }
      TypedExprKind::EnumConstruct { enum_def: Some(e), .. } => {
        Self::insert_anon_fallback(&mut self.enums, e.definition_ref().is_some(), ns, e.name().ref_str(), e);
        self.register_enum(None, e);
      }
      TypedExprKind::Match { enum_def, arms, .. } => {
        if let Some(e) = enum_def {
          Self::insert_anon_fallback(&mut self.enums, e.definition_ref().is_some(), ns, e.name().ref_str(), e);
          self.register_enum(None, e);
        }
        for arm in arms {
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              self.harvest_type(&b.ty, ns);
            }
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
      TypedExprKind::JsHostBoundary(crate::typed_ir::TypedJsHostOp::JsCastFn { fn_sig, .. }) => {
        for arg in fn_sig.arg_types.iter().chain(std::iter::once(&fn_sig.return_type)) {
          self.harvest_type(arg, ns);
        }
      }
      _ => {}
    }
    expr.for_each_child(|child| self.harvest_expr(child, ns));
  }

  pub(super) fn lookup_struct_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitStructDef>> {
    lookup_entry_in_ns(&self.structs, &CORE_STDLIB_INDEX.structs, raw_name, current_ns, true).map(|(_, v)| v.clone())
  }

  pub(super) fn lookup_enum_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitEnumDef>> {
    lookup_entry_in_ns(&self.enums, &CORE_STDLIB_INDEX.enums, raw_name, current_ns, true).map(|(_, v)| v.clone())
  }

  pub(super) fn lookup_type_alias(&self, raw_name: &str, current_ns: &str) -> Option<(String, &TypeAliasEntry)> {
    lookup_entry_in_ns(&self.type_aliases, &CORE_STDLIB_INDEX.type_aliases, raw_name, current_ns, false).map(|(k, v)| (k.clone(), v))
  }

  pub(super) fn lookup_union_key_and_raw_members(
    &self,
    raw_name: &str,
    current_ns: &str,
  ) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    lookup_entry_in_ns(&self.unions, &CORE_STDLIB_INDEX.unions, raw_name, current_ns, false).map(|(k, v)| (k.clone(), v.clone()))
  }

  pub(super) fn syntactic_type_digest_128(ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> (u64, u64) {
    use std::hash::{Hash, Hasher};

    fn hash2(tag: u64, f: impl Fn(&mut std::collections::hash_map::DefaultHasher)) -> (u64, u64) {
      let run = |seed: u64| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, tag).hash(&mut h);
        f(&mut h);
        h.finish()
      };
      (run(0x9e37_79b9_7f4a_7c15), run(0xc2b2_ae3d_27d4_eb4f))
    }
    fn digest(ty: &Arc<CalcitTypeAnnotation>, ns: &str, memo: &mut HashMap<usize, (u64, u64)>) -> (u64, u64) {
      let ptr = Arc::as_ptr(ty) as usize;
      if let Some(&cached) = memo.get(&ptr) {
        return cached;
      }
      let mix = |a: (u64, u64), b: (u64, u64), tag: u64| hash2(tag, |h| (a, b).hash(h));
      let hs = |tag: u64, s1: &str, s2: &str| hash2(tag, |h| (s1, s2).hash(h));
      let fold = |init: (u64, u64), xs: &[Arc<CalcitTypeAnnotation>], tag: u64, m: &mut HashMap<usize, (u64, u64)>| {
        xs.iter().fold(init, |acc, x| mix(acc, digest(x, ns, m), tag))
      };
      let out = match ty.as_ref() {
        CalcitTypeAnnotation::List(e) => mix(hs(24, ns, ""), digest(e, ns, memo), 24),
        CalcitTypeAnnotation::Set(e) => mix(hs(25, ns, ""), digest(e, ns, memo), 25),
        CalcitTypeAnnotation::Ref(e, _) => mix(hs(26, ns, ""), digest(e, ns, memo), 26),
        CalcitTypeAnnotation::Variadic(e) => mix(hs(27, ns, ""), digest(e, ns, memo), 27),
        CalcitTypeAnnotation::Nullable(e) => mix(hs(28, ns, ""), digest(e, ns, memo), 28),
        CalcitTypeAnnotation::Map(k, v) => mix(digest(k, ns, memo), digest(v, ns, memo), 29),
        CalcitTypeAnnotation::Tuple(xs) => fold(hs(30, ns, &xs.len().to_string()), xs, 30, memo),
        CalcitTypeAnnotation::TypeRef(name, args) => fold(hs(31, ns, name), args, 31, memo),
        CalcitTypeAnnotation::Struct(s, args) => {
          fold(hs(32, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()), args, 32, memo)
        }
        CalcitTypeAnnotation::Enum(e, args) => fold(
          hs(34, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str()),
          args,
          34,
          memo,
        ),
        CalcitTypeAnnotation::StructDef(s) => hs(33, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()),
        CalcitTypeAnnotation::EnumDef(e) => hs(35, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str()),
        CalcitTypeAnnotation::DynTrait(t) => hs(43, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        CalcitTypeAnnotation::TraitSet(ts) => ts.iter().fold(hs(37, ns, &ts.len().to_string()), |acc, t| {
          mix(acc, hs(37, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()), 37)
        }),
        CalcitTypeAnnotation::AssocType(b, a, args) => fold(mix(digest(b, ns, memo), hs(44, ns, a.ref_str()), 44), args, 44, memo),
        CalcitTypeAnnotation::Fn(f) => {
          let acc = fold(hs(38, ns, &f.generics.join(",")), &f.arg_types, 38, memo);
          let acc = f.rest_type.as_ref().map_or(acc, |r| mix(acc, digest(r, ns, memo), 39));
          mix(acc, digest(&f.return_type, ns, memo), 40)
        }
        CalcitTypeAnnotation::Union(u) => fold(hs(41, ns, u.name.ref_str()), &u.members(), 41, memo),
        CalcitTypeAnnotation::TraitDef(t) => hs(42, ns, t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str())),
        CalcitTypeAnnotation::ImplDef(i) => hs(
          43,
          ns,
          i.origin
            .as_ref()
            .and_then(|t| t.definition_ref.as_deref())
            .unwrap_or_else(|| i.name.ref_str()),
        ),
        CalcitTypeAnnotation::OpenFamily(f) => hs(44, ns, f.tag_name()),
        CalcitTypeAnnotation::TypeVar(v) => hs(20, ns, v),
        CalcitTypeAnnotation::TypeSlot(s) => hs(21, ns, s),
        CalcitTypeAnnotation::Syntax(k) => hs(12, ns, &format!("{k:?}")),
        CalcitTypeAnnotation::Macro(m) => hs(23, ns, &format!("{m:?}")),
        _ => hs(1, ns, &ty.to_brief_string()),
      };
      memo.insert(ptr, out);
      out
    }

    digest(ty, current_ns, &mut HashMap::new())
  }

  pub(super) fn structural_type_identity_key(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> String {
    struct KeyCtx<'e, 'p> {
      env: &'e CoreLintEnv<'p>,
      active: HashSet<String>,
      budget: usize,
    }
    impl KeyCtx<'_, '_> {
      fn limit(prefix: &str, t: &Arc<CalcitTypeAnnotation>, ns: &str) -> String {
        let (h1, h2) = CoreLintEnv::syntactic_type_digest_128(t, ns);
        format!("{prefix}#{h1:016x}{h2:016x}")
      }
      fn join(&mut self, items: &[Arc<CalcitTypeAnnotation>], sep: &str, ns: &str, depth: usize) -> String {
        items.iter().map(|a| self.key(a, ns, depth)).collect::<Vec<_>>().join(sep)
      }
      fn key(&mut self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str, mut depth: usize) -> String {
        const MAX_DEPTH: usize = 64;
        if self.budget == 0 {
          return Self::limit("budget_limit", ty, current_ns);
        }
        let (mut current, mut active_ns, mut pushed) = (ty.clone(), current_ns.to_owned(), Vec::new());
        let cycle_key: Option<String> = loop {
          let CalcitTypeAnnotation::TypeRef(name, args) = current.as_ref() else {
            break None;
          };
          let Some((alias_key, (generics, body))) = self.env.lookup_type_alias(name, &active_ns) else {
            break None;
          };
          if generics.len() != args.len() {
            break None;
          }
          let mut arg_keys = Vec::with_capacity(args.len());
          for a in args.iter() {
            let k = self.key(a, &active_ns, depth);
            self.budget = self.budget.saturating_sub(k.len());
            if self.budget == 0 {
              break;
            }
            arg_keys.push(k);
          }
          if self.budget == 0 {
            break Some(Self::limit("budget_limit", &current, &active_ns));
          }
          let visit_sig = format!("alias:{alias_key}<{}>", arg_keys.join(","));
          if !self.active.insert(visit_sig.clone()) {
            break Some(format!("rec<{visit_sig}>"));
          }
          if depth >= MAX_DEPTH || visit_sig.len() >= self.budget {
            self.active.remove(&visit_sig);
            self.budget = 0;
            break Some(Self::limit("unfold_limit", &current, &active_ns));
          }
          depth += 1;
          pushed.push(visit_sig);
          def_owner_ns(Some(&alias_key)).clone_into(&mut active_ns);
          current = if generics.is_empty() {
            body.clone()
          } else {
            let mut subst = HashMap::new();
            for (g, ak) in generics.iter().zip(arg_keys.iter()) {
              insert_type_var_binding(
                &mut subst,
                g,
                Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#prekeyed:{ak}")))),
              );
            }
            body.substitute_type_vars(&subst)
          };
        };
        if let Some(rec) = cycle_key {
          for k in pushed {
            self.active.remove(&k);
          }
          return rec;
        }
        let ns = active_ns.as_str();
        let trait_id = |t: &CalcitTrait| {
          format!(
            "{}#{}@{:?}",
            t.definition_ref.as_deref().unwrap_or("<anon>"),
            t.name.ref_str(),
            t.runtime_id
          )
        };
        let out = match current.as_ref() {
          CalcitTypeAnnotation::TypeVar(v) => v
            .strip_prefix("#prekeyed:")
            .map_or_else(|| format!("tv:{}", canonical_type_var_name(v)), str::to_owned),
          CalcitTypeAnnotation::AssocType(base, assoc, args) => {
            let proj = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
            if proj.as_ref() != current.as_ref() {
              self.key(&proj, ns, depth + 1)
            } else {
              format!(
                "assoc<{}::{}<{}>",
                self.key(base, ns, depth),
                assoc.ref_str(),
                self.join(args, ",", ns, depth)
              )
            }
          }
          CalcitTypeAnnotation::List(i) => format!("list<{}>", self.key(i, ns, depth)),
          CalcitTypeAnnotation::Set(i) => format!("set<{}>", self.key(i, ns, depth)),
          CalcitTypeAnnotation::Ref(i, _) => format!("ref<{}>", self.key(i, ns, depth)),
          CalcitTypeAnnotation::Variadic(i) => format!("var<{}>", self.key(i, ns, depth)),
          CalcitTypeAnnotation::Nullable(i) => format!("null<{}>", self.key(i, ns, depth)),
          CalcitTypeAnnotation::Map(k, v) => format!("map<{},{}>", self.key(k, ns, depth), self.key(v, ns, depth)),
          CalcitTypeAnnotation::Tuple(xs) => format!("tuple<[{}]>", self.join(xs, ",", ns, depth)),
          CalcitTypeAnnotation::Struct(s, args) => format!(
            "struct<{}#{}<{}>>",
            s.definition_ref.as_deref().unwrap_or("<anon>"),
            s.name.ref_str(),
            self.join(args, ",", ns, depth)
          ),
          CalcitTypeAnnotation::StructDef(s) => format!(
            "struct_def<{}#{}>",
            s.definition_ref.as_deref().unwrap_or("<anon>"),
            s.name.ref_str()
          ),
          CalcitTypeAnnotation::Enum(e, args) => format!(
            "enum<{}#{}<{}>>",
            e.definition_ref().map_or("<anon>", |v| v.as_ref()),
            e.name().ref_str(),
            self.join(args, ",", ns, depth)
          ),
          CalcitTypeAnnotation::EnumDef(e) => format!(
            "enum_def<{}#{}>",
            e.definition_ref().map_or("<anon>", |v| v.as_ref()),
            e.name().ref_str()
          ),
          CalcitTypeAnnotation::DynTrait(t) => format!("dyn_trait<{}>", trait_id(t)),
          CalcitTypeAnnotation::TraitSet(ts) => format!("traits<[{}]>", ts.iter().map(|t| trait_id(t)).collect::<Vec<_>>().join("+")),
          CalcitTypeAnnotation::TypeRef(name, args) => {
            let arg_s = self.join(args, ",", ns, depth);
            if let Some(s) = self.env.lookup_struct_by_name(name, ns) {
              format!(
                "struct_ref<{}#{}<{arg_s}>>",
                s.definition_ref.as_deref().unwrap_or(name),
                s.name.ref_str()
              )
            } else if let Some(e) = self.env.lookup_enum_by_name(name, ns) {
              format!(
                "enum_ref<{}#{}<{arg_s}>>",
                e.definition_ref().map_or_else(|| name.as_ref(), |v| v.as_ref()),
                e.name().ref_str()
              )
            } else {
              format!("typeref<{ns}::{name}<{arg_s}>>")
            }
          }
          CalcitTypeAnnotation::Fn(f) => {
            let rest = f
              .rest_type
              .as_ref()
              .map_or_else(String::new, |r| format!("..{}", self.key(r, ns, depth)));
            format!(
              "fn<({}{rest})->{}>",
              self.join(&f.arg_types, ",", ns, depth),
              self.key(&f.return_type, ns, depth)
            )
          }
          CalcitTypeAnnotation::Union(u) => format!("union_custom<{}[{}]>", u.name.ref_str(), self.join(&u.members(), "|", ns, depth)),
          CalcitTypeAnnotation::TraitDef(t) => {
            format!("trait_def<{}>", t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str()))
          }
          CalcitTypeAnnotation::ImplDef(i) => format!(
            "impl_def<{}>",
            i.origin
              .as_ref()
              .and_then(|t| t.definition_ref.as_deref())
              .unwrap_or_else(|| i.name.ref_str())
          ),
          CalcitTypeAnnotation::OpenFamily(f) => format!("open_family<{}>", f.tag_name()),
          _ => current.to_brief_string(),
        };
        for k in pushed {
          self.active.remove(&k);
        }
        self.budget = self.budget.saturating_sub(out.len());
        if self.budget == 0 {
          return Self::limit("budget_limit", &current, ns);
        }
        out
      }
    }
    KeyCtx {
      env: self,
      active: HashSet::new(),
      budget: 65_536,
    }
    .key(ty, current_ns, 0)
  }

  pub(super) fn resolve_closed_union_members(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    match ty {
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => self.resolve_union_members_flat(name, current_ns),
      CalcitTypeAnnotation::Union(u) => {
        if u.name.ref_str() != "BranchJoin"
          && let Some(def_ref) = u.definition_ref()
          && let Some(resolved) = self.resolve_union_members_flat(def_ref, current_ns)
        {
          return Some(resolved);
        }
        let decl_ns = u
          .definition_ref()
          .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
          .unwrap_or(current_ns);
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
        let key = format!(
          "{prefix}:[{}]",
          members
            .iter()
            .map(|m| self.structural_type_identity_key(m, decl_ns))
            .collect::<Vec<_>>()
            .join(",")
        );
        Some((key, members))
      }
      _ => None,
    }
  }

  pub(super) fn resolve_union_members_flat(
    &self,
    raw_name: &str,
    current_ns: &str,
  ) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    let (root_key, _) = self.lookup_union_key_and_raw_members(raw_name, current_ns)?;
    let (mut visited, mut out) = (HashSet::new(), Vec::new());
    self.collect_union_members_into(&root_key, current_ns, &mut visited, &mut out);
    Some((root_key, out))
  }

  pub(super) fn collect_union_members_into(
    &self,
    union_key: &str,
    current_ns: &str,
    visited: &mut HashSet<String>,
    out: &mut Vec<Arc<CalcitTypeAnnotation>>,
  ) {
    if !visited.insert(union_key.to_owned()) {
      return;
    }
    let decl_ns = union_key.rsplit_once('/').map_or(current_ns, |(ns, _)| ns);
    if let Some((_, raw_members)) = self.lookup_union_key_and_raw_members(union_key, decl_ns) {
      for member in raw_members {
        let unfolded = self.unfold_type_alias(&member, decl_ns);
        if let CalcitTypeAnnotation::TypeRef(nested_name, nested_args) = unfolded.as_ref()
          && nested_args.is_empty()
          && let Some((nested_key, _)) = self.lookup_union_key_and_raw_members(nested_name, decl_ns)
        {
          self.collect_union_members_into(&nested_key, decl_ns, visited, out);
        } else {
          out.push(unfolded);
        }
      }
    }
  }

  /// Unfold `deftype` / non-constructor value-schema `TypeRef` aliases without consulting `PROGRAM_CODE_DATA`.
  pub(super) fn unfold_type_alias(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    let (mut current, mut active_ns, mut visited) = (ty.clone(), current_ns.to_owned(), Vec::new());
    for _ in 0..64 {
      let CalcitTypeAnnotation::TypeRef(name, args) = current.as_ref() else {
        return current;
      };
      if let Some((alias_key, (generics, body))) = self.lookup_type_alias(name, &active_ns) {
        if generics.len() != args.len() {
          return current;
        }
        let sig = format!("alias:{alias_key}:{}", current.to_brief_string());
        if visited.contains(&sig) {
          return current;
        }
        visited.push(sig);
        active_ns = alias_key.rsplit_once('/').map(|(ns, _)| ns.to_owned()).unwrap_or_default();
        current = if generics.is_empty() {
          body.clone()
        } else {
          body.substitute_type_vars(&build_type_var_subst(generics, args))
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
        let (cand_ns, cand_def) = match stripped.split_once('/') {
          Some((n, d)) => (n, d),
          None if !active_ns.is_empty() => (active_ns.as_str(), stripped),
          None => (CORE_NS, stripped),
        };
        let lookup_key = (Arc::from(cand_ns), Arc::from(cand_def));
        let val_schema = self
          .defs
          .get(&lookup_key)
          .and_then(|d| matches!(d.kind, TypedDefKind::Const(_) | TypedDefKind::Function(_)).then_some(&d.schema))
          .or_else(|| self.external_schemas.get(&lookup_key));
        if let Some(schema) = val_schema
          && !matches!(
            schema.as_ref(),
            CalcitTypeAnnotation::Dynamic
              | CalcitTypeAnnotation::StructDef(_)
              | CalcitTypeAnnotation::EnumDef(_)
              | CalcitTypeAnnotation::TraitDef(_)
              | CalcitTypeAnnotation::ImplDef(_)
              | CalcitTypeAnnotation::OpenFamily(_)
              | CalcitTypeAnnotation::Macro(_)
              | CalcitTypeAnnotation::Syntax(_)
              | CalcitTypeAnnotation::TraitSet(_)
          )
        {
          let sig = format!("val:{cand_ns}/{cand_def}");
          if !visited.contains(&sig) {
            visited.push(sig);
            active_ns = cand_ns.to_owned();
            current = schema.clone();
            continue;
          }
        }
      }
      return current;
    }
    current
  }

  pub(super) fn unfold_raw(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    match ty {
      CalcitTypeAnnotation::TypeRef(_, _) => self.unfold_type_alias(&Arc::new(ty.clone()), current_ns),
      _ => Arc::new(ty.clone()),
    }
  }

  pub(super) fn resolve_to_fn(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.unfold_raw(ty, current_ns).resolve_to_fn()
  }

  pub(super) fn lookup_trait_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitTrait>> {
    lookup_entry_in_ns(&self.traits, &CORE_STDLIB_INDEX.traits, raw_name, current_ns, true).map(|(_, v)| v.clone())
  }

  pub(super) fn resolve_struct(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    match self.unfold_raw(ty, current_ns).as_ref() {
      CalcitTypeAnnotation::Struct(s, args) => Some((s.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => Some((self.lookup_struct_by_name(name, current_ns)?, args.as_ref().clone())),
      _ => None,
    }
  }

  pub(super) fn resolve_enum(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    match self.unfold_raw(ty, current_ns).as_ref() {
      CalcitTypeAnnotation::Enum(e, args) => Some((e.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => Some((self.lookup_enum_by_name(name, current_ns)?, args.as_ref().clone())),
      _ => None,
    }
  }

  pub(super) fn resolve_trait(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitTrait>> {
    match self.unfold_raw(ty, current_ns).as_ref() {
      CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      CalcitTypeAnnotation::TraitSet(ts) if ts.len() == 1 => Some(ts[0].clone()),
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => self.lookup_trait_by_name(name, current_ns),
      _ => None,
    }
  }

  /// Normalize `TypeRef` references to concrete nodes so `canonical_type_key` works without `PROGRAM_CODE_DATA`.
  pub(super) fn normalize_for_type_id(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
      let unfolded = self.unfold_type_alias(&Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), args)), current_ns);
      match unfolded.as_ref() {
        CalcitTypeAnnotation::TypeRef(uname, uargs) => {
          if let Some(s) = self.lookup_struct_by_name(uname, current_ns) {
            Arc::new(CalcitTypeAnnotation::Struct(s, uargs.clone()))
          } else if let Some(e) = self.lookup_enum_by_name(uname, current_ns) {
            Arc::new(CalcitTypeAnnotation::Enum(e, uargs.clone()))
          } else {
            unfolded
          }
        }
        _ => self.normalize_for_type_id(&unfolded, current_ns),
      }
    })
  }

  /// Self-contained canonical `Any` type key computation without consulting `PROGRAM_CODE_DATA`.
  pub(super) fn canonical_type_key(
    &self,
    ty: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let normalized = self.normalize_for_type_id(ty, current_ns);
    let resolve_union = |name: &str| {
      self
        .resolve_union_members_flat(name, current_ns)
        .map(|(key, members)| (key, members.iter().map(|m| self.normalize_for_type_id(m, current_ns)).collect()))
    };
    canonical_type_key_with_union_resolver(&normalized, None, Some(&resolve_union))
  }
}
