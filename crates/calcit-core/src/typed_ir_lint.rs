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
  CalcitTraitMemberKind, CalcitTypeAnnotation, FnOpenReason, SchemaKind, canonical_type_hash, canonical_type_key,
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

/// Normalize nested CoreLint owners such as `ns/def/<lambda>` back to the
/// owning top-level definition `ns/def` for audit deduplication.
pub fn normalize_core_lint_owner(mut owner: &str) -> &str {
  while let Some(stripped) = owner.strip_suffix("/<lambda>") {
    owner = stripped;
  }
  owner
}

/// One type verification error produced by [`verify_typed_program`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoreLintError {
  pub owner: String,
  pub kind: CoreLintErrorKind,
  pub message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub location: Option<crate::calcit::NodeLocation>,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub location_inherited: bool,
}

impl fmt::Display for CoreLintError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(
      f,
      "{}{} [{}]: {}",
      self.owner,
      crate::typed_ir::format_location_suffix_with_origin(self.location.as_ref(), self.location_inherited),
      self.kind,
      self.message
    )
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
  lint_typed_program_inner(program, false)
}

/// Run Core Lint across a reachable [`TypedProgram`] for the Typed Core JS backend,
/// allowing `:js-ffi` host boundaries (already checked by `audit_typed_def_for_js`)
/// and sanctioned `(:open :decode)` / closed `:cases` boundaries while enforcing
/// all static type, arity, nominal struct/enum, match, trait, and recur invariants.
pub fn lint_typed_program_for_js(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  lint_typed_program_inner(program, true)
}

fn lint_typed_program_inner(program: &TypedProgram, js_target_mode: bool) -> (CoreLintReport, Vec<CoreLintError>) {
  let env = CoreLintEnv::build(program);
  let mut report = CoreLintReport::default();
  let mut errors = Vec::new();

  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      report.definitions_checked += 1;
      let owner = format!("{ns}/{name}");
      verify_def(&env, ns.as_ref(), &owner, def, js_target_mode, &mut report, &mut errors);
    }
  }

  for err in &mut errors {
    if err.location.is_none() {
      err.location_inherited = false;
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

type TypeAliasEntry = (Vec<Arc<str>>, Arc<CalcitTypeAnnotation>);
type TypeAliasMap = HashMap<String, TypeAliasEntry>;

struct CoreStdlibIndex {
  schemas: HashMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  structs: HashMap<String, Arc<CalcitStructDef>>,
  enums: HashMap<String, Arc<CalcitEnumDef>>,
  unions: HashMap<String, Vec<Arc<CalcitTypeAnnotation>>>,
  type_aliases: TypeAliasMap,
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
fn with_core_proc_runtime_arity(schema: Arc<CalcitTypeAnnotation>, def_name: &str, code: &Cirru) -> Arc<CalcitTypeAnnotation> {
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

fn qualify_enum_def(raw: &CalcitEnumDef, ns: &str, def_name: &str, core_file: &crate::snapshot::FileInSnapShot) -> Arc<CalcitEnumDef> {
  let mut mapped = raw.map_payload_types(|pt| qualify_core_type_refs(pt, core_file));
  if mapped.definition_ref().is_none() {
    mapped = mapped.with_definition_ref(ns, def_name);
  }
  Arc::new(mapped)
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
    associated_types: Arc::new(vec![]),
    requires: Arc::new(vec![]),
  }))
}

fn collect_core_method_targets(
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

// ---------------------------------------------------------------------------
// Per-Program Self-Contained Lint Environment
// ---------------------------------------------------------------------------

struct CoreLintEnv<'a> {
  external_schemas: &'a BTreeMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
  defs: HashMap<(Arc<str>, Arc<str>), &'a TypedDef>,
  structs: HashMap<String, Arc<CalcitStructDef>>,
  enums: HashMap<String, Arc<CalcitEnumDef>>,
  unions: HashMap<String, Vec<Arc<CalcitTypeAnnotation>>>,
  type_aliases: TypeAliasMap,
  type_slots: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  traits: HashMap<String, Arc<CalcitTrait>>,
  impls: Vec<(&'a str, &'a TypedImplDef)>,
}

impl<'a> CoreLintEnv<'a> {
  fn build(program: &'a TypedProgram) -> Self {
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

  fn register_struct(&mut self, explicit_key: Option<&str>, s: &Arc<CalcitStructDef>) {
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

  fn register_enum(&mut self, explicit_key: Option<&str>, e: &Arc<CalcitEnumDef>) {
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

  fn qualify_type_refs_in_ns(&self, ty: &Arc<CalcitTypeAnnotation>, owner_ns: &str) -> Arc<CalcitTypeAnnotation> {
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

  fn lookup_type_alias(&self, raw_name: &str, current_ns: &str) -> Option<(String, &TypeAliasEntry)> {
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

  fn lookup_union_key_and_raw_members(&self, raw_name: &str, current_ns: &str) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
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

  fn syntactic_type_digest_128(ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> (u64, u64) {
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

  fn structural_type_identity_key(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> String {
    let mut active_aliases = HashSet::new();
    let budget = std::cell::Cell::new(65_536usize);
    self.structural_type_identity_key_inner(ty, current_ns, &mut active_aliases, 0, &budget)
  }

  fn structural_type_identity_key_inner(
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

  fn resolve_closed_union_members(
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

  fn resolve_union_members_flat(&self, raw_name: &str, current_ns: &str) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)> {
    let (root_key, _) = self.lookup_union_key_and_raw_members(raw_name, current_ns)?;
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    self.collect_union_members_into(&root_key, current_ns, &mut visited, &mut out);
    Some((root_key, out))
  }

  fn collect_union_members_into(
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
  fn unfold_type_alias(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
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

  fn unfold_raw(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
    match ty {
      CalcitTypeAnnotation::TypeSlot(_) | CalcitTypeAnnotation::TypeRef(_, _) => {
        self.unfold_type_alias(&Arc::new(ty.clone()), current_ns)
      }
      _ => Arc::new(ty.clone()),
    }
  }

  fn resolve_to_fn(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let unfolded = self.unfold_raw(ty, current_ns);
    unfolded.resolve_to_fn()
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

  fn resolve_enum(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)> {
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

  fn resolve_trait(&self, ty: &CalcitTypeAnnotation, current_ns: &str) -> Option<Arc<CalcitTrait>> {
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
  fn normalize_for_type_id(&self, ty: &Arc<CalcitTypeAnnotation>, current_ns: &str) -> Arc<CalcitTypeAnnotation> {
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
  fn canonical_type_key(
    &self,
    ty: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Result<String, crate::calcit::CanonicalTypeIdError> {
    let mut visiting_unions = HashSet::new();
    self.canonical_type_key_with_unions(ty, current_ns, &mut visiting_unions)
  }

  fn canonical_type_key_with_unions(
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

  // -------------------------------------------------------------------------
  // Subtyping, Equivalence & Join Lattice
  // -------------------------------------------------------------------------

  fn is_subtype(&self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    let mut assumed_unions = HashSet::new();
    self.is_subtype_with_assumptions(actual, expected, current_ns, &mut assumed_unions)
  }

  fn is_subtype_with_assumptions(
    &self,
    raw_actual: &CalcitTypeAnnotation,
    raw_expected: &CalcitTypeAnnotation,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    let unfolded_actual = self.unfold_raw(raw_actual, current_ns);
    let unfolded_expected = self.unfold_raw(raw_expected, current_ns);
    // A trait descriptor value (`Custom(Calcit::Trait)`) denotes the same type as `Trait(t)`.
    let as_trait_ty = |ty: Arc<CalcitTypeAnnotation>| match ty.as_ref() {
      CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
        Calcit::Trait(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
        _ => ty,
      },
      _ => ty,
    };
    let unfolded_actual = as_trait_ty(unfolded_actual);
    let unfolded_expected = as_trait_ty(unfolded_expected);
    let actual = unfolded_actual.as_ref();
    let expected = unfolded_expected.as_ref();

    if matches!(actual, CalcitTypeAnnotation::Never) {
      return true;
    }
    if matches!(expected, CalcitTypeAnnotation::Never) {
      return false;
    }
    if actual == expected {
      return true;
    }
    if let (CalcitTypeAnnotation::AssocType(ab, aa), CalcitTypeAnnotation::AssocType(eb, ea)) = (actual, expected) {
      let a_proj = CalcitTypeAnnotation::project_associated_type(ab.clone(), aa.clone());
      let e_proj = CalcitTypeAnnotation::project_associated_type(eb.clone(), ea.clone());
      if a_proj.as_ref() != actual || e_proj.as_ref() != expected {
        return self.is_subtype_with_assumptions(&a_proj, &e_proj, current_ns, assumed_unions);
      }
      return aa == ea && self.is_subtype_with_assumptions(ab, eb, current_ns, assumed_unions);
    }
    if let CalcitTypeAnnotation::AssocType(ab, aa) = actual {
      let projected = CalcitTypeAnnotation::project_associated_type(ab.clone(), aa.clone());
      if projected.as_ref() != actual {
        return self.is_subtype_with_assumptions(&projected, expected, current_ns, assumed_unions);
      }
    }
    if let CalcitTypeAnnotation::AssocType(eb, ea) = expected {
      let projected = CalcitTypeAnnotation::project_associated_type(eb.clone(), ea.clone());
      if projected.as_ref() != expected {
        return self.is_subtype_with_assumptions(actual, &projected, current_ns, assumed_unions);
      }
    }
    if contains_dynamic_shallow(actual) || contains_dynamic_shallow(expected) {
      return false;
    }

    if let (CalcitTypeAnnotation::Custom(c1), CalcitTypeAnnotation::Custom(c2)) = (actual, expected)
      && (c1 == c2
        || (matches!(c1.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
          && matches!(c2.as_ref(), Calcit::Tag(t) if t.ref_str() == "union-def")))
    {
      return true;
    }

    // Closed union subtyping (`defunion` and `try` `BranchJoin`) with coinductive cycle assumptions.
    let actual_union = self.resolve_closed_union_members(actual, current_ns);
    let expected_union = self.resolve_closed_union_members(expected, current_ns);
    match (actual_union, expected_union) {
      (Some((u1_key, u1_members)), Some((u2_key, _))) => {
        if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") && !u2_key.starts_with("BranchJoin:") {
          return true;
        }
        let pair = (u1_key, u2_key);
        if !assumed_unions.insert(pair.clone()) {
          return true;
        }
        let ok = !u1_members.is_empty()
          && u1_members
            .iter()
            .all(|m| self.is_subtype_with_assumptions(m, expected, current_ns, assumed_unions));
        assumed_unions.remove(&pair);
        return ok;
      }
      (None, Some((_, u2_members))) => {
        return u2_members
          .iter()
          .any(|m| self.is_subtype_with_assumptions(actual, m, current_ns, assumed_unions));
      }
      (Some((u1_key, u1_members)), None) => {
        // Recursive unions can cycle back to the same `(union, non-union)` pair
        // through wrappers such as `Nullable(OtherRecursiveUnion)` (e.g.
        // `SceneStateNode <: JsNullish<StateValue>` where `StateValue` contains
        // `Map<K, JsNullish<StateValue>>`). Guard coinductively just like
        // union-to-union subtyping.
        let pair = (
          u1_key,
          format!("ty:{}", self.structural_type_identity_key(&unfolded_expected, current_ns)),
        );
        if !assumed_unions.insert(pair.clone()) {
          return true;
        }
        let ok = !u1_members.is_empty()
          && u1_members
            .iter()
            .all(|m| self.is_subtype_with_assumptions(m, expected, current_ns, assumed_unions));
        assumed_unions.remove(&pair);
        return ok;
      }
      (None, None) => {}
    }

    // Closed family headers (`AnyStruct`, `AnyEnum`, `AnyFn`).
    if is_any_struct_type(expected) && (is_any_struct_type(actual) || self.resolve_struct(actual, current_ns).is_some()) {
      return true;
    }
    if is_any_enum_type(expected) && (is_any_enum_type(actual) || self.resolve_enum(actual, current_ns).is_some()) {
      return true;
    }
    if let CalcitTypeAnnotation::EnumValue(expected_def) = expected
      && is_anonymous_enum_def(expected_def)
      && !expected_def.variants().is_empty()
      && let Some((actual_def, actual_args)) = self.resolve_enum(actual, current_ns)
      && !is_anonymous_enum_def(&actual_def)
    {
      let actual_subst = build_enum_type_var_subst(&actual_def, &actual_args);
      if expected_def.variants().iter().all(|expected_variant| {
        actual_def
          .find_variant_by_name(expected_variant.tag.ref_str())
          .is_some_and(|actual_variant| {
            let expected_payloads = expected_variant.payload_types();
            let actual_payloads = actual_variant.payload_types();
            expected_payloads.len() == actual_payloads.len()
              && expected_payloads.iter().zip(actual_payloads.iter()).all(|(exp_pt, act_pt)| {
                let act_sub = substitute_enum_slot_ty(act_pt, &actual_subst);
                self.is_subtype_with_assumptions(&act_sub, exp_pt, current_ns, assumed_unions)
              })
          })
      }) {
        return true;
      }
    }
    if is_any_fn_type(expected) && (is_any_fn_type(actual) || self.resolve_to_fn(actual, current_ns).is_some()) {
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
      return a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions));
    }

    // Nominal Enum comparison (covers `EnumValue`, `Enum`, and `TypeRef`).
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      if !same_enum_identity(&e1, &e2) {
        return false;
      }
      if e1.generics().is_empty() && e2.generics().is_empty() {
        return a1.is_empty() && a2.is_empty();
      }
      return a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions));
    }

    // Nominal/external-object Trait comparison (covers `Trait`, `DynTrait`, and `TypeRef`).
    if let (Some(t1), Some(t2)) = (self.resolve_trait(actual, current_ns), self.resolve_trait(expected, current_ns)) {
      let d1 = matches!(actual, CalcitTypeAnnotation::DynTrait(_));
      let d2 = matches!(expected, CalcitTypeAnnotation::DynTrait(_));
      if d1 == d2 {
        return trait_proves_trait(&t1, &t2);
      }
    }

    match (actual, expected) {
      (CalcitTypeAnnotation::Numeric(w1), CalcitTypeAnnotation::Numeric(w2)) => w1 == w2,
      (CalcitTypeAnnotation::Numeric(_), CalcitTypeAnnotation::Number) => true,
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b))
      | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b))
      | (CalcitTypeAnnotation::Variadic(a), CalcitTypeAnnotation::Variadic(b)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(b, _)) => {
        // The origin (declared vs inferred) is provenance metadata; both denote `T | nil`.
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        self.is_subtype_with_assumptions(k1, k2, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(v1, v2, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Tuple(items1), CalcitTypeAnnotation::Tuple(items2)) => {
        items1.len() == items2.len()
          && items1
            .iter()
            .zip(items2.iter())
            .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions))
      }
      (CalcitTypeAnnotation::Tuple(items), CalcitTypeAnnotation::List(elem)) => items
        .iter()
        .all(|item| self.is_subtype_with_assumptions(item, elem, current_ns, assumed_unions)),
      (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(b, a, current_ns, assumed_unions)
      }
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
      (CalcitTypeAnnotation::Tag, CalcitTypeAnnotation::Custom(c)) => {
        matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "union-def")
          || matches!(c.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
      }
      (CalcitTypeAnnotation::Custom(c1), CalcitTypeAnnotation::Custom(c2)) => {
        c1 == c2
          || (matches!(c1.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
            && matches!(c2.as_ref(), Calcit::Tag(t) if t.ref_str() == "union-def"))
          || (matches!(c1.as_ref(), Calcit::Impl(_)) && matches!(c2.as_ref(), Calcit::Tag(t) if t.ref_str() == "impl"))
      }
      (CalcitTypeAnnotation::Fn(f1), CalcitTypeAnnotation::Fn(f2)) => self.fn_is_subtype(f1, f2, current_ns, assumed_unions),
      (CalcitTypeAnnotation::TypeVar(v1), CalcitTypeAnnotation::TypeVar(v2)) => {
        canonical_type_var_name(v1) == canonical_type_var_name(v2)
      }
      (CalcitTypeAnnotation::TypeRef(n1, args1), CalcitTypeAnnotation::TypeRef(n2, args2)) => {
        type_ref_names_match(n1, n2)
          && args1.len() == args2.len()
          && args1
            .iter()
            .zip(args2.iter())
            .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions))
      }
      (CalcitTypeAnnotation::Nil, CalcitTypeAnnotation::Nullable(_, _)) => true,
      (_, CalcitTypeAnnotation::Nullable(b, _)) => self.is_subtype_with_assumptions(actual, b, current_ns, assumed_unions),
      _ => false,
    }
  }

  fn fn_is_subtype(
    &self,
    f1: &CalcitFnTypeAnnotation,
    f2: &CalcitFnTypeAnnotation,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    // 0. Overloaded `:cases` intersection subtyping: `(C1 & ... & Cn) <: B` iff some `Ci <: B`.
    if !f1.cases.is_empty() {
      if !f2.cases.is_empty() {
        return f2
          .cases
          .iter()
          .all(|c2| f1.cases.iter().any(|c1| self.fn_is_subtype(c1, c2, current_ns, assumed_unions)));
      }
      return f1.cases.iter().any(|c1| self.fn_is_subtype(c1, f2, current_ns, assumed_unions));
    }

    // 1. Alpha-equivalence of two generic `Fn` types (`fn<'T>('T) -> 'T` vs `fn<'V>('V) -> 'V`).
    if !f1.generics.is_empty() && f1.generics.len() == f2.generics.len() {
      let mut sub1 = HashMap::new();
      let mut sub2 = HashMap::new();
      for (idx, (g1, g2)) in f1.generics.iter().zip(f2.generics.iter()).enumerate() {
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#alpha_{idx}"))));
        let b1 = canonical_type_var_name(g1);
        sub1.insert(g1.clone(), skolem.clone());
        sub1.insert(Arc::from(b1), skolem.clone());
        sub1.insert(Arc::from(format!("'{b1}")), skolem.clone());
        let b2 = canonical_type_var_name(g2);
        sub2.insert(g2.clone(), skolem.clone());
        sub2.insert(Arc::from(b2), skolem.clone());
        sub2.insert(Arc::from(format!("'{b2}")), skolem);
      }
      let mut r1 = f1.clone();
      r1.generics = Arc::new(vec![]);
      r1.arg_types = f1.arg_types.iter().map(|a| a.substitute_type_vars(&sub1)).collect();
      r1.rest_type = f1.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub1));
      r1.return_type = f1.return_type.substitute_type_vars(&sub1);
      let mut r2 = f2.clone();
      r2.generics = Arc::new(vec![]);
      r2.arg_types = f2.arg_types.iter().map(|a| a.substitute_type_vars(&sub2)).collect();
      r2.rest_type = f2.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub2));
      r2.return_type = f2.return_type.substitute_type_vars(&sub2);
      // Every `:where` obligation of the actual function must follow from the bounds the
      // expected function promises for the same skolemized variable.
      let skolem_of = |generics: &[Arc<str>], name: &str| {
        let canon = canonical_type_var_name(name);
        generics
          .iter()
          .position(|g| canonical_type_var_name(g) == canon)
          .map(|idx| Arc::<str>::from(format!("#alpha_{idx}")))
      };
      let mut skolem_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      for wb in f2.where_bounds.iter() {
        if let Some(skolem) = skolem_of(&f2.generics, &wb.name) {
          skolem_bounds.entry(skolem).or_default().extend(wb.traits.iter().cloned());
        }
      }
      for wb in f1.where_bounds.iter() {
        let Some(skolem) = skolem_of(&f1.generics, &wb.name) else {
          return false;
        };
        let skolem_ty = CalcitTypeAnnotation::TypeVar(skolem);
        if !wb
          .traits
          .iter()
          .all(|req| self.type_implements_trait(&skolem_ty, req, current_ns, &skolem_bounds))
        {
          return false;
        }
      }
      r1.where_bounds = Arc::new(vec![]);
      r2.where_bounds = Arc::new(vec![]);
      return self.fn_is_subtype(&r1, &r2, current_ns, assumed_unions);
    }

    // 2. Polymorphic `Fn` instantiating a monomorphic `Fn` expectation (e.g. `identity` or `println` passed as a callback).
    if !f1.generics.is_empty() && f2.generics.is_empty() {
      let generics = f1.generics.as_slice();
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, expected_param) in f2.arg_types.iter().enumerate() {
        if let Some(actual_tmpl) = f1.arg_types.get(idx).or(f1.rest_type.as_ref())
          && !bind_generic_vars(self, actual_tmpl, expected_param, generics, &mut bindings, current_ns)
        {
          return false;
        }
      }
      if let (Some(r1), Some(r2)) = (&f1.rest_type, &f2.rest_type)
        && !bind_generic_vars(self, r1, r2, generics, &mut bindings, current_ns)
      {
        return false;
      }
      let _ = bind_generic_vars(self, &f1.return_type, &f2.return_type, generics, &mut bindings, current_ns);
      for g in generics {
        let bare = canonical_type_var_name(g);
        bindings
          .entry(Arc::from(bare))
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
        bindings
          .entry(Arc::from(format!("'{bare}")))
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
      }
      let empty_bounds = HashMap::new();
      for wb in f1.where_bounds.iter() {
        let canon = canonical_type_var_name(&wb.name);
        if let Some(bound_ty) = bindings.get(canon).or_else(|| bindings.get(&wb.name)) {
          for req in wb.traits.iter() {
            if !self.type_implements_trait(bound_ty, req, current_ns, &empty_bounds) {
              return false;
            }
          }
        }
      }
      let mut inst = f1.clone();
      inst.generics = Arc::new(vec![]);
      inst.arg_types = f1.arg_types.iter().map(|a| a.substitute_type_vars(&bindings)).collect();
      inst.rest_type = f1.rest_type.as_ref().map(|r| r.substitute_type_vars(&bindings));
      inst.return_type = f1.return_type.substitute_type_vars(&bindings);
      return self.fn_is_subtype(&inst, f2, current_ns, assumed_unions);
    }

    if f1.generics.is_empty() && !f2.generics.is_empty() {
      // `A <: ∀T. B` iff `A <: B[T := #skolem]` for fresh skolem variables not free in `A`.
      // Allocate globally unique skolem IDs so nested higher-rank comparisons never collide.
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut sub2 = HashMap::new();
      for g2 in f2.generics.iter() {
        let skolem_id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#skolem_{skolem_id}"))));
        let b2 = canonical_type_var_name(g2);
        sub2.insert(g2.clone(), skolem.clone());
        sub2.insert(Arc::from(b2), skolem.clone());
        sub2.insert(Arc::from(format!("'{b2}")), skolem);
      }
      let mut r2 = f2.clone();
      r2.generics = Arc::new(vec![]);
      r2.where_bounds = Arc::new(vec![]);
      r2.arg_types = f2.arg_types.iter().map(|a| a.substitute_type_vars(&sub2)).collect();
      r2.rest_type = f2.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub2));
      r2.return_type = f2.return_type.substitute_type_vars(&sub2);
      return self.fn_is_subtype(f1, &r2, current_ns, assumed_unions);
    }

    // Arity follows the callable's runtime arity, so a function with optional trailing
    // parameters (e.g. `trim`) may stand in for a shorter callback contract.
    let actual_arity = f1.call_arity();
    let expected_arity = f2.call_arity();
    let arity_ok = actual_arity.min <= expected_arity.min
      && match (actual_arity.max, expected_arity.max) {
        (None, _) => true,
        (Some(a_max), Some(e_max)) => e_max <= a_max,
        (Some(_), None) => false,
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
      if !self.is_subtype_with_assumptions(expected, actual, current_ns, assumed_unions) {
        return false;
      }
    }
    let rest_ok = match (&f1.rest_type, &f2.rest_type) {
      (_, None) | (None, Some(_)) => true,
      (Some(r1), Some(r2)) => self.is_subtype_with_assumptions(r2, r1, current_ns, assumed_unions),
    };
    rest_ok && self.is_subtype_with_assumptions(&f1.return_type, &f2.return_type, current_ns, assumed_unions)
  }

  fn types_equivalent(&self, a: &CalcitTypeAnnotation, b: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    self.is_subtype(a, b, current_ns) && self.is_subtype(b, a, current_ns)
  }

  /// Expected-type-guided join ($\tau_1 \sqcup_E \tau_2$) for branches (`if` / `match`).
  ///
  /// Allows a closed `defunion` expected type (at the top level or covariantly nested
  /// inside `Option`, `Result`, `List`, `Set`, `Map`, `Tuple`, `Nullable`, or any
  /// generic nominal `Enum`/`Struct`) to witness the upper bound of heterogeneous
  /// union-member branches, without widening open family headers like `AnyStruct`.
  fn join_types_with_expected(
    &self,
    expected: &Arc<CalcitTypeAnnotation>,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    if !contains_dynamic_type(expected)
      && self.resolve_closed_union_members(expected, current_ns).is_some()
      && self.is_subtype(left, expected, current_ns)
      && self.is_subtype(right, expected, current_ns)
    {
      return Some(expected.clone());
    }
    if let Some(joined) = self.join_types(left, right, current_ns) {
      return Some(joined);
    }
    if contains_dynamic_type(expected) {
      return None;
    }

    let u_exp = self.unfold_type_alias(expected, current_ns);
    let u_left = self.unfold_type_alias(left, current_ns);
    let u_right = self.unfold_type_alias(right, current_ns);

    if let (Some((e_exp, a_exp)), Some((e1, a1)), Some((e2, a2))) = (
      self.resolve_enum(&u_exp, current_ns),
      self.resolve_enum(&u_left, current_ns),
      self.resolve_enum(&u_right, current_ns),
    ) && same_enum_identity(&e_exp, &e1)
      && same_enum_identity(&e1, &e2)
      && a_exp.len() == a1.len()
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for ((exp_arg, x), y) in a_exp.iter().zip(a1.iter()).zip(a2.iter()) {
        joined_args.push(self.join_types_with_expected(exp_arg, x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e_exp, Arc::new(joined_args))));
    }

    if let (Some((s_exp, a_exp)), Some((s1, a1)), Some((s2, a2))) = (
      self.resolve_struct(&u_exp, current_ns),
      self.resolve_struct(&u_left, current_ns),
      self.resolve_struct(&u_right, current_ns),
    ) && same_struct_identity(&s_exp, &s1)
      && same_struct_identity(&s1, &s2)
      && a_exp.len() == a1.len()
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for ((exp_arg, x), y) in a_exp.iter().zip(a1.iter()).zip(a2.iter()) {
        joined_args.push(self.join_types_with_expected(exp_arg, x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Struct(s_exp, Arc::new(joined_args))));
    }

    match (u_exp.as_ref(), u_left.as_ref(), u_right.as_ref()) {
      (CalcitTypeAnnotation::List(e_exp), CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => Some(Arc::new(
        CalcitTypeAnnotation::List(self.join_types_with_expected(e_exp, a, b, current_ns)?),
      )),
      (CalcitTypeAnnotation::Set(e_exp), CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => Some(Arc::new(
        CalcitTypeAnnotation::Set(self.join_types_with_expected(e_exp, a, b, current_ns)?),
      )),
      (CalcitTypeAnnotation::Map(k_exp, v_exp), CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        Some(Arc::new(CalcitTypeAnnotation::Map(
          self.join_types_with_expected(k_exp, k1, k2, current_ns)?,
          self.join_types_with_expected(v_exp, v1, v2, current_ns)?,
        )))
      }
      (CalcitTypeAnnotation::Tuple(t_exp), CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2))
        if t_exp.len() == t1.len() && t1.len() == t2.len() =>
      {
        let mut items = Vec::with_capacity(t1.len());
        for ((exp_slot, x), y) in t_exp.iter().zip(t1.iter()).zip(t2.iter()) {
          items.push(self.join_types_with_expected(exp_slot, x, y, current_ns)?);
        }
        Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(items))))
      }
      (CalcitTypeAnnotation::Nullable(e_exp, o_exp), CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(b, _)) => {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(
          self.join_types_with_expected(e_exp, a, b, current_ns)?,
          *o_exp,
        )))
      }
      (CalcitTypeAnnotation::Nullable(e_exp, o_exp), CalcitTypeAnnotation::Nullable(a, _), other)
      | (CalcitTypeAnnotation::Nullable(e_exp, o_exp), other, CalcitTypeAnnotation::Nullable(a, _))
        if !matches!(other, CalcitTypeAnnotation::Nil) =>
      {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(
          self.join_types_with_expected(e_exp, a, &Arc::new(other.clone()), current_ns)?,
          *o_exp,
        )))
      }
      _ => None,
    }
  }

  /// Least Upper Bound ($\tau_1 \sqcup \tau_2$) in the Typed Core subtyping lattice.
  fn join_types(
    &self,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let u_left = self.unfold_type_alias(left, current_ns);
    let u_right = self.unfold_type_alias(right, current_ns);
    if matches!(u_left.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(right.clone());
    }
    if matches!(u_right.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(left.clone());
    }
    if contains_dynamic_type(&u_left) || contains_dynamic_type(&u_right) {
      return None;
    }
    if self.is_subtype(&u_left, &u_right, current_ns) {
      return Some(right.clone());
    }
    if self.is_subtype(&u_right, &u_left, current_ns) {
      return Some(left.clone());
    }

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(&u_left, current_ns), self.resolve_struct(&u_right, current_ns))
      && same_struct_identity(&s1, &s2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Struct(s1, Arc::new(joined_args))));
    }

    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(&u_left, current_ns), self.resolve_enum(&u_right, current_ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, Arc::new(joined_args))));
    }

    if (is_any_struct_type(&u_left) && (is_any_struct_type(&u_right) || self.resolve_struct(&u_right, current_ns).is_some()))
      || (is_any_struct_type(&u_right) && self.resolve_struct(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
    }

    let left_is_adhoc_enum = self
      .resolve_enum(&u_left, current_ns)
      .is_some_and(|(e, _)| e.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/AnonymousEnum"));
    let right_is_adhoc_enum = self
      .resolve_enum(&u_right, current_ns)
      .is_some_and(|(e, _)| e.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/AnonymousEnum"));
    if left_is_adhoc_enum && right_is_adhoc_enum {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }

    if (is_any_fn_type(&u_left) && (is_any_fn_type(&u_right) || self.resolve_to_fn(&u_right, current_ns).is_some()))
      || (is_any_fn_type(&u_right) && self.resolve_to_fn(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::DynFn));
    }

    match (u_left.as_ref(), u_right.as_ref()) {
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
      (CalcitTypeAnnotation::EnumDef(_), CalcitTypeAnnotation::EnumDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(
        Calcit::Tag(EdnTag::new("enum-def")),
      )))),
      (CalcitTypeAnnotation::StructDef(_), CalcitTypeAnnotation::StructDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(
        Arc::new(Calcit::Tag(EdnTag::new("struct-def"))),
      ))),
      (CalcitTypeAnnotation::Nil, other) | (other, CalcitTypeAnnotation::Nil) => Some(match other {
        CalcitTypeAnnotation::Nullable(_, _) => Arc::new(other.clone()),
        _ => Arc::new(CalcitTypeAnnotation::Nullable(
          Arc::new(other.clone()),
          crate::calcit::NullableOrigin::Inferred,
        )),
      }),
      (CalcitTypeAnnotation::Nullable(inner, origin), other) | (other, CalcitTypeAnnotation::Nullable(inner, origin)) => {
        let joined = self.join_types(inner, &Arc::new(other.clone()), current_ns)?;
        Some(Arc::new(CalcitTypeAnnotation::Nullable(joined, *origin)))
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
    let mut visited_unions = HashSet::new();
    self.type_implements_trait_with_visited(ty, expected_trait, current_ns, type_var_bounds, &mut visited_unions)
  }

  fn type_implements_trait_with_visited(
    &self,
    raw_ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
    visited_unions: &mut HashSet<String>,
  ) -> bool {
    let unfolded = self.unfold_raw(raw_ty, current_ns);
    let ty = unfolded.as_ref();

    if matches!(ty, CalcitTypeAnnotation::Never) {
      return true;
    }
    if let CalcitTypeAnnotation::TypeVar(var_name) = ty {
      let canon = canonical_type_var_name(var_name);
      // Schema `:where` bounds may hold name-only trait stubs; use the full definition so
      // supertrait requirements (`Greeting` requires `Labeled`) are visible.
      return type_var_bounds
        .get(canon)
        .or_else(|| type_var_bounds.get(var_name))
        .is_some_and(|bounds| {
          bounds
            .iter()
            .any(|b| trait_proves_trait(&self.hydrate_trait(b, current_ns), expected_trait))
        });
    }
    if let Some((union_key, members)) = self.resolve_closed_union_members(ty, current_ns) {
      if union_key.starts_with("BranchJoin:")
        && !(matches!(expected_trait.name.ref_str(), "Debug" | "Eq" | "Hash") && is_core_trait_ref(expected_trait))
      {
        return false;
      }
      if !visited_unions.insert(union_key) {
        return true;
      }
      return !members.is_empty()
        && members
          .iter()
          .all(|m| self.type_implements_trait_with_visited(m, expected_trait, current_ns, type_var_bounds, visited_unions));
    }
    if is_any_struct_type(ty) {
      return builtin_trait_names_for_struct().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if is_any_enum_type(ty) {
      return builtin_trait_names_for_enum().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if is_any_fn_type(ty) {
      return builtin_primitive_traits(ty).contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if let Some(t) = self.resolve_trait(ty, current_ns) {
      return trait_proves_trait(&t, expected_trait)
        || (!matches!(ty, CalcitTypeAnnotation::DynTrait(_))
          && builtin_primitive_traits(&CalcitTypeAnnotation::Trait(t)).contains(&expected_trait.name.ref_str())
          && is_core_trait_ref(expected_trait));
    }
    if let CalcitTypeAnnotation::TraitSet(ts) = ty {
      return ts.iter().any(|t| trait_proves_trait(t, expected_trait));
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

  /// Resolve a (possibly name-only) trait reference to its full registered definition.
  fn hydrate_trait(&self, t: &Arc<CalcitTrait>, current_ns: &str) -> Arc<CalcitTrait> {
    if !t.requires.is_empty() {
      return t.clone();
    }
    let by_ref = t
      .definition_ref
      .as_deref()
      .and_then(|def_ref| self.traits.get(def_ref).or_else(|| CORE_STDLIB_INDEX.traits.get(def_ref)));
    let by_local_name = || {
      let local_key = format!("{current_ns}/{}", t.name);
      self.traits.get(&local_key).or_else(|| CORE_STDLIB_INDEX.traits.get(&local_key))
    };
    by_ref
      .or_else(|| if t.definition_ref.is_none() { by_local_name() } else { None })
      .cloned()
      .unwrap_or_else(|| t.clone())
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
  CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES
}

fn builtin_trait_names_for_enum() -> &'static [&'static str] {
  CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES
}

fn builtin_primitive_traits(ty: &CalcitTypeAnnotation) -> &'static [&'static str] {
  match ty {
    CalcitTypeAnnotation::List(_) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-list-impls"),
    CalcitTypeAnnotation::Tuple(slots) => {
      if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() {
        &[
          "Debug",
          "Eq",
          "Hash",
          "Countable",
          "Len",
          "Mappable",
          "Sequence",
          "Lookup",
          "Iterable",
        ]
      } else {
        &["Debug", "Eq", "Hash", "Countable", "Len"]
      }
    }
    CalcitTypeAnnotation::Map(_, _) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-map-impls"),
    CalcitTypeAnnotation::Set(_) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-set-impls"),
    CalcitTypeAnnotation::String => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-string-impls"),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-number-impls")
    }
    CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Symbol => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-text-scalar-impls")
    }
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-scalar-impls")
    }
    CalcitTypeAnnotation::Buffer => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-buffer-impls"),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => &["Debug", "Eq", "Hash"],
    CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-ref-impls")
    }
    CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::Trait(_) => {
      &["Debug", "Eq", "Hash", "Compare"]
    }
    CalcitTypeAnnotation::Custom(c)
      if matches!(
        c.as_ref(),
        Calcit::Tag(t) if matches!(t.ref_str(), "struct-def" | "enum-def" | "trait" | "impl" | "union-def")
      ) || matches!(c.as_ref(), Calcit::Impl(_))
        || matches!(c.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin") =>
    {
      &["Debug", "Eq", "Hash", "Compare"]
    }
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
  matches!(ty, CalcitTypeAnnotation::EnumValue(def) if is_anonymous_enum_def(def) && def.variants().is_empty())
}

