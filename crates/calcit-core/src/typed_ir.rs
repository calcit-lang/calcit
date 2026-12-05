//! Unified Typed Core IR (v2) for static-first Calcit backends.
//!
//! Lowers preprocessed `CompiledProgram` definitions into a deterministic,
//! explicitly typed intermediate representation where every expression carries
//! its resolved `CalcitTypeAnnotation`. Covers functions, refs, nominal structs
//! and enums (construction, field access/update, pattern matching), typed
//! collection literals, trait/method dispatch, and bounded dynamic escape
//! hatches (`dyn:box`, `any:box`, `any:downcast`). Both WASM/WASI codegen and
//! the simplified static-core JS backend will progressively consume this IR,
//! and future Perceus reference-counting passes (#3234) will operate directly
//! on it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  Calcit, CalcitArgLabel, CalcitEnumDef, CalcitFn, CalcitFnArgs, CalcitImpl, CalcitImport, CalcitList, CalcitLocal, CalcitProc,
  CalcitStructDef, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, CompiledAnyTypeId, DYNAMIC_TYPE, MethodKind, canonical_type_hash,
  canonical_type_key,
};
use crate::program;
use crate::snapshot::{WasmExportBinding, parse_wasm_export_binding};

/// A deterministic, whole-program Typed Core IR snapshot.
#[derive(Clone, Debug)]
pub struct TypedProgram {
  pub modules: BTreeMap<Arc<str>, TypedModule>,
}

/// All lowered definitions belonging to one Calcit namespace.
#[derive(Clone, Debug)]
pub struct TypedModule {
  pub namespace: Arc<str>,
  pub defs: BTreeMap<Arc<str>, TypedDef>,
}

/// Static effect flags recorded on a lowered definition.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TypedEffects {
  pub state: bool,
  pub io: bool,
  pub js_ffi: bool,
}

/// One top-level definition in Typed Core IR.
#[derive(Clone, Debug)]
pub struct TypedDef {
  pub ns: Arc<str>,
  pub name: Arc<str>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub effects: TypedEffects,
  pub kind: TypedDefKind,
}

/// Lowered trait implementation definition (`defimpl` / `&impl::new`).
#[derive(Clone, Debug)]
pub struct TypedImplDef {
  pub name: EdnTag,
  pub origin: Option<Arc<CalcitTrait>>,
  pub methods: Vec<(EdnTag, TypedExpr)>,
}

/// Top-level definition kinds in Typed Core IR.
#[derive(Clone, Debug)]
pub enum TypedDefKind {
  Function(TypedFn),
  GlobalRef {
    init: Box<TypedExpr>,
    value_ty: Arc<CalcitTypeAnnotation>,
  },
  StructDef(Arc<CalcitStructDef>),
  EnumDef(Arc<CalcitEnumDef>),
  TraitDef(Arc<CalcitTrait>),
  ImplDef(TypedImplDef),
  Const(TypedExpr),
}

/// Host boundary export/import classification for a `TypedFn`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypedExportKind {
  Normal,
  WasmExport { interface: Option<String>, symbol: String },
  WasmImport { module: String, symbol: String },
}

/// A typed parameter, `let` binding, or match payload binding.
#[derive(Clone, Debug)]
pub struct TypedParam {
  pub sym: Arc<str>,
  pub idx: u16,
  pub ty: Arc<CalcitTypeAnnotation>,
}

/// A lowered function or closure body.
#[derive(Clone, Debug)]
pub struct TypedFn {
  pub params: Vec<TypedParam>,
  pub rest_param: Option<TypedParam>,
  pub return_ty: Arc<CalcitTypeAnnotation>,
  pub body: Vec<TypedExpr>,
  pub export_kind: TypedExportKind,
}

/// Primitive literal values in Typed Core IR.
#[derive(Clone, Debug, PartialEq)]
pub enum TypedLiteral {
  Unit,
  Nil,
  Bool(bool),
  Number(f64),
  Str(Arc<str>),
  Tag(EdnTag),
  Buffer(Arc<[u8]>),
}

/// One field update in a [`TypedExprKind::StructFieldUpdate`] expression.
#[derive(Clone, Debug)]
pub struct TypedStructFieldUpdate {
  pub field: EdnTag,
  pub field_index: Option<usize>,
  pub value: TypedExpr,
}

/// Pattern matched by a [`TypedMatchArm`].
#[derive(Clone, Debug)]
pub enum TypedMatchPattern {
  /// Enum variant pattern `(:tag binding1 binding2 ...)`.
  Variant {
    tag: EdnTag,
    variant_index: Option<usize>,
    bindings: Vec<TypedParam>,
  },
  /// Catch-all wildcard pattern `_`.
  Wildcard,
}

/// One branch of a [`TypedExprKind::Match`] expression.
#[derive(Clone, Debug)]
pub struct TypedMatchArm {
  pub pattern: TypedMatchPattern,
  pub body: TypedExpr,
}

/// First-class nominal type or trait value carried as an expression operand.
#[derive(Clone, Debug)]
pub enum TypedTypeValue {
  StructDef(Arc<CalcitStructDef>),
  EnumDef(Arc<CalcitEnumDef>),
  Trait(Arc<CalcitTrait>),
  Impl(Arc<CalcitImpl>),
}

/// An explicitly typed expression node.
#[derive(Clone, Debug)]
pub struct TypedExpr {
  pub ty: Arc<CalcitTypeAnnotation>,
  pub kind: TypedExprKind,
}

/// Expression forms in Typed Core IR.
#[derive(Clone, Debug)]
pub enum TypedExprKind {
  Literal(TypedLiteral),
  Local {
    sym: Arc<str>,
    idx: u16,
  },
  GlobalRef {
    ns: Arc<str>,
    def: Arc<str>,
    def_id: Option<u32>,
  },
  Let {
    binding: TypedParam,
    init: Box<TypedExpr>,
    body: Vec<TypedExpr>,
  },
  If {
    cond: Box<TypedExpr>,
    then_branch: Box<TypedExpr>,
    else_branch: Box<TypedExpr>,
  },
  Recur(Vec<TypedExpr>),
  CallDirect {
    callee_ns: Arc<str>,
    callee_def: Arc<str>,
    args: Vec<TypedExpr>,
  },
  CallProc {
    proc: CalcitProc,
    args: Vec<TypedExpr>,
  },
  CallDynamic {
    callee: Box<TypedExpr>,
    args: Vec<TypedExpr>,
  },
  CallMethod {
    receiver: Box<TypedExpr>,
    method: Arc<str>,
    args: Vec<TypedExpr>,
  },
  /// Explicit trait method dispatch (`&trait-call Trait :method receiver args...`).
  TraitCall {
    trait_def: Option<Arc<CalcitTrait>>,
    trait_ref: Box<TypedExpr>,
    method: EdnTag,
    receiver: Box<TypedExpr>,
    args: Vec<TypedExpr>,
  },
  /// Nominal struct construction (`&%{}` / struct constructor).
  StructConstruct {
    struct_def: Option<Arc<CalcitStructDef>>,
    fields: Vec<(EdnTag, TypedExpr)>,
  },
  /// Nominal struct field read (`&struct:get`, `&struct:nth`, or `.:field`).
  StructFieldGet {
    target: Box<TypedExpr>,
    field: EdnTag,
    field_index: Option<usize>,
  },
  /// Functional nominal struct field update (`&struct:assoc`, `&struct:assoc-at`, `&struct:with`, `&struct:with-at`).
  StructFieldUpdate {
    target: Box<TypedExpr>,
    updates: Vec<TypedStructFieldUpdate>,
  },
  /// Nominal enum variant construction (`%::` / enum constructor).
  EnumConstruct {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    payloads: Vec<TypedExpr>,
  },
  /// Exhaustive nominal pattern matching (`match`).
  Match {
    scrutinee: Box<TypedExpr>,
    enum_def: Option<Arc<CalcitEnumDef>>,
    arms: Vec<TypedMatchArm>,
  },
  /// Typed list literal (`[] e1 e2 ...`).
  ListLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<TypedExpr>,
  },
  /// Typed map literal (`&{} k1 v1 k2 v2 ...`).
  MapLiteral {
    key_ty: Arc<CalcitTypeAnnotation>,
    val_ty: Arc<CalcitTypeAnnotation>,
    entries: Vec<(TypedExpr, TypedExpr)>,
  },
  /// Typed set literal (`#{} e1 e2 ...`).
  SetLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<TypedExpr>,
  },
  /// First-class nominal type or trait definition value.
  TypeValue(TypedTypeValue),
  /// Object-safe trait object boxing (`dyn:box value Trait`).
  DynBox {
    value: Box<TypedExpr>,
    trait_def: Arc<CalcitTrait>,
  },
  /// Closed existential boxing (`any:box value`).
  AnyBox {
    value: Box<TypedExpr>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  /// Closed existential downcast (`any:downcast boxed TargetType`).
  AnyDowncast {
    boxed: Box<TypedExpr>,
    target_ty: Arc<CalcitTypeAnnotation>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  Lambda(TypedFn),
  ResetRef {
    target: Box<TypedExpr>,
    value: Box<TypedExpr>,
  },
  Do(Vec<TypedExpr>),
  /// Unlowered legacy/dynamic form retained explicitly so static-core audits
  /// can report and drive opaque coverage down to zero.
  Opaque(Calcit),
}

/// Audit summary produced by [`audit_static_core_ir`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TypedIrAudit {
  pub definitions: usize,
  pub expressions: usize,
  pub dynamic_expressions: Vec<String>,
  pub opaque_expressions: Vec<String>,
}

