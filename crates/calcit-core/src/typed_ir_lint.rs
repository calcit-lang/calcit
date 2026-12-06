//! Independent, self-contained Core Lint type verifier for [`TypedProgram`].
//!
//! Inspired by GHC Core Lint (System FC), this pass operates directly on a
//! lowered [`TypedProgram`] **without** consulting mutable frontend `preprocess`
//! caches or `PROGRAM_CODE_DATA`. It builds an isolated declaration environment
//! from the `TypedProgram` itself plus the immutable bundled `calcit.core`
//! snapshot, then bottom-up synthesizes and checks every definition and
//! expression for:
//!
//! - Zero `Dynamic` / `DynFn` / `AnonymousEnum` type leakage and zero `Opaque` nodes
//! - Lexical scope completeness for `Local` bindings and `Recur` targets
//! - Type Preservation across `Let`, `Do`, `If`, `Match`, `Lambda`, `ResetRef`, and `Function` bodies
//! - Nominal `Struct` construction, field projection, and functional field updates
//! - Nominal `Enum` variant construction, pattern payload bindings, and `Match` exhaustiveness
//! - Direct, dynamic, builtin proc, trait, and method call arity & generic instantiation
//! - Object-safe `DynBox` trait implementation evidence
//! - Closed existential `AnyBox` / `AnyDowncast -> Option<T>` axioms

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use serde::Serialize;

use crate::calcit::{
  CORE_NS, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitImpl, CalcitProc, CalcitStructDef, CalcitTrait,
  CalcitTraitMemberKind, CalcitTypeAnnotation, CalcitUnionDef, SchemaKind, canonical_type_hash, canonical_type_key,
  type_annotation::resolve_type_def_from_code,
};
use crate::data::cirru::code_to_calcit;
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedImplDef, TypedLiteral, TypedMatchArm,
  TypedMatchPattern, TypedProgram, TypedTypeValue,
};

/// Classification of type-safety violations reported by Core Lint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoreLintErrorKind {
  DynamicLeakage,
  OpaqueNode,
  UnboundLocal,
  UnresolvedGlobal,
  TypeMismatch,
  ArityMismatch,
  InvalidStructOp,
  InvalidEnumOp,
  InvalidMatch,
  InvalidTraitOp,
  InvalidAnyOp,
  InvalidRecur,
  JsHostBoundary,
}

impl CoreLintErrorKind {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::DynamicLeakage => "dynamic-leakage",
      Self::OpaqueNode => "opaque-node",
      Self::UnboundLocal => "unbound-local",
      Self::UnresolvedGlobal => "unresolved-global",
      Self::TypeMismatch => "type-mismatch",
      Self::ArityMismatch => "arity-mismatch",
      Self::InvalidStructOp => "invalid-struct-op",
      Self::InvalidEnumOp => "invalid-enum-op",
      Self::InvalidMatch => "invalid-match",
      Self::InvalidTraitOp => "invalid-trait-op",
      Self::InvalidAnyOp => "invalid-any-op",
      Self::InvalidRecur => "invalid-recur",
      Self::JsHostBoundary => "js-host-boundary",
    }
  }
}

impl fmt::Display for CoreLintErrorKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

/// One type verification error produced by [`verify_typed_program`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoreLintError {
  pub owner: String,
  pub kind: CoreLintErrorKind,
  pub message: String,
}

impl fmt::Display for CoreLintError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{} [{}]: {}", self.owner, self.kind, self.message)
  }
}

impl std::error::Error for CoreLintError {}

/// Verification statistics returned when a [`TypedProgram`] passes Core Lint.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CoreLintReport {
  pub definitions_checked: usize,
  pub functions_checked: usize,
  pub expressions_checked: usize,
}

/// Alias for [`verify_typed_program`] matching the compiler pipeline gate name.
pub fn verify_typed_ir(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  verify_typed_program(program)
}

/// Run Core Lint across an entire [`TypedProgram`], returning both verification
/// statistics and all collected errors without consulting frontend caches.
pub fn lint_typed_program(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  let env = CoreLintEnv::build(program);
  let mut report = CoreLintReport::default();
  let mut errors = Vec::new();

  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      report.definitions_checked += 1;
      let owner = format!("{ns}/{name}");
      verify_def(&env, ns.as_ref(), &owner, def, &mut report, &mut errors);
    }
  }

  (report, errors)
}

/// Independently type-check an entire [`TypedProgram`] bottom-up without
/// consulting frontend `preprocess` caches.
pub fn verify_typed_program(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  let (report, errors) = lint_typed_program(program);
  if errors.is_empty() { Ok(report) } else { Err(errors) }
}

// ---------------------------------------------------------------------------
// Read-only standard library index (built from immutable `core_snapshot`)
// ---------------------------------------------------------------------------

type MethodTargetMap = HashMap<(String, String), (Arc<str>, Arc<str>)>;

struct CoreStdlibIndex {
  schemas: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  structs: HashMap<String, Arc<CalcitStructDef>>,
  enums: HashMap<String, Arc<CalcitEnumDef>>,
  unions: HashMap<String, Arc<CalcitUnionDef>>,
  traits: HashMap<String, Arc<CalcitTrait>>,
  /// Maps `("&core-list-methods", "includes?") -> ("calcit.core", "&list:includes?")`.
  method_targets: MethodTargetMap,
}

static CORE_STDLIB_INDEX: LazyLock<CoreStdlibIndex> = LazyLock::new(CoreStdlibIndex::build);

impl CoreStdlibIndex {
  fn build() -> Self {
    let mut index = Self {
      schemas: HashMap::new(),
      structs: HashMap::new(),
      enums: HashMap::new(),
      unions: HashMap::new(),
      traits: HashMap::new(),
      method_targets: HashMap::new(),
    };

    let Ok(snapshot) = crate::core_snapshot() else {
      return index;
    };

    for (ns, file) in &snapshot.files {
      let ns_arc: Arc<str> = Arc::from(ns.as_str());
      for (def_name, entry) in &file.defs {
        let def_arc: Arc<str> = Arc::from(def_name.as_str());
        index
          .schemas
          .insert((ns_arc.clone(), def_arc), qualify_core_type_refs(&entry.schema, file));

        if let Ok(calcit_code) = code_to_calcit(&entry.code, ns, def_name, vec![]) {
          if let Some(resolved) = resolve_type_def_from_code(&calcit_code) {
            let full_key = format!("{ns}/{def_name}");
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
                let mut cloned = u.as_ref().clone();
                cloned.set_definition_ref(Some(Arc::from(full_key.as_str())));
                index.unions.insert(full_key, Arc::new(cloned));
              }
              _ => {}
            }
          }
          if let Some(trait_def) = parse_deftrait_from_calcit(&calcit_code, ns, def_name, file) {
            index.traits.insert(format!("{ns}/{def_name}"), trait_def);
          }
        }

        if ns == CORE_NS && def_name.starts_with("&core-") && def_name.ends_with("-methods") {
          collect_core_method_targets(def_name, &entry.code, &mut index.method_targets);
        }
      }
    }

    let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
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

fn qualify_core_type_refs(ty: &Arc<CalcitTypeAnnotation>, core_file: &crate::snapshot::FileInSnapShot) -> Arc<CalcitTypeAnnotation> {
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

fn qualify_struct_def(
  raw: &CalcitStructDef,
  ns: &str,
  def_name: &str,
  core_file: &crate::snapshot::FileInSnapShot,
) -> Arc<CalcitStructDef> {
  let mut cloned = raw.clone().with_definition_ref(ns, def_name);
  let qualified_fields: Vec<Arc<CalcitTypeAnnotation>> =
    cloned.field_types.iter().map(|ft| qualify_core_type_refs(ft, core_file)).collect();
  cloned.field_types = Arc::new(qualified_fields);
  Arc::new(cloned)
}

fn qualify_enum_def(raw: &CalcitEnumDef, ns: &str, def_name: &str, core_file: &crate::snapshot::FileInSnapShot) -> Arc<CalcitEnumDef> {
  let mut fields = Vec::with_capacity(raw.variants().len());
  let mut values = Vec::with_capacity(raw.variants().len());
  for v in raw.variants() {
    fields.push(v.tag.clone());
    if v.payload_types().is_empty() {
      values.push(Calcit::Nil);
    } else {
      let payloads: Vec<Calcit> = v
        .payload_types()
        .iter()
        .map(|pt| {
          let qualified = qualify_core_type_refs(pt, core_file);
          qualified.to_calcit()
        })
        .collect();
      values.push(Calcit::from(payloads));
    }
  }
  let mut struct_ref = CalcitStructDef::from_fields(raw.name().clone(), fields);
  struct_ref.definition_ref = Some(Arc::from(format!("{ns}/{def_name}")));
  struct_ref.generics = Arc::new(raw.generics().to_vec());
  struct_ref.where_bounds = Arc::new(raw.where_bounds().to_vec());
  let struct_val = crate::calcit::CalcitStructValue::from_values(Arc::new(struct_ref), values);
  match CalcitEnumDef::from_struct(struct_val) {
    Ok(mut built) => {
      built.set_impls(raw.impls.clone());
      Arc::new(built)
    }
    Err(_) => Arc::new(raw.clone().with_definition_ref(ns, def_name)),
  }
}

fn parse_deftrait_from_calcit(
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
    requires: Arc::new(vec![]),
  }))
}

fn collect_core_method_targets(def_name: &str, code: &Cirru, out: &mut MethodTargetMap) {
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
          let resolved_ns = if prefix == "internal" { "calcit.internal" } else { prefix };
          (Arc::from(resolved_ns), Arc::from(rest))
        } else {
          (Arc::from(CORE_NS), Arc::from(target_raw))
        };
        out.insert((def_name.to_owned(), method_name), (target_ns, target_def));
      } else {
        collect_core_method_targets(def_name, item, out);
      }
    }
  }
}

// ---------------------------------------------------------------------------
// Per-Program Self-Contained Lint Environment
// ---------------------------------------------------------------------------

struct CoreLintEnv<'a> {
  modules_present: HashSet<Arc<str>>,
  external_schemas: &'a BTreeMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  defs: HashMap<(Arc<str>, Arc<str>), &'a TypedDef>,
  structs: HashMap<String, Arc<CalcitStructDef>>,
  enums: HashMap<String, Arc<CalcitEnumDef>>,
  traits: HashMap<String, Arc<CalcitTrait>>,
  impls: Vec<(&'a str, &'a TypedImplDef)>,
}

impl<'a> CoreLintEnv<'a> {
  fn build(program: &'a TypedProgram) -> Self {
    let mut env = Self {
      modules_present: program.modules.keys().cloned().collect(),
      external_schemas: &program.external_schemas,
      defs: HashMap::new(),
      structs: HashMap::new(),
      enums: HashMap::new(),
      traits: HashMap::new(),
      impls: Vec::new(),
    };

    for ((ext_ns, ext_name), ext_ty) in &program.external_schemas {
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
            env.harvest_expr(expr, ns);
          }
        }
      }
    }

    env
  }

  fn register_struct(&mut self, explicit_key: Option<&str>, s: &Arc<CalcitStructDef>) {
    if let Some(key) = explicit_key {
      self.structs.insert(key.to_owned(), s.clone());
    }
    if let Some(def_ref) = s.definition_ref.as_deref() {
      self.structs.entry(def_ref.to_owned()).or_insert_with(|| s.clone());
    }
    for ft in s.field_types.iter() {
      self.harvest_type(ft, "");
    }
  }

  fn register_enum(&mut self, explicit_key: Option<&str>, e: &Arc<CalcitEnumDef>) {
    if let Some(key) = explicit_key {
      self.enums.insert(key.to_owned(), e.clone());
    }
    if let Some(def_ref) = e.definition_ref() {
      self.enums.entry(def_ref.to_string()).or_insert_with(|| e.clone());
    }
    for v in e.variants() {
      for pt in v.payload_types() {
        self.harvest_type(pt, "");
      }
    }
  }

  fn register_trait(&mut self, explicit_key: Option<&str>, t: &Arc<CalcitTrait>) {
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

  fn harvest_fn(&mut self, f: &TypedFn, ns: &str) {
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

  fn harvest_type(&mut self, ty: &CalcitTypeAnnotation, ns: &str) {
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

  fn harvest_expr(&mut self, expr: &TypedExpr, ns: &str) {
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
        if let crate::typed_ir::TypedJsHostOp::JsCast { trait_def, .. } | crate::typed_ir::TypedJsHostOp::TryJsCast { trait_def, .. } =
          op
        {
          self.register_trait(None, trait_def);
        }
        op.for_each_child(|child| self.harvest_expr(child, ns));
      }
    }
  }

  fn lookup_struct_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitStructDef>> {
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

  fn lookup_enum_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitEnumDef>> {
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

  fn lookup_union_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitUnionDef>> {
    let name = raw_name.trim_start_matches('\'').trim_start_matches(':');
    if name.contains('/') {
      return CORE_STDLIB_INDEX.unions.get(name).cloned();
    }
    if !current_ns.is_empty()
      && let Some(found) = CORE_STDLIB_INDEX.unions.get(&format!("{current_ns}/{name}"))
    {
      return Some(found.clone());
    }
    CORE_STDLIB_INDEX.unions.get(&format!("{CORE_NS}/{name}")).cloned()
  }

  fn lookup_trait_by_name(&self, raw_name: &str, current_ns: &str) -> Option<Arc<CalcitTrait>> {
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

  fn resolve_struct(
    &self,
    ty: &CalcitTypeAnnotation,
    current_ns: &str,
  ) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    match ty {
      CalcitTypeAnnotation::StructValue(s) => Some((s.clone(), vec![])),
      CalcitTypeAnnotation::Struct(s, args) => Some((s.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let s = self.lookup_struct_by_name(name, current_ns)?;
        Some((s, args.as_ref().clone()))
      }
      _ => None,
    }
  }

  fn resolve_enum(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
    match ty {
      CalcitTypeAnnotation::EnumValue(e) => Some((e.clone(), vec![])),
      CalcitTypeAnnotation::Enum(e, args) => Some((e.clone(), args.as_ref().clone())),
      CalcitTypeAnnotation::TypeRef(name, args) => {
        let e = self.lookup_enum_by_name(name, current_ns)?;
        Some((e, args.as_ref().clone()))
      }
      _ => None,
    }
  }

  fn resolve_trait(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitTrait>> {
    match ty {
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => self.lookup_trait_by_name(name, current_ns),
      _ => None,
    }
  }

  /// Normalize `TypeRef` references to concrete `Struct` / `Enum` nodes so
  /// `canonical_type_key` can compute deterministic keys without touching
  /// `PROGRAM_CODE_DATA`.
  fn normalize_for_type_id(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    match ty.as_ref() {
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
      _ => ty.clone(),
    }
  }

  // -------------------------------------------------------------------------
  // Subtyping, Equivalence & Join Lattice
  // -------------------------------------------------------------------------

  fn is_subtype(&self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    if contains_dynamic_shallow(actual) || contains_dynamic_shallow(expected) {
      return false;
    }
    if matches!(actual, CalcitTypeAnnotation::Never) {
      return true;
    }
    if matches!(expected, CalcitTypeAnnotation::Never) {
      return false;
    }
    if actual == expected {
      return true;
    }

    // Closed union check (`defunion`) on expected side.
    if let CalcitTypeAnnotation::TypeRef(name, args) = expected
      && args.is_empty()
      && let Some(union_def) = self.lookup_union_by_name(name, current_ns)
      && let Ok(members) = union_def.checked_members()
    {
      return members.iter().any(|m| self.is_subtype(actual, &m.annotation, current_ns));
    }
    if let CalcitTypeAnnotation::TypeRef(name, args) = actual
      && args.is_empty()
      && let Some(union_def) = self.lookup_union_by_name(name, current_ns)
      && let Ok(members) = union_def.checked_members()
    {
      return !members.is_empty() && members.iter().all(|m| self.is_subtype(&m.annotation, expected, current_ns));
    }

    // Closed struct/enum family headers (`AnyStruct` / `:struct` and `AnyEnum` / `AnonymousEnum`).
    if is_any_struct_type(expected) && (is_any_struct_type(actual) || self.resolve_struct(actual, current_ns).is_some()) {
      return true;
    }
    if is_any_enum_type(expected) && (is_any_enum_type(actual) || self.resolve_enum(actual, current_ns).is_some()) {
      return true;
    }

    // Nominal Struct comparison (covers `StructValue`, `Struct`, and `TypeRef`).
    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, current_ns), self.resolve_struct(expected, current_ns)) {
      if !same_struct_identity(&s1, &s2) {
        return false;
      }
      if s1.generics.is_empty() && s2.generics.is_empty() {
        return a1.is_empty() && a2.is_empty();
      }
      return a1.len() == a2.len() && a1.iter().zip(a2.iter()).all(|(x, y)| self.is_subtype(x, y, current_ns));
    }

    // Nominal Enum comparison (covers `EnumValue`, `Enum`, and `TypeRef`).
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      if !same_enum_identity(&e1, &e2) {
        return false;
      }
      if e1.generics().is_empty() && e2.generics().is_empty() {
        return a1.is_empty() && a2.is_empty();
      }
      return a1.len() == a2.len() && a1.iter().zip(a2.iter()).all(|(x, y)| self.is_subtype(x, y, current_ns));
    }

    match (actual, expected) {
      (CalcitTypeAnnotation::Numeric(w1), CalcitTypeAnnotation::Numeric(w2)) => w1 == w2,
      (CalcitTypeAnnotation::Numeric(_), CalcitTypeAnnotation::Number) => true,
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b))
      | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b))
      | (CalcitTypeAnnotation::Variadic(a), CalcitTypeAnnotation::Variadic(b)) => self.is_subtype(a, b, current_ns),
      (CalcitTypeAnnotation::Nullable(a, o1), CalcitTypeAnnotation::Nullable(b, o2)) => o1 == o2 && self.is_subtype(a, b, current_ns),
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        self.is_subtype(k1, k2, current_ns) && self.is_subtype(v1, v2, current_ns)
      }
      (CalcitTypeAnnotation::Tuple(items1), CalcitTypeAnnotation::Tuple(items2)) => {
        items1.len() == items2.len() && items1.iter().zip(items2.iter()).all(|(x, y)| self.is_subtype(x, y, current_ns))
      }
      (CalcitTypeAnnotation::Tuple(items), CalcitTypeAnnotation::List(elem)) => {
        items.iter().all(|item| self.is_subtype(item, elem, current_ns))
      }
      (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) => self.types_equivalent(a, b, current_ns),
      (CalcitTypeAnnotation::DynTrait(t1), CalcitTypeAnnotation::DynTrait(t2))
      | (CalcitTypeAnnotation::Trait(t1), CalcitTypeAnnotation::Trait(t2)) => trait_proves_trait(t1, t2),
      (CalcitTypeAnnotation::StructDef(s1), CalcitTypeAnnotation::StructDef(s2)) => same_struct_identity(s1, s2),
      (CalcitTypeAnnotation::EnumDef(e1), CalcitTypeAnnotation::EnumDef(e2)) => same_enum_identity(e1, e2),
      (CalcitTypeAnnotation::StructDef(_), CalcitTypeAnnotation::Custom(c)) => {
        matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct-def")
      }
      (CalcitTypeAnnotation::EnumDef(_), CalcitTypeAnnotation::Custom(c)) => {
        matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "enum-def")
      }
      (CalcitTypeAnnotation::Trait(_), CalcitTypeAnnotation::Custom(c)) => {
        matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "trait")
      }
      (CalcitTypeAnnotation::Fn(f1), CalcitTypeAnnotation::Fn(f2)) => {
        let arity_ok = match (f1.rest_type.is_some(), f2.rest_type.is_some()) {
          (false, false) => f1.arg_types.len() == f2.arg_types.len(),
          (true, _) => f1.arg_types.len() <= f2.arg_types.len(),
          (false, true) => f1.arg_types.len() >= f2.arg_types.len(),
        };
        if !arity_ok {
          return false;
        }
        let max_fixed = f1.arg_types.len().max(f2.arg_types.len());
        for idx in 0..max_fixed {
          let Some(expected) = f2.arg_types.get(idx).or(f2.rest_type.as_ref()) else {
            continue;
          };
          let Some(actual) = f1.arg_types.get(idx).or(f1.rest_type.as_ref()) else {
            return false;
          };
          if !self.is_subtype(expected, actual, current_ns) {
            return false;
          }
        }
        let rest_ok = match (&f1.rest_type, &f2.rest_type) {
          (_, None) | (None, Some(_)) => true,
          (Some(r1), Some(r2)) => self.is_subtype(r2, r1, current_ns),
        };
        rest_ok && self.is_subtype(&f1.return_type, &f2.return_type, current_ns)
      }
      (CalcitTypeAnnotation::TypeVar(v1), CalcitTypeAnnotation::TypeVar(v2)) => {
        canonical_type_var_name(v1) == canonical_type_var_name(v2)
      }
      (CalcitTypeAnnotation::TypeRef(n1, args1), CalcitTypeAnnotation::TypeRef(n2, args2)) => {
        type_ref_names_match(n1, n2)
          && args1.len() == args2.len()
          && args1.iter().zip(args2.iter()).all(|(x, y)| self.is_subtype(x, y, current_ns))
      }
      _ => false,
    }
  }

  fn types_equivalent(&self, a: &CalcitTypeAnnotation, b: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    self.is_subtype(a, b, current_ns) && self.is_subtype(b, a, current_ns)
  }

  /// Least Upper Bound ($\tau_1 \sqcup \tau_2$) in the Typed Core subtyping lattice.
  fn join_types(
    &self,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    if contains_dynamic_type(left) || contains_dynamic_type(right) {
      return None;
    }
    if matches!(left.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(right.clone());
    }
    if matches!(right.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(left.clone());
    }
    if self.is_subtype(left, right, current_ns) {
      return Some(right.clone());
    }
    if self.is_subtype(right, left, current_ns) {
      return Some(left.clone());
    }

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(left, current_ns), self.resolve_struct(right, current_ns))
      && same_struct_identity(&s1, &s2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Struct(s1, Arc::new(joined_args))));
    }

    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(left, current_ns), self.resolve_enum(right, current_ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, Arc::new(joined_args))));
    }

    if (is_any_struct_type(left) && (is_any_struct_type(right) || self.resolve_struct(right, current_ns).is_some()))
      || (is_any_struct_type(right) && self.resolve_struct(left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
    }

    let left_is_adhoc_enum = self
      .resolve_enum(left, current_ns)
      .is_some_and(|(e, _)| e.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/AnonymousEnum"));
    let right_is_adhoc_enum = self
      .resolve_enum(right, current_ns)
      .is_some_and(|(e, _)| e.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/AnonymousEnum"));
    if (is_any_enum_type(left) && (is_any_enum_type(right) || self.resolve_enum(right, current_ns).is_some()))
      || (is_any_enum_type(right) && self.resolve_enum(left, current_ns).is_some())
      || (left_is_adhoc_enum && right_is_adhoc_enum)
    {
      return Some(Arc::new(CalcitTypeAnnotation::AnonymousEnum));
    }

    match (left.as_ref(), right.as_ref()) {
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => {
        Some(Arc::new(CalcitTypeAnnotation::List(self.join_types(a, b, current_ns)?)))
      }
      (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => {
        Some(Arc::new(CalcitTypeAnnotation::Set(self.join_types(a, b, current_ns)?)))
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => Some(Arc::new(CalcitTypeAnnotation::Map(
        self.join_types(k1, k2, current_ns)?,
        self.join_types(v1, v2, current_ns)?,
      ))),
      (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) if t1.len() == t2.len() => {
        let mut items = Vec::with_capacity(t1.len());
        for (x, y) in t1.iter().zip(t2.iter()) {
          items.push(self.join_types(x, y, current_ns)?);
        }
        Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(items))))
      }
      (CalcitTypeAnnotation::Nullable(a, o1), CalcitTypeAnnotation::Nullable(b, o2)) if o1 == o2 => {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(self.join_types(a, b, current_ns)?, *o1)))
      }
      _ => None,
    }
  }

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only
  /// `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  fn type_implements_trait(
    &self,
    ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    if matches!(ty, CalcitTypeAnnotation::Never) {
      return true;
    }
    if let CalcitTypeAnnotation::TypeVar(var_name) = ty {
      let canon = canonical_type_var_name(var_name);
      return type_var_bounds
        .get(canon)
        .or_else(|| type_var_bounds.get(var_name))
        .is_some_and(|bounds| bounds.iter().any(|b| trait_proves_trait(b, expected_trait)));
    }
    if is_any_struct_type(ty) {
      return builtin_trait_names_for_struct().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if is_any_enum_type(ty) {
      return builtin_trait_names_for_enum().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    match ty {
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => return trait_proves_trait(t, expected_trait),
      CalcitTypeAnnotation::TraitSet(ts) => return ts.iter().any(|t| trait_proves_trait(t, expected_trait)),
      _ => {}
    }

    if let Some((struct_def, _)) = self.resolve_struct(ty, current_ns) {
      if struct_def
        .impls
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
      {
        return true;
      }
      if self.program_has_impl_for_nominal(expected_trait, Some(&struct_def), None, current_ns) {
        return true;
      }
      return builtin_trait_names_for_struct().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }

    if let Some((enum_def, _)) = self.resolve_enum(ty, current_ns) {
      if enum_def
        .impls()
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
      {
        return true;
      }
      if self.program_has_impl_for_nominal(expected_trait, None, Some(&enum_def), current_ns) {
        return true;
      }
      return builtin_trait_names_for_enum().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }

    builtin_primitive_traits(ty).contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait)
  }

  fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
    _current_ns: &str,
  ) -> bool {
    for (imp_ns, imp) in &self.impls {
      let Some(origin) = &imp.origin else {
        continue;
      };
      if !trait_proves_trait(origin, expected_trait) {
        continue;
      }
      for (_, method_expr) in &imp.methods {
        if let Some(fn_sig) = method_expr.ty.resolve_to_fn()
          && let Some(recv_ty) = fn_sig.arg_types.first()
        {
          if let Some(expected_s) = target_struct
            && let Some((recv_s, _)) = self.resolve_struct(recv_ty, imp_ns)
            && same_struct_identity(&recv_s, expected_s)
          {
            return true;
          }
          if let Some(expected_e) = target_enum
            && let Some((recv_e, _)) = self.resolve_enum(recv_ty, imp_ns)
            && same_enum_identity(&recv_e, expected_e)
          {
            return true;
          }
        }
      }
    }
    false
  }
}