/// `::` tuples are typed as `calcit.core/AnonymousEnum`, whose variants and payloads are open.
fn is_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
  def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/AnonymousEnum")
}

fn is_any_fn_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.open_family_name() == Some("AnyFn") || matches!(ty, CalcitTypeAnnotation::DynFn)
}

fn contains_dynamic_shallow(ty: &CalcitTypeAnnotation) -> bool {
  matches!(ty, CalcitTypeAnnotation::Dynamic)
}

/// Recursively check whether a type annotation contains `Dynamic`.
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
      if sig.cases.is_empty() {
        sig.arg_types.iter().any(|a| contains_dynamic_type(a))
          || sig.rest_type.as_deref().is_some_and(contains_dynamic_type)
          || contains_dynamic_type(&sig.return_type)
      } else {
        sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|a| contains_dynamic_type(a))
            || c.rest_type.as_deref().is_some_and(contains_dynamic_type)
            || contains_dynamic_type(&c.return_type)
        })
      }
    }
    CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
      Calcit::UnionDef(u) => u.members().iter().any(|m| contains_dynamic_type(m)),
      _ => false,
    },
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
  let mut id_generics = Vec::new();
  let mut collect_ids = |ty: &CalcitTypeAnnotation| {
    if let CalcitTypeAnnotation::TypeVar(v) = ty
      && (v.starts_with("__id_") || v.starts_with("__unused_"))
      && !id_generics.contains(v)
    {
      id_generics.push(v.clone());
    }
  };
  for p in &func.params {
    collect_ids(&p.ty);
  }
  collect_ids(&func.return_ty);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(id_generics),
    where_bounds: Arc::new(vec![]),
    arg_types: func.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: func.return_ty.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: rest_elem,
    features: Arc::new(HashSet::new()),
  })))
}

fn fn_has_static_decode_boundary(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation, f: &TypedFn) -> bool {
  let has_decode_open = env
    .resolve_to_fn(schema, ns)
    .is_some_and(|sig| sig.open_reason.0 == Some(FnOpenReason::Decode));
  has_decode_open && !contains_dynamic_type(&f.return_ty)
}

fn fn_has_verified_closed_cases(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation) -> bool {
  env.resolve_to_fn(schema, ns).is_some_and(|sig| {
    !sig.cases.is_empty()
      && sig.cases.iter().all(|c| {
        !c.arg_types.iter().any(|t| contains_dynamic_type(t))
          && !c.rest_type.as_ref().is_some_and(|t| contains_dynamic_type(t))
          && !contains_dynamic_type(&c.return_type)
      })
  })
}

fn collect_free_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<String>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => {
      out.insert(canonical_type_var_name(v).to_owned());
    }
    CalcitTypeAnnotation::List(i)
    | CalcitTypeAnnotation::Set(i)
    | CalcitTypeAnnotation::Ref(i, _)
    | CalcitTypeAnnotation::Variadic(i)
    | CalcitTypeAnnotation::Nullable(i, _) => collect_free_type_var_names(i, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_free_type_var_names(k, out);
      collect_free_type_var_names(v, out);
    }
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => {
      for item in items.iter() {
        collect_free_type_var_names(item, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for a in &sig.arg_types {
        collect_free_type_var_names(a, out);
      }
      if let Some(r) = &sig.rest_type {
        collect_free_type_var_names(r, out);
      }
      collect_free_type_var_names(&sig.return_type, out);
    }
    _ => {}
  }
}

fn specialize_trait_method_sig(method_sig: &CalcitFnTypeAnnotation, recv_ty: &Arc<CalcitTypeAnnotation>) -> CalcitFnTypeAnnotation {
  let mut self_sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  self_sub.insert(Arc::from("Self"), recv_ty.clone());
  self_sub.insert(Arc::from("'Self"), recv_ty.clone());

  let mut bound_recv_canon: Option<String> = None;
  if let Some(CalcitTypeAnnotation::TypeVar(recv_tv)) = method_sig.arg_types.first().map(AsRef::as_ref) {
    let canon = canonical_type_var_name(recv_tv).to_owned();
    self_sub.insert(recv_tv.clone(), recv_ty.clone());
    self_sub.insert(Arc::from(canon.as_str()), recv_ty.clone());
    self_sub.insert(Arc::from(format!("'{canon}")), recv_ty.clone());
    bound_recv_canon = Some(canon);
  }

  let mut out = method_sig.clone();
  if let Some(canon) = &bound_recv_canon {
    out.generics = Arc::new(
      method_sig
        .generics
        .iter()
        .filter(|g| canonical_type_var_name(g) != canon.as_str())
        .cloned()
        .collect(),
    );
    out.where_bounds = Arc::new(
      method_sig
        .where_bounds
        .iter()
        .filter(|wb| canonical_type_var_name(&wb.name) != canon.as_str())
        .cloned()
        .collect(),
    );
  }
  out.arg_types = method_sig.arg_types.iter().map(|a| a.substitute_type_vars(&self_sub)).collect();
  out.rest_type = method_sig.rest_type.as_ref().map(|r| r.substitute_type_vars(&self_sub));
  out.return_type = method_sig.return_type.substitute_type_vars(&self_sub);
  out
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
  js_target_mode: bool,
  allow_decode_dyn: bool,
}

type LocalScope = HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>;

fn push_err(errors: &mut Vec<CoreLintError>, owner: &str, kind: CoreLintErrorKind, message: impl Into<String>) {
  errors.push(CoreLintError {
    owner: owner.to_owned(),
    kind,
    message: message.into(),
    location: None,
    location_inherited: false,
  });
}