impl TypedIrAudit {
  pub fn is_clean_static_core(&self) -> bool {
    self.dynamic_expressions.is_empty() && self.opaque_expressions.is_empty()
  }
}

/// Lower a compiled program snapshot into [`TypedProgram`].
///
/// When `namespaces` is `Some`, only those namespaces are lowered; otherwise
/// all non-core namespaces in `compiled` are lowered in deterministic order.
pub fn lower_compiled_program(
  compiled: &program::CompiledProgram,
  namespaces: Option<&HashSet<String>>,
) -> Result<TypedProgram, String> {
  let mut modules = BTreeMap::new();
  for (ns, file_info) in compiled.iter() {
    if let Some(filter) = namespaces {
      if !filter.contains(ns.as_ref()) {
        continue;
      }
    } else if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    let mut defs = BTreeMap::new();
    for (def_name, entry) in file_info.defs.iter() {
      let lowered = lower_definition(ns, def_name, entry, compiled)?;
      defs.insert(def_name.clone(), lowered);
    }
    modules.insert(
      ns.clone(),
      TypedModule {
        namespace: ns.clone(),
        defs,
      },
    );
  }
  Ok(TypedProgram { modules })
}

/// Lower a single compiled definition into [`TypedDef`].
pub fn lower_definition(
  ns: &Arc<str>,
  name: &Arc<str>,
  entry: &program::CompiledDef,
  compiled: &program::CompiledProgram,
) -> Result<TypedDef, String> {
  let schema = entry.schema.clone();
  let effects = extract_effects(&schema);
  let code = &entry.preprocessed_code;

  let kind = match code {
    Calcit::StructDef(def) => TypedDefKind::StructDef(def.clone()),
    Calcit::EnumDef(def) => TypedDefKind::EnumDef(def.clone()),
    Calcit::Trait(def) => TypedDefKind::TraitDef(def.clone()),
    Calcit::Impl(impl_def) => TypedDefKind::ImplDef(lower_runtime_impl_def(impl_def, compiled)),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        let export_kind = classify_export_kind(ns, name, items)?;
        let typed_fn = lower_fn_form(items, &schema, export_kind, compiled);
        TypedDefKind::Function(typed_fn)
      }
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        let value_ty = match schema.as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) => inner.clone(),
          _ => DYNAMIC_TYPE.clone(),
        };
        let mut scope = HashMap::new();
        let init = items
          .get(2)
          .map(|expr| lower_expr(expr, &mut scope, compiled))
          .unwrap_or_else(|| TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Unit),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
          });
        TypedDefKind::GlobalRef {
          init: Box::new(init),
          value_ty,
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
        if let Some(struct_def) = resolve_named_struct_def(ns, name, &schema, items) {
          TypedDefKind::StructDef(struct_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
        if let Some(enum_def) = resolve_named_enum_def(ns, name, &schema, items) {
          TypedDefKind::EnumDef(enum_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
        if let Some(trait_def) = resolve_named_trait_def(ns, name, &schema, items) {
          TypedDefKind::TraitDef(trait_def)
        } else {
          let mut scope = HashMap::new();
          TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeImplNew)) => TypedDefKind::ImplDef(lower_impl_new_form(ns, name, items, compiled)),
      _ => {
        let mut scope = HashMap::new();
        TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
      }
    },
    _ => {
      let mut scope = HashMap::new();
      TypedDefKind::Const(lower_expr(code, &mut scope, compiled))
    }
  };

  Ok(TypedDef {
    ns: ns.clone(),
    name: name.clone(),
    schema,
    effects,
    kind,
  })
}

fn extract_effects(schema: &CalcitTypeAnnotation) -> TypedEffects {
  let Some(fn_ty) = schema.resolve_to_fn() else {
    return TypedEffects::default();
  };
  let mut effects = TypedEffects::default();
  for feature in fn_ty.features.iter() {
    match feature.ref_str() {
      "state" => effects.state = true,
      "io" => effects.io = true,
      "js-ffi" => effects.js_ffi = true,
      _ => {}
    }
  }
  effects
}

fn classify_export_kind(ns: &str, name: &str, items: &CalcitList) -> Result<TypedExportKind, String> {
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _)) => {
      let owner = format!("{ns}/{name}");
      let binding: WasmExportBinding = match program::lookup_def_ffi(ns, name) {
        Some(ffi) => parse_wasm_export_binding(&ffi, &owner)?.unwrap_or_default(),
        None => WasmExportBinding::default(),
      };
      Ok(TypedExportKind::WasmExport {
        interface: binding.interface,
        symbol: binding.symbol.unwrap_or_else(|| name.to_owned()),
      })
    }
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => {
      let module = match items.get(3) {
        Some(Calcit::Str(m)) => m.to_string(),
        _ => String::new(),
      };
      let symbol = match items.get(4) {
        Some(Calcit::Str(s)) => s.to_string(),
        _ => name.to_owned(),
      };
      Ok(TypedExportKind::WasmImport { module, symbol })
    }
    _ => Ok(TypedExportKind::Normal),
  }
}

fn resolve_named_struct_def(ns: &str, name: &str, schema: &CalcitTypeAnnotation, items: &CalcitList) -> Option<Arc<CalcitStructDef>> {
  if let Some(Calcit::StructDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::StructValue(def) | CalcitTypeAnnotation::Struct(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  // Handle `(&struct-def:impl-traits base impl1 ...)` by recursing into `base`.
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_struct_def(ns, name, schema, base_items);
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructNew))) {
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::StructDef(def)) = crate::builtins::structs::new_struct(&args) {
      return Some(def);
    }
  }
  None
}

fn resolve_named_enum_def(ns: &str, name: &str, schema: &CalcitTypeAnnotation, items: &CalcitList) -> Option<Arc<CalcitEnumDef>> {
  if let Some(Calcit::EnumDef(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::EnumValue(def) | CalcitTypeAnnotation::Enum(def, _) => {
      return Some(def.clone());
    }
    _ => {}
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumImplTraits)))
    && let Some(Calcit::List(base_items)) = items.get(1)
  {
    return resolve_named_enum_def(ns, name, schema, base_items);
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumNew))) {
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::EnumDef(def)) = crate::builtins::structs::new_enum(&args) {
      return Some(def);
    }
  }
  None
}

fn resolve_named_trait_def(ns: &str, name: &str, schema: &CalcitTypeAnnotation, items: &CalcitList) -> Option<Arc<CalcitTrait>> {
  if let Some(Calcit::Trait(def)) = program::lookup_runtime_ready(ns, name) {
    return Some(def);
  }
  match schema {
    CalcitTypeAnnotation::Trait(def) | CalcitTypeAnnotation::DynTrait(def) => return Some(def.clone()),
    CalcitTypeAnnotation::Custom(inner) => {
      if let Calcit::Trait(def) = inner.as_ref() {
        return Some(def.clone());
      }
    }
    _ => {}
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitNew))) {
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::Trait(def)) = crate::builtins::meta::trait_new(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

fn lower_runtime_impl_def(impl_def: &CalcitImpl, compiled: &program::CompiledProgram) -> TypedImplDef {
  let mut methods = Vec::with_capacity(impl_def.fields.len());
  for (field, val) in impl_def.fields.iter().zip(impl_def.values.iter()) {
    let mut scope = HashMap::new();
    let method_expr = lower_expr(val, &mut scope, compiled);
    methods.push((field.clone(), method_expr));
  }
  TypedImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

fn lower_impl_new_form(ns: &str, name: &str, items: &CalcitList, compiled: &program::CompiledProgram) -> TypedImplDef {
  let origin = items
    .get(1)
    .and_then(|origin_expr| resolve_trait_def_from_expr(origin_expr, compiled))
    .or_else(|| match program::lookup_runtime_ready(ns, name) {
      Some(Calcit::Impl(imp)) => imp.origin.clone(),
      _ => None,
    });
  let impl_name = origin.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| EdnTag(Arc::from(name)));
  let mut methods = Vec::new();
  for item in items.iter().skip(2) {
    if let Some((field_tag, raw_method)) = extract_impl_method_pair(item) {
      let mut scope = HashMap::new();
      let method_expr = match raw_method {
        Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
          let method_schema = origin
            .as_ref()
            .and_then(|t| lookup_trait_method_type(t, field_tag.ref_str()))
            .unwrap_or_else(|| DYNAMIC_TYPE.clone());
          let lambda = lower_fn_form(fn_items, &method_schema, TypedExportKind::Normal, compiled);
          TypedExpr {
            ty: fn_type_from_typed_fn(&lambda),
            kind: TypedExprKind::Lambda(lambda),
          }
        }
        _ => lower_expr(raw_method, &mut scope, compiled),
      };
      methods.push((field_tag, method_expr));
    }
  }
  TypedImplDef {
    name: impl_name,
    origin,
    methods,
  }
}

