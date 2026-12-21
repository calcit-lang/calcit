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
  TypedDef, TypedDefKind, TypedExpr, TypedExprKind as Kind, TypedFn, TypedImplDef, TypedJsHostOp, TypedMatchPattern, TypedProgram,
  TypedTypeValue,
};

use super::generics::{build_type_var_subst, insert_type_var_binding};
use super::stdlib::{CORE_STDLIB_INDEX, TypeAliasEntry, TypeAliasMap};

pub(super) fn def_owner_ns(def_ref: Option<&str>) -> &str {
  crate::calcit::type_annotation::def_ref_ns(def_ref).unwrap_or("")
}

fn lookup_entry<'m, V>(
  local: &'m HashMap<String, V>,
  stdlib: &'m HashMap<String, V>,
  raw: &str,
  ns: &str,
  bare: bool,
) -> Option<(&'m String, &'m V)> {
  let name = raw.trim_start_matches(['\'', ':']);
  if name.contains('/') {
    return local.get_key_value(name).or_else(|| stdlib.get_key_value(name));
  }
  (!ns.is_empty())
    .then(|| local.get_key_value(&format!("{ns}/{name}")))
    .flatten()
    .or_else(|| stdlib.get_key_value(&format!("{CORE_NS}/{name}")))
    .or_else(|| bare.then(|| local.get_key_value(name)).flatten())
}