// ---------------------------------------------------------------------------
// Nominal & Trait Identity Helpers
// ---------------------------------------------------------------------------

fn same_struct_identity(a: &Arc<CalcitStructDef>, b: &Arc<CalcitStructDef>) -> bool {
  if Arc::ptr_eq(a, b) {
    return true;
  }
  match (&a.definition_ref, &b.definition_ref) {
    (Some(ra), Some(rb)) => ra == rb && a.name == b.name && a.fields == b.fields,
    _ => a.name == b.name && a.fields == b.fields && a.generics.len() == b.generics.len(),
  }
}

fn same_enum_identity(a: &Arc<CalcitEnumDef>, b: &Arc<CalcitEnumDef>) -> bool {
  if Arc::ptr_eq(a, b) {
    return true;
  }
  match (a.definition_ref(), b.definition_ref()) {
    (Some(ra), Some(rb)) if ra.as_ref() == "calcit.core/AnonymousEnum" || rb.as_ref() == "calcit.core/AnonymousEnum" => {
      ra == rb && a.variants() == b.variants()
    }
    (Some(ra), Some(rb)) => ra == rb && a.name() == b.name() && a.variants().len() == b.variants().len(),
    _ => a.name() == b.name() && a.variants().len() == b.variants().len() && a.generics().len() == b.generics().len(),
  }
}

fn traits_match(a: &CalcitTrait, b: &CalcitTrait) -> bool {
  match (a.definition_ref.as_deref(), b.definition_ref.as_deref()) {
    (Some(ra), Some(rb)) => ra == rb,
    _ => a.name == b.name,
  }
}

fn trait_proves_trait(actual: &CalcitTrait, expected: &CalcitTrait) -> bool {
  if traits_match(actual, expected) {
    return true;
  }
  actual.requires.iter().any(|req| trait_proves_trait(req, expected))
}

fn is_core_trait_ref(trait_def: &CalcitTrait) -> bool {
  match trait_def.definition_ref.as_deref() {
    Some(def_ref) => def_ref == format!("{CORE_NS}/{}", trait_def.name.ref_str()),
    None => true,
  }
}

fn type_ref_names_match(a: &str, b: &str) -> bool {
  let na = a.trim_start_matches('\'').trim_start_matches(':');
  let nb = b.trim_start_matches('\'').trim_start_matches(':');
  if na == nb {
    return true;
  }
  match (na.contains('/'), nb.contains('/')) {
    (true, false) => na.rsplit_once('/').is_some_and(|(_, short)| short == nb),
    (false, true) => nb.rsplit_once('/').is_some_and(|(_, short)| short == na),
    _ => false,
  }
}

fn builtin_trait_names_for_struct() -> &'static [&'static str] {
  &["Debug", "Eq", "Hash", "Countable", "Contains", "ContainsField"]
}

fn builtin_trait_names_for_enum() -> &'static [&'static str] {
  &["Debug", "Eq", "Hash", "Countable", "Contains", "ContainsIndex"]
}

fn builtin_primitive_traits(ty: &CalcitTypeAnnotation) -> &'static [&'static str] {
  match ty {
    CalcitTypeAnnotation::List(_) => &[
      "Debug",
      "Eq",
      "Hash",
      "Add",
      "Len",
      "Mappable",
      "Countable",
      "Sliceable",
      "Emptyable",
    ],
    CalcitTypeAnnotation::Tuple(_) => &["Debug", "Eq", "Hash", "Countable", "Len"],
    CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_) => {
      &["Debug", "Eq", "Hash", "Len", "Mappable", "Countable", "Emptyable"]
    }
    CalcitTypeAnnotation::String => &[
      "Debug",
      "Eq",
      "Hash",
      "Add",
      "Len",
      "Countable",
      "Compare",
      "Sliceable",
      "ToString",
      "Emptyable",
    ],
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      &["Debug", "Eq", "Hash", "Add", "Multiply", "Compare", "ToString", "Emptyable"]
    }
    CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Symbol => {
      &["Debug", "Eq", "Hash", "Compare", "ToString"]
    }
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil => &["Debug", "Eq", "Hash", "Compare"],
    CalcitTypeAnnotation::Buffer => &["Debug", "Eq", "Hash", "Len", "Countable"],
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList => {
      &["Debug"]
    }
    CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) => &["Debug", "Eq", "Hash"],
    _ => &[],
  }
}

fn primitive_methods_symbol(ty: &CalcitTypeAnnotation) -> Option<&'static str> {
  match ty {
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => Some("&core-list-methods"),
    CalcitTypeAnnotation::Map(_, _) => Some("&core-map-methods"),
    CalcitTypeAnnotation::Set(_) => Some("&core-set-methods"),
    CalcitTypeAnnotation::String => Some("&core-string-methods"),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some("&core-number-methods"),
    CalcitTypeAnnotation::Buffer => Some("&core-buffer-methods"),
    _ => None,
  }
}

fn canonical_type_var_name(name: &str) -> &str {
  crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'')
}

fn is_any_struct_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.open_family_name() == Some("AnyStruct")
    || matches!(ty, CalcitTypeAnnotation::Custom(inner) if matches!(inner.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct"))
}

fn is_any_enum_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.open_family_name() == Some("AnyEnum") || matches!(ty, CalcitTypeAnnotation::AnonymousEnum)
}

fn contains_dynamic_shallow(ty: &CalcitTypeAnnotation) -> bool {
  matches!(ty, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn) || ty.open_family_name() == Some("AnyFn")
}

/// Recursively check whether a type annotation contains `Dynamic`, `DynFn`,
/// `AnonymousEnum`, or an open type family (`AnyFn`/`AnyStruct`/`AnyEnum`).
pub fn contains_dynamic_type(ty: &CalcitTypeAnnotation) -> bool {
  if contains_dynamic_shallow(ty) {
    return true;
  }
  match ty {
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => contains_dynamic_type(inner),
    CalcitTypeAnnotation::Map(k, v) => contains_dynamic_type(k) || contains_dynamic_type(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|i| contains_dynamic_type(i)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| contains_dynamic_type(a))
        || sig.rest_type.as_deref().is_some_and(contains_dynamic_type)
        || contains_dynamic_type(&sig.return_type)
    }
    _ => false,
  }
}

fn has_never_type_arg(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Never => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _) => has_never_type_arg(inner),
    CalcitTypeAnnotation::Map(k, v) => has_never_type_arg(k) || has_never_type_arg(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|i| has_never_type_arg(i)),
    _ => false,
  }
}

/// Object-safe traits place `Self` only in receiver position (parameter 0) and
/// never mention `Self` in extra parameter slots.
fn is_trait_object_safe(trait_def: &CalcitTrait) -> bool {
  for method_ty in trait_def.method_types.iter() {
    let Some(sig) = method_ty.resolve_to_fn() else {
      return false;
    };
    if sig.arg_types.is_empty() {
      return false;
    }
    if sig.arg_types.iter().skip(1).any(|p| mentions_self_type_var(p)) || sig.rest_type.as_deref().is_some_and(mentions_self_type_var) {
      return false;
    }
  }
  trait_def.requires.iter().all(|req| is_trait_object_safe(req))
}

fn mentions_self_type_var(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeVar(name) => name.trim_start_matches('\'') == "Self",
    CalcitTypeAnnotation::List(i)
    | CalcitTypeAnnotation::Set(i)
    | CalcitTypeAnnotation::Ref(i, _)
    | CalcitTypeAnnotation::Variadic(i)
    | CalcitTypeAnnotation::Nullable(i, _) => mentions_self_type_var(i),
    CalcitTypeAnnotation::Map(k, v) => mentions_self_type_var(k) || mentions_self_type_var(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|i| mentions_self_type_var(i)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| mentions_self_type_var(a))
        || sig.rest_type.as_deref().is_some_and(mentions_self_type_var)
        || mentions_self_type_var(&sig.return_type)
    }
    _ => false,
  }
}

fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![inner]),
  ))
}

fn extract_core_option_payload<'a>(
  env: &CoreLintEnv<'_>,
  ty: &'a CalcitTypeAnnotation,
  current_ns: &str,
) -> Option<&'a Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      (args.len() == 1 && matches!(stripped, "Option" | "calcit.core/Option")).then(|| &args[0])
    }
    CalcitTypeAnnotation::Enum(enum_def, args) if args.len() == 1 => {
      let is_core_opt = enum_def.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Option")
        || env
          .lookup_enum_by_name("calcit.core/Option", current_ns)
          .is_some_and(|opt_def| same_enum_identity(enum_def, &opt_def));
      is_core_opt.then(|| &args[0])
    }
    _ => None,
  }
}

fn fn_type_from_typed_fn(func: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  let rest_elem = func.rest_param.as_ref().map(|rp| match rp.ty.as_ref() {
    CalcitTypeAnnotation::List(inner) => inner.clone(),
    _ => rp.ty.clone(),
  });
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: func.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: func.return_ty.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: rest_elem,
    features: Arc::new(HashSet::new()),
  })))
}

// ---------------------------------------------------------------------------
// Definition & Function Verification
// ---------------------------------------------------------------------------

struct FnVerifyCtx<'a, 'b> {
  env: &'b CoreLintEnv<'a>,
  ns: &'b str,
  owner: &'b str,
  recur_target: Option<&'b TypedFn>,
  type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
}

type LocalScope = HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>;

fn push_err(errors: &mut Vec<CoreLintError>, owner: &str, kind: CoreLintErrorKind, message: impl Into<String>) {
  errors.push(CoreLintError {
    owner: owner.to_owned(),
    kind,
    message: message.into(),
  });
}