fn extract_impl_method_pair(item: &Calcit) -> Option<(EdnTag, &Calcit)> {
  let (raw_field, raw_method) = match item {
    Calcit::Enum(enum_val) if enum_val.extra.len() == 1 => (enum_val.tag.as_ref(), enum_val.extra.first()?),
    Calcit::List(pair) if pair.len() == 2 => (pair.first()?, pair.get(1)?),
    Calcit::List(triple)
      if triple.len() == 3 && matches!(triple.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeEnum))) =>
    {
      (triple.get(1)?, triple.get(2)?)
    }
    _ => return None,
  };
  let field_tag = extract_tag_from_calcit(raw_field)?;
  Some((field_tag, raw_method))
}

fn extract_tag_from_calcit(val: &Calcit) -> Option<EdnTag> {
  match val {
    Calcit::Tag(t) => Some(t.clone()),
    Calcit::Method(name, _) | Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => {
      Some(EdnTag(Arc::from(name.trim_start_matches('.'))))
    }
    _ => None,
  }
}

fn fn_type_from_typed_fn(lambda: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: lambda.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: lambda.return_ty.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: lambda.rest_param.as_ref().map(|p| p.ty.clone()),
    features: Arc::new(HashSet::new()),
  })))
}

fn lower_fn_form(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  let fn_sig = schema.resolve_to_fn();
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  if let Some(Calcit::List(raw_params)) = items.get(2) {
    let mut next_is_rest = false;
    let mut arg_index = 0usize;
    for raw in raw_params.iter() {
      match raw {
        Calcit::Syntax(CalcitSyntax::ArgSpread, _) => {
          next_is_rest = true;
        }
        Calcit::Local(local) => {
          let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            local.type_info.clone()
          } else if next_is_rest {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.rest_type.clone())
              .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          } else {
            fn_sig
              .as_ref()
              .and_then(|sig| sig.arg_types.get(arg_index).cloned())
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          };
          scope.insert((local.sym.clone(), local.idx), ty.clone());
          let param = TypedParam {
            sym: local.sym.clone(),
            idx: local.idx,
            ty,
          };
          if next_is_rest {
            rest_param = Some(param);
            next_is_rest = false;
          } else {
            params.push(param);
            arg_index += 1;
          }
        }
        _ => {}
      }
    }
  }

  let body: Vec<TypedExpr> = if matches!(export_kind, TypedExportKind::WasmImport { .. }) {
    vec![]
  } else {
    items
      .iter()
      .skip(3)
      .filter(|item| !is_hint_fn_form(item))
      .map(|item| lower_expr(item, &mut scope, compiled))
      .collect()
  };

  let return_ty = fn_sig
    .as_ref()
    .map(|sig| sig.return_type.clone())
    .or_else(|| body.last().map(|expr| expr.ty.clone()))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind,
  }
}

fn lower_runtime_fn(info: &CalcitFn, compiled: &program::CompiledProgram) -> TypedFn {
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  match info.args.as_ref() {
    CalcitFnArgs::Args(indices) => {
      for (arg_index, &idx) in indices.iter().enumerate() {
        let sym: Arc<str> = Arc::from(CalcitLocal::read_name(idx));
        let ty = info.arg_types.get(arg_index).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone());
        scope.insert((sym.clone(), idx), ty.clone());
        params.push(TypedParam { sym, idx, ty });
      }
    }
    CalcitFnArgs::MarkedArgs(labels) => {
      let mut next_is_rest = false;
      let mut arg_index = 0usize;
      for label in labels {
        match label {
          CalcitArgLabel::RestMark => {
            next_is_rest = true;
          }
          CalcitArgLabel::Idx(idx) => {
            let sym: Arc<str> = Arc::from(CalcitLocal::read_name(*idx));
            let ty = if next_is_rest {
              info
                .rest_type
                .clone()
                .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            } else {
              info.arg_types.get(arg_index).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone())
            };
            scope.insert((sym.clone(), *idx), ty.clone());
            let param = TypedParam { sym, idx: *idx, ty };
            if next_is_rest {
              rest_param = Some(param);
              next_is_rest = false;
            } else {
              params.push(param);
              arg_index += 1;
            }
          }
        }
      }
    }
  }

  let body: Vec<TypedExpr> = info
    .body
    .iter()
    .filter(|item| !is_hint_fn_form(item))
    .map(|item| lower_expr(item, &mut scope, compiled))
    .collect();

  let return_ty = if !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    info.return_type.clone()
  } else {
    body.last().map(|expr| expr.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone())
  };

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind: TypedExportKind::Normal,
  }
}

fn is_hint_fn_form(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
  )
}

fn lower_expr(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match expr {
    Calcit::Unit => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
    },
    Calcit::Nil => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
    },
    Calcit::Bool(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(*b)),
    },
    Calcit::Number(n) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(*n)),
    },
    Calcit::Str(s) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(s.clone())),
    },
    Calcit::Tag(t) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(t.clone())),
    },
    Calcit::Buffer(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Buffer),
      kind: TypedExprKind::Literal(TypedLiteral::Buffer(Arc::from(&b[..]))),
    },
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        local.type_info.clone()
      } else {
        scope
          .get(&(local.sym.clone(), local.idx))
          .cloned()
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::Local {
          sym: local.sym.clone(),
          idx: local.idx,
        },
      }
    }
    Calcit::Import(import) => {
      let ty = lookup_import_type(import, compiled);
      TypedExpr {
        ty,
        kind: TypedExprKind::GlobalRef {
          ns: import.ns.clone(),
          def: import.def.clone(),
          def_id: import.def_id,
        },
      }
    }
    Calcit::StructDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::StructDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(def.clone())),
    },
    Calcit::EnumDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::EnumDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::EnumDef(def.clone())),
    },
    Calcit::Trait(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Trait(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::Trait(def.clone())),
    },
    Calcit::Impl(impl_def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(impl_def.clone())))),
      kind: TypedExprKind::TypeValue(TypedTypeValue::Impl(impl_def.clone())),
    },
    Calcit::Fn { info, .. } => {
      let lambda = lower_runtime_fn(info, compiled);
      TypedExpr {
        ty: fn_type_from_typed_fn(&lambda),
        kind: TypedExprKind::Lambda(lambda),
      }
    }
    Calcit::Struct(struct_val) => {
      let fields: Vec<(EdnTag, TypedExpr)> = struct_val
        .struct_ref
        .fields
        .iter()
        .zip(struct_val.values.iter())
        .map(|(field, val)| (field.clone(), lower_expr(val, scope, compiled)))
        .collect();
      let ty = infer_struct_construct_type(&struct_val.struct_ref, &fields);
      TypedExpr {
        ty,
        kind: TypedExprKind::StructConstruct {
          struct_def: Some(struct_val.struct_ref.clone()),
          fields,
        },
      }
    }
    Calcit::Enum(enum_val) => {
      let variant = match enum_val.tag.as_ref() {
        Calcit::Tag(t) => t.clone(),
        other => EdnTag(Arc::from(other.to_string())),
      };
      let payloads: Vec<TypedExpr> = enum_val.extra.iter().map(|v| lower_expr(v, scope, compiled)).collect();
      let enum_def = enum_val.sum_type.clone();
      let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == variant));
      let ty = match &enum_def {
        Some(def) => infer_enum_construct_type(def, &variant, &payloads),
        None => Arc::new(CalcitTypeAnnotation::AnonymousEnum),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::EnumConstruct {
          enum_def,
          variant,
          variant_index,
          payloads,
        },
      }
    }
    Calcit::Map(map) => {
      let mut pairs: Vec<(&Calcit, &Calcit)> = map.iter().collect();
      pairs.sort_by(|a, b| a.0.cmp(b.0));
      let entries: Vec<(TypedExpr, TypedExpr)> = pairs
        .into_iter()
        .map(|(k, v)| (lower_expr(k, scope, compiled), lower_expr(v, scope, compiled)))
        .collect();
      let key_ty = infer_homogeneous_type(entries.iter().map(|(k, _)| &k.ty));
      let val_ty = infer_homogeneous_type(entries.iter().map(|(_, v)| &v.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
      }
    }
    Calcit::Set(set) => {
      let mut raw_elems: Vec<&Calcit> = set.iter().collect();
      raw_elems.sort();
      let elements: Vec<TypedExpr> = raw_elems.into_iter().map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        kind: TypedExprKind::SetLiteral { elem_ty, elements },
      }
    }
    Calcit::List(items) => lower_list_expr(items, scope, compiled),
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(other.clone()),
    },
  }
}