fn verify_def(
  env: &CoreLintEnv<'_>,
  ns: &str,
  owner: &str,
  def: &TypedDef,
  js_target_mode: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) {
  match &def.kind {
    TypedDefKind::StructDef(struct_def) => {
      for (field_tag, field_ty) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
        // On the JS target an untyped field is open storage, as in the JS target audit; reading it
        // still synthesizes `Dynamic` and is rejected at the use site.
        let open_js_field = js_target_mode && matches!(field_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
        if contains_dynamic_type(field_ty) && !open_js_field {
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
        // JS external-object host traits may accept open host values as method parameters,
        // matching the JS target audit, as long as the method result stays closed.
        let open_host_params_ok = js_target_mode
          && def.effects.js_ffi
          && method_ty
            .resolve_to_fn()
            .is_some_and(|sig| !contains_dynamic_type(&sig.return_type));
        if contains_dynamic_type(method_ty) && !open_host_params_ok {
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
        let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
        if let Some(origin_trait) = &impl_def.origin
          && let Some(trait_method_ty) = lookup_trait_method_type(origin_trait, method_tag.ref_str())
          && let Some(trait_fn) = env.resolve_to_fn(&trait_method_ty, ns)
        {
          for wb in trait_fn.where_bounds.iter() {
            let canon = canonical_type_var_name(&wb.name);
            type_var_bounds
              .entry(Arc::from(canon))
              .or_default()
              .extend(wb.traits.iter().cloned());
          }
        }
        let ctx = FnVerifyCtx {
          env,
          ns,
          owner: &method_owner,
          recur_target: None,
          type_var_bounds,
          js_target_mode,
          allow_decode_dyn: false,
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
              let unfolded_trait_method = env.unfold_type_alias(&trait_method_ty, ns);
              if is_any_fn_type(&unfolded_trait_method) {
                if synth_ty.as_ref().and_then(|t| env.resolve_to_fn(t, ns)).is_none() {
                  push_err(
                    errors,
                    &method_owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "impl method `{}` must synthesize a callable function for trait `{}`",
                      method_tag, origin_trait.name
                    ),
                  );
                }
              } else if let (Some(synth_fn), Some(trait_fn)) = (
                synth_ty.as_ref().and_then(|t| env.resolve_to_fn(t, ns)),
                env.resolve_to_fn(&trait_method_ty, ns),
              ) {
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
                  let recv_is_impl_generic = matches!(
                    recv_ty.as_ref(),
                    CalcitTypeAnnotation::TypeVar(v)
                      if synth_fn.generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(v))
                  );
                  let mut expected_trait_fn = if recv_is_impl_generic {
                    trait_fn.as_ref().clone()
                  } else {
                    specialize_trait_method_sig(&trait_fn, recv_ty)
                  };
                  if synth_fn.generics.is_empty() && !expected_trait_fn.generics.is_empty() {
                    let mut recv_vars = HashSet::new();
                    collect_free_type_var_names(recv_ty, &mut recv_vars);
                    if !recv_vars.is_empty() {
                      expected_trait_fn.generics = Arc::new(
                        expected_trait_fn
                          .generics
                          .iter()
                          .filter(|g| !recv_vars.contains(canonical_type_var_name(g)))
                          .cloned()
                          .collect(),
                      );
                    }
                  }
                  let synth_fn_ty = if synth_fn.generics.is_empty() && !expected_trait_fn.generics.is_empty() {
                    // An impl method lowered from the trait method schema implicitly quantifies
                    // the trait method's own type variables (e.g. `'T` in `fn<'T>(Self, 'T) -> Self`).
                    let mut quantified = synth_fn.as_ref().clone();
                    quantified.generics = expected_trait_fn.generics.clone();
                    quantified.where_bounds = expected_trait_fn.where_bounds.clone();
                    CalcitTypeAnnotation::Fn(Arc::new(quantified))
                  } else {
                    CalcitTypeAnnotation::Fn(synth_fn.clone())
                  };
                  let expected_fn_ty = CalcitTypeAnnotation::Fn(Arc::new(expected_trait_fn.clone()));
                  if !env.is_subtype(&synth_fn_ty, &expected_fn_ty, ns) {
                    if synth_fn.generics.is_empty() && expected_trait_fn.generics.is_empty() {
                      let mut reported = false;
                      for (idx, (actual_arg, expected_arg)) in
                        synth_fn.arg_types.iter().zip(expected_trait_fn.arg_types.iter()).enumerate()
                      {
                        if !env.types_equivalent(actual_arg, expected_arg, ns) {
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
                          reported = true;
                        }
                      }
                      if !env.is_subtype(&synth_fn.return_type, &expected_trait_fn.return_type, ns) {
                        push_err(
                          errors,
                          &method_owner,
                          CoreLintErrorKind::TypeMismatch,
                          format!(
                            "impl method `{}` return type `{}` does not match trait return type `{}`",
                            method_tag,
                            synth_fn.return_type.to_brief_string(),
                            expected_trait_fn.return_type.to_brief_string()
                          ),
                        );
                        reported = true;
                      }
                      if !reported {
                        push_err(
                          errors,
                          &method_owner,
                          CoreLintErrorKind::TypeMismatch,
                          format!(
                            "impl method `{}` signature `{}` does not match trait signature `{}`",
                            method_tag,
                            synth_fn_ty.to_brief_string(),
                            expected_fn_ty.to_brief_string()
                          ),
                        );
                      }
                    } else {
                      push_err(
                        errors,
                        &method_owner,
                        CoreLintErrorKind::TypeMismatch,
                        format!(
                          "impl method `{}` signature `{}` does not match trait signature `{}`",
                          method_tag,
                          synth_fn_ty.to_brief_string(),
                          expected_fn_ty.to_brief_string()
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
      let unfolded_schema = env.unfold_type_alias(&def.schema, ns);
      if let CalcitTypeAnnotation::Ref(schema_inner, _) = unfolded_schema.as_ref()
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
        js_target_mode,
        allow_decode_dyn: false,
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
        js_target_mode,
        allow_decode_dyn: false,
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
        } else if let Some(actual_ty) = synth_ty {
          let fresh_ref_ok = matches!(&expr.kind, TypedExprKind::CallProc { proc: CalcitProc::Ref, .. })
            && matches!(
              (
                env.unfold_type_alias(&actual_ty, ns).as_ref(),
                env.unfold_type_alias(&def.schema, ns).as_ref()
              ),
              (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) if env.is_subtype(a, b, ns)
            );
          if !fresh_ref_ok && !env.is_subtype(&actual_ty, &def.schema, ns) {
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
    }

    TypedDefKind::Function(func) => {
      let allow_closed_cases = js_target_mode && fn_has_verified_closed_cases(env, ns, &def.schema);
      let allow_decode_dyn = js_target_mode && (fn_has_static_decode_boundary(env, ns, &def.schema, func) || allow_closed_cases);
      let mut type_var_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      if !allow_decode_dyn && contains_dynamic_type(&def.schema) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("function schema `{}` contains unsealed `Dynamic`", def.schema.to_brief_string()),
        );
      } else if let Some(schema_fn) = env.resolve_to_fn(&def.schema, ns) {
        for bound in schema_fn.where_bounds.iter() {
          type_var_bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
        }
        if schema_fn.cases.is_empty() {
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
              if !contains_dynamic_type(&param.ty)
                && !contains_dynamic_type(schema_arg)
                && !env.types_equivalent(&param.ty, schema_arg, ns)
              {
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
              if !contains_dynamic_type(&rp.ty)
                && !contains_dynamic_type(schema_rest)
                && !env.types_equivalent(&rp.ty, &expected_rest_list, ns)
                && !env.types_equivalent(&rp.ty, schema_rest, ns)
              {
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
            if !contains_dynamic_type(&func.return_ty)
              && !contains_dynamic_type(&schema_fn.return_type)
              && !env.types_equivalent(&func.return_ty, &schema_fn.return_type, ns)
            {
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
        } else {
          for (case_idx, case_sig) in schema_fn.cases.iter().enumerate() {
            if func.params.len() != case_sig.arg_types.len() || func.rest_param.is_some() != case_sig.rest_type.is_some() {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::ArityMismatch,
                format!(
                  "function parameter count ({}, rest={}) disagrees with declared `:cases` #{case_idx} ({}, rest={})",
                  func.params.len(),
                  func.rest_param.is_some(),
                  case_sig.arg_types.len(),
                  case_sig.rest_type.is_some()
                ),
              );
              continue;
            }
            for (idx, (param, case_arg)) in func.params.iter().zip(case_sig.arg_types.iter()).enumerate() {
              if !contains_dynamic_type(&param.ty) && !contains_dynamic_type(case_arg) && !env.is_subtype(case_arg, &param.ty, ns) {
                push_err(
                  errors,
                  owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "parameter `{}` (#{idx}) has type `{}`, which cannot accept `:cases` #{case_idx} argument `{}`",
                    param.sym,
                    param.ty.to_brief_string(),
                    case_arg.to_brief_string()
                  ),
                );
              }
            }
            if !contains_dynamic_type(&func.return_ty)
              && !contains_dynamic_type(&case_sig.return_type)
              && !env.is_subtype(&func.return_ty, &case_sig.return_type, ns)
            {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "function return_ty `{}` disagrees with `:cases` #{case_idx} return type `{}`",
                  func.return_ty.to_brief_string(),
                  case_sig.return_type.to_brief_string()
                ),
              );
            }
            if !matches!(func.export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
              let mut case_bounds = type_var_bounds.clone();
              for bound in case_sig.where_bounds.iter() {
                case_bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
              }
              let mut case_scope = LocalScope::new();
              for (param, case_arg) in func.params.iter().zip(case_sig.arg_types.iter()) {
                set_narrowed_local(&mut case_scope, &param.sym, param.idx, case_arg.clone());
              }
              if let (Some(rp), Some(case_rest)) = (&func.rest_param, &case_sig.rest_type) {
                set_narrowed_local(
                  &mut case_scope,
                  &rp.sym,
                  rp.idx,
                  Arc::new(CalcitTypeAnnotation::List(case_rest.clone())),
                );
              }
              let case_ctx = FnVerifyCtx {
                env,
                ns,
                owner,
                recur_target: Some(func),
                type_var_bounds: case_bounds,
                js_target_mode,
                allow_decode_dyn,
              };
              let mut case_errors = Vec::new();
              let mut case_ret = Some(Arc::new(CalcitTypeAnnotation::Unit));
              for expr in &func.body {
                case_ret = verify_expr_in_case(&case_ctx, expr, &case_scope, report, &mut case_errors);
              }
              if let Some(actual_case_ret) = case_ret
                && !contains_dynamic_type(&actual_case_ret)
                && !contains_dynamic_type(&case_sig.return_type)
                && !env.is_subtype(&actual_case_ret, &case_sig.return_type, ns)
              {
                push_err(
                  errors,
                  owner,
                  CoreLintErrorKind::TypeMismatch,
                  format!(
                    "`:cases` #{case_idx} body synthesizes `{}`, expected `{}`",
                    actual_case_ret.to_brief_string(),
                    case_sig.return_type.to_brief_string()
                  ),
                );
              }
              errors.extend(case_errors);
            }
          }
        }
      }

      let outer_scope = LocalScope::new();
      let _ = verify_typed_fn(
        env,
        ns,
        owner,
        func,
        &outer_scope,
        type_var_bounds,
        js_target_mode,
        allow_decode_dyn,
        allow_closed_cases,
        report,
        errors,
      );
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
  js_target_mode: bool,
  allow_decode_dyn: bool,
  allow_dyn_return: bool,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  report.functions_checked += 1;
  let mut scope = outer_scope.clone();
  let mut seen_params = HashSet::new();

  for param in func.params.iter().chain(func.rest_param.iter()) {
    if !allow_decode_dyn && contains_dynamic_type(&param.ty) {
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
    scope.remove(&(Arc::from(format!("#narrowed:{}", param.sym)), param.idx));
    scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", param.sym)), param.idx));
    scope.insert((param.sym.clone(), param.idx), param.ty.clone());
  }

  if !allow_dyn_return && contains_dynamic_type(&func.return_ty) {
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
    return None;
  }

  if matches!(func.export_kind, TypedExportKind::JsFfi { .. }) {
    if !js_target_mode {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::JsHostBoundary,
        "`:ffi :js` function definition belongs to `:js-ffi` and is rejected in portable Static Core",
      );
    }
    return None;
  }

  let ctx = FnVerifyCtx {
    env,
    ns,
    owner,
    recur_target: Some(func),
    type_var_bounds,
    js_target_mode,
    allow_decode_dyn,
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

  if let Some(actual_ret) = &body_synth
    && !contains_dynamic_type(&func.return_ty)
    && !env.is_subtype(actual_ret, &func.return_ty, ns)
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
  body_synth
}

// ---------------------------------------------------------------------------
// Bottom-Up Expression Synthesis & Preservation Verification
// ---------------------------------------------------------------------------

/// Evaluates a runtime type predicate on a statically typed local when checking a single `:cases`
/// specialization, pruning branches that are statically dead for that case's argument types.
fn eval_static_type_predicate(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> Option<bool> {
  match &cond.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => eval_static_type_predicate(ctx, &args[0], scope).map(|b| !b),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => {
      eval_static_type_predicate(ctx, &args[0], scope).map(|b| !b)
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEquals,
      args,
    } if args.len() == 2 => {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::TypeOf,
        args: typeof_args,
      } = &args[0].kind
        && let Some(TypedExprKind::Local { sym, idx }) = typeof_args.first().map(|e| &e.kind)
        && let TypedExprKind::Literal(TypedLiteral::Tag(t)) = &args[1].kind
        && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
      {
        return static_type_matches_tag(ctx.env, bound_ty, ctx.ns, t.ref_str());
      }
      None
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && args.len() == 1 => {
      let TypedExprKind::Local { sym, idx } = &args[0].kind else {
        return None;
      };
      let bound_ty = scope.get(&(sym.clone(), *idx))?;
      let tag = match callee_def.as_ref() {
        "list?" => "list",
        "string?" => "string",
        "number?" => "number",
        "map?" => "map",
        "set?" => "set",
        "nil?" => "nil",
        "bool?" => "bool",
        "tag?" => "tag",
        "symbol?" => "symbol",
        "fn?" => "fn",
        _ => return None,
      };
      static_type_matches_tag(ctx.env, bound_ty, ctx.ns, tag)
    }
    TypedExprKind::CallProc { proc, args } if args.len() == 1 => {
      let TypedExprKind::Local { sym, idx } = &args[0].kind else {
        return None;
      };
      let bound_ty = scope.get(&(sym.clone(), *idx))?;
      let tag = match proc {
        CalcitProc::ListQuestion => "list",
        CalcitProc::StringQuestion => "string",
        CalcitProc::NumberQuestion => "number",
        CalcitProc::MapQuestion => "map",
        CalcitProc::SetQuestion => "set",
        CalcitProc::NilQuestion => "nil",
        CalcitProc::BoolQuestion => "bool",
        CalcitProc::TagQuestion => "tag",
        CalcitProc::SymbolQuestion => "symbol",
        CalcitProc::FnQuestion => "fn",
        _ => return None,
      };
      static_type_matches_tag(ctx.env, bound_ty, ctx.ns, tag)
    }
    _ => None,
  }
}

fn static_type_matches_tag(env: &CoreLintEnv<'_>, ty: &Arc<CalcitTypeAnnotation>, ns: &str, expected_tag: &str) -> Option<bool> {
  let u = env.unfold_type_alias(ty, ns);
  let actual_tag = match u.as_ref() {
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => "list",
    CalcitTypeAnnotation::String => "string",
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "number",
    CalcitTypeAnnotation::Map(_, _) => "map",
    CalcitTypeAnnotation::Set(_) => "set",
    CalcitTypeAnnotation::Nil => "nil",
    CalcitTypeAnnotation::Bool => "bool",
    CalcitTypeAnnotation::Tag => "tag",
    CalcitTypeAnnotation::Symbol => "symbol",
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => "fn",
    CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) => "struct",
    CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) => "enum",
    _ => return None,
  };
  Some(actual_tag == expected_tag)
}

fn verify_expr_in_case(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &expr.kind
    && let Some(decided) = eval_static_type_predicate(ctx, cond, scope)
  {
    let (then_scope, else_scope) = narrow_scopes_for_if(ctx, cond, scope);
    return if decided {
      verify_expr_in_case(ctx, then_branch, &then_scope, report, errors)
    } else {
      verify_expr_in_case(ctx, else_branch, &else_scope, report, errors)
    };
  }
  verify_expr(ctx, expr, scope, report, errors)
}

fn verify_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let err_start = errors.len();
  let result = verify_expr_inner(ctx, expr, scope, report, errors);
  let direct_loc = expr.location.as_deref().filter(|loc| !loc.coord.is_empty());
  if let Some(loc) = direct_loc {
    for err in &mut errors[err_start..] {
      if err.location.is_none() {
        err.location = Some(loc.clone());
      }
    }
  } else {
    for err in &mut errors[err_start..] {
      if err.location.is_none() {
        err.location_inherited = true;
      }
    }
  }
  result
}

fn verify_expr_inner(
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

  if !ctx.allow_decode_dyn && contains_dynamic_type(&expr.ty) {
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
      if !scope.contains_key(&(Arc::from(format!("#narrowed:{sym}")), *idx)) {
        check_node_annotation(ctx, &format!("local `{sym}`"), &expr.ty, bound_ty, false, errors);
      }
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
      if !ctx.allow_decode_dyn && contains_dynamic_type(&binding.ty) {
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
      let unannotated_decode_let = ctx.allow_decode_dyn && matches!(binding.ty.as_ref(), CalcitTypeAnnotation::Never);
      if let Some(actual_init) = &init_ty
        && !contains_dynamic_type(&binding.ty)
        && !unannotated_decode_let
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
      inner_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
      inner_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
      let excl_prefix = format!("#union_excluded:{}:", binding.sym);
      inner_scope.retain(|(k, i), _| !(*i == binding.idx && k.starts_with(&excl_prefix)));
      let proven_diverging_fn = init_ty
        .as_ref()
        .and_then(|ty| env.resolve_to_fn(ty, ns))
        .is_some_and(|sig| matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never));
      let scope_binding_ty = if unannotated_decode_let && let Some(actual_init) = &init_ty {
        actual_init.clone()
      } else if (proven_diverging_fn
        || matches!(
          binding.ty.as_ref(),
          CalcitTypeAnnotation::Custom(c)
            if matches!(c.as_ref(), Calcit::Tag(t) if matches!(t.ref_str(), "trait" | "struct-def" | "enum-def" | "impl"))
        ))
        && let Some(actual_init) = &init_ty
        && !contains_dynamic_type(actual_init)
        && env.is_subtype(actual_init, &binding.ty, ns)
      {
        actual_init.clone()
      } else {
        binding.ty.clone()
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), scope_binding_ty);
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
      let (then_scope, else_scope) = narrow_scopes_for_if(ctx, cond, scope);
      let then_ty = verify_expr(ctx, then_branch, &then_scope, report, errors);
      let else_ty = verify_expr(ctx, else_branch, &else_scope, report, errors);
      let (Some(t1), Some(t2)) = (then_ty, else_ty) else {
        return None;
      };
      let Some(joined) = join_branches_with_decode_fallback(ctx, &expr.ty, &t1, &t2) else {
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
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&joined, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(joined)
      }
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
      let inline_try_body = callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch";
      let checked_js_conversion = ctx.js_target_mode
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !contains_dynamic_type(&expr.ty);
      let arg_tys = args
        .iter()
        .enumerate()
        .map(|(idx, arg)| {
          // JS emits this synthetic thunk in the enclosing function's control-flow scope.
          if inline_try_body
            && idx == 0
            && let TypedExprKind::Lambda(body) = &arg.kind
            && body.params.is_empty()
            && body.rest_param.is_none()
            && let [expression] = body.body.as_slice()
          {
            report.expressions_checked += 1;
            let actual = verify_expr(ctx, expression, scope, report, errors)?;
            check_node_annotation(ctx, "inlined try body", &body.return_ty, &actual, true, errors);
            let thunk = fn_type_from_typed_fn(body);
            check_node_annotation(ctx, "inlined try thunk", &arg.ty, &thunk, false, errors);
            return Some(thunk);
          }
          if checked_js_conversion
            && idx == 0
            && let TypedExprKind::JsHostBoundary(
              op @ (crate::typed_ir::TypedJsHostOp::ToCalcitData { .. } | crate::typed_ir::TypedJsHostOp::ExtractCirruEdn { .. }),
            ) = &arg.kind
          {
            report.expressions_checked += 1;
            let mut valid = true;
            op.for_each_child(|child| {
              valid &= verify_expr(ctx, child, scope, report, errors).is_some();
            });
            return valid.then(|| Arc::new(CalcitTypeAnnotation::Dynamic));
          }
          verify_expr(ctx, arg, scope, report, errors)
        })
        .collect::<Option<Vec<_>>>()?;
      let label = format!("direct call `{callee_ns}/{callee_def}`");
      let ret_ty = verify_direct_call(
        ctx,
        callee_ns,
        callee_def,
        CallLintArgs {
          raw_args: Some(args),
          arg_tys: &arg_tys,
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
      let ret_ty = if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ret_ty
      };
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallDynamic { callee, args } => {
      let callee_ty = verify_expr(ctx, callee, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let unfolded_callee = env.unfold_type_alias(&callee_ty, ns);
      let is_narrowed_open_fn_callee = matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::DynFn)
        && matches!(
          &callee.kind,
          TypedExprKind::Local { sym, idx }
            if scope.contains_key(&(Arc::from(format!("#narrowed_open_fn:{sym}")), *idx))
        );
      if ctx.allow_decode_dyn
        && (matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (ctx.js_target_mode && matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::JsObject))
          || is_narrowed_open_fn_callee)
      {
        if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        // An open or host-module callee at an authorized decode boundary yields an open result.
        return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
      }

      let Some(fn_sig) = env.resolve_to_fn(&callee_ty, ns) else {
        let is_js_host_callee = matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::JsObject)
          || env
            .resolve_struct(unfolded_callee.as_ref(), ns)
            .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"));
        let msg = if is_js_host_callee {
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}` (narrow JS host functions with `js-cast` / `try-js-cast` to a closed `Fn` signature inside a `:features :js-ffi` adapter, or declare a `defexternal` host trait / `:ffi :js` binding)",
            callee_ty.to_brief_string()
          )
        } else {
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}`",
            callee_ty.to_brief_string()
          )
        };
        push_err(errors, owner, CoreLintErrorKind::TypeMismatch, msg);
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
      let ret_ty = if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ret_ty
      };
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
      let Some(method_sig) = env.resolve_to_fn(&method_ty, ns) else {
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

      let mut specialized_sig = specialize_trait_method_sig(&method_sig, &recv_ty);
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

      let struct_owner_ns = def
        .definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("");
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
          let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, struct_owner_ns);
          bind_generic_vars(env, &qual_tmpl, val_ty, &def.generics, &mut generic_bindings, ns);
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
          let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, struct_owner_ns);
          let expected_ty = qual_tmpl.substitute_type_vars(&generic_bindings);
          let open_js_field = ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
          if !open_js_field && !env.is_subtype(val_ty, &expected_ty, ns) {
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

      let struct_owner_ns = struct_def
        .definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("");
      let raw_field_ty = env.qualify_type_refs_in_ns(struct_def.field_types.get(expected_idx)?, struct_owner_ns);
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
      let unfolded_target = env.unfold_type_alias(&target_ty, ns);
      if ctx.allow_decode_dyn && is_any_struct_type(&unfolded_target) {
        for upd in updates {
          let _ = verify_expr(ctx, &upd.value, scope, report, errors);
        }
        return Some(target_ty);
      }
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
          let struct_owner_ns = struct_def
            .definition_ref
            .as_deref()
            .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
            .unwrap_or("");
          let qual_field_ty = env.qualify_type_refs_in_ns(raw_field_ty, struct_owner_ns);
          let expected_ty = if bindings.is_empty() {
            qual_field_ty
          } else {
            qual_field_ty.substitute_type_vars(&bindings)
          };
          let open_js_field = ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
          if !open_js_field && !env.is_subtype(&actual_val_ty, &expected_ty, ns) {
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

      // `::` tuples build `calcit.core/AnonymousEnum` values whose variants and payload counts
      // are open; only require every payload to synthesize a closed static type.
      if is_anonymous_enum_def(def) {
        let resolved_payloads: Vec<Arc<CalcitTypeAnnotation>> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
        for (idx, payload_ty) in resolved_payloads.iter().enumerate() {
          if !ctx.allow_decode_dyn && contains_dynamic_type(payload_ty) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::DynamicLeakage,
              format!(
                "anonymous enum `:{variant}` payload #{idx} has unsealed dynamic type `{}`",
                payload_ty.to_brief_string()
              ),
            );
          }
        }
        let annotated_is_adhoc = env.resolve_enum(&expr.ty, ns).is_some_and(|(e, _)| is_anonymous_enum_def(&e));
        return Some(if annotated_is_adhoc && !contains_dynamic_type(&expr.ty) {
          expr.ty.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::EnumValue(def.clone()))
        });
      }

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

      let enum_owner_ns = def
        .definition_ref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("")
        .to_owned();
      let resolved_payloads: Vec<Arc<CalcitTypeAnnotation>> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
      let generic_names: Vec<Arc<str>> = def.generics().to_vec();
      let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

      for (expected_tmpl, actual_payload) in var_def.payload_types().iter().zip(resolved_payloads.iter()) {
        let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, &enum_owner_ns);
        bind_generic_vars(env, &qual_tmpl, actual_payload, &generic_names, &mut generic_bindings, ns);
      }

      for (idx, (expected_tmpl, actual_payload)) in var_def.payload_types().iter().zip(resolved_payloads.iter()).enumerate() {
        let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, &enum_owner_ns);
        let expected_ty = qual_tmpl.substitute_type_vars(&generic_bindings);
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
      if !ctx.allow_decode_dyn && contains_dynamic_type(elem_ty) {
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
      // `assert-type ([] :id 1) (Tuple Tag Number)` lowers as a `ListLiteral` whose `expr.ty` (or unfolded alias) is `Tuple`.
      let unfolded_expr_ty = env.unfold_type_alias(&expr.ty, ns);
      if let CalcitTypeAnnotation::Tuple(tuple_slots) = unfolded_expr_ty.as_ref()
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
      let expanded = env.unfold_type_alias(&tuple_ty, ns);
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
      if !ctx.allow_decode_dyn && contains_dynamic_type(elem_ty) {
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
      if !ctx.allow_decode_dyn && (contains_dynamic_type(key_ty) || contains_dynamic_type(val_ty)) {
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
      let effective_val_ty = if !contains_dynamic_type(&value.ty) && env.is_subtype(&val_ty, &value.ty, ns) {
        &value.ty
      } else {
        &val_ty
      };
      match env.canonical_type_key(effective_val_ty, ns) {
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

      match env.canonical_type_key(target_ty, ns) {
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
      let lambda_allow_decode = ctx.allow_decode_dyn || (ctx.js_target_mode && fn_has_static_decode_boundary(env, ns, &expr.ty, func));
      let mut lambda_bounds = ctx.type_var_bounds.clone();
      let expr_fn_sig = env.resolve_to_fn(&expr.ty, ns);
      if let Some(sig) = &expr_fn_sig {
        for bound in sig.where_bounds.iter() {
          lambda_bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
        }
      }
      let body_type = verify_typed_fn(
        env,
        ns,
        &lambda_owner,
        func,
        scope,
        lambda_bounds,
        ctx.js_target_mode,
        lambda_allow_decode,
        ctx.allow_decode_dyn,
        report,
        errors,
      );
      let mut synth = fn_type_from_typed_fn(func);
      if let Some(body_type) = body_type
        && matches!(body_type.as_ref(), CalcitTypeAnnotation::Never)
        && let CalcitTypeAnnotation::Fn(sig) = synth.as_ref()
      {
        let mut narrowed = sig.as_ref().clone();
        narrowed.return_type = body_type;
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(narrowed)));
      }

      // A first-class builtin proc lowers to a lambda forwarding every parameter to the proc;
      // it accepts the proc's runtime arity (e.g. `trim` with an optional trailing argument).
      if let Some(arity) = proc_forwarder_arity(func)
        && let CalcitTypeAnnotation::Fn(synth_sig) = synth.as_ref()
      {
        let mut widened = synth_sig.as_ref().clone();
        widened.runtime_arity = Some(arity);
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(widened)));
      }
      if let Some(annot_sig) = &expr_fn_sig
        && !annot_sig.generics.is_empty()
        && let CalcitTypeAnnotation::Fn(synth_sig) = synth.as_ref()
      {
        let mut enriched = synth_sig.as_ref().clone();
        enriched.generics = annot_sig.generics.clone();
        enriched.where_bounds = annot_sig.where_bounds.clone();
        enriched.features = annot_sig.features.clone();
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(enriched)));
      }
      if !lambda_allow_decode {
        check_node_annotation(ctx, "lambda", &expr.ty, &synth, false, errors);
      }
      Some(synth)
    }

    TypedExprKind::ResetRef { target, value } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      let unfolded_target = env.unfold_type_alias(&target_ty, ns);
      if matches!(unfolded_target.as_ref(), CalcitTypeAnnotation::Never)
        || matches!(env.unfold_type_alias(&val_ty, ns).as_ref(), CalcitTypeAnnotation::Never)
      {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        check_node_annotation(ctx, "`reset!`", &expr.ty, &never, true, errors);
        return Some(never);
      }
      match unfolded_target.as_ref() {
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
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&val_ty, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(val_ty)
      }
    }

    TypedExprKind::JsHostBoundary(op) => {
      if !ctx.js_target_mode {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::JsHostBoundary,
          "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
        );
      }
      op.for_each_child(|child| {
        let _ = verify_expr(ctx, child, scope, report, errors);
      });
      if ctx.js_target_mode && (!contains_dynamic_type(&expr.ty) || ctx.allow_decode_dyn) {
        Some(expr.ty.clone())
      } else {
        None
      }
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
  // A diverging scrutinee (e.g. `raise` or an uninhabited payload) makes every arm unreachable.
  if matches!(env.unfold_type_alias(&scrut_ty, ns).as_ref(), CalcitTypeAnnotation::Never) {
    for arm in arms {
      let mut arm_scope = scope.clone();
      if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
        for binding in bindings {
          arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
        }
      }
      let _ = verify_expr(ctx, &arm.body, &arm_scope, report, errors);
    }
    return Some(Arc::new(CalcitTypeAnnotation::Never));
  }
  let unfolded_scrut = env.unfold_type_alias(&scrut_ty, ns);
  let is_open_enum_scrut = is_any_enum_type(&unfolded_scrut)
    || matches!(
      unfolded_scrut.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if args.is_empty() && matches!(name.as_ref(), "calcit.core/AnonymousEnum" | "AnonymousEnum")
    );
  let Some((resolved_enum, enum_type_args)) = env.resolve_enum(&scrut_ty, ns).or_else(|| {
    is_open_enum_scrut.then(|| {
      let anon = env
        .lookup_enum_by_name("calcit.core/AnonymousEnum", ns)
        .unwrap_or_else(crate::calcit::internal_anonymous_enum_def);
      (anon, vec![])
    })
  }) else {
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
    && !(is_anonymous_enum_def(explicit_def) && is_anonymous_enum_def(&resolved_enum))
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

  let is_open_adhoc_enum = is_anonymous_enum_def(&resolved_enum);

  let mut covered_variants: HashSet<EdnTag> = HashSet::new();
  let mut covered_open_variants: HashSet<(EdnTag, usize)> = HashSet::new();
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
        let known_idx = resolved_enum.variants().iter().position(|v| v.tag == *tag);
        let Some(expected_idx) = known_idx.filter(|_| !is_open_adhoc_enum) else {
          if is_open_adhoc_enum {
            if !covered_open_variants.insert((tag.clone(), bindings.len())) {
              push_err(
                errors,
                owner,
                CoreLintErrorKind::InvalidMatch,
                format!(
                  "duplicate `match` arm for variant `:{tag}` (arity {}) on enum `{}`",
                  bindings.len(),
                  resolved_enum.name()
                ),
              );
            }
            if known_idx.is_some_and(|k| resolved_enum.variants()[k].payload_types().len() == bindings.len()) {
              covered_variants.insert(tag.clone());
            }
            for binding in bindings {
              if !ctx.allow_decode_dyn && contains_dynamic_type(&binding.ty) {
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
              arm_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
              arm_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
              arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
            }
            if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
              joined_arm_ty = match joined_arm_ty {
                None => Some(arm_ty),
                Some(prev) => match join_branches_with_decode_fallback(ctx, &expr.ty, &prev, &arm_ty) {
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
            if !ctx.allow_decode_dyn {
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
          } else {
            let enum_owner_ns = resolved_enum
              .definition_ref()
              .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
              .unwrap_or("")
              .to_owned();
            let qual_payload_ty = env.qualify_type_refs_in_ns(raw_payload_ty, &enum_owner_ns);
            let expected_b_ty = if generic_bindings.is_empty() {
              qual_payload_ty
            } else {
              qual_payload_ty.substitute_type_vars(&generic_bindings)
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
          arm_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
          arm_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
          arm_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
        }
      }
    }

    if let Some(arm_ty) = verify_expr(ctx, &arm.body, &arm_scope, report, errors) {
      joined_arm_ty = match joined_arm_ty {
        None => Some(arm_ty),
        Some(prev) => match join_branches_with_decode_fallback(ctx, &expr.ty, &prev, &arm_ty) {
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
  if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
    Some(expr.ty.clone())
  } else {
    Some(synth)
  }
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
    if !ctx.allow_decode_dyn {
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
    }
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

fn set_narrowed_local(scope: &mut LocalScope, sym: &Arc<str>, idx: u16, narrowed_ty: Arc<CalcitTypeAnnotation>) {
  scope.remove(&(Arc::from(format!("#narrowed_open_fn:{sym}")), idx));
  scope.insert((sym.clone(), idx), narrowed_ty);
  scope.insert((Arc::from(format!("#narrowed:{sym}")), idx), Arc::new(CalcitTypeAnnotation::Bool));
}

fn extract_def_ref_pair(expr: &TypedExpr) -> Option<(String, String)> {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => Some((ns.to_string(), def.to_string())),
    TypedExprKind::TypeValue(TypedTypeValue::StructDef(s)) => s
      .definition_ref
      .as_deref()
      .and_then(|r| r.split_once('/').map(|(n, d)| (n.to_owned(), d.to_owned()))),
    TypedExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => e
      .definition_ref()
      .and_then(|r| r.split_once('/').map(|(n, d)| (n.to_owned(), d.to_owned()))),
    _ => None,
  }
}

/// Data-shape JSON emitted for the `FfiResource` union member guard
/// (`result:ok? (try-decode-map-as v 'FfiResource)`).
const FFI_RESOURCE_SHAPE_JSON: &str = r#"{"root":0,"nodes":[{"k":"ffi_resource"}]}"#;

/// Narrow a primitive runtime predicate (`number?`, `string?`, ...): pick the unique matching union
/// member, or narrow a type variable (and `Dynamic` at a decode boundary) to the primitive itself.
fn narrow_primitive_guard<F>(
  ctx: &FnVerifyCtx<'_, '_>,
  bound_ty: &CalcitTypeAnnotation,
  primitive: CalcitTypeAnnotation,
  pred: F,
) -> Option<Arc<CalcitTypeAnnotation>>
where
  F: Fn(&CalcitTypeAnnotation) -> bool,
{
  find_union_member_by_kind(ctx.env, bound_ty, ctx.ns, pred).or_else(|| match ctx.env.unfold_raw(bound_ty, ctx.ns).as_ref() {
    CalcitTypeAnnotation::TypeVar(_) => Some(Arc::new(primitive)),
    CalcitTypeAnnotation::Dynamic if ctx.allow_decode_dyn => Some(Arc::new(primitive)),
    _ => None,
  })
}

fn find_union_member_by_kind<F>(
  env: &CoreLintEnv<'_>,
  bound_ty: &CalcitTypeAnnotation,
  current_ns: &str,
  pred: F,
) -> Option<Arc<CalcitTypeAnnotation>>
where
  F: Fn(&CalcitTypeAnnotation) -> bool,
{
  let unfolded = env.unfold_raw(bound_ty, current_ns);
  let CalcitTypeAnnotation::TypeRef(name, args) = unfolded.as_ref() else {
    return None;
  };
  if !args.is_empty() {
    return None;
  }
  let (_, members) = env.resolve_union_members_flat(name, current_ns)?;
  let unfolded_members: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> =
    members.into_iter().map(|m| (env.unfold_type_alias(&m, current_ns), m)).collect();
  // A member whose runtime shape may overlap any guard makes every narrowing ambiguous.
  if unfolded_members.iter().any(|(um, _)| {
    matches!(
      um.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::DynTrait(_) | CalcitTypeAnnotation::Any
    )
  }) {
    return None;
  }
  // Narrow only when exactly one distinct member matches the runtime guard.
  let mut found: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  for (um, m) in unfolded_members {
    if pred(&um) && !found.iter().any(|f| env.types_equivalent(f, &m, current_ns)) {
      found.push(m);
    }
  }
  if found.len() == 1 { found.pop() } else { None }
}

fn apply_union_complement_narrowing(
  env: &CoreLintEnv<'_>,
  current_ns: &str,
  base_scope: &LocalScope,
  then_scope: &LocalScope,
  else_scope: &mut LocalScope,
) {
  let mut narrowed_vars = Vec::new();
  for (key, idx) in then_scope.keys() {
    let Some(sym) = key.strip_prefix("#narrowed:") else {
      continue;
    };
    let sym_arc: Arc<str> = Arc::from(sym);
    if else_scope.contains_key(&(key.clone(), *idx)) {
      continue;
    }
    let Some(bound_ty) = base_scope.get(&(sym_arc.clone(), *idx)) else {
      continue;
    };
    let Some(matched_ty) = then_scope.get(&(sym_arc.clone(), *idx)) else {
      continue;
    };
    if env.types_equivalent(bound_ty, matched_ty, current_ns) {
      continue;
    }
    narrowed_vars.push((sym_arc, *idx, bound_ty.clone(), matched_ty.clone()));
  }

  for (sym, idx, bound_ty, matched_ty) in narrowed_vars {
    let unfolded = env.unfold_raw(&bound_ty, current_ns);
    let CalcitTypeAnnotation::TypeRef(name, args) = unfolded.as_ref() else {
      continue;
    };
    if !args.is_empty() {
      continue;
    }
    let Some((_, members)) = env.resolve_union_members_flat(name, current_ns) else {
      continue;
    };
    let unfolded_members: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> =
      members.into_iter().map(|m| (env.unfold_type_alias(&m, current_ns), m)).collect();
    if unfolded_members.iter().any(|(um, _)| {
      matches!(
        um.as_ref(),
        CalcitTypeAnnotation::Dynamic
          | CalcitTypeAnnotation::TypeVar(_)
          | CalcitTypeAnnotation::DynTrait(_)
          | CalcitTypeAnnotation::Any
      )
    }) {
      continue;
    }
    let prefix = format!("#union_excluded:{sym}:");
    let mut excluded: Vec<Arc<CalcitTypeAnnotation>> = else_scope
      .iter()
      .filter(|((k, i), _)| *i == idx && k.starts_with(&prefix))
      .map(|(_, ty)| ty.clone())
      .collect();
    let next_index = excluded.len();
    excluded.push(matched_ty.clone());
    else_scope.insert((Arc::from(format!("{prefix}{next_index}")), idx), matched_ty);

    let mut remaining: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
    for (_, m) in unfolded_members {
      if !excluded.iter().any(|ex| env.types_equivalent(ex, &m, current_ns))
        && !remaining.iter().any(|r| env.types_equivalent(r, &m, current_ns))
      {
        remaining.push(m);
      }
    }
    if remaining.len() == 1 {
      set_narrowed_local(else_scope, &sym, idx, remaining.pop().expect("single remaining member"));
    }
  }
}

fn narrow_scopes_for_if(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  let (then_scope, mut else_scope) = narrow_scopes_for_if_inner(ctx, cond, scope);
  apply_union_complement_narrowing(ctx.env, ctx.ns, scope, &then_scope, &mut else_scope);
  (then_scope, else_scope)
}

fn narrow_scopes_for_if_inner(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> (LocalScope, LocalScope) {
  let mut then_scope = scope.clone();
  let mut else_scope = scope.clone();
  let env = ctx.env;
  let ns = ctx.ns;

  // 0. Negated guard (`not P`): swap narrowed `then` and `else` environments.
  match &cond.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => {
      let (inner_then, inner_else) = narrow_scopes_for_if(ctx, &args[0], scope);
      return (inner_else, inner_then);
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => {
      let (inner_then, inner_else) = narrow_scopes_for_if(ctx, &args[0], scope);
      return (inner_else, inner_then);
    }
    _ => {}
  }

  // 1. Compound union nominal guards lowered by `union_types.rs`:
  //    `(if (&struct? v) (&struct:matches? v TargetStruct) false)`
  //    `(if (&enum? v) (&= (&enum:definition v) (Option :some TargetEnum)) false)`
  if let TypedExprKind::If {
    cond: outer_cond,
    then_branch: inner_cond,
    else_branch,
  } = &cond.kind
    && matches!(&else_branch.kind, TypedExprKind::Literal(TypedLiteral::Bool(false)))
  {
    if let TypedExprKind::CallProc {
      proc: CalcitProc::StructQuestion,
      args,
    } = &outer_cond.kind
      && let Some(TypedExprKind::Local { sym, idx }) = args.first().map(|e| &e.kind)
      && let TypedExprKind::CallProc {
        proc: CalcitProc::NativeStructMatches,
        args: inner_args,
      } = &inner_cond.kind
      && inner_args.len() == 2
      && matches!(&inner_args[0].kind, TypedExprKind::Local { sym: s2, idx: i2 } if s2 == sym && i2 == idx)
      && let Some((def_ns, def_name)) = extract_def_ref_pair(&inner_args[1])
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let full = format!("{def_ns}/{def_name}");
      let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
        env
          .resolve_struct(m, ns)
          .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some(full.as_str()) || s.name.ref_str() == def_name)
      })
      .or_else(|| {
        // Without a union member, only a non-generic struct has a unique static type.
        env
          .lookup_struct_by_name(&full, ns)
          .filter(|s| s.generics.is_empty())
          .map(|s| Arc::new(CalcitTypeAnnotation::StructValue(s)))
      });
      if let Some(target_ty) = narrowed {
        set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      }
      return (then_scope, else_scope);
    }

    if let TypedExprKind::CallProc {
      proc: CalcitProc::EnumQuestion,
      args,
    } = &outer_cond.kind
      && let Some(TypedExprKind::Local { sym, idx }) = args.first().map(|e| &e.kind)
      && let TypedExprKind::CallProc {
        proc: CalcitProc::NativeEquals,
        args: eq_args,
      } = &inner_cond.kind
      && eq_args.len() == 2
      && matches!(
        &eq_args[0].kind,
        TypedExprKind::CallProc { proc: CalcitProc::NativeEnumDefinition, args: def_args }
          if def_args.len() == 1
            && matches!(&def_args[0].kind, TypedExprKind::Local { sym: s2, idx: i2 } if s2 == sym && i2 == idx)
      )
      && let TypedExprKind::EnumConstruct { variant, payloads, .. } = &eq_args[1].kind
      && variant.ref_str() == "some"
      && payloads.len() == 1
      && let Some((def_ns, def_name)) = extract_def_ref_pair(&payloads[0])
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let full = format!("{def_ns}/{def_name}");
      let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
        env
          .resolve_enum(m, ns)
          .is_some_and(|(e, _)| e.definition_ref().map(AsRef::as_ref) == Some(full.as_str()) || e.name().ref_str() == def_name)
      })
      .or_else(|| {
        // Preserve an existing instantiation of the same enum (e.g. `Option<Number>`) before
        // falling back to `Dynamic` generic arguments on `(:open :decode|:reflect)` boundaries.
        env.lookup_enum_by_name(&full, ns).and_then(|e| {
          let candidate_bound = match env.unfold_type_alias(bound_ty, ns).as_ref() {
            CalcitTypeAnnotation::Nullable(inner, _) => inner.clone(),
            _ => bound_ty.clone(),
          };
          if let Some((existing_e, existing_args)) = env.resolve_enum(&candidate_bound, ns)
            && same_enum_identity(&existing_e, &e)
            && (e.generics().is_empty() || existing_args.len() == e.generics().len())
          {
            return Some(candidate_bound);
          }
          if e.generics().is_empty() {
            Some(Arc::new(CalcitTypeAnnotation::EnumValue(e)))
          } else if ctx.allow_decode_dyn {
            let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
            let dyn_args = vec![dyn_ty; e.generics().len()];
            Some(Arc::new(CalcitTypeAnnotation::Enum(e, Arc::new(dyn_args))))
          } else {
            None
          }
        })
      });
      if let Some(target_ty) = narrowed {
        set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      }
      return (then_scope, else_scope);
    }
  }

  // 2. JS nullish / present guard (`js-nullish?` / `js-present?`).
  if let TypedExprKind::JsHostBoundary(crate::typed_ir::TypedJsHostOp::NullishCheck { value, negate }) = &cond.kind
    && let TypedExprKind::Local { sym, idx } = &value.kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    && let CalcitTypeAnnotation::Nullable(inner, _) = env.unfold_type_alias(bound_ty, ns).as_ref()
  {
    if *negate {
      set_narrowed_local(&mut then_scope, sym, *idx, inner.clone());
    } else {
      set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
    }
    return (then_scope, else_scope);
  }

  // 2b. Direct nominal struct guard (`struct-match` / `&struct:matches? v Target`).
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeStructMatches,
    args,
  } = &cond.kind
    && args.len() == 2
    && let TypedExprKind::Local { sym, idx } = &args[0].kind
    && let Some((def_ns, def_name)) = extract_def_ref_pair(&args[1])
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let full = format!("{def_ns}/{def_name}");
    let target = env.lookup_struct_by_name(&full, ns);
    let narrowed = find_union_member_by_kind(env, bound_ty, ns, |m| {
      env
        .resolve_struct(m, ns)
        .is_some_and(|(s, _)| target.as_ref().is_some_and(|t| same_struct_identity(&s, t)))
    })
    .or_else(|| {
      target
        .filter(|s| s.generics.is_empty())
        .map(|s| Arc::new(CalcitTypeAnnotation::StructValue(s)))
    });
    if let Some(target_ty) = narrowed {
      set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
    }
    return (then_scope, else_scope);
  }

  // 3. `(&= (type-of v) :tag)` runtime tag guard (external-object union member or primitive tag).
  if let TypedExprKind::CallProc {
    proc: CalcitProc::NativeEquals,
    args,
  } = &cond.kind
    && args.len() == 2
    && let TypedExprKind::CallProc {
      proc: CalcitProc::TypeOf,
      args: typeof_args,
    } = &args[0].kind
    && let Some(TypedExprKind::Local { sym, idx }) = typeof_args.first().map(|e| &e.kind)
    && let TypedExprKind::Literal(TypedLiteral::Tag(t)) = &args[1].kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let narrowed = match t.ref_str() {
      "js-object" => find_union_member_by_kind(env, bound_ty, ns, |m| {
        matches!(m, CalcitTypeAnnotation::JsObject) || env.resolve_trait(m, ns).is_some()
      }),
      "tag" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |m| matches!(m, CalcitTypeAnnotation::Tag)),
      "string" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |m| {
        matches!(m, CalcitTypeAnnotation::String)
      }),
      "number" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |m| {
        matches!(m, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
      }),
      "bool" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |m| {
        matches!(m, CalcitTypeAnnotation::Bool)
      }),
      "symbol" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |m| {
        matches!(m, CalcitTypeAnnotation::Symbol)
      }),
      "nil" => narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Nil, |m| matches!(m, CalcitTypeAnnotation::Nil)),
      _ => None,
    };
    if let Some(target_ty) = narrowed {
      set_narrowed_local(&mut then_scope, sym, *idx, target_ty);
      return (then_scope, else_scope);
    }
  }

  // 4. Direct predicate calls (`bool?`, `list?`, `ref?`, `buffer?`, `cirru-quote?`, `result:ok?`, `nil?`, `some?`).
  if let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &cond.kind
    && callee_ns.as_ref() == CORE_NS
    && args.len() == 1
  {
    if callee_def.as_ref() == "result:ok?"
      && let TypedExprKind::CallDirect {
        callee_ns: dec_ns,
        callee_def: dec_def,
        args: dec_args,
      } = &args[0].kind
      && dec_ns.as_ref() == CORE_NS
      && dec_def.as_ref() == "try-decode-map-as"
      && dec_args.len() == 2
      && matches!(&dec_args[1].kind, TypedExprKind::Literal(TypedLiteral::Str(shape)) if shape.as_ref() == FFI_RESOURCE_SHAPE_JSON)
      && let TypedExprKind::Local { sym, idx } = &dec_args[0].kind
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
      && let Some(narrowed) = find_union_member_by_kind(env, bound_ty, ns, |m| matches!(m, CalcitTypeAnnotation::FfiResource))
    {
      set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
      return (then_scope, else_scope);
    }

    if let TypedExprKind::Local { sym, idx } = &args[0].kind
      && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
    {
      let unfolded_bound = env.unfold_type_alias(bound_ty, ns);
      match callee_def.as_ref() {
        "nil?" => {
          if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
            set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
          }
        }
        "some?" => {
          if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
            set_narrowed_local(&mut then_scope, sym, *idx, inner.clone());
          }
        }
        "ref?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Ref(_, _))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "buffer?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Buffer, |t| {
            matches!(t, CalcitTypeAnnotation::Buffer)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "cirru-quote?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::CirruQuote, |t| {
            matches!(t, CalcitTypeAnnotation::CirruQuote)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "list?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| {
            matches!(t, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_))
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                format!("#list_elem_{sym}_{idx}"),
              ))))),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
            );
          }
        }
        "bool?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |t| {
            matches!(t, CalcitTypeAnnotation::Bool)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "number?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |t| {
            matches!(t, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "string?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |t| {
            matches!(t, CalcitTypeAnnotation::String)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "tag?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |t| matches!(t, CalcitTypeAnnotation::Tag))
          {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "symbol?" => {
          if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |t| {
            matches!(t, CalcitTypeAnnotation::Symbol)
          }) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          }
        }
        "map?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Map(_, _))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Map(
                Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_key_{sym}_{idx}")))),
                Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_val_{sym}_{idx}")))),
              )),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Map(dyn_ty.clone(), dyn_ty)),
            );
          }
        }
        "set?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Set(_))) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                format!("#set_elem_{sym}_{idx}"),
              ))))),
            );
          } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
            set_narrowed_local(
              &mut then_scope,
              sym,
              *idx,
              Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Dynamic))),
            );
          }
        }
        "fn?" => {
          if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_to_fn(t, ns).is_some() || is_any_fn_type(t)) {
            set_narrowed_local(&mut then_scope, sym, *idx, m);
          } else {
            let from_open_decode_callee = ctx.allow_decode_dyn
              && (matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic)
                || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject)));
            if from_open_decode_callee
              || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject))
              || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_))
            {
              set_narrowed_local(&mut then_scope, sym, *idx, Arc::new(CalcitTypeAnnotation::DynFn));
              if from_open_decode_callee {
                then_scope.insert(
                  (Arc::from(format!("#narrowed_open_fn:{sym}")), *idx),
                  Arc::new(CalcitTypeAnnotation::Bool),
                );
              }
            }
          }
        }
        _ => {}
      }
      return (then_scope, else_scope);
    }
  }

  // 5. Builtin proc predicates (`&bool?`, `&number?`, `&enum?`, `&struct?`, `&list?`, `&nil?`, etc.).
  if let TypedExprKind::CallProc { proc, args } = &cond.kind
    && args.len() == 1
    && let TypedExprKind::Local { sym, idx } = &args[0].kind
    && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
  {
    let unfolded_bound = env.unfold_type_alias(bound_ty, ns);
    match proc {
      CalcitProc::NilQuestion => {
        if let CalcitTypeAnnotation::Nullable(inner, crate::calcit::NullableOrigin::Inferred) = unfolded_bound.as_ref() {
          set_narrowed_local(&mut else_scope, sym, *idx, inner.clone());
        }
      }
      CalcitProc::StructQuestion => {
        if env.resolve_struct(bound_ty, ns).is_none() && !is_any_struct_type(&unfolded_bound) {
          let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_struct(t, ns).is_some() || is_any_struct_type(t))
            .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
          set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
        }
      }
      CalcitProc::EnumQuestion => {
        if env.resolve_enum(bound_ty, ns).is_none() && !is_any_enum_type(&unfolded_bound) {
          let narrowed = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_enum(t, ns).is_some()).or_else(|| {
            if (ctx.allow_decode_dyn
              && matches!(
                unfolded_bound.as_ref(),
                CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)
              ))
              || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() && env.resolve_union_members_flat(name, ns).is_some())
            {
              Some(Arc::new(CalcitTypeAnnotation::EnumValue(
                crate::calcit::internal_anonymous_enum_def(),
              )))
            } else {
              None
            }
          });
          if let Some(narrowed) = narrowed {
            set_narrowed_local(&mut then_scope, sym, *idx, narrowed);
          }
        }
      }
      CalcitProc::BoolQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Bool, |t| {
          matches!(t, CalcitTypeAnnotation::Bool)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::NumberQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Number, |t| {
          matches!(t, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::StringQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::String, |t| {
          matches!(t, CalcitTypeAnnotation::String)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::TagQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Tag, |t| matches!(t, CalcitTypeAnnotation::Tag)) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::SymbolQuestion => {
        if let Some(m) = narrow_primitive_guard(ctx, bound_ty, CalcitTypeAnnotation::Symbol, |t| {
          matches!(t, CalcitTypeAnnotation::Symbol)
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        }
      }
      CalcitProc::ListQuestion | CalcitProc::NativeListQ => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| {
          matches!(t, CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_))
        }) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
              format!("#list_elem_{sym}_{idx}"),
            ))))),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
          );
        }
      }
      CalcitProc::MapQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Map(_, _))) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Map(
              Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_key_{sym}_{idx}")))),
              Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#map_val_{sym}_{idx}")))),
            )),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Map(dyn_ty.clone(), dyn_ty)),
          );
        }
      }
      CalcitProc::SetQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| matches!(t, CalcitTypeAnnotation::Set(_))) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else if matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
              format!("#set_elem_{sym}_{idx}"),
            ))))),
          );
        } else if ctx.allow_decode_dyn && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic) {
          set_narrowed_local(
            &mut then_scope,
            sym,
            *idx,
            Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Dynamic))),
          );
        }
      }
      CalcitProc::FnQuestion => {
        if let Some(m) = find_union_member_by_kind(env, bound_ty, ns, |t| env.resolve_to_fn(t, ns).is_some() || is_any_fn_type(t)) {
          set_narrowed_local(&mut then_scope, sym, *idx, m);
        } else {
          let from_open_decode_callee = ctx.allow_decode_dyn
            && (matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::Dynamic)
              || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject)));
          if from_open_decode_callee
            || (ctx.js_target_mode && matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::JsObject))
            || matches!(unfolded_bound.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          {
            set_narrowed_local(&mut then_scope, sym, *idx, Arc::new(CalcitTypeAnnotation::DynFn));
            if from_open_decode_callee {
              then_scope.insert(
                (Arc::from(format!("#narrowed_open_fn:{sym}")), *idx),
                Arc::new(CalcitTypeAnnotation::Bool),
              );
            }
          }
        }
      }
      _ => {}
    }
  }

  (then_scope, else_scope)
}