fn verify_def(
  env: &CoreLintEnv<'_>,
  ns: &str,
  owner: &str,
  def: &TypedDef,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  match &def.kind {
    TypedDefKind::StructDef(struct_def) => {
      for (field_tag, field_ty) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
        if contains_dynamic_type(field_ty) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "struct `{}` field `{}` has unsealed dynamic type `{}`",
              struct_def.name,
              field_tag,
              field_ty.to_brief_string()
            ),
          );
        }
      }
    }

    TypedDefKind::EnumDef(enum_def) => {
      for variant in enum_def.variants() {
        for (idx, payload_ty) in variant.payload_types().iter().enumerate() {
          if contains_dynamic_type(payload_ty) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::DynamicLeakage,
              format!(
                "enum `{}` variant `{}` payload #{idx} has unsealed dynamic type `{}`",
                enum_def.name(),
                variant.tag,
                payload_ty.to_brief_string()
              ),
            );
          }
        }
      }
    }

    TypedDefKind::TraitDef(trait_def) => {
      for (method_tag, method_ty) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
        if contains_dynamic_type(method_ty) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "trait `{}` method `{}` has unsealed dynamic signature `{}`",
              trait_def.name,
              method_tag,
              method_ty.to_brief_string()
            ),
          );
        }
      }
    }

    TypedDefKind::ImplDef(impl_def) => {
      for (method_tag, method_expr) in &impl_def.methods {
        let method_owner = format!("{owner}.{}", method_tag.ref_str());
        let ctx = FnVerifyCtx {
          env,
          ns,
          owner: &method_owner,
          recur_target: None,
          type_var_bounds: HashMap::new(),
        };
        let scope = LocalScope::new();
        let synth_ty = verify_expr(&ctx, method_expr, &scope, report, errors);

        if let Some(origin_trait) = &impl_def.origin {
          match lookup_trait_method_type(origin_trait, method_tag.ref_str()) {
            None => push_err(
              errors,
              &method_owner,
              CoreLintErrorKind::InvalidTraitOp,
              format!(
                "impl `{}` defines method `{}` which does not exist on trait `{}`",
                impl_def.name, method_tag, origin_trait.name
              ),
            ),
            Some(trait_method_ty) => {
              if let (Some(synth_fn), Some(trait_fn)) =
                (synth_ty.as_ref().and_then(|t| t.resolve_to_fn()), trait_method_ty.resolve_to_fn())
              {
                if synth_fn.arg_types.len() != trait_fn.arg_types.len() || synth_fn.rest_type.is_some() != trait_fn.rest_type.is_some()
                {
                  push_err(
                    errors,
                    &method_owner,
                    CoreLintErrorKind::ArityMismatch,
                    format!(
                      "impl method `{}` arity {} does not match trait `{}` method arity {}",
                      method_tag,
                      synth_fn.arg_types.len(),
                      origin_trait.name,
                      trait_fn.arg_types.len()
                    ),
                  );
                } else if let Some(recv_ty) = synth_fn.arg_types.first() {
                  let mut self_map = HashMap::new();
                  self_map.insert(Arc::from("Self"), recv_ty.clone());
                  for (idx, (actual_arg, expected_tmpl)) in synth_fn.arg_types.iter().zip(trait_fn.arg_types.iter()).enumerate() {
                    let expected_arg = expected_tmpl.substitute_type_vars(&self_map);
                    if !env.types_equivalent(actual_arg, &expected_arg, ns) {
                      push_err(
                        errors,
                        &method_owner,
                        CoreLintErrorKind::TypeMismatch,
                        format!(
                          "impl method `{}` param #{idx} has type `{}`, expected `{}`",
                          method_tag,
                          actual_arg.to_brief_string(),
                          expected_arg.to_brief_string()
                        ),
                      );
                    }
                  }
                  let expected_ret = trait_fn.return_type.substitute_type_vars(&self_map);
                  if !env.is_subtype(&synth_fn.return_type, &expected_ret, ns) {
                    push_err(
                      errors,
                      &method_owner,
                      CoreLintErrorKind::TypeMismatch,
                      format!(
                        "impl method `{}` return type `{}` does not match trait return type `{}`",
                        method_tag,
                        synth_fn.return_type.to_brief_string(),
                        expected_ret.to_brief_string()
                      ),
                    );
                  }
                }
              }
            }
          }
        }
      }
    }

    TypedDefKind::GlobalRef { init, value_ty } => {
      if contains_dynamic_type(&def.schema) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("global ref schema `{}` contains `Dynamic`", def.schema.to_brief_string()),
        );
      }
      if contains_dynamic_type(value_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("global ref value_ty `{}` contains `Dynamic`", value_ty.to_brief_string()),
        );
      }
      if let CalcitTypeAnnotation::Ref(schema_inner, _) = def.schema.as_ref()
        && !contains_dynamic_type(schema_inner)
        && !contains_dynamic_type(value_ty)
        && !env.types_equivalent(value_ty, schema_inner, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "global ref `value_ty` `{}` disagrees with `Ref` schema inner type `{}`",
            value_ty.to_brief_string(),
            schema_inner.to_brief_string()
          ),
        );
      }
      let ctx = FnVerifyCtx {
        env,
        ns,
        owner,
        recur_target: None,
        type_var_bounds: HashMap::new(),
      };
      let scope = LocalScope::new();
      if let Some(init_ty) = verify_expr(&ctx, init, &scope, report, errors)
        && !contains_dynamic_type(value_ty)
        && !env.is_subtype(&init_ty, value_ty, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "global ref initializer synthesizes `{}`, which is not assignable to `{}`",
            init_ty.to_brief_string(),
            value_ty.to_brief_string()
          ),
        );
      }
    }

    TypedDefKind::Const(expr) => {
      let ctx = FnVerifyCtx {
        env,
        ns,
        owner,
        recur_target: None,
        type_var_bounds: HashMap::new(),
      };
      let scope = LocalScope::new();
      let synth_ty = verify_expr(&ctx, expr, &scope, report, errors);
      if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
        if contains_dynamic_type(&def.schema) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::DynamicLeakage,
            format!("const schema `{}` contains `Dynamic`", def.schema.to_brief_string()),
          );
        } else if let Some(actual_ty) = synth_ty
          && !env.is_subtype(&actual_ty, &def.schema, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "const body synthesizes `{}`, expected declared schema `{}`",
              actual_ty.to_brief_string(),
              def.schema.to_brief_string()
            ),
          );
        }
      }
    }

    TypedDefKind::Function(func) => {
      let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      if contains_dynamic_type(&def.schema) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("function schema `{}` contains unsealed `Dynamic`", def.schema.to_brief_string()),
        );
      } else if let Some(schema_fn) = def.schema.resolve_to_fn() {
        for bound in schema_fn.where_bounds.iter() {
          type_var_bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
        }
        if func.params.len() != schema_fn.arg_types.len() || func.rest_param.is_some() != schema_fn.rest_type.is_some() {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::ArityMismatch,
            format!(
              "function parameter count ({}, rest={}) disagrees with declared schema ({}, rest={})",
              func.params.len(),
              func.rest_param.is_some(),
              schema_fn.arg_types.len(),
              schema_fn.rest_type.is_some()
            ),
          );
        } else {
          for (idx, (param, schema_arg)) in func.params.iter().zip(schema_fn.arg_types.iter()).enumerate() {
            if !contains_dynamic_type(&param.ty) && !env.types_equivalent(&param.ty, schema_arg, ns) {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "parameter `{}` (#{idx}) has type `{}`, disagreeing with schema parameter `{}`",
                  param.sym,
                  param.ty.to_brief_string(),
                  schema_arg.to_brief_string()
                ),
              );
            }
          }
          if let (Some(rp), Some(schema_rest)) = (&func.rest_param, &schema_fn.rest_type) {
            let expected_rest_list = CalcitTypeAnnotation::List(schema_rest.clone());
            if !contains_dynamic_type(&rp.ty) && !env.types_equivalent(&rp.ty, &expected_rest_list, ns) {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "rest parameter `{}` has type `{}`, expected `List<{}>`",
                  rp.sym,
                  rp.ty.to_brief_string(),
                  schema_rest.to_brief_string()
                ),
              );
            }
          }
          if !contains_dynamic_type(&func.return_ty) && !env.types_equivalent(&func.return_ty, &schema_fn.return_type, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "function return_ty `{}` disagrees with schema return type `{}`",
                func.return_ty.to_brief_string(),
                schema_fn.return_type.to_brief_string()
              ),
            );
          }
        }
      }

      let outer_scope = LocalScope::new();
      verify_typed_fn(env, ns, owner, func, &outer_scope, type_var_bounds, report, errors);
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn verify_typed_fn(
  env: &CoreLintEnv<'_>,
  ns: &str,
  owner: &str,
  func: &TypedFn,
  outer_scope: &LocalScope,
  type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  report.functions_checked += 1;
  let mut scope = outer_scope.clone();
  let mut seen_params = HashSet::new();

  for param in func.params.iter().chain(func.rest_param.iter()) {
    if contains_dynamic_type(&param.ty) {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::DynamicLeakage,
        format!(
          "parameter `{}` has unsealed dynamic type `{}`",
          param.sym,
          param.ty.to_brief_string()
        ),
      );
    }
    if !seen_params.insert((param.sym.clone(), param.idx)) {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::TypeMismatch,
        format!("duplicate parameter binding `{}` (idx {})", param.sym, param.idx),
      );
    }
    scope.insert((param.sym.clone(), param.idx), param.ty.clone());
  }

  if contains_dynamic_type(&func.return_ty) {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "function return type `{}` contains unsealed `Dynamic`",
        func.return_ty.to_brief_string()
      ),
    );
  }

  if matches!(func.export_kind, TypedExportKind::WasmImport { .. }) {
    return;
  }

  if matches!(func.export_kind, TypedExportKind::JsFfi { .. }) {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::JsHostBoundary,
      "`:ffi :js` function definition belongs to `:js-ffi` and is rejected in portable Static Core",
    );
    return;
  }

  let ctx = FnVerifyCtx {
    env,
    ns,
    owner,
    recur_target: Some(func),
    type_var_bounds,
  };

  let body_synth = if func.body.is_empty() {
    Some(Arc::new(CalcitTypeAnnotation::Unit))
  } else {
    let mut last_ty = None;
    for expr in &func.body {
      last_ty = verify_expr(&ctx, expr, &scope, report, errors);
    }
    last_ty
  };

  if let Some(actual_ret) = body_synth
    && !contains_dynamic_type(&func.return_ty)
    && !env.is_subtype(&actual_ret, &func.return_ty, ns)
  {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "function body synthesizes `{}`, which is not assignable to declared return type `{}`",
        actual_ret.to_brief_string(),
        func.return_ty.to_brief_string()
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// Bottom-Up Expression Synthesis & Preservation Verification
// ---------------------------------------------------------------------------

fn verify_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  report.expressions_checked += 1;
  let env = ctx.env;
  let ns = ctx.ns;
  let owner = ctx.owner;

  if contains_dynamic_type(&expr.ty) {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::DynamicLeakage,
      format!("expression carries unsealed dynamic type `{}`", expr.ty.to_brief_string()),
    );
  }

  match &expr.kind {
    TypedExprKind::Opaque(raw) => {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::OpaqueNode,
        format!("unlowered `Opaque` form in Typed Core IR: {raw}"),
      );
      None
    }

    TypedExprKind::Literal(lit) => {
      let synth = match lit {
        TypedLiteral::Unit => Arc::new(CalcitTypeAnnotation::Unit),
        TypedLiteral::Nil => Arc::new(CalcitTypeAnnotation::Nil),
        TypedLiteral::Bool(_) => Arc::new(CalcitTypeAnnotation::Bool),
        TypedLiteral::Number(n) => {
          if let CalcitTypeAnnotation::Numeric(refinement) = expr.ty.as_ref()
            && refinement.accepts(*n)
          {
            expr.ty.clone()
          } else {
            Arc::new(CalcitTypeAnnotation::Number)
          }
        }
        TypedLiteral::Str(_) => Arc::new(CalcitTypeAnnotation::String),
        TypedLiteral::Tag(_) => Arc::new(CalcitTypeAnnotation::Tag),
        TypedLiteral::Buffer(_) => Arc::new(CalcitTypeAnnotation::Buffer),
      };
      check_node_annotation(ctx, "literal", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::Local { sym, idx } => {
      let Some(bound_ty) = scope.get(&(sym.clone(), *idx)) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::UnboundLocal,
          format!("unbound local variable `{sym}` (idx {idx})"),
        );
        return None;
      };
      check_node_annotation(ctx, &format!("local `{sym}`"), &expr.ty, bound_ty, false, errors);
      Some(bound_ty.clone())
    }

    TypedExprKind::GlobalRef {
      ns: ref_ns, def: ref_def, ..
    } => {
      let Some(global_ty) = lookup_global_value_type(env, ref_ns, ref_def) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::UnresolvedGlobal,
          format!("unresolved global reference `{ref_ns}/{ref_def}`"),
        );
        return None;
      };
      check_node_annotation(ctx, &format!("global `{ref_ns}/{ref_def}`"), &expr.ty, &global_ty, false, errors);
      Some(global_ty)
    }

    TypedExprKind::TypeValue(tv) => {
      let synth = match tv {
        TypedTypeValue::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
        TypedTypeValue::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
        TypedTypeValue::Trait(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
        TypedTypeValue::Impl(i) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i.clone())))),
      };
      check_node_annotation(ctx, "type value", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::Let { binding, init, body } => {
      if contains_dynamic_type(&binding.ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "`let` binding `{}` has unsealed dynamic type `{}`",
            binding.sym,
            binding.ty.to_brief_string()
          ),
        );
      }
      let init_ty = verify_expr(ctx, init, scope, report, errors);
      if let Some(actual_init) = &init_ty
        && !contains_dynamic_type(&binding.ty)
        && !env.is_subtype(actual_init, &binding.ty, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "`let` binding `{}` initializer synthesizes `{}`, expected `{}`",
            binding.sym,
            actual_init.to_brief_string(),
            binding.ty.to_brief_string()
          ),
        );
      }

      let mut inner_scope = scope.clone();
      inner_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeBufListNew,
        args: init_args,
      } = &init.kind
      {
        let elem_ty = infer_buflist_elem_ty_for_lint(ctx, binding.sym.as_ref(), binding.idx, init_args, body, &inner_scope);
        inner_scope.insert((Arc::from(format!("#buflist:{}", binding.sym)), binding.idx), elem_ty);
      }

      let body_ty = if body.is_empty() {
        Some(Arc::new(CalcitTypeAnnotation::Unit))
      } else {
        let mut last = None;
        for item in body {
          last = verify_expr(ctx, item, &inner_scope, report, errors);
        }
        last
      }?;
      check_node_annotation(ctx, "`let` expression", &expr.ty, &body_ty, true, errors);
      Some(body_ty)
    }

    TypedExprKind::Do(items) => {
      if items.is_empty() {
        let unit = Arc::new(CalcitTypeAnnotation::Unit);
        check_node_annotation(ctx, "empty `do`", &expr.ty, &unit, false, errors);
        return Some(unit);
      }
      let mut last = None;
      for item in items {
        last = verify_expr(ctx, item, scope, report, errors);
      }
      let synth = last?;
      check_node_annotation(ctx, "`do` block", &expr.ty, &synth, true, errors);
      Some(synth)
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      if let Some(cond_ty) = verify_expr(ctx, cond, scope, report, errors)
        && !env.is_subtype(&cond_ty, &CalcitTypeAnnotation::Bool, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`if` condition must synthesize `Bool`, got `{}`", cond_ty.to_brief_string()),
        );
      }
      let then_ty = verify_expr(ctx, then_branch, scope, report, errors);
      let else_ty = verify_expr(ctx, else_branch, scope, report, errors);
      let (Some(t1), Some(t2)) = (then_ty, else_ty) else {
        return None;
      };
      let Some(joined) = env.join_types(&t1, &t2, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "incompatible `if` branch types: then synthesizes `{}`, else synthesizes `{}`",
            t1.to_brief_string(),
            t2.to_brief_string()
          ),
        );
        return None;
      };
      check_node_annotation(ctx, "`if` expression", &expr.ty, &joined, true, errors);
      Some(joined)
    }

    TypedExprKind::Recur(args) => {
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let Some(target_fn) = ctx.recur_target else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidRecur,
          "`recur` used outside of a function or lambda body",
        );
        return None;
      };

      check_recur_args(ctx, target_fn, &arg_tys, errors);
      let never_ty = Arc::new(CalcitTypeAnnotation::Never);
      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidRecur,
          format!("`recur` node must have type `Never`, got `{}`", expr.ty.to_brief_string()),
        );
      }
      Some(never_ty)
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let label = format!("direct call `{callee_ns}/{callee_def}`");
      let ret_ty = verify_direct_call(
        ctx,
        callee_ns,
        callee_def,
        CallLintArgs {
          raw_args: Some(args),
          arg_tys: &resolved_args,
          scope,
        },
        &expr.ty,
        &label,
        errors,
      )?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallProc { proc, args } => {
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let label = format!("proc call `{}`", proc.as_ref());
      let ret_ty = verify_proc_call(
        ctx,
        *proc,
        CallLintArgs {
          raw_args: Some(args),
          arg_tys: &resolved_args,
          scope,
        },
        &expr.ty,
        &label,
        errors,
      )?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallDynamic { callee, args } => {
      let callee_ty = verify_expr(ctx, callee, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let Some(fn_sig) = callee_ty.resolve_to_fn() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}`",
            callee_ty.to_brief_string()
          ),
        );
        return None;
      };

      let ret_ty = check_fn_signature_call(
        ctx,
        &fn_sig,
        None,
        false,
        &resolved_args,
        &expr.ty,
        "higher-order function call",
        errors,
      )?;
      check_node_annotation(ctx, "higher-order function call", &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallMethod { receiver, method, args } => {
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let ret_ty = verify_method_call(ctx, &recv_ty, method.as_ref(), &resolved_args, &expr.ty, errors)?;
      check_node_annotation(ctx, &format!("method call `.{method}`"), &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let trait_ref_ty = verify_expr(ctx, trait_ref, scope, report, errors);
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let resolved_trait = trait_def
        .clone()
        .or_else(|| trait_ref_ty.as_ref().and_then(|t| env.resolve_trait(t, ns)));
      let Some(target_trait) = resolved_trait else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!("`&trait-call` for `:{method}` could not resolve target trait definition"),
        );
        return None;
      };

      if !env.type_implements_trait(&recv_ty, &target_trait, ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "receiver of type `{}` does not implement trait `{}` in `&trait-call :{method}`",
            recv_ty.to_brief_string(),
            target_trait.name
          ),
        );
      }

      let Some(method_ty) = lookup_trait_method_type(&target_trait, method.ref_str()) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!("method `:{method}` does not exist on trait `{}`", target_trait.name),
        );
        return None;
      };
      let Some(method_sig) = method_ty.resolve_to_fn() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "trait `{}` member `:{method}` does not have a callable `Fn` signature",
            target_trait.name
          ),
        );
        return None;
      };

      let mut full_args = Vec::with_capacity(1 + resolved_args.len());
      full_args.push(recv_ty.clone());
      full_args.extend(resolved_args);

      let mut self_sub = HashMap::new();
      self_sub.insert(Arc::from("Self"), recv_ty.clone());
      let specialized_method_ty = CalcitTypeAnnotation::Fn(method_sig).substitute_type_vars(&self_sub);
      let mut specialized_sig = specialized_method_ty.resolve_to_fn()?.as_ref().clone();
      if !specialized_sig.arg_types.is_empty() {
        specialized_sig.arg_types[0] = recv_ty;
      }

      let label = format!("trait call `{}/{}`", target_trait.name, method);
      let ret_ty = check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, &expr.ty, &label, errors)?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::StructConstruct { struct_def, fields } => {
      let mut field_tys = Vec::with_capacity(fields.len());
      for (tag, val_expr) in fields {
        let val_ty = verify_expr(ctx, val_expr, scope, report, errors);
        field_tys.push((tag, val_ty));
      }

      let Some(def) = struct_def.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          "anonymous struct construction without nominal `struct_def` is forbidden in Typed Core",
        );
        return None;
      };

      let mut seen_fields: HashSet<EdnTag> = HashSet::new();
      let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

      for (field_tag, maybe_val_ty) in &field_tys {
        if !seen_fields.insert((*field_tag).clone()) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("duplicate field `{field_tag}` in `{}` struct construction", def.name),
          );
          continue;
        }
        let Some(field_idx) = def.index_of(field_tag.ref_str()) else {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("unknown field `{field_tag}` in struct `{}`", def.name),
          );
          continue;
        };
        if let (Some(expected_tmpl), Some(val_ty)) = (def.field_types.get(field_idx), maybe_val_ty) {
          bind_generic_vars(env, expected_tmpl, val_ty, &def.generics, &mut generic_bindings, ns);
        }
      }

      for (idx, required_field) in def.fields.iter().enumerate() {
        if !seen_fields.contains(required_field) && def.field_default(idx).is_none() {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("missing required field `{required_field}` in struct `{}`", def.name),
          );
        }
      }

      // Allow `expr.ty` to supply uninferred generic args (e.g. an empty `List<Never>` field).
      if !def.generics.is_empty()
        && let Some((annot_s, annot_args)) = env.resolve_struct(&expr.ty, ns)
        && same_struct_identity(def, &annot_s)
        && annot_args.len() == def.generics.len()
      {
        for (g, a) in def.generics.iter().zip(annot_args.iter()) {
          generic_bindings.entry(g.clone()).or_insert_with(|| a.clone());
        }
      }

      for (field_tag, maybe_val_ty) in &field_tys {
        if let (Some(field_idx), Some(val_ty)) = (def.index_of(field_tag.ref_str()), maybe_val_ty)
          && let Some(expected_tmpl) = def.field_types.get(field_idx)
        {
          let expected_ty = expected_tmpl.substitute_type_vars(&generic_bindings);
          if !env.is_subtype(val_ty, &expected_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidStructOp,
              format!(
                "struct `{}` field `{field_tag}` expects `{}`, got `{}`",
                def.name,
                expected_ty.to_brief_string(),
                val_ty.to_brief_string()
              ),
            );
          }
        }
      }

      check_where_bounds(ctx, &def.where_bounds, &generic_bindings, &format!("struct `{}`", def.name), errors);

      let synth = if def.generics.is_empty() {
        Arc::new(CalcitTypeAnnotation::StructValue(def.clone()))
      } else {
        let applied: Vec<Arc<CalcitTypeAnnotation>> = def
          .generics
          .iter()
          .map(|g| {
            generic_bindings
              .get(g)
              .cloned()
              .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
          })
          .collect();
        Arc::new(CalcitTypeAnnotation::Struct(def.clone(), Arc::new(applied)))
      };
      check_node_annotation(ctx, &format!("struct `{}` construct", def.name), &expr.ty, &synth, true, errors);
      Some(synth)
    }

    TypedExprKind::StructFieldGet {
      target,
      field,
      field_index,
    } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let Some((struct_def, type_args)) = env.resolve_struct(&target_ty, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct field access `{field}` requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };
      let Some(expected_idx) = struct_def.index_of(field.ref_str()) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!("field `{field}` does not exist on struct `{}`", struct_def.name),
        );
        return None;
      };
      if let Some(actual_idx) = field_index
        && *actual_idx != expected_idx
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct `{}` field `{field}` has index {expected_idx}, but IR recorded index {actual_idx}",
            struct_def.name
          ),
        );
      }

      let raw_field_ty = struct_def.field_types.get(expected_idx)?.clone();
      let synth = if struct_def.generics.is_empty() || type_args.is_empty() {
        raw_field_ty
      } else {
        let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();
        raw_field_ty.substitute_type_vars(&bindings)
      };
      check_node_annotation(
        ctx,
        &format!("struct field `{}.{field}`", struct_def.name),
        &expr.ty,
        &synth,
        false,
        errors,
      );
      Some(synth)
    }

    TypedExprKind::StructFieldUpdate { target, updates } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let Some((struct_def, type_args)) = env.resolve_struct(&target_ty, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct field update requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };

      let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();

      for upd in updates {
        let val_ty = verify_expr(ctx, &upd.value, scope, report, errors);
        let Some(expected_idx) = struct_def.index_of(upd.field.ref_str()) else {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("updated field `{}` does not exist on struct `{}`", upd.field, struct_def.name),
          );
          continue;
        };
        if let Some(actual_idx) = upd.field_index
          && actual_idx != expected_idx
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!(
              "struct `{}` field `{}` has index {expected_idx}, but update recorded index {actual_idx}",
              struct_def.name, upd.field
            ),
          );
        }
        if let (Some(raw_field_ty), Some(actual_val_ty)) = (struct_def.field_types.get(expected_idx), val_ty) {
          let expected_ty = if bindings.is_empty() {
            raw_field_ty.clone()
          } else {
            raw_field_ty.substitute_type_vars(&bindings)
          };
          if !env.is_subtype(&actual_val_ty, &expected_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidStructOp,
              format!(
                "struct `{}` field `{}` update expects `{}`, got `{}`",
                struct_def.name,
                upd.field,
                expected_ty.to_brief_string(),
                actual_val_ty.to_brief_string()
              ),
            );
          }
        }
      }

      check_node_annotation(
        ctx,
        &format!("struct `{}` field update", struct_def.name),
        &expr.ty,
        &target_ty,
        true,
        errors,
      );
      Some(target_ty)
    }

    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    } => {
      let payload_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> =
        payloads.iter().map(|p| verify_expr(ctx, p, scope, report, errors)).collect();

      let Some(def) = enum_def.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!("anonymous enum construction `:{variant}` without nominal `enum_def` is forbidden in Typed Core"),
        );
        return None;
      };

      let Some(expected_idx) = def.variants().iter().position(|v| v.tag == *variant) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!("variant `:{variant}` does not exist on enum `{}`", def.name()),
        );
        return None;
      };
      if let Some(actual_idx) = variant_index
        && *actual_idx != expected_idx
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!(
            "enum `{}` variant `:{variant}` has index {expected_idx}, but IR recorded {actual_idx}",
            def.name()
          ),
        );
      }

      let var_def = &def.variants()[expected_idx];
      if payloads.len() != var_def.arity() {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!(
            "enum `{}` variant `:{variant}` expects {} payload(s), got {}",
            def.name(),
            var_def.arity(),
            payloads.len()
          ),
        );
        return None;
      }

      let resolved_payloads: Vec<Arc<CalcitTypeAnnotation>> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
      let generic_names: Vec<Arc<str>> = def.generics().to_vec();
      let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

      for (expected_tmpl, actual_payload) in var_def.payload_types().iter().zip(resolved_payloads.iter()) {
        bind_generic_vars(env, expected_tmpl, actual_payload, &generic_names, &mut generic_bindings, ns);
      }

      for (idx, (expected_tmpl, actual_payload)) in var_def.payload_types().iter().zip(resolved_payloads.iter()).enumerate() {
        let expected_ty = expected_tmpl.substitute_type_vars(&generic_bindings);
        if !env.is_subtype(actual_payload, &expected_ty, ns) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidEnumOp,
            format!(
              "enum `{}` variant `:{variant}` payload #{idx} expects `{}`, got `{}`",
              def.name(),
              expected_ty.to_brief_string(),
              actual_payload.to_brief_string()
            ),
          );
        }
      }

      check_where_bounds(
        ctx,
        def.where_bounds(),
        &generic_bindings,
        &format!("enum `{}`", def.name()),
        errors,
      );

      let synth = if def.generics().is_empty() {
        Arc::new(CalcitTypeAnnotation::EnumValue(def.clone()))
      } else {
        let applied: Vec<Arc<CalcitTypeAnnotation>> = def
          .generics()
          .iter()
          .map(|g| {
            generic_bindings
              .get(g)
              .cloned()
              .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
          })
          .collect();
        Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(applied)))
      };
      check_node_annotation(
        ctx,
        &format!("enum `{}` `:{variant}` construct", def.name()),
        &expr.ty,
        &synth,
        true,
        errors,
      );
      // If `expr.ty` supplies concrete arguments for unconstrained `Never` slots (e.g. via `assert-type`), propagate `expr.ty`.
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      verify_match_expr(ctx, expr, scrutinee, enum_def.as_ref(), arms, scope, report, errors)
    }

    TypedExprKind::ListLiteral { elem_ty, elements } => {
      if contains_dynamic_type(elem_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("list literal `elem_ty` `{}` contains `Dynamic`", elem_ty.to_brief_string()),
        );
      }
      let mut resolved_elems = Vec::with_capacity(elements.len());
      for (idx, el) in elements.iter().enumerate() {
        if let Some(el_ty) = verify_expr(ctx, el, scope, report, errors) {
          if !contains_dynamic_type(elem_ty) && !env.is_subtype(&el_ty, elem_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "list literal element #{idx} synthesizes `{}`, expected `{}`",
                el_ty.to_brief_string(),
                elem_ty.to_brief_string()
              ),
            );
          }
          resolved_elems.push(el_ty);
        }
      }
      // `assert-type ([] :id 1) (Tuple Tag Number)` lowers as a `ListLiteral` whose `expr.ty` is `Tuple`.
      if let CalcitTypeAnnotation::Tuple(tuple_slots) = expr.ty.as_ref()
        && tuple_slots.len() == resolved_elems.len()
        && resolved_elems
          .iter()
          .zip(tuple_slots.iter())
          .all(|(actual, slot)| env.is_subtype(actual, slot, ns))
      {
        return Some(expr.ty.clone());
      }
      let synth = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
      check_node_annotation(ctx, "list literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::TupleLiteral { elements } => {
      let mut slot_tys = Vec::with_capacity(elements.len());
      for el in elements {
        slot_tys.push(verify_expr(ctx, el, scope, report, errors)?);
      }
      let synth = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys)));
      check_node_annotation(ctx, "tuple literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::TupleNth { tuple, index } => {
      let tuple_ty = verify_expr(ctx, tuple, scope, report, errors)?;
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&tuple_ty);
      let CalcitTypeAnnotation::Tuple(slots) = expanded.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!("tuple projection expects `Tuple`, got `{}`", tuple_ty.to_brief_string()),
        );
        return None;
      };
      let Some(slot_ty) = slots.get(*index) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "tuple projection index {index} out of bounds for `{}` (len {})",
            tuple_ty.to_brief_string(),
            slots.len()
          ),
        );
        return None;
      };
      check_node_annotation(ctx, "tuple projection", &expr.ty, slot_ty, true, errors);
      Some(slot_ty.clone())
    }

    TypedExprKind::SetLiteral { elem_ty, elements } => {
      if contains_dynamic_type(elem_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("set literal `elem_ty` `{}` contains `Dynamic`", elem_ty.to_brief_string()),
        );
      }
      for (idx, el) in elements.iter().enumerate() {
        if let Some(el_ty) = verify_expr(ctx, el, scope, report, errors)
          && !contains_dynamic_type(elem_ty)
          && !env.is_subtype(&el_ty, elem_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "set literal element #{idx} synthesizes `{}`, expected `{}`",
              el_ty.to_brief_string(),
              elem_ty.to_brief_string()
            ),
          );
        }
      }
      let synth = Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone()));
      check_node_annotation(ctx, "set literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      if contains_dynamic_type(key_ty) || contains_dynamic_type(val_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "map literal carries unsealed dynamic key/value type (`{}`, `{}`)",
            key_ty.to_brief_string(),
            val_ty.to_brief_string()
          ),
        );
      }
      for (idx, (k, v)) in entries.iter().enumerate() {
        if let Some(k_ty) = verify_expr(ctx, k, scope, report, errors)
          && !contains_dynamic_type(key_ty)
          && !env.is_subtype(&k_ty, key_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "map literal entry #{idx} key synthesizes `{}`, expected `{}`",
              k_ty.to_brief_string(),
              key_ty.to_brief_string()
            ),
          );
        }
        if let Some(v_ty) = verify_expr(ctx, v, scope, report, errors)
          && !contains_dynamic_type(val_ty)
          && !env.is_subtype(&v_ty, val_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "map literal entry #{idx} value synthesizes `{}`, expected `{}`",
              v_ty.to_brief_string(),
              val_ty.to_brief_string()
            ),
          );
        }
      }
      let synth = Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()));
      check_node_annotation(ctx, "map literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::DynBox { value, trait_def } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      if !is_trait_object_safe(trait_def) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "`dyn:box` requires an object-safe trait, but `{}` mentions non-receiver `Self` or lacks receiver",
            trait_def.name
          ),
        );
      }
      if !env.type_implements_trait(&val_ty, trait_def, ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "`dyn:box` value of type `{}` does not implement trait `{}`",
            val_ty.to_brief_string(),
            trait_def.name
          ),
        );
      }
      let synth = Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()));
      check_node_annotation(ctx, "`dyn:box`", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::AnyBox {
      value,
      type_key,
      type_hash,
    } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      let normalized = env.normalize_for_type_id(&val_ty, ns);
      match canonical_type_key(&normalized, None) {
        Err(err) => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!("`any:box` requires a closed monomorphic `Typeable` operand: {}", err.message),
          );
        }
        Ok(expected_key) => {
          if type_key.is_empty() {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              "`any:box` is missing compile-time canonical `type_key`",
            );
          } else if type_key.as_ref() != expected_key {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!("`any:box` type_key `{type_key}` disagrees with operand canonical key `{expected_key}`"),
            );
          } else if canonical_type_hash(type_key) != *type_hash {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:box` type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({:#x})",
                canonical_type_hash(type_key)
              ),
            );
          }
        }
      }

      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Any) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidAnyOp,
          format!("`any:box` must produce type `Any`, got `{}`", expr.ty.to_brief_string()),
        );
      }
      Some(Arc::new(CalcitTypeAnnotation::Any))
    }

    TypedExprKind::AnyDowncast {
      boxed,
      target_ty,
      type_key,
      type_hash,
    } => {
      if contains_dynamic_type(target_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("`any:downcast` target type `{}` contains `Dynamic`", target_ty.to_brief_string()),
        );
      }
      let boxed_ty = verify_expr(ctx, boxed, scope, report, errors)?;
      if !env.is_subtype(&boxed_ty, &CalcitTypeAnnotation::Any, ns) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidAnyOp,
          format!("`any:downcast` operand must synthesize `Any`, got `{}`", boxed_ty.to_brief_string()),
        );
      }

      let normalized_target = env.normalize_for_type_id(target_ty, ns);
      match canonical_type_key(&normalized_target, None) {
        Err(err) => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!(
              "`any:downcast` target type `{}` is not closed/monomorphic: {}",
              target_ty.to_brief_string(),
              err.message
            ),
          );
        }
        Ok(expected_key) => {
          if type_key.is_empty() {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              "`any:downcast` is missing compile-time canonical `type_key`",
            );
          } else if type_key.as_ref() != expected_key {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!("`any:downcast` type_key `{type_key}` disagrees with target canonical key `{expected_key}`"),
            );
          } else if canonical_type_hash(type_key) != *type_hash {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:downcast` type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({:#x})",
                canonical_type_hash(type_key)
              ),
            );
          }
        }
      }

      match extract_core_option_payload(env, &expr.ty, ns) {
        None => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!(
              "`any:downcast` must return `calcit.core/Option<{}>`, got non-Option type `{}`",
              target_ty.to_brief_string(),
              expr.ty.to_brief_string()
            ),
          );
        }
        Some(inner_opt_ty) => {
          if !env.types_equivalent(inner_opt_ty, target_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:downcast` Option payload `{}` does not match target type `{}`",
                inner_opt_ty.to_brief_string(),
                target_ty.to_brief_string()
              ),
            );
          }
        }
      }

      Some(core_option_type(target_ty.clone()))
    }

    TypedExprKind::Lambda(func) => {
      let lambda_owner = format!("{owner}/<lambda>");
      verify_typed_fn(env, ns, &lambda_owner, func, scope, ctx.type_var_bounds.clone(), report, errors);
      let synth = fn_type_from_typed_fn(func);
      check_node_annotation(ctx, "lambda", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::ResetRef { target, value } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      match target_ty.as_ref() {
        CalcitTypeAnnotation::Ref(inner_ty, _) => {
          if !env.is_subtype(&val_ty, inner_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`reset!` value of type `{}` is not assignable to `Ref<{}>`",
                val_ty.to_brief_string(),
                inner_ty.to_brief_string()
              ),
            );
          }
        }
        _ => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`reset!` target must have type `Ref<T>`, got `{}`", target_ty.to_brief_string()),
          );
        }
      }
      check_node_annotation(ctx, "`reset!`", &expr.ty, &val_ty, true, errors);
      Some(val_ty)
    }

    TypedExprKind::JsHostBoundary(op) => {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::JsHostBoundary,
        "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
      );
      op.for_each_child(|child| {
        let _ = verify_expr(ctx, child, scope, report, errors);
      });
      None
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn verify_match_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scrutinee: &TypedExpr,
  explicit_enum_def: Option<&Arc<CalcitEnumDef>>,
  arms: &[TypedMatchArm],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let env = ctx.env;
  let ns = ctx.ns;
  let owner = ctx.owner;

  let scrut_ty = verify_expr(ctx, scrutinee, scope, report, errors)?;
  let Some((resolved_enum, enum_type_args)) = env.resolve_enum(&scrut_ty, ns) else {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!(
        "`match` scrutinee must synthesize a nominal enum type, got `{}`",
        scrut_ty.to_brief_string()
      ),
    );
    return None;
  };

  if let Some(explicit_def) = explicit_enum_def
    && !same_enum_identity(explicit_def, &resolved_enum)
  {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!(
        "`match` carries enum_def `{}`, which disagrees with scrutinee enum `{}`",
        explicit_def.name(),
        resolved_enum.name()
      ),
    );
  }

  if arms.is_empty() {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::InvalidMatch,
      format!("`match` on enum `{}` has zero arms", resolved_enum.name()),
    );
    return None;
  }

  let generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
    resolved_enum.generics().iter().cloned().zip(enum_type_args).collect();

  let is_open_adhoc_enum = resolved_enum.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
    && arms.iter().any(|a| matches!(a.pattern, TypedMatchPattern::Wildcard));

  let mut covered_variants: HashSet<EdnTag> = HashSet::new();
  let mut has_wildcard = false;
  let mut joined_arm_ty: Option<Arc<CalcitTypeAnnotation>> = None;

  for (arm_idx, arm) in arms.iter().enumerate() {
    let mut arm_scope = scope.clone();
    match &arm.pattern {
      TypedMatchPattern::Wildcard => {
        has_wildcard = true;
      }
      TypedMatchPattern::Variant {
        tag,
        variant_index,
        bindings,
      } => {
        let Some(expected_idx) = resolved_enum.variants().iter().position(|v| v.tag == *tag) else {
          if is_open_adhoc_enum {
            if !covered_variants.insert(tag.clone()) {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::InvalidMatch,
                format!("duplicate `match` arm for variant `:{tag}` on enum `{}`", resolved_enum.name()),
              );
            }
            for binding in bindings {
              if contains_dynamic_type(&binding.ty) {
                push_err(
                  errors,
                  owner,
                  CoreLintErrorKind::DynamicLeakage,
                  format!(
                    "`match` arm `:{tag}` binding `{}` has unsealed dynamic type `{}`",
                    binding.sym,
                    binding.ty.to_brief_string()
                  ),
                );
              }
              arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
            }
            if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
              joined_arm_ty = match joined_arm_ty {
                None => Some(arm_ty),
                Some(prev) => match env.join_types(&prev, &arm_ty, ns) {
                  Some(next) => Some(next),
                  None => {
                    push_err(
                      errors,
                      owner,
                      CoreLintErrorKind::TypeMismatch,
                      format!(
                        "incompatible `match` arm types: previous arms synthesize `{}`, arm #{arm_idx} synthesizes `{}`",
                        prev.to_brief_string(),
                        arm_ty.to_brief_string()
                      ),
                    );
                    Some(prev)
                  }
                },
              };
            }
            continue;
          }
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm #{arm_idx} references unknown variant `:{tag}` on enum `{}`",
              resolved_enum.name()
            ),
          );
          continue;
        };
        if let Some(actual_idx) = variant_index
          && *actual_idx != expected_idx
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm #{arm_idx} variant `:{tag}` has index {expected_idx} on `{}`, but IR recorded {actual_idx}",
              resolved_enum.name()
            ),
          );
        }
        if !covered_variants.insert(tag.clone()) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!("duplicate `match` arm for variant `:{tag}` on enum `{}`", resolved_enum.name()),
          );
        }

        let var_def = &resolved_enum.variants()[expected_idx];
        if bindings.len() != var_def.arity() {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidMatch,
            format!(
              "`match` arm `:{tag}` binds {} variable(s), but variant on `{}` carries {} payload(s)",
              bindings.len(),
              resolved_enum.name(),
              var_def.arity()
            ),
          );
        }

        for (b_idx, (binding, raw_payload_ty)) in bindings.iter().zip(var_def.payload_types().iter()).enumerate() {
          if contains_dynamic_type(&binding.ty) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::DynamicLeakage,
              format!(
                "`match` arm `:{tag}` binding `{}` has unsealed dynamic type `{}`",
                binding.sym,
                binding.ty.to_brief_string()
              ),
            );
          } else {
            let expected_b_ty = if generic_bindings.is_empty() {
              raw_payload_ty.clone()
            } else {
              raw_payload_ty.substitute_type_vars(&generic_bindings)
            };
            // When matching an enum whose unused variant generic slot stayed `Never` (e.g. `Result<Number, Never>`),
            // `expected_b_ty` is `Never`, which is a subtype of any concrete `binding.ty`.
            if !matches!(expected_b_ty.as_ref(), CalcitTypeAnnotation::Never) && !env.types_equivalent(&binding.ty, &expected_b_ty, ns)
            {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::InvalidMatch,
                format!(
                  "`match` arm `:{tag}` binding `{}` (#{b_idx}) has type `{}`, expected payload type `{}`",
                  binding.sym,
                  binding.ty.to_brief_string(),
                  expected_b_ty.to_brief_string()
                ),
              );
            }
          }
          arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
        }
      }
    }

    if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
      joined_arm_ty = match joined_arm_ty {
        None => Some(arm_ty),
        Some(prev) => match env.join_types(&prev, &arm_ty, ns) {
          Some(next) => Some(next),
          None => {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "incompatible `match` arm types: previous arms synthesize `{}`, arm #{arm_idx} synthesizes `{}`",
                prev.to_brief_string(),
                arm_ty.to_brief_string()
              ),
            );
            Some(prev)
          }
        },
      };
    }
  }

  if !has_wildcard {
    let missing: Vec<String> = resolved_enum
      .variants()
      .iter()
      .filter(|v| !covered_variants.contains(&v.tag))
      .map(|v| format!(":{}", v.tag))
      .collect();
    if !missing.is_empty() {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::InvalidMatch,
        format!(
          "non-exhaustive `match` on enum `{}`: missing variant(s) {}",
          resolved_enum.name(),
          missing.join(", ")
        ),
      );
    }
  }

  let synth = joined_arm_ty?;
  check_node_annotation(ctx, "`match` expression", &expr.ty, &synth, true, errors);
  Some(synth)
}