fn lower_list_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(head) = items.first() else {
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Do(vec![]),
    };
  };

  match head {
    Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
      let saved = scope.clone();
      let mut binding = TypedParam {
        sym: Arc::from("_"),
        idx: 0,
        ty: DYNAMIC_TYPE.clone(),
      };
      let mut init = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      };
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        init = lower_expr(raw_init, scope, compiled);
        let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          local.type_info.clone()
        } else {
          init.ty.clone()
        };
        scope.insert((local.sym.clone(), local.idx), ty.clone());
        binding = TypedParam {
          sym: local.sym.clone(),
          idx: local.idx,
          ty,
        };
      }
      let body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
      let ty = body
        .last()
        .map(|e| e.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
      *scope = saved;
      TypedExpr {
        ty,
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body,
        },
      }
    }
    Calcit::Syntax(CalcitSyntax::If, _) => {
      let cond = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
      });
      let then_branch = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      let else_branch = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      let ty = if matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never) {
        else_branch.ty.clone()
      } else {
        then_branch.ty.clone()
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::If {
          cond: Box::new(cond),
          then_branch: Box::new(then_branch),
          else_branch: Box::new(else_branch),
        },
      }
    }
    Calcit::Syntax(CalcitSyntax::Match, _) => lower_match_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::DynBox, _) => lower_dyn_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyBox, _) => lower_any_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyDowncast, _) => lower_any_downcast_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AssertType, _) => {
      let mut inner = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      if let Some(type_form) = items.get(2) {
        let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
        if !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic) {
          inner.ty = parsed;
        }
      }
      inner
    }
    Calcit::Syntax(CalcitSyntax::AssertTraits, _) => {
      items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      })
    }
    Calcit::Proc(CalcitProc::Recur) => {
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Never),
        kind: TypedExprKind::Recur(args),
      }
    }
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      let value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
      });
      TypedExpr {
        ty: value.ty.clone(),
        kind: TypedExprKind::ResetRef {
          target: Box::new(target),
          value: Box::new(value),
        },
      }
    }
    Calcit::Syntax(CalcitSyntax::Defn, _) => {
      let lambda = lower_fn_form(items, &DYNAMIC_TYPE, TypedExportKind::Normal, compiled);
      TypedExpr {
        ty: fn_type_from_typed_fn(&lambda),
        kind: TypedExprKind::Lambda(lambda),
      }
    }
    Calcit::Proc(CalcitProc::List) => {
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())),
        kind: TypedExprKind::ListLiteral { elem_ty, elements },
      }
    }
    Calcit::Proc(CalcitProc::Set) => {
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        kind: TypedExprKind::SetLiteral { elem_ty, elements },
      }
    }
    Calcit::Proc(CalcitProc::NativeMap) => {
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      if !raw_args.len().is_multiple_of(2) {
        let args = raw_args.into_iter().map(|e| lower_expr(e, scope, compiled)).collect();
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeMap,
            args,
          },
        };
      }
      let mut entries = Vec::with_capacity(raw_args.len() / 2);
      for pair in raw_args.as_chunks::<2>().0 {
        entries.push((lower_expr(pair[0], scope, compiled), lower_expr(pair[1], scope, compiled)));
      }
      let key_ty = infer_homogeneous_type(entries.iter().map(|(k, _)| &k.ty));
      let val_ty = infer_homogeneous_type(entries.iter().map(|(_, v)| &v.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
      }
    }
    Calcit::Proc(CalcitProc::NativeStruct) => lower_struct_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeStructGet | CalcitProc::NativeStructNth) => lower_struct_field_get_expr(items, scope, compiled),
    Calcit::Proc(
      CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt,
    ) => lower_struct_field_update_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeNamedEnumNew) => lower_enum_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeTraitCall) => lower_trait_call_expr(items, scope, compiled),
    Calcit::StructDef(struct_def) => lower_direct_struct_def_call(struct_def, items, scope, compiled),
    Calcit::EnumDef(enum_def) => lower_direct_enum_def_call(enum_def, items, scope, compiled),
    Calcit::Proc(proc) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let ty = infer_proc_return_type(*proc, &args);
      TypedExpr {
        ty,
        kind: TypedExprKind::CallProc { proc: *proc, args },
      }
    }
    Calcit::Import(import) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let callee_ty = lookup_import_type(import, compiled);
      let ty = callee_ty
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: import.ns.clone(),
          callee_def: import.def.clone(),
          args,
        },
      }
    }
    Calcit::Method(field_name, MethodKind::TagAccess) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      if let Some((field_index, field_ty)) = resolve_struct_field_by_name(&target.ty, field_name.as_ref()) {
        return TypedExpr {
          ty: field_ty,
          kind: TypedExprKind::StructFieldGet {
            target: Box::new(target),
            field: EdnTag(field_name.clone()),
            field_index: Some(field_index),
          },
        };
      }
      let ty = match target.ty.as_ref() {
        CalcitTypeAnnotation::Map(_, val_ty) => core_option_type(val_ty.clone()),
        _ => DYNAMIC_TYPE.clone(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(target),
          method: field_name.clone(),
          args: vec![],
        },
      }
    }
    Calcit::Method(method, MethodKind::Invoke(receiver_hint)) => {
      let receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
      });
      let args: Vec<TypedExpr> = items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)).collect();
      let effective_receiver_ty = if !matches!(receiver.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &receiver.ty
      } else {
        receiver_hint
      };
      let ty = resolve_method_return_type(effective_receiver_ty, method.as_ref()).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(receiver),
          method: method.clone(),
          args,
        },
      }
    }
    _ => {
      let callee = lower_expr(head, scope, compiled);
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let ty = callee
        .ty
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDynamic {
          callee: Box::new(callee),
          args,
        },
      }
    }
  }
}

fn lower_struct_construct_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let struct_def = items.get(1).and_then(|proto| resolve_struct_def_from_expr(proto, scope, compiled));
  let mut fields = Vec::new();
  let raw_pairs: Vec<&Calcit> = items.iter().skip(2).collect();
  for pair in raw_pairs.as_chunks::<2>().0 {
    if let Some(field_tag) = extract_tag_from_calcit(pair[0]) {
      fields.push((field_tag, lower_expr(pair[1], scope, compiled)));
    }
  }
  let ty = match &struct_def {
    Some(def) => infer_struct_construct_type(def, &fields),
    None => DYNAMIC_TYPE.clone(),
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::StructConstruct { struct_def, fields },
  }
}

fn lower_direct_struct_def_call(
  struct_def: &Arc<CalcitStructDef>,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut fields = Vec::new();
  let raw_pairs: Vec<&Calcit> = items.iter().skip(1).collect();
  for pair in raw_pairs.as_chunks::<2>().0 {
    if let Some(field_tag) = extract_tag_from_calcit(pair[0]) {
      fields.push((field_tag, lower_expr(pair[1], scope, compiled)));
    }
  }
  let ty = infer_struct_construct_type(struct_def, &fields);
  TypedExpr {
    ty,
    kind: TypedExprKind::StructConstruct {
      struct_def: Some(struct_def.clone()),
      fields,
    },
  }
}

fn lower_struct_field_get_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  match items.first() {
    Some(Calcit::Proc(CalcitProc::NativeStructNth)) => {
      let field_index = match items.get(2) {
        Some(Calcit::Number(n)) if *n >= 0.0 => Some(*n as usize),
        _ => None,
      };
      let field = items
        .get(3)
        .and_then(extract_tag_from_calcit)
        .or_else(|| field_index.and_then(|idx| target.ty.resolve_to_struct().and_then(|s| s.fields.get(idx).cloned())))
        .unwrap_or_else(|| EdnTag(Arc::from("")));
      let ty = field_index
        .and_then(|idx| resolve_struct_field_by_index(&target.ty, idx))
        .or_else(|| resolve_struct_field_by_name(&target.ty, field.ref_str()).map(|(_, t)| t))
        .unwrap_or_else(|| DYNAMIC_TYPE.clone());
      TypedExpr {
        ty,
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(target),
          field,
          field_index,
        },
      }
    }
    _ => {
      let field = items
        .get(2)
        .and_then(extract_tag_from_calcit)
        .unwrap_or_else(|| EdnTag(Arc::from("")));
      let (field_index, ty) = match resolve_struct_field_by_name(&target.ty, field.ref_str()) {
        Some((idx, field_ty)) => (Some(idx), field_ty),
        None => (None, DYNAMIC_TYPE.clone()),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::StructFieldGet {
          target: Box::new(target),
          field,
          field_index,
        },
      }
    }
  }
}