fn register_named<V: Clone>(
  map: &mut HashMap<String, V>,
  explicit: Option<&str>,
  dr: Option<&str>,
  anon: Option<(&str, &str)>,
  val: &V,
) {
  if let Some(k) = explicit {
    map.insert(k.to_owned(), val.clone());
  }
  if let Some(r) = dr {
    map.entry(r.to_owned()).or_insert_with(|| val.clone());
  } else if let Some((ns, name)) = anon.filter(|(ns, _)| !ns.is_empty()) {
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
    for ((ns, name), ty) in &program.external_schemas {
      match (ns.as_ref(), ty.as_ref()) {
        ("#deftype", Ty::Fn(sig)) => {
          let gs = sig.generics.iter().map(|g| Arc::from(Ty::canonical_type_var_name(g))).collect();
          env.harvest_type(&sig.return_type, def_owner_ns(Some(name)));
          env.type_aliases.insert(name.to_string(), (gs, sig.return_type.clone()));
        }
        ("#union-members", Ty::Tuple(ms)) => {
          ms.iter().for_each(|m| env.harvest_type(m, def_owner_ns(Some(name))));
          env.unions.insert(name.to_string(), ms.to_vec());
        }
        ("#deftype" | "#union-members", _) => {}
        _ => {
          let full = format!("{ns}/{name}");
          match ty.as_ref() {
            Ty::StructDef(s) | Ty::Struct(s, _) => env.register_struct(Some(&full), None, s),
            Ty::EnumDef(e) | Ty::Enum(e, _) => env.register_enum(Some(&full), None, e),
            Ty::TraitSet(ts) if ts.len() == 1 => env.register_trait(Some(&full), None, &ts[0]),
            _ => {}
          }
          env.harvest_type(ty, ns);
        }
      }
    }
    for (ns, module) in &program.modules {
      for (name, def) in &module.defs {
        env.defs.insert((ns.clone(), name.clone()), def);
        let full = format!("{ns}/{name}");
        env.harvest_type(&def.schema, ns);
        match &def.kind {
          TypedDefKind::StructDef(s) => env.register_struct(Some(&full), None, s),
          TypedDefKind::EnumDef(e) => env.register_enum(Some(&full), None, e),
          TypedDefKind::TraitDef(t) => env.register_trait(Some(&full), None, t),
          TypedDefKind::ImplDef(imp) => {
            imp.origin.iter().for_each(|o| env.register_trait(None, None, o));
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
              (Kind::TypeValue(TypedTypeValue::StructDef(s)), _) | (_, Ty::StructDef(s)) => env.register_struct(Some(&full), None, s),
              (Kind::TypeValue(TypedTypeValue::EnumDef(e)), _) | (_, Ty::EnumDef(e)) => env.register_enum(Some(&full), None, e),
              _ => {}
            }
            env.harvest_expr(expr, ns);
          }
        }
      }
    }
    env
  }

  fn register_struct(&mut self, explicit: Option<&str>, anon_ns: Option<&str>, s: &Arc<CalcitStructDef>) {
    let dr = s.definition_ref.as_deref();
    register_named(&mut self.structs, explicit, dr, anon_ns.map(|ns| (ns, s.name.ref_str())), s);
    s.field_types.iter().for_each(|ft| self.harvest_type(ft, def_owner_ns(dr)));
  }

  fn register_enum(&mut self, explicit: Option<&str>, anon_ns: Option<&str>, e: &Arc<CalcitEnumDef>) {
    let dr = e.definition_ref().map(AsRef::as_ref);
    register_named(&mut self.enums, explicit, dr, anon_ns.map(|ns| (ns, e.name().ref_str())), e);
    let ons = def_owner_ns(dr).to_owned();
    e.variants()
      .iter()
      .flat_map(|v| v.payload_types())
      .for_each(|pt| self.harvest_type(pt, &ons));
  }

  fn register_trait(&mut self, explicit: Option<&str>, anon_ns: Option<&str>, t: &Arc<CalcitTrait>) {
    register_named(
      &mut self.traits,
      explicit,
      t.definition_ref.as_deref(),
      anon_ns.map(|ns| (ns, t.name.ref_str())),
      t,
    );
    t.requires.iter().for_each(|req| self.register_trait(None, None, req));
  }

  fn has_type_name(&self, k: &str) -> bool {
    self.structs.contains_key(k)
      || self.enums.contains_key(k)
      || self.unions.contains_key(k)
      || self.traits.contains_key(k)
      || self.type_aliases.contains_key(k)
  }

  pub(super) fn qualify_type_refs_in_ns(&self, ty: &Arc<Ty>, owner_ns: &str) -> Arc<Ty> {
    if owner_ns.is_empty() {
      return ty.clone();
    }
    crate::calcit::type_refs::map_type_references(ty.clone(), &|name, args| {
      let s = name.trim_start_matches(['\'', ':']);
      if !s.contains('/') {
        for p in [owner_ns, CORE_NS] {
          let c = format!("{p}/{s}");
          if self.has_type_name(&c) {
            return Arc::new(Ty::TypeRef(Arc::from(c), args));
          }
        }
      }
      if !self.has_type_name(s)
        && let Some((rn, rd)) = crate::program::resolve_type_name_in_ns(owner_ns, s)
      {
        return Arc::new(Ty::TypeRef(Arc::from(format!("{rn}/{rd}")), args));
      }
      Arc::new(Ty::TypeRef(name.clone(), args))
    })
  }

  pub(super) fn instantiate_member_type(&self, owner_ns: &str, raw: &Arc<Ty>, bindings: &HashMap<Arc<str>, Arc<Ty>>) -> Arc<Ty> {
    crate::calcit::type_annotation::instantiate_nominal_member_type(Some(owner_ns), raw, bindings, |t, n| {
      self.qualify_type_refs_in_ns(t, n)
    })
  }

  fn harvest_fn(&mut self, f: &TypedFn, ns: &str) {
    f.params.iter().chain(&f.rest_param).for_each(|p| self.harvest_type(&p.ty, ns));
    self.harvest_type(&f.return_ty, ns);
    f.body.iter().for_each(|e| self.harvest_expr(e, ns));
  }

  fn harvest_type(&mut self, ty: &Ty, ns: &str) {
    ty.walk_components(&mut |n| {
      match n {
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
      Kind::TypeValue(TypedTypeValue::StructDef(s)) => self.register_struct(None, None, s),
      Kind::TypeValue(TypedTypeValue::EnumDef(e)) => self.register_enum(None, None, e),
      Kind::TypeValue(TypedTypeValue::Trait(t))
      | Kind::TraitCall { trait_def: Some(t), .. }
      | Kind::DynBox { trait_def: t, .. }
      | Kind::JsHostBoundary(TypedJsHostOp::JsCast { trait_def: t, .. } | TypedJsHostOp::TryJsCast { trait_def: t, .. }) => {
        self.register_trait(None, None, t)
      }
      Kind::TypeValue(TypedTypeValue::Impl(i)) => i.origin.iter().for_each(|o| self.register_trait(None, None, o)),
      Kind::StructConstruct { struct_def: Some(s), .. } => self.register_struct(None, Some(ns), s),
      Kind::EnumConstruct { enum_def: Some(e), .. } => self.register_enum(None, Some(ns), e),
      Kind::Let { binding, .. } => self.harvest_type(&binding.ty, ns),
      Kind::ListLiteral { elem_ty: t, .. } | Kind::SetLiteral { elem_ty: t, .. } | Kind::AnyDowncast { target_ty: t, .. } => {
        self.harvest_type(t, ns)
      }
      Kind::MapLiteral { key_ty, val_ty, .. } => {
        self.harvest_type(key_ty, ns);
        self.harvest_type(val_ty, ns);
      }
      Kind::Match { enum_def, arms, .. } => {
        enum_def.iter().for_each(|e| self.register_enum(None, Some(ns), e));
        for arm in arms {
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            bindings.iter().for_each(|b| self.harvest_type(&b.ty, ns));
          }
        }
      }
      Kind::Lambda(f) => return self.harvest_fn(f, ns),
      Kind::JsHostBoundary(TypedJsHostOp::JsCastFn { fn_sig, .. }) => {
        fn_sig
          .arg_types
          .iter()
          .chain([&fn_sig.return_type])
          .for_each(|a| self.harvest_type(a, ns));
      }
      _ => {}
    }
    expr.for_each_child(|c| self.harvest_expr(c, ns));
  }

  pub(super) fn lookup_struct_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitStructDef>> {
    lookup_entry(&self.structs, &CORE_STDLIB_INDEX.structs, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_enum_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitEnumDef>> {
    lookup_entry(&self.enums, &CORE_STDLIB_INDEX.enums, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_trait_by_name(&self, raw: &str, ns: &str) -> Option<Arc<CalcitTrait>> {
    lookup_entry(&self.traits, &CORE_STDLIB_INDEX.traits, raw, ns, true).map(|(_, v)| v.clone())
  }
  pub(super) fn lookup_type_alias(&self, raw: &str, ns: &str) -> Option<(String, &TypeAliasEntry)> {
    lookup_entry(&self.type_aliases, &CORE_STDLIB_INDEX.type_aliases, raw, ns, false).map(|(k, v)| (k.clone(), v))
  }
  pub(super) fn lookup_union_key_and_raw_members(&self, raw: &str, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    lookup_entry(&self.unions, &CORE_STDLIB_INDEX.unions, raw, ns, false).map(|(k, v)| (k.clone(), v.clone()))
  }

  pub(super) fn syntactic_type_digest_128(ty: &Arc<Ty>, current_ns: &str) -> (u64, u64) {
    fn go(ty: &Arc<Ty>, ns: &str, memo: &mut HashMap<usize, (u64, u64)>) -> (u64, u64) {
      let ptr = Arc::as_ptr(ty) as usize;
      if let Some(&c) = memo.get(&ptr) {
        return c;
      }
      let disc = std::mem::discriminant(ty.as_ref());
      let h2 = |f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
        let r = |seed: u64| {
          let mut h = std::collections::hash_map::DefaultHasher::new();
          (seed, disc).hash(&mut h);
          f(&mut h);
          h.finish()
        };
        (r(0x9e37_79b9_7f4a_7c15), r(0xc2b2_ae3d_27d4_eb4f))
      };
      let hs = |a: &str, b: &str| h2(&|h| (a, b).hash(h));
      let mix = |a: (u64, u64), b: (u64, u64)| h2(&|h| (a, b).hash(h));
      let fold = |init, xs: &[Arc<Ty>], m: &mut HashMap<usize, (u64, u64)>| xs.iter().fold(init, |a, x| mix(a, go(x, ns, m)));
      let out = match ty.as_ref() {
        Ty::List(e) | Ty::Set(e) | Ty::Ref(e, _) | Ty::BufList(e) | Ty::Variadic(e) | Ty::Nullable(e) | Ty::JsPromise(e) => {
          mix(hs(ns, ""), go(e, ns, memo))
        }
        Ty::Map(k, v) => mix(go(k, ns, memo), go(v, ns, memo)),
        Ty::Tuple(xs) => fold(hs(ns, &xs.len().to_string()), xs, memo),
        Ty::TypeRef(n, a) => fold(hs(ns, n), a, memo),
        Ty::Struct(s, a) => fold(hs(s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()), a, memo),
        Ty::Enum(e, a) => fold(hs(e.definition_ref().map_or(ns, AsRef::as_ref), e.name().ref_str()), a, memo),
        Ty::AssocType(b, a, xs) => fold(mix(go(b, ns, memo), hs(ns, a.ref_str())), xs, memo),
        Ty::Fn(f) => {
          let acc = fold(hs(ns, &f.generics.join(",")), &f.arg_types, memo);
          mix(
            f.rest_type.as_ref().map_or(acc, |r| mix(acc, go(r, ns, memo))),
            go(&f.return_type, ns, memo),
          )
        }
        Ty::Union(u) => fold(hs(ns, u.name.ref_str()), &u.members(), memo),
        Ty::TraitSet(ts) => ts.iter().fold(hs(ns, &ts.len().to_string()), |a, t| {
          mix(a, hs(t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()))
        }),
        _ => hs(ns, &ty.to_brief_string()),
      };
      memo.insert(ptr, out);
      out
    }
    go(ty, current_ns, &mut HashMap::new())
  }

  pub(super) fn structural_type_identity_key(&self, ty: &Arc<Ty>, current_ns: &str) -> String {
    fn lim(p: &str, t: &Arc<Ty>, ns: &str) -> String {
      let (h1, h2) = CoreLintEnv::syntactic_type_digest_128(t, ns);
      format!("{p}#{h1:016x}{h2:016x}")
    }
    fn go(env: &CoreLintEnv<'_>, act: &mut HashSet<String>, b: &mut usize, ty: &Arc<Ty>, ns0: &str, mut d: usize) -> String {
      if *b == 0 {
        return lim("budget_limit", ty, ns0);
      }
      let (mut cur, mut ans, mut pushed) = (ty.clone(), ns0.to_owned(), Vec::new());
      let unfold_early = loop {
        let Ty::TypeRef(name, args) = cur.as_ref() else { break None };
        let Some((ak, (gens, body))) = env.lookup_type_alias(name, &ans).filter(|(_, (g, _))| g.len() == args.len()) else {
          break None;
        };
        let mut aks = Vec::with_capacity(args.len());
        for a in args.iter() {
          let k = go(env, act, b, a, &ans, d);
          *b = b.saturating_sub(k.len());
          if *b == 0 {
            break;
          }
          aks.push(k);
        }
        if *b == 0 {
          break Some(lim("budget_limit", &cur, &ans));
        }
        let sig = format!("alias:{ak}<{}>", aks.join(","));
        if !act.insert(sig.clone()) {
          break Some(format!("rec<{sig}>"));
        }
        if d >= 64 || sig.len() >= *b {
          act.remove(&sig);
          *b = 0;
          break Some(lim("unfold_limit", &cur, &ans));
        }
        d += 1;
        pushed.push(sig);
        def_owner_ns(Some(&ak)).clone_into(&mut ans);
        cur = if gens.is_empty() {
          body.clone()
        } else {
          let mut sub = HashMap::new();
          gens
            .iter()
            .zip(&aks)
            .for_each(|(g, k)| insert_type_var_binding(&mut sub, g, Arc::new(Ty::TypeVar(Arc::from(format!("#prekeyed:{k}"))))));
          body.substitute_type_vars(&sub)
        };
      };
      let ns = ans.as_str();
      let result = unfold_early.unwrap_or_else(|| {
        let jn = |xs: &[Arc<Ty>], sep: &str, ac: &mut HashSet<String>, bg: &mut usize| {
          xs.iter().map(|a| go(env, ac, bg, a, ns, d)).collect::<Vec<_>>().join(sep)
        };
        let tid = |t: &CalcitTrait| format!("{:?}#{}@{:?}", t.definition_ref, t.name, t.runtime_id);
        let built = match cur.as_ref() {
          Ty::TypeVar(v) => v
            .strip_prefix("#prekeyed:")
            .map_or_else(|| format!("tv:{}", Ty::canonical_type_var_name(v)), str::to_owned),
          Ty::AssocType(base, a, args) => {
            let p = Ty::project_associated_type_with_args(base.clone(), a.clone(), args.clone());
            if p.as_ref() != cur.as_ref() {
              go(env, act, b, &p, ns, d + 1)
            } else {
              format!("assoc<{}::{a}<{}>>", go(env, act, b, base, ns, d), jn(args, ",", act, b))
            }
          }
          Ty::List(i) | Ty::Set(i) | Ty::Ref(i, _) | Ty::BufList(i) | Ty::Variadic(i) | Ty::Nullable(i) | Ty::JsPromise(i) => {
            format!("{:?}<{}>", std::mem::discriminant(cur.as_ref()), go(env, act, b, i, ns, d))
          }
          Ty::Map(k, v) => format!("map<{},{}>", go(env, act, b, k, ns, d), go(env, act, b, v, ns, d)),
          Ty::Tuple(xs) => format!("tuple<[{}]>", jn(xs, ",", act, b)),
          Ty::Struct(s, a) => format!("S<{:?}#{}<{}>", s.definition_ref, s.name, jn(a, ",", act, b)),
          Ty::StructDef(s) => format!("SD<{:?}#{}>", s.definition_ref, s.name),
          Ty::Enum(e, a) => format!("E<{:?}#{}<{}>", e.definition_ref(), e.name(), jn(a, ",", act, b)),
          Ty::EnumDef(e) => format!("ED<{:?}#{}>", e.definition_ref(), e.name()),
          Ty::DynTrait(t) => format!("DT<{}>", tid(t)),
          Ty::TraitSet(ts) => format!("TS<[{}]>", ts.iter().map(|t| tid(t)).collect::<Vec<_>>().join("+")),
          Ty::TypeRef(name, args) => {
            let a = jn(args, ",", act, b);
            if let Some(s) = env.lookup_struct_by_name(name, ns) {
              format!("SR<{}#{}<{a}>>", s.definition_ref.as_deref().unwrap_or(name), s.name)
            } else if let Some(e) = env.lookup_enum_by_name(name, ns) {
              format!(
                "ER<{}#{}<{a}>>",
                e.definition_ref().map_or_else(|| name.as_ref(), AsRef::as_ref),
                e.name()
              )
            } else {
              format!("TR<{ns}::{name}<{a}>>")
            }
          }
          Ty::Fn(f) => {
            let r = f
              .rest_type
              .as_ref()
              .map_or_else(String::new, |r| format!("..{}", go(env, act, b, r, ns, d)));
            format!(
              "fn<({}{r})->{}>",
              jn(&f.arg_types, ",", act, b),
              go(env, act, b, &f.return_type, ns, d)
            )
          }
          Ty::Union(u) => format!("U<{}[{}]>", u.name, jn(&u.members(), "|", act, b)),
          Ty::TraitDef(t) => format!("TD<{:?}#{}>", t.definition_ref, t.name),
          Ty::ImplDef(i) => format!("ID<{:?}#{}>", i.origin.as_ref().and_then(|t| t.definition_ref.as_deref()), i.name),
          Ty::OpenFamily(f) => format!("OF<{}>", f.tag_name()),
          _ => cur.to_brief_string(),
        };
        *b = b.saturating_sub(built.len());
        if *b == 0 { lim("budget_limit", &cur, ns) } else { built }
      });
      for k in &pushed {
        act.remove(k);
      }
      result
    }
    go(self, &mut HashSet::new(), &mut 65_536, ty, current_ns, 0)
  }

  pub(super) fn resolve_closed_union_members(&self, ty: &Ty, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    match ty {
      Ty::TypeRef(name, args) if args.is_empty() => self.resolve_union_members_flat(name, ns),
      Ty::Union(u) => {
        let def_ref = u.definition_ref();
        if u.name.ref_str() != "BranchJoin"
          && let Some(res) = def_ref.and_then(|r| self.resolve_union_members_flat(r, ns))
        {
          return Some(res);
        }
        let decl_ns = def_ref.map(|r| def_owner_ns(Some(r))).filter(|s| !s.is_empty()).unwrap_or(ns);
        let mut ms = Vec::new();
        for raw_m in u.members() {
          let u_m = self.unfold_type_alias(&self.qualify_type_refs_in_ns(&raw_m, decl_ns), decl_ns);
          if let Some((_, nested)) = self.resolve_closed_union_members(&u_m, decl_ns) {
            ms.extend(nested);
          } else {
            ms.push(u_m);
          }
        }
        let p = if u.name.ref_str() == "BranchJoin" {
          "BranchJoin".to_owned()
        } else {
          def_ref.map_or_else(|| format!("UnionDef:{}", u.name), ToString::to_string)
        };
        let keys: Vec<_> = ms.iter().map(|m| self.structural_type_identity_key(m, decl_ns)).collect();
        Some((format!("{p}:[{}]", keys.join(",")), ms))
      }
      _ => None,
    }
  }

  pub(super) fn resolve_union_members_flat(&self, raw_name: &str, ns: &str) -> Option<(String, Vec<Arc<Ty>>)> {
    fn collect(env: &CoreLintEnv<'_>, key: &str, ns: &str, seen: &mut HashSet<String>, out: &mut Vec<Arc<Ty>>) {
      if !seen.insert(key.to_owned()) {
        return;
      }
      let dns = key.rsplit_once('/').map_or(ns, |(n, _)| n);
      if let Some((_, raw)) = env.lookup_union_key_and_raw_members(key, dns) {
        for m in raw {
          let u = env.unfold_type_alias(&m, dns);
          if let Ty::TypeRef(nn, na) = u.as_ref()
            && na.is_empty()
            && let Some((nk, _)) = env.lookup_union_key_and_raw_members(nn, dns)
          {
            collect(env, &nk, dns, seen, out);
          } else {
            out.push(u);
          }
        }
      }
    }
    let (root, _) = self.lookup_union_key_and_raw_members(raw_name, ns)?;
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    collect(self, &root, ns, &mut seen, &mut out);
    Some((root, out))
  }

  fn has_nominal_type(&self, raw: &str, ns: &str) -> bool {
    lookup_entry(&self.structs, &CORE_STDLIB_INDEX.structs, raw, ns, true).is_some()
      || lookup_entry(&self.enums, &CORE_STDLIB_INDEX.enums, raw, ns, true).is_some()
      || lookup_entry(&self.unions, &CORE_STDLIB_INDEX.unions, raw, ns, false).is_some()
      || lookup_entry(&self.traits, &CORE_STDLIB_INDEX.traits, raw, ns, true).is_some()
  }

  /// Unfold `deftype` / non-constructor value-schema `TypeRef` aliases without consulting `PROGRAM_CODE_DATA`.
  pub(super) fn unfold_type_alias(&self, ty: &Arc<Ty>, current_ns: &str) -> Arc<Ty> {
    let (mut cur, mut ans, mut seen) = (ty.clone(), current_ns.to_owned(), Vec::new());
    for _ in 0..64 {
      let Ty::TypeRef(name, args) = cur.as_ref() else { return cur };
      if let Some((ak, (gens, body))) = self.lookup_type_alias(name, &ans) {
        let sig = format!("alias:{ak}:{}", cur.to_brief_string());
        if gens.len() != args.len() || seen.contains(&sig) {
          return cur;
        }
        seen.push(sig);
        def_owner_ns(Some(&ak)).clone_into(&mut ans);
        cur = if gens.is_empty() {
          body.clone()
        } else {
          body.substitute_type_vars(&build_type_var_subst(gens, args))
        };
        continue;
      }
      if !args.is_empty() {
        return cur;
      }
      let s = name.trim_start_matches(['\'', ':']);
      if self.has_nominal_type(s, &ans) {
        return cur;
      }
      let (c_ns, c_def) = s.split_once('/').unwrap_or((if ans.is_empty() { CORE_NS } else { &ans }, s));
      let key = (Arc::from(c_ns), Arc::from(c_def));
      let val_s = self
        .defs
        .get(&key)
        .and_then(|d| matches!(d.kind, TypedDefKind::Const(_) | TypedDefKind::Function(_)).then_some(&d.schema))
        .or_else(|| self.external_schemas.get(&key));
      if let Some(vs) = val_s
        && !matches!(vs.as_ref(), Ty::Dynamic)
        && !vs.is_non_value_schema_def()
      {
        let sig = format!("val:{c_ns}/{c_def}");
        if !seen.contains(&sig) {
          seen.push(sig);
          ans = c_ns.to_owned();
          cur = vs.clone();
          continue;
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
      let u = self.unfold_type_alias(&Arc::new(Ty::TypeRef(name.clone(), args)), ns);
      match u.as_ref() {
        Ty::TypeRef(un, ua) => self
          .lookup_struct_by_name(un, ns)
          .map(|s| Arc::new(Ty::Struct(s, ua.clone())))
          .or_else(|| self.lookup_enum_by_name(un, ns).map(|e| Arc::new(Ty::Enum(e, ua.clone()))))
          .unwrap_or(u),
        _ => self.normalize_for_type_id(&u, ns),
      }
    })
  }

  pub(super) fn canonical_type_key(&self, ty: &Arc<Ty>, ns: &str) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let norm = self.normalize_for_type_id(ty, ns);
    let resolve_u = |name: &str| {
      self
        .resolve_union_members_flat(name, ns)
        .map(|(k, ms)| (k, ms.iter().map(|m| self.normalize_for_type_id(m, ns)).collect()))
    };
    canonical_type_key_with_union_resolver(&norm, None, Some(&resolve_u))
  }
}