// ---------------------------------------------------------------------------
// Call, Proc, Method & Generic Instantiation Verification
// ---------------------------------------------------------------------------

fn check_node_annotation(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<CalcitTypeAnnotation>,
  synthesized: &Arc<CalcitTypeAnnotation>,
  allow_partial_never_join: bool,
  errors: &mut Vec<CoreLintError>,
) {
  if contains_dynamic_type(annotated) {
    return;
  }
  if contains_dynamic_type(synthesized) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "{site} synthesizes unsealed dynamic type `{}` despite static annotation `{}`",
        synthesized.to_brief_string(),
        annotated.to_brief_string()
      ),
    );
    return;
  }
  if matches!(annotated.as_ref(), CalcitTypeAnnotation::Never) && !matches!(synthesized.as_ref(), CalcitTypeAnnotation::Never) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{site} is annotated as `Never`, but bottom-up synthesis yields `{}`",
        synthesized.to_brief_string()
      ),
    );
    return;
  }

  if ctx.env.is_subtype(synthesized, annotated, ctx.ns) {
    return;
  }

  // `typed_ir` records the first arm's `Enum(Result, [T, Never])` on `If`/`Match` when a
  // later arm constructs `Enum(Result, [Never, E])`; allow `annotated <: synthesized` only
  // when `annotated` differs strictly by an unconstructed `Never` type argument.
  if allow_partial_never_join && has_never_type_arg(annotated) && ctx.env.is_subtype(annotated, synthesized, ctx.ns) {
    return;
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::TypeMismatch,
    format!(
      "{site} synthesizes `{}`, which disagrees with node annotation `{}`",
      synthesized.to_brief_string(),
      annotated.to_brief_string()
    ),
  );
}