fn lower_struct_field_update_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let struct_def = target.ty.resolve_to_struct();
  let mut updates = Vec::new();
  match items.first() {
    Some(Calcit::Proc(CalcitProc::NativeStructAssoc)) => {
      if let (Some(raw_field), Some(raw_val)) = (items.get(2), items.get(3))
        && let Some(field) = extract_tag_from_calcit(raw_field)
      {
        let field_index = struct_def.as_ref().and_then(|s| s.index_of(field.ref_str()));
        updates.push(TypedStructFieldUpdate {
          field,
          field_index,
          value: lower_expr(raw_val, scope, compiled),
        });
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructAssocAt)) => {
      if let (Some(Calcit::Number(idx)), Some(raw_field), Some(raw_val)) = (items.get(2), items.get(3), items.get(4))
        && let Some(field) = extract_tag_from_calcit(raw_field)
      {
        updates.push(TypedStructFieldUpdate {
          field,
          field_index: (*idx >= 0.0).then_some(*idx as usize),
          value: lower_expr(raw_val, scope, compiled),
        });
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructWith)) => {
      let rest: Vec<&Calcit> = items.iter().skip(2).collect();
      for pair in rest.as_chunks::<2>().0 {
        if let Some(field) = extract_tag_from_calcit(pair[0]) {
          let field_index = struct_def.as_ref().and_then(|s| s.index_of(field.ref_str()));
          updates.push(TypedStructFieldUpdate {
            field,
            field_index,
            value: lower_expr(pair[1], scope, compiled),
          });
        }
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructWithAt)) => {
      let rest: Vec<&Calcit> = items.iter().skip(2).collect();
      for triple in rest.as_chunks::<3>().0 {
        if let (Calcit::Number(idx), Some(field)) = (triple[0], extract_tag_from_calcit(triple[1])) {
          updates.push(TypedStructFieldUpdate {
            field,
            field_index: (*idx >= 0.0).then_some(*idx as usize),
            value: lower_expr(triple[2], scope, compiled),
          });
        }
      }
    }
    _ => {}
  }
  let ty = target.ty.clone();
  TypedExpr {
    ty,
    kind: TypedExprKind::StructFieldUpdate {
      target: Box::new(target),
      updates,
    },
  }
}

fn lower_enum_construct_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let enum_def = items.get(1).and_then(|proto| resolve_enum_def_from_expr(proto, scope, compiled));
  let variant = items
    .get(2)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let payloads: Vec<TypedExpr> = items.iter().skip(3).map(|e| lower_expr(e, scope, compiled)).collect();
  let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == variant));
  let ty = match &enum_def {
    Some(def) => infer_enum_construct_type(def, &variant, &payloads),
    None => DYNAMIC_TYPE.clone(),
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    },
  }
}

fn lower_direct_enum_def_call(
  enum_def: &Arc<CalcitEnumDef>,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let variant = items
    .get(1)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let payloads: Vec<TypedExpr> = items.iter().skip(2).map(|e| lower_expr(e, scope, compiled)).collect();
  let variant_index = enum_def.variants().iter().position(|v| v.tag == variant);
  let ty = infer_enum_construct_type(enum_def, &variant, &payloads);
  TypedExpr {
    ty,
    kind: TypedExprKind::EnumConstruct {
      enum_def: Some(enum_def.clone()),
      variant,
      variant_index,
      payloads,
    },
  }
}

fn lower_match_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let scrutinee = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });

  // Preprocessed `match` has two shapes:
  // 1. Indexed table: `(match scrutinee EnumDef [branch0 branch1 ...])` where absent slots are `nil`.
  // 2. Pair list: `(match scrutinee (pat0 body0) (pat1 body1) ...)`.
  let (enum_def, raw_branches): (Option<Arc<CalcitEnumDef>>, Vec<&Calcit>) = if let Some(Calcit::EnumDef(def)) = items.get(2) {
    let branches = match items.get(3) {
      Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
      _ => vec![],
    };
    (Some(def.clone()), branches)
  } else {
    let inferred_enum = resolve_enum_def_from_type(&scrutinee.ty);
    (inferred_enum, items.iter().skip(2).collect())
  };

  let generic_bindings = extract_enum_generic_bindings(&scrutinee.ty, enum_def.as_deref());
  let mut arms = Vec::with_capacity(raw_branches.len());

  for branch in raw_branches {
    let Calcit::List(pair) = branch else {
      continue;
    };
    let (Some(raw_pat), Some(raw_body)) = (pair.first(), pair.get(1)) else {
      continue;
    };
    let saved = scope.clone();
    let pattern = match raw_pat {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => TypedMatchPattern::Wildcard,
      Calcit::List(pat_xs) => {
        let tag = pat_xs
          .first()
          .and_then(extract_tag_from_calcit)
          .unwrap_or_else(|| EdnTag(Arc::from("")));
        let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == tag));
        let variant_payloads = enum_def
          .as_ref()
          .and_then(|e| e.find_variant_by_name(tag.ref_str()))
          .map(|v| v.payload_types());
        let mut bindings = Vec::new();
        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          if let Calcit::Local(local) = binding {
            let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
              local.type_info.clone()
            } else {
              variant_payloads
                .and_then(|tys| tys.get(bind_idx).cloned())
                .map(|t| t.substitute_type_vars(&generic_bindings))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            };
            scope.insert((local.sym.clone(), local.idx), ty.clone());
            bindings.push(TypedParam {
              sym: local.sym.clone(),
              idx: local.idx,
              ty,
            });
          }
        }
        TypedMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        }
      }
      _ => TypedMatchPattern::Wildcard,
    };
    let body = lower_expr(raw_body, scope, compiled);
    *scope = saved;
    arms.push(TypedMatchArm { pattern, body });
  }

  let ty = arms
    .iter()
    .map(|arm| &arm.body.ty)
    .find(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Never))
    .cloned()
    .unwrap_or_else(|| {
      if arms.is_empty() {
        Arc::new(CalcitTypeAnnotation::Unit)
      } else {
        Arc::new(CalcitTypeAnnotation::Never)
      }
    });

  TypedExpr {
    ty,
    kind: TypedExprKind::Match {
      scrutinee: Box::new(scrutinee),
      enum_def,
      arms,
    },
  }
}

fn lower_trait_call_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let trait_ref = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let method = items
    .get(2)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let receiver = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let args: Vec<TypedExpr> = items.iter().skip(4).map(|e| lower_expr(e, scope, compiled)).collect();
  let trait_def = items
    .get(1)
    .and_then(|e| resolve_trait_def_from_expr(e, compiled))
    .or_else(|| match trait_ref.ty.as_ref() {
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      _ => None,
    });
  let ty = trait_def
    .as_ref()
    .and_then(|t| lookup_trait_method_return_type(t, method.ref_str(), &receiver.ty))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  TypedExpr {
    ty,
    kind: TypedExprKind::TraitCall {
      trait_def,
      trait_ref: Box::new(trait_ref),
      method,
      receiver: Box::new(receiver),
      args,
    },
  }
}

fn lower_dyn_box_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let Some(trait_def) = items.get(2).and_then(|e| resolve_trait_def_from_expr(e, compiled)) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
    };
  };
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone())),
    kind: TypedExprKind::DynBox {
      value: Box::new(value),
      trait_def,
    },
  }
}

fn lower_any_box_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let (type_key, type_hash) = if let Some(handle) = items.get(2).and_then(CompiledAnyTypeId::from_calcit_handle) {
    (handle.type_key.clone(), handle.type_hash)
  } else if let Ok(key) = canonical_type_key(&value.ty, None) {
    let hash = canonical_type_hash(&key);
    (Arc::from(key), hash)
  } else {
    (Arc::from(""), 0)
  };
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Any),
    kind: TypedExprKind::AnyBox {
      value: Box::new(value),
      type_key,
      type_hash,
    },
  }
}

fn lower_any_downcast_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let boxed = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Any),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
  });
  let target_ty = items
    .get(2)
    .map(|form| {
      let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[]);
      CalcitTypeAnnotation::normalize_any_downcast_target(&parsed)
    })
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  let (type_key, type_hash) = if let Some(handle) = items.get(3).and_then(CompiledAnyTypeId::from_calcit_handle) {
    (handle.type_key.clone(), handle.type_hash)
  } else if let Ok(key) = canonical_type_key(&target_ty, None) {
    let hash = canonical_type_hash(&key);
    (Arc::from(key), hash)
  } else {
    (Arc::from(""), 0)
  };
  let ty = core_option_type(target_ty.clone());
  TypedExpr {
    ty,
    kind: TypedExprKind::AnyDowncast {
      boxed: Box::new(boxed),
      target_ty,
      type_key,
      type_hash,
    },
  }
}

fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![inner]),
  ))
}

fn infer_homogeneous_type<'a>(tys: impl Iterator<Item = &'a Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
  let mut inferred: Option<Arc<CalcitTypeAnnotation>> = None;
  for ty in tys {
    if matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return DYNAMIC_TYPE.clone();
    }
    if matches!(ty.as_ref(), CalcitTypeAnnotation::Never) {
      continue;
    }
    match &inferred {
      None => inferred = Some(ty.clone()),
      Some(current) if current == ty => {}
      Some(current) if current.as_ref().is_proven_for(ty.as_ref()) && ty.as_ref().is_proven_for(current.as_ref()) => {}
      Some(_) => return DYNAMIC_TYPE.clone(),
    }
  }
  inferred.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
}

fn resolve_struct_def_from_expr(
  expr: &Calcit,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitStructDef>> {
  match expr {
    Calcit::StructDef(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::StructDef(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_struct_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
        if let Calcit::StructDef(s) = &def.preprocessed_code {
          return Some(s.clone());
        }
      }
      lookup_import_type(import, compiled).resolve_to_struct().map(Arc::new)
    }
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &local.type_info
      } else {
        scope.get(&(local.sym.clone(), local.idx))?
      };
      match ty.as_ref() {
        CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::StructValue(def) | CalcitTypeAnnotation::Struct(def, _) => {
          Some(def.clone())
        }
        _ => ty.resolve_to_struct().map(Arc::new),
      }
    }
    _ => None,
  }
}

fn resolve_enum_def_from_expr(
  expr: &Calcit,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitEnumDef>> {
  match expr {
    Calcit::EnumDef(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::EnumDef(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_enum_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
        if let Calcit::EnumDef(e) = &def.preprocessed_code {
          return Some(e.clone());
        }
      }
      lookup_import_type(import, compiled).resolve_to_enum().map(Arc::new)
    }
    Calcit::Local(local) => {
      let ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &local.type_info
      } else {
        scope.get(&(local.sym.clone(), local.idx))?
      };
      resolve_enum_def_from_type(ty)
    }
    _ => None,
  }
}

fn resolve_enum_def_from_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitEnumDef>> {
  match ty {
    CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::EnumValue(def) | CalcitTypeAnnotation::Enum(def, _) => Some(def.clone()),
    _ => ty.resolve_to_enum().map(Arc::new),
  }
}

fn resolve_trait_def_from_expr(expr: &Calcit, compiled: &program::CompiledProgram) -> Option<Arc<CalcitTrait>> {
  match expr {
    Calcit::Trait(def) => Some(def.clone()),
    Calcit::Import(import) => {
      if let Some(Calcit::Trait(def)) = program::lookup_runtime_ready(&import.ns, &import.def) {
        return Some(def);
      }
      if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|f| f.defs.get(import.def.as_ref())) {
        if let Calcit::Trait(t) = &def.preprocessed_code {
          return Some(t.clone());
        }
        if let Calcit::List(items) = &def.preprocessed_code
          && let Some(resolved) = resolve_named_trait_def(&import.ns, &import.def, &def.schema, items)
        {
          return Some(resolved);
        }
      }
      match lookup_import_type(import, compiled).as_ref() {
        CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
        CalcitTypeAnnotation::Custom(inner) => match inner.as_ref() {
          Calcit::Trait(t) => Some(t.clone()),
          _ => None,
        },
        _ => None,
      }
    }
    _ => None,
  }
}

fn infer_struct_construct_type(struct_def: &Arc<CalcitStructDef>, fields: &[(EdnTag, TypedExpr)]) -> Arc<CalcitTypeAnnotation> {
  if struct_def.generics.is_empty() {
    return Arc::new(CalcitTypeAnnotation::StructValue(struct_def.clone()));
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (field_tag, expr) in fields {
    if let Some(idx) = struct_def.index_of(field_tag.ref_str())
      && let Some(expected_ty) = struct_def.field_types.get(idx)
    {
      collect_type_var_bindings(expected_ty, &expr.ty, &mut bindings);
    }
  }
  let applied_args: Vec<Arc<CalcitTypeAnnotation>> = struct_def
    .generics
    .iter()
    .map(|g| bindings.get(g).cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)))
    .collect();
  Arc::new(CalcitTypeAnnotation::Struct(struct_def.clone(), Arc::new(applied_args)))
}

fn infer_enum_construct_type(enum_def: &Arc<CalcitEnumDef>, variant: &EdnTag, payloads: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if enum_def.generics().is_empty() {
    return Arc::new(CalcitTypeAnnotation::EnumValue(enum_def.clone()));
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  if let Some(var_def) = enum_def.find_variant_by_name(variant.ref_str()) {
    for (expected_ty, payload) in var_def.payload_types().iter().zip(payloads.iter()) {
      collect_type_var_bindings(expected_ty, &payload.ty, &mut bindings);
    }
  }
  let applied_args: Vec<Arc<CalcitTypeAnnotation>> = enum_def
    .generics()
    .iter()
    .map(|g| bindings.get(g).cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)))
    .collect();
  Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(applied_args)))
}

fn collect_type_var_bindings(
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  match template {
    CalcitTypeAnnotation::TypeVar(name) => {
      bindings.entry(name.clone()).or_insert_with(|| actual.clone());
    }
    CalcitTypeAnnotation::List(inner_t) => {
      if let CalcitTypeAnnotation::List(inner_a) = actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Set(inner_t) => {
      if let CalcitTypeAnnotation::Set(inner_a) = actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Map(k_t, v_t) => {
      if let CalcitTypeAnnotation::Map(k_a, v_a) = actual.as_ref() {
        collect_type_var_bindings(k_t, k_a, bindings);
        collect_type_var_bindings(v_t, v_a, bindings);
      }
    }
    CalcitTypeAnnotation::Struct(_, t_args) => {
      if let CalcitTypeAnnotation::Struct(_, a_args) | CalcitTypeAnnotation::TypeRef(_, a_args) = actual.as_ref() {
        for (t, a) in t_args.iter().zip(a_args.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
    }
    CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args) => {
      if let CalcitTypeAnnotation::Enum(_, a_args) | CalcitTypeAnnotation::TypeRef(_, a_args) = actual.as_ref() {
        for (t, a) in t_args.iter().zip(a_args.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
    }
    _ => {}
  }
}

fn extract_enum_generic_bindings(
  scrutinee_ty: &CalcitTypeAnnotation,
  enum_def: Option<&CalcitEnumDef>,
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut bindings = HashMap::new();
  let Some(def) = enum_def else {
    return bindings;
  };
  let applied_args = match scrutinee_ty {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => return bindings,
  };
  for (name, arg) in def.generics().iter().zip(applied_args.iter()) {
    bindings.insert(name.clone(), arg.clone());
  }
  bindings
}

fn resolve_struct_field_by_name(target_ty: &CalcitTypeAnnotation, field_name: &str) -> Option<(usize, Arc<CalcitTypeAnnotation>)> {
  let struct_def = target_ty.resolve_to_struct()?;
  let idx = struct_def.index_of(field_name)?;
  let field_ty = resolve_struct_field_by_index(target_ty, idx)?;
  Some((idx, field_ty))
}

fn resolve_struct_field_by_index(target_ty: &CalcitTypeAnnotation, idx: usize) -> Option<Arc<CalcitTypeAnnotation>> {
  let struct_def = target_ty.resolve_to_struct()?;
  let raw_field_ty = struct_def.field_types.get(idx)?.clone();
  let applied_args = match target_ty {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => &[],
  };
  if applied_args.is_empty() || struct_def.generics.is_empty() {
    return Some(raw_field_ty);
  }
  let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def
    .generics
    .iter()
    .zip(applied_args.iter())
    .map(|(k, v)| (k.clone(), v.clone()))
    .collect();
  Some(raw_field_ty.substitute_type_vars(&bindings))
}

fn lookup_trait_method_type(trait_def: &CalcitTrait, method_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(idx) = trait_def.method_index(method_name)
    && let Some(ty) = trait_def.method_types.get(idx)
  {
    return Some(ty.clone());
  }
  for required in trait_def.requires.iter() {
    if let Some(ty) = lookup_trait_method_type(required, method_name) {
      return Some(ty);
    }
  }
  None
}

fn lookup_trait_method_return_type(
  trait_def: &CalcitTrait,
  method_name: &str,
  receiver_ty: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let method_ty = lookup_trait_method_type(trait_def, method_name)?;
  let fn_sig = method_ty.resolve_to_fn()?;
  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("Self"), receiver_ty.clone());
  Some(fn_sig.return_type.substitute_type_vars(&bindings))
}

fn resolve_method_return_type(receiver_ty: &Arc<CalcitTypeAnnotation>, method_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  match receiver_ty.as_ref() {
    CalcitTypeAnnotation::DynTrait(trait_def) | CalcitTypeAnnotation::Trait(trait_def) => {
      lookup_trait_method_return_type(trait_def, method_name, receiver_ty)
    }
    CalcitTypeAnnotation::TraitSet(traits) => traits
      .iter()
      .find_map(|t| lookup_trait_method_return_type(t, method_name, receiver_ty)),
    _ => {
      let impls: Vec<Arc<CalcitImpl>> = if let Some(s) = receiver_ty.resolve_to_struct() {
        s.impls
      } else {
        receiver_ty.resolve_to_enum()?.impls
      };
      for imp in impls {
        if let Some(origin) = imp.origin()
          && let Some(ret) = lookup_trait_method_return_type(origin, method_name, receiver_ty)
        {
          return Some(ret);
        }
        if let Some(Calcit::Fn { info, .. }) = imp.get(method_name)
          && !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
        {
          return Some(info.return_type.clone());
        }
      }
      None
    }
  }
}

fn lookup_import_type(import: &CalcitImport, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  if let Some(def) = compiled.get(import.ns.as_ref()).and_then(|file| file.defs.get(import.def.as_ref())) {
    if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return def.schema.clone();
    }
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i.clone())))),
      Calcit::List(items) => match items.first() {
        Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
          if let Some(s) = resolve_named_struct_def(&import.ns, &import.def, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::StructDef(s));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
          if let Some(e) = resolve_named_enum_def(&import.ns, &import.def, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::EnumDef(e));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
          if let Some(t) = resolve_named_trait_def(&import.ns, &import.def, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::Trait(t));
          }
        }
        _ => {}
      },
      _ => {}
    }
  }
  if let Some(val) = program::lookup_runtime_ready(&import.ns, &import.def) {
    match val {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s)),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e)),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t)),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i)))),
      _ => {}
    }
  }
  program::lookup_def_schema(&import.ns, &import.def)
}