fn join_branches_with_decode_fallback(
  ctx: &FnVerifyCtx<'_, '_>,
  expected_expr_ty: &Arc<CalcitTypeAnnotation>,
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let env = ctx.env;
  let ns = ctx.ns;
  env.join_types_with_expected(expected_expr_ty, left, right, ns).or_else(|| {
    if !ctx.allow_decode_dyn || (!contains_dynamic_type(left) && !contains_dynamic_type(right)) {
      return None;
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (env.resolve_enum(left, ns), env.resolve_enum(right, ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let joined_args: Vec<Arc<CalcitTypeAnnotation>> = a1
        .iter()
        .zip(a2.iter())
        .map(|(x, y)| env.join_types(x, y, ns).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic)))
        .collect();
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, Arc::new(joined_args))));
    }
    if contains_dynamic_type(expected_expr_ty) {
      return Some(expected_expr_ty.clone());
    }
    Some(Arc::new(CalcitTypeAnnotation::Dynamic))
  })
}

/// When `func` is exactly `(fn (a b ...) (proc a b ...))` and the proc accepts fewer arguments
/// than the wrapper declares, return the proc's runtime arity.
fn proc_forwarder_arity(func: &TypedFn) -> Option<crate::calcit::ProcArity> {
  if func.rest_param.is_some() || func.body.len() != 1 {
    return None;
  }
  let TypedExprKind::CallProc { proc, args } = &func.body[0].kind else {
    return None;
  };
  if args.len() != func.params.len()
    || !args
      .iter()
      .zip(func.params.iter())
      .all(|(a, p)| matches!(&a.kind, TypedExprKind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
  {
    return None;
  }
  let arity = proc.arity()?;
  (arity.min < func.params.len() && arity.max.is_none_or(|max| max >= func.params.len())).then_some(crate::calcit::ProcArity {
    min: arity.min,
    max: Some(func.params.len()),
  })
}

fn lookup_global_value_type(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let found = lookup_global_value_type_raw(env, ns, def_name)?;
  // A lowered `calcit.core` builtin keeps its schema but not the proc's runtime arity
  // (optional trailing parameters); recover it from the core index.
  if ns == CORE_NS
    && let CalcitTypeAnnotation::Fn(sig) = found.as_ref()
    && sig.runtime_arity.is_none()
    && let Some(core_ty) = CORE_STDLIB_INDEX.schemas.get(&(Arc::from(ns), Arc::from(def_name)))
    && let CalcitTypeAnnotation::Fn(core_sig) = core_ty.as_ref()
    && core_sig.runtime_arity.is_some()
    && core_sig.arg_types.len() == sig.arg_types.len()
  {
    let mut sig = sig.as_ref().clone();
    sig.runtime_arity = core_sig.runtime_arity;
    return Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(sig))));
  }
  Some(found)
}

fn lookup_global_value_type_raw(env: &CoreLintEnv<'_>, ns: &str, def_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (Arc::from(ns), Arc::from(def_name));
  if let Some(def) = env.defs.get(&key) {
    return Some(match &def.kind {
      TypedDefKind::Function(f) => {
        if env.resolve_to_fn(&def.schema, ns).is_some() {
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
        if let Some(t) = env.traits.get(&format!("{ns}/{def_name}")) {
          return Some(Arc::new(CalcitTypeAnnotation::Trait(t.clone())));
        }
        // Prefer the verified value type when it refines the schema family
        // (e.g. `struct-def Point` for a `def PointAlias Point` declared as `StructDef`).
        if !contains_dynamic_type(&expr.ty)
          && (matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) || env.is_subtype(&expr.ty, &def.schema, ns))
        {
          expr.ty.clone()
        } else if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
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
  if callee_ns == CORE_NS {
    match callee_def {
      "nil->option" if arg_tys.len() == 1 => {
        if !ctx.allow_decode_dyn && contains_dynamic_type(&arg_tys[0]) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`nil->option` operand carries unsealed dynamic type `{}`",
              arg_tys[0].to_brief_string()
            ),
          );
          return None;
        }
        return Some(match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
          CalcitTypeAnnotation::Nil => core_option_type(Arc::new(CalcitTypeAnnotation::Never)),
          CalcitTypeAnnotation::Nullable(inner, _) => core_option_type(inner.clone()),
          _ => core_option_type(arg_tys[0].clone()),
        });
      }
      "dissoc-in" if arg_tys.len() == 2 => {
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`dissoc-in` operands (`{}`, `{}`) carry unsealed `Dynamic`",
              arg_tys[0].to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
          return None;
        }
        let path_unfolded = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
        if matches!(
          path_unfolded.as_ref(),
          CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
        ) {
          let lit_path_len = match raw_args.and_then(|rs| rs.get(1)).map(|e| &e.kind) {
            Some(TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements }) => Some(elements.len()),
            _ => match path_unfolded.as_ref() {
              CalcitTypeAnnotation::Tuple(slots) => Some(slots.len()),
              _ => None,
            },
          };
          if let Some(ret_ty) = compute_dissoc_in_lint_type(ctx.env, &arg_tys[0], lit_path_len, ctx.ns) {
            return Some(ret_ty);
          }
        }
      }
      "println" | "echo" | "eprintln" => {
        return Some(Arc::new(CalcitTypeAnnotation::Unit));
      }
      "&call-spread" | "apply" => {
        return verify_call_spread_direct_call(ctx, arg_tys, expected_ret_hint, label, errors);
      }
      "&assert-numeric" => {
        if arg_tys.len() != 1 {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::ArityMismatch,
            format!("{label} expects 1 argument, got {}", arg_tys.len()),
          );
          return None;
        }
        let target_ty = expected_ret_hint.clone();
        let unfolded_target = ctx.env.unfold_type_alias(&target_ty, ctx.ns);
        if !matches!(unfolded_target.as_ref(), CalcitTypeAnnotation::Numeric(_)) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} requires a refined `Numeric` target type, got `{}`",
              target_ty.to_brief_string()
            ),
          );
          return None;
        }
        let arg_ty = &arg_tys[0];
        let unfolded_arg = ctx.env.unfold_type_alias(arg_ty, ctx.ns);
        if !matches!(
          unfolded_arg.as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) | CalcitTypeAnnotation::Never
        ) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} requires a `Number` or `Numeric` operand, got `{}`",
              arg_ty.to_brief_string()
            ),
          );
        }
        return Some(target_ty);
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
      "update" if arg_tys.len() == 3 && (is_any_struct_type(&arg_tys[0]) || ctx.env.resolve_struct(&arg_tys[0], ctx.ns).is_some()) => {
        if !ctx.env.is_subtype(&arg_tys[1], &CalcitTypeAnnotation::Tag, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` on struct expects `Tag` field key, got `{}`", arg_tys[1].to_brief_string()),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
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
        let lit_tag = raw_args.and_then(|a| a.get(1)).and_then(|e| match &e.kind {
          TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t.ref_str()),
          _ => None,
        });
        if let Some((struct_def, type_args)) = ctx.env.resolve_struct(&arg_tys[0], ctx.ns)
          && let Some(field_name) = lit_tag
        {
          match struct_def.index_of(field_name) {
            None => push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::InvalidStructOp,
              format!("`update` field `:{field_name}` does not exist on struct `{}`", struct_def.name),
            ),
            Some(field_idx) => {
              if let Some(raw_field_ty) = struct_def.field_types.get(field_idx) {
                let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
                  struct_def.generics.iter().cloned().zip(type_args).collect();
                let field_ty = if bindings.is_empty() {
                  raw_field_ty.clone()
                } else {
                  raw_field_ty.substitute_type_vars(&bindings)
                };
                if !ctx.env.is_subtype(&field_ty, &cb_sig.arg_types[0], ctx.ns) {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`update` struct field `:{field_name}` (`{}`) is incompatible with callback parameter `{}`",
                      field_ty.to_brief_string(),
                      cb_sig.arg_types[0].to_brief_string()
                    ),
                  );
                }
                if !ctx.env.is_subtype(&cb_sig.return_type, &field_ty, ctx.ns) {
                  push_err(
                    errors,
                    ctx.owner,
                    CoreLintErrorKind::TypeMismatch,
                    format!(
                      "`update` callback return `{}` is incompatible with struct field `:{field_name}` (`{}`)",
                      cb_sig.return_type.to_brief_string(),
                      field_ty.to_brief_string()
                    ),
                  );
                }
              }
            }
          }
        }
        return Some(arg_tys[0].clone());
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
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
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
      "update" if arg_tys.len() == 3 => {
        enum UpdateKind {
          Map,
          List,
          Tuple(usize),
        }
        let coll = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
        let (kind, key_expected, slot_ty) = match coll.as_ref() {
          CalcitTypeAnnotation::Map(k, v) => (UpdateKind::Map, k.clone(), v.clone()),
          CalcitTypeAnnotation::List(item) => (UpdateKind::List, Arc::new(CalcitTypeAnnotation::Number), item.clone()),
          CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
            Some(item) => (UpdateKind::Tuple(slots.len()), Arc::new(CalcitTypeAnnotation::Number), item.clone()),
            None => {
              push_err(
                errors,
                ctx.owner,
                CoreLintErrorKind::TypeMismatch,
                format!(
                  "`update` expects a homogeneous `Tuple`, `List<T>`, `Map<K, V>`, struct or enum, got `{}`",
                  arg_tys[0].to_brief_string()
                ),
              );
              return None;
            }
          },
          _ => {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`update` expects a struct, enum, `Map<K, V>` or `List<T>`, got `{}`",
                arg_tys[0].to_brief_string()
              ),
            );
            return None;
          }
        };
        let key_ok = if matches!(key_expected.as_ref(), CalcitTypeAnnotation::Never) {
          !contains_dynamic_type(&arg_tys[1])
        } else {
          ctx.env.is_subtype(&arg_tys[1], &key_expected, ctx.ns)
        };
        if !key_ok {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` key `{}` is incompatible with `{}`",
              arg_tys[1].to_brief_string(),
              key_expected.to_brief_string()
            ),
          );
        }
        let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[2], ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`update` expects unary callback `Fn`, got `{}`", arg_tys[2].to_brief_string()),
          );
          return None;
        };
        let cb_ret = if matches!(slot_ty.as_ref(), CalcitTypeAnnotation::Never) {
          let cb_arity = cb_sig.call_arity();
          if cb_arity.min > 1 || cb_arity.max.is_some_and(|max| max < 1) {
            push_err(
              errors,
              ctx.owner,
              CoreLintErrorKind::ArityMismatch,
              format!("`update` callback must accept 1 argument, got `{}`", arg_tys[2].to_brief_string()),
            );
            return None;
          }
          cb_sig.return_type.clone()
        } else {
          check_fn_signature_call(
            ctx,
            &cb_sig,
            None,
            false,
            std::slice::from_ref(&slot_ty),
            &slot_ty,
            "`update` callback",
            errors,
          )?
        };
        // A missing key leaves the collection unchanged, so the slot type joins the callback result.
        let Some(joined_slot) = ctx.env.join_types(&slot_ty, &cb_ret, ctx.ns) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`update` callback return `{}` is incompatible with slot `{}`",
              cb_ret.to_brief_string(),
              slot_ty.to_brief_string()
            ),
          );
          return None;
        };
        return Some(Arc::new(match kind {
          UpdateKind::Map => CalcitTypeAnnotation::Map(key_expected, joined_slot),
          UpdateKind::List => CalcitTypeAnnotation::List(joined_slot),
          UpdateKind::Tuple(len) => CalcitTypeAnnotation::Tuple(Arc::new(vec![joined_slot; len])),
        }));
      }
      "includes?"
        if arg_tys.len() == 2
          && matches!(
            ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
            CalcitTypeAnnotation::Tuple(_)
          ) =>
      {
        // Membership in a heterogeneous tuple is an open value comparison, like `&=`.
        if !ctx.allow_decode_dyn && (contains_dynamic_type(&arg_tys[0]) || contains_dynamic_type(&arg_tys[1])) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!(
              "`includes?` compares unsealed dynamic operands `{}` and `{}`",
              arg_tys[0].to_brief_string(),
              arg_tys[1].to_brief_string()
            ),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "contains-in?" if arg_tys.len() == 2 => {
        if !ctx.allow_decode_dyn && contains_dynamic_type(&arg_tys[0]) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!("`contains-in?` target has unsealed dynamic type `{}`", arg_tys[0].to_brief_string()),
          );
        }
        let path = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
        let path_ok = match path.as_ref() {
          CalcitTypeAnnotation::List(item) => !contains_dynamic_type(item),
          CalcitTypeAnnotation::Tuple(items) => items.iter().all(|t| !contains_dynamic_type(t)),
          _ => false,
        };
        if !path_ok {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`contains-in?` path must be a closed `List` or `Tuple`, got `{}`",
              arg_tys[1].to_brief_string()
            ),
          );
        }
        return Some(Arc::new(CalcitTypeAnnotation::Bool));
      }
      "nil->option" if arg_tys.len() == 1 => {
        let inner = match ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref() {
          CalcitTypeAnnotation::Nil => Arc::new(CalcitTypeAnnotation::Never),
          CalcitTypeAnnotation::Nullable(inner, _) => inner.clone(),
          _ => arg_tys[0].clone(),
        };
        if !ctx.allow_decode_dyn && contains_dynamic_type(&inner) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::DynamicLeakage,
            format!("`nil->option` operand has unsealed dynamic type `{}`", arg_tys[0].to_brief_string()),
          );
        }
        return Some(core_option_type(inner));
      }
      _ => {}
    }
  }

  let key = (Arc::from(callee_ns), Arc::from(callee_def));
  if let Some(def) = ctx.env.defs.get(&key) {
    let fn_ty = match &def.kind {
      TypedDefKind::Function(f) => {
        if ctx.env.resolve_to_fn(&def.schema, callee_ns).is_some() {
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
    let Some(fn_sig) = ctx.env.resolve_to_fn(&fn_ty, callee_ns) else {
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
      js_target_mode: ctx.js_target_mode,
      allow_decode_dyn: ctx.allow_decode_dyn,
    };
    // Evaluate caller compatibility in caller's namespace, resolving callee TypeRefs in `callee_ns` if needed.
    sub_ctx.ns = ctx.ns;
    return check_fn_signature_call(&sub_ctx, &fn_sig, None, false, arg_tys, expected_ret_hint, label, errors);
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
      && let Some(ext_schema) = ctx.env.external_schemas.get(&key)
      && let Some(ext_fn_sig) = ctx.env.resolve_to_fn(ext_schema, callee_ns)
      && (!contains_dynamic_type(ext_schema)
        || (ctx.js_target_mode
          && ext_fn_sig.open_reason.0 == Some(FnOpenReason::Decode)
          && !contains_dynamic_type(&ext_fn_sig.return_type)))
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
  let Some(fn_sig) = ctx.env.resolve_to_fn(core_schema, CORE_NS) else {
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

  let checked_ret = check_fn_signature_call(ctx, &fn_sig, None, true, arg_tys, expected_ret_hint, label, errors)?;
  if callee_ns == CORE_NS {
    match callee_def {
      "map" | "&list:map" | "map-indexed" if arg_tys.len() == 2 => {
        if let CalcitTypeAnnotation::Tuple(slots) = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
          && let CalcitTypeAnnotation::List(elem_ty) = ctx.env.unfold_type_alias(&checked_ret, ctx.ns).as_ref()
        {
          return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![elem_ty.clone(); slots.len()]))));
        }
      }
      "zip-with" if arg_tys.len() == 3 => {
        if let (CalcitTypeAnnotation::Tuple(left_slots), CalcitTypeAnnotation::Tuple(right_slots)) = (
          ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns).as_ref(),
          ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(),
        ) && CalcitTypeAnnotation::homogeneous_tuple_item(left_slots).is_some()
          && CalcitTypeAnnotation::homogeneous_tuple_item(right_slots).is_some()
          && let CalcitTypeAnnotation::List(elem_ty) = ctx.env.unfold_type_alias(&checked_ret, ctx.ns).as_ref()
        {
          let out_len = left_slots.len().min(right_slots.len());
          return Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![elem_ty.clone(); out_len]))));
        }
      }
      _ => {}
    }
  }
  Some(checked_ret)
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
  // A diverging handler factory (e.g. `raise`) is only evaluated on failure and never returns.
  if matches!(ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns).as_ref(), CalcitTypeAnnotation::Never) {
    return Some(thunk_sig.return_type.clone());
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
  let handler_ret = check_fn_signature_call(
    ctx,
    &handler_sig,
    None,
    false,
    &[Arc::new(CalcitTypeAnnotation::String)],
    expected_ret_hint,
    &format!("{label} handler"),
    errors,
  )?;
  let body_ret = &thunk_sig.return_type;
  let handler_ret = &handler_ret;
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
  let fixed_args = &arg_tys[1..arg_tys.len() - 1];
  let spread_ty = &arg_tys[arg_tys.len() - 1];
  let unfolded_callee = ctx.env.unfold_type_alias(callee_ty, ctx.ns);
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if ctx.allow_decode_dyn && (matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::Dynamic) || is_any_fn_type(&unfolded_callee)) {
    if fixed_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never))
      || matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)
    {
      return Some(Arc::new(CalcitTypeAnnotation::Never));
    }
    if matches!(
      expanded_spread.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Dynamic
    ) {
      return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    }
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
  let Some(fn_sig) = ctx.env.resolve_to_fn(callee_ty, ctx.ns) else {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!("{label} target must have a closed `Fn` type, got `{}`", callee_ty.to_brief_string()),
    );
    return None;
  };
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
  let expanded_spread = ctx.env.unfold_type_alias(spread_ty, ctx.ns);
  if !matches!(
    expanded_spread.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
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
    if matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(expanded_spread);
    }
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
        if matches!(expanded_spread.as_ref(), CalcitTypeAnnotation::Never)
          || fixed_args.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never))
        {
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
            ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref(),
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
  if !ctx.allow_decode_dyn && contains_dynamic_type(expected_ret_hint) {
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

  // `foldl` walks maps as `Tuple<K, V>` entries and sets as their elements at runtime.
  let foldl_normalized: Vec<Arc<CalcitTypeAnnotation>>;
  let arg_tys: &[Arc<CalcitTypeAnnotation>] = if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
    && let Some(coll) = arg_tys.first()
  {
    let elem = match ctx.env.unfold_type_alias(coll, ctx.ns).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])))),
      CalcitTypeAnnotation::Set(item) => Some(item.clone()),
      _ => None,
    };
    match elem {
      Some(elem) => {
        let mut normalized = arg_tys.to_vec();
        normalized[0] = Arc::new(CalcitTypeAnnotation::List(elem));
        foldl_normalized = normalized;
        &foldl_normalized
      }
      None => arg_tys,
    }
  } else {
    arg_tys
  };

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
      let unfolded = ctx.env.unfold_type_alias(first, ctx.ns);
      match unfolded.as_ref() {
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
      // A fresh cell may be allocated at the annotated `Ref<U>` when the initial value fits `U`;
      // `Ref` itself stays invariant once allocated.
      if let CalcitTypeAnnotation::Ref(expected_inner, _) = ctx.env.unfold_type_alias(expected_ret_hint, ctx.ns).as_ref()
        && !contains_dynamic_type(expected_inner)
        && ctx.env.is_subtype(first, expected_inner, ctx.ns)
      {
        return Some(expected_ret_hint.clone());
      }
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
      let unfolded_list = ctx.env.unfold_type_alias(list_arg, ctx.ns);
      match unfolded_list.as_ref() {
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
      let unfolded_list = ctx.env.unfold_type_alias(list_arg, ctx.ns);
      match unfolded_list.as_ref() {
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
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          // An empty `Map<Never, Never>` accepts any closed key and yields `none`.
          let key_ok = if ctx.allow_decode_dyn && matches!(k_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
            true
          } else if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) {
            !contains_dynamic_type(key_arg)
          } else {
            ctx.env.is_subtype(key_arg, k_ty, ctx.ns)
          };
          if !key_ok {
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
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, v_ty) => {
          let mut cur_k = k_ty.clone();
          let mut cur_v = v_ty.clone();
          for pair in rest.as_chunks::<2>().0 {
            cur_k = if ctx.allow_decode_dyn && matches!(k_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              cur_k
            } else {
              match ctx.env.join_types(&cur_k, &pair[0], ctx.ns) {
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
              }
            };
            cur_v = if ctx.allow_decode_dyn && matches!(v_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              cur_v
            } else {
              match ctx.env.join_types(&cur_v, &pair[1], ctx.ns) {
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
      let unfolded_map = ctx.env.unfold_type_alias(map_arg, ctx.ns);
      match unfolded_map.as_ref() {
        CalcitTypeAnnotation::Map(k_ty, _) => {
          for key_arg in &arg_tys[1..] {
            let key_ok = if matches!(k_ty.as_ref(), CalcitTypeAnnotation::Never) {
              !contains_dynamic_type(key_arg)
            } else {
              ctx.env.is_subtype(key_arg, k_ty, ctx.ns)
            };
            if !key_ok {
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
      let expanded = ctx.env.unfold_type_alias(coll_arg, ctx.ns);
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
      let is_struct = |t: &CalcitTypeAnnotation| is_any_struct_type(t) || ctx.env.resolve_struct(t, ctx.ns).is_some();
      // The second operand names the target struct: a `StructDef` value (or another struct value).
      let is_struct_def = |t: &CalcitTypeAnnotation| {
        matches!(t, CalcitTypeAnnotation::StructDef(_))
          || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct-def"))
      };
      let b_unfolded = ctx.env.unfold_type_alias(b, ctx.ns);
      if !is_struct(a) || !(is_struct_def(&b_unfolded) || is_struct(&b_unfolded)) {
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
        let mut field_join_errs = Vec::new();
        if let Some(val_ty) = join_homogeneous_elements(ctx, label, &field_tys, &mut field_join_errs)
          && field_join_errs.is_empty()
        {
          return Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)));
        }
        if ctx.allow_decode_dyn {
          return Some(Arc::new(CalcitTypeAnnotation::Map(
            Arc::new(CalcitTypeAnnotation::Tag),
            Arc::new(CalcitTypeAnnotation::Dynamic),
          )));
        }
        errors.extend(field_join_errs);
        return None;
      }
      let unfolded_a = ctx.env.unfold_type_alias(a, ctx.ns);
      if ctx.allow_decode_dyn && is_any_struct_type(&unfolded_a) {
        return Some(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        )));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&struct:to-map` expects nominal struct, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeStructTryToMap => {
      let _ = arg_tys.first()?;
      if ctx.allow_decode_dyn {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Tag),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        ))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::DynamicLeakage,
        "`&struct:try-to-map` returns `Option (Map Tag Dynamic)` and must be isolated with `(:open :decode)`",
      );
      return None;
    }
    CalcitProc::NativeStructTryWith => {
      if arg_tys.len() < 3 || !(arg_tys.len() - 1).is_multiple_of(2) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "`&struct:try-with` expects a struct and one or more key/value pairs, got {} argument(s)",
            arg_tys.len()
          ),
        );
        return None;
      }
      return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![arg_tys[0].clone(), Arc::new(CalcitTypeAnnotation::String)]),
      )));
    }
    CalcitProc::NativeEnumDefinition => {
      let a = arg_tys.first()?;
      let unfolded_a = ctx.env.unfold_type_alias(a, ctx.ns);
      if let Some((enum_def, _)) = ctx.env.resolve_enum(&unfolded_a, ctx.ns) {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))));
      }
      let is_enum_union = match unfolded_a.as_ref() {
        CalcitTypeAnnotation::TypeRef(name, _) => {
          ctx
            .env
            .resolve_union_members_flat(name.as_ref(), ctx.ns)
            .is_some_and(|(_, members)| {
              !members.is_empty()
                && members
                  .iter()
                  .all(|m| ctx.env.resolve_enum(m, ctx.ns).is_some() || is_any_enum_type(m))
            })
        }
        _ => false,
      };
      if is_any_enum_type(&unfolded_a) || is_enum_union {
        return Some(core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(
          EdnTag::new("enum-def"),
        ))))));
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!("`&enum:definition` expects enum, got `{}`", a.to_brief_string()),
      );
      return None;
    }
    CalcitProc::NativeEnum => {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }
    CalcitProc::NativeEnumCount => {
      let e_arg = arg_tys.first()?;
      let trusted_core_typevar =
        matches!(e_arg.as_ref(), CalcitTypeAnnotation::TypeVar(_)) && matches!(ctx.ns, CORE_NS | crate::calcit::CALCIT_INTERNAL_NS);
      if !is_any_enum_type(e_arg) && !trusted_core_typevar && ctx.env.resolve_enum(e_arg, ctx.ns).is_none() {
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
      } else if let Some((enum_def, type_args)) = ctx.env.resolve_enum(e_arg, ctx.ns)
        && !is_anonymous_enum_def(&enum_def)
      {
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
        if let Some(TypedExpr {
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeEnum,
            args: ctor_args,
          },
          ..
        }) = raw_args.and_then(|a| a.first())
          && let Some(head_arg) = ctor_args.first()
        {
          return Some(head_arg.ty.clone());
        }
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
    CalcitProc::FormatCirru | CalcitProc::FormatCirruOneLiner => {
      let min_args = 1;
      let max_args = if proc == CalcitProc::FormatCirru { 2 } else { 1 };
      if arg_tys.len() < min_args || arg_tys.len() > max_args {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects {min_args}..{max_args} argument(s), got {}", arg_tys.len()),
        );
        return None;
      }
      let tree_ty = &arg_tys[0];
      if !ctx.allow_decode_dyn && contains_dynamic_type(tree_ty) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} argument #0 carries unsealed dynamic type `{}`", tree_ty.to_brief_string()),
        );
        return None;
      }
      if !matches!(
        ctx.env.unfold_type_alias(tree_ty, ctx.ns).as_ref(),
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Never
      ) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #0 synthesizes `{}`, expected `List` or `Tuple`",
            tree_ty.to_brief_string()
          ),
        );
        return None;
      }
      if let Some(opt_ty) = arg_tys.get(1)
        && !ctx.env.is_subtype(opt_ty, &CalcitTypeAnnotation::Bool, ctx.ns)
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} argument #1 synthesizes `{}`, expected `Bool`", opt_ty.to_brief_string()),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::String));
    }
    CalcitProc::NativeImplNew => {
      if arg_tys.is_empty() {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects at least 1 argument, got 0"),
        );
        return None;
      }
      if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} carries unsealed `Dynamic` operand"),
        );
        return None;
      }
      fn is_valid_impl_head_type(env: &CoreLintEnv<'_>, ty: &Arc<CalcitTypeAnnotation>, ns: &str, depth: usize) -> bool {
        if depth > 32 {
          return false;
        }
        let unfolded = env.unfold_type_alias(ty, ns);
        match unfolded.as_ref() {
          CalcitTypeAnnotation::Trait(_)
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Symbol
          | CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Never => true,
          CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "trait") => true,
          CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::UnionDef(_)) => {
            let Calcit::UnionDef(u) = c.as_ref() else {
              return false;
            };
            if u.name.ref_str() != "BranchJoin" {
              return false;
            }
            let members = u.members();
            !members.is_empty() && members.iter().all(|m| is_valid_impl_head_type(env, m, ns, depth + 1))
          }
          CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
            if let Some((union_key, members)) = env.resolve_union_members_flat(name, ns) {
              let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns);
              !members.is_empty() && members.iter().all(|m| is_valid_impl_head_type(env, m, decl_ns, depth + 1))
            } else {
              false
            }
          }
          _ => false,
        }
      }
      let valid_head = is_valid_impl_head_type(ctx.env, &arg_tys[0], ctx.ns, 0);
      if !valid_head {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} argument #0 must be a trait or impl name (`Trait`/`Tag`/`Symbol`/`String`), got `{}`",
            arg_tys[0].to_brief_string()
          ),
        );
        return None;
      }
      if matches!(expected_ret_hint.as_ref(), CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Impl(_))) {
        return Some(expected_ret_hint.clone());
      }
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("impl"))))));
    }
    CalcitProc::NativeListFoldlShortcut => {
      if arg_tys.len() != 4 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("{label} expects 4 arguments, got {}", arg_tys.len()),
        );
        return None;
      }
      if !ctx.allow_decode_dyn && arg_tys.iter().any(|t| contains_dynamic_type(t)) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("{label} carries unsealed `Dynamic` operand"),
        );
        return None;
      }
      let coll_unfolded = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
      let elem_ty = match (proc, coll_unfolded.as_ref()) {
        (_, CalcitTypeAnnotation::List(elem)) => elem.clone(),
        (CalcitProc::NativeListFoldlShortcut, CalcitTypeAnnotation::Set(elem)) => elem.clone(),
        (CalcitProc::NativeListFoldlShortcut, CalcitTypeAnnotation::Map(k, v)) => {
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])))
        }
        (_, CalcitTypeAnnotation::Tuple(slots)) => {
          if slots.is_empty() {
            Arc::new(CalcitTypeAnnotation::Never)
          } else {
            join_homogeneous_elements(ctx, label, slots, errors)?
          }
        }
        (_, CalcitTypeAnnotation::Never) => Arc::new(CalcitTypeAnnotation::Never),
        _ => {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} collection argument must be a compatible collection, got `{}`",
              arg_tys[0].to_brief_string()
            ),
          );
          return None;
        }
      };
      let init_ty = arg_tys[1].clone();
      let default_ty = arg_tys[2].clone();
      let Some(cb_sig) = ctx.env.resolve_to_fn(&arg_tys[3], ctx.ns) else {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} reducer must have `Fn` type, got `{}`", arg_tys[3].to_brief_string()),
        );
        return None;
      };
      if cb_sig.rest_type.is_some() || cb_sig.arg_types.len() != 2 {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!(
            "{label} reducer must accept exactly 2 arguments (accumulator, element), got `{}`",
            arg_tys[3].to_brief_string()
          ),
        );
        return None;
      }
      let (cont_tys, initial_shortcut_tys) = raw_args
        .and_then(|rs| rs.get(3))
        .map(|reducer_expr| collect_shortcut_payload_types(ctx, reducer_expr, &cb_sig, &init_ty, &elem_ty, scope))
        .unwrap_or_default();
      let acc_hint_ty = if !cont_tys.is_empty() {
        let mut acc_candidates = Vec::with_capacity(1 + cont_tys.len());
        acc_candidates.push(init_ty.clone());
        acc_candidates.extend(cont_tys);
        let mut scratch_errs = Vec::new();
        join_nullable_aware(ctx, label, &acc_candidates, &mut scratch_errs).unwrap_or_else(|| init_ty.clone())
      } else {
        init_ty.clone()
      };
      let expected_cb_sig = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![acc_hint_ty.clone(), elem_ty.clone()],
        return_type: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      };
      let eff_cb: CalcitFnTypeAnnotation = if !cb_sig.generics.is_empty() {
        let Some(inst) = instantiate_poly_fn_against(ctx, &cb_sig, &expected_cb_sig, &HashSet::new(), 3, true) else {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "{label} polymorphic reducer `{}` failed constraints for `({}, {})`",
              arg_tys[3].to_brief_string(),
              acc_hint_ty.to_brief_string(),
              elem_ty.to_brief_string()
            ),
          );
          return None;
        };
        inst
      } else {
        cb_sig.as_ref().clone()
      };
      let shortcut_tys = raw_args
        .and_then(|rs| rs.get(3))
        .map(|reducer_expr| collect_shortcut_payload_types(ctx, reducer_expr, &cb_sig, &eff_cb.arg_types[0], &elem_ty, scope).1)
        .unwrap_or(initial_shortcut_tys);
      let mut res_candidates = Vec::with_capacity(1 + shortcut_tys.len());
      res_candidates.push(default_ty.clone());
      res_candidates.extend(shortcut_tys);
      let mut res_scratch_errs = Vec::new();
      let res_ty = join_nullable_aware(ctx, label, &res_candidates, &mut res_scratch_errs).unwrap_or(default_ty);
      if !ctx.env.is_subtype(&init_ty, &eff_cb.arg_types[0], ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer parameter #0 expects `{}`, initializer synthesizes `{}`",
            eff_cb.arg_types[0].to_brief_string(),
            init_ty.to_brief_string()
          ),
        );
      }
      if !ctx.env.is_subtype(&elem_ty, &eff_cb.arg_types[1], ctx.ns) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer parameter #1 expects `{}`, element synthesizes `{}`",
            eff_cb.arg_types[1].to_brief_string(),
            elem_ty.to_brief_string()
          ),
        );
      }
      if !matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never)
        && !is_any_enum_type(&eff_cb.return_type)
        && ctx.env.resolve_enum(&eff_cb.return_type, ctx.ns).is_none()
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "{label} reducer must return an enum (`:: bool acc`), got `{}`",
            eff_cb.return_type.to_brief_string()
          ),
        );
      }
      if let Some(reducer_expr) = raw_args.and_then(|rs| rs.get(3))
        && typed_shortcut_payload_is_proven(ctx, reducer_expr, &eff_cb, &eff_cb.arg_types[0], &res_ty, &init_ty, &elem_ty, scope)
      {
        return Some(res_ty);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
    }
    CalcitProc::TypeOf => {
      return Some(Arc::new(CalcitTypeAnnotation::Tag));
    }
    CalcitProc::NativeEquals | CalcitProc::Identical => {
      // `&=` and `identical?` are open value-level comparisons over any two closed static types
      // (unlike trait-bounded `=`); only unsealed `Dynamic` operands are rejected.
      if let (Some(a), Some(b)) = (arg_tys.first(), arg_tys.get(1))
        && !ctx.allow_decode_dyn
        && (contains_dynamic_type(a) || contains_dynamic_type(b))
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "{label} compares unsealed dynamic operands `{}` and `{}`",
            a.to_brief_string(),
            b.to_brief_string()
          ),
        );
      }
      return Some(Arc::new(CalcitTypeAnnotation::Bool));
    }
    CalcitProc::NativeFsReadDir => {
      let r_proto = ctx.env.unfold_type_alias(&arg_tys[0], ctx.ns);
      let p_proto = ctx.env.unfold_type_alias(&arg_tys[1], ctx.ns);
      for (idx, actual_arg) in [(2usize, &arg_tys[2]), (3usize, &arg_tys[3])] {
        if !ctx.env.is_subtype(actual_arg, &CalcitTypeAnnotation::String, ctx.ns) {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!("{label} argument #{idx} expects `String`, got `{}`", actual_arg.to_brief_string()),
          );
        }
      }
      if let Some(recursive_arg) = arg_tys.get(4)
        && !ctx.env.is_subtype(recursive_arg, &CalcitTypeAnnotation::Bool, ctx.ns)
      {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::TypeMismatch,
          format!("{label} argument #4 expects `Bool`, got `{}`", recursive_arg.to_brief_string()),
        );
      }
      if let Some(ret_ty) = crate::typed_ir::synthesize_fs_read_dir_type_from_prototypes(&r_proto, &p_proto) {
        return Some(ret_ty);
      }
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::TypeMismatch,
        format!(
          "{label} expects `(Result-enum-def, FsPath-struct-def, ...)` prototypes, got `({}, {})`",
          arg_tys[0].to_brief_string(),
          arg_tys[1].to_brief_string()
        ),
      );
      return None;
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

  let unfolded_recv = ctx.env.unfold_type_alias(recv_ty, ctx.ns);

  // 1. Trait object / trait value / external-object trait / bounded type variable dispatch.
  let candidate_traits: Vec<Arc<CalcitTrait>> = match unfolded_recv.as_ref() {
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
    _ => ctx.env.resolve_trait(&unfolded_recv, ctx.ns).into_iter().collect(),
  };

  for t in &candidate_traits {
    if let Some(method_ty) = lookup_trait_method_type(t, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, ctx.ns)
    {
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
      let mut specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      if !specialized_sig.arg_types.is_empty() {
        specialized_sig.arg_types[0] = recv_ty.clone();
      }
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, &label, errors);
    }
  }

  // 2. Nominal `Struct` / `Enum` attached impls and program `ImplDef`s.
  if let Some((struct_def, _)) = ctx.env.resolve_struct(&unfolded_recv, ctx.ns)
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
  if let Some((enum_def, _)) = ctx.env.resolve_enum(&unfolded_recv, ctx.ns) {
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
  if let Some(methods_sym) = primitive_methods_symbol(&unfolded_recv)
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
  for trait_name in builtin_primitive_traits(&unfolded_recv)
    .iter()
    .chain(builtin_trait_names_for_struct().iter())
    .chain(builtin_trait_names_for_enum().iter())
  {
    if let Some(core_trait) = CORE_STDLIB_INDEX.traits.get(&format!("{CORE_NS}/{trait_name}"))
      && ctx
        .env
        .type_implements_trait(&unfolded_recv, core_trait, ctx.ns, &ctx.type_var_bounds)
      && let Some(method_ty) = lookup_trait_method_type(core_trait, clean_method)
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, CORE_NS)
    {
      let mut full_args = Vec::with_capacity(1 + arg_tys.len());
      full_args.push(recv_ty.clone());
      full_args.extend(arg_tys.iter().cloned());
      let specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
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
      && let Some(method_sig) = ctx.env.resolve_to_fn(&method_ty, ctx.ns)
    {
      let specialized_sig = specialize_trait_method_sig(&method_sig, recv_ty);
      return check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, expected_ret_hint, label, errors);
    }
  }

  for (imp_ns, imp_def) in &ctx.env.impls {
    for (m_tag, m_expr) in &imp_def.methods {
      if m_tag.ref_str() != clean_method {
        continue;
      }
      if let Some(fn_sig) = ctx.env.resolve_to_fn(&m_expr.ty, imp_ns)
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
        && (!contains_dynamic_type(&matched_ret) || ctx.allow_decode_dyn)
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

  // Freshen callee generics apart from any enclosing rigid type parameters so an outer type
  // parameter captured by a callback (e.g. `make<A>` inside `outer<A>`) cannot collide with the
  // callee's own quantified variable names or be falsely generalized onto a returned `Fn`.
  let freshened_sig_storage: Option<CalcitFnTypeAnnotation> = if !fn_sig.generics.is_empty() {
    let mut fresh_generics: Vec<Arc<str>> = Vec::with_capacity(fn_sig.generics.len());
    let mut fresh_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    let mut raw_sig_vars = Vec::new();
    for t in fn_sig
      .arg_types
      .iter()
      .chain(std::iter::once(&fn_sig.return_type))
      .chain(fn_sig.rest_type.iter())
    {
      t.walk_components(&mut |node| {
        if let CalcitTypeAnnotation::TypeVar(v) = node {
          raw_sig_vars.push(v.clone());
        }
        true
      });
    }
    for (gi, g) in fn_sig.generics.iter().enumerate() {
      let bare = canonical_type_var_name(g);
      let fresh_name: Arc<str> = Arc::from(format!("#callee_gen_{gi}_{bare}"));
      let fresh_tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_name.clone()));
      fresh_generics.push(fresh_name);
      fresh_map.insert(g.clone(), fresh_tv.clone());
      fresh_map.insert(Arc::from(bare), fresh_tv.clone());
      fresh_map.insert(Arc::from(format!("'{bare}")), fresh_tv.clone());
      for raw_v in &raw_sig_vars {
        if canonical_type_var_name(raw_v) == bare {
          fresh_map.insert(raw_v.clone(), fresh_tv.clone());
        }
      }
    }
    let mut fresh_bounds: Vec<CalcitGenericBound> = Vec::with_capacity(fn_sig.where_bounds.len());
    for wb in fn_sig.where_bounds.iter() {
      let bare = canonical_type_var_name(&wb.name);
      let mapped_name = fresh_generics
        .iter()
        .find(|fg| fg.strip_prefix("#callee_gen_").and_then(|s| s.split_once('_')).map(|(_, b)| b) == Some(bare))
        .cloned()
        .unwrap_or_else(|| wb.name.clone());
      let mut cloned_wb = wb.clone();
      cloned_wb.name = mapped_name;
      fresh_bounds.push(cloned_wb);
    }
    let mut freshened = fn_sig.clone();
    freshened.generics = Arc::new(fresh_generics);
    freshened.arg_types = fn_sig.arg_types.iter().map(|t| t.substitute_free_type_vars(&fresh_map)).collect();
    freshened.return_type = fn_sig.return_type.substitute_free_type_vars(&fresh_map);
    freshened.rest_type = fn_sig.rest_type.as_ref().map(|r| r.substitute_free_type_vars(&fresh_map));
    freshened.where_bounds = Arc::new(fresh_bounds);
    Some(freshened)
  } else {
    None
  };
  let fn_sig = freshened_sig_storage.as_ref().unwrap_or(fn_sig);
  let generics: &[Arc<str>] = fn_sig.generics.as_slice();
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  let fixed_count = fn_sig.arg_types.len();
  let is_deferred_poly_callback = |a: &Arc<CalcitTypeAnnotation>, expected_tmpl: &Arc<CalcitTypeAnnotation>| {
    !generics.is_empty()
      && ctx.env.resolve_to_fn(expected_tmpl, ctx.ns).is_some()
      && matches!(ctx.env.unfold_type_alias(a, ctx.ns).as_ref(), CalcitTypeAnnotation::Fn(sig) if !sig.generics.is_empty())
  };
  // Allow return-only or still-unsolved callee type variables to bind from `expected_ret_hint`
  // before/after polymorphic callback instantiation (e.g. `json:parse`, `&fn:map identity identity`).
  // Freshen the hint's quantified variables to `#hint_gen_{hi}_{bare}` so spelling matches against
  // rigid enclosing type parameters (fixed by arguments in Phase 1) can never falsely generalize them.
  let effective_ret_hint = if let Some(ret_fn) = ctx.env.resolve_to_fn(expected_ret_hint, ctx.ns)
    && !ret_fn.generics.is_empty()
  {
    let mut hint_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (hi, g) in ret_fn.generics.iter().enumerate() {
      let bare = canonical_type_var_name(g);
      let fresh_hint: Arc<str> = Arc::from(format!("#hint_gen_{hi}_{bare}"));
      let tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_hint));
      hint_map.insert(g.clone(), tv.clone());
      hint_map.insert(Arc::from(bare), tv.clone());
      hint_map.insert(Arc::from(format!("'{bare}")), tv);
    }
    let mut stripped = ret_fn.as_ref().clone();
    stripped.generics = Arc::new(vec![]);
    stripped.arg_types = stripped.arg_types.iter().map(|t| t.substitute_free_type_vars(&hint_map)).collect();
    stripped.return_type = stripped.return_type.substitute_free_type_vars(&hint_map);
    stripped.rest_type = stripped.rest_type.as_ref().map(|r| r.substitute_free_type_vars(&hint_map));
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(stripped)))
  } else {
    expected_ret_hint.clone()
  };

  // Phase 1: bind callee generics from monomorphic arguments (and bare value parameters). A
  // polymorphic callback passed to an expected `Fn` slot carries its own type variables, which
  // must be instantiated in Phase 2 instead of leaking into the callee's bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    if is_deferred_poly_callback(actual_arg, expected_tmpl) {
      continue;
    }
    if !bind_generic_vars(ctx.env, expected_tmpl, actual_arg, generics, &mut bindings, ctx.ns) {
      let mut resolved_via_ret_hint = false;
      if !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
        let mut trial = bindings.clone();
        if bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut trial, ctx.ns)
          && bind_generic_vars(ctx.env, expected_tmpl, actual_arg, generics, &mut trial, ctx.ns)
        {
          bindings = trial;
          resolved_via_ret_hint = true;
        }
      }
      if !resolved_via_ret_hint {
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
  }
  let phase1_solved_generics: HashSet<String> = generics
    .iter()
    .map(|g| canonical_type_var_name(g).to_owned())
    .filter(|bare| bindings.contains_key(bare.as_str()) || bindings.contains_key(format!("'{bare}").as_str()))
    .collect();

  // Phase 2: instantiate each polymorphic callback against the partially solved parameter type,
  // revisiting deferred callbacks until bindings reach a fixed point regardless of callback order
  // or composition chain length, then validating conflicts only after `effective_ret_hint` settles.
  let max_iters = arg_tys.len().saturating_add(3);
  let mut ret_hint_applied = false;
  for allow_skolems in [false, true] {
    for _ in 0..max_iters {
      let prev_len = bindings.len();
      let prev_snapshot: Vec<(Arc<str>, Arc<CalcitTypeAnnotation>)> = bindings.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
      for (idx, actual_arg) in arg_tys.iter().enumerate() {
        let expected_tmpl = if idx < fixed_count {
          &fn_sig.arg_types[idx]
        } else if let Some(rest_ty) = &fn_sig.rest_type {
          rest_ty
        } else {
          break;
        };
        if !is_deferred_poly_callback(actual_arg, expected_tmpl) {
          continue;
        }
        let unsolved_callee: HashSet<String> = generics
          .iter()
          .map(|g| canonical_type_var_name(g).to_owned())
          .filter(|bare| !bindings.contains_key(bare.as_str()) && !bindings.contains_key(format!("'{bare}").as_str()))
          .collect();
        let partial = expected_tmpl.substitute_type_vars(&bindings);
        if let (Some(poly_sig), Some(expected_sig)) =
          (ctx.env.resolve_to_fn(actual_arg, ctx.ns), ctx.env.resolve_to_fn(&partial, ctx.ns))
          && let Some(inst_sig) = instantiate_poly_fn_against(ctx, &poly_sig, &expected_sig, &unsolved_callee, idx, allow_skolems)
        {
          let inst_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inst_sig)));
          let _ = bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut bindings, ctx.ns);
        }
      }
      if !ret_hint_applied && !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
        ret_hint_applied = true;
        let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
      }
      let unchanged = bindings.len() == prev_len && prev_snapshot.iter().all(|(k, v)| bindings.get(k) == Some(v));
      if unchanged {
        break;
      }
    }
  }

  if !generics.is_empty() && !contains_dynamic_type(&effective_ret_hint) {
    let _ = bind_generic_vars(ctx.env, &fn_sig.return_type, &effective_ret_hint, generics, &mut bindings, ctx.ns);
  }

  // Validate deferred polymorphic callbacks against the settled final bindings.
  for (idx, actual_arg) in arg_tys.iter().enumerate() {
    let expected_tmpl = if idx < fixed_count {
      &fn_sig.arg_types[idx]
    } else if let Some(rest_ty) = &fn_sig.rest_type {
      rest_ty
    } else {
      break;
    };
    if !is_deferred_poly_callback(actual_arg, expected_tmpl) {
      continue;
    }
    let unsolved_callee: HashSet<String> = generics
      .iter()
      .map(|g| canonical_type_var_name(g).to_owned())
      .filter(|bare| !bindings.contains_key(bare.as_str()) && !bindings.contains_key(format!("'{bare}").as_str()))
      .collect();
    let partial = expected_tmpl.substitute_type_vars(&bindings);
    if let (Some(poly_sig), Some(expected_sig)) = (ctx.env.resolve_to_fn(actual_arg, ctx.ns), ctx.env.resolve_to_fn(&partial, ctx.ns))
      && let Some(inst_sig) = instantiate_poly_fn_against(ctx, &poly_sig, &expected_sig, &unsolved_callee, idx, true)
    {
      let inst_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inst_sig)));
      let mut check_bindings = bindings.clone();
      if !bind_generic_vars(ctx.env, expected_tmpl, &inst_ty, generics, &mut check_bindings, ctx.ns) {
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
    if (allow_stdlib_open_params || ctx.allow_decode_dyn || (ctx.js_target_mode && fn_sig.open_reason.0 == Some(FnOpenReason::Decode)))
      && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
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

  let mut ret_ty = if bindings.is_empty() {
    fn_sig.return_type.clone()
  } else {
    fn_sig.return_type.substitute_type_vars(&bindings)
  };
  if !generics.is_empty()
    && let CalcitTypeAnnotation::Fn(ret_fn) = ret_ty.as_ref()
    && ret_fn.generics.is_empty()
  {
    let mut free_in_ret = Vec::new();
    collect_type_vars_ordered(&ret_ty, &mut free_in_ret);
    let mut rigid_in_ret: HashSet<String> = HashSet::new();
    let mut raw_generalized: Vec<Arc<str>> = Vec::new();
    for v in &free_in_ret {
      let bare = canonical_type_var_name(v);
      let can_generalize = bare.starts_with("#cb")
        || bare.starts_with("#hint_gen_")
        || (bare.starts_with("#callee_gen_") && !phase1_solved_generics.contains(bare));
      if can_generalize {
        raw_generalized.push(v.clone());
      } else {
        rigid_in_ret.insert(bare.to_owned());
      }
    }
    if !raw_generalized.is_empty() {
      let mut alpha_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      let mut clean_generics: Vec<Arc<str>> = Vec::with_capacity(raw_generalized.len());
      let mut used_names: HashSet<String> = rigid_in_ret;
      let mut generalized_bounds = Vec::new();
      for (idx, raw_v) in raw_generalized.into_iter().enumerate() {
        let bare = canonical_type_var_name(&raw_v);
        let preferred = bare
          .strip_prefix("#callee_gen_")
          .and_then(|s| s.split_once('_'))
          .map(|(_, orig)| orig)
          .or_else(|| {
            bare
              .strip_prefix("#hint_gen_")
              .and_then(|s| s.split_once('_'))
              .map(|(_, orig)| orig)
          })
          .or_else(|| bare.strip_prefix("#cb").and_then(|s| s.split_once('_')).map(|(_, orig)| orig))
          .unwrap_or(bare);
        let chosen = if !preferred.starts_with('#') && !used_names.contains(preferred) {
          preferred.to_owned()
        } else {
          let mut n = idx;
          loop {
            let cand = format!("__gen_{n}");
            if !used_names.contains(&cand) {
              break cand;
            }
            n += 1;
          }
        };
        used_names.insert(chosen.clone());
        let chosen_arc: Arc<str> = Arc::from(chosen.as_str());
        if chosen.as_str() != bare {
          let tv = Arc::new(CalcitTypeAnnotation::TypeVar(chosen_arc.clone()));
          alpha_map.insert(Arc::from(bare), tv.clone());
          alpha_map.insert(Arc::from(format!("'{bare}")), tv);
        }
        for bound in fn_sig.where_bounds.iter() {
          let bound_name = canonical_type_var_name(&bound.name);
          let substituted = bindings.get(bound_name);
          let bound_on_variable = match substituted.map(Arc::as_ref) {
            Some(CalcitTypeAnnotation::TypeVar(v)) => canonical_type_var_name(v) == bare,
            Some(_) => false,
            None => bound_name == bare,
          };
          if bound_on_variable {
            generalized_bounds.push(CalcitGenericBound {
              name: chosen_arc.clone(),
              traits: bound.traits.clone(),
            });
          }
        }
        clean_generics.push(chosen_arc);
      }
      let renamed_ret = if alpha_map.is_empty() {
        ret_ty.clone()
      } else {
        ret_ty.substitute_type_vars(&alpha_map)
      };
      if let CalcitTypeAnnotation::Fn(renamed_fn) = renamed_ret.as_ref() {
        let mut poly_ret = renamed_fn.as_ref().clone();
        poly_ret.generics = Arc::new(clean_generics);
        Arc::make_mut(&mut poly_ret.where_bounds).extend(generalized_bounds);
        ret_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly_ret)));
      }
    }
  }
  Some(ret_ty)
}

