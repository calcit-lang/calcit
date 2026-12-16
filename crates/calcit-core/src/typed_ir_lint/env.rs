//! Per-program self-contained lint environment: declaration indexing, harvesting,
//! alias unfolding, closed-union resolution, and structural type identity keys.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, canonical_type_key,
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
  if let Some(found) = stdlib.get_key_value(&format!("{CORE_NS}/{name}")) {
    return Some(found);
  }
  if fallback_bare { local.get_key_value(name) } else { None }
}

pub(super) struct CoreLintEnv<'a> {
  pub(super) external_schemas: &'a BTreeMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  pub(super) defs: HashMap<(Arc<str>, Arc<str>), &'a TypedDef>,
  pub(super) structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) unions: HashMap<String, Vec<Arc<CalcitTypeAnnotation>>>,
  pub(super) type_aliases: TypeAliasMap,
  pub(super) type_slots: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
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
      type_slots: HashMap::new(),
      traits: HashMap::new(),
      impls: Vec::new(),
    };

    for ((ext_ns, ext_name), ext_ty) in &program.external_schemas {
      if ext_ns.as_ref() == "#deftype" {
        if let CalcitTypeAnnotation::Fn(sig) = ext_ty.as_ref() {
          let generics: Vec<Arc<str>> = sig.generics.iter().map(|g| Arc::from(canonical_type_var_name(g))).collect();
          env.harvest_type(&sig.return_type, def_owner_ns(Some(ext_name)));
          env.type_aliases.insert(ext_name.to_string(), (generics, sig.return_type.clone()));
        }
        continue;
      }
      if ext_ns.as_ref() == "#union-members" {
        if let CalcitTypeAnnotation::Tuple(members) = ext_ty.as_ref() {
          let decl_ns = def_owner_ns(Some(ext_name));
          for m in members.iter() {
            env.harvest_type(m, decl_ns);
          }
          env.unions.insert(ext_name.to_string(), members.to_vec());
        }
        continue;
      }
      if ext_ns.as_ref() == "#type-slot" {
        env.harvest_type(ext_ty, "");
        env.type_slots.insert(ext_name.clone(), ext_ty.clone());
        continue;
      }
      let full_key = format!("{ext_ns}/{ext_name}");
      match ext_ty.as_ref() {
        CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::Struct(s, _) => env.register_struct(Some(&full_key), s),
        CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::Enum(e, _) => env.register_enum(Some(&full_key), e),
        CalcitTypeAnnotation::Trait(t) => env.register_trait(Some(&full_key), t),
        _ => {}
      }
      env.harvest_type(ext_ty, ext_ns);
    }

    for (ns, module) in &program.modules {
      for (name, def) in &module.defs {
        env.defs.insert((ns.clone(), name.clone()), def);
        let full_key = format!("{ns}/{name}");
        env.harvest_type(&def.schema, ns);
        match &def.kind {
          TypedDefKind::StructDef(s) => {
            env.register_struct(Some(&full_key), s);
          }
          TypedDefKind::EnumDef(e) => {
            env.register_enum(Some(&full_key), e);
          }
          TypedDefKind::TraitDef(t) => {
            env.register_trait(Some(&full_key), t);
          }
          TypedDefKind::ImplDef(imp) => {
            if let Some(origin) = &imp.origin {
              env.register_trait(None, origin);
            }
            for (_, m_expr) in &imp.methods {
              env.harvest_expr(m_expr, ns);
            }
            env.impls.push((ns.as_ref(), imp));
          }
          TypedDefKind::Function(f) => {
            env.harvest_fn(f, ns);
          }
          TypedDefKind::GlobalRef { init, value_ty } => {
            env.harvest_type(value_ty, ns);
            env.harvest_expr(init, ns);
          }
          TypedDefKind::Const(expr) => {
            // `def PointAlias Point` names an existing nominal definition; register the alias key.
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

  fn register_nominal_in_ns(&mut self, ns: &str, ty: &CalcitTypeAnnotation) {
    match ty {
      CalcitTypeAnnotation::Struct(s, _) | CalcitTypeAnnotation::StructDef(s) => {
        if s.definition_ref.is_none() && !ns.is_empty() {
          self.structs.entry(format!("{ns}/{}", s.name)).or_insert_with(|| s.clone());
        }
        self.register_struct(None, s);
      }
      CalcitTypeAnnotation::Enum(e, _) | CalcitTypeAnnotation::EnumDef(e) => {
        if e.definition_ref().is_none() && !ns.is_empty() {
          self.enums.entry(format!("{ns}/{}", e.name())).or_insert_with(|| e.clone());
        }
        self.register_enum(None, e);
      }
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => {
        if t.definition_ref.is_none() && !ns.is_empty() {
          self.traits.entry(format!("{ns}/{}", t.name)).or_insert_with(|| t.clone());
        }
        self.register_trait(None, t);
      }
      CalcitTypeAnnotation::TraitSet(ts) => {
        for t in ts.iter() {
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
    let is_known = |k: &str| -> bool {
      self.structs.contains_key(k)
        || self.enums.contains_key(k)
        || self.unions.contains_key(k)
        || self.traits.contains_key(k)
        || self.type_aliases.contains_key(k)
    };
    crate::calcit::type_refs::map_type_references(ty.clone(), &|name, new_args| {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if !stripped.contains('/') {
        let cand = format!("{owner_ns}/{stripped}");
        if is_known(&cand) {
          return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(cand), new_args));
        }
        let core_cand = format!("{CORE_NS}/{stripped}");
        if is_known(&core_cand) {
          return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(core_cand), new_args));
        }
      }
      if !is_known(stripped)
        && let Some((resolved_ns, resolved_def)) = crate::program::resolve_type_name_in_ns(owner_ns, stripped)
      {
        return Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{resolved_ns}/{resolved_def}")),
          new_args,
        ));
      }
      Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), new_args))
    })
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

  pub(super) fn harvest_fn(&mut self, f: &TypedFn, ns: &str) {
    for p in &f.params {
      self.harvest_type(&p.ty, ns);
    }
    if let Some(rp) = &f.rest_param {
      self.harvest_type(&rp.ty, ns);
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
      TypedExprKind::TypeValue(tv) => match tv {
        TypedTypeValue::StructDef(s) => self.register_struct(None, s),
        TypedTypeValue::EnumDef(e) => self.register_enum(None, e),
        TypedTypeValue::Trait(t) => self.register_trait(None, t),
        TypedTypeValue::Impl(imp) => {
          if let Some(origin) = &imp.origin {
            self.register_trait(None, origin);
          }
        }
      },
      TypedExprKind::Let { binding, .. } => self.harvest_type(&binding.ty, ns),
      TypedExprKind::TraitCall { trait_def: Some(t), .. } => self.register_trait(None, t),
      TypedExprKind::StructConstruct { struct_def: Some(s), .. } => {
        self.register_nominal_in_ns(ns, &CalcitTypeAnnotation::StructDef(s.clone()));
      }
      TypedExprKind::EnumConstruct { enum_def: Some(e), .. } => {
        self.register_nominal_in_ns(ns, &CalcitTypeAnnotation::EnumDef(e.clone()));
      }
      TypedExprKind::Match { enum_def, arms, .. } => {
        if let Some(e) = enum_def {
          self.register_nominal_in_ns(ns, &CalcitTypeAnnotation::EnumDef(e.clone()));
        }
        for arm in arms {
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              self.harvest_type(&b.ty, ns);
            }
          }
        }
      }
      TypedExprKind::ListLiteral { elem_ty, .. } | TypedExprKind::SetLiteral { elem_ty, .. } => {
        self.harvest_type(elem_ty, ns);
      }
      TypedExprKind::MapLiteral { key_ty, val_ty, .. } => {
        self.harvest_type(key_ty, ns);
        self.harvest_type(val_ty, ns);
      }
      TypedExprKind::DynBox { trait_def, .. } => self.register_trait(None, trait_def),
      TypedExprKind::AnyDowncast { target_ty, .. } => self.harvest_type(target_ty, ns),
      TypedExprKind::Lambda(f) => {
        self.harvest_fn(f, ns);
        return;
      }
      TypedExprKind::JsHostBoundary(op) => match op {
        crate::typed_ir::TypedJsHostOp::JsCast { trait_def, .. } | crate::typed_ir::TypedJsHostOp::TryJsCast { trait_def, .. } => {
          self.register_trait(None, trait_def);
        }
        crate::typed_ir::TypedJsHostOp::JsCastFn { fn_sig, .. } => {
          for arg in &fn_sig.arg_types {
            self.harvest_type(arg, ns);
          }
          self.harvest_type(&fn_sig.return_type, ns);
        }
        _ => {}
      },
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
    fn mix(a: (u64, u64), b: (u64, u64), tag: u64) -> (u64, u64) {
      hash2(tag, |h| (a, b).hash(h))
    }
    fn hs(tag: u64, s1: &str, s2: &str) -> (u64, u64) {
      hash2(tag, |h| (s1, s2).hash(h))
    }
    fn fold_list(
      mut acc: (u64, u64),
      xs: &[Arc<CalcitTypeAnnotation>],
      tag: u64,
      ns: &str,
      memo: &mut HashMap<usize, (u64, u64)>,
    ) -> (u64, u64) {
      for x in xs {
        acc = mix(acc, digest(x, ns, memo), tag);
      }
      acc
    }
    fn digest(ty: &Arc<CalcitTypeAnnotation>, ns: &str, memo: &mut HashMap<usize, (u64, u64)>) -> (u64, u64) {
      let ptr = Arc::as_ptr(ty) as usize;
      if let Some(&cached) = memo.get(&ptr) {
        return cached;
      }
      let out = match ty.as_ref() {
        CalcitTypeAnnotation::List(e)
        | CalcitTypeAnnotation::Set(e)
        | CalcitTypeAnnotation::Ref(e, _)
        | CalcitTypeAnnotation::Variadic(e)
        | CalcitTypeAnnotation::Nullable(e) => {
          let tag = match ty.as_ref() {
            CalcitTypeAnnotation::List(_) => 24,
            CalcitTypeAnnotation::Set(_) => 25,
            CalcitTypeAnnotation::Ref(_, _) => 26,
            CalcitTypeAnnotation::Variadic(_) => 27,
            _ => 28,
          };
          mix(hs(tag, ns, ""), digest(e, ns, memo), tag)
        }
        CalcitTypeAnnotation::Map(k, v) => mix(digest(k, ns, memo), digest(v, ns, memo), 29),
        CalcitTypeAnnotation::Tuple(xs) => fold_list(hs(30, ns, &xs.len().to_string()), xs, 30, ns, memo),
        CalcitTypeAnnotation::TypeRef(name, args) => fold_list(hs(31, ns, name), args, 31, ns, memo),
        CalcitTypeAnnotation::Struct(s, args) => fold_list(
          hs(32, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()),
          args,
          32,
          ns,
          memo,
        ),
        CalcitTypeAnnotation::Enum(e, args) => fold_list(
          hs(34, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str()),
          args,
          34,
          ns,
          memo,
        ),
        CalcitTypeAnnotation::StructDef(s) => hs(33, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str()),
        CalcitTypeAnnotation::EnumDef(e) => hs(35, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str()),
        CalcitTypeAnnotation::Trait(t) => hs(36, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        CalcitTypeAnnotation::DynTrait(t) => hs(43, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        CalcitTypeAnnotation::TraitSet(ts) => ts.iter().fold(hs(37, ns, &ts.len().to_string()), |acc, t| {
          mix(acc, hs(37, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()), 37)
        }),
        CalcitTypeAnnotation::AssocType(base, assoc, args) => {
          fold_list(mix(digest(base, ns, memo), hs(44, ns, assoc.ref_str()), 44), args, 44, ns, memo)
        }
        CalcitTypeAnnotation::Fn(f) => {
          let mut acc = fold_list(hs(38, ns, &f.generics.join(",")), &f.arg_types, 38, ns, memo);
          if let Some(r) = &f.rest_type {
            acc = mix(acc, digest(r, ns, memo), 39);
          }
          mix(acc, digest(&f.return_type, ns, memo), 40)
        }
        CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
          Calcit::UnionDef(u) => fold_list(hs(41, ns, u.name.ref_str()), &u.members(), 41, ns, memo),
          other => hs(42, ns, &format!("{other:?}")),
        },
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
      fn struct_fields(&mut self, s: &CalcitStructDef, ns: &str, depth: usize) -> String {
        s.fields
          .iter()
          .zip(s.field_types.iter())
          .map(|(f, ft)| format!("{}:{}", f.ref_str(), self.key(ft, ns, depth)))
          .collect::<Vec<_>>()
          .join(",")
      }
      fn key(&mut self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str, mut depth: usize) -> String {
        const MAX_DEPTH: usize = 64;
        if self.budget == 0 {
          return Self::limit("budget_limit", ty, current_ns);
        }
        let (mut current, mut active_ns, mut pushed) = (ty.clone(), current_ns.to_owned(), Vec::new());
        let cycle_key: Option<String> = loop {
          match current.as_ref() {
            CalcitTypeAnnotation::TypeSlot(slot) => {
              let clean = slot.trim_start_matches('*').trim_start_matches(':');
              let Some(bound) = self.env.type_slots.get(clean).cloned() else {
                break None;
              };
              let k = format!("slot:{clean}");
              if !self.active.insert(k.clone()) {
                break Some(format!("rec<{k}>"));
              }
              if depth >= MAX_DEPTH || self.budget == 0 {
                self.active.remove(&k);
                break Some(Self::limit("unfold_limit", &current, &active_ns));
              }
              depth += 1;
              pushed.push(k);
              current = bound;
            }
            CalcitTypeAnnotation::TypeRef(name, args) => {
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
            }
            _ => break None,
          }
        };
        if let Some(rec) = cycle_key {
          for k in pushed {
            self.active.remove(&k);
          }
          return rec;
        }
        let ns = active_ns.as_str();
        let out = match current.as_ref() {
          CalcitTypeAnnotation::Syntax(k) => format!("syntax:{k:?}"),
          CalcitTypeAnnotation::Macro(m) => format!("macro<{m:?}>"),
          CalcitTypeAnnotation::TypeSlot(s) => format!("typeslot<{s}>"),
          CalcitTypeAnnotation::TypeVar(v) => v
            .strip_prefix("#prekeyed:")
            .map_or_else(|| format!("tv:{}", canonical_type_var_name(v)), str::to_owned),
          CalcitTypeAnnotation::AssocType(base, assoc, args) => {
            let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
            if projected.as_ref() != current.as_ref() {
              self.key(&projected, ns, depth + 1)
            } else {
              let bk = self.key(base, ns, depth);
              if args.is_empty() {
                format!("assoc<{bk}::{}>", assoc.ref_str())
              } else {
                format!("assoc<{bk}::{}<{}>>", assoc.ref_str(), self.join(args, ",", ns, depth))
              }
            }
          }
          CalcitTypeAnnotation::List(inner)
          | CalcitTypeAnnotation::Set(inner)
          | CalcitTypeAnnotation::Ref(inner, _)
          | CalcitTypeAnnotation::Variadic(inner)
          | CalcitTypeAnnotation::Nullable(inner) => {
            let prefix = match current.as_ref() {
              CalcitTypeAnnotation::List(_) => "list",
              CalcitTypeAnnotation::Set(_) => "set",
              CalcitTypeAnnotation::Ref(_, _) => "ref",
              CalcitTypeAnnotation::Variadic(_) => "var",
              _ => "null",
            };
            format!("{prefix}<{}>", self.key(inner, ns, depth))
          }
          CalcitTypeAnnotation::Map(k, v) => format!("map<{},{}>", self.key(k, ns, depth), self.key(v, ns, depth)),
          CalcitTypeAnnotation::Tuple(xs) => format!("tuple<[{}]>", self.join(xs, ",", ns, depth)),
          CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::Struct(s, _) => {
            let (owner, fields) = (s.definition_ref.as_deref().unwrap_or("<anon>"), self.struct_fields(s, ns, depth));
            match current.as_ref() {
              CalcitTypeAnnotation::Struct(_, args) => {
                format!(
                  "struct<{owner}#{}[{fields}]<{}>>",
                  s.name.ref_str(),
                  self.join(args, ",", ns, depth)
                )
              }
              _ => format!("struct_def<{owner}#{}[{fields}]>", s.name.ref_str()),
            }
          }
          CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::Enum(e, _) => {
            let owner = e.definition_ref().map_or("<anon>", |v| v.as_ref());
            match current.as_ref() {
              CalcitTypeAnnotation::Enum(_, args) => {
                format!("enum<{owner}#{}<{}>>", e.name().ref_str(), self.join(args, ",", ns, depth))
              }
              _ => {
                let vars = e
                  .variants()
                  .iter()
                  .map(|v| format!("{}:({})", v.tag.ref_str(), self.join(v.payload_types(), ",", ns, depth)))
                  .collect::<Vec<_>>()
                  .join("|");
                format!("enum_def<{owner}#{}{{{vars}}}>", e.name().ref_str())
              }
            }
          }
          CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => {
            let kind = if matches!(current.as_ref(), CalcitTypeAnnotation::Trait(_)) {
              "trait"
            } else {
              "dyn_trait"
            };
            format!(
              "{kind}<{}#{}@{:?}>",
              t.definition_ref.as_deref().unwrap_or("<anon>"),
              t.name.ref_str(),
              t.runtime_id
            )
          }
          CalcitTypeAnnotation::TraitSet(ts) => format!(
            "traits<[{}]>",
            ts.iter()
              .map(|t| format!(
                "{}#{}@{:?}",
                t.definition_ref.as_deref().unwrap_or("<anon>"),
                t.name.ref_str(),
                t.runtime_id
              ))
              .collect::<Vec<_>>()
              .join("+")
          ),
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
            let params = self.join(&f.arg_types, ",", ns, depth);
            let rest = f
              .rest_type
              .as_ref()
              .map_or_else(String::new, |r| format!("..{}", self.key(r, ns, depth)));
            format!("fn<({params}{rest})->{}>", self.key(&f.return_type, ns, depth))
          }
          CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
            Calcit::UnionDef(u) => format!("union_custom<{}[{}]>", u.name.ref_str(), self.join(&u.members(), "|", ns, depth)),
            other => format!("custom<{other:?}>"),
          },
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
      CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
        Calcit::UnionDef(u) => {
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
          let mut members: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
          for raw_m in u.members() {
            let qualified = self.qualify_type_refs_in_ns(&raw_m, decl_ns);
            let unfolded = self.unfold_type_alias(&qualified, decl_ns);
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
              .map(|r| r.to_string())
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
      },
      _ => None,
    }
  }

  pub(super) fn resolve_union_members_flat(
    &self,
    raw_name: &str,
    current_ns: &str,
  ) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    let (root_key, _) = self.lookup_union_key_and_raw_members(raw_name, current_ns)?;
    let mut visited = HashSet::new();
    let mut out = Vec::new();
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
    let decl_ns = union_key.rsplit_once('/').map(|(ns, _)| ns).unwrap_or(current_ns);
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

  /// Unfold `TypeSlot` bindings and `deftype` / non-constructor value-schema `TypeRef` aliases
  /// without consulting `PROGRAM_CODE_DATA`, stopping at concrete types or nominal `Struct`/`Enum`/`Union`/`Trait`.
  pub(super) fn unfold_type_alias(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    let mut current = ty.clone();
    let mut active_ns = current_ns.to_owned();
    let mut visited: Vec<String> = Vec::new();

    for _ in 0..64 {
      match current.as_ref() {
        CalcitTypeAnnotation::TypeSlot(slot) => {
          let clean = slot.trim_start_matches('*').trim_start_matches(':');
          let key = format!("slot:{clean}");
          if visited.contains(&key) {
            return current;
          }
          let Some(bound) = self.type_slots.get(clean) else {
            return current;
          };
          visited.push(key);
          current = bound.clone();
        }
        CalcitTypeAnnotation::TypeRef(name, args) => {
          if let Some((alias_key, (generics, body))) = self.lookup_type_alias(name, &active_ns) {
            if generics.len() != args.len() {
              return current;
            }
            let visit_sig = format!("alias:{alias_key}:{}", current.to_brief_string());
            if visited.contains(&visit_sig) {
              return current;
            }
            visited.push(visit_sig);
            active_ns = alias_key.rsplit_once('/').map(|(ns, _)| ns.to_owned()).unwrap_or_default();
            if generics.is_empty() {
              current = body.clone();
            } else {
              current = body.substitute_type_vars(&build_type_var_subst(generics, args));
            }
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
                  | CalcitTypeAnnotation::Custom(_)
                  | CalcitTypeAnnotation::Macro(_)
                  | CalcitTypeAnnotation::Syntax(_)
                  | CalcitTypeAnnotation::Trait(_)
                  | CalcitTypeAnnotation::TraitSet(_)
              )
            {
              let visit_sig = format!("val:{cand_ns}/{cand_def}");
              if !visited.contains(&visit_sig) {
                visited.push(visit_sig);
                active_ns = cand_ns.to_owned();
                current = schema.clone();
                continue;
              }
            }
          }
          return current;
        }
        _ => return current,
      }
    }
    current
  }

  pub(super) fn unfold_raw(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    match ty {
      CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::TypeRef(_, _) => {
        self.unfold_type_alias(&Arc::new(ty.clone()), current_ns)
      }
      _ => Arc::new(ty.clone()),
    }
  }

  pub(super) fn resolve_to_fn(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let unfolded = self.unfold_raw(ty, current_ns);
    unfolded.resolve_to_fn()
  }

  pub(super) fn lookup_trait_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitTrait>> {
    lookup_entry_in_ns(&self.traits, &CORE_STDLIB_INDEX.traits, raw_name, current_ns, true).map(|(_, v)| v.clone())
  }

  pub(super) fn resolve_struct(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    let unfolded = self.unfold_raw(ty, current_ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Struct(s, args) => Some((s.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let s = self.lookup_struct_by_name(name, current_ns)?;
        Some((s, args.as_ref().clone()))
      }
      _ => None,
    }
  }

  pub(super) fn resolve_enum(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    let unfolded = self.unfold_raw(ty, current_ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Enum(e, args) => Some((e.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let e = self.lookup_enum_by_name(name, current_ns)?;
        Some((e, args.as_ref().clone()))
      }
      _ => None,
    }
  }

  pub(super) fn resolve_trait(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitTrait>> {
    let unfolded = self.unfold_raw(ty, current_ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => self.lookup_trait_by_name(name, current_ns),
      _ => None,
    }
  }

  /// Normalize `TypeRef` and `TypeSlot` references to concrete nodes so
  /// `canonical_type_key` can compute deterministic keys without touching
  /// `PROGRAM_CODE_DATA`.
  pub(super) fn normalize_for_type_id(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    let unfolded = self.unfold_type_alias(ty, current_ns);
    let norm_list = |xs: &[Arc<CalcitTypeAnnotation>]| Arc::new(xs.iter().map(|a| self.normalize_for_type_id(a, current_ns)).collect());
    match unfolded.as_ref() {
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let norm_args = norm_list(args);
        if let Some(s) = self.lookup_struct_by_name(name, current_ns) {
          return Arc::new(CalcitTypeAnnotation::Struct(s, norm_args));
        }
        if let Some(e) = self.lookup_enum_by_name(name, current_ns) {
          return Arc::new(CalcitTypeAnnotation::Enum(e, norm_args));
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), norm_args))
      }
      CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(self.normalize_for_type_id(inner, current_ns))),
      CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(self.normalize_for_type_id(inner, current_ns))),
      CalcitTypeAnnotation::Ref(inner, note) => {
        Arc::new(CalcitTypeAnnotation::Ref(self.normalize_for_type_id(inner, current_ns), *note))
      }
      CalcitTypeAnnotation::Nullable(inner) => Arc::new(CalcitTypeAnnotation::Nullable(self.normalize_for_type_id(inner, current_ns))),
      CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
        self.normalize_for_type_id(k, current_ns),
        self.normalize_for_type_id(v, current_ns),
      )),
      CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(norm_list(items))),
      CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(s.clone(), norm_list(args))),
      CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(e.clone(), norm_list(args))),
      CalcitTypeAnnotation::Fn(sig) => {
        let mut cloned = sig.as_ref().clone();
        cloned.arg_types = sig.arg_types.iter().map(|a| self.normalize_for_type_id(a, current_ns)).collect();
        cloned.rest_type = sig.rest_type.as_ref().map(|r| self.normalize_for_type_id(r, current_ns));
        cloned.return_type = self.normalize_for_type_id(&sig.return_type, current_ns);
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
      }
      _ => unfolded,
    }
  }

  /// Self-contained canonical `Any` type key computation that resolves `defunion`
  /// `TypeRef`s from `CoreLintEnv` without consulting `PROGRAM_CODE_DATA`.
  pub(super) fn canonical_type_key(
    &self,
    ty: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let normalized = self.normalize_for_type_id(ty, current_ns);
    self.canonical_type_key_with_unions(&normalized, current_ns, &mut HashSet::new())
  }

  pub(super) fn canonical_type_key_with_unions(
    &self,
    normalized: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
    visiting_unions: &mut HashSet<String>,
  ) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let join_keys = |items: &[Arc<CalcitTypeAnnotation>], visiting: &mut HashSet<String>| -> Result<String, _> {
      items
        .iter()
        .map(|item| self.canonical_type_key_with_unions(item, current_ns, visiting))
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join(","))
    };
    match normalized.as_ref() {
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
        if let Some((union_key, members)) = self.resolve_union_members_flat(name, current_ns) {
          if visiting_unions.insert(union_key.clone()) {
            let check = members.iter().try_for_each(|m| {
              let nm = self.normalize_for_type_id(m, current_ns);
              self.canonical_type_key_with_unions(&nm, current_ns, visiting_unions).map(|_| ())
            });
            visiting_unions.remove(&union_key);
            check?;
          }
          return Ok(format!("union:{union_key}"));
        }
        canonical_type_key(normalized, None)
      }
      CalcitTypeAnnotation::List(inner)
      | CalcitTypeAnnotation::Set(inner)
      | CalcitTypeAnnotation::Ref(inner, _)
      | CalcitTypeAnnotation::Nullable(inner) => {
        let tag = match normalized.as_ref() {
          CalcitTypeAnnotation::List(_) => "list",
          CalcitTypeAnnotation::Set(_) => "set",
          CalcitTypeAnnotation::Ref(_, _) => "ref",
          _ => "js-nullish",
        };
        Ok(format!(
          "{tag}<{}>",
          self.canonical_type_key_with_unions(inner, current_ns, visiting_unions)?
        ))
      }
      CalcitTypeAnnotation::Tuple(items) => Ok(format!("tuple<{}>", join_keys(items, visiting_unions)?)),
      CalcitTypeAnnotation::Map(k, v) => Ok(format!(
        "map<{},{}>",
        self.canonical_type_key_with_unions(k, current_ns, visiting_unions)?,
        self.canonical_type_key_with_unions(v, current_ns, visiting_unions)?
      )),
      CalcitTypeAnnotation::Struct(s, args) if !args.is_empty() && s.generics.len() == args.len() => {
        if s.definition_ref.as_deref() == Some("calcit.core/JsValue") {
          return canonical_type_key(normalized, None);
        }
        let name = s
          .definition_ref
          .as_deref()
          .map_or_else(|| s.name.ref_str(), |r| r.trim_start_matches('\''));
        Ok(format!("struct:{name}[{}]", join_keys(args, visiting_unions)?))
      }
      CalcitTypeAnnotation::Enum(e, args) if !args.is_empty() && e.generics().len() == args.len() => {
        let name = e
          .definition_ref()
          .map_or_else(|| e.name().ref_str(), |r| r.trim_start_matches('\''));
        Ok(format!("enum:{name}[{}]", join_keys(args, visiting_unions)?))
      }
      _ => canonical_type_key(normalized, None),
    }
  }
}