fn infer_proc_return_type(proc: CalcitProc, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  use CalcitProc::*;
  match proc {
    List => {
      let elem = infer_homogeneous_type(args.iter().map(|a| &a.ty));
      Arc::new(CalcitTypeAnnotation::List(elem))
    }
    Set => {
      let elem = infer_homogeneous_type(args.iter().map(|a| &a.ty));
      Arc::new(CalcitTypeAnnotation::Set(elem))
    }
    AtomDeref => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    Ref => match args.first() {
      Some(inner) => Arc::new(CalcitTypeAnnotation::Ref(inner.ty.clone(), Default::default())),
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListNth => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::List(elem)) => elem.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeListFirst | NativeListLast => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::List(elem)) => core_option_type(elem.clone()),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeMapGet => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::Map(_, val)) => core_option_type(val.clone()),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeMapAssoc | NativeMapDissoc => match args.first().map(|a| a.ty.as_ref()) {
      Some(CalcitTypeAnnotation::Map(_, _)) => args[0].ty.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    Raise | Unreachable | NativeUnreachable => Arc::new(CalcitTypeAnnotation::Never),
    _ => proc
      .get_type_signature()
      .map(|sig| sig.return_type.clone())
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  }
}

fn is_dynamic_expr_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => is_dynamic_expr_type(elem),
    CalcitTypeAnnotation::Map(k, v) => is_dynamic_expr_type(k) || is_dynamic_expr_type(v),
    _ => false,
  }
}

/// Audit a [`TypedProgram`] for remaining `Dynamic` types and `Opaque` nodes.
pub fn audit_static_core_ir(program: &TypedProgram) -> TypedIrAudit {
  let mut audit = TypedIrAudit::default();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      audit.definitions += 1;
      let owner = format!("{ns}/{name}");
      match &def.kind {
        TypedDefKind::Function(f) => {
          for expr in &f.body {
            visit_expr(expr, &owner, &mut audit);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          visit_expr(init, &owner, &mut audit);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
        TypedDefKind::ImplDef(impl_def) => {
          for (_, method_expr) in &impl_def.methods {
            visit_expr(method_expr, &owner, &mut audit);
          }
        }
        TypedDefKind::Const(expr) => {
          visit_expr(expr, &owner, &mut audit);
        }
      }
    }
  }
  audit
}