fn collect_type_vars_ordered(ty: &CalcitTypeAnnotation, out: &mut Vec<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => {
      let bare: Arc<str> = Arc::from(canonical_type_var_name(v));
      if !out.contains(&bare) {
        out.push(bare);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::AssocType(inner, _) => collect_type_vars_ordered(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_type_vars_ordered(k, out);
      collect_type_vars_ordered(v, out);
    }
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => {
      for x in xs.iter() {
        collect_type_vars_ordered(x, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for a in &sig.arg_types {
        collect_type_vars_ordered(a, out);
      }
      if let Some(r) = &sig.rest_type {
        collect_type_vars_ordered(r, out);
      }
      collect_type_vars_ordered(&sig.return_type, out);
    }
    _ => {}
  }
}

fn compute_dissoc_in_lint_type(
  env: &CoreLintEnv<'_>,
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  current_ns: &str,
) -> Option<Arc<CalcitTypeAnnotation>> {
  compute_dissoc_in_lint_type_inner(env, coll_ty, steps, current_ns, false)
}

fn compute_dissoc_in_lint_type_inner(
  env: &CoreLintEnv<'_>,
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  current_ns: &str,
  is_nested: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let is_raising_leaf = |t: &CalcitTypeAnnotation| {
    matches!(
      t,
      CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
        | CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Fn(_)
        | CalcitTypeAnnotation::Struct(..)
        | CalcitTypeAnnotation::StructValue(_)
    ) || env.resolve_struct(t, current_ns).is_some()
  };

  fn may_reach_nested_tuple(
    env: &CoreLintEnv<'_>,
    ty: &Arc<CalcitTypeAnnotation>,
    ns: &str,
    active_refs: &mut HashSet<String>,
    depth: usize,
  ) -> bool {
    if depth > 32 {
      return true;
    }
    if let Some((enum_def, type_args)) = env.resolve_enum(ty, ns) {
      if is_anonymous_enum_def(&enum_def) || enum_def.generics().len() != type_args.len() {
        return true;
      }
      let enum_ns = enum_def
        .definition_ref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or(ns);
      let bindings: HashMap<_, _> = enum_def.generics().iter().cloned().zip(type_args).collect();
      return enum_def.variants_in_declaration_order().into_iter().any(|variant| {
        variant.payload_types.iter().any(|payload| {
          let qualified = env.qualify_type_refs_in_ns(payload, enum_ns);
          let instantiated = qualified.substitute_type_vars(&bindings);
          may_reach_nested_tuple(env, &instantiated, ns, active_refs, depth + 1)
        })
      });
    }
    if let CalcitTypeAnnotation::TypeRef(name, args) = ty.as_ref()
      && args.is_empty()
    {
      let ref_key = format!("{ns}::{name}");
      if !active_refs.insert(ref_key) {
        return false;
      }
      let unfolded = env.unfold_type_alias(ty, ns);
      return match unfolded.as_ref() {
        CalcitTypeAnnotation::Tuple(_) => true,
        CalcitTypeAnnotation::Map(_, v) => may_reach_nested_tuple(env, v, ns, active_refs, depth + 1),
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => {
          may_reach_nested_tuple(env, elem, ns, active_refs, depth + 1)
        }
        CalcitTypeAnnotation::TypeRef(u_name, u_args) => {
          if env.resolve_struct(&unfolded, ns).is_some() {
            false
          } else if u_args.is_empty()
            && let Some((union_key, members)) = env.resolve_union_members_flat(u_name, ns)
          {
            let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns).to_owned();
            if !active_refs.insert(union_key) {
              return false;
            }
            members
              .iter()
              .any(|m| may_reach_nested_tuple(env, m, &decl_ns, active_refs, depth + 1))
          } else {
            true
          }
        }
        _ => may_reach_nested_tuple(env, &unfolded, ns, active_refs, depth + 1),
      };
    }
    let unfolded = env.unfold_type_alias(ty, ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Tuple(_) => true,
      CalcitTypeAnnotation::Map(_, v) => may_reach_nested_tuple(env, v, ns, active_refs, depth + 1),
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => {
        may_reach_nested_tuple(env, elem, ns, active_refs, depth + 1)
      }
      CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::CirruQuote
      | CalcitTypeAnnotation::Fn(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Ref(_, _)
      | CalcitTypeAnnotation::Struct(..)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::Never => false,
      CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::UnionDef(_)) => {
        let Calcit::UnionDef(u) = c.as_ref() else {
          return true;
        };
        u.members()
          .iter()
          .any(|m| may_reach_nested_tuple(env, m, ns, active_refs, depth + 1))
      }
      CalcitTypeAnnotation::TypeRef(name, args) => {
        if env.resolve_struct(&unfolded, ns).is_some() {
          false
        } else if args.is_empty()
          && let Some((union_key, members)) = env.resolve_union_members_flat(name, ns)
        {
          let decl_ns = union_key.rsplit_once('/').map(|(u_ns, _)| u_ns).unwrap_or(ns).to_owned();
          if !active_refs.insert(union_key) {
            return false;
          }
          members
            .iter()
            .any(|m| may_reach_nested_tuple(env, m, &decl_ns, active_refs, depth + 1))
        } else {
          true
        }
      }
      _ => true,
    }
  }

  let unfolded = env.unfold_type_alias(coll_ty, current_ns);
  match steps {
    Some(0) => Some(coll_ty.clone()),
    Some(1) => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) => Some(coll_ty.clone()),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .cloned()
        .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    Some(n) => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(k, v) => {
        let next_v = compute_dissoc_in_lint_type_inner(env, v, Some(n - 1), current_ns, true)?;
        if next_v == *v {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), next_v)))
        }
      }
      CalcitTypeAnnotation::List(elem) => {
        let next_elem = compute_dissoc_in_lint_type_inner(env, elem, Some(n - 1), current_ns, true)?;
        if next_elem == *elem {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(next_elem)))
        }
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let item = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
        let next_item = compute_dissoc_in_lint_type_inner(env, item, Some(n - 1), current_ns, true)?;
        if next_item == *item {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![next_item; slots.len()]))))
        }
      }
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    None => match unfolded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_)
        if !may_reach_nested_tuple(env, coll_ty, current_ns, &mut HashSet::new(), 0) =>
      {
        Some(coll_ty.clone())
      }
      _ => None,
    },
  }
}

fn typed_shortcut_tail_is_proven(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  cont_acc_ty: &Arc<CalcitTypeAnnotation>,
  res_ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  local_scope: &LocalScope,
) -> bool {
  let subst_ty = |t: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    if subst.is_empty() {
      t.clone()
    } else {
      t.substitute_type_vars(subst)
    }
  };
  let expr_ty = subst_ty(&expr.ty);
  if matches!(expr_ty.as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let ctrl_ty = match &args[0].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[0].ty)),
        _ => subst_ty(&args[0].ty),
      };
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[1].ty)),
        _ => subst_ty(&args[1].ty),
      };
      if contains_dynamic_type(&pay_ty) || !ctx.env.is_subtype(&ctrl_ty, &CalcitTypeAnnotation::Bool, ctx.ns) {
        return false;
      }
      match &args[0].kind {
        TypedExprKind::Literal(TypedLiteral::Bool(true)) => ctx.env.is_subtype(&pay_ty, res_ty, ctx.ns),
        TypedExprKind::Literal(TypedLiteral::Bool(false)) => ctx.env.is_subtype(&pay_ty, cont_acc_ty, ctx.ns),
        _ => ctx.env.is_subtype(&pay_ty, cont_acc_ty, ctx.ns) && ctx.env.is_subtype(&pay_ty, res_ty, ctx.ns),
      }
    }
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|tail| typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, subst, local_scope)),
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else {
        return false;
      };
      let mut inner_scope = local_scope.clone();
      let bind_ty = subst_ty(&binding.ty);
      let init_ty = subst_ty(&init.ty);
      let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
        init_ty
      } else {
        bind_ty
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), refined);
      typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, subst, &inner_scope)
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      typed_shortcut_tail_is_proven(ctx, then_branch, cont_acc_ty, res_ty, subst, local_scope)
        && typed_shortcut_tail_is_proven(ctx, else_branch, cont_acc_ty, res_ty, subst, local_scope)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut arm_scope = local_scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              arm_scope.insert((b.sym.clone(), b.idx), subst_ty(&b.ty));
            }
          }
          typed_shortcut_tail_is_proven(ctx, &arm.body, cont_acc_ty, res_ty, subst, &arm_scope)
        })
    }
    _ => false,
  }
}