fn check_recur_args(
  ctx: &FnVerifyCtx<'_, '_>,
  target_fn: &TypedFn,
  arg_tys: &[Option<Arc<CalcitTypeAnnotation>>],
  errors: &mut Vec<CoreLintError>,
) {
  let fixed = target_fn.params.len();
  match &target_fn.rest_param {
    None => {
      if arg_tys.len() != fixed {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`recur` expects {fixed} argument(s), got {}", arg_tys.len()),
        );
        return;
      }
      for (idx, (maybe_arg, param)) in arg_tys.iter().zip(target_fn.params.iter()).enumerate() {
        if let Some(arg_ty) = maybe_arg
          && !contains_dynamic_type(&param.ty)
          && !ctx.env.is_subtype(arg_ty, &param.ty, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` argument #{idx} synthesizes `{}`, expected parameter `{}` type `{}`",
              arg_ty.to_brief_string(),
              param.sym,
              param.ty.to_brief_string()
            ),
          );
        }
      }
    }
    Some(rest_param) => {
      if arg_tys.len() < fixed {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`recur` expects at least {fixed} argument(s), got {}", arg_tys.len()),
        );
        return;
      }
      for (idx, (maybe_arg, param)) in arg_tys[..fixed].iter().zip(target_fn.params.iter()).enumerate() {
        if let Some(arg_ty) = maybe_arg
          && !contains_dynamic_type(&param.ty)
          && !ctx.env.is_subtype(arg_ty, &param.ty, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` argument #{idx} synthesizes `{}`, expected parameter `{}` type `{}`",
              arg_ty.to_brief_string(),
              param.sym,
              param.ty.to_brief_string()
            ),
          );
        }
      }
      let rest_elem = match rest_param.ty.as_ref() {
        CalcitTypeAnnotation::List(inner) => inner.as_ref(),
        other => other,
      };
      if arg_tys.len() == fixed + 1
        && let Some(single_rest) = &arg_tys[fixed]
        && ctx.env.is_subtype(single_rest, &rest_param.ty, ctx.ns)
      {
        return;
      }
      for (offset, maybe_extra) in arg_tys[fixed..].iter().enumerate() {
        if let Some(extra_ty) = maybe_extra
          && !contains_dynamic_type(rest_elem)
          && !ctx.env.is_subtype(extra_ty, rest_elem, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` variadic argument #{} synthesizes `{}`, expected `{}`",
              fixed + offset,
              extra_ty.to_brief_string(),
              rest_elem.to_brief_string()
            ),
          );
        }
      }
    }
  }
}

fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  if let Some(def) = env.defs.get(&key) {
    return Some(match &def.kind {
      TypedDefKind::Function(f) => {
        if def.schema.resolve_to_fn().is_some() {
          def.schema.clone()
        } else {
          fn_type_from_typed_fn(f)
        }
      }
      TypedDefKind::GlobalRef { value_ty, .. } => Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default())),
      TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
      TypedDefKind::ImplDef(_) => def.schema.clone(),
      TypedDefKind::Const(expr) => {
        if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
          def.schema.clone()
        } else {
          expr.ty.clone()
        }
      }
    });
  }

  let full_name = format!("{ns}/{def_name}");
  if let Some(s) = CORE_STDLIB_INDEX.structs.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::StructDef(s.clone())));
  }
  if let Some(e) = CORE_STDLIB_INDEX.enums.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())));
  }
  if let Some(t) = CORE_STDLIB_INDEX.traits.get(&full_name) {
    return Some(Arc::new(CalcitTypeAnnotation::Trait(t.clone())));
  }
  if let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&key) {
    return Some(core_ty.clone());
  }
  if ns != CORE_NS
    && ns != "calcit.internal"
    && !env.modules_present.contains(ns)
    && let Some(ext_schema) = env.external_schemas.get(&key)
  {
    return Some(ext_schema.clone());
  }
  None
}

#[derive(Clone, Copy)]
struct CallLintArgs<'a> {
  raw_args: Option<&'a [TypedExpr]>,
  arg_tys: &'a [Arc<CalcitTypeAnnotation>],
  scope: &'a HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
}

fn verify_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_ns: &str,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  let key = (Arc::from(callee_ns), Arc::from(callee_def));
  if let Some(def) = ctx.env.defs.get(&key) {
    let fn_ty = match &def.kind {
      TypedDefKind::Function(f) => {
        if def.schema.resolve_to_fn().is_some() {
          def.schema.clone()
        } else {
          fn_type_from_typed_fn(f)
        }
      }
      TypedDefKind::Const(c) => c.ty.clone(),
      _ => {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} targets non-callable definition `{callee_ns}/{callee_def}`"),
        );
        return None;
      }
    };
    let Some(fn_sig) = fn_ty.resolve_to_fn() else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} callee `{callee_ns}/{callee_def}` does not have a `Fn` schema (`{}`)",
          fn_ty.to_brief_string()
        ),
      );
      return None;
    };
    let mut sub_ctx = FnVerifyCtx {
      env: ctx.env,
      ns: callee_ns,
      owner: ctx.owner,
      recur_target: ctx.recur_target,
      type_var_bounds: ctx.type_var_bounds.clone(),
    };
    // Evaluate caller compatibility in caller's namespace, resolving callee TypeRefs in `callee_ns` if needed.
    sub_ctx.ns = ctx.ns;
    return check_fn_signature_call(&sub_ctx, &fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
  }

  if callee_ns == CORE_NS {
    match callee_def {
      "println" | "echo" | "eprintln" => {
        return Some(Arc::new(CalcitTypeAnnotation::Unit));
      }
      "&call-spread" | "apply" => {
        return verify_call_spread_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&try-catch" | "&try-catch-async" => {
        return verify_try_catch_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&method-spread" | "&apply-proc" => {
        return verify_spread_intrinsic_direct_call(
          ctx,
          callee_def,
          CallLintArgs { raw_args, arg_tys, scope },
          expected_ret_hint,
          label,
          errors,
        );
      }
      "parse-cirru-edn-as" | "try-parse-cirru-edn-as" | "decode-map-as" | "try-decode-map-as" | "encode-map-as" => {
        return verify_data_shape_direct_call(ctx, callee_def, arg_tys, expected_ret_hint, label, errors);
      }
      "contains-field?" => {
        if arg_tys.len() != 2 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 2 arguments, got {}", arg_tys.len()),
          );
          return None;
        }
        if !is_any_struct_type(&arg_tys[0]) && ctx.env.resolve_struct(&arg_tys[0], ctx.ns).is_none() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-field?` expects struct receiver, got `{}`", arg_tys[0].to_brief_string()),
          );
        }
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-field?` expects `Tag` field key, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "contains-index?" => {
        if arg_tys.len() != 2 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 2 arguments, got {}", arg_tys.len()),
          );
          return None;
        }
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Number, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`contains-index?` expects `Number` index, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "update" if arg_tys.len() == 3 && (is_any_enum_type(&arg_tys[0]) || ctx.env.resolve_enum(&arg_tys[0], ctx.ns).is_some()) => {
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Number, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` on enum expects `Number` index, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        let Some(cb_sig) = arg_tys[2].resolve_to_fn() else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        if cb_sig.arg_types.len() != 1 || cb_sig.rest_type.is_some() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("`update` callback expects 1 parameter, got {}", cb_sig.arg_types.len()),
          );
          return None;
        }
        let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
        if let Some((enum_def, type_args)) = ctx.env.resolve_enum(&arg_tys[0], ctx.ns)
          && let Some(slot_ty) = resolve_enum_homogeneous_slot_type(ctx, &enum_def, &type_args, lit_idx)
        {
          if !ctx.env.is_subtype(&slot_ty, &cb_sig.arg_types[0], ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` enum slot `{}` is incompatible with callback parameter `{}`",
                slot_ty.to_brief_string(),
                cb_sig.arg_types[0].to_brief_string()
              ),
            );
          }
          if !ctx.env.is_subtype(&cb_sig.return_type, &slot_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` callback return `{}` is incompatible with enum slot `{}`",
                cb_sig.return_type.to_brief_string(),
                slot_ty.to_brief_string()
              ),
            );
          }
        }
        return Some(arg_tys[0].clone());
      }
      _ => {}
    }
  }

  if (callee_ns == CORE_NS || callee_ns == "calcit.internal")
    && let Ok(proc) = CalcitProc::from_str(callee_def)
    && proc.has_type_signature()
  {
    return verify_proc_call(ctx, proc, call_args, expected_ret_hint, label, errors);
  }

  let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&key) else {
    if callee_ns != CORE_NS
      && callee_ns != "calcit.internal"
      && !ctx.env.modules_present.contains(callee_ns)
      && let Some(ext_schema) = ctx.env.external_schemas.get(&key)
      && let Some(ext_fn_sig) = ext_schema.resolve_to_fn()
      && !contains_dynamic_type(ext_schema)
    {
      return check_fn_signature_call(ctx, &ext_fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
    }
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::UnresolvedGlobal,
      format!("unresolved direct call target `{callee_ns}/{callee_def}`"),
    );
    return None;
  };
  let Some(fn_sig) = core_schema.resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} stdlib entry `{callee_ns}/{callee_def}` is not a callable function (`{}`)",
        core_schema.to_brief_string()
      ),
    );
    return None;
  };

  check_fn_signature_call(ctx, &fn_sig, None, true, arg_tys, expected_ret_hint, label, errors)
}

fn verify_try_catch_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() != 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects body thunk and handler (2 args), got {}", arg_tys.len()),
    );
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  let Some(thunk_sig) = arg_tys[0].resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} body thunk must have `Fn` type, got `{}`", arg_tys[0].to_brief_string()),
    );
    return None;
  };
  if !thunk_sig.arg_types.is_empty() {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} body thunk must take 0 arguments, got {}", thunk_sig.arg_types.len()),
    );
    return None;
  }
  let Some(handler_sig) = arg_tys[1].resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} handler must have `Fn` type, got `{}`", arg_tys[1].to_brief_string()),
    );
    return None;
  };
  if handler_sig.rest_type.is_none() && handler_sig.arg_types.len() != 1 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} handler must accept 1 error string argument"),
    );
    return None;
  }
  if let Some(first_param) = handler_sig.arg_types.first().or(handler_sig.rest_type.as_ref())
    && !ctx.env.is_subtype(&CalcitTypeAnnotation::String, first_param, ctx.ns)
  {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} handler parameter must accept `String`, got `{}`",
        first_param.to_brief_string()
      ),
    );
  }
  let body_ret = &thunk_sig.return_type;
  let handler_ret = &handler_sig.return_type;
  if let Some(joined) = ctx.env.join_types(body_ret, handler_ret, ctx.ns)
    && !contains_dynamic_type(&joined)
  {
    return Some(joined);
  }
  if !contains_dynamic_type(body_ret)
    && !contains_dynamic_type(handler_ret)
    && ctx.env.is_subtype(body_ret, expected_ret_hint, ctx.ns)
    && ctx.env.is_subtype(handler_ret, expected_ret_hint, ctx.ns)
  {
    return Some(expected_ret_hint.clone());
  }
  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::TypeMismatch,
    format!(
      "incompatible `try` body (`{}`) and handler (`{}`) return types",
      body_ret.to_brief_string(),
      handler_ret.to_brief_string()
    ),
  );
  None
}

fn verify_call_spread_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() < 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects callee and spread list (at least 2 args), got {}", arg_tys.len()),
    );
    return None;
  }
  let callee_ty = &arg_tys[0];
  let Some(fn_sig) = callee_ty.resolve_to_fn() else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} target must have a closed `Fn` type, got `{}`", callee_ty.to_brief_string()),
    );
    return None;
  };
  let fixed_args = &arg_tys[1..arg_tys.len() - 1];
  let spread_ty = &arg_tys[arg_tys.len() - 1];
  let expanded_spread = CalcitTypeAnnotation::expand_schema_alias(spread_ty);
  match expanded_spread.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => {
      let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
      all_args.extend(fixed_args.iter().cloned());
      all_args.extend(slots.iter().cloned());
      check_fn_signature_call(ctx, &fn_sig, None, false, &all_args, expected_ret_hint, label, errors)
    }
    CalcitTypeAnnotation::List(spread_elem) => {
      if !fn_sig.cases.is_empty() {
        let can_fit_fixed = fn_sig
          .cases
          .iter()
          .any(|c| c.rest_type.is_some() || fixed_args.len() <= c.arg_types.len());
        if !can_fit_fixed {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!(
              "{label} passes {} fixed argument(s), exceeding all {} overload case(s)",
              fixed_args.len(),
              fn_sig.cases.len()
            ),
          );
          return None;
        }
        let mut all_args = fixed_args.to_vec();
        if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          all_args.push(spread_elem.clone());
        }
        return check_fn_signature_call(ctx, &fn_sig, None, false, &all_args, expected_ret_hint, label, errors);
      }
      if fn_sig.rest_type.is_none() && fixed_args.len() > fn_sig.arg_types.len() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "{label} passes {} fixed argument(s) to function expecting at most {}",
            fixed_args.len(),
            fn_sig.arg_types.len()
          ),
        );
        return None;
      }
      let generics: &[Arc<str>] = fn_sig.generics.as_slice();
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, actual_arg) in fixed_args.iter().enumerate() {
        let expected_tmpl = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref());
        if let Some(tmpl) = expected_tmpl {
          let _ = bind_generic_vars(ctx.env, tmpl, actual_arg, generics, &mut bindings, ctx.ns);
        }
      }
      for rem_tmpl in fn_sig.arg_types.iter().skip(fixed_args.len()) {
        let _ = bind_generic_vars(ctx.env, rem_tmpl, spread_elem, generics, &mut bindings, ctx.ns);
      }
      if let Some(rest_tmpl) = &fn_sig.rest_type {
        let _ = bind_generic_vars(ctx.env, rest_tmpl, spread_elem, generics, &mut bindings, ctx.ns);
      }
      if !generics.is_empty() && !contains_dynamic_type(expected_ret_hint) {
        let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, expected_ret_hint, generics, &mut bindings, ctx.ns);
      }
      for (idx, actual_arg) in fixed_args.iter().enumerate() {
        if let Some(tmpl) = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref()) {
          let expected_ty = if bindings.is_empty() {
            tmpl.clone()
          } else {
            tmpl.substitute_type_vars(&bindings)
          };
          if !ctx.env.is_subtype(actual_arg, &expected_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} fixed argument #{idx} synthesizes `{}`, expected `{}`",
                actual_arg.to_brief_string(),
                expected_ty.to_brief_string()
              ),
            );
          }
        }
      }
      if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
        for (idx, rem_tmpl) in fn_sig.arg_types.iter().enumerate().skip(fixed_args.len()) {
          let expected_ty = if bindings.is_empty() {
            rem_tmpl.clone()
          } else {
            rem_tmpl.substitute_type_vars(&bindings)
          };
          if !ctx.env.is_subtype(spread_elem, &expected_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} spread element `{}` is incompatible with parameter #{idx} `{}`",
                spread_elem.to_brief_string(),
                expected_ty.to_brief_string()
              ),
            );
          }
        }
        if let Some(rest_tmpl) = &fn_sig.rest_type {
          let expected_rest = if bindings.is_empty() {
            rest_tmpl.clone()
          } else {
            rest_tmpl.substitute_type_vars(&bindings)
          };
          if !ctx.env.is_subtype(spread_elem, &expected_rest, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} spread element `{}` is incompatible with rest parameter `{}`",
                spread_elem.to_brief_string(),
                expected_rest.to_brief_string()
              ),
            );
          }
        }
      }
      check_where_bounds(ctx, &fn_sig.where_bounds, &bindings, label, errors);
      Some(if bindings.is_empty() {
        fn_sig.return_type.clone()
      } else {
        fn_sig.return_type.substitute_type_vars(&bindings)
      })
    }
    _ => {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
          spread_ty.to_brief_string()
        ),
      );
      None
    }
  }
}