fn visit_expr(expr: &TypedExpr, owner: &str, audit: &mut TypedIrAudit) {
  audit.expressions += 1;
  if is_dynamic_expr_type(expr.ty.as_ref()) {
    audit.dynamic_expressions.push(owner.to_owned());
  }
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      visit_expr(init, owner, audit);
      for item in body {
        visit_expr(item, owner, audit);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      visit_expr(cond, owner, audit);
      visit_expr(then_branch, owner, audit);
      visit_expr(else_branch, owner, audit);
    }
    TypedExprKind::Recur(args) | TypedExprKind::Do(args) => {
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      visit_expr(callee, owner, audit);
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      visit_expr(receiver, owner, audit);
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      visit_expr(trait_ref, owner, audit);
      visit_expr(receiver, owner, audit);
      for arg in args {
        visit_expr(arg, owner, audit);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        visit_expr(value, owner, audit);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => {
      visit_expr(target, owner, audit);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      visit_expr(target, owner, audit);
      for update in updates {
        visit_expr(&update.value, owner, audit);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        visit_expr(payload, owner, audit);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      visit_expr(scrutinee, owner, audit);
      for arm in arms {
        visit_expr(&arm.body, owner, audit);
      }
    }
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        visit_expr(elem, owner, audit);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        visit_expr(k, owner, audit);
        visit_expr(v, owner, audit);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      visit_expr(value, owner, audit);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => {
      visit_expr(boxed, owner, audit);
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        visit_expr(item, owner, audit);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      visit_expr(target, owner, audit);
      visit_expr(value, owner, audit);
    }
    TypedExprKind::Opaque(_) => {
      audit.opaque_expressions.push(owner.to_owned());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::call_stack::CallStackList;
  use crate::runner::preprocess;
  use std::cell::RefCell;

  /// Helper to load a snapshot string, preprocess the requested definitions in `ns`,
  /// and lower that namespace into [`TypedProgram`].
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
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "unexpected preprocess warnings in {ns}: {project_warnings:?}"
    );

    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR")
  }

  fn expr_contains(expr: &TypedExpr, pred: &dyn Fn(&TypedExpr) -> bool) -> bool {
    if pred(expr) {
      return true;
    }
    match &expr.kind {
      TypedExprKind::Literal(_)
      | TypedExprKind::Local { .. }
      | TypedExprKind::GlobalRef { .. }
      | TypedExprKind::TypeValue(_)
      | TypedExprKind::Opaque(_) => false,
      TypedExprKind::Let { init, body, .. } => expr_contains(init, pred) || body.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => expr_contains(cond, pred) || expr_contains(then_branch, pred) || expr_contains(else_branch, pred),
      TypedExprKind::Recur(args) | TypedExprKind::Do(args) => args.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::CallDynamic { callee, args } => expr_contains(callee, pred) || args.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::CallMethod { receiver, args, .. } => expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => expr_contains(trait_ref, pred) || expr_contains(receiver, pred) || args.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains(v, pred)),
      TypedExprKind::StructFieldGet { target, .. } => expr_contains(target, pred),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        expr_contains(target, pred) || updates.iter().any(|u| expr_contains(&u.value, pred))
      }
      TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(|p| expr_contains(p, pred)),
      TypedExprKind::Match { scrutinee, arms, .. } => {
        expr_contains(scrutinee, pred) || arms.iter().any(|a| expr_contains(&a.body, pred))
      }
      TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => {
        elements.iter().any(|e| expr_contains(e, pred))
      }
      TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains(k, pred) || expr_contains(v, pred)),
      TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_contains(value, pred),
      TypedExprKind::AnyDowncast { boxed, .. } => expr_contains(boxed, pred),
      TypedExprKind::Lambda(f) => f.body.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::ResetRef { target, value } => expr_contains(target, pred) || expr_contains(value, pred),
    }
  }

  #[test]
  fn lowers_static_core_functions_refs_and_named_wasm_exports_with_zero_dynamic_or_opaque() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-demo)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'add-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-one (x)
            let
                next $ &+ x 1
              if (&> next 10) next (&+ next 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'handle-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export handle-msg (text)
            &str:concat |ok: text
          :examples $ []
          :ffi $ {}
            :wasm $ {}
              :interface |demo:messaging/handler@0.1.0
              :symbol |handle
          :schema $ quote $ Fn String (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            add-one 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.main",
      &["*counter", "add-one", "handle-msg", "main!", "reload!"],
    );
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.is_clean_static_core(),
      "expected zero Dynamic and zero Opaque nodes in static-core IR, got: {audit:?}"
    );
    assert_eq!(audit.definitions, 5);

    let module = &ir.modules["demo.main"];
    match &module.defs["handle-msg"].kind {
      TypedDefKind::Function(f) => {
        assert_eq!(
          f.export_kind,
          TypedExportKind::WasmExport {
            interface: Some("demo:messaging/handler@0.1.0".to_owned()),
            symbol: "handle".to_owned(),
          }
        );
        assert_eq!(f.return_ty.as_ref(), &CalcitTypeAnnotation::String);
      }
      other => panic!("expected Function for handle-msg, got {other:?}"),
    }
    match &module.defs["*counter"].kind {
      TypedDefKind::GlobalRef { value_ty, .. } => {
        assert_eq!(value_ty.as_ref(), &CalcitTypeAnnotation::Number);
      }
      other => panic!("expected GlobalRef for *counter, got {other:?}"),
    }
  }

  #[test]
  fn lowers_nominal_structs_enums_matching_and_collections_cleanly() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-nominal)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nominal/main!) (:mode :native) (:reload-fn 'demo.nominal/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nominal
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'move-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn move-point (p dx)
            let
                next-x $ &+ (:x p) dx
                moved $ &struct:assoc p :x next-x
              &struct:with moved :y (&+ (:y moved) 1)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'shape-area $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shape-area (s)
            match s
              (:circle r) (&* r r)
              (:rect w h) (&* w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'make-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-collections ()
            let
                nums $ [] 1 2 3
                empty-list $ []
                tags $ #{} :a :b
                scores $ &{} :x 10 :y 20
              &+ (&+ (&list:count nums) (&list:count empty-list)) (&+ (&set:count tags) (&map:count scores))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 1 :y 2
                p2 $ move-point p 3
                s $ Shape :circle (:x p2)
              &+ (shape-area s) (make-collections)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nominal
"#;
    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.nominal",
      &["Point", "Shape", "move-point", "shape-area", "make-collections", "main!"],
    );
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.is_clean_static_core(),
      "expected clean static-core IR for nominal structs/enums/collections, got: {audit:?}"
    );

    let module = &ir.modules["demo.nominal"];
    assert!(matches!(module.defs["Point"].kind, TypedDefKind::StructDef(_)));
    assert!(matches!(module.defs["Shape"].kind, TypedDefKind::EnumDef(_)));

    let TypedDefKind::Function(move_fn) = &module.defs["move-point"].kind else {
      panic!("expected Function for move-point");
    };
    assert!(
      move_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructFieldGet { .. }))),
      "expected StructFieldGet in move-point"
    );
    assert!(
      move_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructFieldUpdate { .. }))),
      "expected StructFieldUpdate in move-point"
    );

    let TypedDefKind::Function(area_fn) = &module.defs["shape-area"].kind else {
      panic!("expected Function for shape-area");
    };
    assert!(
      area_fn.body.iter().any(|e| expr_contains(
        e,
        &|node| matches!(&node.kind, TypedExprKind::Match { arms, .. } if arms.len() == 2)
      )),
      "expected Match with 2 arms in shape-area"
    );

    let TypedDefKind::Function(colls_fn) = &module.defs["make-collections"].kind else {
      panic!("expected Function for make-collections");
    };
    assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::ListLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Number && elements.len() == 3)
    )));
    assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::ListLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Never && elements.is_empty())
    )));
    assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::SetLiteral { elem_ty, elements } if elem_ty.as_ref() == &CalcitTypeAnnotation::Tag && elements.len() == 2)
    )));
    assert!(colls_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::MapLiteral { key_ty, val_ty, entries } if key_ty.as_ref() == &CalcitTypeAnnotation::Tag && val_ty.as_ref() == &CalcitTypeAnnotation::Number && entries.len() == 2)
    )));

    let TypedDefKind::Function(main_fn) = &module.defs["main!"].kind else {
      panic!("expected Function for main!");
    };
    assert!(
      main_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::StructConstruct { .. }))),
      "expected StructConstruct in main!"
    );
    assert!(
      main_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|node| matches!(node.kind, TypedExprKind::EnumConstruct { .. }))),
      "expected EnumConstruct in main!"
    );
  }

  #[test]
  fn lowers_traits_dyn_box_and_closed_any_cleanly() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-traits)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.traits/main!) (:mode :native) (:reload-fn 'demo.traits/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.traits
    %{} 'FileEntry
      :defs $ {}
        'Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Describable
            .describe $ Fn Self (-> String)
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:impls Describable)
          :examples $ []
          :schema nil
        'Item:Describable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Item Describable
            .describe $ fn (self)
              hint-fn $ Fn Item (-> String)
              :label self
          :examples $ []
          :schema nil
        'describe-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn describe-dyn (obj)
            &str:concat (&trait-call Describable :describe obj) (.describe obj)
          :examples $ []
          :schema $ quote $ Fn (Dyn Describable) (-> String)
        'box-and-downcast $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-and-downcast (n)
            let
                boxed $ any:box n
                unboxed $ any:downcast boxed Number
              match unboxed
                (:some v) v
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                item $ Item :label |hello
                dyn-obj $ dyn:box item Describable
                text $ describe-dyn dyn-obj
              &+ (&str:count text) (box-and-downcast 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.traits
"#;
    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.traits",
      &[
        "Describable",
        "Item",
        "Item:Describable",
        "describe-dyn",
        "box-and-downcast",
        "main!",
      ],
    );
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.is_clean_static_core(),
      "expected clean static-core IR for traits, dyn:box, and any:box/any:downcast, got: {audit:?}"
    );

    let module = &ir.modules["demo.traits"];
    assert!(matches!(module.defs["Describable"].kind, TypedDefKind::TraitDef(_)));
    assert!(matches!(module.defs["Item:Describable"].kind, TypedDefKind::ImplDef(_)));

    let TypedDefKind::Function(describe_fn) = &module.defs["describe-dyn"].kind else {
      panic!("expected Function for describe-dyn");
    };
    assert!(describe_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::TraitCall { method, .. } if method.ref_str() == "describe")
        && node.ty.as_ref() == &CalcitTypeAnnotation::String
    )));

    let TypedDefKind::Function(any_fn) = &module.defs["box-and-downcast"].kind else {
      panic!("expected Function for box-and-downcast");
    };
    assert!(any_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::AnyBox { type_key, .. } if !type_key.is_empty())
        && node.ty.as_ref() == &CalcitTypeAnnotation::Any
    )));
    assert!(any_fn.body.iter().any(|e| expr_contains(
      e,
      &|node| matches!(&node.kind, TypedExprKind::AnyDowncast { target_ty, .. } if target_ty.as_ref() == &CalcitTypeAnnotation::Number)
    )));

    let TypedDefKind::Function(main_fn) = &module.defs["main!"].kind else {
      panic!("expected Function for main!");
    };
    assert!(
      main_fn
        .body
        .iter()
        .any(|e| expr_contains(e, &|node| matches!(&node.kind, TypedExprKind::DynBox { .. })
          && matches!(node.ty.as_ref(), CalcitTypeAnnotation::DynTrait(_))))
    );
  }

  #[test]
  fn audit_flags_dynamic_and_opaque_expressions() {
    let mut defs = BTreeMap::new();
    defs.insert(
      Arc::from("bad-dyn"),
      TypedDef {
        ns: Arc::from("demo.bad"),
        name: Arc::from("bad-dyn"),
        schema: DYNAMIC_TYPE.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())),
          kind: TypedExprKind::ListLiteral {
            elem_ty: DYNAMIC_TYPE.clone(),
            elements: vec![
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::Number),
                kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
              },
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::String),
                kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
              },
            ],
          },
        }),
      },
    );
    defs.insert(
      Arc::from("bad-opaque"),
      TypedDef {
        ns: Arc::from("demo.bad"),
        name: Arc::from("bad-opaque"),
        schema: DYNAMIC_TYPE.clone(),
        effects: TypedEffects::default(),
        kind: TypedDefKind::Const(TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::Opaque(Calcit::RawCode(crate::calcit::RawCodeType::Js, Arc::from("1 + 1"))),
        }),
      },
    );
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from("demo.bad"),
      TypedModule {
        namespace: Arc::from("demo.bad"),
        defs,
      },
    );
    let program = TypedProgram { modules };
    let audit = audit_static_core_ir(&program);
    assert!(!audit.is_clean_static_core());
    assert!(audit.dynamic_expressions.iter().any(|o| o == "demo.bad/bad-dyn"));
    assert!(audit.dynamic_expressions.iter().any(|o| o == "demo.bad/bad-opaque"));
    assert_eq!(audit.opaque_expressions, vec!["demo.bad/bad-opaque".to_owned()]);
  }
}