fn join_nullable_aware(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  tys: &[Arc<CalcitTypeAnnotation>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut has_nil = false;
  let mut non_nil: Vec<Arc<CalcitTypeAnnotation>> = Vec::with_capacity(tys.len());
  for ty in tys {
    let unfolded = ctx.env.unfold_type_alias(ty, ctx.ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Never => {}
      CalcitTypeAnnotation::Nil => {
        has_nil = true;
      }
      CalcitTypeAnnotation::Nullable(inner, _) => {
        has_nil = true;
        non_nil.push(inner.clone());
      }
      _ => non_nil.push(ty.clone()),
    }
  }
  if non_nil.is_empty() {
    return Some(Arc::new(if has_nil {
      CalcitTypeAnnotation::Nil
    } else {
      CalcitTypeAnnotation::Never
    }));
  }
  let base = join_homogeneous_elements(ctx, label, &non_nil, errors)?;
  if has_nil
    && !matches!(
      ctx.env.unfold_type_alias(&base, ctx.ns).as_ref(),
      CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Nil
    )
  {
    Some(Arc::new(CalcitTypeAnnotation::Nullable(
      base,
      crate::calcit::NullableOrigin::Inferred,
    )))
  } else {
    Some(base)
  }
}

fn collect_shortcut_tail_payloads(
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  unresolved_generics: &HashSet<String>,
  local_scope: &LocalScope,
  cont_out: &mut Vec<Arc<CalcitTypeAnnotation>>,
  shortcut_out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let subst_ty = |t: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    if subst.is_empty() {
      t.clone()
    } else {
      t.substitute_type_vars(subst)
    }
  };
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[1].ty)),
        _ => subst_ty(&args[1].ty),
      };
      if contains_dynamic_type(&pay_ty)
        || matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never)
        || mentions_any_type_var(&pay_ty, unresolved_generics)
      {
        return;
      }
      match &args[0].kind {
        TypedExprKind::Literal(TypedLiteral::Bool(false)) => cont_out.push(pay_ty),
        TypedExprKind::Literal(TypedLiteral::Bool(true)) => shortcut_out.push(pay_ty),
        _ => {
          cont_out.push(pay_ty.clone());
          shortcut_out.push(pay_ty);
        }
      }
    }
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last() {
        collect_shortcut_tail_payloads(tail, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      if let Some(tail) = body.last() {
        let mut inner_scope = local_scope.clone();
        let bind_ty = subst_ty(&binding.ty);
        let init_ty = subst_ty(&init.ty);
        let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
          init_ty
        } else {
          bind_ty
        };
        inner_scope.insert((binding.sym.clone(), binding.idx), refined);
        collect_shortcut_tail_payloads(tail, subst, unresolved_generics, &inner_scope, cont_out, shortcut_out);
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      collect_shortcut_tail_payloads(then_branch, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
      collect_shortcut_tail_payloads(else_branch, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        let mut arm_scope = local_scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_scope.insert((b.sym.clone(), b.idx), subst_ty(&b.ty));
          }
        }
        collect_shortcut_tail_payloads(&arm.body, subst, unresolved_generics, &arm_scope, cont_out, shortcut_out);
      }
    }
    _ => {}
  }
}

fn collect_shortcut_payload_types(
  ctx: &FnVerifyCtx<'_, '_>,
  reducer_expr: &TypedExpr,
  cb_sig: &CalcitFnTypeAnnotation,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> (Vec<Arc<CalcitTypeAnnotation>>, Vec<Arc<CalcitTypeAnnotation>>) {
  let mut cont_out = Vec::new();
  let mut shortcut_out = Vec::new();
  match &reducer_expr.kind {
    TypedExprKind::Lambda(lambda) if !lambda.is_async && lambda.rest_param.is_none() && lambda.params.len() == 2 => {
      let Some(tail) = lambda.body.last() else {
        return (cont_out, shortcut_out);
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if !cb_sig.generics.is_empty() {
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, init_ty, &cb_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[1].ty, elem_ty, &cb_sig.generics, &mut subst, ctx.ns);
      }
      let unresolved: HashSet<String> = cb_sig
        .generics
        .iter()
        .map(|g| canonical_type_var_name(g).to_owned())
        .filter(|bare| !subst.contains_key(bare.as_str()) && !subst.contains_key(format!("'{bare}").as_str()))
        .collect();
      let mut fn_scope = outer_scope.clone();
      let p0_ty = if subst.is_empty() {
        lambda.params[0].ty.clone()
      } else {
        lambda.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        lambda.params[1].ty.clone()
      } else {
        lambda.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      fn_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), p1_ty);
      collect_shortcut_tail_payloads(tail, &subst, &unresolved, &fn_scope, &mut cont_out, &mut shortcut_out);
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if let Some(def_entry) = ctx.env.defs.get(&(ns.clone(), def.clone())).copied()
        && let TypedDefKind::Function(func) = &def_entry.kind
        && !func.is_async
        && func.rest_param.is_none()
        && func.params.len() == 2
        && let Some(tail) = func.body.last()
      {
        let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
        if let Some(poly_sig) = ctx.env.resolve_to_fn(&def_entry.schema, ns.as_ref())
          && !poly_sig.generics.is_empty()
        {
          let _ = bind_generic_vars(ctx.env, &func.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ns.as_ref());
          let _ = bind_generic_vars(ctx.env, &func.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ns.as_ref());
        }
        let unresolved: HashSet<String> = cb_sig
          .generics
          .iter()
          .map(|g| canonical_type_var_name(g).to_owned())
          .filter(|bare| !subst.contains_key(bare.as_str()) && !subst.contains_key(format!("'{bare}").as_str()))
          .collect();
        let mut fn_scope = LocalScope::new();
        let p0_ty = if subst.is_empty() {
          func.params[0].ty.clone()
        } else {
          func.params[0].ty.substitute_type_vars(&subst)
        };
        let p1_ty = if subst.is_empty() {
          func.params[1].ty.clone()
        } else {
          func.params[1].ty.substitute_type_vars(&subst)
        };
        fn_scope.insert((func.params[0].sym.clone(), func.params[0].idx), p0_ty);
        fn_scope.insert((func.params[1].sym.clone(), func.params[1].idx), p1_ty);
        collect_shortcut_tail_payloads(tail, &subst, &unresolved, &fn_scope, &mut cont_out, &mut shortcut_out);
      }
    }
    _ => {}
  }
  (cont_out, shortcut_out)
}

#[allow(clippy::too_many_arguments)]
fn typed_shortcut_payload_is_proven(
  ctx: &FnVerifyCtx<'_, '_>,
  reducer_expr: &TypedExpr,
  eff_cb: &CalcitFnTypeAnnotation,
  cont_acc_ty: &Arc<CalcitTypeAnnotation>,
  res_ty: &Arc<CalcitTypeAnnotation>,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> bool {
  if contains_dynamic_type(res_ty) || eff_cb.is_async_invocation() {
    return false;
  }
  match &reducer_expr.kind {
    TypedExprKind::Lambda(lambda) => {
      if lambda.is_async || lambda.rest_param.is_some() || lambda.params.len() != 2 {
        return false;
      }
      if matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let Some(tail) = lambda.body.last() else {
        return false;
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if let Some(poly_sig) = ctx.env.resolve_to_fn(&reducer_expr.ty, ctx.ns)
        && !poly_sig.generics.is_empty()
      {
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, cont_acc_ty, &poly_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ctx.ns);
      }
      let mut fn_scope = outer_scope.clone();
      let p0_ty = if subst.is_empty() {
        lambda.params[0].ty.clone()
      } else {
        lambda.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        lambda.params[1].ty.clone()
      } else {
        lambda.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      fn_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), p1_ty);
      typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, &subst, &fn_scope)
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let Some(def_entry) = ctx.env.defs.get(&(ns.clone(), def.clone())).copied() else {
        return false;
      };
      let TypedDefKind::Function(func) = &def_entry.kind else {
        return false;
      };
      if func.is_async || func.rest_param.is_some() || func.params.len() != 2 {
        return false;
      }
      if matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let Some(tail) = func.body.last() else {
        return false;
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if let Some(poly_sig) = ctx.env.resolve_to_fn(&def_entry.schema, ns.as_ref())
        && !poly_sig.generics.is_empty()
      {
        let _ = bind_generic_vars(
          ctx.env,
          &func.params[0].ty,
          cont_acc_ty,
          &poly_sig.generics,
          &mut subst,
          ns.as_ref(),
        );
        let _ = bind_generic_vars(ctx.env, &func.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ns.as_ref());
        let _ = bind_generic_vars(ctx.env, &func.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ns.as_ref());
      }
      let mut fn_scope = LocalScope::new();
      let p0_ty = if subst.is_empty() {
        func.params[0].ty.clone()
      } else {
        func.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        func.params[1].ty.clone()
      } else {
        func.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((func.params[0].sym.clone(), func.params[0].idx), p0_ty);
      fn_scope.insert((func.params[1].sym.clone(), func.params[1].idx), p1_ty);
      let callee_ctx = FnVerifyCtx {
        env: ctx.env,
        ns: ns.as_ref(),
        owner: ctx.owner,
        recur_target: Some(func),
        type_var_bounds: ctx.type_var_bounds.clone(),
        js_target_mode: ctx.js_target_mode,
        allow_decode_dyn: ctx.allow_decode_dyn,
      };
      typed_shortcut_tail_is_proven(&callee_ctx, tail, cont_acc_ty, res_ty, &subst, &fn_scope)
    }
    _ => matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never),
  }
}

