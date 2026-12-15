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

use super::stdlib::{CORE_STDLIB_INDEX, TypeAliasEntry, TypeAliasMap};
use super::subtype::canonical_type_var_name;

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
          let decl_ns = ext_name.rsplit_once('/').map(|(ns, _)| ns).unwrap_or("");
          env.harvest_type(&sig.return_type, decl_ns);
          env.type_aliases.insert(ext_name.to_string(), (generics, sig.return_type.clone()));
        }
        continue;
      }
      if ext_ns.as_ref() == "#union-members" {
        if let CalcitTypeAnnotation::Tuple(members) = ext_ty.as_ref() {
          let decl_ns = ext_name.rsplit_once('/').map(|(ns, _)| ns).unwrap_or("");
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
        CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::StructValue(s) => env.register_struct(Some(&full_key), s),
        CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::EnumValue(e) => env.register_enum(Some(&full_key), e),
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
    let owner_ns = s
      .definition_ref
      .as_deref()
      .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
      .unwrap_or("");
    if let Some(def_ref) = s.definition_ref.as_deref() {
      self.structs.entry(def_ref.to_owned()).or_insert_with(|| s.clone());
    }
    for ft in s.field_types.iter() {
      self.harvest_type(ft, owner_ns);
    }
  }

  pub(super) fn register_enum(&mut self, explicit_key: Option<&str>, e: &Arc<CalcitEnumDef>) {
    if let Some(key) = explicit_key {
      self.enums.insert(key.to_owned(), e.clone());
    }
    let owner_ns = e
      .definition_ref()
      .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
      .unwrap_or("")
      .to_owned();
    if let Some(def_ref) = e.definition_ref() {
      self.enums.entry(def_ref.to_string()).or_insert_with(|| e.clone());
    }
    for v in e.variants() {
      for pt in v.payload_types() {
        self.harvest_type(pt, &owner_ns);
      }
    }
  }

  pub(super) fn qualify_type_refs_in_ns(&self, ty: &Arc<CalcitTypeAnnotation>, owner_ns: &str) -> Arc<CalcitTypeAnnotation> {
    if owner_ns.is_empty() {
      return ty.clone();
    }
    match ty.as_ref() {
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let new_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| self.qualify_type_refs_in_ns(a, owner_ns)).collect();
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        let is_known = |k: &str| -> bool {
          self.structs.contains_key(k)
            || self.enums.contains_key(k)
            || self.unions.contains_key(k)
            || self.traits.contains_key(k)
            || self.type_aliases.contains_key(k)
        };
        if !stripped.contains('/') {
          let cand = format!("{owner_ns}/{stripped}");
          if is_known(&cand) {
            return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(cand), Arc::new(new_args)));
          }
          let core_cand = format!("calcit.core/{stripped}");
          if is_known(&core_cand) {
            return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(core_cand), Arc::new(new_args)));
          }
        }
        if !is_known(stripped)
          && let Some((resolved_ns, resolved_def)) = crate::program::resolve_type_name_in_ns(owner_ns, stripped)
        {
          let resolved_key = format!("{resolved_ns}/{resolved_def}");
          return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(resolved_key), Arc::new(new_args)));
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(new_args)))
      }
      CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(self.qualify_type_refs_in_ns(inner, owner_ns))),
      CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(self.qualify_type_refs_in_ns(inner, owner_ns))),
      CalcitTypeAnnotation::Ref(inner, note) => {
        Arc::new(CalcitTypeAnnotation::Ref(self.qualify_type_refs_in_ns(inner, owner_ns), *note))
      }
      CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(self.qualify_type_refs_in_ns(inner, owner_ns))),
      CalcitTypeAnnotation::Nullable(inner, origin) => Arc::new(CalcitTypeAnnotation::Nullable(
        self.qualify_type_refs_in_ns(inner, owner_ns),
        *origin,
      )),
      CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
        self.qualify_type_refs_in_ns(k, owner_ns),
        self.qualify_type_refs_in_ns(v, owner_ns),
      )),
      CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
        items.iter().map(|i| self.qualify_type_refs_in_ns(i, owner_ns)).collect(),
      ))),
      CalcitTypeAnnotation::Struct(s, items) => Arc::new(CalcitTypeAnnotation::Struct(
        s.clone(),
        Arc::new(items.iter().map(|i| self.qualify_type_refs_in_ns(i, owner_ns)).collect()),
      )),
      CalcitTypeAnnotation::Enum(e, items) => Arc::new(CalcitTypeAnnotation::Enum(
        e.clone(),
        Arc::new(items.iter().map(|i| self.qualify_type_refs_in_ns(i, owner_ns)).collect()),
      )),
      _ => ty.clone(),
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
    match ty {
      CalcitTypeAnnotation::Struct(s, args) => {
        if s.definition_ref.is_none() && !ns.is_empty() {
          self.structs.entry(format!("{ns}/{}", s.name)).or_insert_with(|| s.clone());
        }
        self.register_struct(None, s);
        for a in args.iter() {
          self.harvest_type(a, ns);
        }
      }
      CalcitTypeAnnotation::StructValue(s) | CalcitTypeAnnotation::StructDef(s) => {
        if s.definition_ref.is_none() && !ns.is_empty() {
          self.structs.entry(format!("{ns}/{}", s.name)).or_insert_with(|| s.clone());
        }
        self.register_struct(None, s);
      }
      CalcitTypeAnnotation::Enum(e, args) => {
        if e.definition_ref().is_none() && !ns.is_empty() {
          self.enums.entry(format!("{ns}/{}", e.name())).or_insert_with(|| e.clone());
        }
        self.register_enum(None, e);
        for a in args.iter() {
          self.harvest_type(a, ns);
        }
      }
      CalcitTypeAnnotation::EnumValue(e) | CalcitTypeAnnotation::EnumDef(e) => {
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
      CalcitTypeAnnotation::List(inner)
      | CalcitTypeAnnotation::Set(inner)
      | CalcitTypeAnnotation::Ref(inner, _)
      | CalcitTypeAnnotation::Variadic(inner)
      | CalcitTypeAnnotation::Nullable(inner, _) => self.harvest_type(inner, ns),
      CalcitTypeAnnotation::Map(k, v) => {
        self.harvest_type(k, ns);
        self.harvest_type(v, ns);
      }
      CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::TypeRef(_, items) => {
        for item in items.iter() {
          self.harvest_type(item, ns);
        }
      }
      CalcitTypeAnnotation::Fn(sig) => {
        for a in &sig.arg_types {
          self.harvest_type(a, ns);
        }
        if let Some(rest) = &sig.rest_type {
          self.harvest_type(rest, ns);
        }
        self.harvest_type(&sig.return_type, ns);
      }
      _ => {}
    }
  }

  pub(super) fn harvest_expr(&mut self, expr: &TypedExpr, ns: &str) {
    self.harvest_type(&expr.ty, ns);
    match &expr.kind {
      TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::Opaque(_) => {}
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
      TypedExprKind::Let { binding, init, body } => {
        self.harvest_type(&binding.ty, ns);
        self.harvest_expr(init, ns);
        for b in body {
          self.harvest_expr(b, ns);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.harvest_expr(cond, ns);
        self.harvest_expr(then_branch, ns);
        self.harvest_expr(else_branch, ns);
      }
      TypedExprKind::Recur(items) | TypedExprKind::Do(items) => {
        for item in items {
          self.harvest_expr(item, ns);
        }
      }
      TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
        for a in args {
          self.harvest_expr(a, ns);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        self.harvest_expr(callee, ns);
        for a in args {
          self.harvest_expr(a, ns);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        self.harvest_expr(receiver, ns);
        for a in args {
          self.harvest_expr(a, ns);
        }
      }
      TypedExprKind::TraitCall {
        trait_def,
        trait_ref,
        receiver,
        args,
        ..
      } => {
        if let Some(t) = trait_def {
          self.register_trait(None, t);
        }
        self.harvest_expr(trait_ref, ns);
        self.harvest_expr(receiver, ns);
        for a in args {
          self.harvest_expr(a, ns);
        }
      }
      TypedExprKind::StructConstruct { struct_def, fields } => {
        if let Some(s) = struct_def {
          if s.definition_ref.is_none() && !ns.is_empty() {
            self.structs.entry(format!("{ns}/{}", s.name)).or_insert_with(|| s.clone());
          }
          self.register_struct(None, s);
        }
        for (_, v) in fields {
          self.harvest_expr(v, ns);
        }
      }
      TypedExprKind::StructFieldGet { target, .. } => self.harvest_expr(target, ns),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        self.harvest_expr(target, ns);
        for u in updates {
          self.harvest_expr(&u.value, ns);
        }
      }
      TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
        if let Some(e) = enum_def {
          if e.definition_ref().is_none() && !ns.is_empty() {
            self.enums.entry(format!("{ns}/{}", e.name())).or_insert_with(|| e.clone());
          }
          self.register_enum(None, e);
        }
        for p in payloads {
          self.harvest_expr(p, ns);
        }
      }
      TypedExprKind::Match { scrutinee, enum_def, arms } => {
        if let Some(e) = enum_def {
          if e.definition_ref().is_none() && !ns.is_empty() {
            self.enums.entry(format!("{ns}/{}", e.name())).or_insert_with(|| e.clone());
          }
          self.register_enum(None, e);
        }
        self.harvest_expr(scrutinee, ns);
        for arm in arms {
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              self.harvest_type(&b.ty, ns);
            }
          }
          self.harvest_expr(&arm.body, ns);
        }
      }
      TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
        self.harvest_type(elem_ty, ns);
        for el in elements {
          self.harvest_expr(el, ns);
        }
      }
      TypedExprKind::TupleLiteral { elements } => {
        for el in elements {
          self.harvest_expr(el, ns);
        }
      }
      TypedExprKind::TupleNth { tuple, .. } => {
        self.harvest_expr(tuple, ns);
      }
      TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
        self.harvest_type(key_ty, ns);
        self.harvest_type(val_ty, ns);
        for (k, v) in entries {
          self.harvest_expr(k, ns);
          self.harvest_expr(v, ns);
        }
      }
      TypedExprKind::DynBox { value, trait_def } => {
        self.register_trait(None, trait_def);
        self.harvest_expr(value, ns);
      }
      TypedExprKind::AnyBox { value, .. } => self.harvest_expr(value, ns),
      TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
        self.harvest_type(target_ty, ns);
        self.harvest_expr(boxed, ns);
      }
      TypedExprKind::Lambda(f) => self.harvest_fn(f, ns),
      TypedExprKind::ResetRef { target, value } => {
        self.harvest_expr(target, ns);
        self.harvest_expr(value, ns);
      }
      TypedExprKind::JsHostBoundary(op) => {
        match op {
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
        }
        op.for_each_child(|child| self.harvest_expr(child, ns));
      }
    }
  }

  pub(super) fn lookup_struct_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitStructDef>> {
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return self.structs.get(name).or_else(|| CORE_STDLIB_INDEX.structs.get(name)).cloned();
    }
    if !current_ns.is_empty()
      && let Some(found) = self.structs.get(&format!("{current_ns}/{name}"))
    {
      return Some(found.clone());
    }
    if let Some(found) = CORE_STDLIB_INDEX.structs.get(&format!("{CORE_NS}/{name}")) {
      return Some(found.clone());
    }
    self.structs.get(name).cloned()
  }

  pub(super) fn lookup_enum_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitEnumDef>> {
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return self.enums.get(name).or_else(|| CORE_STDLIB_INDEX.enums.get(name)).cloned();
    }
    if !current_ns.is_empty()
      && let Some(found) = self.enums.get(&format!("{current_ns}/{name}"))
    {
      return Some(found.clone());
    }
    if let Some(found) = CORE_STDLIB_INDEX.enums.get(&format!("{CORE_NS}/{name}")) {
      return Some(found.clone());
    }
    self.enums.get(name).cloned()
  }

  pub(super) fn lookup_type_alias(&self, raw_name: &str, current_ns: &str) -> Option<(String, &TypeAliasEntry)> {
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return self
        .type_aliases
        .get_key_value(name)
        .or_else(|| CORE_STDLIB_INDEX.type_aliases.get_key_value(name))
        .map(|(k, v)| (k.clone(), v));
    }
    if !current_ns.is_empty() {
      let cand = format!("{current_ns}/{name}");
      if let Some((k, v)) = self.type_aliases.get_key_value(&cand) {
        return Some((k.clone(), v));
      }
    }
    let core_cand = format!("{CORE_NS}/{name}");
    CORE_STDLIB_INDEX
      .type_aliases
      .get_key_value(&core_cand)
      .map(|(k, v)| (k.clone(), v))
  }

  pub(super) fn lookup_union_key_and_raw_members(
    &self,
    raw_name: &str,
    current_ns: &str,
  ) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return self
        .unions
        .get_key_value(name)
        .or_else(|| CORE_STDLIB_INDEX.unions.get_key_value(name))
        .map(|(k, v)| (k.clone(), v.clone()));
    }
    if !current_ns.is_empty() {
      let cand = format!("{current_ns}/{name}");
      if let Some((k, v)) = self.unions.get_key_value(&cand) {
        return Some((k.clone(), v.clone()));
      }
    }
    let core_cand = format!("{CORE_NS}/{name}");
    CORE_STDLIB_INDEX
      .unions
      .get_key_value(&core_cand)
      .map(|(k, v)| (k.clone(), v.clone()))
  }

  pub(super) fn syntactic_type_digest_128(ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> (u64, u64) {
    use std::hash::{Hash, Hasher};

    fn mix_pair(a: (u64, u64), b: (u64, u64), tag: u64) -> (u64, u64) {
      let mut h1 = std::collections::hash_map::DefaultHasher::new();
      0x9e37_79b9_7f4a_7c15u64.hash(&mut h1);
      tag.hash(&mut h1);
      a.0.hash(&mut h1);
      b.0.hash(&mut h1);
      let mut h2 = std::collections::hash_map::DefaultHasher::new();
      0xc2b2_ae3d_27d4_eb4fu64.hash(&mut h2);
      tag.hash(&mut h2);
      a.1.hash(&mut h2);
      b.1.hash(&mut h2);
      (h1.finish(), h2.finish())
    }

    fn hash_str_pair(tag: u64, s1: &str, s2: &str) -> (u64, u64) {
      let mut h1 = std::collections::hash_map::DefaultHasher::new();
      0x9e37_79b9_7f4a_7c15u64.hash(&mut h1);
      tag.hash(&mut h1);
      s1.hash(&mut h1);
      s2.hash(&mut h1);
      let mut h2 = std::collections::hash_map::DefaultHasher::new();
      0xc2b2_ae3d_27d4_eb4fu64.hash(&mut h2);
      tag.hash(&mut h2);
      s2.hash(&mut h2);
      s1.hash(&mut h2);
      (h1.finish(), h2.finish())
    }

    fn digest_inner(ty: &Arc<CalcitTypeAnnotation>, ns: &str, memo: &mut HashMap<usize, (u64, u64)>) -> (u64, u64) {
      let ptr = Arc::as_ptr(ty) as usize;
      if let Some(&cached) = memo.get(&ptr) {
        return cached;
      }
      let out = match ty.as_ref() {
        CalcitTypeAnnotation::Nil => hash_str_pair(1, ns, "nil"),
        CalcitTypeAnnotation::Unit => hash_str_pair(2, ns, "unit"),
        CalcitTypeAnnotation::Bool => hash_str_pair(3, ns, "bool"),
        CalcitTypeAnnotation::Number => hash_str_pair(4, ns, "number"),
        CalcitTypeAnnotation::Numeric(k) => hash_str_pair(5, ns, k.canonical_name()),
        CalcitTypeAnnotation::String => hash_str_pair(6, ns, "string"),
        CalcitTypeAnnotation::Symbol => hash_str_pair(7, ns, "symbol"),
        CalcitTypeAnnotation::Tag => hash_str_pair(8, ns, "tag"),
        CalcitTypeAnnotation::Buffer => hash_str_pair(9, ns, "buffer"),
        CalcitTypeAnnotation::BufList => hash_str_pair(10, ns, "buflist"),
        CalcitTypeAnnotation::CirruQuote => hash_str_pair(11, ns, "quote"),
        CalcitTypeAnnotation::Syntax(k) => hash_str_pair(12, ns, &format!("{k:?}")),
        CalcitTypeAnnotation::Any => hash_str_pair(13, ns, "any"),
        CalcitTypeAnnotation::Never => hash_str_pair(14, ns, "never"),
        CalcitTypeAnnotation::Dynamic => hash_str_pair(15, ns, "dynamic"),
        CalcitTypeAnnotation::DynFn => hash_str_pair(16, ns, "dynfn"),
        CalcitTypeAnnotation::FfiResource => hash_str_pair(18, ns, "ffi_res"),
        CalcitTypeAnnotation::JsObject => hash_str_pair(19, ns, "jsobj"),
        CalcitTypeAnnotation::TypeVar(v) => hash_str_pair(20, ns, v.as_ref()),
        CalcitTypeAnnotation::TypeSlot(s) => hash_str_pair(21, ns, s.as_ref()),
        CalcitTypeAnnotation::AssocType(base, assoc) => {
          mix_pair(digest_inner(base, ns, memo), hash_str_pair(44, ns, assoc.ref_str()), 44)
        }
        CalcitTypeAnnotation::Method => hash_str_pair(22, ns, "method"),
        CalcitTypeAnnotation::Macro(m) => hash_str_pair(23, ns, &format!("{m:?}")),
        CalcitTypeAnnotation::List(e) => mix_pair(hash_str_pair(24, ns, "list"), digest_inner(e, ns, memo), 24),
        CalcitTypeAnnotation::Set(e) => mix_pair(hash_str_pair(25, ns, "set"), digest_inner(e, ns, memo), 25),
        CalcitTypeAnnotation::Ref(e, _) => mix_pair(hash_str_pair(26, ns, "ref"), digest_inner(e, ns, memo), 26),
        CalcitTypeAnnotation::Variadic(e) => mix_pair(hash_str_pair(27, ns, "var"), digest_inner(e, ns, memo), 27),
        CalcitTypeAnnotation::Nullable(e, o) => mix_pair(hash_str_pair(28, ns, &format!("{o:?}")), digest_inner(e, ns, memo), 28),
        CalcitTypeAnnotation::Map(k, v) => {
          let kd = digest_inner(k, ns, memo);
          let vd = digest_inner(v, ns, memo);
          mix_pair(kd, vd, 29)
        }
        CalcitTypeAnnotation::Tuple(xs) => {
          let mut acc = hash_str_pair(30, ns, &xs.len().to_string());
          for x in xs.iter() {
            acc = mix_pair(acc, digest_inner(x, ns, memo), 30);
          }
          acc
        }
        CalcitTypeAnnotation::TypeRef(name, args) => {
          let mut acc = hash_str_pair(31, ns, name.as_ref());
          for a in args.iter() {
            acc = mix_pair(acc, digest_inner(a, ns, memo), 31);
          }
          acc
        }
        CalcitTypeAnnotation::Struct(s, args) => {
          let mut acc = hash_str_pair(32, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str());
          for a in args.iter() {
            acc = mix_pair(acc, digest_inner(a, ns, memo), 32);
          }
          acc
        }
        CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::StructValue(s) => {
          hash_str_pair(33, s.definition_ref.as_deref().unwrap_or(ns), s.name.ref_str())
        }
        CalcitTypeAnnotation::Enum(e, args) => {
          let mut acc = hash_str_pair(34, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str());
          for a in args.iter() {
            acc = mix_pair(acc, digest_inner(a, ns, memo), 34);
          }
          acc
        }
        CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::EnumValue(e) => {
          hash_str_pair(35, e.definition_ref().map_or(ns, |v| v.as_ref()), e.name().ref_str())
        }
        CalcitTypeAnnotation::Trait(t) => hash_str_pair(36, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        CalcitTypeAnnotation::DynTrait(t) => hash_str_pair(43, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
        CalcitTypeAnnotation::TraitSet(ts) => {
          let mut acc = hash_str_pair(37, ns, &ts.len().to_string());
          for t in ts.iter() {
            acc = mix_pair(
              acc,
              hash_str_pair(37, t.definition_ref.as_deref().unwrap_or(ns), t.name.ref_str()),
              37,
            );
          }
          acc
        }
        CalcitTypeAnnotation::Fn(f) => {
          let mut acc = hash_str_pair(38, ns, &f.generics.join(","));
          for a in f.arg_types.iter() {
            acc = mix_pair(acc, digest_inner(a, ns, memo), 38);
          }
          if let Some(r) = &f.rest_type {
            acc = mix_pair(acc, digest_inner(r, ns, memo), 39);
          }
          mix_pair(acc, digest_inner(&f.return_type, ns, memo), 40)
        }
        CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
          Calcit::UnionDef(u) => {
            let mut acc = hash_str_pair(41, ns, u.name.ref_str());
            for m in u.members() {
              acc = mix_pair(acc, digest_inner(&m, ns, memo), 41);
            }
            acc
          }
          other => hash_str_pair(42, ns, &format!("{other:?}")),
        },
      };
      memo.insert(ptr, out);
      out
    }

    let mut memo = HashMap::new();
    digest_inner(ty, current_ns, &mut memo)
  }

  pub(super) fn structural_type_identity_key(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> String {
    let mut active_aliases = HashSet::new();
    let budget = std::cell::Cell::new(65_536usize);
    self.structural_type_identity_key_inner(ty, current_ns, &mut active_aliases, 0, &budget)
  }

  pub(super) fn structural_type_identity_key_inner(
    &self,
    ty: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
    active_aliases: &mut HashSet<String>,
    mut unfold_depth: usize,
    budget: &std::cell::Cell<usize>,
  ) -> String {
    const MAX_ALIAS_UNFOLD_DEPTH: usize = 64;

    if budget.get() == 0 {
      let (h1, h2) = Self::syntactic_type_digest_128(ty, current_ns);
      return format!("budget_limit#{h1:016x}{h2:016x}");
    }

    let mut current = ty.clone();
    let mut active_ns = current_ns.to_owned();
    let mut pushed_keys: Vec<String> = Vec::new();
    let cycle_key: Option<String> = loop {
      match current.as_ref() {
        CalcitTypeAnnotation::TypeSlot(slot) => {
          let clean = slot.trim_start_matches('*').trim_start_matches(':');
          let Some(bound) = self.type_slots.get(clean).cloned() else {
            break None;
          };
          let key = format!("slot:{clean}");
          if !active_aliases.insert(key.clone()) {
            break Some(format!("rec<{key}>"));
          }
          if unfold_depth >= MAX_ALIAS_UNFOLD_DEPTH || budget.get() == 0 {
            active_aliases.remove(&key);
            let (h1, h2) = Self::syntactic_type_digest_128(&current, &active_ns);
            break Some(format!("unfold_limit#{h1:016x}{h2:016x}"));
          }
          unfold_depth += 1;
          pushed_keys.push(key);
          current = bound;
        }
        CalcitTypeAnnotation::TypeRef(name, args) => {
          let Some((alias_key, (generics, body))) = self.lookup_type_alias(name, &active_ns) else {
            break None;
          };
          if generics.len() != args.len() {
            break None;
          }
          let mut arg_keys: Vec<String> = Vec::with_capacity(args.len());
          let mut budget_hit = false;
          for a in args.iter() {
            let k = self.structural_type_identity_key_inner(a, &active_ns, active_aliases, unfold_depth, budget);
            budget.set(budget.get().saturating_sub(k.len()));
            if budget.get() == 0 {
              budget_hit = true;
              break;
            }
            arg_keys.push(k);
          }
          if budget_hit {
            let (h1, h2) = Self::syntactic_type_digest_128(&current, &active_ns);
            break Some(format!("budget_limit#{h1:016x}{h2:016x}"));
          }
          let visit_sig = format!("alias:{alias_key}<{}>", arg_keys.join(","));
          if !active_aliases.insert(visit_sig.clone()) {
            break Some(format!("rec<{visit_sig}>"));
          }
          if unfold_depth >= MAX_ALIAS_UNFOLD_DEPTH || visit_sig.len() >= budget.get() {
            active_aliases.remove(&visit_sig);
            budget.set(0);
            let (h1, h2) = Self::syntactic_type_digest_128(&current, &active_ns);
            break Some(format!("unfold_limit#{h1:016x}{h2:016x}"));
          }
          unfold_depth += 1;
          pushed_keys.push(visit_sig);
          let next_ns = alias_key.rsplit_once('/').map(|(ns, _)| ns.to_owned()).unwrap_or_default();
          current = if generics.is_empty() {
            body.clone()
          } else {
            // Substitute pre-keyed placeholders so generic alias arguments are never keyed a second time.
            let mut subst = HashMap::new();
            for (g, arg_key) in generics.iter().zip(arg_keys.iter()) {
              let canon = canonical_type_var_name(g);
              let prekeyed = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#prekeyed:{arg_key}"))));
              subst.insert(g.clone(), prekeyed.clone());
              subst.insert(Arc::from(canon), prekeyed.clone());
              subst.insert(Arc::from(format!("'{canon}")), prekeyed);
            }
            body.substitute_type_vars(&subst)
          };
          active_ns = next_ns;
        }
        _ => break None,
      }
    };
    if let Some(rec) = cycle_key {
      for k in pushed_keys {
        active_aliases.remove(&k);
      }
      return rec;
    }
    let current_ns = active_ns.as_str();
    let unfolded = current;
    let out = match unfolded.as_ref() {
      CalcitTypeAnnotation::Nil => "nil".to_owned(),
      CalcitTypeAnnotation::Unit => "unit".to_owned(),
      CalcitTypeAnnotation::Bool => "bool".to_owned(),
      CalcitTypeAnnotation::Number => "number".to_owned(),
      CalcitTypeAnnotation::Numeric(k) => format!("num:{}", k.canonical_name()),
      CalcitTypeAnnotation::String => "string".to_owned(),
      CalcitTypeAnnotation::Symbol => "symbol".to_owned(),
      CalcitTypeAnnotation::Tag => "tag".to_owned(),
      CalcitTypeAnnotation::Buffer => "buffer".to_owned(),
      CalcitTypeAnnotation::BufList => "buflist".to_owned(),
      CalcitTypeAnnotation::CirruQuote => "quote".to_owned(),
      CalcitTypeAnnotation::Syntax(k) => format!("syntax:{k:?}"),
      CalcitTypeAnnotation::Any => "any".to_owned(),
      CalcitTypeAnnotation::Never => "never".to_owned(),
      CalcitTypeAnnotation::Dynamic => "dynamic".to_owned(),
      CalcitTypeAnnotation::DynFn => "dynfn".to_owned(),
      CalcitTypeAnnotation::FfiResource => "ffi_res".to_owned(),
      CalcitTypeAnnotation::JsObject => "jsobj".to_owned(),
      CalcitTypeAnnotation::TypeVar(v) => {
        if let Some(pre) = v.strip_prefix("#prekeyed:") {
          pre.to_owned()
        } else {
          format!("tv:{}", canonical_type_var_name(v))
        }
      }
      CalcitTypeAnnotation::AssocType(base, assoc) => {
        let projected = CalcitTypeAnnotation::project_associated_type(base.clone(), assoc.clone());
        if projected.as_ref() != unfolded.as_ref() {
          self.structural_type_identity_key_inner(&projected, current_ns, active_aliases, unfold_depth + 1, budget)
        } else {
          format!(
            "assoc<{}::{}>",
            self.structural_type_identity_key_inner(base, current_ns, active_aliases, unfold_depth, budget),
            assoc.ref_str()
          )
        }
      }
      CalcitTypeAnnotation::List(inner) => format!(
        "list<{}>",
        self.structural_type_identity_key_inner(inner, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Set(inner) => format!(
        "set<{}>",
        self.structural_type_identity_key_inner(inner, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Ref(inner, _) => format!(
        "ref<{}>",
        self.structural_type_identity_key_inner(inner, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Variadic(inner) => format!(
        "var<{}>",
        self.structural_type_identity_key_inner(inner, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Nullable(inner, _) => format!(
        "null<{}>",
        self.structural_type_identity_key_inner(inner, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Map(k, v) => format!(
        "map<{},{}>",
        self.structural_type_identity_key_inner(k, current_ns, active_aliases, unfold_depth, budget),
        self.structural_type_identity_key_inner(v, current_ns, active_aliases, unfold_depth, budget)
      ),
      CalcitTypeAnnotation::Tuple(xs) => format!(
        "tuple<[{}]>",
        xs.iter()
          .map(|x| self.structural_type_identity_key_inner(x, current_ns, active_aliases, unfold_depth, budget))
          .collect::<Vec<_>>()
          .join(",")
      ),
      CalcitTypeAnnotation::StructDef(s) | CalcitTypeAnnotation::StructValue(s) => {
        let kind = if matches!(unfolded.as_ref(), CalcitTypeAnnotation::StructDef(_)) {
          "struct_def"
        } else {
          "struct_val"
        };
        let owner = s.definition_ref.as_deref().unwrap_or("<anon>");
        let fields = s
          .fields
          .iter()
          .zip(s.field_types.iter())
          .map(|(f, ft)| {
            format!(
              "{}:{}",
              f.ref_str(),
              self.structural_type_identity_key_inner(ft, current_ns, active_aliases, unfold_depth, budget)
            )
          })
          .collect::<Vec<_>>()
          .join(",");
        format!("{kind}<{owner}#{}[{}]>", s.name.ref_str(), fields)
      }
      CalcitTypeAnnotation::Struct(s, args) => {
        let owner = s.definition_ref.as_deref().unwrap_or("<anon>");
        let fields = s
          .fields
          .iter()
          .zip(s.field_types.iter())
          .map(|(f, ft)| {
            format!(
              "{}:{}",
              f.ref_str(),
              self.structural_type_identity_key_inner(ft, current_ns, active_aliases, unfold_depth, budget)
            )
          })
          .collect::<Vec<_>>()
          .join(",");
        let arg_keys = args
          .iter()
          .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
          .collect::<Vec<_>>()
          .join(",");
        format!("struct<{owner}#{}[{fields}]<{arg_keys}>>", s.name.ref_str())
      }
      CalcitTypeAnnotation::EnumDef(e) | CalcitTypeAnnotation::EnumValue(e) => {
        let owner = e.definition_ref().map_or("<anon>", |v| v.as_ref());
        let kind = if matches!(unfolded.as_ref(), CalcitTypeAnnotation::EnumDef(_)) {
          "enum_def"
        } else {
          "enum_val"
        };
        let vars = e
          .variants()
          .iter()
          .map(|v| {
            let ps = v
              .payload_types()
              .iter()
              .map(|p| self.structural_type_identity_key_inner(p, current_ns, active_aliases, unfold_depth, budget))
              .collect::<Vec<_>>()
              .join(",");
            format!("{}:({ps})", v.tag.ref_str())
          })
          .collect::<Vec<_>>()
          .join("|");
        format!("{kind}<{owner}#{}{{{vars}}}>", e.name().ref_str())
      }
      CalcitTypeAnnotation::Enum(e, args) => {
        let owner = e.definition_ref().map_or("<anon>", |v| v.as_ref());
        let arg_keys = args
          .iter()
          .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
          .collect::<Vec<_>>()
          .join(",");
        format!("enum<{owner}#{}<{arg_keys}>>", e.name().ref_str())
      }
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => {
        let kind = if matches!(unfolded.as_ref(), CalcitTypeAnnotation::Trait(_)) {
          "trait"
        } else {
          "dyn_trait"
        };
        let owner = t.definition_ref.as_deref().unwrap_or("<anon>");
        let rid = t.runtime_id.map_or_else(|| "none".to_owned(), |r| r.to_string());
        format!("{kind}<{owner}#{}@{rid}>", t.name.ref_str())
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
        if let Some((s, resolved_args)) = self.resolve_struct(&unfolded, current_ns) {
          let owner = s.definition_ref.as_deref().unwrap_or_else(|| name.as_ref());
          let arg_keys = resolved_args
            .iter()
            .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
            .collect::<Vec<_>>()
            .join(",");
          format!("struct_ref<{owner}#{}<{arg_keys}>>", s.name.ref_str())
        } else if let Some((e, resolved_args)) = self.resolve_enum(&unfolded, current_ns) {
          let owner = e.definition_ref().map_or_else(|| name.as_ref(), |v| v.as_ref());
          let arg_keys = resolved_args
            .iter()
            .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
            .collect::<Vec<_>>()
            .join(",");
          format!("enum_ref<{owner}#{}<{arg_keys}>>", e.name().ref_str())
        } else {
          let arg_keys = args
            .iter()
            .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
            .collect::<Vec<_>>()
            .join(",");
          format!("typeref<{current_ns}::{name}<{arg_keys}>>")
        }
      }
      CalcitTypeAnnotation::Fn(f) => {
        let params = f
          .arg_types
          .iter()
          .map(|a| self.structural_type_identity_key_inner(a, current_ns, active_aliases, unfold_depth, budget))
          .collect::<Vec<_>>()
          .join(",");
        let rest = f.rest_type.as_ref().map_or_else(String::new, |r| {
          format!(
            "..{}",
            self.structural_type_identity_key_inner(r, current_ns, active_aliases, unfold_depth, budget)
          )
        });
        format!(
          "fn<({params}{rest})->{}>",
          self.structural_type_identity_key_inner(&f.return_type, current_ns, active_aliases, unfold_depth, budget)
        )
      }
      CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
        Calcit::UnionDef(u) => {
          let ms = u
            .members()
            .into_iter()
            .map(|m| self.structural_type_identity_key_inner(&m, current_ns, active_aliases, unfold_depth, budget))
            .collect::<Vec<_>>()
            .join("|");
          format!("union_custom<{}[{ms}]>", u.name.ref_str())
        }
        other => format!("custom<{other:?}>"),
      },
      CalcitTypeAnnotation::Method => "method".to_owned(),
      CalcitTypeAnnotation::Macro(m) => format!("macro<{m:?}>"),
      CalcitTypeAnnotation::TypeSlot(s) => format!("typeslot<{s}>"),
    };
    for k in pushed_keys {
      active_aliases.remove(&k);
    }
    budget.set(budget.get().saturating_sub(out.len()));
    if budget.get() == 0 {
      let (h1, h2) = Self::syntactic_type_digest_128(&unfolded, current_ns);
      return format!("budget_limit#{h1:016x}{h2:016x}");
    }
    out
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
              let mut subst = HashMap::new();
              for (g, arg) in generics.iter().zip(args.iter()) {
                let bare = canonical_type_var_name(g);
                subst.insert(g.clone(), arg.clone());
                subst.insert(Arc::from(bare), arg.clone());
                subst.insert(Arc::from(format!("'{bare}")), arg.clone());
              }
              current = body.substitute_type_vars(&subst);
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
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return self.traits.get(name).or_else(|| CORE_STDLIB_INDEX.traits.get(name)).cloned();
    }
    if !current_ns.is_empty()
      && let Some(found) = self.traits.get(&format!("{current_ns}/{name}"))
    {
      return Some(found.clone());
    }
    if let Some(found) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{name}")) {
      return Some(found.clone());
    }
    self.traits.get(name).cloned()
  }

  pub(super) fn resolve_struct(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    let unfolded = self.unfold_raw(ty, current_ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::StructValue(s) => Some((s.clone(), vec![])),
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
      CalcitTypeAnnotation::EnumValue(e) => Some((e.clone(), vec![])),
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
    match unfolded.as_ref() {
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let norm_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| self.normalize_for_type_id(a, current_ns)).collect();
        if let Some(s) = self.lookup_struct_by_name(name, current_ns) {
          if norm_args.is_empty() && s.generics.is_empty() {
            return Arc::new(CalcitTypeAnnotation::StructValue(s));
          }
          return Arc::new(CalcitTypeAnnotation::Struct(s, Arc::new(norm_args)));
        }
        if let Some(e) = self.lookup_enum_by_name(name, current_ns) {
          if norm_args.is_empty() && e.generics().is_empty() {
            return Arc::new(CalcitTypeAnnotation::EnumValue(e));
          }
          return Arc::new(CalcitTypeAnnotation::Enum(e, Arc::new(norm_args)));
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(norm_args)))
      }
      CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(self.normalize_for_type_id(inner, current_ns))),
      CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(self.normalize_for_type_id(inner, current_ns))),
      CalcitTypeAnnotation::Ref(inner, note) => {
        Arc::new(CalcitTypeAnnotation::Ref(self.normalize_for_type_id(inner, current_ns), *note))
      }
      CalcitTypeAnnotation::Nullable(inner, origin) => Arc::new(CalcitTypeAnnotation::Nullable(
        self.normalize_for_type_id(inner, current_ns),
        *origin,
      )),
      CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
        self.normalize_for_type_id(k, current_ns),
        self.normalize_for_type_id(v, current_ns),
      )),
      CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
        items.iter().map(|i| self.normalize_for_type_id(i, current_ns)).collect(),
      ))),
      CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(
        s.clone(),
        Arc::new(args.iter().map(|a| self.normalize_for_type_id(a, current_ns)).collect()),
      )),
      CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(
        e.clone(),
        Arc::new(args.iter().map(|a| self.normalize_for_type_id(a, current_ns)).collect()),
      )),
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
    let mut visiting_unions = HashSet::new();
    self.canonical_type_key_with_unions(ty, current_ns, &mut visiting_unions)
  }

  pub(super) fn canonical_type_key_with_unions(
    &self,
    ty: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
    visiting_unions: &mut HashSet<String>,
  ) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let normalized = self.normalize_for_type_id(ty, current_ns);
    match normalized.as_ref() {
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
        if let Some((union_key, members)) = self.resolve_union_members_flat(name, current_ns) {
          let key = format!("union:{union_key}");
          if visiting_unions.insert(union_key.clone()) {
            let check = members
              .iter()
              .try_for_each(|m| self.canonical_type_key_with_unions(m, current_ns, visiting_unions).map(|_| ()));
            visiting_unions.remove(&union_key);
            check?;
          }
          return Ok(key);
        }
        canonical_type_key(&normalized, None)
      }
      CalcitTypeAnnotation::List(inner) => {
        let k = self.canonical_type_key_with_unions(inner, current_ns, visiting_unions)?;
        Ok(format!("list<{k}>"))
      }
      CalcitTypeAnnotation::Set(inner) => {
        let k = self.canonical_type_key_with_unions(inner, current_ns, visiting_unions)?;
        Ok(format!("set<{k}>"))
      }
      CalcitTypeAnnotation::Ref(inner, _) => {
        let k = self.canonical_type_key_with_unions(inner, current_ns, visiting_unions)?;
        Ok(format!("ref<{k}>"))
      }
      CalcitTypeAnnotation::Tuple(items) => {
        let mut parts = Vec::with_capacity(items.len());
        for item in items.iter() {
          parts.push(self.canonical_type_key_with_unions(item, current_ns, visiting_unions)?);
        }
        Ok(format!("tuple<{}>", parts.join(",")))
      }
      CalcitTypeAnnotation::Map(k, v) => {
        let k_key = self.canonical_type_key_with_unions(k, current_ns, visiting_unions)?;
        let v_key = self.canonical_type_key_with_unions(v, current_ns, visiting_unions)?;
        Ok(format!("map<{k_key},{v_key}>"))
      }
      CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::JsHost) => {
        let k = self.canonical_type_key_with_unions(inner, current_ns, visiting_unions)?;
        Ok(format!("js-nullish<{k}>"))
      }
      CalcitTypeAnnotation::Struct(s, args) if !args.is_empty() && s.generics.len() == args.len() => {
        if s.definition_ref.as_deref() == Some("calcit.core/JsValue") {
          return canonical_type_key(&normalized, None);
        }
        let name = s
          .definition_ref
          .as_deref()
          .map(|r| r.trim_start_matches('\''))
          .unwrap_or_else(|| s.name.ref_str());
        let mut parts = Vec::with_capacity(args.len());
        for a in args.iter() {
          parts.push(self.canonical_type_key_with_unions(a, current_ns, visiting_unions)?);
        }
        Ok(format!("struct:{name}[{}]", parts.join(",")))
      }
      CalcitTypeAnnotation::Enum(e, args) if !args.is_empty() && e.generics().len() == args.len() => {
        let name = e
          .definition_ref()
          .map(|r| r.trim_start_matches('\'').to_owned())
          .unwrap_or_else(|| e.name().ref_str().to_owned());
        let mut parts = Vec::with_capacity(args.len());
        for a in args.iter() {
          parts.push(self.canonical_type_key_with_unions(a, current_ns, visiting_unions)?);
        }
        Ok(format!("enum:{name}[{}]", parts.join(",")))
      }
      _ => canonical_type_key(&normalized, None),
    }
  }
}