fn verify_spread_intrinsic_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if arg_tys.len() < 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects target name and spread tail (at least 2 args), got {}",
        arg_tys.len()
      ),
    );
    return None;
  }
  if !ctx.env.is_subtype(&arg_tys[0], &CalcitTypeAnnotation::String, ctx.ns) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} target name must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      ),
    );
    return None;
  }
  let fixed_args = &arg_tys[1..arg_tys.len() - 1];
  let spread_ty = &arg_tys[arg_tys.len() - 1];
  let expanded_spread = CalcitTypeAnnotation::expand_schema_alias(spread_ty);
  if !matches!(
    expanded_spread.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
  ) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} spread tail must be `List<T>` or `Tuple`, got `{}`",
        spread_ty.to_brief_string()
      ),
    );
    return None;
  }
  if contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "{label} return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }

  let literal_target = raw_args.and_then(|a| a.first()).and_then(|e| match &e.kind {
    TypedExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
    _ => None,
  });

  if callee_def == "&method-spread" {
    let Some(method_name) = literal_target else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("{label} target must be a string literal method name"),
      );
      return None;
    };
    if fixed_args.is_empty() && matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Tuple(slots) if slots.is_empty()) {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::ArityMismatch,
        format!("{label} requires a receiver argument"),
      );
      return None;
    }
    match expanded_spread.as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
        all_args.extend(fixed_args.iter().cloned());
        all_args.extend(slots.iter().cloned());
        if all_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if let Some((recv, m_args)) = all_args.split_first() {
          let synth_ret = verify_method_call(ctx, recv, method_name, m_args, expected_ret_hint, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        }
      }
      CalcitTypeAnnotation::List(spread_elem) => {
        if fixed_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if let Some((recv, prefix_m_args)) = fixed_args.split_first() {
          if contains_dynamic_type(recv) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::DynamicLeakage,
              format!("{label} receiver `{}` contains `Dynamic`", recv.to_brief_string()),
            );
            return None;
          }
          let mut m_args = prefix_m_args.to_vec();
          if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
            m_args.push(spread_elem.clone());
          }
          let synth_ret = verify_method_call(ctx, recv, method_name, &m_args, expected_ret_hint, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        } else if matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} requires a receiver argument"),
          );
          return None;
        }
      }
      _ => {}
    }
    return Some(expected_ret_hint.clone());
  }

  let Some(proc_name) = literal_target else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} target must be a string literal proc name"),
    );
    return None;
  };
  {
    let Ok(proc) = proc_name.parse::<CalcitProc>() else {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&apply-proc` targets unknown proc `{proc_name}`"),
      );
      return None;
    };
    if fixed_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    match expanded_spread.as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut all_args = Vec::with_capacity(fixed_args.len() + slots.len());
        all_args.extend(fixed_args.iter().cloned());
        all_args.extend(slots.iter().cloned());
        if all_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        if proc == CalcitProc::List
          && matches!(
            CalcitTypeAnnotation::expand_schema_alias(expected_ret_hint).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          )
        {
          let synth_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(all_args)));
          if !ctx.env.is_subtype(&synth_tuple, expected_ret_hint, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_tuple.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(synth_tuple);
        }
        let unpacked_raw: Option<Vec<TypedExpr>> = raw_args.and_then(|ra| {
          let tail_expr = ra.last()?;
          let TypedExprKind::TupleLiteral { elements } = &tail_expr.kind else {
            return None;
          };
          if elements.len() != slots.len() || ra.len() < 2 {
            return None;
          }
          let mut out = Vec::with_capacity(ra.len() - 2 + elements.len());
          out.extend(ra[1..ra.len() - 1].iter().cloned());
          out.extend(elements.iter().cloned());
          Some(out)
        });
        let synth_ret = verify_proc_call(
          ctx,
          proc,
          CallLintArgs {
            raw_args: unpacked_raw.as_deref(),
            arg_tys: &all_args,
            scope,
          },
          expected_ret_hint,
          label,
          errors,
        )?;
        if !contains_dynamic_type(&synth_ret)
          && !synth_ret.contains_type_var()
          && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} synthesizes `{}`, expected `{}`",
              synth_ret.to_brief_string(),
              expected_ret_hint.to_brief_string()
            ),
          );
          return None;
        }
        return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
          expected_ret_hint.clone()
        } else {
          synth_ret
        });
      }
      CalcitTypeAnnotation::List(spread_elem) => {
        if let Some(arity) = proc.arity()
          && let Some(max) = arity.max
          && fixed_args.len() > max
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!(
              "{label} passes {} fixed argument(s) to `{proc_name}` expecting at most {max}",
              fixed_args.len()
            ),
          );
          return None;
        }
        let mut candidate_args = fixed_args.to_vec();
        if !matches!(spread_elem.as_ref(), CalcitTypeAnnotation::Never) {
          candidate_args.push(spread_elem.clone());
        }
        match proc {
          CalcitProc::List => {
            let elem = join_homogeneous_elements(ctx, label, &candidate_args, errors)?;
            let synth_list = Arc::new(CalcitTypeAnnotation::List(elem));
            if !ctx.env.is_subtype(&synth_list, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  synth_list.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(synth_list);
          }
          CalcitProc::Set => {
            let elem = join_homogeneous_elements(ctx, label, &candidate_args, errors)?;
            let synth_set = Arc::new(CalcitTypeAnnotation::Set(elem));
            if !ctx.env.is_subtype(&synth_set, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  synth_set.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(synth_set);
          }
          _ => {}
        }
        let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
        if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&core_key)
          && core_schema.resolve_to_fn().is_some()
          && !contains_dynamic_type(core_schema)
        {
          let mut spread_call_args = Vec::with_capacity(2 + fixed_args.len());
          spread_call_args.push(core_schema.clone());
          spread_call_args.extend(fixed_args.iter().cloned());
          spread_call_args.push(spread_ty.clone());
          let synth_ret = verify_call_spread_direct_call(ctx, &spread_call_args, expected_ret_hint, label, errors)?;
          if !contains_dynamic_type(&synth_ret)
            && !synth_ret.contains_type_var()
            && !ctx.env.is_subtype(&synth_ret, expected_ret_hint, ctx.ns)
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "{label} synthesizes `{}`, expected `{}`",
                synth_ret.to_brief_string(),
                expected_ret_hint.to_brief_string()
              ),
            );
            return None;
          }
          return Some(if contains_dynamic_type(&synth_ret) || synth_ret.contains_type_var() {
            expected_ret_hint.clone()
          } else {
            synth_ret
          });
        }
        if let Some(proc_sig) = proc.get_type_signature() {
          for (idx, actual_arg) in candidate_args.iter().enumerate() {
            let expected_arg = proc_sig.arg_types.get(idx).or_else(|| {
              proc_sig
                .arg_types
                .last()
                .filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Variadic(_)))
            });
            if let Some(expected_arg) = expected_arg {
              let target = match expected_arg.as_ref() {
                CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
                other => other,
              };
              if !contains_dynamic_type(target) && !target.contains_type_var() && !ctx.env.is_subtype(actual_arg, target, ctx.ns) {
                push_err(
                  errors,
                  ctx.owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "{label} argument #{idx} synthesizes `{}`, expected `{}`",
                    actual_arg.to_brief_string(),
                    target.to_brief_string()
                  ),
                );
              }
            }
          }
          if !contains_dynamic_type(&proc_sig.return_type) && !proc_sig.return_type.contains_type_var() {
            if !ctx.env.is_subtype(&proc_sig.return_type, expected_ret_hint, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "{label} synthesizes `{}`, expected `{}`",
                  proc_sig.return_type.to_brief_string(),
                  expected_ret_hint.to_brief_string()
                ),
              );
              return None;
            }
            return Some(proc_sig.return_type.clone());
          }
        }
      }
      _ => {}
    }
  }

  Some(expected_ret_hint.clone())
}

fn verify_data_shape_direct_call(
  ctx: &FnVerifyCtx<'_, '_>,
  callee_def: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if arg_tys.len() != 2 {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!("{label} expects 2 arguments (input and shape descriptor), got {}", arg_tys.len()),
    );
    return None;
  }
  if matches!(callee_def, "parse-cirru-edn-as" | "try-parse-cirru-edn-as")
    && !ctx.env.is_subtype(&arg_tys[0], &CalcitTypeAnnotation::String, ctx.ns)
  {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "`{callee_def}` input must synthesize `String`, got `{}`",
        arg_tys[0].to_brief_string()
      ),
    );
  }
  if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::String, ctx.ns) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "`{callee_def}` shape descriptor must synthesize `String`, got `{}`",
        arg_tys[1].to_brief_string()
      ),
    );
  }
  if contains_dynamic_type(expected_ret_hint) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::DynamicLeakage,
      format!(
        "`{callee_def}` return type `{}` contains unsealed `Dynamic`",
        expected_ret_hint.to_brief_string()
      ),
    );
    return None;
  }
  Some(expected_ret_hint.clone())
}

fn verify_proc_call(
  ctx: &FnVerifyCtx<'_, '_>,
  proc: CalcitProc,
  call_args: CallLintArgs<'_>,
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CallLintArgs { raw_args, arg_tys, scope } = call_args;
  if let Some(arity) = proc.arity()
    && (arg_tys.len() < arity.min || arity.max.is_some_and(|max| arg_tys.len() > max))
  {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects {}..{} argument(s), got {}",
        arity.min,
        arity.max.map_or_else(|| "*".to_owned(), |m| m.to_string()),
        arg_tys.len()
      ),
    );
    return None;
  }

  // Handle collection/ref/equality procs with exact structural rules matching `typed_ir`.
  match proc {
    CalcitProc::List => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(CalcitTypeAnnotation::List(elem)));
    }
    CalcitProc::Set => {
      let elem = join_homogeneous_elements(ctx, label, arg_tys, errors)?;
      return Some(Arc::new(CalcitTypeAnnotation::Set(elem)));
    }
    CalcitProc::AtomDeref => {
      let first = arg_tys.first()?;
      match first.as_ref() {
        CalcitTypeAnnotation::Ref(inner, _) => return Some(inner.clone()),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`deref` (`@`) expects `Ref<T>`, got `{}`", first.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::Ref => {
      let first = arg_tys.first()?;
      return Some(Arc::new(CalcitTypeAnnotation::Ref(first.clone(), Default::default())));
    }
    CalcitProc::NativeListNth => {
      let list_arg = arg_tys.first()?;
      let idx_arg = arg_tys.get(1)?;
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&list:nth` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      match list_arg.as_ref() {
        CalcitTypeAnnotation::List(elem) => return Some(elem.clone()),
        CalcitTypeAnnotation::Tuple(items) => {
          if let Some(TypedExprKind::Literal(TypedLiteral::Number(n))) = raw_args.and_then(|a| a.get(1)).map(|e| &e.kind) {
            if *n >= 0.0 && n.fract() == 0.0 {
              if let Some(slot) = items.get(*n as usize) {
                return Some(slot.clone());
              }
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!("`&list:nth` tuple index {n} out of bounds for tuple of length {}", items.len()),
              );
              return None;
            }
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!("`&list:nth` tuple index `{n}` must be a non-negative integer"),
            );
            return None;
          }
          return join_homogeneous_elements(ctx, label, items, errors);
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&list:nth` expects `List<T>`, got `{}`", list_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeListFirst | CalcitProc::NativeListLast => {
      let list_arg = arg_tys.first()?;
      match list_arg.as_ref() {
        CalcitTypeAnnotation::List(elem) => return Some(core_option_type(elem.clone())),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("{label} expects `List<T>`, got `{}`", list_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapGet => {
      let map_arg = arg_tys.first()?;
      let key_arg = arg_tys.get(1)?;
      match map_arg.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          if !ctx.env.is_subtype(key_arg, k_ty, ctx.ns) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&map:get` key synthesizes `{}`, expected map key type `{}`",
                key_arg.to_brief_string(),
                k_ty.to_brief_string()
              ),
            );
          }
          return Some(core_option_type(v_ty.clone()));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:get` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapAssoc => {
      let map_arg = arg_tys.first()?;
      let rest = &arg_tys[1..];
      if !rest.len().is_multiple_of(2) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&map:assoc` expects key/value pairs after map, got {} extra arg(s)", rest.len()),
        );
        return None;
      }
      match map_arg.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          let mut cur_k = k_ty.clone();
          let mut cur_v = v_ty.clone();
          for pair in rest.as_chunks::<2>().0 {
            cur_k = match ctx.env.join_types(&cur_k, &pair[0], ctx.ns) {
              Some(joined) if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) || ctx.env.is_subtype(&pair[0], k_ty, ctx.ns) => {
                joined
              }
              _ => {
                push_err(
                  errors,
                  ctx.owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "`&map:assoc` key `{}` is incompatible with map key `{}`",
                    pair[0].to_brief_string(),
                    k_ty.to_brief_string()
                  ),
                );
                cur_k
              }
            };
            cur_v = match ctx.env.join_types(&cur_v, &pair[1], ctx.ns) {
              Some(joined) if matches!(v_ty.as_ref(), CalcitTypeAnnotation::Never) || ctx.env.is_subtype(&pair[1], v_ty, ctx.ns) => {
                joined
              }
              _ => {
                push_err(
                  errors,
                  ctx.owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "`&map:assoc` value `{}` is incompatible with map value `{}`",
                    pair[1].to_brief_string(),
                    v_ty.to_brief_string()
                  ),
                );
                cur_v
              }
            };
          }
          return Some(Arc::new(CalcitTypeAnnotation::Map(cur_k, cur_v)));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:assoc` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeMapDissoc => {
      let map_arg = arg_tys.first()?;
      match map_arg.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, _) => {
          for key_arg in &arg_tys[1..] {
            if !ctx.env.is_subtype(key_arg, k_ty, ctx.ns) {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "`&map:dissoc` key `{}` is incompatible with map key `{}`",
                  key_arg.to_brief_string(),
                  k_ty.to_brief_string()
                ),
              );
            }
          }
          return Some(map_arg.clone());
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&map:dissoc` expects `Map<K, V>`, got `{}`", map_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeListCount => {
      let coll_arg = arg_tys.first()?;
      let expanded = CalcitTypeAnnotation::expand_schema_alias(coll_arg);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => {
          return Some(Arc::new(CalcitTypeAnnotation::Number));
        }
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&list:count` expects `List<T>` or `Tuple`, got `{}`", coll_arg.to_brief_string()),
          );
          return None;
        }
      }
    }
    CalcitProc::NativeBufListToList => {
      let buf_arg = arg_tys.first()?;
      if !ctx.env.is_subtype(buf_arg, &CalcitTypeAnnotation::BufList, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&buf-list:to-list` expects `BufList`, got `{}`", buf_arg.to_brief_string()),
        );
        return None;
      }
      if let Some(TypedExprKind::Local { sym, idx }) = raw_args.and_then(|a| a.first()).map(|e| &e.kind)
        && let Some(elem_ty) = scope.get(&(Arc::from(format!("#buflist:{sym}")), *idx))
      {
        return Some(Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())));
      }
    }
    CalcitProc::NativeStructCount => {
      let s_arg = arg_tys.first()?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:count` expects struct, got `{}`", s_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Number));
    }
    CalcitProc::NativeStructGetName => {
      let s_arg = arg_tys.first()?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:get-name` expects struct, got `{}`", s_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeStructFieldTag => {
      let s_arg = arg_tys.first()?;
      let idx_arg = arg_tys.get(1)?;
      if !is_any_struct_type(s_arg) && ctx.env.resolve_struct(s_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:field-tag` expects struct, got `{}`", s_arg.to_brief_string()),
        );
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:field-tag` expects `Number` index, got `{}`", idx_arg.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeStructMatches => {
      let a = arg_tys.first()?;
      let b = arg_tys.get(1)?;
      if (!is_any_struct_type(a) && ctx.env.resolve_struct(a, ctx.ns).is_none())
        || (!is_any_struct_type(b) && ctx.env.resolve_struct(b, ctx.ns).is_none())
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "`&struct:matches?` expects struct operands, got `{}` and `{}`",
            a.to_brief_string(),
            b.to_brief_string()
          ),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeStructContains => {
      let a = arg_tys.first()?;
      if !is_any_struct_type(a) && ctx.env.resolve_struct(a, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&struct:contains?` expects struct receiver, got `{}`", a.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeStructDefinition => {
      let a = arg_tys.first()?;
      if let Some((struct_def, _)) = ctx.env.resolve_struct(a, ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&struct:definition` expects nominal struct, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeStructToMap => {
      let a = arg_tys.first()?;
      if let Some((struct_def, type_args)) = ctx.env.resolve_struct(a, ctx.ns) {
        let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();
        let field_tys: Vec<Arc<CalcitTypeAnnotation>> = struct_def
          .field_types
          .iter()
          .map(|ft| {
            if bindings.is_empty() {
              ft.clone()
            } else {
              ft.substitute_type_vars(&bindings)
            }
          })
          .collect();
        let val_ty = join_homogeneous_elements(ctx, label, &field_tys, errors)?;
        return Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&struct:to-map` expects nominal struct, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeEnumCount => {
      let e_arg = arg_tys.first()?;
      if !is_any_enum_type(e_arg) && ctx.env.resolve_enum(e_arg, ctx.ns).is_some().eq(&false) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:count` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::Number));
    }
    CalcitProc::NativeEnumAssoc => {
      if arg_tys.len() != 3 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&enum:assoc` expects 3 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      let e_arg = &arg_tys[0];
      let idx_arg = &arg_tys[1];
      let val_arg = &arg_tys[2];
      if !is_any_enum_type(e_arg) && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:assoc` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:assoc` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
      if lit_idx == Some(0) {
        if !ctx.env.is_subtype(val_arg, &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`&enum:assoc` at index 0 expects `Tag`, got `{}`", val_arg.to_brief_string()),
          );
        }
      } else if let Some((enum_def, type_args)) = ctx.env.resolve_enum(e_arg, ctx.ns) {
        let subst = build_enum_type_var_subst(&enum_def, &type_args);
        if let Some(k) = lit_idx {
          let slot = k - 1;
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if slot_tys.is_empty() {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidEnumOp,
              format!("`&enum:assoc` index {k} is out of range for enum `{}`", enum_def.name()),
            );
            return None;
          }
          if !slot_tys.iter().all(|st| ctx.env.is_subtype(val_arg, st, ctx.ns)) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&enum:assoc` payload `{}` is incompatible with slot #{slot} of `{}`",
                val_arg.to_brief_string(),
                enum_def.name()
              ),
            );
          }
        } else {
          let all_slots: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .flat_map(|v| v.payload_types().iter().map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if !all_slots.is_empty()
            && !ctx.env.is_subtype(val_arg, &CalcitTypeAnnotation::Tag, ctx.ns)
            && !all_slots.iter().all(|st| ctx.env.is_subtype(val_arg, st, ctx.ns))
          {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`&enum:assoc` payload `{}` is incompatible with variant payload slots of `{}`",
                val_arg.to_brief_string(),
                enum_def.name()
              ),
            );
          }
        }
      }
      return Some(e_arg.clone());
    }
    CalcitProc::NativeEnumNth => {
      if arg_tys.len() != 2 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`&enum:nth` expects 2 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      let e_arg = &arg_tys[0];
      let idx_arg = &arg_tys[1];
      if !is_any_enum_type(e_arg) && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:nth` expects enum, got `{}`", e_arg.to_brief_string()),
        );
        return None;
      }
      if !ctx.env.is_subtype(idx_arg, &CalcitTypeAnnotation::Number, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`&enum:nth` index must be `Number`, got `{}`", idx_arg.to_brief_string()),
        );
      }
      let lit_idx = raw_args.and_then(|a| a.get(1)).and_then(extract_non_negative_int_literal);
      if lit_idx == Some(0) {
        return Some(Arc::new(CalcitTypeAnnotation::Tag));
      }
      if let Some((enum_def, type_args)) = ctx.env.resolve_enum(e_arg, ctx.ns) {
        let subst = build_enum_type_var_subst(&enum_def, &type_args);
        if let Some(k) = lit_idx {
          let slot = k - 1;
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def
            .variants()
            .iter()
            .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
            .collect();
          if slot_tys.is_empty() {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidEnumOp,
              format!("`&enum:nth` index {k} is out of range for enum `{}`", enum_def.name()),
            );
            return None;
          }
          return join_homogeneous_elements(ctx, label, &slot_tys, errors);
        }
        if enum_def.variants().len() == 1 && !enum_def.variants()[0].payload_types().is_empty() {
          let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = enum_def.variants()[0]
            .payload_types()
            .iter()
            .map(|pt| substitute_enum_slot_ty(pt, &subst))
            .collect();
          return join_homogeneous_elements(ctx, label, &slot_tys, errors);
        }
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::InvalidEnumOp,
        format!(
          "`&enum:nth` on `{}` cannot statically synthesize a closed slot type without `match`",
          e_arg.to_brief_string()
        ),
      );
      return None;
    }
    CalcitProc::TypeOf => {
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeEquals | CalcitProc::Identical => {
      if let (Some(a), Some(b)) = (arg_tys.first(), arg_tys.get(1)) {
        let both_structs = (is_any_struct_type(a) || ctx.env.resolve_struct(a, ctx.ns).is_some())
          && (is_any_struct_type(b) || ctx.env.resolve_struct(b, ctx.ns).is_some());
        let both_enums = (is_any_enum_type(a) || ctx.env.resolve_enum(a, ctx.ns).is_some())
          && (is_any_enum_type(b) || ctx.env.resolve_enum(b, ctx.ns).is_some());
        if !both_structs && !both_enums && ctx.env.join_types(a, b, ctx.ns).is_none() {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} cannot compare incompatible types `{}` and `{}`",
              a.to_brief_string(),
              b.to_brief_string()
            ),
          );
        }
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    _ => {}
  }

  let core_key = (Arc::from(CORE_NS), Arc::from(proc.as_ref()));
  if let Some(core_schema) = CORE_STDLIB_INDEX.schemas.get(&core_key)
    && let Some(fn_sig) = core_schema.resolve_to_fn()
  {
    return check_fn_signature_call(ctx, &fn_sig, proc.arity(), true, arg_tys, expected_ret_hint, label, errors);
  }

  if let Some(proc_sig) = proc.get_type_signature() {
    for (idx, (actual_arg, expected_arg)) in arg_tys.iter().zip(proc_sig.arg_types.iter()).enumerate() {
      let target = match expected_arg.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
        other => other,
      };
      if !contains_dynamic_type(target) && !target.contains_type_var() && !ctx.env.is_subtype(actual_arg, target, ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #{idx} synthesizes `{}`, expected `{}`",
            actual_arg.to_brief_string(),
            target.to_brief_string()
          ),
        );
      }
    }
    return Some(proc_sig.return_type.clone());
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::UnresolvedGlobal,
    format!("{label} has no static signature available in Typed Core"),
  );
  None
}

fn verify_method_call(
  ctx: &FnVerifyCtx<'_, '_>,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let clean_method = method.trim_start_matches('.').trim_start_matches(':');
  let label = format!("method call `.{clean_method}`");

  // 1. Trait object / trait value / bounded type variable dispatch.
  let candidate_traits: Vec<Arc<CalcitTrait>> = match recv_ty.as_ref() {
    CalcitTypeAnnotation::DynTrait(t) | CalcitTypeAnnotation::Trait(t) => vec![t.clone()],
    CalcitTypeAnnotation::TraitSet(ts) => ts.as_ref().clone(),
    CalcitTypeAnnotation::TypeVar(var_name) => {
      let canon = canonical_type_var_name(var_name);
      ctx
        .type_var_bounds
        .get(canon)
        .or_else(|| ctx.type_var_bounds.get(var_name))
        .cloned()
        .unwrap_or_default()
    }
    _ => vec![],
  };

  for t in &candidate_traits {
    if let Some(method_ty) = lookup_trait_method_type(t, clean_method)
      && let Some(method_sig) = method_ty.resolve_to_fn()
    {
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
      let mut self_sub = HashMap::new();
      self_sub.insert(Arc::from("Self"), recv_ty.clone());
      let specialized = CalcitTypeAnnotation::Fn(method_sig).substitute_type_vars(&self_sub);
      let mut specialized_sig = specialized.resolve_to_fn()?.as_ref().clone();
      if !specialized_sig.arg_types.is_empty() {
        specialized_sig.arg_types[0] = recv_ty.clone();
      }
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, &label, errors);
    }
  }

  // 2. Tag-access shorthand (`m.:key`) on `Map<Tag, V>` returns `V | nil`.
  if arg_tys.is_empty()
    && let CalcitTypeAnnotation::Map(k_ty, v_ty) = recv_ty.as_ref()
    && ctx.env.is_subtype(&CalcitTypeAnnotation::Tag, k_ty, ctx.ns)
    && !CORE_STDLIB_INDEX
      .method_targets
      .contains_key(&("&core-map-methods".to_owned(), clean_method.to_owned()))
  {
    return Some(match v_ty.as_ref() {
      CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Dynamic => v_ty.clone(),
      _ => Arc::new(CalcitTypeAnnotation::Nullable(
        v_ty.clone(),
        crate::calcit::NullableOrigin::Inferred,
      )),
    });
  }

  // 3. Nominal `Struct` / `Enum` attached impls and program `ImplDef`s.
  if let Some((struct_def, _)) = ctx.env.resolve_struct(recv_ty, ctx.ns)
    && let Some(ret) = try_resolve_nominal_impl_method(
      ctx,
      &struct_def.impls,
      Some(&struct_def),
      None,
      recv_ty,
      clean_method,
      arg_tys,
      expected_ret_hint,
      &label,
      errors,
    )
  {
    return Some(ret);
  }
  if let Some((enum_def, _)) = ctx.env.resolve_enum(recv_ty, ctx.ns) {
    if let Some(ret) = try_resolve_nominal_impl_method(
      ctx,
      enum_def.impls(),
      None,
      Some(&enum_def),
      recv_ty,
      clean_method,
      arg_tys,
      expected_ret_hint,
      &label,
      errors,
    ) {
      return Some(ret);
    }
    // Built-in `Option` / `Result` convenience methods in `calcit.core` (`&core-option-methods` / `&core-result-methods`).
    if let Some(def_ref) = enum_def.definition_ref().map(AsRef::as_ref) {
      let core_enum_methods = match def_ref {
        "calcit.core/Option" => Some("&core-option-methods"),
        "calcit.core/Result" => Some("&core-result-methods"),
        _ => None,
      };
      if let Some(methods_sym) = core_enum_methods
        && let Some((target_ns, target_def)) = CORE_STDLIB_INDEX
          .method_targets
          .get(&(methods_sym.to_owned(), clean_method.to_owned()))
      {
        let mut full_args = Vec::with_capacity(1 + arg_tys.len());
        full_args.push(recv_ty.clone());
        full_args.extend(arg_tys.iter().cloned());
        let empty_scope = HashMap::new();
        return verify_direct_call(
          ctx,
          target_ns,
          target_def,
          CallLintArgs {
            raw_args: None,
            arg_tys: &full_args,
            scope: &empty_scope,
          },
          expected_ret_hint,
          &label,
          errors,
        );
      }
    }
  }

  // 4. Built-in primitive & collection methods from `core_snapshot`.
  if let Some(methods_sym) = primitive_methods_symbol(recv_ty)
    && let Some((target_ns, target_def)) = CORE_STDLIB_INDEX
      .method_targets
      .get(&(methods_sym.to_owned(), clean_method.to_owned()))
  {
    let mut full_args = Vec::with_capacity(1 + arg_tys.len());
    full_args.push(recv_ty.clone());
    full_args.extend(arg_tys.iter().cloned());
    let empty_scope = HashMap::new();
    return verify_direct_call(
      ctx,
      target_ns,
      target_def,
      CallLintArgs {
        raw_args: None,
        arg_tys: &full_args,
        scope: &empty_scope,
      },
      expected_ret_hint,
      &label,
      errors,
    );
  }

  // 5. Built-in core trait methods (`ToString .to-string`, `Len .len`, `Countable .count`, `Emptyable .empty`).
  for trait_name in builtin_primitive_traits(recv_ty)
    .iter()
    .chain(builtin_trait_names_for_struct().iter())
    .chain(builtin_trait_names_for_enum().iter())
  {
    if let Some(core_trait) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
      && ctx.env.type_implements_trait(recv_ty, core_trait, ctx.ns, &ctx.type_var_bounds)
      && let Some(method_ty) = lookup_trait_method_type(core_trait, clean_method)
      && let Some(method_sig) = method_ty.resolve_to_fn()
    {
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
      let mut self_sub = HashMap::new();
      self_sub.insert(Arc::from("Self"), recv_ty.clone());
      let specialized = CalcitTypeAnnotation::Fn(method_sig).substitute_type_vars(&self_sub);
      let specialized_sig = specialized.resolve_to_fn()?;
      return check_fn_signature_call(ctx, &specialized_sig, None, true, &full_args, expected_ret_hint, &label, errors);
    }
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::InvalidTraitOp,
    format!(
      "unresolved method `.{clean_method}` on receiver of type `{}`",
      recv_ty.to_brief_string()
    ),
  );
  None
}

#[allow(clippy::too_many_arguments)]
fn try_resolve_nominal_impl_method(
  ctx: &FnVerifyCtx<'_, '_>,
  attached_impls: &[Arc<CalcitImpl>],
  target_struct: Option<&Arc<CalcitStructDef>>,
  target_enum: Option<&Arc<CalcitEnumDef>>,
  recv_ty: &Arc<CalcitTypeAnnotation>,
  clean_method: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut full_args = Vec::with_capacity(1 + arg_tys.len());
  full_args.push(recv_ty.clone());
  full_args.extend(arg_tys.iter().cloned());

  for imp in attached_impls {
    if let Some(origin) = imp.origin()
      && let Some(method_ty) = lookup_trait_method_type(origin, clean_method)
      && let Some(method_sig) = method_ty.resolve_to_fn()
    {
      let mut self_sub = HashMap::new();
      self_sub.insert(Arc::from("Self"), recv_ty.clone());
      let specialized = CalcitTypeAnnotation::Fn(method_sig).substitute_type_vars(&self_sub);
      let specialized_sig = specialized.resolve_to_fn()?;
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, label, errors);
    }
  }

  for (imp_ns, imp_def) in &ctx.env.impls {
    for (m_tag, m_expr) in &imp_def.methods {
      if m_tag.ref_str() != clean_method {
        continue;
      }
      if let Some(fn_sig) = m_expr.ty.resolve_to_fn()
        && let Some(first_param) = fn_sig.arg_types.first()
      {
        let matches_recv = if let Some(s) = target_struct {
          ctx
            .env
            .resolve_struct(first_param, imp_ns)
            .is_some_and(|(rs, _)| same_struct_identity(&rs, s))
        } else if let Some(e) = target_enum {
          ctx
            .env
            .resolve_enum(first_param, imp_ns)
            .is_some_and(|(re, _)| same_enum_identity(&re, e))
        } else {
          false
        };
        if matches_recv {
          return check_fn_signature_call(ctx, &fn_sig, None, false, &full_args, expected_ret_hint, label, errors);
        }
      }
    }
  }

  None
}

fn lookup_trait_method_type(trait_def: &CalcitTrait, method_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(idx) = trait_def.method_index(method_name)
    && let Some(ty) = trait_def.method_types.get(idx)
  {
    return Some(ty.clone());
  }
  for req in trait_def.requires.iter() {
    if let Some(ty) = lookup_trait_method_type(req, method_name) {
      return Some(ty);
    }
  }
  None
}

fn join_homogeneous_elements(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut acc = Arc::new(CalcitTypeAnnotation::Never);
  for (idx, ty) in arg_tys.iter().enumerate() {
    match ctx.env.join_types(&acc, ty, ctx.ns) {
      Some(joined) => acc = joined,
      None => {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} element #{idx} has incompatible type `{}` vs previous `{}`",
            ty.to_brief_string(),
            acc.to_brief_string()
          ),
        );
        return None;
      }
    }
  }
  Some(acc)
}

#[allow(clippy::too_many_arguments)]
fn check_fn_signature_call(
  ctx: &FnVerifyCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // Try overloaded `:cases` first (used by polymorphic stdlib functions like `map` and `filter`).
  if !fn_sig.cases.is_empty() {
    for case_sig in fn_sig.cases.iter() {
      let mut trial_errors = Vec::new();
      if let Some(matched_ret) = check_single_fn_case(
        ctx,
        case_sig,
        None,
        allow_stdlib_open_params,
        arg_tys,
        expected_ret_hint,
        label,
        &mut trial_errors,
      ) && trial_errors.is_empty()
        && !contains_dynamic_type(&matched_ret)
      {
        return Some(matched_ret);
      }
    }
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{label} arguments ({}) did not match any typed overload case",
        arg_tys.iter().map(|t| t.to_brief_string()).collect::<Vec<_>>().join(", ")
      ),
    );
    return None;
  }

  check_single_fn_case(
    ctx,
    fn_sig,
    override_arity,
    allow_stdlib_open_params,
    arg_tys,
    expected_ret_hint,
    label,
    errors,
  )
}

#[allow(clippy::too_many_arguments)]
fn check_single_fn_case(
  ctx: &FnVerifyCtx<'_, '_>,
  fn_sig: &CalcitFnTypeAnnotation,
  override_arity: Option<crate::calcit::ProcArity>,
  allow_stdlib_open_params: bool,
  arg_tys: &[Arc<CalcitTypeAnnotation>],
  expected_ret_hint: &Arc<CalcitTypeAnnotation>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let arity = override_arity.unwrap_or_else(|| fn_sig.call_arity());
  if arg_tys.len() < arity.min || arity.max.is_some_and(|max| arg_tys.len() > max) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::ArityMismatch,
      format!(
        "{label} expects {}..{} argument(s), got {}",
        arity.min,
        arity.max.map_or_else(|| "*".to_owned(), |m| m.to_string()),
        arg_tys.len()
      ),
    );
    return None;
  }

  let generics: &[Arc<str>] = fn_sig.generics.as_slice();
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  let fixed_count = fn_sig.arg_types.len();
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    if !bind_generic_vars(ctx.env, expected_tmpl, actual_arg, generics, &mut bindings, ctx.ns) {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} argument #{idx} (`{}`) conflicts with generic parameter binding in `{}`",
          actual_arg.to_brief_string(),
          expected_tmpl.to_brief_string()
        ),
      );
    }
  }

  // Allow return-only type variables (e.g. `json:parse` / decoders) to bind from `expected_ret_hint` if needed.
  if !generics.is_empty() && !contains_dynamic_type(expected_ret_hint) {
    let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, expected_ret_hint, generics, &mut bindings, ctx.ns);
  }

  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    let expected_ty = if bindings.is_empty() {
      expected_tmpl.clone()
    } else {
      expected_tmpl.substitute_type_vars(&bindings)
    };
    if allow_stdlib_open_params && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    if allow_stdlib_open_params
      && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::DynFn)
      && matches!(actual_arg.as_ref(), CalcitTypeAnnotation::Fn(_))
    {
      continue;
    }
    if !ctx.env.is_subtype(actual_arg, &expected_ty, ctx.ns) {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} argument #{idx} synthesizes `{}`, expected `{}`",
          actual_arg.to_brief_string(),
          expected_ty.to_brief_string()
        ),
      );
    }
  }

  check_where_bounds(ctx, &fn_sig.where_bounds, &bindings, label, errors);

  let ret_ty = if bindings.is_empty() {
    fn_sig.return_type.clone()
  } else {
    fn_sig.return_type.substitute_type_vars(&bindings)
  };
  Some(ret_ty)
}

fn check_where_bounds(
  ctx: &FnVerifyCtx<'_, '_>,
  where_bounds: &[CalcitGenericBound],
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) {
  for bound in where_bounds {
    let canon = canonical_type_var_name(&bound.name);
    let Some(bound_ty) = bindings.get(canon).or_else(|| bindings.get(&bound.name)) else {
      continue;
    };
    for req_trait in bound.traits.iter() {
      if !ctx.env.type_implements_trait(bound_ty, req_trait, ctx.ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "{label} type argument `{}` for `{}` does not satisfy `:where` bound `{}`",
            bound_ty.to_brief_string(),
            bound.name,
            req_trait.name
          ),
        );
      }
    }
  }
}

/// Match `template` against `actual` to bind declared generic variables in
/// `generics`. When the same generic variable is bound multiple times, computes
/// their least upper bound (`join_types`); returns `false` if two occurrences
/// bind incompatible types (e.g. `= 1 "oops"` for `Fn T (& T) -> Bool`).
fn bind_generic_vars(
  env: &CoreLintEnv<'_>,
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  generics: &[Arc<str>],
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  current_ns: &str,
) -> bool {
  match template {
    CalcitTypeAnnotation::TypeVar(name) if generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(name)) => {
      let bare = canonical_type_var_name(name);
      let bare_key: Arc<str> = Arc::from(bare);
      let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
      if let Some(existing) = bindings.get(&bare_key).or_else(|| bindings.get(&ticked_key)) {
        let Some(joined) = env.join_types(existing, actual, current_ns) else {
          return false;
        };
        bindings.insert(bare_key, joined.clone());
        bindings.insert(ticked_key, joined);
      } else {
        bindings.insert(bare_key, actual.clone());
        bindings.insert(ticked_key, actual.clone());
      }
      true
    }
    CalcitTypeAnnotation::List(t_inner) => match actual.as_ref() {
      CalcitTypeAnnotation::List(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Set(t_inner) => match actual.as_ref() {
      CalcitTypeAnnotation::Set(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Ref(t_inner, _) => match actual.as_ref() {
      CalcitTypeAnnotation::Ref(a_inner, _) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      _ => true,
    },
    CalcitTypeAnnotation::Variadic(t_inner) => bind_generic_vars(env, t_inner, actual, generics, bindings, current_ns),
    CalcitTypeAnnotation::Nullable(t_inner, o1) => match actual.as_ref() {
      CalcitTypeAnnotation::Nullable(a_inner, o2) if o1 == o2 => {
        bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Map(tk, tv) => match actual.as_ref() {
      CalcitTypeAnnotation::Map(ak, av) => {
        bind_generic_vars(env, tk, ak, generics, bindings, current_ns) && bind_generic_vars(env, tv, av, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Tuple(t_items) => match actual.as_ref() {
      CalcitTypeAnnotation::Tuple(a_items) if t_items.len() == a_items.len() => t_items
        .iter()
        .zip(a_items.iter())
        .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns)),
      _ => true,
    },
    CalcitTypeAnnotation::Struct(_, t_args) => {
      if let Some((_, a_args)) = env.resolve_struct(actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::Enum(_, t_args) => {
      if let Some((_, a_args)) = env.resolve_enum(actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::TypeRef(_, t_args) if !t_args.is_empty() => {
      if let Some((_, a_args)) = env.resolve_struct(actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      if let Some((_, a_args)) = env.resolve_enum(actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::Fn(t_sig) => {
      if let Some(a_sig) = actual.resolve_to_fn()
        && t_sig.arg_types.len() == a_sig.arg_types.len()
      {
        let args_ok = t_sig
          .arg_types
          .iter()
          .zip(a_sig.arg_types.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
        let ret_ok = bind_generic_vars(env, &t_sig.return_type, &a_sig.return_type, generics, bindings, current_ns);
        return args_ok && ret_ok;
      }
      true
    }
    _ => true,
  }
}

fn extract_non_negative_int_literal(expr: &TypedExpr) -> Option<usize> {
  if let TypedExprKind::Literal(crate::typed_ir::TypedLiteral::Number(n)) = &expr.kind
    && *n >= 0.0
    && n.fract() == 0.0
  {
    Some(*n as usize)
  } else {
    None
  }
}

fn build_enum_type_var_subst(
  enum_def: &CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut subst = HashMap::new();
  for (g, arg) in enum_def.generics().iter().zip(type_args.iter()) {
    let bare = canonical_type_var_name(g);
    subst.insert(g.clone(), arg.clone());
    subst.insert(Arc::from(bare), arg.clone());
    subst.insert(Arc::from(format!("'{bare}")), arg.clone());
  }
  subst
}

fn substitute_enum_slot_ty(
  slot_ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  if subst.is_empty() {
    slot_ty.clone()
  } else {
    slot_ty.substitute_type_vars(subst)
  }
}

fn resolve_enum_homogeneous_slot_type(
  ctx: &FnVerifyCtx<'_, '_>,
  enum_def: &CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
  lit_idx: Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if lit_idx == Some(0) {
    return Some(Arc::new(CalcitTypeAnnotation::Tag));
  }
  let subst = build_enum_type_var_subst(enum_def, type_args);
  let candidates: Vec<Arc<CalcitTypeAnnotation>> = if let Some(k) = lit_idx {
    let slot = k - 1;
    enum_def
      .variants()
      .iter()
      .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
      .collect()
  } else {
    enum_def
      .variants()
      .iter()
      .flat_map(|v| v.payload_types().iter().map(|pt| substitute_enum_slot_ty(pt, &subst)))
      .collect()
  };
  let mut acc: Option<Arc<CalcitTypeAnnotation>> = None;
  for cand in candidates {
    acc = Some(match acc {
      None => cand,
      Some(prev) => ctx.env.join_types(&prev, &cand, ctx.ns)?,
    });
  }
  acc
}

fn infer_buflist_elem_ty_for_lint(
  ctx: &FnVerifyCtx<'_, '_>,
  target_sym: &str,
  target_idx: u16,
  init_args: &[TypedExpr],
  body: &[TypedExpr],
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  let mut elems: Vec<Arc<CalcitTypeAnnotation>> = init_args.iter().map(|a| a.ty.clone()).collect();
  for expr in body {
    collect_buflist_pushes_for_lint(expr, target_sym, target_idx, scope, &mut elems);
  }
  let mut acc = Arc::new(CalcitTypeAnnotation::Never);
  for el in elems {
    if let Some(joined) = ctx.env.join_types(&acc, &el, ctx.ns) {
      acc = joined;
    }
  }
  acc
}

fn collect_buflist_pushes_for_lint(
  expr: &TypedExpr,
  target_sym: &str,
  target_idx: u16,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let resolve_expr_ty = |e: &TypedExpr, sc: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>| -> Arc<CalcitTypeAnnotation> {
    if let TypedExprKind::Local { sym, idx } = &e.kind
      && let Some(t) = sc.get(&(sym.clone(), *idx))
    {
      return t.clone();
    }
    e.ty.clone()
  };
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufListPush,
      args,
    } => {
      if args.len() == 2
        && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx)
      {
        let pushed_ty = resolve_expr_ty(&args[1], scope);
        if !contains_dynamic_type(&pushed_ty) {
          out.push(pushed_ty);
        }
      }
      for a in args {
        collect_buflist_pushes_for_lint(a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufListConcat,
      args,
    } => {
      if args.len() == 2
        && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx)
      {
        let list_ty = resolve_expr_ty(&args[1], scope);
        if let CalcitTypeAnnotation::List(inner) = CalcitTypeAnnotation::expand_schema_alias(&list_ty).as_ref()
          && !contains_dynamic_type(inner)
        {
          out.push(inner.clone());
        }
      }
      for a in args {
        collect_buflist_pushes_for_lint(a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_buflist_pushes_for_lint(init, target_sym, target_idx, scope, out);
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        return;
      }
      let mut next_scope = scope.clone();
      next_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
      for b in body {
        collect_buflist_pushes_for_lint(b, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_buflist_pushes_for_lint(cond, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(then_branch, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(else_branch, target_sym, target_idx, scope, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_buflist_pushes_for_lint(x, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_buflist_pushes_for_lint(callee, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_buflist_pushes_for_lint(receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_buflist_pushes_for_lint(trait_ref, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_buflist_pushes_for_lint(scrutinee, target_sym, target_idx, scope, out);
      for arm in arms {
        collect_buflist_pushes_for_lint(&arm.body, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      if f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx) {
        return;
      }
      let mut next_scope = scope.clone();
      for p in &f.params {
        next_scope.insert((p.sym.clone(), p.idx), p.ty.clone());
      }
      if let Some(rp) = &f.rest_param {
        next_scope.insert((rp.sym.clone(), rp.idx), rp.ty.clone());
      }
      for item in &f.body {
        collect_buflist_pushes_for_lint(item, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_buflist_pushes_for_lint(v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_buflist_pushes_for_lint(target, target_sym, target_idx, scope, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_buflist_pushes_for_lint(target, target_sym, target_idx, scope, out);
      for u in updates {
        collect_buflist_pushes_for_lint(&u.value, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_buflist_pushes_for_lint(p, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_buflist_pushes_for_lint(k, target_sym, target_idx, scope, out);
        collect_buflist_pushes_for_lint(v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_buflist_pushes_for_lint(target, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(value, target_sym, target_idx, scope, out);
    }
    TypedExprKind::JsHostBoundary(op) => op.for_each_child(|c| collect_buflist_pushes_for_lint(c, target_sym, target_idx, scope, out)),
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::RefCell;
  use std::collections::BTreeMap;

  use crate::calcit::{DYNAMIC_TYPE, EnumVariant};
  use crate::call_stack::CallStackList;
  use crate::program;
  use crate::runner::preprocess;
  use crate::typed_ir::{TypedEffects, TypedModule, TypedParam, TypedStructFieldUpdate, lower_compiled_program};

  fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    // Wipe `PROGRAM_CODE_DATA` before returning to prove `verify_typed_program` never reads frontend caches!
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
      *data = Default::default();
    }
    lowered
  }

  fn num_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn str_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::String)
  }

  fn bool_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn num_lit(n: f64) -> TypedExpr {
    TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Literal(TypedLiteral::Number(n)),
    }
  }

  fn str_lit(s: &str) -> TypedExpr {
    TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(s))),
    }
  }

  fn bool_lit(b: bool) -> TypedExpr {
    TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(b)),
    }
  }

  fn single_fn_program(
    ns: &str,
    name: &str,
    params: Vec<TypedParam>,
    return_ty: Arc<CalcitTypeAnnotation>,
    body: Vec<TypedExpr>,
  ) -> TypedProgram {
    let func = TypedFn {
      params,
      rest_param: None,
      return_ty,
      body,
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let schema = fn_type_from_typed_fn(&func);
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from(name),
      TypedDef {
        ns: Arc::from(ns),
        name: Arc::from(name),
        schema,
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(func),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from(ns),
      TypedModule {
        namespace: Arc::from(ns),
        defs,
      },
    );
    TypedProgram {
      modules,
      ..Default::default()
    }
  }

  fn make_point_struct_def() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("test.lint/Point")),
      name: EdnTag::from("Point"),
      fields: Arc::new(vec![EdnTag::from("x"), EdnTag::from("y")]),
      declaration_fields: None,
      field_types: Arc::new(vec![num_ty(), num_ty()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    })
  }

  fn make_shape_enum_def() -> Arc<CalcitEnumDef> {
    let mut fields = vec![EdnTag::from("circle"), EdnTag::from("rect")];
    fields.sort_by(|a, b| a.ref_str().cmp(b.ref_str()));
    let values = vec![
      Calcit::from(vec![num_ty().to_calcit()]),
      Calcit::from(vec![num_ty().to_calcit(), num_ty().to_calcit()]),
    ];
    let mut s = CalcitStructDef::from_fields(EdnTag::from("Shape"), fields);
    s.definition_ref = Some(Arc::from("test.lint/Shape"));
    let sv = crate::calcit::CalcitStructValue::from_values(Arc::new(s), values);
    let enum_def = CalcitEnumDef::from_struct(sv).expect("build Shape enum");
    assert_eq!(
      enum_def.variants(),
      &[
        EnumVariant {
          tag: EdnTag::from("circle"),
          payload_types: Arc::new(vec![num_ty()]),
        },
        EnumVariant {
          tag: EdnTag::from("rect"),
          payload_types: Arc::new(vec![num_ty(), num_ty()]),
        },
      ]
    );
    Arc::new(enum_def)
  }

  #[test]
  fn verifies_clean_static_core_structs_enums_traits_dyn_box_and_any_without_preprocess_cache() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |lint-clean-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.clean/main!) (:mode :native) (:reload-fn 'demo.clean/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.clean
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number) (:impls Describable)
          :examples $ []
          :schema nil
        'Point:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Point Describable
            .describe $ fn (self)
              hint-fn $ Fn Point (-> String)
              , |point
          :examples $ []
          :schema nil
        'Outcome $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Outcome (:ok Point) (:err String)
          :examples $ []
          :schema nil
        'step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step (p dx)
            let
                moved $ &struct:assoc p :x (&+ (:x p) dx)
              if (&> (:x moved) 0)
                Outcome :ok moved
                Outcome :err |non-positive
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Outcome)
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (i acc)
            if (&> i 5) acc $ recur (&+ i 1) (&+ acc i)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'roundtrip-any $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn roundtrip-any (n)
            let
                boxed $ any:box n
              match (any:downcast boxed Number)
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 2 :y 3
                dyn-p $ dyn:box p Describable
                label $ .describe dyn-p
                res $ step p 4
                base $ match res
                  (:ok p2) (:x p2)
                  (:err _msg) 0
              &+ base $ &+ (&str:count label) $ &+ (sum-to 1 0) (roundtrip-any 9)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.clean
"#;
    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.clean",
      &[
        "Describable",
        "Point",
        "Point:Describable",
        "Outcome",
        "step",
        "sum-to",
        "roundtrip-any",
        "main!",
      ],
    );
    let report = verify_typed_ir(&ir).expect("clean static-core TypedProgram must pass Core Lint");
    assert_eq!(report.definitions_checked, 8);
    assert!(report.functions_checked >= 5);
    assert!(report.expressions_checked >= 20);
  }

  #[test]
  fn catches_mismatched_if_branch_types_and_non_bool_condition() {
    let bad_if = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::If {
        cond: Box::new(num_lit(1.0)),
        then_branch: Box::new(num_lit(10.0)),
        else_branch: Box::new(str_lit("not-a-number")),
      },
    };
    let program = single_fn_program("test.lint", "bad-if", vec![], num_ty(), vec![bad_if]);
    let errs = verify_typed_program(&program).expect_err("must reject non-Bool condition and mismatched if branches");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`if` condition")),
      "expected non-Bool condition error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
      "expected incompatible branch error, got: {errs:?}"
    );
  }

  #[test]
  fn catches_mismatched_match_arms_non_exhaustive_patterns_and_bad_binding_types() {
    let shape_def = make_shape_enum_def();
    let shape_ty = Arc::new(CalcitTypeAnnotation::EnumValue(shape_def.clone()));

    // Non-exhaustive (missing `:rect`), wrong payload binding type (`String` for `:circle Number`),
    // plus a second arm with mismatched return type (`String` vs `Number`).
    let match_expr = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Match {
        scrutinee: Box::new(TypedExpr {
          ty: shape_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("s"),
            idx: 1,
          },
        }),
        enum_def: Some(shape_def.clone()),
        arms: vec![TypedMatchArm {
          pattern: TypedMatchPattern::Variant {
            tag: EdnTag::from("circle"),
            variant_index: Some(0),
            bindings: vec![TypedParam {
              sym: Arc::from("r"),
              idx: 2,
              ty: str_ty(),
            }],
          },
          body: num_lit(1.0),
        }],
      },
    };
    let program = single_fn_program(
      "test.lint",
      "bad-match",
      vec![TypedParam {
        sym: Arc::from("s"),
        idx: 1,
        ty: shape_ty.clone(),
      }],
      num_ty(),
      vec![match_expr],
    );
    let errs = verify_typed_program(&program).expect_err("must reject non-exhaustive match and wrong binding type");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("non-exhaustive")),
      "expected non-exhaustive match error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("binding `r`")),
      "expected mismatched pattern binding error, got: {errs:?}"
    );

    // Exhaustive match where `:circle` returns `Number` and `:rect` returns `String`.
    let match_arm_mismatch = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Match {
        scrutinee: Box::new(TypedExpr {
          ty: shape_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("s"),
            idx: 1,
          },
        }),
        enum_def: Some(shape_def),
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::from("circle"),
              variant_index: Some(0),
              bindings: vec![TypedParam {
                sym: Arc::from("r"),
                idx: 2,
                ty: num_ty(),
              }],
            },
            body: num_lit(1.0),
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::from("rect"),
              variant_index: Some(1),
              bindings: vec![
                TypedParam {
                  sym: Arc::from("w"),
                  idx: 3,
                  ty: num_ty(),
                },
                TypedParam {
                  sym: Arc::from("h"),
                  idx: 4,
                  ty: num_ty(),
                },
              ],
            },
            body: str_lit("bad-arm"),
          },
        ],
      },
    };
    let program2 = single_fn_program(
      "test.lint",
      "bad-match-arms",
      vec![TypedParam {
        sym: Arc::from("s"),
        idx: 1,
        ty: shape_ty,
      }],
      num_ty(),
      vec![match_arm_mismatch],
    );
    let errs2 = verify_typed_program(&program2).expect_err("must reject incompatible match arm types");
    assert!(
      errs2
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `match` arm types")),
      "expected incompatible match arm error, got: {errs2:?}"
    );
  }

  #[test]
  fn catches_wrong_call_direct_arg_types_and_arity() {
    let callee_fn = TypedFn {
      params: vec![
        TypedParam {
          sym: Arc::from("a"),
          idx: 1,
          ty: num_ty(),
        },
        TypedParam {
          sym: Arc::from("b"),
          idx: 2,
          ty: bool_ty(),
        },
      ],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![num_lit(0.0)],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let caller_fn = TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![
        TypedExpr {
          ty: num_ty(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from("test.lint"),
            callee_def: Arc::from("target"),
            args: vec![num_lit(1.0)],
          },
        },
        TypedExpr {
          ty: num_ty(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from("test.lint"),
            callee_def: Arc::from("target"),
            args: vec![str_lit("wrong-type"), bool_lit(true)],
          },
        },
      ],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };

    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("target"),
      TypedDef {
        ns: Arc::from("test.lint"),
        name: Arc::from("target"),
        schema: fn_type_from_typed_fn(&callee_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(callee_fn),
      },
    );
    defs.insert(
      Arc::from("caller"),
      TypedDef {
        ns: Arc::from("test.lint"),
        name: Arc::from("caller"),
        schema: fn_type_from_typed_fn(&caller_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(caller_fn),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("test.lint"),
      TypedModule {
        namespace: Arc::from("test.lint"),
        defs,
      },
    );
    let errs = verify_typed_program(&TypedProgram {
      modules,
      ..Default::default()
    })
    .expect_err("must reject wrong CallDirect arity and arg types");
    assert!(
      errs.iter().any(|e| e.kind == CoreLintErrorKind::ArityMismatch),
      "expected ArityMismatch, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("argument #0")),
      "expected TypeMismatch on argument #0, got: {errs:?}"
    );
  }

  #[test]
  fn catches_invalid_struct_and_enum_construction_and_updates() {
    let point_def = make_point_struct_def();
    let shape_def = make_shape_enum_def();
    let point_ty = Arc::new(CalcitTypeAnnotation::StructValue(point_def.clone()));
    let shape_ty = Arc::new(CalcitTypeAnnotation::EnumValue(shape_def.clone()));

    // Bad StructConstruct: `:x` gets `String` instead of `Number`, and `:y` is missing!
    let bad_struct = TypedExpr {
      ty: point_ty.clone(),
      kind: TypedExprKind::StructConstruct {
        struct_def: Some(point_def),
        fields: vec![(EdnTag::from("x"), str_lit("bad-x"))],
      },
    };
    // Bad StructFieldUpdate: updating `:y` with `Bool`.
    let bad_update = TypedExpr {
      ty: point_ty,
      kind: TypedExprKind::StructFieldUpdate {
        target: Box::new(bad_struct),
        updates: vec![TypedStructFieldUpdate {
          field: EdnTag::from("y"),
          field_index: Some(1),
          value: bool_lit(false),
        }],
      },
    };
    // Bad EnumConstruct: `:circle` expects 1 `Number` payload, given `String`.
    let bad_enum = TypedExpr {
      ty: shape_ty.clone(),
      kind: TypedExprKind::EnumConstruct {
        enum_def: Some(shape_def),
        variant: EdnTag::from("circle"),
        variant_index: Some(0),
        payloads: vec![str_lit("not-a-radius")],
      },
    };

    let program = single_fn_program("test.lint", "bad-nominal", vec![], shape_ty, vec![bad_update, bad_enum]);
    let errs = verify_typed_program(&program).expect_err("must reject invalid struct and enum constructions");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("field `x` expects")),
      "expected struct field `x` type error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("missing required field `y`")),
      "expected missing field `y` error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidStructOp && e.message.contains("update expects")),
      "expected struct field update type error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidEnumOp && e.message.contains("variant `:circle` payload #0")),
      "expected enum payload type error, got: {errs:?}"
    );
  }

  #[test]
  fn catches_unbound_local_dynamic_leakage_opaque_and_non_option_any_downcast() {
    let unbound_local = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Local {
        sym: Arc::from("ghost"),
        idx: 99,
      },
    };
    let dynamic_let = TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("d"),
          idx: 5,
          ty: DYNAMIC_TYPE.clone(),
        },
        init: Box::new(num_lit(1.0)),
        body: vec![TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::Opaque(Calcit::Nil),
        }],
      },
    };
    let num_key = canonical_type_key(&CalcitTypeAnnotation::Number, None).expect("number key");
    let num_hash = canonical_type_hash(&num_key);
    let bad_downcast = TypedExpr {
      // Illegally claims bare `Number` instead of `Option<Number>`!
      ty: num_ty(),
      kind: TypedExprKind::AnyDowncast {
        boxed: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Any),
          kind: TypedExprKind::AnyBox {
            value: Box::new(num_lit(42.0)),
            type_key: Arc::from(num_key.as_str()),
            type_hash: num_hash,
          },
        }),
        target_ty: num_ty(),
        type_key: Arc::from(num_key.as_str()),
        type_hash: num_hash,
      },
    };

    let program = single_fn_program(
      "test.lint",
      "bad-axioms",
      vec![],
      num_ty(),
      vec![unbound_local, dynamic_let, bad_downcast],
    );
    let errs = verify_typed_program(&program).expect_err("must catch unbound local, Dynamic, Opaque, and non-Option AnyDowncast");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::UnboundLocal && e.message.contains("ghost")),
      "expected UnboundLocal for `ghost`, got: {errs:?}"
    );
    assert!(
      errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
      "expected DynamicLeakage, got: {errs:?}"
    );
    assert!(
      errs.iter().any(|e| e.kind == CoreLintErrorKind::OpaqueNode),
      "expected OpaqueNode, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidAnyOp && e.message.contains("non-Option")),
      "expected InvalidAnyOp for non-Option `any:downcast`, got: {errs:?}"
    );
  }

  #[test]
  fn catches_invalid_dyn_box_unimplemented_trait_and_non_object_safe_trait() {
    let point_def = make_point_struct_def();
    let point_ty = Arc::new(CalcitTypeAnnotation::StructValue(point_def.clone()));

    // Binary `Self` in second parameter violates object safety.
    let binary_trait = Arc::new(CalcitTrait {
      runtime_id: None,
      definition_ref: Some(Arc::from("test.lint/BinaryEq")),
      name: EdnTag::from("BinaryEq"),
      methods: Arc::new(vec![EdnTag::from("same")]),
      defaults: Arc::new(vec![None]),
      method_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Self"))),
        ],
        return_type: bool_ty(),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))]),
      member_kinds: Arc::new(vec![CalcitTraitMemberKind::Method]),
      requires: Arc::new(vec![]),
    });

    let dyn_ty = Arc::new(CalcitTypeAnnotation::DynTrait(binary_trait.clone()));
    let bad_dyn_box = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::DynBox {
        value: Box::new(TypedExpr {
          ty: point_ty,
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(point_def),
            fields: vec![(EdnTag::from("x"), num_lit(1.0)), (EdnTag::from("y"), num_lit(2.0))],
          },
        }),
        trait_def: binary_trait,
      },
    };

    let program = single_fn_program("test.lint", "bad-dyn-box", vec![], dyn_ty, vec![bad_dyn_box]);
    let errs = verify_typed_program(&program).expect_err("must reject non-object-safe and unimplemented DynBox");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidTraitOp && e.message.contains("object-safe")),
      "expected object-safety error, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidTraitOp && e.message.contains("does not implement trait")),
      "expected missing trait implementation error, got: {errs:?}"
    );
  }

  #[test]
  fn catches_forged_static_annotation_hiding_synthesized_dynamic_type() {
    let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
    let forged_call = TypedExpr {
      // Forged static `Unit` annotation on an open `Dynamic`-returning call!
      ty: unit_ty.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from("calcit.core"),
        callee_def: Arc::from("parse-cirru-edn"),
        args: vec![str_lit("|1")],
      },
    };
    let forged_global = TypedExpr {
      // Forged static `Unit` annotation on a `Dynamic`-carrying global ref!
      ty: unit_ty,
      kind: TypedExprKind::GlobalRef {
        ns: Arc::from("calcit.core"),
        def: Arc::from("&impl:get"),
        def_id: None,
      },
    };
    let do_block = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Do(vec![forged_call, forged_global, num_lit(0.0)]),
    };

    let program = single_fn_program("test.lint", "forged-dyn-in-do", vec![], num_ty(), vec![do_block]);
    let errs = verify_typed_program(&program).expect_err("must reject forged static annotation hiding synthesized Dynamic");
    let dyn_errs: Vec<_> = errs.iter().filter(|e| e.kind == CoreLintErrorKind::DynamicLeakage).collect();
    assert!(
      dyn_errs.len() >= 2,
      "expected DynamicLeakage for both forged CallDirect and forged GlobalRef, got: {errs:?}"
    );
  }

  #[test]
  fn rejects_js_host_boundary_expr_and_js_ffi_export_in_portable_static_core() {
    use crate::js_ffi_source::JsFfiSource;
    use crate::typed_ir::{TypedDef, TypedDefKind, TypedEffects, TypedJsHostOp, TypedModule};
    use std::collections::BTreeMap;

    let js_expr = TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Typeof(Box::new(str_lit("hi")))),
    };
    let probe_fn = TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: str_ty(),
      body: vec![js_expr],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let host_now_fn = TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![],
      export_kind: TypedExportKind::JsFfi {
        source: JsFfiSource::Inline("() => Date.now()".to_owned()),
        modules: vec![],
        target: None,
      },
      is_async: false,
    };
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("probe-typeof"),
      TypedDef {
        ns: Arc::from("test.js_lint"),
        name: Arc::from("probe-typeof"),
        schema: fn_type_from_typed_fn(&probe_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(probe_fn),
      },
    );
    defs.insert(
      Arc::from("host-now"),
      TypedDef {
        ns: Arc::from("test.js_lint"),
        name: Arc::from("host-now"),
        schema: fn_type_from_typed_fn(&host_now_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(host_now_fn),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("test.js_lint"),
      TypedModule {
        namespace: Arc::from("test.js_lint"),
        defs,
      },
    );
    let program = TypedProgram {
      modules,
      ..Default::default()
    };
    let errs = verify_typed_program(&program).expect_err("portable Core Lint must reject :js-ffi boundaries");
    assert!(
      errs
        .iter()
        .any(|e| e.owner == "test.js_lint/probe-typeof" && e.kind == CoreLintErrorKind::JsHostBoundary),
      "expected JsHostBoundary on probe-typeof, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.owner == "test.js_lint/host-now" && e.kind == CoreLintErrorKind::JsHostBoundary),
      "expected JsHostBoundary on host-now, got: {errs:?}"
    );
  }

  #[test]
  fn rejects_distinct_nominal_if_branches_and_bad_enum_assoc_update_and_forged_nth() {
    let point_def = make_point_struct_def();
    let mut user_def = (*point_def).clone();
    user_def.definition_ref = Some(Arc::from("test.lint/User"));
    user_def.name = EdnTag::from("User");
    let user_def = Arc::new(user_def);
    let point_ty = Arc::new(CalcitTypeAnnotation::StructValue(point_def.clone()));
    let user_ty = Arc::new(CalcitTypeAnnotation::StructValue(user_def.clone()));

    let mismatch_struct_if = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))),
      kind: TypedExprKind::If {
        cond: Box::new(bool_lit(true)),
        then_branch: Box::new(TypedExpr {
          ty: user_ty,
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(user_def),
            fields: vec![(EdnTag::from("x"), num_lit(1.0)), (EdnTag::from("y"), num_lit(2.0))],
          },
        }),
        else_branch: Box::new(TypedExpr {
          ty: point_ty,
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(point_def),
            fields: vec![(EdnTag::from("x"), num_lit(3.0)), (EdnTag::from("y"), num_lit(4.0))],
          },
        }),
      },
    };

    let opt_num_ty = core_option_type(num_ty());
    let res_str_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![str_ty(), str_ty()]),
    ));
    let mismatch_enum_if = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::AnonymousEnum),
      kind: TypedExprKind::If {
        cond: Box::new(bool_lit(false)),
        then_branch: Box::new(TypedExpr {
          ty: opt_num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("Some"),
            args: vec![num_lit(1.0)],
          },
        }),
        else_branch: Box::new(TypedExpr {
          ty: res_str_ty,
          kind: TypedExprKind::EnumConstruct {
            enum_def: CORE_STDLIB_INDEX.enums.get("calcit.core/Result").cloned(),
            variant: EdnTag::from("ok"),
            variant_index: Some(1),
            payloads: vec![str_lit("hi")],
          },
        }),
      },
    };

    // `(&enum:assoc (Some 1) 1 |bad)` must fail payload slot type check!
    let bad_enum_assoc = TypedExpr {
      ty: opt_num_ty.clone(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnumAssoc,
        args: vec![
          TypedExpr {
            ty: opt_num_ty.clone(),
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("Some"),
              args: vec![num_lit(1.0)],
            },
          },
          num_lit(1.0),
          str_lit("bad"),
        ],
      },
    };

    // Forged `String` annotation on `(&enum:nth (Some 1) 1)` (whose slot is `Number`) must fail!
    let forged_enum_nth = TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnumNth,
        args: vec![
          TypedExpr {
            ty: opt_num_ty,
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("Some"),
              args: vec![num_lit(1.0)],
            },
          },
          num_lit(1.0),
        ],
      },
    };

    let program1 = single_fn_program(
      "test.lint",
      "bad-struct-if",
      vec![],
      Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))),
      vec![mismatch_struct_if],
    );
    let errs1 = verify_typed_program(&program1).expect_err("must reject User vs Point if branches");
    assert!(
      errs1
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
      "expected incompatible struct branch error, got: {errs1:?}"
    );

    let program2 = single_fn_program(
      "test.lint",
      "bad-enum-if",
      vec![],
      Arc::new(CalcitTypeAnnotation::AnonymousEnum),
      vec![mismatch_enum_if],
    );
    let errs2 = verify_typed_program(&program2).expect_err("must reject Option vs Result if branches");
    assert!(
      errs2
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("incompatible `if` branch types")),
      "expected incompatible enum branch error, got: {errs2:?}"
    );

    let program3 = single_fn_program(
      "test.lint",
      "bad-enum-ops",
      vec![],
      num_ty(),
      vec![bad_enum_assoc, forged_enum_nth, num_lit(0.0)],
    );
    let errs3 = verify_typed_program(&program3).expect_err("must reject bad &enum:assoc payload and forged &enum:nth");
    assert!(
      errs3
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("`&enum:assoc` payload")),
      "expected &enum:assoc payload TypeMismatch, got: {errs3:?}"
    );
    assert!(
      errs3
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("&enum:nth")),
      "expected forged &enum:nth TypeMismatch, got: {errs3:?}"
    );
  }

  #[test]
  fn verify_spread_intrinsics_reject_malformed_and_forged_calls() {
    let num_list_ty = Arc::new(CalcitTypeAnnotation::List(num_ty()));
    let num_list_lit = TypedExpr {
      ty: num_list_ty,
      kind: TypedExprKind::ListLiteral {
        elem_ty: num_ty(),
        elements: vec![num_lit(1.0), num_lit(2.0)],
      },
    };

    // Valid `(&apply-proc "|&+" ([] 1 2))` synthesizing `Number`.
    let valid_apply = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&+"), num_list_lit.clone()],
      },
    };
    let ok_program = single_fn_program("test.lint", "ok-apply-proc", vec![], num_ty(), vec![valid_apply]);
    assert!(verify_typed_program(&ok_program).is_ok(), "expected valid &apply-proc to pass lint");

    // Arity < 2, non-String target, non-List/Tuple tail, Dynamic return leakage, and forged `&+` -> `String` return.
    let too_few_args = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&+")],
      },
    };
    let bad_name_ty = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![num_lit(1.0), num_list_lit.clone()],
      },
    };
    let bad_tail_ty = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![str_lit("count"), num_lit(1.0)],
      },
    };
    let dyn_leak = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![str_lit("count"), num_list_lit.clone()],
      },
    };
    let forged_proc_ret = TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&+"), num_list_lit],
      },
    };
    let tup_num_str = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
      kind: TypedExprKind::TupleLiteral {
        elements: vec![num_lit(7.0), str_lit("ok")],
      },
    };
    let spread_tup_args = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tup_num_str.ty.clone(), num_ty()]))),
      kind: TypedExprKind::TupleLiteral {
        elements: vec![tup_num_str, num_lit(1.0)],
      },
    };
    let forged_tuple_nth = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&list:nth"), spread_tup_args],
      },
    };

    let bad_program = single_fn_program(
      "test.lint",
      "bad-spread-intrinsics",
      vec![],
      num_ty(),
      vec![
        too_few_args,
        bad_name_ty,
        bad_tail_ty,
        dyn_leak,
        forged_proc_ret,
        forged_tuple_nth,
        num_lit(0.0),
      ],
    );
    let errs = verify_typed_program(&bad_program).expect_err("must reject malformed/forged spread intrinsics");
    assert!(
      errs.iter().any(|e| e.kind == CoreLintErrorKind::ArityMismatch),
      "expected ArityMismatch, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("target name must synthesize `String`")),
      "expected target name TypeMismatch, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("spread tail must be `List<T>` or `Tuple`")),
      "expected spread tail TypeMismatch, got: {errs:?}"
    );
    assert!(
      errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
      "expected DynamicLeakage, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("synthesizes `:number`, expected `:string`")),
      "expected forged &apply-proc return TypeMismatch, got: {errs:?}"
    );
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains("synthesizes `:string`, expected `:number`")),
      "expected forged tuple &list:nth return TypeMismatch, got: {errs:?}"
    );
  }
}