fn mentions_any_type_var(ty: &CalcitTypeAnnotation, targets: &HashSet<String>) -> bool {
  if targets.is_empty() {
    return false;
  }
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => targets.contains(canonical_type_var_name(v)),
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => mentions_any_type_var(inner, targets),
    CalcitTypeAnnotation::Map(k, v) => mentions_any_type_var(k, targets) || mentions_any_type_var(v, targets),
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => xs.iter().any(|x| mentions_any_type_var(x, targets)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| mentions_any_type_var(a, targets))
        || sig.rest_type.as_deref().is_some_and(|r| mentions_any_type_var(r, targets))
        || mentions_any_type_var(&sig.return_type, targets)
    }
    _ => false,
  }
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature.
/// The callback's generics are first renamed apart (so `'T` in `identity` never collides with a
/// callee's `'T`), then bound from the expected parameter types that do not mention unsolved callee
/// generics (allowing rigid enclosing type parameters like `'C` with `:where` bounds).
fn instantiate_poly_fn_against(
  ctx: &FnVerifyCtx<'_, '_>,
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved_callee_generics: &HashSet<String>,
  arg_slot: usize,
  allow_unbound_cb_params: bool,
) -> Option<CalcitFnTypeAnnotation> {
  let env = ctx.env;
  let current_ns = ctx.ns;
  let mut renaming: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut fresh_names: Vec<Arc<str>> = Vec::with_capacity(poly.generics.len());
  for g in poly.generics.iter() {
    let bare = canonical_type_var_name(g);
    let fresh: Arc<str> = Arc::from(format!("#cb{arg_slot}_{bare}"));
    let fresh_ty = Arc::new(CalcitTypeAnnotation::TypeVar(fresh.clone()));
    renaming.insert(g.clone(), fresh_ty.clone());
    renaming.insert(Arc::from(bare), fresh_ty.clone());
    renaming.insert(Arc::from(format!("'{bare}")), fresh_ty);
    fresh_names.push(fresh);
  }
  let fresh_args: Vec<Arc<CalcitTypeAnnotation>> = poly.arg_types.iter().map(|a| a.substitute_type_vars(&renaming)).collect();
  let fresh_rest = poly.rest_type.as_ref().map(|r| r.substitute_type_vars(&renaming));
  let fresh_ret = poly.return_type.substitute_type_vars(&renaming);

  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (idx, expected_param) in expected.arg_types.iter().enumerate() {
    if mentions_any_type_var(expected_param, unsolved_callee_generics)
      || (!ctx.allow_decode_dyn && contains_dynamic_type(expected_param))
    {
      continue;
    }
    let Some(tmpl) = fresh_args.get(idx).or(fresh_rest.as_ref()) else {
      break;
    };
    if !bind_generic_vars(env, tmpl, expected_param, &fresh_names, &mut bindings, current_ns) {
      return None;
    }
  }
  if !mentions_any_type_var(&expected.return_type, unsolved_callee_generics)
    && (!ctx.allow_decode_dyn && !contains_dynamic_type(&expected.return_type) || ctx.allow_decode_dyn)
    && !is_any_enum_type(&expected.return_type)
    && !bind_generic_vars(env, &fresh_ret, &expected.return_type, &fresh_names, &mut bindings, current_ns)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names.iter().map(|f| canonical_type_var_name(f).to_owned()).collect();
  let inst_ret = fresh_ret.substitute_type_vars(&bindings);
  if mentions_any_type_var(&inst_ret, &fresh_set) {
    return None;
  }
  let inst_args: Vec<Arc<CalcitTypeAnnotation>> = fresh_args.iter().map(|a| a.substitute_type_vars(&bindings)).collect();
  let inst_rest = fresh_rest.as_ref().map(|r| r.substitute_type_vars(&bindings));
  if !allow_unbound_cb_params
    && (inst_args.iter().any(|a| mentions_any_type_var(a, &fresh_set))
      || inst_rest.as_ref().is_some_and(|r| mentions_any_type_var(r, &fresh_set)))
  {
    return None;
  }
  for wb in poly.where_bounds.iter() {
    let bare = canonical_type_var_name(&wb.name);
    let fresh_key = format!("#cb{arg_slot}_{bare}");
    if let Some(bound_ty) = bindings.get(fresh_key.as_str()) {
      for req in wb.traits.iter() {
        if !env.type_implements_trait(bound_ty, req, current_ns, &ctx.type_var_bounds) {
          return None;
        }
      }
    }
  }
  let mut inst = poly.clone();
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
  inst.arg_types = inst_args;
  inst.rest_type = inst_rest;
  inst.return_type = inst_ret;
  Some(inst)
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
  let unfolded_tmpl = env.unfold_raw(template, current_ns);
  let unfolded_actual = env.unfold_type_alias(actual, current_ns);
  match unfolded_tmpl.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) if generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(name)) => {
      let bare = canonical_type_var_name(name);
      let bare_key: Arc<str> = Arc::from(bare);
      let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
      if let Some(existing) = bindings.get(&bare_key).or_else(|| bindings.get(&ticked_key)) {
        if existing == actual {
          return true;
        }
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
    CalcitTypeAnnotation::List(t_inner) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::List(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Tuple(slots) => {
        if let Some(elem) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          bind_generic_vars(env, t_inner, elem, generics, bindings, current_ns)
        } else {
          true
        }
      }
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Set(t_inner) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Set(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Ref(t_inner, _) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Ref(a_inner, _) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      _ => true,
    },
    CalcitTypeAnnotation::Variadic(t_inner) => bind_generic_vars(env, t_inner, actual, generics, bindings, current_ns),
    CalcitTypeAnnotation::Nullable(t_inner, o1) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Nullable(a_inner, o2) if o1 == o2 => {
        bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Map(tk, tv) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Map(ak, av) => {
        bind_generic_vars(env, tk, ak, generics, bindings, current_ns) && bind_generic_vars(env, tv, av, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Tuple(t_items) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Tuple(a_items) if t_items.len() == a_items.len() => t_items
        .iter()
        .zip(a_items.iter())
        .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns)),
      _ => true,
    },
    CalcitTypeAnnotation::Struct(_, t_args) => {
      if let Some((_, a_args)) = env.resolve_struct(&unfolded_actual, current_ns)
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
      if let Some((_, a_args)) = env.resolve_enum(&unfolded_actual, current_ns)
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
      if let Some((_, a_args)) = env.resolve_struct(&unfolded_actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      if let Some((_, a_args)) = env.resolve_enum(&unfolded_actual, current_ns)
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
      if let Some(a_sig) = env.resolve_to_fn(&unfolded_actual, current_ns)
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
    collect_buflist_pushes_for_lint(ctx, expr, target_sym, target_idx, scope, &mut elems);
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
  ctx: &FnVerifyCtx<'_, '_>,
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
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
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
        if let CalcitTypeAnnotation::List(inner) = ctx.env.unfold_type_alias(&list_ty, ctx.ns).as_ref()
          && !contains_dynamic_type(inner)
        {
          out.push(inner.clone());
        }
      }
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_buflist_pushes_for_lint(ctx, init, target_sym, target_idx, scope, out);
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        return;
      }
      let mut next_scope = scope.clone();
      next_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
      for b in body {
        collect_buflist_pushes_for_lint(ctx, b, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_buflist_pushes_for_lint(ctx, cond, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, then_branch, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, else_branch, target_sym, target_idx, scope, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_buflist_pushes_for_lint(ctx, x, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_buflist_pushes_for_lint(ctx, callee, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_buflist_pushes_for_lint(ctx, receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_buflist_pushes_for_lint(ctx, trait_ref, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_buflist_pushes_for_lint(ctx, scrutinee, target_sym, target_idx, scope, out);
      for arm in arms {
        collect_buflist_pushes_for_lint(ctx, &arm.body, target_sym, target_idx, scope, out);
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
        collect_buflist_pushes_for_lint(ctx, item, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_buflist_pushes_for_lint(ctx, v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out)
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out);
      for u in updates {
        collect_buflist_pushes_for_lint(ctx, &u.value, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_buflist_pushes_for_lint(ctx, p, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_buflist_pushes_for_lint(ctx, k, target_sym, target_idx, scope, out);
        collect_buflist_pushes_for_lint(ctx, v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, value, target_sym, target_idx, scope, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_buflist_pushes_for_lint(ctx, c, target_sym, target_idx, scope, out))
    }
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
    let _guard = program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    let extracted = program::extract_program_data(&snap).expect("extract program data");
    *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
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
      location: None,
    }
  }

  fn str_lit(s: &str) -> TypedExpr {
    TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(s))),
      location: None,
    }
  }

  fn bool_lit(b: bool) -> TypedExpr {
    TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(b)),
      location: None,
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
      location: None,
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
          location: None,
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
      location: None,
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
          location: None,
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
      location: None,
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
          location: None,
        },
        TypedExpr {
          ty: num_ty(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from("test.lint"),
            callee_def: Arc::from("target"),
            args: vec![str_lit("wrong-type"), bool_lit(true)],
          },
          location: None,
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
      location: None,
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
      location: None,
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
      location: None,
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
      location: None,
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
          location: None,
        }],
      },
      location: None,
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
          location: None,
        }),
        target_ty: num_ty(),
        type_key: Arc::from(num_key.as_str()),
        type_hash: num_hash,
      },
      location: None,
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
      associated_types: Arc::new(vec![]),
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
          location: None,
        }),
        trait_def: binary_trait,
      },
      location: None,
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
        callee_def: Arc::from("&get-raw"),
        args: vec![str_lit("|a"), num_lit(0.0)],
      },
      location: None,
    };
    let forged_global = TypedExpr {
      // Forged static `Unit` annotation on a `Dynamic`-carrying global ref!
      ty: unit_ty,
      kind: TypedExprKind::GlobalRef {
        ns: Arc::from("calcit.core"),
        def: Arc::from("&impl:get"),
        def_id: None,
      },
      location: None,
    };
    let do_block = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::Do(vec![forged_call, forged_global, num_lit(0.0)]),
      location: None,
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
      location: None,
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

    let try_js_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![str_ty(), str_ty()]),
      )),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs {
        body: Box::new(str_lit("ok")),
        is_async: false,
      }),
      location: None,
    };
    let try_js_fn = TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: try_js_expr.ty.clone(),
      body: vec![try_js_expr],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let mut try_js_program = program;
    try_js_program.modules.get_mut("test.js_lint").expect("module").defs.insert(
      Arc::from("probe-try-js"),
      TypedDef {
        ns: Arc::from("test.js_lint"),
        name: Arc::from("probe-try-js"),
        schema: fn_type_from_typed_fn(&try_js_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(try_js_fn),
      },
    );
    let try_js_errs = verify_typed_program(&try_js_program).expect_err("portable Core Lint must reject TryJs");
    assert!(
      try_js_errs
        .iter()
        .any(|e| e.owner == "test.js_lint/probe-try-js" && e.kind == CoreLintErrorKind::JsHostBoundary),
      "expected JsHostBoundary on probe-try-js, got: {try_js_errs:?}"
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
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: point_ty,
          kind: TypedExprKind::StructConstruct {
            struct_def: Some(point_def),
            fields: vec![(EdnTag::from("x"), num_lit(3.0)), (EdnTag::from("y"), num_lit(4.0))],
          },
          location: None,
        }),
      },
      location: None,
    };

    let opt_num_ty = core_option_type(num_ty());
    let res_str_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![str_ty(), str_ty()]),
    ));
    let mismatch_enum_if = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
      kind: TypedExprKind::If {
        cond: Box::new(bool_lit(false)),
        then_branch: Box::new(TypedExpr {
          ty: opt_num_ty.clone(),
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("Some"),
            args: vec![num_lit(1.0)],
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: res_str_ty,
          kind: TypedExprKind::EnumConstruct {
            enum_def: CORE_STDLIB_INDEX.enums.get("calcit.core/Result").cloned(),
            variant: EdnTag::from("ok"),
            variant_index: Some(1),
            payloads: vec![str_lit("hi")],
          },
          location: None,
        }),
      },
      location: None,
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
            location: None,
          },
          num_lit(1.0),
          str_lit("bad"),
        ],
      },
      location: None,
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
            location: None,
          },
          num_lit(1.0),
        ],
      },
      location: None,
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
      Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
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
      location: None,
    };

    // Valid `(&apply-proc "|&+" ([] 1 2))` synthesizing `Number`.
    let valid_apply = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&+"), num_list_lit.clone()],
      },
      location: None,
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
      location: None,
    };
    let bad_name_ty = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![num_lit(1.0), num_list_lit.clone()],
      },
      location: None,
    };
    let bad_tail_ty = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![str_lit("count"), num_lit(1.0)],
      },
      location: None,
    };
    let dyn_leak = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Dynamic),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: vec![str_lit("count"), num_list_lit.clone()],
      },
      location: None,
    };
    let forged_proc_ret = TypedExpr {
      ty: str_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&+"), num_list_lit],
      },
      location: None,
    };
    let tup_num_str = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), str_ty()]))),
      kind: TypedExprKind::TupleLiteral {
        elements: vec![num_lit(7.0), str_lit("ok")],
      },
      location: None,
    };
    let spread_tup_args = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tup_num_str.ty.clone(), num_ty()]))),
      kind: TypedExprKind::TupleLiteral {
        elements: vec![tup_num_str, num_lit(1.0)],
      },
      location: None,
    };
    let forged_tuple_nth = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: vec![str_lit("&list:nth"), spread_tup_args],
      },
      location: None,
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

  #[test]
  fn strips_defmacro_and_deftype_and_verifies_unions_aliases_slots_never_impls_and_fn_keys() {
    let snapshot_text = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'demo.lib/Op
  :files $ {}
    'demo.lib $ %{} 'FileEntry
      :defs $ {}
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Op
            :ping Number
            :pong
          :examples $ []
          :schema nil
        'remote-double $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn remote-double (x) (&+ x x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.lib
    'demo.main $ %{} 'FileEntry
      :defs $ {}
        'm-inc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro m-inc (x)
            quasiquote $ &+ (~ x) 1
          :examples $ []
          :schema $ quote $ Macro (Expr Number) (-> (Expr Number))
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Pair (:generics T) $ Tuple T T
          :examples $ []
          :schema nil
        'MapAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype MapAlias (:generics K V) $ Map K V
          :examples $ []
          :schema nil
        'Payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Payload Number Op
          :examples $ []
          :schema nil
        'Summable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Summable
            .sum-extra $ Fn Self (& Number) (-> Number)
          :examples $ []
          :schema nil
        'Box:Summable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Box Summable
            .sum-extra $ fn (self & xs)
              foldl xs (:base self) &+
          :examples $ []
          :schema nil
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:base Number) (:impls Summable)
          :examples $ []
          :schema nil
        'accept-payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-payload (p)
            match p
              (Number n) n
              (Op _op) 0
          :examples $ []
          :schema $ quote $ Fn Payload (-> Number)
        'handle-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle-slot (op)
            match op
              (:ping n) n
              (:pong) 0
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Number)
        'poly-id-t $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-id-t (t) t
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
        'poly-id-v $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn poly-id-v (v) v
          :examples $ []
          :schema $ quote $ Fn V (-> V) (:generics V)
        'tuple-double $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn tuple-double (p)
            map p remote-double
          :examples $ []
          :schema $ quote $ Fn (Pair Number) (-> (Pair Number))
        'dissoc-fn-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dissoc-fn-key (m k) (&map:dissoc m k)
          :examples $ []
          :schema $ quote $ Fn (MapAlias Fn Number) Fn (-> (MapAlias Fn Number))
        'empty-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-collections (opt flag)
            let
                r $ ref ([])
                xs $ option:unwrap-or opt ([])
                ys $ if flag xs ([])
                ms $ if flag ({} (:a 1)) ({})
                ss $ if flag (#{} 1) (#{})
              reset! r ([])
              &+ (count ys) (&+ (count ms) (count ss))
          :examples $ []
          :schema $ quote $ Fn (Option (List Number)) Bool (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b $ Box :base (m-inc 4)
                s1 $ .sum-extra b 1 2 3
                s2 $ accept-payload 10
                s3 $ accept-payload (Op :ping 7)
                s4 $ handle-slot (Op :ping 9)
                s5 $ (if true poly-id-t poly-id-v) 5
                tp $ tuple-double ([] 3 4)
                _m $ dissoc-fn-key ({}) remote-double
                s6 $ empty-collections (Option :none) true
              &+ s1 (&+ s2 (&+ s3 (&+ s4 (&+ s5 (&+ (&list:nth tp 0) s6)))))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
          :require
            demo.lib :refer $ Op remote-double
"#;

    let lowered = {
      let _guard = program::lock_program_test_state();
      let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
      let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
      let core = crate::load_core_snapshot().expect("load core snapshot");
      for (core_ns, file) in core.files {
        snap.files.entry(core_ns).or_insert(file);
      }
      let all_project_ns: HashSet<String> = HashSet::from(["demo.lib".to_owned(), "demo.main".to_owned()]);
      preprocess::set_project_namespaces(&all_project_ns);
      let extracted = program::extract_program_data(&snap).expect("extract program data");
      *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
      let core_warnings = RefCell::new(vec![]);
      preprocess::ensure_ns_def_compiled(
        crate::calcit::CORE_NS,
        crate::calcit::BUILTIN_IMPLS_ENTRY,
        &core_warnings,
        &CallStackList::default(),
      )
      .expect("bootstrap core impls");
      let warnings = RefCell::new(vec![]);
      for (ns, def) in [
        ("demo.lib", "Op"),
        ("demo.lib", "remote-double"),
        ("demo.main", "m-inc"),
        ("demo.main", "Pair"),
        ("demo.main", "MapAlias"),
        ("demo.main", "Payload"),
        ("demo.main", "Summable"),
        ("demo.main", "Box"),
        ("demo.main", "Box:Summable"),
        ("demo.main", "accept-payload"),
        ("demo.main", "handle-slot"),
        ("demo.main", "poly-id-t"),
        ("demo.main", "poly-id-v"),
        ("demo.main", "tuple-double"),
        ("demo.main", "dissoc-fn-key"),
        ("demo.main", "empty-collections"),
        ("demo.main", "main!"),
      ] {
        preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
          .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
      }
      let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
      // Lower ONLY `demo.main` as a subset namespace so `demo.lib/*` and `calcit.core/println`
      // must come exclusively from `TypedProgram.external_schemas`.
      let subset_ns: HashSet<String> = HashSet::from(["demo.main".to_owned()]);
      let lowered = lower_compiled_program(&compiled, Some(&subset_ns)).expect("lower subset to Typed Core IR");
      {
        let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
        *data = Default::default();
      }
      crate::calcit::clear_type_slots();
      lowered
    };

    let main_mod = lowered.modules.get("demo.main").expect("demo.main module");
    assert!(
      !main_mod.defs.contains_key("m-inc"),
      "defmacro must be stripped from lowered TypedModule"
    );
    assert!(
      !main_mod.defs.contains_key("Pair") && !main_mod.defs.contains_key("MapAlias"),
      "deftype aliases must be stripped from lowered TypedModule"
    );
    assert!(
      main_mod.defs.contains_key("Payload"),
      "defunion remains lowered cleanly without Opaque or :union-def mismatch"
    );

    for builtin_io in ["println", "eprintln", "echo"] {
      assert!(
        lowered.external_schemas.contains_key(&(Arc::from(CORE_NS), Arc::from(builtin_io))),
        "expected `(calcit.core, {builtin_io})` in TypedProgram.external_schemas"
      );
    }

    let audit = crate::typed_ir::audit_static_core_ir(&lowered);
    assert!(
      audit.opaque_expressions.is_empty(),
      "expected zero Opaque expressions after stripping defmacro/deftype, got: {:?}",
      audit.opaque_expressions
    );
    assert!(
      audit.dynamic_expressions.is_empty(),
      "expected zero Dynamic expressions, got: {:?}",
      audit.dynamic_expressions
    );

    verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("expected subset TypedProgram to pass CoreLint cleanly, got errors: {errs:#?}");
    });
    crate::typed_ir::validate_reachable_typed_js_target(&lowered, &[("demo.main", "main!")])
      .expect("validate_reachable_typed_js_target should accept verified static program");
  }

  #[test]
  fn validate_reachable_typed_js_target_enforces_core_lint_while_allowing_js_ffi() {
    let ok_snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :modules $ []
  :files $ {}
    'demo.ffi $ %{} 'FileEntry
      :defs $ {}
        'node-arch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn node-arch () |arm64
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => process.arch")
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (node-arch)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;
    let ok_program = compile_and_lower_snapshot(ok_snapshot, "demo.ffi", &["node-arch", "main!"]);
    crate::typed_ir::validate_reachable_typed_js_target(&ok_program, &[("demo.ffi", "main!")])
      .expect("authorized :js-ffi JsHostBoundary must pass JS target validation");

    // Forged static-typed program: zero `Dynamic` and zero `Opaque`, so `audit_typed_js_target_ir`
    // is clean, yet CoreLint detects `TypeMismatch` and `ArityMismatch` and blocks `calcit js`.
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
          ty: num_ty(),
        },
      ],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![num_lit(0.0)],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let forged_bad_arg = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from("demo.bad"),
        callee_def: Arc::from("add2"),
        args: vec![num_lit(1.0), str_lit("forged")],
      },
      location: None,
    };
    let forged_bad_arity = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from("demo.bad"),
        callee_def: Arc::from("add2"),
        args: vec![num_lit(1.0)],
      },
      location: None,
    };
    let main_fn = TypedFn {
      params: vec![],
      rest_param: None,
      return_ty: num_ty(),
      body: vec![forged_bad_arg, forged_bad_arity],
      export_kind: TypedExportKind::Normal,
      is_async: false,
    };
    let mut bad_defs = BTreeMap::new();
    bad_defs.insert(
      Arc::from("add2"),
      TypedDef {
        ns: Arc::from("demo.bad"),
        name: Arc::from("add2"),
        schema: fn_type_from_typed_fn(&callee_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(callee_fn),
      },
    );
    bad_defs.insert(
      Arc::from("main!"),
      TypedDef {
        ns: Arc::from("demo.bad"),
        name: Arc::from("main!"),
        schema: fn_type_from_typed_fn(&main_fn),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Function(main_fn),
      },
    );
    let mut bad_modules = BTreeMap::new();
    bad_modules.insert(
      Arc::from("demo.bad"),
      TypedModule {
        namespace: Arc::from("demo.bad"),
        defs: bad_defs,
      },
    );
    let bad_program = TypedProgram {
      modules: bad_modules,
      ..Default::default()
    };
    let static_audit = crate::typed_ir::audit_typed_js_target_ir(&bad_program);
    assert!(
      static_audit.is_clean_static_core(),
      "precondition: forged program must pass static-core Dynamic/Opaque audit alone"
    );
    let errs = crate::typed_ir::validate_reachable_typed_js_target(&bad_program, &[("demo.bad", "main!")])
      .expect_err("validate_reachable_typed_js_target must enforce CoreLint and reject forged program");
    assert!(
      errs.iter().any(|e| e.contains("[type-mismatch]")) && errs.iter().any(|e| e.contains("[arity-mismatch]")),
      "expected CoreLint [type-mismatch] and [arity-mismatch] in JS target validation errors, got: {errs:#?}"
    );
  }

  fn generic_fn_ty(var: &str, bounds: Vec<Arc<CalcitTrait>>) -> CalcitTypeAnnotation {
    let tv = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(var)));
    let where_bounds = if bounds.is_empty() {
      vec![]
    } else {
      vec![CalcitGenericBound {
        name: Arc::from(var),
        traits: Arc::new(bounds),
      }]
    };
    CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from(var)]),
      where_bounds: Arc::new(where_bounds),
      arg_types: vec![tv],
      return_type: num_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }))
  }

  #[test]
  fn field_projection_resolves_declaration_and_caller_types_independently() {
    let program = TypedProgram::default();
    let mut env = CoreLintEnv::build(&program);
    for ns in ["decl", "caller"] {
      let mut item = make_point_struct_def().as_ref().clone();
      let path = format!("{ns}/Item");
      item.definition_ref = Some(Arc::from(path.as_str()));
      item.name = EdnTag::new("Item");
      env.structs.insert(path, Arc::new(item));
    }
    let type_ref = |name: &str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name), Arc::new(vec![])));
    let mut wrapper = make_point_struct_def().as_ref().clone();
    wrapper.definition_ref = Some(Arc::from("decl/Box"));
    wrapper.name = EdnTag::new("Box");
    wrapper.generics = Arc::new(vec![Arc::from("T")]);
    wrapper.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))), type_ref("Item")]);
    let receiver_ty = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(wrapper), Arc::new(vec![type_ref("Item")])));
    let receiver = TypedExpr {
      ty: receiver_ty.clone(),
      kind: TypedExprKind::Local {
        sym: Arc::from("receiver"),
        idx: 1,
      },
      location: None,
    };
    let scope = LocalScope::from([((Arc::from("receiver"), 1), receiver_ty)]);
    let ctx = FnVerifyCtx {
      env: &env,
      ns: "caller",
      owner: "caller/project",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: false,
      allow_decode_dyn: false,
    };
    for (index, field, annotation) in [(0, "x", "Item"), (1, "y", "decl/Item")] {
      let projection = TypedExpr {
        ty: type_ref(annotation),
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(receiver.clone()),
          field: EdnTag::new(field),
          field_index: Some(index),
        },
        location: None,
      };
      let mut report = CoreLintReport::default();
      let mut errors = Vec::new();
      assert!(verify_expr(&ctx, &projection, &scope, &mut report, &mut errors).is_some());
      assert!(errors.is_empty(), "{errors:?}");
    }
  }

  #[test]
  fn generic_fn_alpha_equivalence_respects_where_bounds() {
    let program = TypedProgram::default();
    let env = CoreLintEnv::build(&program);
    let eq_trait = CORE_STDLIB_INDEX
      .traits
      .get(&format!("{CORE_NS}/Eq"))
      .cloned()
      .expect("core Eq trait");
    let wide_tuple = |last| {
      let mut slots = vec![num_ty(); 7_000];
      slots.push(Arc::new(last));
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots)))
    };
    assert_ne!(
      CoreLintEnv::syntactic_type_digest_128(&wide_tuple(CalcitTypeAnnotation::Trait(eq_trait.clone())), "test.lint"),
      CoreLintEnv::syntactic_type_digest_128(&wide_tuple(CalcitTypeAnnotation::DynTrait(eq_trait.clone())), "test.lint"),
    );

    let constrained = generic_fn_ty("T", vec![eq_trait.clone()]);
    let unconstrained = generic_fn_ty("V", vec![]);
    let same_bound = generic_fn_ty("V", vec![eq_trait]);
    assert!(
      !env.is_subtype(&constrained, &unconstrained, "test.lint"),
      "`Fn T (:where (T Eq))` must not coerce to an unconstrained `Fn V`"
    );
    assert!(env.is_subtype(&unconstrained, &constrained, "test.lint"));
    assert!(env.is_subtype(&constrained, &same_bound, "test.lint"));

    let ctx = FnVerifyCtx {
      env: &env,
      ns: "test.lint",
      owner: "test.lint/make-callback",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: false,
      allow_decode_dyn: false,
    };
    let mut make = constrained.resolve_to_fn().unwrap().as_ref().clone();
    let mut inner = make.clone();
    inner.generics = Arc::new(vec![]);
    inner.where_bounds = Arc::new(vec![]);
    make.arg_types.clear();
    make.return_type = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(inner)));
    let mut errors = Vec::new();
    let returned = check_fn_signature_call(&ctx, &make, None, false, &[], &DYNAMIC_TYPE, "make-callback", &mut errors)
      .expect("bounded polymorphic callback");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!env.is_subtype(&returned, &unconstrained, "test.lint"));
    assert!(env.is_subtype(&returned, &same_bound, "test.lint"));
  }

  #[test]
  fn union_narrowing_requires_unique_member_and_matching_guard_operands() {
    let lists_union = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::List(num_ty())),
      Arc::new(CalcitTypeAnnotation::List(str_ty())),
    ])));
    let mixed_union = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::List(num_ty())),
      str_ty(),
    ])));
    let mut program = TypedProgram::default();
    program
      .external_schemas
      .insert((Arc::from("#union-members"), Arc::from("test.lint/Lists")), lists_union);
    program
      .external_schemas
      .insert((Arc::from("#union-members"), Arc::from("test.lint/Mixed")), mixed_union);
    let env = CoreLintEnv::build(&program);
    let is_list = |t: &CalcitTypeAnnotation| matches!(t, CalcitTypeAnnotation::List(_));
    let lists_ref = CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Lists"), Arc::new(vec![]));
    let mixed_ref = CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Mixed"), Arc::new(vec![]));
    assert!(
      find_union_member_by_kind(&env, &lists_ref, "test.lint", is_list).is_none(),
      "`list?` must not pick the first of two `List` members"
    );
    assert_eq!(
      find_union_member_by_kind(&env, &mixed_ref, "test.lint", is_list).as_deref(),
      Some(&CalcitTypeAnnotation::List(num_ty()))
    );

    // A forged `&struct:matches?` guard that tests a different local must not narrow `v`.
    let ctx = FnVerifyCtx {
      env: &env,
      ns: "test.lint",
      owner: "test.lint/forged-guard",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: false,
      allow_decode_dyn: false,
    };
    let local = |sym: &str, idx: u16| TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Mixed"), Arc::new(vec![]))),
      kind: TypedExprKind::Local { sym: Arc::from(sym), idx },
      location: None,
    };
    let forged = TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: bool_ty(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::StructQuestion,
            args: vec![local("v", 1)],
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: bool_ty(),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeStructMatches,
            args: vec![
              local("w", 2),
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::StructDef(make_point_struct_def())),
                kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(make_point_struct_def())),
                location: None,
              },
            ],
          },
          location: None,
        }),
        else_branch: Box::new(bool_lit(false)),
      },
      location: None,
    };
    let mut scope: LocalScope = HashMap::new();
    scope.insert((Arc::from("v"), 1), local("v", 1).ty);
    scope.insert((Arc::from("w"), 2), local("w", 2).ty);
    let (then_scope, _) = narrow_scopes_for_if(&ctx, &forged, &scope);
    assert!(
      !then_scope.contains_key(&(Arc::from("#narrowed:v"), 1)),
      "guard on `w` must not narrow `v`"
    );
  }

  #[test]
  fn open_dynamic_callee_synthesizes_dynamic_instead_of_trusting_annotation() {
    let program = TypedProgram::default();
    let env = CoreLintEnv::build(&program);
    let ctx = FnVerifyCtx {
      env: &env,
      ns: "test.lint",
      owner: "test.lint/decode",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: true,
      allow_decode_dyn: true,
    };
    let call = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Dynamic),
          kind: TypedExprKind::Local {
            sym: Arc::from("f"),
            idx: 1,
          },
          location: None,
        }),
        args: vec![num_lit(1.0)],
      },
      location: None,
    };
    let mut scope: LocalScope = HashMap::new();
    scope.insert((Arc::from("f"), 1), Arc::new(CalcitTypeAnnotation::Dynamic));
    let mut report = CoreLintReport::default();
    let mut errors = Vec::new();
    let synth = verify_expr(&ctx, &call, &scope, &mut report, &mut errors);
    assert_eq!(synth.as_deref(), Some(&CalcitTypeAnnotation::Dynamic));
  }

  #[test]
  fn coderabbit_pr3289_soundness_regressions() {
    // 1. Recursive union subtyping rolls back assumptions on return so a failed outer check
    //    cannot poison sibling union alternatives.
    let u_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/U"), Arc::new(vec![])));
    let v_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/V"), Arc::new(vec![])));
    let a_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/A"), Arc::new(vec![])));
    let b_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/B"), Arc::new(vec![])));
    let w_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/W"), Arc::new(vec![])));
    let mut program = TypedProgram::default();
    program.external_schemas.insert(
      (Arc::from("#union-members"), Arc::from("test.lint/U")),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::List(a_ref.clone())),
        Arc::new(CalcitTypeAnnotation::Tag),
      ]))),
    );
    program.external_schemas.insert(
      (Arc::from("#union-members"), Arc::from("test.lint/V")),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::List(b_ref.clone())),
        str_ty(),
      ]))),
    );
    program.external_schemas.insert(
      (Arc::from("#union-members"), Arc::from("test.lint/A")),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(
        u_ref.clone(),
      ))]))),
    );
    program.external_schemas.insert(
      (Arc::from("#union-members"), Arc::from("test.lint/B")),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(
        v_ref.clone(),
      ))]))),
    );
    program.external_schemas.insert(
      (Arc::from("#union-members"), Arc::from("test.lint/W")),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![v_ref.clone(), b_ref]))),
    );
    let env = CoreLintEnv::build(&program);
    assert!(
      !env.is_subtype(&u_ref, &v_ref, "test.lint"),
      "U = List<A> | Tag must not be a subtype of V = List<B> | String"
    );
    assert!(
      !env.is_subtype(&a_ref, &w_ref, "test.lint"),
      "failed U <: V check must not leave A <: B active for sibling union alternative B"
    );

    // 2. Finite-arity function must be rejected for an unbounded variadic callback signature.
    let fixed_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty()],
      return_type: num_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }));
    let variadic_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty()],
      return_type: num_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: Some(num_ty()),
      features: Arc::new(HashSet::new()),
    }));
    assert!(
      !env.is_subtype(&fixed_fn, &variadic_fn, "test.lint"),
      "finite-arity Fn(Number) -> Number must not satisfy variadic Fn(Number, & Number) -> Number"
    );

    // 3. `nil?` / `&nil?` must not narrow `JsNullish<String>`, `list?` on `TypeVar` must not infer `List<Never>`,
    //    and `&struct?` must preserve a known nominal struct `Point`.
    let ctx = FnVerifyCtx {
      env: &env,
      ns: "test.lint",
      owner: "test.lint/narrowing",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: true,
      allow_decode_dyn: false,
    };
    let mut scope: LocalScope = HashMap::new();
    let js_nullish_str = Arc::new(CalcitTypeAnnotation::Nullable(str_ty(), crate::calcit::NullableOrigin::JsHost));
    let tvar_t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let point_ty = Arc::new(CalcitTypeAnnotation::StructValue(make_point_struct_def()));
    scope.insert((Arc::from("s"), 1), js_nullish_str.clone());
    scope.insert((Arc::from("t"), 2), tvar_t.clone());
    scope.insert((Arc::from("p"), 3), point_ty.clone());

    let nil_check = TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NilQuestion,
        args: vec![TypedExpr {
          ty: js_nullish_str.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("s"),
            idx: 1,
          },
          location: None,
        }],
      },
      location: None,
    };
    let (_, else_scope) = narrow_scopes_for_if(&ctx, &nil_check, &scope);
    assert_eq!(
      else_scope.get(&(Arc::from("s"), 1)),
      Some(&js_nullish_str),
      "`&nil?` must not narrow `JsNullish<String>` to `String`"
    );

    let list_check = TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::ListQuestion,
        args: vec![TypedExpr {
          ty: tvar_t.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("t"),
            idx: 2,
          },
          location: None,
        }],
      },
      location: None,
    };
    let (then_scope, _) = narrow_scopes_for_if(&ctx, &list_check, &scope);
    let expected_skolem_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
      "#list_elem_t_2",
    )))));
    assert_eq!(
      then_scope.get(&(Arc::from("t"), 2)),
      Some(&expected_skolem_list),
      "`&list?` on `TypeVar` must narrow to an existential `List<#list_elem_...>`, never `List<Never>`"
    );
    assert!(
      !env.is_subtype(&expected_skolem_list, &Arc::new(CalcitTypeAnnotation::List(num_ty())), "test.lint"),
      "`&list?` existential element skolem must not be assignable to `List<Number>`"
    );

    let struct_check = TypedExpr {
      ty: bool_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::StructQuestion,
        args: vec![TypedExpr {
          ty: point_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("p"),
            idx: 3,
          },
          location: None,
        }],
      },
      location: None,
    };
    let (then_scope, _) = narrow_scopes_for_if(&ctx, &struct_check, &scope);
    assert_eq!(
      then_scope.get(&(Arc::from("p"), 3)),
      Some(&point_ty),
      "`&struct?` must preserve known nominal `Point` type"
    );

    // 4. `:cases` function whose body returns `String` while advertising `Fn(Number) -> Number` must be rejected.
    let lying_case = Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![num_ty()],
      return_type: num_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    });
    let lying_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Arc::new(vec![lying_case]),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      return_type: Arc::new(CalcitTypeAnnotation::Dynamic),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let lying_def = TypedDef {
      ns: Arc::from("test.lint"),
      name: Arc::from("lying-case"),
      schema: lying_schema,
      effects: TypedEffects::default(),
      kind: TypedDefKind::Function(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("x"),
          idx: 1,
          ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        }],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        body: vec![TypedExpr {
          ty: str_ty(),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("oops"))),
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    };
    let mut bad_prog = TypedProgram::default();
    let mut m = TypedModule {
      namespace: Arc::from("test.lint"),
      defs: BTreeMap::new(),
    };
    m.defs.insert(Arc::from("lying-case"), lying_def);
    bad_prog.modules.insert(Arc::from("test.lint"), m);
    let (_, errs) = lint_typed_program_for_js(&bad_prog);
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains(":cases")),
      "expected `:cases` body mismatch error, got: {errs:?}"
    );

    // 5. Bare generic value parameter `keep<T>(T, Number) -> Number` binds `T` to a whole polymorphic `Fn`.
    let keep_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![tvar_t, num_ty()],
      return_type: num_ty(),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let poly_id = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("A")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let mut keep_errs = Vec::new();
    let keep_ret = check_fn_signature_call(
      &ctx,
      &keep_sig,
      None,
      false,
      &[poly_id, num_ty()],
      &num_ty(),
      "direct call `keep`",
      &mut keep_errs,
    );
    assert!(keep_errs.is_empty(), "bare `T` should bind to polymorphic fn, got: {keep_errs:?}");
    assert_eq!(keep_ret, Some(num_ty()));

    // 6. Round-2 CodeRabbit regressions (#3290):
    // 6a. `BranchJoin(a/Point, String)` vs `BranchJoin(b/Point, String)` must NOT collide via display strings.
    let make_owned_point = |owner: &str| {
      let mut base = (*make_point_struct_def()).clone();
      base.definition_ref = Some(Arc::from(owner));
      Arc::new(base)
    };
    let make_branch_join = |s_def: Arc<CalcitStructDef>| {
      let u = crate::calcit::CalcitUnionDef::new(
        EdnTag::new("BranchJoin"),
        vec![Calcit::StructDef(s_def), Calcit::Tag(EdnTag::new("string"))],
      );
      Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(u)))))
    };
    let join_a = make_branch_join(make_owned_point("a/Point"));
    let join_b = make_branch_join(make_owned_point("b/Point"));
    assert!(
      !env.is_subtype(&join_a, &join_b, "test.lint"),
      "BranchJoin(a/Point, String) must not be a subtype of BranchJoin(b/Point, String)"
    );
    assert!(
      env.join_types(&join_a, &join_b, "test.lint").is_none(),
      "join_types must keep a/Point and b/Point distinct"
    );

    // 6b. `&list:foldl-shortcut` must reject each incompatible reducer param independently AND unproven shortcut payload types.
    let mut dummy_report = CoreLintReport::default();
    for (p0, p1, expected_substr) in [(str_ty(), num_ty(), "parameter #0"), (num_ty(), str_ty(), "parameter #1")] {
      let bad_reducer_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![p0, p1],
        return_type: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })));
      let bad_fold_expr = TypedExpr {
        ty: num_ty(),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeListFoldlShortcut,
          args: vec![
            TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
              kind: TypedExprKind::ListLiteral {
                elem_ty: num_ty(),
                elements: vec![],
              },
              location: None,
            },
            num_lit(0.0),
            num_lit(99.0),
            TypedExpr {
              ty: bad_reducer_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("bad_cb"),
                idx: 77,
              },
              location: None,
            },
          ],
        },
        location: None,
      };
      let mut bad_fold_scope = LocalScope::new();
      bad_fold_scope.insert((Arc::from("bad_cb"), 77), bad_reducer_ty);
      let mut bad_fold_errs = Vec::new();
      let _ = verify_expr(&ctx, &bad_fold_expr, &bad_fold_scope, &mut dummy_report, &mut bad_fold_errs);
      assert!(
        bad_fold_errs
          .iter()
          .any(|e| e.kind == CoreLintErrorKind::TypeMismatch && e.message.contains(expected_substr)),
        "expected {expected_substr} TypeMismatch, got: {bad_fold_errs:?}"
      );
    }

    let str_payload_reducer = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![num_ty(), num_ty()],
        return_type: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))),
      kind: TypedExprKind::Lambda(TypedFn {
        params: vec![
          TypedParam {
            sym: Arc::from("acc"),
            idx: 1,
            ty: num_ty(),
          },
          TypedParam {
            sym: Arc::from("x"),
            idx: 2,
            ty: num_ty(),
          },
        ],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        body: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeEnum,
            args: vec![
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Bool),
                kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
                location: None,
              },
              str_lit("stop"),
            ],
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
      location: None,
    };
    let wrong_payload_fold = TypedExpr {
      ty: num_ty(),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldlShortcut,
        args: vec![
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
            kind: TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![],
            },
            location: None,
          },
          num_lit(0.0),
          num_lit(99.0),
          str_payload_reducer,
        ],
      },
      location: None,
    };
    let mut wrong_pay_errs = Vec::new();
    let _ = verify_expr(
      &ctx,
      &wrong_payload_fold,
      &LocalScope::new(),
      &mut dummy_report,
      &mut wrong_pay_errs,
    );
    assert!(
      wrong_pay_errs.iter().any(|e| e.kind == CoreLintErrorKind::DynamicLeakage),
      "expected DynamicLeakage when shortcut reducer returns `:: true |stop` for Number acc, got: {wrong_pay_errs:?}"
    );

    // 6c. Rigid enclosing type parameter `A` must NOT be generalized when callee also names its generic `A`.
    let make_fn_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("A")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![num_ty()],
        return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))],
      return_type: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let captured_cb_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("B")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("B")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let mut rigid_errs = Vec::new();
    let dyn_hint = Arc::new(CalcitTypeAnnotation::Dynamic);
    let rigid_ret = check_fn_signature_call(
      &ctx,
      &make_fn_sig,
      None,
      false,
      &[captured_cb_ty],
      &dyn_hint,
      "direct call `make`",
      &mut rigid_errs,
    )
    .expect("make call should synthesize return fn");
    assert!(rigid_errs.is_empty(), "unexpected errors in `make`: {rigid_errs:?}");
    let CalcitTypeAnnotation::Fn(ret_fn_sig) = rigid_ret.as_ref() else {
      panic!("expected Fn return, got {rigid_ret:?}");
    };
    assert!(
      ret_fn_sig.generics.is_empty(),
      "rigid enclosing `A` must NOT be quantified on returned Fn, got: {:?}",
      ret_fn_sig.generics
    );

    // 7. Round-3 CodeRabbit regressions (#3290):
    // 7a. Self-referential `deftype` alias `test.lint/Chain = List<test.lint/Chain>` inside `BranchJoin` must terminate.
    let empty_prog = TypedProgram::default();
    let mut rec_env = CoreLintEnv::build(&empty_prog);
    let chain_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Chain"), Arc::new(vec![])));
    rec_env.type_aliases.insert(
      "test.lint/Chain".to_owned(),
      (vec![], Arc::new(CalcitTypeAnnotation::List(chain_ref))),
    );
    let chain_join = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(
      crate::calcit::CalcitUnionDef::new(
        EdnTag::new("BranchJoin"),
        vec![Calcit::Symbol {
          sym: Arc::from("test.lint/Chain"),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("test.lint"),
            at_def: Arc::from("Chain"),
          }),
          location: None,
        }],
      ),
    )))));
    let chain_key = rec_env.structural_type_identity_key(&chain_join, "test.lint");
    assert!(
      chain_key.contains("rec<alias:test.lint/Chain<>>"),
      "expected recursive alias cycle base case in key, got: {chain_key}"
    );
    assert!(rec_env.is_subtype(&chain_join, &chain_join, "test.lint"));

    // Wide tuple members exhaust structural key generation. A recursive list
    // edge must still terminate and leave the distinct tuple members to check.
    let mut wide_types = Vec::new();
    for (prefix, member) in [("A", num_ty()), ("B", str_ty())] {
      let name = format!("test.lint/{prefix}");
      let list_name = format!("{name}List");
      let tuple_name = format!("{name}Tuple");
      let type_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name.as_str()), Arc::new(vec![])));
      let type_symbol = |sym: &str| Calcit::Symbol {
        sym: Arc::from(sym),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("test.lint"),
          at_def: Arc::from(prefix),
        }),
        location: None,
      };
      let union =
        crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), vec![type_symbol(&list_name), type_symbol(&tuple_name)]);
      rec_env.type_aliases.insert(
        name,
        (
          vec![],
          Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(union))))),
        ),
      );
      rec_env
        .type_aliases
        .insert(list_name, (vec![], Arc::new(CalcitTypeAnnotation::List(type_ref.clone()))));
      rec_env.type_aliases.insert(
        tuple_name,
        (vec![], Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![member; 7_000])))),
      );
      wide_types.push(type_ref);
    }
    assert!(!rec_env.is_subtype(&wide_types[0], &wide_types[1], "test.lint"));

    // 7b. `dissoc-in` deleting a slot from nested `Tuple<Number, Number>` must NOT retain stale `Tuple` arity.
    let tup2_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), num_ty()])));
    let map_tup_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), tup2_ty));
    let stale_dissoc_in = TypedExpr {
      ty: map_tup_ty.clone(),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("dissoc-in"),
        args: vec![
          TypedExpr {
            ty: map_tup_ty,
            kind: TypedExprKind::MapLiteral {
              key_ty: Arc::new(CalcitTypeAnnotation::Tag),
              val_ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), num_ty()]))),
              entries: vec![],
            },
            location: None,
          },
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
              Arc::new(CalcitTypeAnnotation::Tag),
              num_ty(),
            ]))),
            kind: TypedExprKind::TupleLiteral {
              elements: vec![
                TypedExpr {
                  ty: Arc::new(CalcitTypeAnnotation::Tag),
                  kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("a"))),
                  location: None,
                },
                num_lit(0.0),
              ],
            },
            location: None,
          },
        ],
      },
      location: None,
    };
    let mut dissoc_in_errs = Vec::new();
    let _ = verify_expr(&ctx, &stale_dissoc_in, &LocalScope::new(), &mut dummy_report, &mut dissoc_in_errs);
    assert!(
      !dissoc_in_errs.is_empty(),
      "expected stale Tuple type after `dissoc-in` slot deletion to be rejected"
    );

    // 7c. `&impl::new` with a `Number` head must be rejected by CoreLint.
    let bad_impl_new = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("impl"))))),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeImplNew,
        args: vec![num_lit(42.0)],
      },
      location: None,
    };
    let mut bad_impl_errs = Vec::new();
    let _ = verify_expr(&ctx, &bad_impl_new, &LocalScope::new(), &mut dummy_report, &mut bad_impl_errs);
    assert!(
      bad_impl_errs.iter().any(|e| e.kind == CoreLintErrorKind::TypeMismatch),
      "expected TypeMismatch for `&impl::new 42`, got: {bad_impl_errs:?}"
    );

    // 7d. `keep<T>(T) -> Fn() -> T` with a generic return hint `Fn<A>() -> A` must NOT generalize rigid `A`.
    let keep_ret_fn_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let poly_ret_hint = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("A")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let mut keep_hint_errs = Vec::new();
    let keep_hint_ret = check_fn_signature_call(
      &ctx,
      &keep_ret_fn_sig,
      None,
      false,
      &[Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("A")))],
      &poly_ret_hint,
      "direct call `keep-fn`",
      &mut keep_hint_errs,
    )
    .expect("keep-fn should synthesize return");
    let CalcitTypeAnnotation::Fn(keep_ret_inner) = keep_hint_ret.as_ref() else {
      panic!("expected Fn return");
    };
    assert!(
      keep_ret_inner.generics.is_empty(),
      "argument-fixed rigid `A` must stay monomorphic despite `Fn<A>() -> A` hint, got: {:?}",
      keep_ret_inner.generics
    );

    // 8. Round-4 CodeRabbit regressions (#3290):
    // 8a. Growing non-regular recursive alias `Grow<T> = List<Grow<List<T>>>` must terminate without colliding.
    let grow_inner = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.lint/Grow"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(
        Arc::from("T"),
      ))))]),
    ));
    rec_env.type_aliases.insert(
      "test.lint/Grow".to_owned(),
      (vec![Arc::from("T")], Arc::new(CalcitTypeAnnotation::List(grow_inner))),
    );
    let grow_num = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.lint/Grow"), Arc::new(vec![num_ty()])));
    let grow_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.lint/Grow"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let k_grow_num = rec_env.structural_type_identity_key(&grow_num, "test.lint");
    let k_grow_str = rec_env.structural_type_identity_key(&grow_str, "test.lint");
    assert_ne!(k_grow_num, k_grow_str, "truncated growing recursive alias keys must never collide");

    // 8a-exp. Exponentially growing recursive alias `ExpGrow<T> = List<ExpGrow<Tuple<T, T>>>` must hit byte budget in O(budget).
    let exp_grow_inner = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.lint/ExpGrow"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      ])))]),
    ));
    rec_env.type_aliases.insert(
      "test.lint/ExpGrow".to_owned(),
      (vec![Arc::from("T")], Arc::new(CalcitTypeAnnotation::List(exp_grow_inner))),
    );
    let exp_grow_num = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.lint/ExpGrow"),
      Arc::new(vec![num_ty()]),
    ));
    let exp_start = std::time::Instant::now();
    let k_exp = rec_env.structural_type_identity_key(&exp_grow_num, "test.lint");
    assert!(
      exp_start.elapsed() < std::time::Duration::from_millis(500),
      "ExpGrow<Number> took {:?}",
      exp_start.elapsed()
    );
    assert!(k_exp.contains("budget_limit#"), "expected budget_limit sentinel, got: {k_exp}");

    // 8b. 3-callback `chain<A,B,C,D>(Fn(A)->B, Fn(B)->C, Fn(C)->D) -> D` with `Number` return hint converges.
    let mk_fn1 = |p: &str, r: &str| {
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(p)))],
        return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(r))),
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })))
    };
    let chain3_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("A"), Arc::from("B"), Arc::from("C"), Arc::from("D")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![mk_fn1("A", "B"), mk_fn1("B", "C"), mk_fn1("C", "D")],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("D"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let poly_id_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let mut chain3_errs = Vec::new();
    let chain3_ret = check_fn_signature_call(
      &ctx,
      &chain3_sig,
      None,
      false,
      &[poly_id_ty.clone(), poly_id_ty.clone(), poly_id_ty],
      &num_ty(),
      "direct call `chain3`",
      &mut chain3_errs,
    );
    assert!(
      chain3_errs.is_empty(),
      "expected 3-callback chain to converge, got: {chain3_errs:?}"
    );
    assert_eq!(chain3_ret, Some(num_ty()));

    // 8c. `foldl-shortcut` with `init: nil`, `default: 0`, and polymorphic `Fn<T>(Nullable<T>, Number) -> AnonymousEnum` returning `:: false x`.
    let nullable_t = Arc::new(CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      crate::calcit::NullableOrigin::Inferred,
    ));
    let poly_nullable_reducer_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![nullable_t.clone(), num_ty()],
      return_type: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let poly_nullable_reducer = TypedExpr {
      ty: poly_nullable_reducer_ty,
      kind: TypedExprKind::Lambda(TypedFn {
        params: vec![
          TypedParam {
            sym: Arc::from("acc"),
            idx: 1,
            ty: nullable_t,
          },
          TypedParam {
            sym: Arc::from("x"),
            idx: 2,
            ty: num_ty(),
          },
        ],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
        body: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeEnum,
            args: vec![
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Bool),
                kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
                location: None,
              },
              TypedExpr {
                ty: num_ty(),
                kind: TypedExprKind::Local {
                  sym: Arc::from("x"),
                  idx: 2,
                },
                location: None,
              },
            ],
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
      location: None,
    };
    let nil_init_fold = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nullable(num_ty(), crate::calcit::NullableOrigin::Inferred)),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListFoldlShortcut,
        args: vec![
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::List(num_ty())),
            kind: TypedExprKind::ListLiteral {
              elem_ty: num_ty(),
              elements: vec![],
            },
            location: None,
          },
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Nil),
            kind: TypedExprKind::Literal(TypedLiteral::Nil),
            location: None,
          },
          num_lit(0.0),
          poly_nullable_reducer,
        ],
      },
      location: None,
    };
    let mut nil_fold_errs = Vec::new();
    let _ = verify_expr(&ctx, &nil_init_fold, &LocalScope::new(), &mut dummy_report, &mut nil_fold_errs);
    assert!(
      nil_fold_errs.is_empty(),
      "expected `foldl-shortcut` with `nil` init and `:: false x` continuation to infer `T = Number`, got: {nil_fold_errs:?}"
    );

    // 8d. `dissoc-in` with variable-length path on `List<Nullable<Tuple<Number, Number>>>` must NOT preserve nested Tuple arity.
    let list_null_tup = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), num_ty()]))),
      crate::calcit::NullableOrigin::Inferred,
    ))));
    assert!(
      compute_dissoc_in_lint_type(ctx.env, &list_null_tup, None, "test.lint").is_none(),
      "unknown-length dissoc-in must not preserve nested Tuple behind Nullable"
    );
    let enum_prototype = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("pair")]);
    let tuple_type = CalcitTypeAnnotation::Tuple(Arc::new(vec![num_ty(), num_ty()]));
    let enum_def = CalcitEnumDef::from_struct(crate::calcit::CalcitStructValue::from_values(
      Arc::new(enum_prototype),
      vec![Calcit::from(vec![tuple_type.to_calcit()])],
    ))
    .expect("enum with tuple payload");
    let boxed_tuple = Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_def), Arc::new(vec![])));
    let list_of_boxes = Arc::new(CalcitTypeAnnotation::List(boxed_tuple));
    assert!(compute_dissoc_in_lint_type(ctx.env, &list_of_boxes, None, "test.lint").is_none());
    assert_eq!(
      compute_dissoc_in_lint_type(ctx.env, &list_of_boxes, Some(0), "test.lint"),
      Some(list_of_boxes)
    );
  }

  #[test]
  fn decode_boundary_rejects_non_dynamic_match_mismatch_bad_spread_and_explicit_dyn_fn_while_allowing_fn_guard() {
    let prog = TypedProgram::default();
    let env = CoreLintEnv::build(&prog);
    let ctx = FnVerifyCtx {
      env: &env,
      ns: "demo",
      owner: "demo/decode",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: true,
      allow_decode_dyn: true,
    };
    let dyn_ty = Arc::new(CalcitTypeAnnotation::Dynamic);

    // 1. `(if (fn? f) (f 42) nil)` on `f: Dynamic` inside `allow_decode_dyn` passes.
    let scope_dyn = LocalScope::from([((Arc::from("f"), 0), dyn_ty.clone())]);
    let guarded_expr = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::FnQuestion,
            args: vec![TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("f"),
                idx: 0,
              },
              location: None,
            }],
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::CallDynamic {
            callee: Box::new(TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("f"),
                idx: 0,
              },
              location: None,
            }),
            args: vec![TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Number),
              kind: TypedExprKind::Literal(TypedLiteral::Number(42.0)),
              location: None,
            }],
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Nil),
          kind: TypedExprKind::Literal(TypedLiteral::Nil),
          location: None,
        }),
      },
      location: None,
    };
    let mut report = CoreLintReport::default();
    let mut errs1 = Vec::new();
    let res1 = verify_expr(&ctx, &guarded_expr, &scope_dyn, &mut report, &mut errs1);
    assert!(errs1.is_empty(), "fn?-guarded Dynamic callee should pass: {errs1:?}");
    assert_eq!(res1, Some(dyn_ty.clone()));

    // 2. Explicit `f: DynFn` inside `allow_decode_dyn` (even after `fn?` guard) must still be rejected by `CallDynamic`.
    let scope_dyn_fn = LocalScope::from([((Arc::from("f"), 0), Arc::new(CalcitTypeAnnotation::DynFn))]);
    let mut errs2 = Vec::new();
    let _ = verify_expr(&ctx, &guarded_expr, &scope_dyn_fn, &mut report, &mut errs2);
    assert!(
      errs2.iter().any(|e| e.message.contains("closed `Fn` type")),
      "explicit DynFn callee must still be rejected: {errs2:?}"
    );

    // 3. `verify_call_spread_direct_call` on `f: Dynamic` with non-list spread tail `Number` must fail.
    let mut errs3 = Vec::new();
    let res3 = verify_call_spread_direct_call(
      &ctx,
      &[dyn_ty.clone(), Arc::new(CalcitTypeAnnotation::Number)],
      &dyn_ty,
      "direct call `calcit.core/apply`",
      &mut errs3,
    );
    assert!(res3.is_none());
    assert!(
      errs3.iter().any(|e| e.message.contains("spread tail")),
      "non-list spread tail must be rejected: {errs3:?}"
    );

    // 3b. Diverging `Never` spread tail (`apply f (raise ...)`) on open callee must propagate `Never`.
    let mut errs_never = Vec::new();
    let res_never = verify_call_spread_direct_call(
      &ctx,
      &[dyn_ty.clone(), Arc::new(CalcitTypeAnnotation::Never)],
      &dyn_ty,
      "direct call `calcit.core/apply`",
      &mut errs_never,
    );
    assert!(errs_never.is_empty(), "diverging spread tail should pass: {errs_never:?}");
    assert_eq!(res_never, Some(Arc::new(CalcitTypeAnnotation::Never)));

    // 3c. Shadowed `let ((f explicit_dyn_fn))` inside `(if (fn? f) ...)` must clear `#narrowed_open_fn:f`.
    let shadowed_expr = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::FnQuestion,
            args: vec![TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("f"),
                idx: 0,
              },
              location: None,
            }],
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: dyn_ty.clone(),
          kind: TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("f"),
              idx: 0,
              ty: Arc::new(CalcitTypeAnnotation::DynFn),
            },
            init: Box::new(TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::DynFn),
              kind: TypedExprKind::Local {
                sym: Arc::from("explicit_fn"),
                idx: 1,
              },
              location: None,
            }),
            body: vec![TypedExpr {
              ty: dyn_ty.clone(),
              kind: TypedExprKind::CallDynamic {
                callee: Box::new(TypedExpr {
                  ty: Arc::new(CalcitTypeAnnotation::DynFn),
                  kind: TypedExprKind::Local {
                    sym: Arc::from("f"),
                    idx: 0,
                  },
                  location: None,
                }),
                args: vec![],
              },
              location: None,
            }],
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Nil),
          kind: TypedExprKind::Literal(TypedLiteral::Nil),
          location: None,
        }),
      },
      location: None,
    };
    let scope_shadow = LocalScope::from([
      ((Arc::from("f"), 0), dyn_ty.clone()),
      ((Arc::from("explicit_fn"), 1), Arc::new(CalcitTypeAnnotation::DynFn)),
    ]);
    let mut errs_shadow = Vec::new();
    let _ = verify_expr(&ctx, &shadowed_expr, &scope_shadow, &mut report, &mut errs_shadow);
    assert!(
      errs_shadow.iter().any(|e| e.message.contains("closed `Fn` type")),
      "shadowed explicit DynFn binding must not inherit #narrowed_open_fn: {errs_shadow:?}"
    );

    // 3d. Alias of `JsObject` (`deftype Host JsObject`) on JS target decode boundary must be accepted by `CallDynamic`.
    let mut env_js = CoreLintEnv::build(&prog);
    env_js
      .type_aliases
      .insert("demo/Host".to_owned(), (vec![], Arc::new(CalcitTypeAnnotation::JsObject)));
    let ctx_js = FnVerifyCtx {
      env: &env_js,
      ns: "demo",
      owner: "demo/decode-host",
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: true,
      allow_decode_dyn: true,
    };
    let host_alias_ty = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Host"), Arc::new(vec![])));
    let scope_host = LocalScope::from([((Arc::from("h"), 0), host_alias_ty.clone())]);
    let call_host_expr = TypedExpr {
      ty: dyn_ty.clone(),
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(TypedExpr {
          ty: host_alias_ty,
          kind: TypedExprKind::Local {
            sym: Arc::from("h"),
            idx: 0,
          },
          location: None,
        }),
        args: vec![],
      },
      location: None,
    };
    let mut errs_host = Vec::new();
    let res_host = verify_expr(&ctx_js, &call_host_expr, &scope_host, &mut report, &mut errs_host);
    assert!(
      errs_host.is_empty(),
      "JsObject alias callee should pass in js_target_mode: {errs_host:?}"
    );
    assert_eq!(res_host, Some(dyn_ty.clone()));

    let never_ty = Arc::new(CalcitTypeAnnotation::Never);
    let diverging_host_call = TypedExpr {
      ty: never_ty.clone(),
      kind: TypedExprKind::CallDynamic {
        callee: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Host"), Arc::new(vec![]))),
          kind: TypedExprKind::Local {
            sym: Arc::from("h"),
            idx: 0,
          },
          location: None,
        }),
        args: vec![TypedExpr {
          ty: never_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("never_arg"),
            idx: 1,
          },
          location: None,
        }],
      },
      location: None,
    };
    let mut scope_host_div = scope_host.clone();
    scope_host_div.insert((Arc::from("never_arg"), 1), never_ty.clone());
    let mut errs_host_div = Vec::new();
    let res_host_div = verify_expr(&ctx_js, &diverging_host_call, &scope_host_div, &mut report, &mut errs_host_div);
    assert!(errs_host_div.is_empty(), "diverging open host call should pass: {errs_host_div:?}");
    assert_eq!(res_host_div, Some(never_ty));

    // 3e. Compound Option enum guard on `Option<Number>` must preserve `Option<Number>` (not erase to `Option<Dynamic>`).
    let opt_num_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let scope_opt = LocalScope::from([((Arc::from("v"), 0), opt_num_ty.clone())]);
    let compound_opt_cond = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::EnumQuestion,
            args: vec![TypedExpr {
              ty: opt_num_ty.clone(),
              kind: TypedExprKind::Local {
                sym: Arc::from("v"),
                idx: 0,
              },
              location: None,
            }],
          },
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeEquals,
            args: vec![
              TypedExpr {
                ty: dyn_ty.clone(),
                kind: TypedExprKind::CallProc {
                  proc: CalcitProc::NativeEnumDefinition,
                  args: vec![TypedExpr {
                    ty: opt_num_ty.clone(),
                    kind: TypedExprKind::Local {
                      sym: Arc::from("v"),
                      idx: 0,
                    },
                    location: None,
                  }],
                },
                location: None,
              },
              TypedExpr {
                ty: dyn_ty.clone(),
                kind: TypedExprKind::EnumConstruct {
                  enum_def: None,
                  variant: EdnTag::new("some"),
                  variant_index: Some(0),
                  payloads: vec![TypedExpr {
                    ty: dyn_ty.clone(),
                    kind: TypedExprKind::GlobalRef {
                      ns: Arc::from("calcit.core"),
                      def: Arc::from("Option"),
                      def_id: None,
                    },
                    location: None,
                  }],
                },
                location: None,
              },
            ],
          },
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
          location: None,
        }),
      },
      location: None,
    };
    let (then_opt_scope, _) = narrow_scopes_for_if(&ctx, &compound_opt_cond, &scope_opt);
    assert_eq!(
      then_opt_scope.get(&(Arc::from("v"), 0)),
      Some(&opt_num_ty),
      "Option<Number> must not be overwritten with Option<Dynamic>"
    );

    // 3f. `enum?` on a generic TypeVar narrows inside `allow_decode_dyn`, but stays strict outside it.
    let tv_ty = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V")));
    let scope_tv = LocalScope::from([((Arc::from("v"), 0), tv_ty.clone())]);
    let enum_q_cond = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::EnumQuestion,
        args: vec![TypedExpr {
          ty: tv_ty.clone(),
          kind: TypedExprKind::Local {
            sym: Arc::from("v"),
            idx: 0,
          },
          location: None,
        }],
      },
      location: None,
    };
    let (then_tv_decode, _) = narrow_scopes_for_if(&ctx, &enum_q_cond, &scope_tv);
    assert_eq!(
      then_tv_decode.get(&(Arc::from("v"), 0)),
      Some(&Arc::new(CalcitTypeAnnotation::EnumValue(
        crate::calcit::internal_anonymous_enum_def()
      ))),
      "enum? on TypeVar must narrow to anonymous enum inside allow_decode_dyn"
    );
    let ctx_strict = FnVerifyCtx {
      env: ctx.env,
      ns: ctx.ns,
      owner: ctx.owner,
      recur_target: None,
      type_var_bounds: HashMap::new(),
      js_target_mode: ctx.js_target_mode,
      allow_decode_dyn: false,
    };
    let (then_tv_strict, _) = narrow_scopes_for_if(&ctx_strict, &enum_q_cond, &scope_tv);
    assert_eq!(
      then_tv_strict.get(&(Arc::from("v"), 0)),
      Some(&tv_ty),
      "enum? on TypeVar must not narrow outside allow_decode_dyn"
    );

    // 4. `match` on open enum with concrete mismatch (`Number` vs `String`) inside `allow_decode_dyn` must fail.
    let scope_enum = LocalScope::from([(
      (Arc::from("e"), 0),
      Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
    )]);
    let bad_match_expr = TypedExpr {
      ty: dyn_ty,
      kind: TypedExprKind::Match {
        scrutinee: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumValue(crate::calcit::internal_anonymous_enum_def())),
          kind: TypedExprKind::Local {
            sym: Arc::from("e"),
            idx: 0,
          },
          location: None,
        }),
        enum_def: None,
        arms: vec![
          TypedMatchArm {
            pattern: TypedMatchPattern::Variant {
              tag: EdnTag::new("a"),
              variant_index: None,
              bindings: vec![],
            },
            body: TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Number),
              kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
              location: None,
            },
          },
          TypedMatchArm {
            pattern: TypedMatchPattern::Wildcard,
            body: TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::String),
              kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("oops"))),
              location: None,
            },
          },
        ],
      },
      location: None,
    };
    let mut errs4 = Vec::new();
    let _ = verify_expr(&ctx, &bad_match_expr, &scope_enum, &mut report, &mut errs4);
    assert!(
      errs4.iter().any(|e| e.message.contains("incompatible `match` arm types")),
      "non-Dynamic match arm mismatch must be rejected: {errs4:?}"
    );
  }

  #[test]
  fn registered_owner_type_wins_over_program_code_data_qualification() {
    let snapshot = r#"{} (:package |shadow-opt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'Option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Option (:v Number)
          :examples $ []
          :schema $ quote StructDef
        'Holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:opt demo.main/Option)
          :examples $ []
          :schema $ quote StructDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                h $ Holder :opt (demo.main/Option :v 7)
                o $ :opt h
              :v o
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.main", &["Option", "Holder", "main!"]);
    // Re-wrap Holder's `:opt` field with unqualified `TypeRef("Option")` directly inside the lowered TypedProgram,
    // while `PROGRAM_CODE_DATA` still contains `calcit.core/Option`. CoreLint must prefer registered `demo.main/Option`.
    let ctx = CoreLintEnv::build(&lowered);
    let resolved = ctx.qualify_type_refs_in_ns(
      &Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("Option"), Arc::new(Vec::new()))),
      "demo.main",
    );
    assert_eq!(
      resolved,
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo.main/Option"), Arc::new(Vec::new()))),
      "registered local `demo.main/Option` must win over `calcit.core/Option`"
    );
    let report = verify_typed_program(&lowered).expect("verify shadowed Option field projection");
    assert!(report.definitions_checked >= 3);
  }

  #[test]
  fn core_lint_distinguishes_direct_inherited_and_absent_locations() {
    let empty_fn_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Default::default(),
    })));
    let make_single_fn_program = |name: &str, body_expr: TypedExpr| -> TypedProgram {
      TypedProgram {
        modules: BTreeMap::from([(
          Arc::from("demo.loc"),
          TypedModule {
            namespace: Arc::from("demo.loc"),
            defs: BTreeMap::from([(
              Arc::from(name),
              TypedDef {
                ns: Arc::from("demo.loc"),
                name: Arc::from(name),
                effects: TypedEffects::default(),
                schema: empty_fn_schema.clone(),
                kind: TypedDefKind::Function(TypedFn {
                  params: vec![],
                  rest_param: None,
                  return_ty: Arc::new(CalcitTypeAnnotation::Number),
                  is_async: false,
                  export_kind: TypedExportKind::Normal,
                  body: vec![body_expr],
                }),
              },
            )]),
          },
        )]),
        external_schemas: BTreeMap::new(),
      }
    };

    // 1. Direct error on a located expression renders `@coord` (`location_inherited == false`).
    let direct_prog = make_single_fn_program(
      "direct",
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: Some(Arc::new(crate::calcit::NodeLocation::new(
          Arc::from("demo.loc"),
          Arc::from("direct"),
          Arc::from(vec![2, 1]),
        ))),
      },
    );
    let direct_errs = verify_typed_program(&direct_prog).expect_err("direct dynamic error expected");
    let direct_dyn = direct_errs
      .iter()
      .find(|e| e.kind == CoreLintErrorKind::DynamicLeakage)
      .expect("direct dynamic error");
    assert!(!direct_dyn.location_inherited);
    assert!(direct_dyn.to_string().contains("demo.loc/direct @2.1 [dynamic-leakage]"));

    // 2. Error on an unlocated child inside a located parent renders `~@coord` (`location_inherited == true`).
    let inherited_prog = make_single_fn_program(
      "inherited",
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Do(vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Dynamic),
          kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
          location: None,
        }]),
        location: Some(Arc::new(crate::calcit::NodeLocation::new(
          Arc::from("demo.loc"),
          Arc::from("inherited"),
          Arc::from(vec![4, 0]),
        ))),
      },
    );
    let inherited_errs = verify_typed_program(&inherited_prog).expect_err("inherited dynamic error expected");
    let inherited_dyn = inherited_errs
      .iter()
      .find(|e| e.kind == CoreLintErrorKind::DynamicLeakage)
      .expect("inherited dynamic error");
    assert!(inherited_dyn.location_inherited);
    assert!(inherited_dyn.to_string().contains("demo.loc/inherited ~@4.0 [dynamic-leakage]"));

    // 3. Error with no location anywhere has `location == None` and `location_inherited == false`.
    let unlocated_prog = make_single_fn_program(
      "unlocated",
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Dynamic),
        kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
        location: None,
      },
    );
    let unlocated_errs = verify_typed_program(&unlocated_prog).expect_err("unlocated dynamic error expected");
    for err in &unlocated_errs {
      assert!(err.location.is_none());
      assert!(!err.location_inherited, "unlocated error must never set location_inherited");
    }
  }

  #[test]
  fn normalize_core_lint_owner_preserves_operator_names_while_stripping_lambda_suffixes() {
    assert_eq!(normalize_core_lint_owner("demo.ops/<="), "demo.ops/<=");
    assert_eq!(normalize_core_lint_owner("demo.ops/<"), "demo.ops/<");
    assert_eq!(normalize_core_lint_owner("demo.ops/<=/<lambda>"), "demo.ops/<=");
    assert_eq!(normalize_core_lint_owner("demo.app/f/<lambda>/<lambda>"), "demo.app/f");
  }

  #[test]
  fn aliased_defenum_preserves_canonical_definition_ref_in_match() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.geo/main!) (:mode :native) (:reload-fn 'demo.geo/main!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.geo
    %{} 'FileEntry
      :defs $ {}
        'Ga3Base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Ga3Base $ defenum Ga3
            :s Number
            :v Number Number
          :examples $ []
          :schema $ quote EnumDef
        'Ga3 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Ga3 Ga3Base
          :examples $ []
          :schema $ quote EnumDef
        'extract $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn extract (x)
            match x
              (:s n) n
              (:v a b) (+ a b)
          :examples $ []
          :schema $ quote $ Fn Ga3 (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            extract $ Ga3 :s 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.geo
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.geo", &["Ga3Base", "Ga3", "extract", "main!"]);
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("aliased defenum match must pass Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 4);
  }

  #[test]
  fn union_match_returning_smaller_union_of_two_structs_passes_core_lint() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ui/render-content) (:mode :native) (:reload-fn 'demo.ui/render-content) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ui
    %{} 'FileEntry
      :defs $ {}
        'Elem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Elem
            :text String
          :examples $ []
          :schema $ quote StructDef
        'Comp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Comp
            :label String
          :examples $ []
          :schema $ quote StructDef
        'Content $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Content String Elem Comp
          :examples $ []
          :schema $ quote UnionDef
        'ContentNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ContentNode Elem Comp
          :examples $ []
          :schema $ quote UnionDef
        'render-content $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn render-content (content)
            match content
              (String s) (Elem :text s)
              (Elem e) e
              (Comp c) c
          :examples $ []
          :schema $ quote $ Fn Content (-> ContentNode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ui
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.ui", &["Elem", "Comp", "Content", "ContentNode", "render-content"]);
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("union match returning smaller union of structs must pass Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 3);
  }

  #[test]
  fn match_with_option_none_arm_coerced_to_union_updates_match_annotation() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.style/style-map) (:mode :native) (:reload-fn 'demo.style/style-map) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.style
    %{} 'FileEntry
      :defs $ {}
        'InlineStyleValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion InlineStyleValue String (Option String)
          :examples $ []
          :schema $ quote UnionDef
        'Opts $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Opts
            :width $ Option String
          :examples $ []
          :schema $ quote StructDef
        'style-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn style-map (options)
            assert-type
              {}
                :width $ match options
                  (:some o) (:width o)
                  (:none) (Option :none)
              Map Tag InlineStyleValue
          :examples $ []
          :schema $ quote $ Fn (Option Opts) (-> (Map Tag InlineStyleValue))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.style
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.style", &["InlineStyleValue", "Opts", "style-map"]);
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("match with Option :none coerced into union must pass Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 2);
  }

  #[test]
  fn heterogeneous_list_literal_with_generic_type_var_lowers_to_tuple_not_list() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.gen/make-pair) (:mode :native) (:reload-fn 'demo.gen/make-pair) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.gen
    %{} 'FileEntry
      :defs $ {}
        'make-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-pair (control)
            [] 1 control
          :examples $ []
          :schema $ quote $ Fn Control (-> (Tuple Number Control)) (:generics Control)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.gen
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.gen", &["make-pair"]);
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("heterogeneous list literal [1, control] must lower to Tuple and pass Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 1);
  }

  #[test]
  fn polymorphic_concat_with_two_struct_tuples_recovers_via_return_hint() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cat/combine) (:mode :native) (:reload-fn 'demo.cat/combine) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cat
    %{} 'FileEntry
      :defs $ {}
        'Elem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Elem
            :text String
          :examples $ []
          :schema $ quote StructDef
        'Comp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Comp
            :label String
          :examples $ []
          :schema $ quote StructDef
        'combine $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn combine ()
            count $ concat
              [] $ [] 0 $ Comp :label |a
              [] $ [] 1 $ Elem :text |b
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cat
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.cat", &["Elem", "Comp", "combine"]);
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("concat with two struct-tuple lists must recover via return hint in Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 3);
  }

  #[test]
  fn deftype_parameterized_enum_and_struct_alias_equivalence_in_preprocess_and_core_lint() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.alias/run) (:mode :native) (:reload-fn 'demo.alias/run) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.alias
    %{} 'FileEntry
      :defs $ {}
        'NumResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumResult (Result Number String)
          :examples $ []
          :schema $ quote TypeAlias
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (T)
            :value T
          :examples $ []
          :schema $ quote StructDef
        'NumBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumBox (Box Number)
          :examples $ []
          :schema $ quote TypeAlias
        'accept-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn NumResult (-> Number)
        'return-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-num-result (ok?)
            if ok? (Result :ok 42) (Result :err |bad)
          :examples $ []
          :schema $ quote $ Fn Bool (-> NumResult)
        'accept-raw-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-raw-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn (Result Number String) (-> Number)
        'return-raw-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-raw-result (r)
            , r
          :examples $ []
          :schema $ quote $ Fn NumResult (-> (Result Number String))
        'accept-num-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-box (b)
            accept-raw-box b
          :examples $ []
          :schema $ quote $ Fn NumBox (-> Number)
        'return-num-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn return-num-box (n)
            Box :value n
          :examples $ []
          :schema $ quote $ Fn Number (-> NumBox)
        'accept-raw-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-raw-box (b)
            :value b
          :examples $ []
          :schema $ quote $ Fn (Box Number) (-> Number)
        'run $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run ()
            let
                raw-res $ if true (Result :ok 10) (Result :err |err)
                aliased-res $ return-num-result true
                a $ accept-num-result raw-res
                b $ accept-raw-result aliased-res
                c $ accept-raw-result (return-raw-result aliased-res)
                d $ accept-num-box (Box :value 5)
                e $ accept-raw-box (return-num-box 7)
              &+ a (&+ b (&+ c (&+ d e)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.alias
"#;
    let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from(["demo.alias".to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    let extracted = program::extract_program_data(&snap).expect("extract program data");
    *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in [
      "Box",
      "accept-num-result",
      "return-num-result",
      "accept-raw-result",
      "return-raw-result",
      "accept-num-box",
      "return-num-box",
      "accept-raw-box",
      "run",
    ] {
      preprocess::ensure_ns_def_compiled("demo.alias", def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess demo.alias/{def} failed: {e}"));
    }
    let user_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == "demo.alias")
      .cloned()
      .collect();
    assert!(
      user_warnings.is_empty(),
      "deftype alias equivalence must not produce preprocess warnings, got: {user_warnings:#?}"
    );
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
      *data = Default::default();
    }
    let report = verify_typed_program(&lowered).unwrap_or_else(|errs| {
      panic!("deftype alias equivalence must pass Core Lint, got errors: {errs:#?}");
    });
    assert!(report.definitions_checked >= 8);
  }

  #[test]
  fn deftype_parameterized_enum_alias_rejects_mismatched_type_args_in_preprocess() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.alias_bad/bad-call) (:mode :native) (:reload-fn 'demo.alias_bad/bad-call) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.alias_bad
    %{} 'FileEntry
      :defs $ {}
        'NumResult $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NumResult (Result Number String)
          :examples $ []
          :schema $ quote TypeAlias
        'accept-num-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-num-result (r)
            match r
              (:ok n) n
              (:err _) 0
          :examples $ []
          :schema $ quote $ Fn NumResult (-> Number)
        'bad-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-call (r)
            accept-num-result r
          :examples $ []
          :schema $ quote $ Fn (Result String Number) (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.alias_bad
"#;
    let edn = cirru_edn::parse(snapshot).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from(["demo.alias_bad".to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    let extracted = program::extract_program_data(&snap).expect("extract program data");
    *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in ["accept-num-result", "bad-call"] {
      preprocess::ensure_ns_def_compiled("demo.alias_bad", def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess demo.alias_bad/{def} failed: {e}"));
    }
    let has_mismatch = warnings.borrow().iter().any(|w| w.code() == Some("E_FN_ARG_TYPE_MISMATCH"));
    assert!(
      has_mismatch,
      "Result<String, Number> passed to NumResult (Result<Number, String>) must emit E_FN_ARG_TYPE_MISMATCH, got: {:#?}",
      warnings.borrow()
    );
  }

  #[test]
  fn anonymous_enum_multi_arity_dyn_arms_pass_core_lint() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anon/anon-multi) (:mode :native) (:reload-fn 'demo.anon/anon-multi) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anon
    %{} 'FileEntry
      :defs $ {}
        'anon-multi $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn anon-multi (flag)
            let
                x $ if flag (:: :a) (:: :b 1)
              match x
                (:dyn) 1
                (:dyn _a) 2
                (:dyn _a _b) 3
                _ 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anon
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.anon", &["anon-multi"]);
    let (js_report, js_errs) = lint_typed_program_for_js(&lowered);
    assert!(
      js_errs.is_empty(),
      "multi-arity AnonymousEnum :dyn arms with (:open :decode) must pass JS-target Core Lint, got errors: {js_errs:#?}"
    );
    assert!(js_report.definitions_checked >= 1);
    let (_, portable_errs) = lint_typed_program(&lowered);
    assert!(
      !portable_errs.iter().any(|e| e.kind == CoreLintErrorKind::InvalidMatch),
      "multi-arity AnonymousEnum :dyn arms must not report InvalidMatch in portable Core Lint, got: {portable_errs:#?}"
    );
  }

  #[test]
  fn anonymous_enum_duplicate_same_arity_arm_rejected_by_core_lint() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anon_dup/anon-dup) (:mode :native) (:reload-fn 'demo.anon_dup/anon-dup) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anon_dup
    %{} 'FileEntry
      :defs $ {}
        'anon-dup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn anon-dup (flag)
            let
                x $ if flag (:: :a 1) (:: :b 2)
              match x
                (:dyn _a) 1
                (:dyn _b) 2
                _ 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number) (:open :decode)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anon_dup
"#;
    let lowered = compile_and_lower_snapshot(snapshot, "demo.anon_dup", &["anon-dup"]);
    let errs = verify_typed_program(&lowered).expect_err("duplicate same-arity :dyn arm must be rejected");
    assert!(
      errs
        .iter()
        .any(|e| e.kind == CoreLintErrorKind::InvalidMatch && e.message.contains("duplicate `match` arm")),
      "expected duplicate match arm InvalidMatch error, got: {errs:#?}"
    );
  }

  #[test]
  fn core_method_targets_resolve_aliases_from_import_map() {
    assert_eq!(
      CORE_STDLIB_INDEX
        .method_targets
        .get(&("&core-list-methods".to_owned(), "slice".to_owned())),
      Some(&(Arc::from("calcit.internal"), Arc::from("&slice-list")))
    );
    assert_eq!(
      CORE_STDLIB_INDEX
        .method_targets
        .get(&("&core-string-methods".to_owned(), "slice".to_owned())),
      Some(&(Arc::from("calcit.internal"), Arc::from("&slice-string")))
    );

    let ns_code = cirru_parser::parse("ns demo.core (:require (demo.helpers :as h) (demo.extra :refer (ext-fn)))")
      .expect("ns parses")
      .into_iter()
      .next()
      .expect("ns node");
    let imports = crate::program::extract_import_map(&ns_code, "demo.core").expect("import map");
    let method_code = cirru_parser::parse("&impl::new :&core-demo-methods (:: :aliased h/foo) (:: :referred ext-fn) (:: :local bar)")
      .expect("method table parses")
      .into_iter()
      .next()
      .expect("method node");
    let mut out = MethodTargetMap::new();
    collect_core_method_targets("&core-demo-methods", &method_code, &imports, &mut out);
    assert_eq!(
      out.get(&("&core-demo-methods".to_owned(), "aliased".to_owned())),
      Some(&(Arc::from("demo.helpers"), Arc::from("foo")))
    );
    assert_eq!(
      out.get(&("&core-demo-methods".to_owned(), "referred".to_owned())),
      Some(&(Arc::from("demo.extra"), Arc::from("ext-fn")))
    );
    assert_eq!(
      out.get(&("&core-demo-methods".to_owned(), "local".to_owned())),
      Some(&(Arc::from(CORE_NS), Arc::from("bar")))
    );
  }

  #[test]
  fn recursive_union_subtype_of_nullable_recursive_union_terminates() {
    let snapshot = r#"{} (:package |demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.rec_union/pass-valid) (:mode :js) (:reload-fn 'demo.rec_union/pass-valid) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.rec_union
    %{} 'FileEntry
      :defs $ {}
        'StateKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateKey Tag String Number
          :examples $ []
          :schema $ quote UnionDef
        'StateValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StateValue Bool Number String Tag (List (JsNullish StateValue)) (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote UnionDef
        'StateMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype StateMap (Map StateKey (JsNullish StateValue))
          :examples $ []
          :schema $ quote (Map StateKey (JsNullish StateValue))
        'SceneStateAtom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion SceneStateAtom Tag Number
          :examples $ []
          :schema $ quote UnionDef
        'SceneStateNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion SceneStateNode Tag Number Bool (List SceneStateAtom) (Map Tag SceneStateNode)
          :examples $ []
          :schema $ quote UnionDef
        'BadSceneNode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion BadSceneNode Tag Number Buffer (Map Tag BadSceneNode)
          :examples $ []
          :schema $ quote UnionDef
        'accept-state-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept-state-map (m) (.len m)
          :examples $ []
          :schema $ quote $ Fn StateMap (-> Number)
        'pass-valid $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pass-valid (m) (accept-state-map m)
          :examples $ []
          :schema $ quote $ Fn (Map Tag SceneStateNode) (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.rec_union
"#;
    let lowered = compile_and_lower_snapshot(
      snapshot,
      "demo.rec_union",
      &[
        "StateKey",
        "StateValue",
        "StateMap",
        "SceneStateAtom",
        "SceneStateNode",
        "BadSceneNode",
        "accept-state-map",
        "pass-valid",
      ],
    );
    let (_report, js_errs) = lint_typed_program_for_js(&lowered);
    assert!(
      js_errs.is_empty(),
      "recursive union subtype of JsNullish<OtherRecursiveUnion> must pass JS Core Lint without stack overflow, got: {js_errs:#?}"
    );

    let env = CoreLintEnv::build(&lowered);
    let scene_node = CalcitTypeAnnotation::TypeRef(Arc::from("demo.rec_union/SceneStateNode"), Arc::new(vec![]));
    let bad_node = CalcitTypeAnnotation::TypeRef(Arc::from("demo.rec_union/BadSceneNode"), Arc::new(vec![]));
    let nullable_state_value = CalcitTypeAnnotation::Nullable(
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("demo.rec_union/StateValue"),
        Arc::new(vec![]),
      )),
      crate::calcit::NullableOrigin::JsHost,
    );
    assert!(
      env.is_subtype(&scene_node, &nullable_state_value, "demo.rec_union"),
      "SceneStateNode should be a subtype of JsNullish<StateValue>"
    );
    assert!(
      !env.is_subtype(&bad_node, &nullable_state_value, "demo.rec_union"),
      "BadSceneNode (with Buffer member) must be rejected as a subtype of JsNullish<StateValue>"
    );
  }
}
