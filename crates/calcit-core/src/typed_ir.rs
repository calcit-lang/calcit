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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{
  CALCIT_INTERNAL_NS, CORE_NS, Calcit, CalcitArgLabel, CalcitEnumDef, CalcitFn, CalcitFnArgs, CalcitFnTypeAnnotation, CalcitImpl,
  CalcitImport, CalcitList, CalcitLocal, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitSyntax, CalcitTrait,
  CalcitTraitMemberKind, CalcitTypeAnnotation, CompiledAnyTypeId, DYNAMIC_TYPE, ImportInfo, MethodKind, NullableOrigin, RawCodeType,
  canonical_type_hash, canonical_type_key,
};
use crate::js_ffi_source::{JsFfiSource, parse_js_source};
use crate::program;
use crate::snapshot::{SnapshotTarget, WasmExportBinding, parse_ffi_target, parse_wasm_export_binding};

struct SpeculativeInlineState {
  remaining_budget: usize,
  rejected_sites: HashSet<(usize, u64)>,
}

impl Default for SpeculativeInlineState {
  fn default() -> Self {
    Self {
      remaining_budget: 64,
      rejected_sites: HashSet::new(),
    }
  }
}

thread_local! {
  static CURRENT_LOWERING_NS: RefCell<Arc<str>> = RefCell::new(Arc::from(""));
  static CURRENT_LOWERING_GENERICS: RefCell<Vec<Arc<str>>> = const { RefCell::new(Vec::new()) };
  static SPECULATIVE_INLINE_STATE: RefCell<SpeculativeInlineState> = RefCell::new(SpeculativeInlineState::default());
}

struct LoweringNsGuard(Arc<str>);

impl LoweringNsGuard {
  fn enter(ns: &Arc<str>) -> Self {
    SPECULATIVE_INLINE_STATE.with(|slot| {
      *slot.borrow_mut() = SpeculativeInlineState::default();
    });
    let prev = CURRENT_LOWERING_NS.with(|slot| slot.replace(ns.clone()));
    Self(prev)
  }
}

impl Drop for LoweringNsGuard {
  fn drop(&mut self) {
    CURRENT_LOWERING_NS.with(|slot| {
      *slot.borrow_mut() = self.0.clone();
    });
  }
}

struct LoweringGenericsGuard(Vec<Arc<str>>);

impl LoweringGenericsGuard {
  fn enter(extra: &[Arc<str>]) -> Self {
    let prev = CURRENT_LOWERING_GENERICS.with(|slot| {
      let mut cur = slot.borrow().clone();
      let old = cur.clone();
      for g in extra {
        let bare: Arc<str> = Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\''));
        if !bare.is_empty() && !cur.contains(&bare) {
          cur.push(bare);
        }
      }
      *slot.borrow_mut() = cur;
      old
    });
    Self(prev)
  }
}

impl Drop for LoweringGenericsGuard {
  fn drop(&mut self) {
    CURRENT_LOWERING_GENERICS.with(|slot| {
      (*slot.borrow_mut()).clone_from(&self.0);
    });
  }
}

fn current_lowering_ns() -> Arc<str> {
  CURRENT_LOWERING_NS.with(|slot| slot.borrow().clone())
}

fn current_lowering_generics() -> Vec<Arc<str>> {
  CURRENT_LOWERING_GENERICS.with(|slot| slot.borrow().clone())
}

fn normalize_lexical_type_vars(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) => {
      let src = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      if src == name.as_ref() {
        ty.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(src)))
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      let stripped = name.trim_start_matches('\'');
      if CURRENT_LOWERING_GENERICS.with(|slot| slot.borrow().iter().any(|g| g.as_ref() == stripped)) {
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(stripped)))
      } else {
        ty.clone()
      }
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(normalize_lexical_type_vars(inner), *note)),
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::Variadic(normalize_lexical_type_vars(inner))),
    CalcitTypeAnnotation::Nullable(inner, origin) => {
      Arc::new(CalcitTypeAnnotation::Nullable(normalize_lexical_type_vars(inner), *origin))
    }
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      normalize_lexical_type_vars(k),
      normalize_lexical_type_vars(v),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(normalize_lexical_type_vars).collect(),
    ))),
    CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(
      s.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(
      e.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::TypeRef(name, args) => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(args.iter().map(normalize_lexical_type_vars).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut cloned = sig.as_ref().clone();
      cloned.generics = Arc::new(
        sig
          .generics
          .iter()
          .map(|g| Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'')))
          .collect(),
      );
      cloned.where_bounds = Arc::new(
        sig
          .where_bounds
          .iter()
          .map(|b| crate::calcit::CalcitGenericBound {
            name: Arc::from(crate::calcit::type_annotation::source_type_variable(&b.name).trim_start_matches('\'')),
            traits: b.traits.clone(),
          })
          .collect(),
      );
      cloned.cases = Arc::new(
        sig
          .cases
          .iter()
          .filter_map(|c| normalize_lexical_type_vars(&Arc::new(CalcitTypeAnnotation::Fn(c.clone()))).resolve_to_fn())
          .collect(),
      );
      cloned.arg_types = sig.arg_types.iter().map(normalize_lexical_type_vars).collect();
      cloned.rest_type = sig.rest_type.as_ref().map(normalize_lexical_type_vars);
      cloned.return_type = normalize_lexical_type_vars(&sig.return_type);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
    }
    _ => ty.clone(),
  }
}

fn qualify_schema_type_refs_in_ns(ty: &Arc<CalcitTypeAnnotation>, declaring_ns: &str) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let qualified_args = Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect());
      let qualified_name: Arc<str> = match program::resolve_type_name_in_ns(declaring_ns, name.as_ref()) {
        Some((resolved_ns, resolved_def)) => Arc::from(format!("{resolved_ns}/{resolved_def}")),
        None => name.clone(),
      };
      Arc::new(CalcitTypeAnnotation::TypeRef(qualified_name, qualified_args))
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(qualify_schema_type_refs_in_ns(inner, declaring_ns))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(qualify_schema_type_refs_in_ns(inner, declaring_ns))),
    CalcitTypeAnnotation::Ref(inner, note) => Arc::new(CalcitTypeAnnotation::Ref(
      qualify_schema_type_refs_in_ns(inner, declaring_ns),
      *note,
    )),
    CalcitTypeAnnotation::Variadic(inner) => {
      Arc::new(CalcitTypeAnnotation::Variadic(qualify_schema_type_refs_in_ns(inner, declaring_ns)))
    }
    CalcitTypeAnnotation::Nullable(inner, origin) => Arc::new(CalcitTypeAnnotation::Nullable(
      qualify_schema_type_refs_in_ns(inner, declaring_ns),
      *origin,
    )),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      qualify_schema_type_refs_in_ns(k, declaring_ns),
      qualify_schema_type_refs_in_ns(v, declaring_ns),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(s, args) => Arc::new(CalcitTypeAnnotation::Struct(
      s.clone(),
      Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect()),
    )),
    CalcitTypeAnnotation::Enum(e, args) => Arc::new(CalcitTypeAnnotation::Enum(
      e.clone(),
      Arc::new(args.iter().map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns)).collect()),
    )),
    CalcitTypeAnnotation::Fn(sig) => {
      let mut cloned = sig.as_ref().clone();
      cloned.cases = Arc::new(
        sig
          .cases
          .iter()
          .filter_map(|c| qualify_schema_type_refs_in_ns(&Arc::new(CalcitTypeAnnotation::Fn(c.clone())), declaring_ns).resolve_to_fn())
          .collect(),
      );
      cloned.arg_types = sig
        .arg_types
        .iter()
        .map(|a| qualify_schema_type_refs_in_ns(a, declaring_ns))
        .collect();
      cloned.rest_type = sig.rest_type.as_ref().map(|r| qualify_schema_type_refs_in_ns(r, declaring_ns));
      cloned.return_type = qualify_schema_type_refs_in_ns(&sig.return_type, declaring_ns);
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
    }
    _ => ty.clone(),
  }
}

/// A deterministic, whole-program Typed Core IR snapshot.
#[derive(Clone, Debug, Default)]
pub struct TypedProgram {
  pub modules: BTreeMap<Arc<str>, TypedModule>,
  /// Static schemas of external definitions referenced from `modules` when only a
  /// subset of namespaces (e.g. `analyze typed-ir --ns <ns>`) was lowered into `modules`.
  pub external_schemas: BTreeMap<(Arc<str>, Arc<str>), Arc<CalcitTypeAnnotation>>,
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
  WasmExport {
    interface: Option<String>,
    symbol: String,
  },
  WasmImport {
    module: String,
    symbol: String,
  },
  JsFfi {
    source: JsFfiSource,
    modules: Vec<(String, String)>,
    target: Option<SnapshotTarget>,
  },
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
  pub is_async: bool,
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

/// Kind of imported JavaScript module binding in a `:js-ffi` namespace `:import` rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypedJsImportedBinding {
  Default,
  Namespace,
  Named(Arc<str>),
}

/// Explicit JavaScript host interop operations isolated at a `:js-ffi` boundary
/// (Matthews-Findler foreign lump boundary).
#[derive(Clone, Debug)]
pub enum TypedJsHostOp {
  /// Raw JS global reference (`js/Math.max`, `js/JSON.stringify`, `js/globalThis`).
  Global { name: Arc<str> },
  /// Direct invocation of a raw JS global (`(js/Math.max 1 2)`).
  GlobalCall { name: Arc<str>, args: Vec<TypedExpr> },
  /// JavaScript `typeof` operator (`(js/typeof x)` -> `String`).
  Typeof(Box<TypedExpr>),
  /// External JS module import reference from `ns :import`.
  ModuleImport {
    specifier: Arc<str>,
    binding: TypedJsImportedBinding,
    alias: Arc<str>,
  },
  /// Constructor invocation (`(new js/RegExp ...)`).
  New { ctor: Box<TypedExpr>, args: Vec<TypedExpr> },
  /// Plain JS object construction (`(&js-object :k v ...)`).
  ObjectLiteral(Vec<(TypedExpr, TypedExpr)>),
  /// Plain JS array construction (`(js-array a b ...)`).
  ArrayLiteral(Vec<TypedExpr>),
  /// JS property read (`.-prop`, `.?-prop`, `defexternal` `.:prop` / `js-get`).
  PropGet {
    target: Box<TypedExpr>,
    prop: Arc<str>,
    optional: bool,
  },
  /// Dynamic key JS property read (`js-get` / `aget`).
  IndexGet {
    target: Box<TypedExpr>,
    key: Box<TypedExpr>,
    nullish_coalesce: bool,
  },
  /// JS property write (`defexternal` `js-set`).
  PropSet {
    target: Box<TypedExpr>,
    prop: Arc<str>,
    value: Box<TypedExpr>,
  },
  /// Dynamic key JS property write (`js-set` / `aset`).
  IndexSet {
    target: Box<TypedExpr>,
    key: Box<TypedExpr>,
    value: Box<TypedExpr>,
  },
  /// JS method invocation (`.!method`, `.?!method`, `defexternal` `.method`).
  MethodCall {
    receiver: Box<TypedExpr>,
    method: Arc<str>,
    args: Vec<TypedExpr>,
    spread_indices: Vec<usize>,
    optional: bool,
  },
  /// Checked external-object structural boundary cast (`js-cast value Trait`).
  JsCast {
    value: Box<TypedExpr>,
    trait_def: Arc<CalcitTrait>,
    trait_label: Arc<str>,
    required_fields: Vec<Arc<str>>,
    required_methods: Vec<Arc<str>>,
  },
  /// Non-throwing external-object structural narrower (`try-js-cast value Trait` -> `Option<Trait>`).
  TryJsCast {
    value: Box<TypedExpr>,
    trait_def: Arc<CalcitTrait>,
    trait_label: Arc<str>,
    required_fields: Vec<Arc<str>>,
    required_methods: Vec<Arc<str>>,
  },
  /// Checked JS function callable cast (`js-cast value (Fn ...)` or `try-js-cast value (Fn ...)`).
  JsCastFn {
    value: Box<TypedExpr>,
    fn_sig: Arc<crate::calcit::CalcitFnTypeAnnotation>,
    sig_label: Arc<str>,
    is_try: bool,
  },
  /// Checked JS FFI host-exception capture (`try-js body` -> `Result<T, String>`).
  TryJs { body: Box<TypedExpr>, is_async: bool },
  /// Checked JS string primitive assertion (`&js-str:check` -> `String`).
  JsStrCheck(Box<TypedExpr>),
  /// Trusted static re-annotation (`unsafe-coerce value Type`) that emits `value` unchanged.
  /// The node carries the asserted type while the operand keeps its synthesized type.
  UnsafeCoerce(Box<TypedExpr>),
  /// Checked `JsString` nominal view construction (`(js-string s)` -> `JsString`).
  JsStringNew(Box<TypedExpr>),
  /// `JsString` / `&js-str:to-upper-case`.
  JsStrToUpperCase { value: Box<TypedExpr>, unwrap_js_string: bool },
  /// `JsString` / `&js-str:to-lower-case`.
  JsStrToLowerCase { value: Box<TypedExpr>, unwrap_js_string: bool },
  /// `JsString` / `&js-str:replace` (single-match JS string replace).
  JsStrReplace {
    value: Box<TypedExpr>,
    pattern: Box<TypedExpr>,
    replacement: Box<TypedExpr>,
    unwrap_js_string: bool,
  },
  /// `JsString` / `&js-str:replace-regex`.
  JsStrReplaceRegex {
    value: Box<TypedExpr>,
    regex: Box<TypedExpr>,
    callback: Box<TypedExpr>,
    unwrap_js_string: bool,
  },
  /// `JsString` / `&js-str:char-code-at` returning nominal `Option<Number>`.
  JsStrCharCodeAt {
    value: Box<TypedExpr>,
    index: Box<TypedExpr>,
    unwrap_js_string: bool,
  },
  /// Checked JS callable boundary (`js-callable` / `&js-callable:check`).
  JsCallableCheck(Box<TypedExpr>),
  /// JS `instanceof` check (`(instance? Ctor v)`).
  InstanceOf { ctor: Box<TypedExpr>, value: Box<TypedExpr> },
  /// JS nullish predicate (`js-nullish?` / `js-present?`).
  NullishCheck { value: Box<TypedExpr>, negate: bool },
  /// JS nullish to `Option<T>` bridge (`js-nullish->option`).
  NullishToOption(Box<TypedExpr>),
  /// JS `await` expression (`js-await`).
  Await(Box<TypedExpr>),
  /// JS `for await` helper (`js-for-await iterable callback`).
  ForAwait {
    iterable: Box<TypedExpr>,
    callback: Box<TypedExpr>,
  },
  /// JS `delete` property (`js-delete target key`).
  Delete { target: Box<TypedExpr>, key: Box<TypedExpr> },
  /// JS `typeof target !== "undefined"` check (`exists?`).
  Exists(Box<TypedExpr>),
  /// JS assignment (`set! target value`).
  SetVar { target: Box<TypedExpr>, value: Box<TypedExpr> },
  /// Verbatim JS expression (`&raw-code "..."`).
  RawCode(Arc<str>),
  /// JS `setTimeout` wrapper (`timeout-call ms callback`).
  TimeoutCall { ms: Box<TypedExpr>, callback: Box<TypedExpr> },
  /// Calcit value to plain JS host data conversion (`to-js-data`).
  ToJsData {
    value: Box<TypedExpr>,
    options: Option<Box<TypedExpr>>,
  },
  /// Plain JS host data to Calcit value conversion (`to-calcit-data`).
  ToCalcitData {
    value: Box<TypedExpr>,
    no_keyword: Option<Box<TypedExpr>>,
  },
  /// Calcit value to JS Cirru EDN tree conversion (`to-cirru-edn`).
  ToCirruEdn(Box<TypedExpr>),
  /// JS Cirru EDN tree to Calcit value conversion (`extract-cirru-edn`).
  ExtractCirruEdn {
    value: Box<TypedExpr>,
    options: Option<Box<TypedExpr>>,
  },
}

impl TypedJsHostOp {
  /// Visit all direct child [`TypedExpr`] operands of this JS host boundary operation.
  pub fn for_each_child<'a>(&'a self, mut f: impl FnMut(&'a TypedExpr)) {
    match self {
      Self::Global { .. } | Self::ModuleImport { .. } | Self::RawCode(_) => {}
      Self::GlobalCall { args, .. } | Self::ArrayLiteral(args) => {
        for arg in args {
          f(arg);
        }
      }
      Self::Typeof(inner)
      | Self::JsStrCheck(inner)
      | Self::UnsafeCoerce(inner)
      | Self::JsStringNew(inner)
      | Self::JsStrToUpperCase { value: inner, .. }
      | Self::JsStrToLowerCase { value: inner, .. }
      | Self::JsCallableCheck(inner)
      | Self::NullishCheck { value: inner, .. }
      | Self::NullishToOption(inner)
      | Self::Await(inner)
      | Self::Exists(inner)
      | Self::JsCast { value: inner, .. }
      | Self::TryJsCast { value: inner, .. }
      | Self::JsCastFn { value: inner, .. }
      | Self::TryJs { body: inner, .. }
      | Self::ToCirruEdn(inner)
      | Self::PropGet { target: inner, .. } => f(inner),
      Self::New { ctor, args } => {
        f(ctor);
        for arg in args {
          f(arg);
        }
      }
      Self::ObjectLiteral(pairs) => {
        for (k, v) in pairs {
          f(k);
          f(v);
        }
      }
      Self::IndexGet { target, key, .. } | Self::Delete { target, key } => {
        f(target);
        f(key);
      }
      Self::PropSet { target, value, .. } | Self::SetVar { target, value } => {
        f(target);
        f(value);
      }
      Self::ForAwait { iterable, callback } => {
        f(iterable);
        f(callback);
      }
      Self::TimeoutCall { ms, callback } => {
        f(ms);
        f(callback);
      }
      Self::ToJsData { value, options } | Self::ExtractCirruEdn { value, options } => {
        f(value);
        if let Some(opt) = options {
          f(opt);
        }
      }
      Self::ToCalcitData { value, no_keyword } => {
        f(value);
        if let Some(nk) = no_keyword {
          f(nk);
        }
      }
      Self::IndexSet { target, key, value } => {
        f(target);
        f(key);
        f(value);
      }
      Self::MethodCall { receiver, args, .. } => {
        f(receiver);
        for arg in args {
          f(arg);
        }
      }
      Self::JsStrReplace {
        value,
        pattern,
        replacement,
        ..
      } => {
        f(value);
        f(pattern);
        f(replacement);
      }
      Self::JsStrReplaceRegex {
        value, regex, callback, ..
      } => {
        f(value);
        f(regex);
        f(callback);
      }
      Self::JsStrCharCodeAt { value, index, .. } => {
        f(value);
        f(index);
      }
      Self::InstanceOf { ctor, value } => {
        f(ctor);
        f(value);
      }
    }
  }

  /// Mutably visit all direct child [`TypedExpr`] operands of this JS host boundary operation.
  pub fn for_each_child_mut(&mut self, mut f: impl FnMut(&mut TypedExpr)) {
    match self {
      Self::Global { .. } | Self::ModuleImport { .. } | Self::RawCode(_) => {}
      Self::GlobalCall { args, .. } | Self::ArrayLiteral(args) => {
        for arg in args {
          f(arg);
        }
      }
      Self::Typeof(inner)
      | Self::JsStrCheck(inner)
      | Self::UnsafeCoerce(inner)
      | Self::JsStringNew(inner)
      | Self::JsStrToUpperCase { value: inner, .. }
      | Self::JsStrToLowerCase { value: inner, .. }
      | Self::JsCallableCheck(inner)
      | Self::NullishCheck { value: inner, .. }
      | Self::NullishToOption(inner)
      | Self::Await(inner)
      | Self::Exists(inner)
      | Self::JsCast { value: inner, .. }
      | Self::TryJsCast { value: inner, .. }
      | Self::JsCastFn { value: inner, .. }
      | Self::TryJs { body: inner, .. }
      | Self::ToCirruEdn(inner)
      | Self::PropGet { target: inner, .. } => f(inner),
      Self::New { ctor, args } => {
        f(ctor);
        for arg in args {
          f(arg);
        }
      }
      Self::ObjectLiteral(pairs) => {
        for (k, v) in pairs {
          f(k);
          f(v);
        }
      }
      Self::IndexGet { target, key, .. } | Self::Delete { target, key } => {
        f(target);
        f(key);
      }
      Self::PropSet { target, value, .. } | Self::SetVar { target, value } => {
        f(target);
        f(value);
      }
      Self::ForAwait { iterable, callback } => {
        f(iterable);
        f(callback);
      }
      Self::TimeoutCall { ms, callback } => {
        f(ms);
        f(callback);
      }
      Self::ToJsData { value, options } | Self::ExtractCirruEdn { value, options } => {
        f(value);
        if let Some(opt) = options {
          f(opt);
        }
      }
      Self::ToCalcitData { value, no_keyword } => {
        f(value);
        if let Some(nk) = no_keyword {
          f(nk);
        }
      }
      Self::IndexSet { target, key, value } => {
        f(target);
        f(key);
        f(value);
      }
      Self::MethodCall { receiver, args, .. } => {
        f(receiver);
        for arg in args {
          f(arg);
        }
      }
      Self::JsStrReplace {
        value,
        pattern,
        replacement,
        ..
      } => {
        f(value);
        f(pattern);
        f(replacement);
      }
      Self::JsStrReplaceRegex {
        value, regex, callback, ..
      } => {
        f(value);
        f(regex);
        f(callback);
      }
      Self::JsStrCharCodeAt { value, index, .. } => {
        f(value);
        f(index);
      }
      Self::InstanceOf { ctor, value } => {
        f(ctor);
        f(value);
      }
    }
  }
}

/// An explicitly typed expression node.
#[derive(Clone, Debug)]
pub struct TypedExpr {
  pub ty: Arc<CalcitTypeAnnotation>,
  pub kind: TypedExprKind,
  pub location: Option<Arc<crate::calcit::NodeLocation>>,
}

impl TypedExpr {
  pub fn new(ty: Arc<CalcitTypeAnnotation>, kind: TypedExprKind) -> Self {
    Self { ty, kind, location: None }
  }

  pub fn with_location(mut self, location: Option<Arc<crate::calcit::NodeLocation>>) -> Self {
    if self.location.is_none() {
      self.location = location;
    }
    self
  }
}

/// Format an optional node coordinate as `" @<coord>"`, `" ~@<coord>"` (when inherited from an
/// enclosing expression), or `""`.
pub fn format_location_suffix_with_origin(loc: Option<&crate::calcit::NodeLocation>, inherited: bool) -> String {
  match loc {
    Some(loc) => {
      let coord = loc.coord_string();
      if coord.is_empty() {
        String::new()
      } else if inherited {
        format!(" ~@{coord}")
      } else {
        format!(" @{coord}")
      }
    }
    None => String::new(),
  }
}

/// Format an optional node coordinate as `" @<coord>"` or `""`.
pub fn format_location_suffix(loc: Option<&crate::calcit::NodeLocation>) -> String {
  format_location_suffix_with_origin(loc, false)
}

fn extract_expr_location(expr: &Calcit) -> Option<Arc<crate::calcit::NodeLocation>> {
  match expr {
    Calcit::Symbol { .. } | Calcit::Local(_) => expr.get_location().map(Arc::new),
    Calcit::List(items) => {
      let head = items.first()?;
      if matches!(head, Calcit::Method(..))
        && let Some(loc) = items.get(1).and_then(extract_expr_location)
      {
        let mut coord = (*loc.coord).clone();
        coord.pop();
        return Some(Arc::new(crate::calcit::NodeLocation::new(
          loc.ns.clone(),
          loc.def.clone(),
          Arc::from(coord),
        )));
      }
      if let Some(loc) = head.get_location() {
        if items.len() == 2
          && matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "deref")
          && items.get(1).and_then(Calcit::get_location).is_some_and(|operand| operand == loc)
        {
          return Some(Arc::new(loc));
        }
        let mut coord = (*loc.coord).clone();
        coord.pop();
        return Some(Arc::new(crate::calcit::NodeLocation::new(loc.ns, loc.def, Arc::from(coord))));
      }
      for (idx, item) in items.iter().enumerate() {
        if let Some(child_loc) = extract_expr_location(item)
          && !child_loc.coord.is_empty()
          && child_loc.coord.last() == Some(&(idx as u16))
        {
          let mut coord = (*child_loc.coord).clone();
          coord.pop();
          return Some(Arc::new(crate::calcit::NodeLocation::new(
            child_loc.ns.clone(),
            child_loc.def.clone(),
            Arc::from(coord),
          )));
        }
      }
      None
    }
    _ => None,
  }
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
  /// Fixed-arity typed tuple literal (`[] e1 e2 ...` with `Tuple` slot types).
  TupleLiteral {
    elements: Vec<TypedExpr>,
  },
  /// Constant-index slot projection on a fixed-arity `Tuple`.
  TupleNth {
    tuple: Box<TypedExpr>,
    index: usize,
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
  /// Isolated JavaScript host interop boundary expression (`:js-ffi` only).
  JsHostBoundary(TypedJsHostOp),
  /// Unlowered legacy/dynamic form retained explicitly so static-core audits
  /// can report and drive opaque coverage down to zero.
  Opaque(Calcit),
}

/// Audit summary produced by [`audit_static_core_ir`] and [`audit_typed_js_target_ir`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TypedIrAudit {
  pub definitions: usize,
  pub expressions: usize,
  pub dynamic_expressions: Vec<String>,
  pub opaque_expressions: Vec<String>,
  pub js_host_boundary_expressions: Vec<String>,
}

impl TypedIrAudit {
  pub fn is_clean_static_core(&self) -> bool {
    self.dynamic_expressions.is_empty() && self.opaque_expressions.is_empty() && self.js_host_boundary_expressions.is_empty()
  }
}

fn is_defmacro_calcit(code: &Calcit) -> bool {
  match code {
    Calcit::Macro { .. } | Calcit::Syntax(CalcitSyntax::Defmacro, _) => true,
    Calcit::Thunk(thunk) => is_defmacro_calcit(thunk.get_code()),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => true,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro" => true,
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "defmacro" => true,
      Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" => items.get(1).is_some_and(is_defmacro_calcit),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def" => items.get(2).is_some_and(is_defmacro_calcit),
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == CORE_NS && def.as_ref() == "def" => {
        items.get(2).is_some_and(is_defmacro_calcit)
      }
      _ => false,
    },
    _ => false,
  }
}

fn is_compile_time_only_def(ns: &str, def_name: &str, entry: &program::CompiledDef) -> bool {
  matches!(entry.kind, program::CompiledDefKind::Macro | program::CompiledDefKind::Syntax)
    || is_defmacro_calcit(&entry.preprocessed_code)
    || entry.source_code.as_ref().is_some_and(is_defmacro_calcit)
    || entry
      .source_code
      .as_ref()
      .and_then(crate::calcit::type_annotation::type_alias_from_code)
      .is_some()
    || crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code).is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{def_name}"))
    || program::lookup_def_code(ns, def_name)
      .is_some_and(|code| is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some())
}

fn core_io_print_schema() -> Arc<CalcitTypeAnnotation> {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let mut features = HashSet::new();
  features.insert(EdnTag::new("io"));
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: Some(t_var),
    features: Arc::new(features),
  })))
}

fn encode_type_alias_for_external_schemas(
  ns: &str,
  alias: &crate::calcit::type_annotation::TypeAliasDecl,
) -> Arc<CalcitTypeAnnotation> {
  let var_args: Vec<Arc<CalcitTypeAnnotation>> = alias
    .generics
    .iter()
    .map(|g| Arc::new(CalcitTypeAnnotation::TypeVar(g.clone())))
    .collect();
  let expanded_body = alias.expand(ns, &var_args);
  let qualified_body = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&expanded_body), ns);
  let normalized_generics: Vec<Arc<str>> = alias
    .generics
    .iter()
    .map(|g| Arc::from(crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'')))
    .collect();
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(normalized_generics),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: qualified_body,
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })))
}

fn qualify_struct_def_in_ns(raw: &CalcitStructDef, ns: &str, def_name: &str) -> Arc<CalcitStructDef> {
  let mut cloned = if raw.definition_ref.is_some() {
    raw.clone()
  } else {
    raw.clone().with_definition_ref(ns, def_name)
  };
  cloned.field_types = Arc::new(
    cloned
      .field_types
      .iter()
      .map(|ft| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(ft), ns))
      .collect(),
  );
  Arc::new(cloned)
}

fn qualify_enum_def_in_ns(raw: &CalcitEnumDef, ns: &str, def_name: &str) -> Arc<CalcitEnumDef> {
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
        .map(|pt| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(pt), ns).to_calcit())
        .collect();
      values.push(Calcit::from(payloads));
    }
  }
  let mut struct_ref = CalcitStructDef::from_fields(raw.name().clone(), fields);
  struct_ref.definition_ref = raw
    .definition_ref()
    .cloned()
    .or_else(|| Some(Arc::from(format!("{ns}/{def_name}"))));
  struct_ref.generics = Arc::new(raw.generics().to_vec());
  struct_ref.where_bounds = Arc::new(raw.where_bounds().to_vec());
  let struct_val = CalcitStructValue::from_values(Arc::new(struct_ref), values);
  match CalcitEnumDef::from_struct(struct_val) {
    Ok(mut built) => {
      built.set_impls(raw.impls().to_vec());
      Arc::new(built)
    }
    Err(_) => Arc::new(raw.clone().with_definition_ref(ns, def_name)),
  }
}

fn qualify_trait_def_in_ns(raw: &CalcitTrait, ns: &str, def_name: &str) -> Arc<CalcitTrait> {
  let mut cloned = if raw.definition_ref.is_some() {
    raw.clone()
  } else {
    raw.clone().with_definition_ref(ns, def_name)
  };
  cloned.method_types = Arc::new(
    cloned
      .method_types
      .iter()
      .map(|mt| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(mt), ns))
      .collect(),
  );
  Arc::new(cloned)
}

fn collect_type_slots_in_type(ty: &CalcitTypeAnnotation, out: &mut BTreeSet<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeSlot(slot) => {
      out.insert(slot.clone());
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => collect_type_slots_in_type(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_type_slots_in_type(k, out);
      collect_type_slots_in_type(v, out);
    }
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => {
      for item in items.iter() {
        collect_type_slots_in_type(item, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for arg in &sig.arg_types {
        collect_type_slots_in_type(arg, out);
      }
      if let Some(rest) = &sig.rest_type {
        collect_type_slots_in_type(rest, out);
      }
      collect_type_slots_in_type(&sig.return_type, out);
      for case in sig.cases.iter() {
        for arg in &case.arg_types {
          collect_type_slots_in_type(arg, out);
        }
        if let Some(rest) = &case.rest_type {
          collect_type_slots_in_type(rest, out);
        }
        collect_type_slots_in_type(&case.return_type, out);
      }
    }
    _ => {}
  }
}

fn collect_type_slots_in_expr(expr: &TypedExpr, out: &mut BTreeSet<Arc<str>>) {
  collect_type_slots_in_type(&expr.ty, out);
  match &expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      collect_type_slots_in_type(&binding.ty, out);
      collect_type_slots_in_expr(init, out);
      for b in body {
        collect_type_slots_in_expr(b, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_type_slots_in_expr(cond, out);
      collect_type_slots_in_expr(then_branch, out);
      collect_type_slots_in_expr(else_branch, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_type_slots_in_expr(x, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_type_slots_in_expr(callee, out);
      for a in args {
        collect_type_slots_in_expr(a, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_type_slots_in_expr(receiver, out);
      for a in args {
        collect_type_slots_in_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_type_slots_in_expr(trait_ref, out);
      collect_type_slots_in_expr(receiver, out);
      for a in args {
        collect_type_slots_in_expr(a, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_type_slots_in_expr(v, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. } => collect_type_slots_in_expr(target, out),
    TypedExprKind::AnyDowncast { boxed, target_ty, .. } => {
      collect_type_slots_in_type(target_ty, out);
      collect_type_slots_in_expr(boxed, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_type_slots_in_expr(target, out);
      for u in updates {
        collect_type_slots_in_expr(&u.value, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_type_slots_in_expr(p, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_type_slots_in_expr(scrutinee, out);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            collect_type_slots_in_type(&b.ty, out);
          }
        }
        collect_type_slots_in_expr(&arm.body, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_type_slots_in_expr(k, out);
        collect_type_slots_in_expr(v, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for p in &f.params {
        collect_type_slots_in_type(&p.ty, out);
      }
      if let Some(rp) = &f.rest_param {
        collect_type_slots_in_type(&rp.ty, out);
      }
      collect_type_slots_in_type(&f.return_ty, out);
      for item in &f.body {
        collect_type_slots_in_expr(item, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_type_slots_in_expr(target, out);
      collect_type_slots_in_expr(value, out);
    }
    TypedExprKind::JsHostBoundary(op) => op.for_each_child(|c| collect_type_slots_in_expr(c, out)),
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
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
        if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
          let mut synthetic_defs = BTreeMap::new();
          for (def_name, entry) in file_info.defs.iter() {
            if is_compile_time_only_def(ns, def_name, entry) {
              continue;
            }
            if def_name.contains(":impl-") || def_name.starts_with("&calcit:test:") || def_name.as_ref() == "&calcit:check-examples" {
              let lowered = lower_definition(ns, def_name, entry, compiled)?;
              synthetic_defs.insert(def_name.clone(), lowered);
            }
          }
          if !synthetic_defs.is_empty() {
            modules.insert(
              ns.clone(),
              TypedModule {
                namespace: ns.clone(),
                defs: synthetic_defs,
              },
            );
          }
        }
        continue;
      }
    } else if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      let bundled_defs = crate::core_snapshot().ok().and_then(|s| s.files.get(ns.as_ref())).map(|f| &f.defs);
      let mut synthetic_defs = BTreeMap::new();
      for (def_name, entry) in file_info.defs.iter() {
        if is_compile_time_only_def(ns, def_name, entry) {
          continue;
        }
        let is_non_bundled = bundled_defs.is_none_or(|b| !b.contains_key(def_name.as_ref()));
        if def_name.starts_with("&calcit:test:") || def_name.as_ref() == "&calcit:check-examples" || is_non_bundled {
          let lowered = lower_definition(ns, def_name, entry, compiled)?;
          synthetic_defs.insert(def_name.clone(), lowered);
        }
      }
      if !synthetic_defs.is_empty() {
        modules.insert(
          ns.clone(),
          TypedModule {
            namespace: ns.clone(),
            defs: synthetic_defs,
          },
        );
      }
      continue;
    }
    let mut defs = BTreeMap::new();
    for (def_name, entry) in file_info.defs.iter() {
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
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

  let mut external_schemas = BTreeMap::new();
  let print_schema = core_io_print_schema();
  for builtin_io in ["println", "eprintln", "echo"] {
    external_schemas.insert((Arc::from(CORE_NS), Arc::from(builtin_io)), print_schema.clone());
  }

  // Record compile-time type aliases (`deftype`), closed unions (`defunion`), and
  // external definition schemas from `compiled` and `PROGRAM_CODE_DATA` so `CoreLint`
  // remains 100% self-contained without consulting frontend caches.
  let deftype_marker: Arc<str> = Arc::from("#deftype");
  let union_marker: Arc<str> = Arc::from("#union-members");
  let slot_marker: Arc<str> = Arc::from("#type-slot");

  for (ns, file_info) in compiled.iter() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) || ns.as_ref() == CALCIT_INTERNAL_NS {
      continue;
    }
    for (def_name, entry) in file_info.defs.iter() {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if let Some(alias) = entry
        .source_code
        .as_ref()
        .and_then(crate::calcit::type_annotation::type_alias_from_code)
        .or_else(|| crate::calcit::type_annotation::type_alias_from_code(&entry.preprocessed_code))
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(ns, &alias),
        );
      }
      if let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&entry.preprocessed_code)
        .or_else(|| {
          entry
            .source_code
            .as_ref()
            .and_then(crate::calcit::type_annotation::resolve_type_def_from_code)
        })
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_compile_time_only_def(ns, def_name, entry) {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref())) {
        continue;
      }
      let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(ns, def_name, compiled));
      if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name.clone()), ty);
      }
    }
  }

  type ProgramDefEntrySnapshot = (Arc<str>, Calcit, Arc<CalcitTypeAnnotation>);
  let program_entries_snapshot: Vec<(Arc<str>, Vec<ProgramDefEntrySnapshot>)> = {
    if let Ok(prgm) = program::PROGRAM_CODE_DATA.read() {
      prgm
        .iter()
        .filter(|(ns, _)| !crate::calcit::is_bundled_core_ns(ns.as_ref()) && ns.as_ref() != CALCIT_INTERNAL_NS)
        .map(|(ns, file)| {
          let defs = file
            .defs
            .iter()
            .map(|(def_name, entry)| (def_name.clone(), entry.code.clone(), entry.schema.clone()))
            .collect();
          (ns.clone(), defs)
        })
        .collect()
    } else {
      Vec::new()
    }
  };

  for (ns, defs) in program_entries_snapshot {
    for (def_name, code, raw_schema) in defs {
      let full_key: Arc<str> = Arc::from(format!("{ns}/{def_name}"));
      if !external_schemas.contains_key(&(deftype_marker.clone(), full_key.clone()))
        && let Some(alias) = crate::calcit::type_annotation::type_alias_from_code(&code)
      {
        external_schemas.insert(
          (deftype_marker.clone(), full_key.clone()),
          encode_type_alias_for_external_schemas(&ns, &alias),
        );
      }
      if !external_schemas.contains_key(&(union_marker.clone(), full_key.clone()))
        && let Some(Calcit::UnionDef(union_def)) = crate::calcit::type_annotation::resolve_type_def_from_code(&code)
      {
        let qualified_members: Vec<Arc<CalcitTypeAnnotation>> = union_def
          .members()
          .into_iter()
          .map(|m| qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&m), &ns))
          .collect();
        external_schemas.insert(
          (union_marker.clone(), full_key),
          Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(qualified_members))),
        );
      }
      if is_defmacro_calcit(&code) || crate::calcit::type_annotation::type_alias_from_code(&code).is_some() {
        continue;
      }
      if modules.get(ns.as_ref()).is_some_and(|m| m.defs.contains_key(def_name.as_ref()))
        || external_schemas.contains_key(&(ns.clone(), def_name.clone()))
      {
        continue;
      }
      let resolved_ty = if let Some(resolved_def) = crate::calcit::type_annotation::resolve_type_def_from_code(&code) {
        match resolved_def {
          Calcit::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(&s, &ns, &def_name))),
          Calcit::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(&e, &ns, &def_name))),
          Calcit::UnionDef(u) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(
            u.as_ref().clone().with_definition_ref(&ns, &def_name),
          ))))),
          _ => normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns)),
        }
      } else if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(&ns, &def_name) {
        Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(&trait_def, &ns, &def_name)))
      } else {
        let looked_up = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ns, &def_name, compiled));
        if !matches!(looked_up.as_ref(), CalcitTypeAnnotation::Dynamic) {
          looked_up
        } else {
          normalize_lexical_type_vars(&qualify_schema_type_refs_in_ns(&raw_schema, &ns))
        }
      };
      if !matches!(resolved_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((ns.clone(), def_name), resolved_ty);
      }
    }
  }

  let mut referenced_externals = BTreeSet::new();
  let mut referenced_slots: BTreeSet<Arc<str>> = crate::calcit::entry_type_slots().into_keys().collect();
  for module in modules.values() {
    for def in module.defs.values() {
      collect_type_slots_in_type(&def.schema, &mut referenced_slots);
      match &def.kind {
        TypedDefKind::Function(f) => {
          for p in &f.params {
            collect_type_slots_in_type(&p.ty, &mut referenced_slots);
          }
          if let Some(rp) = &f.rest_param {
            collect_type_slots_in_type(&rp.ty, &mut referenced_slots);
          }
          collect_type_slots_in_type(&f.return_ty, &mut referenced_slots);
          for expr in &f.body {
            collect_external_targets_in_expr(expr, &modules, &mut referenced_externals);
            collect_type_slots_in_expr(expr, &mut referenced_slots);
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          collect_type_slots_in_type(value_ty, &mut referenced_slots);
          collect_external_targets_in_expr(init, &modules, &mut referenced_externals);
          collect_type_slots_in_expr(init, &mut referenced_slots);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, expr) in &imp.methods {
            collect_external_targets_in_expr(expr, &modules, &mut referenced_externals);
            collect_type_slots_in_expr(expr, &mut referenced_slots);
          }
        }
        TypedDefKind::Const(expr) => {
          collect_external_targets_in_expr(expr, &modules, &mut referenced_externals);
          collect_type_slots_in_expr(expr, &mut referenced_slots);
        }
        TypedDefKind::StructDef(s) => {
          for ft in s.field_types.iter() {
            collect_type_slots_in_type(ft, &mut referenced_slots);
          }
        }
        TypedDefKind::EnumDef(e) => {
          for v in e.variants() {
            for pt in v.payload_types() {
              collect_type_slots_in_type(pt, &mut referenced_slots);
            }
          }
        }
        TypedDefKind::TraitDef(t) => {
          for mt in t.method_types.iter() {
            collect_type_slots_in_type(mt, &mut referenced_slots);
          }
        }
      }
    }
  }
  for ext_ty in external_schemas.values() {
    collect_type_slots_in_type(ext_ty, &mut referenced_slots);
  }
  for (ext_ns, ext_def) in referenced_externals {
    if external_schemas.contains_key(&(ext_ns.clone(), ext_def.clone())) {
      continue;
    }
    let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(&ext_ns, &ext_def, compiled));
    if !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
      external_schemas.insert((ext_ns, ext_def), ty);
    }
  }
  for slot_name in referenced_slots {
    let clean_slot: Arc<str> = Arc::from(slot_name.trim_start_matches('*').trim_start_matches(':'));
    if let Some(resolved_slot) = crate::calcit::type_annotation::resolve_type_slot(&clean_slot) {
      let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&resolved_slot);
      let normalized = normalize_lexical_type_vars(&expanded);
      if !matches!(normalized.as_ref(), CalcitTypeAnnotation::Dynamic) {
        external_schemas.insert((slot_marker.clone(), clean_slot), normalized);
      }
    }
  }
  let mut program = TypedProgram { modules, external_schemas };
  pad_trailing_option_calls_in_program(&mut program, compiled);
  Ok(program)
}

type TrailingOptionParamMap = HashMap<(Arc<str>, Arc<str>), Vec<Arc<CalcitTypeAnnotation>>>;
type CoreTrailingOptionCache = HashMap<Arc<str>, Option<Vec<Arc<CalcitTypeAnnotation>>>>;

fn pad_trailing_option_calls_in_program(program: &mut TypedProgram, compiled: &program::CompiledProgram) {
  let option_enum = program::lookup_runtime_ready(CORE_NS, "Option").and_then(|v| match v {
    Calcit::EnumDef(e) => Some(e),
    _ => None,
  });

  // Collect fixed-arity function parameter types for every definition that has trailing `Option<T>` params.
  let mut fn_param_map: TrailingOptionParamMap = HashMap::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind
        && tf.rest_param.is_none()
      {
        let schema_args = def
          .schema
          .resolve_to_fn()
          .filter(|sig| sig.rest_type.is_none() && sig.arg_types.len() == tf.params.len())
          .map(|sig| sig.arg_types.clone());
        let param_types: Vec<Arc<CalcitTypeAnnotation>> = tf
          .params
          .iter()
          .enumerate()
          .map(|(i, p)| {
            if p.ty.is_option_type() {
              p.ty.clone()
            } else if let Some(s_ty) = schema_args.as_ref().and_then(|v| v.get(i))
              && s_ty.is_option_type()
            {
              s_ty.clone()
            } else {
              p.ty.clone()
            }
          })
          .collect();
        if crate::calcit::trailing_option_arg_count(&param_types, param_types.len()) > 0 {
          fn_param_map.insert((ns.clone(), def_name.clone()), param_types);
        }
      }
    }
  }
  for ((ns, def_name), schema) in &program.external_schemas {
    if fn_param_map.contains_key(&(ns.clone(), def_name.clone())) {
      continue;
    }
    if let Some(sig) = schema.resolve_to_fn()
      && sig.rest_type.is_none()
      && crate::calcit::trailing_option_arg_count(&sig.arg_types, sig.arg_types.len()) > 0
    {
      fn_param_map.insert((ns.clone(), def_name.clone()), sig.arg_types.clone());
    }
  }

  let mut core_schema_cache: CoreTrailingOptionCache = HashMap::new();
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          let recur_params = if tf.rest_param.is_none() {
            let schema_args = def
              .schema
              .resolve_to_fn()
              .filter(|sig| sig.rest_type.is_none() && sig.arg_types.len() == tf.params.len())
              .map(|sig| sig.arg_types.clone());
            let pts: Vec<Arc<CalcitTypeAnnotation>> = tf
              .params
              .iter()
              .enumerate()
              .map(|(i, p)| {
                if p.ty.is_option_type() {
                  p.ty.clone()
                } else if let Some(s_ty) = schema_args.as_ref().and_then(|v| v.get(i))
                  && s_ty.is_option_type()
                {
                  s_ty.clone()
                } else {
                  p.ty.clone()
                }
              })
              .collect();
            Some(pts)
          } else {
            None
          };
          for expr in &mut tf.body {
            pad_trailing_option_calls_in_expr(
              expr,
              recur_params.as_deref(),
              &fn_param_map,
              &mut core_schema_cache,
              compiled,
              option_enum.as_ref(),
            );
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          pad_trailing_option_calls_in_expr(init, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
        }
        TypedDefKind::Const(init) => {
          pad_trailing_option_calls_in_expr(init, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            pad_trailing_option_calls_in_expr(m_expr, None, &fn_param_map, &mut core_schema_cache, compiled, option_enum.as_ref());
          }
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }
}

fn pad_args_with_trailing_option_none(
  args: &mut Vec<TypedExpr>,
  param_types: &[Arc<CalcitTypeAnnotation>],
  option_enum: Option<&Arc<CalcitEnumDef>>,
) {
  let optional_count = crate::calcit::trailing_option_arg_count(param_types, param_types.len());
  let required_len = param_types.len().saturating_sub(optional_count);
  if optional_count == 0 || args.len() < required_len || args.len() >= param_types.len() {
    return;
  }
  let mut tv_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (p_ty, a) in param_types.iter().zip(args.iter()) {
    if p_ty.contains_type_var() {
      collect_type_var_bindings(p_ty.as_ref(), &a.ty, &mut tv_bindings);
    }
  }
  let variant = EdnTag::new("none");
  let variant_index = option_enum
    .and_then(|e| e.variants().iter().position(|v| v.tag == variant))
    .or(Some(1));
  for missing_ty in &param_types[args.len()..] {
    let resolved_ty = if missing_ty.contains_type_var() && !tv_bindings.is_empty() {
      missing_ty.substitute_type_vars(&tv_bindings)
    } else {
      missing_ty.clone()
    };
    args.push(TypedExpr {
      ty: resolved_ty,
      kind: TypedExprKind::EnumConstruct {
        enum_def: option_enum.cloned(),
        variant: variant.clone(),
        variant_index,
        payloads: vec![],
      },
      location: None,
    });
  }
}

fn pad_trailing_option_calls_in_expr(
  expr: &mut TypedExpr,
  recur_params: Option<&[Arc<CalcitTypeAnnotation>]>,
  fn_param_map: &TrailingOptionParamMap,
  core_schema_cache: &mut CoreTrailingOptionCache,
  compiled: &program::CompiledProgram,
  option_enum: Option<&Arc<CalcitEnumDef>>,
) {
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      pad_trailing_option_calls_in_expr(init, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for e in body {
        pad_trailing_option_calls_in_expr(e, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      pad_trailing_option_calls_in_expr(cond, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(then_branch, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(else_branch, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::Recur(args) => {
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(pts) = recur_params {
        pad_args_with_trailing_option_none(args, pts, option_enum);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(pts) = fn_param_map.get(&(callee_ns.clone(), callee_def.clone())) {
        pad_args_with_trailing_option_none(args, pts, option_enum);
      } else if callee_ns.as_ref() == CORE_NS {
        let cached = core_schema_cache.entry(callee_def.clone()).or_insert_with(|| {
          let ty = normalize_lexical_type_vars(&lookup_import_type_by_ns_def(callee_ns, callee_def, compiled));
          ty.resolve_to_fn()
            .filter(|sig| sig.rest_type.is_none() && crate::calcit::trailing_option_arg_count(&sig.arg_types, sig.arg_types.len()) > 0)
            .map(|sig| sig.arg_types.clone())
        });
        if let Some(pts) = cached.as_deref() {
          pad_args_with_trailing_option_none(args, pts, option_enum);
        }
      }
    }
    TypedExprKind::CallProc { args, .. } => {
      for a in args {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      pad_trailing_option_calls_in_expr(callee, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let TypedExprKind::Lambda(lfn) = &callee.kind {
        if lfn.rest_param.is_none() {
          let sig_args = callee
            .ty
            .resolve_to_fn()
            .filter(|sig| sig.rest_type.is_none() && sig.arg_types.len() == lfn.params.len())
            .map(|sig| sig.arg_types.clone());
          let pts: Vec<Arc<CalcitTypeAnnotation>> = lfn
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
              if p.ty.is_option_type() {
                p.ty.clone()
              } else if let Some(s_ty) = sig_args.as_ref().and_then(|v| v.get(i))
                && s_ty.is_option_type()
              {
                s_ty.clone()
              } else {
                p.ty.clone()
              }
            })
            .collect();
          pad_args_with_trailing_option_none(args, &pts, option_enum);
        }
      } else if let Some(sig) = callee.ty.resolve_to_fn()
        && sig.rest_type.is_none()
      {
        pad_args_with_trailing_option_none(args, &sig.arg_types, option_enum);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      pad_trailing_option_calls_in_expr(receiver, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      pad_trailing_option_calls_in_expr(trait_ref, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(receiver, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for a in args.iter_mut() {
        pad_trailing_option_calls_in_expr(a, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
      if let Some(td) = trait_def
        && let Some(pos) = td.methods.iter().position(|m| m == method)
        && let Some(m_ty) = td.method_types.get(pos)
        && let Some(sig) = m_ty.resolve_to_fn()
        && sig.rest_type.is_none()
        && sig.arg_types.len() > 1
      {
        pad_args_with_trailing_option_none(args, &sig.arg_types[1..], option_enum);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        pad_trailing_option_calls_in_expr(v, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for u in updates {
        pad_trailing_option_calls_in_expr(&mut u.value, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        pad_trailing_option_calls_in_expr(p, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      pad_trailing_option_calls_in_expr(scrutinee, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      for arm in arms {
        pad_trailing_option_calls_in_expr(&mut arm.body, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::Do(elements) => {
      for e in elements {
        pad_trailing_option_calls_in_expr(e, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => {
      pad_trailing_option_calls_in_expr(tuple, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        pad_trailing_option_calls_in_expr(k, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
        pad_trailing_option_calls_in_expr(v, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      pad_trailing_option_calls_in_expr(value, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => {
      pad_trailing_option_calls_in_expr(boxed, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::Lambda(lfn) => {
      let inner_recur = if lfn.rest_param.is_none() {
        let sig_args = expr
          .ty
          .resolve_to_fn()
          .filter(|sig| sig.rest_type.is_none() && sig.arg_types.len() == lfn.params.len())
          .map(|sig| sig.arg_types.clone());
        let pts: Vec<Arc<CalcitTypeAnnotation>> = lfn
          .params
          .iter()
          .enumerate()
          .map(|(i, p)| {
            if p.ty.is_option_type() {
              p.ty.clone()
            } else if let Some(s_ty) = sig_args.as_ref().and_then(|v| v.get(i))
              && s_ty.is_option_type()
            {
              s_ty.clone()
            } else {
              p.ty.clone()
            }
          })
          .collect();
        Some(pts)
      } else {
        None
      };
      for e in &mut lfn.body {
        pad_trailing_option_calls_in_expr(e, inner_recur.as_deref(), fn_param_map, core_schema_cache, compiled, option_enum);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      pad_trailing_option_calls_in_expr(target, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      pad_trailing_option_calls_in_expr(value, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(|child| {
        pad_trailing_option_calls_in_expr(child, recur_params, fn_param_map, core_schema_cache, compiled, option_enum);
      });
    }
  }
}

fn collect_external_targets_in_expr(
  expr: &TypedExpr,
  modules: &BTreeMap<Arc<str>, TypedModule>,
  out: &mut BTreeSet<(Arc<str>, Arc<str>)>,
) {
  let mut record = |ns: &Arc<str>, def: &Arc<str>| {
    if !modules.contains_key(ns.as_ref()) && !crate::calcit::is_bundled_core_ns(ns.as_ref()) && ns.as_ref() != CALCIT_INTERNAL_NS {
      out.insert((ns.clone(), def.clone()));
    }
  };
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => record(ns, def),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      record(callee_ns, callee_def);
      for a in args {
        collect_external_targets_in_expr(a, modules, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_external_targets_in_expr(init, modules, out);
      for b in body {
        collect_external_targets_in_expr(b, modules, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_external_targets_in_expr(cond, modules, out);
      collect_external_targets_in_expr(then_branch, modules, out);
      collect_external_targets_in_expr(else_branch, modules, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_external_targets_in_expr(x, modules, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_external_targets_in_expr(callee, modules, out);
      for a in args {
        collect_external_targets_in_expr(a, modules, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_external_targets_in_expr(receiver, modules, out);
      for a in args {
        collect_external_targets_in_expr(a, modules, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_external_targets_in_expr(trait_ref, modules, out);
      collect_external_targets_in_expr(receiver, modules, out);
      for a in args {
        collect_external_targets_in_expr(a, modules, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_external_targets_in_expr(v, modules, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_external_targets_in_expr(target, modules, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_external_targets_in_expr(target, modules, out);
      for u in updates {
        collect_external_targets_in_expr(&u.value, modules, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_external_targets_in_expr(p, modules, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_external_targets_in_expr(scrutinee, modules, out);
      for arm in arms {
        collect_external_targets_in_expr(&arm.body, modules, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_external_targets_in_expr(k, modules, out);
        collect_external_targets_in_expr(v, modules, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        collect_external_targets_in_expr(item, modules, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_external_targets_in_expr(target, modules, out);
      collect_external_targets_in_expr(value, modules, out);
    }
    TypedExprKind::JsHostBoundary(op) => op.for_each_child(|c| collect_external_targets_in_expr(c, modules, out)),
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

fn is_self_or_unresolved_impl_ty(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_) => true,
    CalcitTypeAnnotation::TypeRef(n, _) => n.trim_start_matches('\'').trim_start_matches(':') == "Self",
    _ => false,
  }
}

fn find_concrete_local_type_in_typed_expr(expr: &TypedExpr, target_sym: &str, target_idx: u16) -> Option<Arc<CalcitTypeAnnotation>> {
  match &expr.kind {
    TypedExprKind::Local { sym, idx }
      if sym.as_ref() == target_sym && *idx == target_idx && !is_self_or_unresolved_impl_ty(&expr.ty) =>
    {
      Some(expr.ty.clone())
    }
    TypedExprKind::Let { binding, init, body } => find_concrete_local_type_in_typed_expr(init, target_sym, target_idx).or_else(|| {
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        None
      } else {
        body
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => find_concrete_local_type_in_typed_expr(cond, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_typed_expr(then_branch, target_sym, target_idx))
      .or_else(|| find_concrete_local_type_in_typed_expr(else_branch, target_sym, target_idx)),
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. } => items
      .iter()
      .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => args
      .iter()
      .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx)),
    TypedExprKind::CallDynamic { callee, args } => {
      find_concrete_local_type_in_typed_expr(callee, target_sym, target_idx).or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      })
    }
    TypedExprKind::CallMethod { receiver, args, .. } => find_concrete_local_type_in_typed_expr(receiver, target_sym, target_idx)
      .or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => find_concrete_local_type_in_typed_expr(trait_ref, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_typed_expr(receiver, target_sym, target_idx))
      .or_else(|| {
        args
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => find_concrete_local_type_in_typed_expr(target, target_sym, target_idx),
    TypedExprKind::StructFieldUpdate { target, updates } => find_concrete_local_type_in_typed_expr(target, target_sym, target_idx)
      .or_else(|| {
        updates
          .iter()
          .find_map(|u| find_concrete_local_type_in_typed_expr(&u.value, target_sym, target_idx))
      }),
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter()
      .find_map(|(_, v)| find_concrete_local_type_in_typed_expr(v, target_sym, target_idx)),
    TypedExprKind::EnumConstruct { payloads, .. } => payloads
      .iter()
      .find_map(|p| find_concrete_local_type_in_typed_expr(p, target_sym, target_idx)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      find_concrete_local_type_in_typed_expr(scrutinee, target_sym, target_idx).or_else(|| {
        arms.iter().find_map(|a| {
          let shadowed = matches!(
            &a.pattern,
            TypedMatchPattern::Variant { bindings, .. }
              if bindings.iter().any(|b| b.sym.as_ref() == target_sym && b.idx == target_idx)
          );
          if shadowed {
            None
          } else {
            find_concrete_local_type_in_typed_expr(&a.body, target_sym, target_idx)
          }
        })
      })
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().find_map(|(k, v)| {
      find_concrete_local_type_in_typed_expr(k, target_sym, target_idx)
        .or_else(|| find_concrete_local_type_in_typed_expr(v, target_sym, target_idx))
    }),
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx)
        || f
          .rest_param
          .as_ref()
          .is_some_and(|rp| rp.sym.as_ref() == target_sym && rp.idx == target_idx);
      if shadowed {
        None
      } else {
        f.body
          .iter()
          .find_map(|e| find_concrete_local_type_in_typed_expr(e, target_sym, target_idx))
      }
    }
    TypedExprKind::ResetRef { target, value } => find_concrete_local_type_in_typed_expr(target, target_sym, target_idx)
      .or_else(|| find_concrete_local_type_in_typed_expr(value, target_sym, target_idx)),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = None;
      op.for_each_child(|c| {
        if hit.is_none() {
          hit = find_concrete_local_type_in_typed_expr(c, target_sym, target_idx);
        }
      });
      hit
    }
    _ => None,
  }
}

fn decode_hex_utf8(hex: &str) -> Option<String> {
  if !hex.len().is_multiple_of(2) {
    return None;
  }
  let mut bytes = Vec::with_capacity(hex.len() / 2);
  for pair in hex.as_bytes().as_chunks::<2>().0 {
    let hi = (pair[0] as char).to_digit(16)? as u8;
    let lo = (pair[1] as char).to_digit(16)? as u8;
    bytes.push((hi << 4) | lo);
  }
  String::from_utf8(bytes).ok()
}

fn resolve_synthetic_impl_receiver_from_name(
  ns: &Arc<str>,
  name: &str,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (_, hex_owner) = name.split_once(":impl-")?;
  let owner = decode_hex_utf8(hex_owner)?;
  let type_cand = owner.split(':').next()?;
  let ns_file = compiled.get(ns)?;
  if let Some(def_entry) = ns_file.defs.get(type_cand) {
    match &def_entry.preprocessed_code {
      Calcit::StructDef(s) if s.generics.is_empty() => return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone()))),
      Calcit::EnumDef(e) if e.generics().is_empty() => return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone()))),
      Calcit::List(xs)
        if matches!(
          xs.first(),
          Some(Calcit::Proc(
            CalcitProc::NativeStructNew
              | CalcitProc::NativeStructImplTraits
              | CalcitProc::NativeEnumNew
              | CalcitProc::NativeEnumImplTraits
          ))
        ) =>
      {
        return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{ns}/{type_cand}")),
          Arc::new(vec![]),
        )));
      }
      _ => {}
    }
  }
  None
}

fn specialize_synthetic_impl_fn(
  ns: &Arc<str>,
  name: &str,
  typed_fn: &mut TypedFn,
  schema: &mut Arc<CalcitTypeAnnotation>,
  compiled: &program::CompiledProgram,
) {
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  if !is_self_or_unresolved_impl_ty(&p0.ty) {
    return;
  }
  let p0_sym = p0.sym.clone();
  let p0_idx = p0.idx;
  let p0_ty = p0.ty.clone();
  let Some(concrete_self) = typed_fn
    .body
    .iter()
    .find_map(|e| find_concrete_local_type_in_typed_expr(e, &p0_sym, p0_idx))
    .or_else(|| resolve_synthetic_impl_receiver_from_name(ns, name, compiled))
  else {
    return;
  };
  let qualified_self = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&concrete_self), ns);
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), qualified_self.clone());
  sub.insert(Arc::from("'Self"), qualified_self.clone());
  let mut bound_recv_canon: Option<String> = None;
  if let CalcitTypeAnnotation::TypeVar(tv) = p0_ty.as_ref() {
    let canon = crate::calcit::type_annotation::source_type_variable(tv)
      .trim_start_matches('\'')
      .to_owned();
    sub.insert(tv.clone(), qualified_self.clone());
    sub.insert(Arc::from(canon.as_str()), qualified_self.clone());
    sub.insert(Arc::from(format!("'{canon}")), qualified_self.clone());
    bound_recv_canon = Some(canon);
  }
  let sub_type_refs_too = |ty: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    let after_vars = ty.substitute_type_vars(&sub);
    crate::calcit::type_refs::map_type_references(after_vars, &|ref_name, ref_args| {
      if ref_args.is_empty() && ref_name.trim_start_matches('\'').trim_start_matches(':') == "Self" {
        qualified_self.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
      }
    })
  };

  for p in &mut typed_fn.params {
    p.ty = sub_type_refs_too(&p.ty);
  }
  if let Some(rp) = &mut typed_fn.rest_param {
    rp.ty = sub_type_refs_too(&rp.ty);
  }
  typed_fn.return_ty = sub_type_refs_too(&typed_fn.return_ty);

  if let Some(sig) = schema.resolve_to_fn() {
    let mut next_sig = sig.as_ref().clone();
    if let Some(canon) = &bound_recv_canon {
      next_sig.generics = Arc::new(
        sig
          .generics
          .iter()
          .filter(|g| crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
      next_sig.where_bounds = Arc::new(
        sig
          .where_bounds
          .iter()
          .filter(|wb| crate::calcit::type_annotation::source_type_variable(&wb.name).trim_start_matches('\'') != canon.as_str())
          .cloned()
          .collect(),
      );
    }
    next_sig.arg_types = sig.arg_types.iter().map(sub_type_refs_too).collect();
    next_sig.rest_type = sig.rest_type.as_ref().map(sub_type_refs_too);
    next_sig.return_type = sub_type_refs_too(&sig.return_type);
    *schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(next_sig)));
  }
}

/// Lower a single compiled definition into [`TypedDef`].
pub fn lower_definition(
  ns: &Arc<str>,
  name: &Arc<str>,
  entry: &program::CompiledDef,
  compiled: &program::CompiledProgram,
) -> Result<TypedDef, String> {
  let _ns_guard = LoweringNsGuard::enter(ns);
  let mut schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&entry.schema), ns);
  let mut effects = extract_effects(&schema);
  let code = &entry.preprocessed_code;

  if entry
    .source_code
    .as_ref()
    .and_then(crate::calcit::type_annotation::type_alias_from_code)
    .is_some()
    || crate::calcit::type_annotation::is_type_alias_definition(&format!("{ns}/{name}"))
  {
    if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
      schema = Arc::new(CalcitTypeAnnotation::Tag);
    }
    return Ok(TypedDef {
      ns: ns.clone(),
      name: name.clone(),
      schema,
      effects,
      kind: TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
        location: None,
      }),
    });
  }

  let kind = match code {
    Calcit::StructDef(def) => {
      let mut qualified = def.as_ref().clone();
      if qualified.definition_ref.is_none() {
        qualified.definition_ref = Some(Arc::from(format!("{ns}/{name}")));
      }
      qualified.field_types = Arc::new(def.field_types.iter().map(|ft| qualify_schema_type_refs_in_ns(ft, ns)).collect());
      TypedDefKind::StructDef(Arc::new(qualified))
    }
    Calcit::EnumDef(def) => TypedDefKind::EnumDef(def.clone()),
    Calcit::UnionDef(def) => {
      if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
        schema = Arc::new(CalcitTypeAnnotation::Tag);
      }
      TypedDefKind::Const(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Tag),
        kind: TypedExprKind::Literal(TypedLiteral::Tag(def.name.clone())),
        location: None,
      })
    }
    Calcit::Trait(def) => TypedDefKind::TraitDef(def.clone()),
    Calcit::Impl(impl_def) => TypedDefKind::ImplDef(lower_runtime_impl_def(impl_def, compiled)),
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          && let Some(inferred_fn) = extract_embedded_hint_fn_schema(items).or_else(|| {
            crate::runner::preprocess::infer_static_type_from_expr(code).filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Fn(_)))
          })
        {
          schema = qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&inferred_fn), ns);
          effects = extract_effects(&schema);
        }
        let export_kind = classify_export_kind(ns, name, items)?;
        let mut typed_fn = lower_fn_form(items, &schema, export_kind, compiled);
        if name.contains(":impl-") {
          specialize_synthetic_impl_fn(ns, name, &mut typed_fn, &mut schema, compiled);
        }
        TypedDefKind::Function(typed_fn)
      }
      Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
        let mut scope = HashMap::new();
        let mut init = items
          .get(2)
          .map(|expr| lower_expr(expr, &mut scope, compiled))
          .unwrap_or_else(|| TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Unit),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            location: None,
          });
        let value_ty = match schema.as_ref() {
          CalcitTypeAnnotation::Ref(inner, _) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
            coerce_expr_to_expected_type(&mut init, inner);
            inner.clone()
          }
          _ => init.ty.clone(),
        };
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
          || matches!(schema.as_ref(), CalcitTypeAnnotation::Ref(inner, _) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic))
        {
          schema = Arc::new(CalcitTypeAnnotation::Ref(value_ty.clone(), Default::default()));
        }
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
      Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => {
        if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nil) {
          schema = Arc::new(CalcitTypeAnnotation::Tag);
        }
        TypedDefKind::Const(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag(name.clone()))),
          location: None,
        })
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
        let mut lowered_const = lower_expr(code, &mut scope, compiled);
        if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
          coerce_expr_to_expected_type(&mut lowered_const, &schema);
        } else if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          schema = lowered_const.ty.clone();
        }
        TypedDefKind::Const(lowered_const)
      }
    },
    _ => {
      let mut scope = HashMap::new();
      let mut lowered_const = lower_expr(code, &mut scope, compiled);
      if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
        coerce_expr_to_expected_type(&mut lowered_const, &schema);
      } else if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        schema = lowered_const.ty.clone();
      }
      TypedDefKind::Const(lowered_const)
    }
  };

  // JS external-object host traits (`:ffi {:backend :js :kind :external-object}`) belong to `:js-ffi`.
  if matches!(kind, TypedDefKind::TraitDef(_)) && program::lookup_def_ffi(ns, name).is_some_and(|ffi| ffi_marks_js_host_trait(&ffi)) {
    effects.js_ffi = true;
  }

  Ok(TypedDef {
    ns: ns.clone(),
    name: name.clone(),
    schema,
    effects,
    kind,
  })
}

fn ffi_marks_js_host_trait(ffi: &cirru_edn::Edn) -> bool {
  crate::snapshot::ffi_metadata_is_external_object(ffi)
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
    Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => {
      if let Some(ffi) = program::lookup_def_ffi(ns, name)
        && let Some(js_impl) = parse_js_source(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?
      {
        let target = parse_ffi_target(&ffi).map_err(|e| format!("{ns}/{name}: {e}"))?;
        return Ok(TypedExportKind::JsFfi {
          source: js_impl.source,
          modules: js_impl.modules,
          target,
        });
      }
      Ok(TypedExportKind::Normal)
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
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_struct() {
    return Some(Arc::new(if def.definition_ref.is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructNew))) {
    if let Some(Calcit::StructDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, None))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::StructDef(def)) = crate::builtins::structs::new_struct(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
  }
  None
}

fn data_def_args_need_runtime_eval(items: &CalcitList) -> bool {
  fn inner_needs_eval(expr: &Calcit) -> bool {
    match expr {
      Calcit::Local(_) => true,
      Calcit::List(xs) => {
        if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
          || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
        {
          return false;
        }
        xs.iter().any(inner_needs_eval)
      }
      Calcit::Map(m) => m.iter().any(|(k, v)| inner_needs_eval(k) || inner_needs_eval(v)),
      Calcit::Set(s) => s.iter().any(inner_needs_eval),
      _ => false,
    }
  }
  items.iter().skip(1).any(inner_needs_eval)
}

fn peel_non_compact_quote_form(form: &Calcit) -> Calcit {
  if let Calcit::List(xs) = form
    && xs.len() == 2
    && (matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
      || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      || matches!(xs.first(), Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "quote"))
    && crate::calcit::type_expr::desugar_quoted_form(form).is_none()
  {
    return xs[1].clone();
  }
  form.clone()
}

fn resolve_static_trait_imports_in_form(form: &Calcit, compiled: Option<&program::CompiledProgram>) -> Calcit {
  match form {
    Calcit::Import(_) => {
      if let Some(prog) = compiled
        && let Some(t) = resolve_trait_def_from_expr(form, prog)
      {
        return Calcit::Trait(t);
      }
      form.clone()
    }
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        || matches!(xs.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote")
      {
        return form.clone();
      }
      Calcit::from(
        xs.iter()
          .map(|child| resolve_static_trait_imports_in_form(child, compiled))
          .collect::<Vec<_>>(),
      )
    }
    _ => form.clone(),
  }
}

fn peel_non_compact_quotes_in_data_def(items: &CalcitList, compiled: Option<&program::CompiledProgram>) -> Calcit {
  let mut out: Vec<Calcit> = Vec::with_capacity(items.len());
  for (idx, item) in items.iter().enumerate() {
    if idx >= 2
      && let Calcit::List(pair) = item
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
    {
      let rest: Vec<&Calcit> = pair.iter().skip(1).collect();
      if rest.len().is_multiple_of(2) && rest.first().is_some_and(|first| !matches!(first, Calcit::List(_))) {
        let mut map_items = Vec::with_capacity(1 + rest.len() / 2);
        map_items.push(Calcit::Proc(CalcitProc::NativeMap));
        for kv in rest.as_chunks::<2>().0 {
          let k = peel_non_compact_quote_form(kv[0]);
          let v = resolve_static_trait_imports_in_form(kv[1], compiled);
          map_items.push(Calcit::from(vec![k, v]));
        }
        out.push(Calcit::from(map_items));
        continue;
      }
      out.push(resolve_static_trait_imports_in_form(item, compiled));
    } else if idx >= 2
      && let Calcit::List(pair) = item
      && pair.len() >= 3
      && matches!(pair.first(), Some(Calcit::Proc(CalcitProc::List)))
    {
      let mut new_pair: Vec<Calcit> = pair.iter().cloned().collect();
      new_pair[2] = resolve_static_trait_imports_in_form(&peel_non_compact_quote_form(&new_pair[2]), compiled);
      out.push(Calcit::from(new_pair));
    } else {
      out.push(item.clone());
    }
  }
  Calcit::from(out)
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
  if let Some(def) = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{name}")), Arc::new(vec![])).resolve_to_enum() {
    return Some(Arc::new(if def.definition_ref().is_some() {
      def
    } else {
      def.with_definition_ref(ns, name)
    }));
  }
  if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeEnumNew))) {
    if let Some(Calcit::EnumDef(def)) =
      crate::calcit::type_annotation::resolve_type_def_from_code(&Calcit::List(Arc::new(items.clone())))
    {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
    }
    let args: Vec<Calcit> = items.iter().skip(1).cloned().collect();
    if let Ok(Calcit::EnumDef(def)) = crate::builtins::structs::new_enum(&args) {
      return Some(Arc::new(def.as_ref().clone().with_definition_ref(ns, name)));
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
  if let Some(trait_def) = crate::runner::preprocess::lookup_source_backed_trait_def(ns, name) {
    return Some(Arc::new(trait_def.with_definition_ref(ns, name)));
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
    let mut method_expr = lower_expr(val, &mut scope, compiled);
    specialize_impl_method_self(&mut method_expr);
    methods.push((field.clone(), method_expr));
  }
  TypedImplDef {
    name: impl_def.name.clone(),
    origin: impl_def.origin.clone(),
    methods,
  }
}

/// Replace `Self` in an impl method lambda with its concrete receiver type: the declared first
/// parameter when it is already concrete, otherwise the receiver type evidenced by the body.
fn specialize_impl_method_self(method: &mut TypedExpr) {
  let TypedExprKind::Lambda(typed_fn) = &mut method.kind else {
    return;
  };
  let Some(p0) = typed_fn.params.first() else {
    return;
  };
  let concrete = if is_self_or_unresolved_impl_ty(&p0.ty) {
    let (sym, idx) = (p0.sym.clone(), p0.idx);
    typed_fn
      .body
      .iter()
      .find_map(|e| find_concrete_local_type_in_typed_expr(e, &sym, idx))
  } else {
    Some(p0.ty.clone())
  };
  let Some(concrete) = concrete.filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic))
  else {
    return;
  };
  let mut sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  sub.insert(Arc::from("Self"), concrete.clone());
  sub.insert(Arc::from("'Self"), concrete.clone());
  let replace_self = |ty: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    let after_vars = ty.substitute_type_vars(&sub);
    crate::calcit::type_refs::map_type_references(after_vars, &|ref_name, ref_args| {
      if ref_args.is_empty() && ref_name.trim_start_matches('\'').trim_start_matches(':') == "Self" {
        concrete.clone()
      } else {
        Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
      }
    })
  };
  for p in &mut typed_fn.params {
    p.ty = replace_self(&p.ty);
  }
  if let Some(rp) = &mut typed_fn.rest_param {
    rp.ty = replace_self(&rp.ty);
  }
  typed_fn.return_ty = replace_self(&typed_fn.return_ty);
  method.ty = replace_self(&method.ty);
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
            location: None,
          }
        }
        _ => lower_expr(raw_method, &mut scope, compiled),
      };
      let mut method_expr = method_expr;
      specialize_impl_method_self(&mut method_expr);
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
    Calcit::List(xs) if xs.len() == 2 && matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) => match xs.get(1) {
      Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(EdnTag(Arc::from(sym.trim_start_matches('.')))),
      Some(Calcit::Tag(t)) => Some(t.clone()),
      _ => None,
    },
    _ => None,
  }
}

fn fn_type_from_typed_fn(lambda: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  fn_type_from_typed_fn_full(lambda, Arc::new(HashSet::new()), Default::default())
}

fn collect_synthetic_id_generics(ty: &CalcitTypeAnnotation, out: &mut Vec<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(v) if v.starts_with("__id_") || v.starts_with("__unused_") => {
      if !out.contains(v) {
        out.push(v.clone());
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => collect_synthetic_id_generics(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_synthetic_id_generics(k, out);
      collect_synthetic_id_generics(v, out);
    }
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => {
      for x in xs.iter() {
        collect_synthetic_id_generics(x, out);
      }
    }
    _ => {}
  }
}

fn implicit_id_generics_for_lambda(lambda: &TypedFn) -> Vec<Arc<str>> {
  let mut out = Vec::new();
  for p in &lambda.params {
    collect_synthetic_id_generics(&p.ty, &mut out);
  }
  collect_synthetic_id_generics(&lambda.return_ty, &mut out);
  out
}

fn fn_type_from_typed_fn_with_hint(lambda: &TypedFn, hint: Option<&CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let (mut generics_vec, where_bounds, features, open_reason) = hint
    .and_then(|s| s.resolve_to_fn())
    .map(|sig| {
      let norm_generics: Vec<Arc<str>> = sig
        .generics
        .iter()
        .map(|g| {
          let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
          Arc::from(bare)
        })
        .collect();
      (norm_generics, sig.where_bounds.clone(), sig.features.clone(), sig.open_reason)
    })
    .unwrap_or_else(|| (vec![], Arc::new(vec![]), Arc::new(HashSet::new()), Default::default()));
  if generics_vec.is_empty() {
    generics_vec = implicit_id_generics_for_lambda(lambda);
  }
  let generics = Arc::new(generics_vec);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason,
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics,
    where_bounds,
    arg_types: lambda.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: lambda.return_ty.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: lambda.rest_param.as_ref().map(|p| match p.ty.as_ref() {
      CalcitTypeAnnotation::List(inner) => inner.clone(),
      _ => p.ty.clone(),
    }),
    features,
  })))
}

fn fn_type_from_typed_fn_full(
  lambda: &TypedFn,
  features: Arc<HashSet<EdnTag>>,
  open_reason: crate::calcit::FnOpenReasonNote,
) -> Arc<CalcitTypeAnnotation> {
  let generics = Arc::new(implicit_id_generics_for_lambda(lambda));
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason,
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics,
    where_bounds: Arc::new(vec![]),
    arg_types: lambda.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: lambda.return_ty.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: lambda.rest_param.as_ref().map(|p| match p.ty.as_ref() {
      CalcitTypeAnnotation::List(inner) => inner.clone(),
      _ => p.ty.clone(),
    }),
    features,
  })))
}

fn extract_embedded_hint_fn_schema(items: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  for item in items.iter().skip(3) {
    if let Some(parsed) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
      .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(item))
      && !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      return Some(normalize_lexical_type_vars(&parsed));
    }
  }
  None
}

fn expr_has_direct_await(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(_) | TypedJsHostOp::ForAwait { .. }) => true,
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|c| hit = hit || expr_has_direct_await(c));
      hit
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => expr_has_direct_await(init) || body.iter().any(expr_has_direct_await),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_has_direct_await(cond) || expr_has_direct_await(then_branch) || expr_has_direct_await(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => xs.iter().any(expr_has_direct_await),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS
        && callee_def.as_ref() == "&try-catch"
        && let [thunk, handler] = args.as_slice()
        && let TypedExprKind::Lambda(f) = &thunk.kind
        && f.params.is_empty()
      {
        f.body.iter().any(expr_has_direct_await) || expr_has_direct_await(handler)
      } else {
        args.iter().any(expr_has_direct_await)
      }
    }
    TypedExprKind::CallDynamic { callee, args } => expr_has_direct_await(callee) || args.iter().any(expr_has_direct_await),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_has_direct_await(receiver) || args.iter().any(expr_has_direct_await),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_has_direct_await(trait_ref) || expr_has_direct_await(receiver) || args.iter().any(expr_has_direct_await),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_has_direct_await(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_has_direct_await(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_has_direct_await(target) || updates.iter().any(|u| expr_has_direct_await(&u.value))
    }
    TypedExprKind::EnumConstruct { payloads, .. } => payloads.iter().any(expr_has_direct_await),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_has_direct_await(scrutinee) || arms.iter().any(|a| expr_has_direct_await(&a.body))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_has_direct_await(k) || expr_has_direct_await(v)),
    TypedExprKind::ResetRef { target, value } => expr_has_direct_await(target) || expr_has_direct_await(value),
  }
}

fn lower_fn_form(
  items: &CalcitList,
  schema: &CalcitTypeAnnotation,
  export_kind: TypedExportKind,
  compiled: &program::CompiledProgram,
) -> TypedFn {
  let embedded_schema = if matches!(schema, CalcitTypeAnnotation::Dynamic) {
    extract_embedded_hint_fn_schema(items)
  } else {
    None
  };
  let effective_schema = embedded_schema.as_deref().unwrap_or(schema);
  let fn_sig = effective_schema.resolve_to_fn();
  let _generics_guard = LoweringGenericsGuard::enter(fn_sig.as_ref().map_or(&[], |s| s.generics.as_slice()));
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
          let raw_ty = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            if next_is_rest && let CalcitTypeAnnotation::Variadic(inner) = local.type_info.as_ref() {
              Arc::new(CalcitTypeAnnotation::List(inner.clone()))
            } else {
              local.type_info.clone()
            }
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
          let ty = normalize_lexical_type_vars(&raw_ty);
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

  let mut body: Vec<TypedExpr> = if matches!(export_kind, TypedExportKind::WasmImport { .. } | TypedExportKind::JsFfi { .. }) {
    vec![]
  } else {
    items
      .iter()
      .skip(3)
      .filter(|item| !is_hint_fn_form(item))
      .map(|item| lower_expr(item, &mut scope, compiled))
      .collect()
  };
  coerce_non_tail_statements_to_unit(&mut body);

  let return_ty = normalize_lexical_type_vars(
    &fn_sig
      .as_ref()
      .map(|sig| sig.return_type.clone())
      .or_else(|| body.last().map(|expr| expr.ty.clone()))
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  );

  if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(tail) = body.last_mut()
  {
    coerce_expr_to_expected_type(tail, &return_ty);
  }

  let is_async = fn_sig.as_ref().is_some_and(|sig| sig.is_async_invocation())
    || items.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async)
    || body.iter().any(expr_has_direct_await);

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind,
    is_async,
  }
}

fn lower_runtime_fn(info: &CalcitFn, schema_override: Option<&CalcitTypeAnnotation>, compiled: &program::CompiledProgram) -> TypedFn {
  let override_sig = schema_override.and_then(|s| s.resolve_to_fn());
  let mut active_generics: Vec<Arc<str>> = info.generics.iter().cloned().collect();
  if let Some(sig) = &override_sig {
    active_generics.extend(sig.generics.iter().cloned());
  }
  let _generics_guard = LoweringGenericsGuard::enter(&active_generics);
  let mut params = Vec::new();
  let mut rest_param = None;
  let mut scope: HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>> = HashMap::new();

  match info.args.as_ref() {
    CalcitFnArgs::Args(indices) => {
      for (arg_index, &idx) in indices.iter().enumerate() {
        let sym: Arc<str> = Arc::from(CalcitLocal::read_name(idx));
        let raw_ty = info
          .arg_types
          .get(arg_index)
          .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
          .cloned()
          .or_else(|| override_sig.as_ref().and_then(|sig| sig.arg_types.get(arg_index).cloned()))
          .unwrap_or_else(|| DYNAMIC_TYPE.clone());
        let ty = normalize_lexical_type_vars(&raw_ty);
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
            let ty = normalize_lexical_type_vars(&if next_is_rest {
              info
                .rest_type
                .clone()
                .or_else(|| override_sig.as_ref().and_then(|sig| sig.rest_type.clone()))
                .map(|item| Arc::new(CalcitTypeAnnotation::List(item)))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            } else {
              info
                .arg_types
                .get(arg_index)
                .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic))
                .cloned()
                .or_else(|| override_sig.as_ref().and_then(|sig| sig.arg_types.get(arg_index).cloned()))
                .unwrap_or_else(|| DYNAMIC_TYPE.clone())
            });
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

  let mut body: Vec<TypedExpr> = info
    .body
    .iter()
    .filter(|item| !is_hint_fn_form(item))
    .map(|item| lower_expr(item, &mut scope, compiled))
    .collect();
  coerce_non_tail_statements_to_unit(&mut body);

  let return_ty = normalize_lexical_type_vars(&if !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    info.return_type.clone()
  } else if let Some(sig) = &override_sig
    && !matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    sig.return_type.clone()
  } else {
    body.last().map(|expr| expr.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone())
  });

  if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(tail) = body.last_mut()
  {
    coerce_expr_to_expected_type(tail, &return_ty);
  }

  let is_async = info.body.iter().any(CalcitTypeAnnotation::hint_form_marks_async) || body.iter().any(expr_has_direct_await);

  TypedFn {
    params,
    rest_param,
    return_ty,
    body,
    export_kind: TypedExportKind::Normal,
    is_async,
  }
}

fn is_hint_fn_form(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => {
      matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
        || matches!(
          items.call_kind(),
          crate::calcit::CalcitCallKind::GeneratedFnHint | crate::calcit::CalcitCallKind::TypedFnHint(_, _)
        )
    }
    _ => false,
  }
}

fn lower_expr(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut lowered = lower_expr_inner(expr, scope, compiled);
  if lowered.location.is_none() {
    lowered.location = extract_expr_location(expr);
  }
  lowered
}

fn lower_expr_inner(
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match expr {
    Calcit::Unit => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    Calcit::Nil => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
      location: None,
    },
    Calcit::Bool(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(*b)),
      location: None,
    },
    Calcit::Number(n) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(*n)),
      location: None,
    },
    Calcit::Str(s) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(s.clone())),
      location: None,
    },
    Calcit::Tag(t) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(t.clone())),
      location: None,
    },
    Calcit::Buffer(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Buffer),
      kind: TypedExprKind::Literal(TypedLiteral::Buffer(Arc::from(&b[..]))),
      location: None,
    },
    Calcit::Local(local) => {
      let ty = if let Some(override_ty) = scope.get(&(Arc::from(format!("#override:{}", local.sym)), local.idx)) {
        override_ty.clone()
      } else if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        if is_dynamic_expr_type(&local_ty)
          && let Some(scope_ty) = scope.get(&(local.sym.clone(), local.idx))
          && !is_dynamic_expr_type(scope_ty)
        {
          if matches!(scope_ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
            match local_ty.as_ref() {
              CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
                Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                  format!("#list_elem_{}_{}", local.sym, local.idx),
                )))))
              }
              CalcitTypeAnnotation::Set(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) => {
                Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
                  format!("#set_elem_{}_{}", local.sym, local.idx),
                )))))
              }
              CalcitTypeAnnotation::Map(k, v)
                if matches!(k.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic) =>
              {
                Arc::new(CalcitTypeAnnotation::Map(
                  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!(
                    "#map_key_{}_{}",
                    local.sym, local.idx
                  )))),
                  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!(
                    "#map_val_{}_{}",
                    local.sym, local.idx
                  )))),
                ))
              }
              _ => scope_ty.clone(),
            }
          } else {
            scope_ty.clone()
          }
        } else {
          local_ty
        }
      } else {
        scope
          .get(&(local.sym.clone(), local.idx))
          .cloned()
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      if let Some(scope_ty) = scope.get(&(local.sym.clone(), local.idx)) {
        let ty_expanded = CalcitTypeAnnotation::expand_schema_alias(&ty);
        let scope_expanded = CalcitTypeAnnotation::expand_schema_alias(scope_ty);
        if matches!(ty_expanded.as_ref(), CalcitTypeAnnotation::Numeric(_))
          && matches!(
            scope_expanded.as_ref(),
            CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
          )
          && ty_expanded != scope_expanded
        {
          let base_local = TypedExpr {
            ty: scope_ty.clone(),
            kind: TypedExprKind::Local {
              sym: local.sym.clone(),
              idx: local.idx,
            },
            location: None,
          };
          return TypedExpr {
            ty,
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("&assert-numeric"),
              args: vec![base_local],
            },
            location: None,
          };
        }
      }
      TypedExpr {
        ty,
        kind: TypedExprKind::Local {
          sym: local.sym.clone(),
          idx: local.idx,
        },
        location: None,
      }
    }
    Calcit::Proc(proc) => lower_proc_as_lambda(*proc),
    Calcit::Registered(name) if matches!(name.as_ref(), "println" | "echo" | "eprintln") => TypedExpr {
      ty: core_io_print_schema(),
      kind: TypedExprKind::GlobalRef {
        ns: Arc::from(CORE_NS),
        def: name.clone(),
        def_id: None,
      },
      location: None,
    },
    Calcit::Import(import) => {
      if let Some(js_import) = lower_js_module_import_ref(import) {
        return js_import;
      }
      let ty = lookup_import_type(import, compiled);
      TypedExpr {
        ty,
        kind: TypedExprKind::GlobalRef {
          ns: import.ns.clone(),
          def: import.def.clone(),
          def_id: import.def_id,
        },
        location: None,
      }
    }
    Calcit::RawCode(RawCodeType::Js, code) => TypedExpr {
      ty: js_host_type_for_global(code.as_ref()),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: code.clone() }),
      location: None,
    },
    Calcit::StructDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::StructDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(def.clone())),
      location: None,
    },
    Calcit::EnumDef(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::EnumDef(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::EnumDef(def.clone())),
      location: None,
    },
    Calcit::Trait(def) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Trait(def.clone())),
      kind: TypedExprKind::TypeValue(TypedTypeValue::Trait(def.clone())),
      location: None,
    },
    Calcit::Impl(impl_def) => {
      let impl_ty = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(impl_def.clone()))));
      if impl_def.fields.is_empty() {
        TypedExpr {
          ty: impl_ty,
          kind: TypedExprKind::TypeValue(TypedTypeValue::Impl(impl_def.clone())),
          location: None,
        }
      } else {
        let lowered_impl = lower_runtime_impl_def(impl_def, compiled);
        let head_expr = match &lowered_impl.origin {
          Some(trait_def) => TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Trait(trait_def.clone())),
            kind: TypedExprKind::TypeValue(TypedTypeValue::Trait(trait_def.clone())),
            location: None,
          },
          None => TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tag),
            kind: TypedExprKind::Literal(TypedLiteral::Tag(lowered_impl.name)),
            location: None,
          },
        };
        let mut args = Vec::with_capacity(1 + lowered_impl.methods.len());
        args.push(head_expr);
        for (field_tag, method_expr) in lowered_impl.methods {
          let tag_ty = Arc::new(CalcitTypeAnnotation::Tag);
          let method_ty = method_expr.ty.clone();
          args.push(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tag_ty.clone(), method_ty]))),
            kind: TypedExprKind::TupleLiteral {
              elements: vec![
                TypedExpr {
                  ty: tag_ty,
                  kind: TypedExprKind::Literal(TypedLiteral::Tag(field_tag)),
                  location: None,
                },
                method_expr,
              ],
            },
            location: None,
          });
        }
        TypedExpr {
          ty: impl_ty,
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::NativeImplNew,
            args,
          },
          location: None,
        }
      }
    }
    Calcit::Fn { info, .. } => {
      let embedded = info.body.iter().find_map(|item| {
        let parsed = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(item)
          .or_else(|| CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(item))?;
        (!matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)).then_some(parsed)
      });
      let lambda = lower_runtime_fn(info, embedded.as_deref(), compiled);
      TypedExpr {
        ty: fn_type_from_typed_fn_with_hint(&lambda, embedded.as_deref()),
        kind: TypedExprKind::Lambda(lambda),
        location: None,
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
        location: None,
      }
    }
    Calcit::Enum(enum_val) => {
      let variant = match enum_val.tag.as_ref() {
        Calcit::Tag(t) => t.clone(),
        other => EdnTag(Arc::from(other.to_string())),
      };
      let payloads: Vec<TypedExpr> = enum_val.extra.iter().map(|v| lower_expr(v, scope, compiled)).collect();
      let mut enum_def = enum_val.sum_type.clone();
      if enum_def.is_none() && payloads.iter().all(|p| !is_dynamic_expr_type(&p.ty)) {
        enum_def = build_adhoc_anonymous_enum_def(&variant, &payloads);
      }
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
        location: None,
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
      let val_ty = infer_map_val_type(&entries, &key_ty);
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
        location: None,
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
        location: None,
      }
    }
    Calcit::List(items) => lower_list_expr(items, scope, compiled),
    Calcit::CirruQuote(node) => lower_cirru_quote_literal(node),
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(other.clone()),
      location: None,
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
      location: None,
    };
  };

  match head {
    Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
      if matches!(items.get(1), Some(Calcit::List(pair)) if pair.is_empty()) {
        let saved = scope.clone();
        let mut body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
        coerce_non_tail_statements_to_unit(&mut body);
        let ty = body
          .last()
          .map(|e| e.ty.clone())
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
        *scope = saved;
        return TypedExpr {
          ty,
          kind: TypedExprKind::Do(body),
          location: None,
        };
      }
      let saved = scope.clone();
      let mut binding = TypedParam {
        sym: Arc::from("_"),
        idx: 0,
        ty: DYNAMIC_TYPE.clone(),
      };
      let mut init = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      };
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        if let Some(inlined) = try_inline_polymorphic_let_callable(local, raw_init, items, scope, compiled) {
          return inlined;
        }
        if let Some(wire_init) = try_lower_closed_wire_let_init(local, raw_init, items.iter().skip(2), scope, compiled) {
          let ty = wire_init.ty.clone();
          scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), ty.clone());
          scope.insert((local.sym.clone(), local.idx), ty.clone());
          let binding = TypedParam {
            sym: local.sym.clone(),
            idx: local.idx,
            ty,
          };
          let body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
          let body_ty = body
            .last()
            .map(|e| e.ty.clone())
            .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
          *scope = saved;
          return TypedExpr {
            ty: body_ty,
            kind: TypedExprKind::Let {
              binding,
              init: Box::new(wire_init),
              body,
            },
            location: None,
          };
        }
        init = if matches!(
          local.type_info.as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn
        ) || is_dynamic_expr_type(&local.type_info)
        {
          if let Calcit::List(fn_items) = raw_init
            && matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
            && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2)).or_else(|| {
              infer_local_lambda_fn_schema_from_calls(&local.sym, local.idx, fn_items, items.iter().skip(2), scope, compiled)
            })
          {
            let mut lambda = lower_fn_form(fn_items, &asserted_fn, TypedExportKind::Normal, compiled);
            if is_dynamic_expr_type(&lambda.return_ty)
              && let Some(last) = lambda.body.last()
              && !is_dynamic_expr_type(&last.ty)
            {
              lambda.return_ty = last.ty.clone();
            }
            let fn_ty = if is_dynamic_expr_type(&asserted_fn) {
              fn_type_from_typed_fn(&lambda)
            } else {
              asserted_fn
            };
            TypedExpr {
              ty: fn_ty,
              kind: TypedExprKind::Lambda(lambda),
              location: None,
            }
          } else if let Calcit::Fn { info, .. } = raw_init
            && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2))
              .or_else(|| infer_local_runtime_fn_schema_from_calls(&local.sym, local.idx, info, items.iter().skip(2), scope, compiled))
          {
            let mut lambda = lower_runtime_fn(info, Some(&asserted_fn), compiled);
            if is_dynamic_expr_type(&lambda.return_ty)
              && let Some(last) = lambda.body.last()
              && !is_dynamic_expr_type(&last.ty)
            {
              lambda.return_ty = last.ty.clone();
            }
            let fn_ty = if is_dynamic_expr_type(&asserted_fn) {
              fn_type_from_typed_fn(&lambda)
            } else {
              asserted_fn
            };
            TypedExpr {
              ty: fn_ty,
              kind: TypedExprKind::Lambda(lambda),
              location: None,
            }
          } else {
            lower_expr(raw_init, scope, compiled)
          }
        } else {
          lower_expr(raw_init, scope, compiled)
        };
        if is_dynamic_expr_type(&init.ty)
          && let Some(asserted_fn) = find_assert_type_for_local(&local.sym, local.idx, items.iter().skip(2))
          && !is_dynamic_expr_type(&asserted_fn)
          && let Some(fn_sig) = asserted_fn.resolve_to_fn()
        {
          specialize_callback_expr_arg(raw_init, &mut init, &fn_sig.arg_types, Some(&fn_sig.return_type), scope, compiled);
        }
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        let closes_inferred_binding = if local_ty.contains_type_var() && !init.ty.contains_type_var() && !is_dynamic_expr_type(&init.ty)
        {
          let lexical = current_lowering_generics();
          let mut bindings = HashMap::new();
          collect_type_var_bindings(&local_ty, &init.ty, &mut bindings);
          bindings.retain(|name, _| !lexical.iter().any(|g| g.as_ref() == name.trim_start_matches('\'')));
          !bindings.is_empty() && local_ty.substitute_type_vars(&bindings) == init.ty
        } else {
          false
        };
        let use_init_ty = closes_inferred_binding
          || (type_has_empty_never_slot(&local_ty)
            && !type_has_empty_never_slot(&init.ty)
            && !is_dynamic_expr_type(&init.ty)
            && !init.ty.contains_type_var()
            && local_ty.as_ref().is_proven_for(init.ty.as_ref()))
          || matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (matches!(local_ty.as_ref(), CalcitTypeAnnotation::DynFn)
            && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::DynFn)
            && !is_dynamic_expr_type(&init.ty))
          || (is_dynamic_expr_type(&local_ty) && !is_dynamic_expr_type(&init.ty))
          || (matches!(local_ty.as_ref(), CalcitTypeAnnotation::AnonymousEnum)
            && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::AnonymousEnum)
            && !is_dynamic_expr_type(&init.ty))
          || (matches!(local_ty.as_ref(), CalcitTypeAnnotation::Custom(inner) if matches!(inner.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct"))
            && init.ty.resolve_to_struct().is_some()
            && !is_dynamic_expr_type(&init.ty))
          || (matches!(
            &init.kind,
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeTraitNew
                | CalcitProc::NativeStructNew
                | CalcitProc::NativeEnumNew
                | CalcitProc::NativeImplNew
                | CalcitProc::NativeStructImplTraits
                | CalcitProc::NativeEnumImplTraits,
              ..
            }
          ) && matches!(
            local_ty.as_ref(),
            CalcitTypeAnnotation::Trait(_)
              | CalcitTypeAnnotation::StructDef(_)
              | CalcitTypeAnnotation::EnumDef(_)
              | CalcitTypeAnnotation::Custom(_)
          ));
        let ty = if !use_init_ty {
          coerce_expr_to_expected_type(&mut init, &local_ty);
          local_ty
        } else {
          scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), init.ty.clone());
          init.ty.clone()
        };
        scope.insert((local.sym.clone(), local.idx), ty.clone());
        if let TypedExprKind::Lambda(ref lambda) = init.kind
          && lambda
            .body
            .last()
            .is_some_and(|tail| matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Never))
        {
          scope.insert(
            (Arc::from(format!("#never_return:{}", local.sym)), local.idx),
            Arc::new(CalcitTypeAnnotation::Never),
          );
        }
        if matches!(ty.as_ref(), CalcitTypeAnnotation::BufList)
          && let Some(buf_elem_ty) = infer_buflist_local_elem_type(&local.sym, local.idx, items.iter().skip(2), scope, compiled)
        {
          scope.insert((Arc::from(format!("#buflist:{}", local.sym)), local.idx), buf_elem_ty);
        }
        let finite_json_key: Arc<str> = Arc::from(format!("#finite_json:{}", local.sym));
        scope.retain(|(k, _), _| k.as_ref() != finite_json_key.as_ref());
        if expr_produces_finite_json_string(&init)
          && !items.iter().skip(2).any(|b| calcit_assigns_local(b, local.sym.as_ref(), local.idx))
        {
          scope.insert((finite_json_key, local.idx), Arc::new(CalcitTypeAnnotation::String));
        }
        binding = TypedParam {
          sym: local.sym.clone(),
          idx: local.idx,
          ty,
        };
      }
      let mut body: Vec<TypedExpr> = items.iter().skip(2).map(|item| lower_expr(item, scope, compiled)).collect();
      coerce_non_tail_statements_to_unit(&mut body);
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
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::If, _) => {
      let cond = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Bool),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
        location: None,
      });
      let then_branch = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let else_branch = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let ty = merge_branch_never_type_args(&then_branch.ty, &else_branch.ty);
      TypedExpr {
        ty,
        kind: TypedExprKind::If {
          cond: Box::new(cond),
          then_branch: Box::new(then_branch),
          else_branch: Box::new(else_branch),
        },
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Match, _) => {
      try_lower_closed_wire_match(items, scope, compiled).unwrap_or_else(|| lower_match_expr(items, scope, compiled))
    }
    Calcit::Syntax(CalcitSyntax::DynBox, _) => lower_dyn_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyBox, _) => lower_any_box_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AnyDowncast, _) => lower_any_downcast_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AssertType, _) => {
      let mut inner = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some(type_form) = items.get(2) {
        let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
          .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
          .and_then(Result::ok);
        let active_generics = current_lowering_generics();
        let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          desugared.as_ref().unwrap_or(type_form),
          &active_generics,
        ));
        if !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic)
          && (!is_dynamic_expr_type(&parsed) || is_dynamic_expr_type(&inner.ty))
        {
          coerce_expr_to_expected_type(&mut inner, &parsed);
          let parsed_expanded = CalcitTypeAnnotation::expand_schema_alias(&parsed);
          let inner_expanded = CalcitTypeAnnotation::expand_schema_alias(&inner.ty);
          if matches!(parsed_expanded.as_ref(), CalcitTypeAnnotation::Numeric(_))
            && matches!(
              inner_expanded.as_ref(),
              CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
            )
            && inner_expanded != parsed_expanded
            && !matches!(
              (&inner.kind, parsed_expanded.as_ref()),
              (TypedExprKind::Literal(TypedLiteral::Number(n)), CalcitTypeAnnotation::Numeric(r)) if r.accepts(*n)
            )
          {
            return TypedExpr {
              ty: parsed,
              kind: TypedExprKind::CallDirect {
                callee_ns: Arc::from(CORE_NS),
                callee_def: Arc::from("&assert-numeric"),
                args: vec![inner],
              },
              location: None,
            };
          }
          inner.ty = parsed;
        }
      }
      inner
    }
    Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _) => {
      let mut inner = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some(type_form) = items.get(2) {
        let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
          .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
          .and_then(Result::ok);
        let active_generics = current_lowering_generics();
        let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
          desugared.as_ref().unwrap_or(type_form),
          &active_generics,
        ));
        if !matches!(parsed.as_ref(), CalcitTypeAnnotation::Dynamic) && !parsed.contains_type_var() {
          coerce_expr_to_expected_type(&mut inner, &parsed);
          if inner.ty != parsed {
            // Keep the operand's synthesized type and record the trusted re-annotation on a
            // wrapper node, so Core Lint can verify the operand instead of trusting a forged type.
            return TypedExpr {
              ty: parsed,
              kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::UnsafeCoerce(Box::new(inner))),
              location: None,
            };
          }
        }
      }
      inner
    }
    Calcit::Syntax(CalcitSyntax::Quote, _) => lower_quote_expr(items),
    Calcit::Syntax(CalcitSyntax::CallSpread, _) => lower_call_spread_expr(items, scope, compiled),
    Calcit::Syntax(
      syntax @ (CalcitSyntax::ParseCirruEdnAs
      | CalcitSyntax::TryParseCirruEdnAs
      | CalcitSyntax::DecodeMapAs
      | CalcitSyntax::TryDecodeMapAs
      | CalcitSyntax::EncodeMapAs),
      _,
    ) => lower_data_shape_syntax_expr(*syntax, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::AssertTraits, _) => {
      items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      })
    }
    Calcit::Proc(CalcitProc::Recur) => {
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Never),
        kind: TypedExprKind::Recur(args),
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      let mut value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      if let CalcitTypeAnnotation::Ref(inner, _) = CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref()
        && !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        coerce_expr_to_expected_type(&mut value, inner);
      }
      let reset_ty =
        if matches!(target.ty.as_ref(), CalcitTypeAnnotation::Never) || matches!(value.ty.as_ref(), CalcitTypeAnnotation::Never) {
          Arc::new(CalcitTypeAnnotation::Never)
        } else {
          value.ty.clone()
        };
      TypedExpr {
        ty: reset_ty,
        kind: TypedExprKind::ResetRef {
          target: Box::new(target),
          value: Box::new(value),
        },
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::Defn, _) => {
      let embedded = extract_embedded_hint_fn_schema(items);
      let is_generated_loop = matches!(items.get(1), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "generated-loop");
      let has_explicit_user_hint = items.get(3).is_some_and(|first_body| match first_body {
        Calcit::List(xs) => {
          matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
            && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
            && !(is_generated_loop && items.len() == 4)
        }
        _ => false,
      });
      let mut lambda = lower_fn_form(
        items,
        embedded.as_deref().unwrap_or(&DYNAMIC_TYPE),
        TypedExportKind::Normal,
        compiled,
      );
      if !has_explicit_user_hint {
        sanitize_unconstrained_lambda_params(&mut lambda);
        if is_dynamic_expr_type(&lambda.return_ty)
          && let Some(last) = lambda.body.last()
          && !is_dynamic_expr_type(&last.ty)
        {
          lambda.return_ty = last.ty.clone();
        }
      }
      TypedExpr {
        ty: fn_type_from_typed_fn_with_hint(&lambda, embedded.as_deref()),
        kind: TypedExprKind::Lambda(lambda),
        location: None,
      }
    }
    Calcit::Syntax(CalcitSyntax::HintFn, _) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    Calcit::Syntax(CalcitSyntax::JsCast, _) => lower_js_cast_expr(false, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::TryJsCast, _) => lower_js_cast_expr(true, items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::TryJs, _) => lower_try_js_expr(items, scope, compiled),
    Calcit::Syntax(CalcitSyntax::Try, _) => lower_try_expr(items, scope, compiled),
    Calcit::RawCode(RawCodeType::Js, code) => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      if code.as_ref() == "typeof" && args.len() == 1 {
        let mut iter = args.into_iter();
        let inner = iter.next().expect("checked single arg");
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Typeof(Box::new(inner))),
          location: None,
        }
      } else {
        TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::GlobalCall { name: code.clone(), args }),
          location: None,
        }
      }
    }
    Calcit::Proc(CalcitProc::List) => {
      if items
        .iter()
        .skip(1)
        .any(|e| matches!(e, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
      {
        return lower_list_literal_with_spread(items, scope, compiled);
      }
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      if !elements.is_empty()
        && matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && elements.iter().all(|e| !is_dynamic_expr_type(&e.ty))
      {
        let slot_tys: Vec<Arc<CalcitTypeAnnotation>> = elements.iter().map(|e| e.ty.clone()).collect();
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys))),
          kind: TypedExprKind::TupleLiteral { elements },
          location: None,
        }
      } else {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())),
          kind: TypedExprKind::ListLiteral { elem_ty, elements },
          location: None,
        }
      }
    }
    Calcit::Proc(CalcitProc::Set) => {
      let elements: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      let elem_ty = infer_homogeneous_type(elements.iter().map(|e| &e.ty));
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        kind: TypedExprKind::SetLiteral { elem_ty, elements },
        location: None,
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
          location: None,
        };
      }
      let mut entries = Vec::with_capacity(raw_args.len() / 2);
      for pair in raw_args.as_chunks::<2>().0 {
        entries.push((lower_expr(pair[0], scope, compiled), lower_expr(pair[1], scope, compiled)));
      }
      let key_ty = infer_homogeneous_type(entries.iter().map(|(k, _)| &k.ty));
      let val_ty = infer_map_val_type(&entries, &key_ty);
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        kind: TypedExprKind::MapLiteral { key_ty, val_ty, entries },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits) => {
      if !data_def_args_need_runtime_eval(items)
        && let Some(Calcit::StructDef(def)) =
          crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, Some(compiled)))
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::StructDef(def.clone())),
          kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(def)),
          location: None,
        };
      }
      let proc = match head {
        Calcit::Proc(p) => *p,
        _ => unreachable!(),
      };
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))),
        kind: TypedExprKind::CallProc { proc, args },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits) => {
      if !data_def_args_need_runtime_eval(items)
        && let Some(Calcit::EnumDef(def)) =
          crate::calcit::type_annotation::resolve_type_def_from_code(&peel_non_compact_quotes_in_data_def(items, Some(compiled)))
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumDef(def.clone())),
          kind: TypedExprKind::TypeValue(TypedTypeValue::EnumDef(def)),
          location: None,
        };
      }
      let proc = match head {
        Calcit::Proc(p) => *p,
        _ => unreachable!(),
      };
      let args = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))),
        kind: TypedExprKind::CallProc { proc, args },
        location: None,
      }
    }
    Calcit::Proc(CalcitProc::NativeUnionNew) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("union-def"))),
      location: None,
    },
    Calcit::Proc(CalcitProc::NativeStruct) => lower_struct_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeStructGet | CalcitProc::NativeStructNth) => lower_struct_field_get_expr(items, scope, compiled),
    Calcit::Proc(
      CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt,
    ) => lower_struct_field_update_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeNamedEnumNew) => lower_enum_construct_expr(items, scope, compiled),
    Calcit::Proc(CalcitProc::NativeTraitCall) => lower_trait_call_expr(items, scope, compiled),
    Calcit::StructDef(struct_def) => lower_direct_struct_def_call(struct_def, items, scope, compiled),
    Calcit::EnumDef(enum_def) => lower_direct_enum_def_call(enum_def, items, scope, compiled),
    Calcit::Proc(
      proc @ (CalcitProc::NativeJsStrCheck
      | CalcitProc::NativeJsStrToUpperCase
      | CalcitProc::NativeJsStrToLowerCase
      | CalcitProc::NativeJsStrReplace
      | CalcitProc::NativeJsStrReplaceRegex
      | CalcitProc::NativeJsStrCharCodeAt
      | CalcitProc::NativeJsCallableCheck),
    ) => lower_js_proc_expr(*proc, items, scope, compiled),
    Calcit::Proc(proc) => {
      if matches!(proc, CalcitProc::FormatToLisp | CalcitProc::FormatToCirru)
        && items.len() == 2
        && let Some(Calcit::List(quote_items)) = items.get(1)
        && matches!(quote_items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && let Some(datum) = quote_items.get(1)
      {
        let formatted = if *proc == CalcitProc::FormatToLisp {
          crate::builtins::meta::format_to_lisp(std::slice::from_ref(datum))
        } else {
          crate::builtins::meta::format_to_cirru(std::slice::from_ref(datum))
        };
        if let Ok(Calcit::Str(s)) = formatted {
          return TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(s)),
            location: None,
          };
        }
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if *proc == CalcitProc::NativeEnum
        && !args.is_empty()
        && let Some(variant) = items.get(1).and_then(extract_tag_from_calcit)
      {
        let payloads: Vec<TypedExpr> = args.iter().skip(1).cloned().collect();
        if payloads.iter().all(|p| !is_dynamic_expr_type(&p.ty))
          && let Some(def) = build_adhoc_anonymous_enum_def(&variant, &payloads)
        {
          let ty = infer_enum_construct_type(&def, &variant, &payloads);
          return TypedExpr {
            ty,
            kind: TypedExprKind::EnumConstruct {
              enum_def: Some(def),
              variant,
              variant_index: Some(0),
              payloads,
            },
            location: None,
          };
        }
      }
      if *proc == CalcitProc::NativeBufListToList
        && args.len() == 1
        && let TypedExprKind::Local { sym, idx } = &args[0].kind
        && let Some(elem_ty) = scope.get(&(Arc::from(format!("#buflist:{sym}")), *idx)).cloned()
        && !is_dynamic_expr_type(&elem_ty)
      {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(elem_ty)),
          kind: TypedExprKind::CallProc { proc: *proc, args },
          location: None,
        };
      }
      if *proc == CalcitProc::NativeListNth
        && args.len() == 2
        && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref()
        && let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
        && n >= 0.0
        && n.fract() == 0.0
        && let Some(slot_ty) = slots.get(n as usize).cloned()
      {
        let mut iter = args.into_iter();
        let tuple = iter.next().expect("checked 2 args");
        return TypedExpr {
          ty: slot_ty,
          kind: TypedExprKind::TupleNth {
            tuple: Box::new(tuple),
            index: n as usize,
          },
          location: None,
        };
      }
      specialize_proc_hof_callbacks(*proc, &raw_args, &mut args, scope, compiled);
      let ty = infer_proc_return_type(*proc, &args);
      TypedExpr {
        ty,
        kind: TypedExprKind::CallProc { proc: *proc, args },
        location: None,
      }
    }
    Calcit::Import(import) => {
      if let ImportInfo::NsAs { alias, .. } = import.info.as_ref()
        && import.ns.starts_with(['|', '"'])
        && !import.def.is_empty()
      {
        let specifier: Arc<str> = Arc::from(&import.ns[1..]);
        let ns_mod = TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::JsObject),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
            specifier,
            binding: TypedJsImportedBinding::Namespace,
            alias: alias.clone(),
          }),
          location: None,
        };
        let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(1), scope, compiled);
        return TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(ns_mod),
            method: import.def.clone(),
            args,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
      if let Some(js_import) = lower_js_module_import_ref(import) {
        let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
        return TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::CallDynamic {
            callee: Box::new(js_import),
            args,
          },
          location: None,
        };
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if import.ns.as_ref() == CALCIT_INTERNAL_NS
        && !args.is_empty()
        && let Some(method_name) = extract_internal_impl_method_name(import.def.as_ref())
      {
        let mut iter = args.into_iter();
        let mut receiver = iter.next().expect("checked non-empty");
        let mut extra_args: Vec<TypedExpr> = iter.collect();
        let raw_extra: Vec<&Calcit> = raw_args.iter().copied().skip(1).collect();
        if method_name == "map"
          && extra_args.len() == 1
          && receiver.ty.resolve_to_fn().is_some()
          && let Some(g_sig) = extra_args[0].ty.resolve_to_fn()
        {
          specialize_fn_map_left_callback(raw_args[0], &mut receiver, &g_sig, None, scope, compiled);
        }
        specialize_method_hof_callbacks(&receiver.ty, &method_name, &raw_extra, &mut extra_args, scope, compiled);
        let ty = resolve_method_return_type_with_args(&receiver.ty, &method_name, &extra_args).unwrap_or_else(|| DYNAMIC_TYPE.clone());
        return TypedExpr {
          ty,
          kind: TypedExprKind::CallMethod {
            receiver: Box::new(receiver),
            method: Arc::from(method_name),
            args: extra_args,
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS && import.def.as_ref() == "reset!" && args.len() == 2 {
        let mut iter = args.into_iter();
        let target = iter.next().expect("checked 2 args");
        let mut value = iter.next().expect("checked 2 args");
        if let CalcitTypeAnnotation::Ref(inner, _) = CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref()
          && !matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
        {
          coerce_expr_to_expected_type(&mut value, inner);
        }
        let reset_ty =
          if matches!(target.ty.as_ref(), CalcitTypeAnnotation::Never) || matches!(value.ty.as_ref(), CalcitTypeAnnotation::Never) {
            Arc::new(CalcitTypeAnnotation::Never)
          } else {
            value.ty.clone()
          };
        return TypedExpr {
          ty: reset_ty,
          kind: TypedExprKind::ResetRef {
            target: Box::new(target),
            value: Box::new(value),
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS && matches!(import.def.as_ref(), "add-watch" | "add-watch!") {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Unit),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AddWatch,
            args,
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS && matches!(import.def.as_ref(), "remove-watch" | "remove-watch!") {
        return TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Unit),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::RemoveWatch,
            args,
          },
          location: None,
        };
      }
      if import.ns.as_ref() == CORE_NS
        && import.def.as_ref() == "nth"
        && args.len() == 2
        && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref()
        && let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
        && n >= 0.0
        && n.fract() == 0.0
        && let Some(slot_ty) = slots.get(n as usize).cloned()
      {
        let mut iter = args.into_iter();
        let tuple = iter.next().expect("checked 2 args");
        return TypedExpr {
          ty: slot_ty,
          kind: TypedExprKind::TupleNth {
            tuple: Box::new(tuple),
            index: n as usize,
          },
          location: None,
        };
      }
      if let Some(js_expr) = try_lower_core_js_ffi_import_call(import, items, &raw_args, &mut args, scope, compiled) {
        return js_expr;
      }
      let callee_ty = normalize_lexical_type_vars(&lookup_import_type(import, compiled));
      specialize_import_hof_callbacks(import, &callee_ty, &raw_args, &mut args, scope, compiled);
      if let Some(fn_sig) = callee_ty.resolve_to_fn() {
        for (idx, arg) in args.iter_mut().enumerate() {
          if let Some(expected) = fn_sig.arg_types.get(idx).or(fn_sig.rest_type.as_ref())
            && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
            && !expected.contains_type_var()
          {
            coerce_expr_to_expected_type(arg, expected);
          }
        }
      }
      let ty = normalize_lexical_type_vars(&infer_import_call_return_type(import, &callee_ty, &args));
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDirect {
          callee_ns: import.ns.clone(),
          callee_def: import.def.clone(),
          args,
        },
        location: None,
      }
    }
    Calcit::Registered(name) if matches!(name.as_ref(), "println" | "echo" | "eprintln") => {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: name.clone(),
          args,
        },
        location: None,
      }
    }
    Calcit::Symbol { sym, .. }
      if matches!(
        sym.as_ref(),
        "swap!" | "add-watch" | "add-watch!" | "remove-watch" | "remove-watch!"
      ) =>
    {
      let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
      match sym.as_ref() {
        "add-watch" | "add-watch!" => TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Unit),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::AddWatch,
            args,
          },
          location: None,
        },
        "remove-watch" | "remove-watch!" => TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Unit),
          kind: TypedExprKind::CallProc {
            proc: CalcitProc::RemoveWatch,
            args,
          },
          location: None,
        },
        _ => {
          let ty = match args.first().map(|a| a.ty.as_ref()) {
            Some(CalcitTypeAnnotation::Ref(inner, _)) => inner.clone(),
            _ => DYNAMIC_TYPE.clone(),
          };
          TypedExpr {
            ty,
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("swap!"),
              args,
            },
            location: None,
          }
        }
      }
    }
    Calcit::Symbol { sym, .. } if is_js_host_syntax_symbol(sym.as_ref()) => {
      lower_js_syntax_symbol_call(sym.as_ref(), items, scope, compiled)
    }
    Calcit::Method(
      name,
      kind @ (MethodKind::Access
      | MethodKind::AccessOptional
      | MethodKind::InvokeNative
      | MethodKind::InvokeNativeOptional
      | MethodKind::ExternalAccess(_)
      | MethodKind::ExternalGet(_)
      | MethodKind::ExternalSet(_)
      | MethodKind::ExternalInvoke(_)),
    ) => lower_js_method_expr(name, kind, items, scope, compiled),
    Calcit::Method(field_name, MethodKind::TagAccess) => {
      let target = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      if let Some((field_index, field_ty)) = resolve_struct_field_by_name(&target.ty, field_name.as_ref()) {
        return TypedExpr {
          ty: field_ty,
          kind: TypedExprKind::StructFieldGet {
            target: Box::new(target),
            field: EdnTag(field_name.clone()),
            field_index: Some(field_index),
          },
          location: None,
        };
      }
      if !extract_external_traits_from_type(&target.ty).is_empty() {
        let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(&target.ty, field_name.as_ref()));
        let ty =
          lookup_external_trait_field_type(&target.ty, field_name.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
            target: Box::new(target),
            prop: host_prop,
            optional: false,
          }),
          location: None,
        };
      }
      let ty = match CalcitTypeAnnotation::expand_schema_alias(&target.ty).as_ref() {
        CalcitTypeAnnotation::Map(_, val_ty) => match val_ty.as_ref() {
          CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Dynamic => val_ty.clone(),
          _ => Arc::new(CalcitTypeAnnotation::Nullable(val_ty.clone(), NullableOrigin::Inferred)),
        },
        _ => DYNAMIC_TYPE.clone(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(target),
          method: field_name.clone(),
          args: vec![],
        },
        location: None,
      }
    }
    Calcit::Method(method, MethodKind::Invoke(receiver_hint)) => {
      let mut receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: DYNAMIC_TYPE.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Nil),
        location: None,
      });
      let (mut args, spread_indices, raw_args) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      if spread_indices.is_empty()
        && method.as_ref() == "map"
        && args.len() == 1
        && receiver.ty.resolve_to_fn().is_some()
        && let Some(raw_recv) = items.get(1)
        && let Some(g_sig) = args[0].ty.resolve_to_fn()
      {
        specialize_fn_map_left_callback(raw_recv, &mut receiver, &g_sig, None, scope, compiled);
      }
      let effective_receiver_ty = if !matches!(receiver.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        &receiver.ty
      } else {
        receiver_hint
      };
      if spread_indices.is_empty() {
        specialize_method_hof_callbacks(effective_receiver_ty, method.as_ref(), &raw_args, &mut args, scope, compiled);
        if is_core_js_string_annotation(effective_receiver_ty.as_ref())
          && let Some(js_str_expr) = try_lower_js_string_method_call(method.as_ref(), receiver.clone(), &args)
        {
          return js_str_expr;
        }
      }
      let ty =
        resolve_method_return_type_with_args(effective_receiver_ty, method.as_ref(), &args).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      if !extract_external_traits_from_type(effective_receiver_ty).is_empty() {
        let host_method: Arc<str> = Arc::from(resolve_external_js_property_name(effective_receiver_ty, method.as_ref()));
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(receiver),
            method: host_method,
            args,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
      TypedExpr {
        ty,
        kind: TypedExprKind::CallMethod {
          receiver: Box::new(receiver),
          method: method.clone(),
          args,
        },
        location: None,
      }
    }
    _ => {
      let mut callee = lower_expr(head, scope, compiled);
      if let CalcitTypeAnnotation::StructDef(struct_def) = callee.ty.as_ref() {
        return lower_direct_struct_def_call(struct_def, items, scope, compiled);
      }
      if let CalcitTypeAnnotation::EnumDef(enum_def) = callee.ty.as_ref() {
        return lower_direct_enum_def_call(enum_def, items, scope, compiled);
      }
      let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
      let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
      if let TypedExprKind::Lambda(lambda) = &callee.kind {
        for (arg, param) in args.iter_mut().zip(lambda.params.iter()) {
          if !is_dynamic_expr_type(&param.ty)
            && !param.ty.contains_type_var()
            && !type_has_empty_never_slot(&param.ty)
            && (is_empty_container_expr(arg) || type_has_empty_never_slot(&arg.ty))
          {
            coerce_expr_to_expected_type(arg, &param.ty);
          }
        }
      }
      if matches!(callee.kind, TypedExprKind::Lambda(_)) && args.iter().all(|a| !is_dynamic_expr_type(&a.ty)) {
        let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| a.ty.clone()).collect();
        specialize_callback_expr_arg_inner(head, &mut callee, &arg_tys, None, true, scope, compiled);
      }
      if let Some(fn_sig) = callee.ty.resolve_to_fn() {
        specialize_fn_sig_callbacks(&fn_sig, &raw_args, &mut args, scope, compiled);
      }
      let ty = if let TypedExprKind::Local { sym, idx } = &callee.kind
        && scope.contains_key(&(Arc::from(format!("#never_return:{sym}")), *idx))
      {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        callee
          .ty
          .resolve_to_fn()
          .map(|sig| instantiate_fn_signature_return(&sig, &args))
          .unwrap_or_else(|| DYNAMIC_TYPE.clone())
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::CallDynamic {
          callee: Box::new(callee),
          args,
        },
        location: None,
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
  let mut seen_tags = HashSet::new();
  let raw_pairs: Vec<&Calcit> = items.iter().skip(2).collect();
  let mut all_static = raw_pairs.len().is_multiple_of(2);
  if all_static {
    for pair in raw_pairs.as_chunks::<2>().0 {
      if let Some(field_tag) = extract_tag_from_calcit(pair[0])
        && seen_tags.insert(field_tag.clone())
      {
        fields.push((field_tag, lower_expr(pair[1], scope, compiled)));
      } else {
        all_static = false;
        break;
      }
    }
  }
  if !all_static {
    let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
    let ty = match &struct_def {
      Some(def) if def.generics.is_empty() => Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
      _ => DYNAMIC_TYPE.clone(),
    };
    return TypedExpr {
      ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeStruct,
        args,
      },
      location: None,
    };
  }
  let ty = match &struct_def {
    Some(def) => infer_struct_construct_type(def, &fields),
    None => DYNAMIC_TYPE.clone(),
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::StructConstruct { struct_def, fields },
    location: None,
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
    location: None,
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
    location: None,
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
        location: None,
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
        location: None,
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
    location: None,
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
    location: None,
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
    location: None,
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
    location: None,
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
    location: None,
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
          .and_then(|e| {
            e.find_variant_by_name(tag.ref_str()).or_else(|| {
              if e.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") && e.variants().len() == 1 {
                e.variants().first().filter(|v| v.arity() == pat_xs.len().saturating_sub(1))
              } else {
                None
              }
            })
          })
          .map(|v| v.payload_types());
        let adhoc_hom_payload = enum_def.as_ref().and_then(|e| {
          if e.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum") && e.variants().len() == 1 {
            let hom = infer_homogeneous_type(e.variants()[0].payload_types().iter());
            (!is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never)).then_some(hom)
          } else {
            None
          }
        });
        let mut bindings = Vec::new();
        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          if let Calcit::Local(local) = binding {
            let local_ty = normalize_lexical_type_vars(&local.type_info);
            let ty = if !matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic) && !is_dynamic_expr_type(&local_ty) {
              local_ty
            } else {
              let inferred = variant_payloads
                .and_then(|tys| tys.get(bind_idx).cloned())
                .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&generic_bindings)))
                .or_else(|| adhoc_hom_payload.clone())
                .unwrap_or_else(|| DYNAMIC_TYPE.clone());
              scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), inferred.clone());
              inferred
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

  let ty = if arms.is_empty() {
    Arc::new(CalcitTypeAnnotation::Unit)
  } else {
    let mut iter = arms.iter().map(|arm| &arm.body.ty);
    let mut acc = iter.next().expect("checked non-empty").clone();
    for next_ty in iter {
      acc = merge_branch_never_type_args(&acc, next_ty);
    }
    acc
  };

  TypedExpr {
    ty,
    kind: TypedExprKind::Match {
      scrutinee: Box::new(scrutinee),
      enum_def,
      arms,
    },
    location: None,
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
    location: None,
  });
  let method = items
    .get(2)
    .and_then(extract_tag_from_calcit)
    .unwrap_or_else(|| EdnTag(Arc::from("")));
  let mut receiver = items.get(3).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  let raw_extra: Vec<&Calcit> = items.iter().skip(4).collect();
  let mut args: Vec<TypedExpr> = raw_extra.iter().map(|e| lower_expr(e, scope, compiled)).collect();
  if method.ref_str() == "map"
    && args.len() == 1
    && receiver.ty.resolve_to_fn().is_some()
    && let Some(raw_recv) = items.get(3)
    && let Some(g_sig) = args[0].ty.resolve_to_fn()
  {
    specialize_fn_map_left_callback(raw_recv, &mut receiver, &g_sig, None, scope, compiled);
  }
  specialize_method_hof_callbacks(&receiver.ty, method.ref_str(), &raw_extra, &mut args, scope, compiled);
  let trait_def = items
    .get(1)
    .and_then(|e| resolve_trait_def_from_expr(e, compiled))
    .or_else(|| match trait_ref.ty.as_ref() {
      CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
      _ => None,
    });
  let ty = trait_def
    .as_ref()
    .and_then(|t| lookup_trait_method_return_type_with_args(t, method.ref_str(), &receiver.ty, &args))
    .filter(|t| !is_dynamic_expr_type(t))
    .or_else(|| resolve_method_return_type_with_args(&receiver.ty, method.ref_str(), &args))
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
    location: None,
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
    location: None,
  });
  let Some(trait_def) = items.get(2).and_then(|e| resolve_trait_def_from_expr(e, compiled)) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone())),
    kind: TypedExprKind::DynBox {
      value: Box::new(value),
      trait_def,
    },
    location: None,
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
    location: None,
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
    location: None,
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
    location: None,
  });
  let mut target_ty = items
    .get(2)
    .map(|form| {
      let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[]);
      CalcitTypeAnnotation::normalize_any_downcast_target(&parsed)
    })
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  if let Some(raw_form) = items.get(2) {
    let mut local_types: HashMap<String, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for ((sym, _), bound_ty) in scope.iter() {
      if !raw_type_form_mentions_unqualified_sym(raw_form, sym) {
        continue;
      }
      match bound_ty.as_ref() {
        CalcitTypeAnnotation::StructDef(s) => {
          local_types.insert(sym.to_string(), Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
        }
        CalcitTypeAnnotation::EnumDef(e) => {
          local_types.insert(sym.to_string(), Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
        }
        _ => {}
      }
    }
    if !local_types.is_empty() {
      let cur_ns = CURRENT_LOWERING_NS.with(|slot| slot.borrow().clone());
      target_ty = crate::calcit::type_refs::map_type_references(target_ty, &|ref_name, ref_args| {
        if ref_args.is_empty() {
          let trimmed = ref_name.trim_start_matches('\'');
          let candidate = trimmed
            .rsplit_once('/')
            .and_then(|(ns_part, def_part)| (ns_part == cur_ns.as_ref()).then_some(def_part))
            .unwrap_or(trimmed);
          if let Some(local_ty) = local_types.get(candidate) {
            return local_ty.clone();
          }
        }
        Arc::new(CalcitTypeAnnotation::TypeRef(ref_name.clone(), ref_args))
      });
    }
  }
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
    location: None,
  }
}

fn raw_type_form_mentions_unqualified_sym(form: &Calcit, target_sym: &str) -> bool {
  match form {
    Calcit::Local(loc) => loc.sym.as_ref() == target_sym,
    Calcit::Symbol { sym, .. } => {
      let clean = sym.trim_start_matches('\'');
      !clean.contains('/') && clean == target_sym
    }
    Calcit::List(items) => items.iter().any(|item| raw_type_form_mentions_unqualified_sym(item, target_sym)),
    Calcit::Enum(enum_val) => enum_val
      .extra
      .iter()
      .any(|item| raw_type_form_mentions_unqualified_sym(item, target_sym)),
    _ => false,
  }
}

fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![inner]),
  ))
}

fn core_result_type(ok_ty: Arc<CalcitTypeAnnotation>, err_ty: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Result"),
    Arc::new(vec![ok_ty, err_ty]),
  ))
}

fn wrap_discarded_branch_in_unit(branch: &mut TypedExpr) {
  if matches!(branch.ty.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Unit) {
    return;
  }
  let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
  let taken = std::mem::replace(
    branch,
    TypedExpr {
      ty: unit_ty.clone(),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
  );
  *branch = TypedExpr {
    ty: unit_ty.clone(),
    kind: TypedExprKind::Do(vec![
      taken,
      TypedExpr {
        ty: unit_ty,
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      },
    ]),
    location: None,
  };
}

fn coerce_discarded_statement_expr(expr: &mut TypedExpr) {
  match &mut expr.kind {
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      coerce_discarded_statement_expr(then_branch);
      coerce_discarded_statement_expr(else_branch);
      let branches_heterogeneous = is_dynamic_expr_type(&expr.ty)
        || (!matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
          && !matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
          && then_branch.ty != else_branch.ty);
      if branches_heterogeneous {
        wrap_discarded_branch_in_unit(then_branch);
        wrap_discarded_branch_in_unit(else_branch);
      }
      expr.ty = match (
        matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never),
        matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never),
      ) {
        (true, true) => Arc::new(CalcitTypeAnnotation::Never),
        (true, false) => else_branch.ty.clone(),
        (false, true) => then_branch.ty.clone(),
        (false, false) => then_branch.ty.clone(),
      };
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms.iter_mut() {
        coerce_discarded_statement_expr(&mut arm.body);
      }
      if arms.is_empty() {
        return;
      }
      let mut first_non_never: Option<&Arc<CalcitTypeAnnotation>> = None;
      let mut mismatch = is_dynamic_expr_type(&expr.ty);
      for arm in arms.iter() {
        if !matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never) {
          if let Some(prev) = first_non_never {
            if prev != &arm.body.ty {
              mismatch = true;
            }
          } else {
            first_non_never = Some(&arm.body.ty);
          }
        }
      }
      if mismatch {
        for arm in arms.iter_mut() {
          wrap_discarded_branch_in_unit(&mut arm.body);
        }
        expr.ty = if arms.iter().all(|a| matches!(a.body.ty.as_ref(), CalcitTypeAnnotation::Never)) {
          Arc::new(CalcitTypeAnnotation::Never)
        } else {
          Arc::new(CalcitTypeAnnotation::Unit)
        };
      } else {
        expr.ty = first_non_never.cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
      }
    }
    TypedExprKind::Let { body, .. } | TypedExprKind::Do(body) => {
      coerce_non_tail_statements_to_unit(body);
      if let Some(tail) = body.last_mut() {
        coerce_discarded_statement_expr(tail);
        expr.ty = tail.ty.clone();
      }
    }
    _ => {}
  }
}

fn coerce_non_tail_statements_to_unit(stmts: &mut [TypedExpr]) {
  if stmts.len() >= 2 {
    let non_tail_len = stmts.len() - 1;
    for stmt in &mut stmts[..non_tail_len] {
      coerce_discarded_statement_expr(stmt);
    }
  }
}

fn coerce_expr_to_expected_type(expr: &mut TypedExpr, expected: &Arc<CalcitTypeAnnotation>) {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(expected);
  match &mut expr.kind {
    TypedExprKind::Let { body, .. } => {
      if let Some(tail) = body.last_mut() {
        coerce_expr_to_expected_type(tail, expected);
        if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (!matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Dynamic) && tail.ty.as_ref().is_proven_for(expected.as_ref()))
        {
          expr.ty = tail.ty.clone();
        }
      }
      return;
    }
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last_mut() {
        coerce_expr_to_expected_type(tail, expected);
        if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (!matches!(tail.ty.as_ref(), CalcitTypeAnnotation::Dynamic) && tail.ty.as_ref().is_proven_for(expected.as_ref()))
        {
          expr.ty = tail.ty.clone();
        }
      }
      return;
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      coerce_expr_to_expected_type(then_branch, expected);
      coerce_expr_to_expected_type(else_branch, expected);
      let then_ok = matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
        || (!is_dynamic_expr_type(&then_branch.ty) && then_branch.ty.as_ref().is_proven_for(expected.as_ref()));
      let else_ok = matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
        || (!is_dynamic_expr_type(&else_branch.ty) && else_branch.ty.as_ref().is_proven_for(expected.as_ref()));
      if then_ok && else_ok {
        if then_branch.ty == else_branch.ty {
          expr.ty = then_branch.ty.clone();
        } else if is_dynamic_expr_type(&expr.ty)
          || matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
          || !expr.ty.as_ref().is_proven_for(expected.as_ref())
          || (!matches!(then_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
            && !then_branch.ty.as_ref().is_proven_for(expr.ty.as_ref()))
          || (!matches!(else_branch.ty.as_ref(), CalcitTypeAnnotation::Never)
            && !else_branch.ty.as_ref().is_proven_for(expr.ty.as_ref()))
        {
          expr.ty = expected.clone();
        }
      }
      return;
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms.iter_mut() {
        coerce_expr_to_expected_type(&mut arm.body, expected);
      }
      let all_ok = !arms.is_empty()
        && arms.iter().all(|arm| {
          matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never)
            || (!is_dynamic_expr_type(&arm.body.ty) && arm.body.ty.as_ref().is_proven_for(expected.as_ref()))
        });
      if all_ok
        && (is_dynamic_expr_type(&expr.ty)
          || matches!(expanded.as_ref(), CalcitTypeAnnotation::Tuple(_))
          || !expr.ty.as_ref().is_proven_for(expected.as_ref())
          || arms.iter().any(|arm| {
            !matches!(arm.body.ty.as_ref(), CalcitTypeAnnotation::Never) && !arm.body.ty.as_ref().is_proven_for(expr.ty.as_ref())
          }))
      {
        expr.ty = expected.clone();
      }
      return;
    }
    _ => {}
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Tuple(slots) => match &mut expr.kind {
      TypedExprKind::ListLiteral { elements, .. } if elements.len() == slots.len() => {
        for (el, slot) in elements.iter_mut().zip(slots.iter()) {
          coerce_expr_to_expected_type(el, slot);
        }
        let taken = std::mem::take(elements);
        expr.kind = TypedExprKind::TupleLiteral { elements: taken };
        expr.ty = expected.clone();
      }
      TypedExprKind::TupleLiteral { elements } if elements.len() == slots.len() => {
        for (el, slot) in elements.iter_mut().zip(slots.iter()) {
          coerce_expr_to_expected_type(el, slot);
        }
        expr.ty = expected.clone();
      }
      _ => {}
    },
    CalcitTypeAnnotation::List(elem_expected) => {
      if let TypedExprKind::ListLiteral { elem_ty, elements } = &mut expr.kind {
        if !elements.is_empty() {
          for el in elements.iter_mut() {
            coerce_expr_to_expected_type(el, elem_expected);
          }
          *elem_ty = elem_expected.clone();
          expr.ty = expected.clone();
        } else if !is_dynamic_expr_type(elem_expected) && !elem_expected.contains_type_var() {
          *elem_ty = elem_expected.clone();
          expr.ty = expected.clone();
        }
      }
    }
    CalcitTypeAnnotation::Set(elem_expected) => {
      if let TypedExprKind::SetLiteral { elem_ty, elements } = &mut expr.kind {
        if !elements.is_empty() {
          for el in elements.iter_mut() {
            coerce_expr_to_expected_type(el, elem_expected);
          }
          *elem_ty = elem_expected.clone();
          expr.ty = expected.clone();
        } else if !is_dynamic_expr_type(elem_expected) && !elem_expected.contains_type_var() {
          *elem_ty = elem_expected.clone();
          expr.ty = expected.clone();
        }
      }
    }
    CalcitTypeAnnotation::Map(k_expected, v_expected) => match &mut expr.kind {
      TypedExprKind::MapLiteral { key_ty, val_ty, entries } if !entries.is_empty() => {
        for (k, v) in entries.iter_mut() {
          coerce_expr_to_expected_type(k, k_expected);
          coerce_expr_to_expected_type(v, v_expected);
        }
        *key_ty = k_expected.clone();
        *val_ty = v_expected.clone();
        expr.ty = expected.clone();
      }
      TypedExprKind::MapLiteral { key_ty, val_ty, entries }
        if entries.is_empty()
          && !is_dynamic_expr_type(k_expected)
          && !is_dynamic_expr_type(v_expected)
          && !k_expected.contains_type_var()
          && !v_expected.contains_type_var() =>
      {
        *key_ty = k_expected.clone();
        *val_ty = v_expected.clone();
        expr.ty = expected.clone();
      }
      TypedExprKind::CallMethod { receiver, method, args } if method.as_ref() == "merge" && args.len() == 1 => {
        coerce_expr_to_expected_type(receiver, expected);
        coerce_expr_to_expected_type(&mut args[0], expected);
        if !is_dynamic_expr_type(&receiver.ty)
          && !is_dynamic_expr_type(&args[0].ty)
          && receiver.ty.as_ref().is_proven_for(expected.as_ref())
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMerge,
        args,
      } if args.len() == 2 => {
        coerce_expr_to_expected_type(&mut args[0], expected);
        coerce_expr_to_expected_type(&mut args[1], expected);
        if !is_dynamic_expr_type(&args[0].ty)
          && !is_dynamic_expr_type(&args[1].ty)
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
          && args[1].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == CORE_NS && matches!(callee_def.as_ref(), "merge" | "&merge") && args.len() == 2 => {
        coerce_expr_to_expected_type(&mut args[0], expected);
        coerce_expr_to_expected_type(&mut args[1], expected);
        if !is_dynamic_expr_type(&args[0].ty)
          && !is_dynamic_expr_type(&args[1].ty)
          && args[0].ty.as_ref().is_proven_for(expected.as_ref())
          && args[1].ty.as_ref().is_proven_for(expected.as_ref())
        {
          expr.ty = expected.clone();
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Numeric(refinement) => {
      if let TypedExprKind::Literal(TypedLiteral::Number(n)) = &expr.kind
        && refinement.accepts(*n)
      {
        expr.ty = expected.clone();
      }
    }
    _ => {
      if type_has_empty_never_slot(&expr.ty)
        && !is_dynamic_expr_type(expected)
        && !expected.contains_type_var()
        && !type_has_empty_never_slot(expected)
        && expr.ty.as_ref().is_proven_for(expected.as_ref())
      {
        expr.ty = expected.clone();
      }
      if matches!(&expr.kind, TypedExprKind::MapLiteral { entries, .. } if !entries.is_empty()) {
        // Preserve the named union: expanding its schema can yield the
        // `UnionDef` constructor type rather than its value members.
        try_coerce_map_literal_to_union(expr, expected);
        if expected != &expanded {
          try_coerce_map_literal_to_union(expr, &expanded);
        }
      }
    }
  }
}

fn coerced_trial_expr_is_sound(expr: &TypedExpr, expected: &CalcitTypeAnnotation) -> bool {
  if is_dynamic_expr_type(&expr.ty) || !expr.ty.as_ref().is_proven_for(expected) {
    return false;
  }
  match &expr.kind {
    TypedExprKind::ListLiteral { elem_ty, elements } | TypedExprKind::SetLiteral { elem_ty, elements } => {
      elements.iter().all(|el| coerced_trial_expr_is_sound(el, elem_ty.as_ref()))
    }
    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => entries
      .iter()
      .all(|(k, v)| coerced_trial_expr_is_sound(k, key_ty.as_ref()) && coerced_trial_expr_is_sound(v, val_ty.as_ref())),
    TypedExprKind::TupleLiteral { elements } => {
      let exp = CalcitTypeAnnotation::expand_schema_alias(&expr.ty);
      match exp.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => {
          elements.len() == slots.len()
            && elements
              .iter()
              .zip(slots.iter())
              .all(|(el, slot)| coerced_trial_expr_is_sound(el, slot.as_ref()))
        }
        CalcitTypeAnnotation::List(elem_ty) => elements.iter().all(|el| coerced_trial_expr_is_sound(el, elem_ty.as_ref())),
        _ => true,
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => coerced_trial_expr_is_sound(then_branch, expected) && coerced_trial_expr_is_sound(else_branch, expected),
    TypedExprKind::Let { body, .. } | TypedExprKind::Do(body) => {
      body.last().is_none_or(|tail| coerced_trial_expr_is_sound(tail, expected))
    }
    TypedExprKind::Match { arms, .. } => arms.iter().all(|arm| coerced_trial_expr_is_sound(&arm.body, expected)),
    _ => true,
  }
}

#[inline(never)]
fn try_coerce_map_literal_to_union(expr: &mut TypedExpr, expanded: &Arc<CalcitTypeAnnotation>) {
  let union_def = expanded.resolve_to_union().or_else(|| match expanded.as_ref() {
    CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
      Calcit::UnionDef(u) => Some(u.clone()),
      _ => None,
    },
    _ => None,
  });
  let Some(u) = union_def else {
    return;
  };
  let declaring_ns = u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(ns, _)| ns));
  let mut map_members: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  for m in u.members() {
    let m = if let Some(ns) = declaring_ns {
      qualify_schema_type_refs_in_ns(&m, ns)
    } else {
      m
    };
    let exp_m = CalcitTypeAnnotation::expand_schema_alias(&m);
    if matches!(exp_m.as_ref(), CalcitTypeAnnotation::Map(_, _)) && !map_members.iter().any(|existing| existing == &m) {
      map_members.push(m);
    }
  }
  if map_members.len() == 1 {
    let target_map = map_members.pop().expect("checked len 1");
    let mut trial = Box::new(expr.clone());
    coerce_expr_to_expected_type(&mut trial, &target_map);
    if coerced_trial_expr_is_sound(&trial, target_map.as_ref()) {
      *expr = *trial;
    }
  }
}

fn infer_map_val_type(entries: &[(TypedExpr, TypedExpr)], key_ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let val_ty = infer_homogeneous_type(entries.iter().map(|(_, v)| &v.ty));
  if matches!(val_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && !entries.is_empty()
    && !is_dynamic_expr_type(key_ty)
    && entries.iter().all(|(_, v)| !is_dynamic_expr_type(&v.ty))
  {
    let mut member_forms: Vec<Calcit> = Vec::new();
    for (_, v) in entries {
      extend_branch_join_member_forms(&v.ty, &mut member_forms);
    }
    if member_forms.len() >= 2 {
      let union_def = crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), member_forms);
      let reparsed = union_def.members();
      let all_entries_preserved = entries.iter().all(|(_, v)| {
        if matches!(v.ty.as_ref(), CalcitTypeAnnotation::Never) {
          return true;
        }
        if let CalcitTypeAnnotation::Custom(c) = v.ty.as_ref()
          && let Calcit::UnionDef(inner_u) = c.as_ref()
        {
          let decl_ns = inner_u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
          return inner_u.members().iter().all(|im| {
            let qm = if let Some(ns) = decl_ns {
              qualify_schema_type_refs_in_ns(im, ns)
            } else {
              im.clone()
            };
            reparsed.iter().any(|m| qm.as_ref().is_proven_for(m.as_ref()))
          });
        }
        reparsed.iter().any(|m| v.ty.as_ref().is_proven_for(m.as_ref()))
      });
      if all_entries_preserved {
        return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(union_def)))));
      }
    }
  }
  val_ty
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
      Some(current)
        if !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && current.as_ref().is_proven_for(ty.as_ref())
          && ty.as_ref().is_proven_for(current.as_ref()) => {}
      Some(current)
        if !is_dynamic_expr_type(current)
          && !is_dynamic_expr_type(ty)
          && !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && (!ty.contains_type_var() || type_has_empty_never_slot(current))
          && current.as_ref().is_proven_for(ty.as_ref()) =>
      {
        inferred = Some(ty.clone());
      }
      Some(current)
        if !is_dynamic_expr_type(current)
          && !is_dynamic_expr_type(ty)
          && !matches!(current.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && !matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && (!current.contains_type_var() || type_has_empty_never_slot(ty))
          && ty.as_ref().is_proven_for(current.as_ref()) => {}
      Some(current) => {
        if matches!(current.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Number));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::StructDef(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::StructDef(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::EnumDef(_))
          && matches!(ty.as_ref(), CalcitTypeAnnotation::EnumDef(_))
        {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::Trait(_)) && matches!(ty.as_ref(), CalcitTypeAnnotation::Trait(_)) {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))));
        } else if is_closed_struct_family_member(current) && is_closed_struct_family_member(ty) {
          inferred = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
        } else if is_closed_enum_family_member(current) && is_closed_enum_family_member(ty) {
          inferred = Some(Arc::new(CalcitTypeAnnotation::AnonymousEnum));
        } else if matches!(current.as_ref(), CalcitTypeAnnotation::Nil) && !is_dynamic_expr_type(ty) {
          inferred = Some(match ty.as_ref() {
            CalcitTypeAnnotation::Nullable(_, _) => ty.clone(),
            _ => Arc::new(CalcitTypeAnnotation::Nullable(ty.clone(), NullableOrigin::Inferred)),
          });
        } else if matches!(ty.as_ref(), CalcitTypeAnnotation::Nil) && !is_dynamic_expr_type(current) {
          inferred = Some(match current.as_ref() {
            CalcitTypeAnnotation::Nullable(_, _) => current.clone(),
            _ => Arc::new(CalcitTypeAnnotation::Nullable(current.clone(), NullableOrigin::Inferred)),
          });
        } else if let CalcitTypeAnnotation::Nullable(inner, _) = current.as_ref()
          && !is_dynamic_expr_type(inner)
          && !is_dynamic_expr_type(ty)
          && ty.as_ref().is_proven_for(inner.as_ref())
        {
          // Keep current Nullable(inner)
        } else if let CalcitTypeAnnotation::Nullable(inner, _) = ty.as_ref()
          && !is_dynamic_expr_type(inner)
          && !is_dynamic_expr_type(current)
          && current.as_ref().is_proven_for(inner.as_ref())
        {
          inferred = Some(ty.clone());
        } else if let (CalcitTypeAnnotation::Tuple(a_slots), CalcitTypeAnnotation::Tuple(b_slots)) = (current.as_ref(), ty.as_ref())
          && a_slots.len() == b_slots.len()
        {
          let mut joined_slots = Vec::with_capacity(a_slots.len());
          let mut ok = true;
          for (sa, sb) in a_slots.iter().zip(b_slots.iter()) {
            let j = infer_homogeneous_type([sa, sb].into_iter());
            if is_dynamic_expr_type(&j) {
              ok = false;
              break;
            }
            joined_slots.push(j);
          }
          if ok {
            inferred = Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(joined_slots))));
          } else {
            return DYNAMIC_TYPE.clone();
          }
        } else {
          return DYNAMIC_TYPE.clone();
        }
      }
    }
  }
  inferred.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
}

fn is_closed_struct_family_member(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Custom(inner) if matches!(inner.as_ref(), Calcit::Tag(t) if t.ref_str() == "struct")) {
    return true;
  }
  ty.resolve_to_struct().is_some() && !is_dynamic_expr_type(ty)
}

fn is_closed_enum_family_member(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if matches!(ty.as_ref(), CalcitTypeAnnotation::AnonymousEnum) {
    return true;
  }
  ty.resolve_to_enum().is_some() && !is_dynamic_expr_type(ty)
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
  let mut present_generics: HashSet<Arc<str>> = HashSet::new();
  if let Some(var_def) = enum_def.find_variant_by_name(variant.ref_str()) {
    for (expected_ty, payload) in var_def.payload_types().iter().zip(payloads.iter()) {
      collect_type_var_names_in_template(expected_ty, &mut present_generics);
      collect_type_var_bindings(expected_ty, &payload.ty, &mut bindings);
    }
  }
  let applied_args: Vec<Arc<CalcitTypeAnnotation>> = enum_def
    .generics()
    .iter()
    .map(|g| {
      bindings.get(g).cloned().unwrap_or_else(|| {
        let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
        if present_generics.contains(g) || present_generics.contains(bare) {
          DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      })
    })
    .collect();
  Arc::new(CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(applied_args)))
}

fn collect_type_var_names_in_template(template: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  match template {
    CalcitTypeAnnotation::TypeVar(name) => {
      out.insert(name.clone());
      let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      out.insert(Arc::from(bare));
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => collect_type_var_names_in_template(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_type_var_names_in_template(k, out);
      collect_type_var_names_in_template(v, out);
    }
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => {
      for item in items.iter() {
        collect_type_var_names_in_template(item, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for arg in &sig.arg_types {
        collect_type_var_names_in_template(arg, out);
      }
      if let Some(rest) = &sig.rest_type {
        collect_type_var_names_in_template(rest, out);
      }
      collect_type_var_names_in_template(&sig.return_type, out);
    }
    _ => {}
  }
}

fn collect_type_var_bindings(
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  let expanded_actual = CalcitTypeAnnotation::expand_schema_alias(actual);
  match template {
    CalcitTypeAnnotation::TypeVar(name) => {
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return;
      }
      let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
      let bare_key: Arc<str> = Arc::from(bare);
      let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
      for key in [name.clone(), bare_key, ticked_key] {
        match bindings.get(&key) {
          None => {
            bindings.insert(key, actual.clone());
          }
          Some(existing) => {
            let merged = merge_branch_never_type_args(existing, actual);
            bindings.insert(key, merged);
          }
        }
      }
    }
    CalcitTypeAnnotation::List(inner_t) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::List(inner_a) => {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        if let Some(hom) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          collect_type_var_bindings(inner_t, hom, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Set(inner_t) => {
      if let CalcitTypeAnnotation::Set(inner_a) = expanded_actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Map(k_t, v_t) => {
      if let CalcitTypeAnnotation::Map(k_a, v_a) = expanded_actual.as_ref() {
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
    CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args) => match actual.as_ref() {
      CalcitTypeAnnotation::Enum(_, a_args) | CalcitTypeAnnotation::TypeRef(_, a_args) => {
        for (t, a) in t_args.iter().zip(a_args.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
      CalcitTypeAnnotation::EnumValue(_) => {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        for t in t_args.iter() {
          collect_type_var_bindings(t, &never, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Ref(inner_t, _) => {
      if let CalcitTypeAnnotation::Ref(inner_a, _) = expanded_actual.as_ref() {
        collect_type_var_bindings(inner_t, inner_a, bindings);
      }
    }
    CalcitTypeAnnotation::Nullable(inner_t, _) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::Nullable(inner_a, _) => collect_type_var_bindings(inner_t, inner_a, bindings),
      _ => collect_type_var_bindings(inner_t, &expanded_actual, bindings),
    },
    CalcitTypeAnnotation::Tuple(t_slots) => match expanded_actual.as_ref() {
      CalcitTypeAnnotation::Tuple(a_slots) => {
        for (t, a) in t_slots.iter().zip(a_slots.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
      }
      CalcitTypeAnnotation::List(elem_a) => {
        for t in t_slots.iter() {
          collect_type_var_bindings(t, elem_a, bindings);
        }
      }
      _ => {}
    },
    CalcitTypeAnnotation::Fn(t_fn) => {
      if let Some(a_fn) = actual.resolve_to_fn() {
        for (t, a) in t_fn.arg_types.iter().zip(a_fn.arg_types.iter()) {
          collect_type_var_bindings(t, a, bindings);
        }
        collect_type_var_bindings(&t_fn.return_type, &a_fn.return_type, bindings);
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
  let raw_field_ty = if let Some((declaring_ns, _)) = struct_def.definition_ref.as_deref().and_then(|r| r.rsplit_once('/')) {
    qualify_schema_type_refs_in_ns(&raw_field_ty, declaring_ns)
  } else {
    raw_field_ty
  };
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

fn lookup_trait_method_return_type_with_args(
  trait_def: &CalcitTrait,
  method_name: &str,
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  let method_ty = lookup_trait_method_type(trait_def, method_name)?;
  let fn_sig = method_ty.resolve_to_fn()?;
  let mut bindings = HashMap::new();
  bindings.insert(Arc::from("Self"), receiver_ty.clone());
  bindings.insert(Arc::from("'Self"), receiver_ty.clone());
  if let Some(recv_param_ty) = fn_sig.arg_types.first() {
    collect_type_var_bindings(recv_param_ty, receiver_ty, &mut bindings);
  }
  for (param_ty, arg_expr) in fn_sig.arg_types.iter().skip(1).zip(args.iter()) {
    collect_type_var_bindings(param_ty, &arg_expr.ty, &mut bindings);
  }
  Some(fn_sig.return_type.substitute_type_vars(&bindings))
}

fn resolve_method_return_type_for_trait_args(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  match receiver_ty.as_ref() {
    CalcitTypeAnnotation::DynTrait(trait_def) | CalcitTypeAnnotation::Trait(trait_def) => {
      lookup_trait_method_return_type_with_args(trait_def, method_name, receiver_ty, args)
    }
    CalcitTypeAnnotation::TraitSet(traits) => traits
      .iter()
      .find_map(|t| lookup_trait_method_return_type_with_args(t, method_name, receiver_ty, args)),
    _ => {
      let ext_traits = extract_external_traits_from_type(receiver_ty.as_ref());
      if !ext_traits.is_empty() {
        return ext_traits
          .iter()
          .find_map(|t| lookup_trait_method_return_type_with_args(t, method_name, receiver_ty, args));
      }
      if let Some((trait_def, _)) = receiver_ty.resolve_to_source_trait_with_ref() {
        return lookup_trait_method_return_type_with_args(&trait_def, method_name, receiver_ty, args);
      }
      let expanded = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
      if !Arc::ptr_eq(&expanded, receiver_ty) && expanded.as_ref() != receiver_ty.as_ref() {
        return resolve_method_return_type_for_trait_args(&expanded, method_name, args);
      }
      let impls: Vec<Arc<CalcitImpl>> = if let Some(s) = receiver_ty.resolve_to_struct() {
        s.impls
      } else {
        receiver_ty.resolve_to_enum()?.impls
      };
      for imp in impls {
        if let Some(origin) = imp.origin()
          && let Some(ret) = lookup_trait_method_return_type_with_args(origin, method_name, receiver_ty, args)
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

fn resolve_method_return_type_with_args(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(ret) = resolve_method_return_type_for_trait_args(receiver_ty, method_name, args)
    && !matches!(ret.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
    && !ret.contains_type_var()
  {
    return Some(normalize_lexical_type_vars(&ret));
  }
  if let Some(builtin) = infer_builtin_receiver_method_return_type(receiver_ty, method_name, args) {
    return Some(normalize_lexical_type_vars(&builtin));
  }
  resolve_method_return_type_for_trait_args(receiver_ty, method_name, args).map(|r| normalize_lexical_type_vars(&r))
}

fn infer_builtin_receiver_method_return_type(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  let expanded_recv = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
  match (expanded_recv.as_ref(), method_name) {
    (CalcitTypeAnnotation::Ref(inner, _), "deref") => Some(inner.clone()),
    (_, "count" | "len" | "utf8-byte-count") => Some(Arc::new(CalcitTypeAnnotation::Number)),
    (
      _,
      "empty?" | "blank?" | "includes?" | "contains?" | "contains-key?" | "contains-value?" | "contains-index?" | "contains-field?"
      | "starts-with?" | "ends-with?" | "some?" | "none?" | "ok?" | "err?",
    ) => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    (_, "to-string" | "trim" | "escape" | "pad-left" | "pad-right") => Some(Arc::new(CalcitTypeAnnotation::String)),
    (CalcitTypeAnnotation::String, "replace" | "rest" | "slice" | "strip-prefix" | "strip-suffix") => {
      Some(Arc::new(CalcitTypeAnnotation::String))
    }
    (CalcitTypeAnnotation::String, "split" | "split-lines") => {
      Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))))
    }
    (CalcitTypeAnnotation::String, "first" | "last" | "nth" | "get") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
    (CalcitTypeAnnotation::String, "find-index") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    (CalcitTypeAnnotation::String, "parse-float") => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    (CalcitTypeAnnotation::String, "to-utf8-bytes") => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    (CalcitTypeAnnotation::Buffer, "to-utf8") => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    (CalcitTypeAnnotation::CirruQuote, "to-list") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::List(Arc::new(
      CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/CirruNode"), Arc::new(vec![])),
    ))))),
    (CalcitTypeAnnotation::CirruQuote, "leaf-text") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
    (CalcitTypeAnnotation::CirruQuote, "list?" | "leaf?") => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    (CalcitTypeAnnotation::Fn(f_sig), "map") => {
      let g_sig = args.first()?.ty.resolve_to_fn()?;
      Some(compose_fn_map_signature(f_sig, &g_sig))
    }
    (CalcitTypeAnnotation::Fn(_), "mappend") => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::List(elem), "first" | "last" | "nth" | "get" | "find") => Some(core_option_type(elem.clone())),
    (CalcitTypeAnnotation::List(_), "find-index" | "index-of") => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    (CalcitTypeAnnotation::List(_), "join-string" | "join-str") => Some(Arc::new(CalcitTypeAnnotation::String)),
    (
      CalcitTypeAnnotation::List(_),
      "rest" | "butlast" | "reverse" | "slice" | "append" | "prepend" | "concat" | "assoc" | "assoc-before" | "assoc-after" | "dissoc"
      | "distinct" | "sort" | "filter" | "intersperse" | "interpose" | "take" | "take-last" | "drop" | "to-list",
    ) => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::List(elem), "to-set") => Some(Arc::new(CalcitTypeAnnotation::Set(elem.clone()))),
    (CalcitTypeAnnotation::List(elem), "group-by") => {
      let key_ty = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Map(
        key_ty,
        Arc::new(CalcitTypeAnnotation::List(elem.clone())),
      )))
    }
    (CalcitTypeAnnotation::List(_), "map" | "map-indexed") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    (CalcitTypeAnnotation::Tuple(slots), "map" | "map-indexed") if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![out; slots.len()]))))
    }
    (CalcitTypeAnnotation::List(_), "apply") => {
      let fs_ty = CalcitTypeAnnotation::expand_schema_alias(&args.first()?.ty);
      if let CalcitTypeAnnotation::List(fn_ty) = fs_ty.as_ref() {
        let out = fn_ty.resolve_to_fn().map(|sig| sig.return_type.clone())?;
        Some(Arc::new(CalcitTypeAnnotation::List(out)))
      } else {
        None
      }
    }
    (CalcitTypeAnnotation::List(_), "fold" | "foldl" | "reduce") => args.first().map(|init| init.ty.clone()),
    (CalcitTypeAnnotation::List(_), "each") => Some(Arc::new(CalcitTypeAnnotation::Unit)),
    (CalcitTypeAnnotation::Set(_), "include" | "exclude" | "union" | "difference" | "intersection" | "filter" | "to-set") => {
      Some(receiver_ty.clone())
    }
    (CalcitTypeAnnotation::Set(elem), "to-list") => Some(Arc::new(CalcitTypeAnnotation::List(elem.clone()))),
    (CalcitTypeAnnotation::Set(_), "map") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::Set(out)))
    }
    (CalcitTypeAnnotation::Map(_, val), "get") => Some(core_option_type(val.clone())),
    (CalcitTypeAnnotation::Map(_, _), "assoc" | "dissoc" | "merge" | "filter" | "to-map") => Some(receiver_ty.clone()),
    (CalcitTypeAnnotation::Map(k, _), "keys") => Some(Arc::new(CalcitTypeAnnotation::Set(k.clone()))),
    (CalcitTypeAnnotation::Map(_, v), "vals" | "values") => Some(Arc::new(CalcitTypeAnnotation::List(v.clone()))),
    (CalcitTypeAnnotation::Map(_, v), "distinct-values") => Some(Arc::new(CalcitTypeAnnotation::Set(v.clone()))),
    (CalcitTypeAnnotation::Map(k, v), "to-list") => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
      Arc::new(vec![k.clone(), v.clone()]),
    ))))),
    (CalcitTypeAnnotation::Map(k, v), "to-pairs") => Some(Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(
      Arc::new(vec![k.clone(), v.clone()]),
    ))))),
    (CalcitTypeAnnotation::Map(_, _), "map-list") => {
      let out = args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| sig.return_type.clone())?;
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    _ => infer_option_or_result_method_return_type(receiver_ty.as_ref(), method_name, args)
      .or_else(|| infer_option_or_result_method_return_type(expanded_recv.as_ref(), method_name, args)),
  }
}

fn js_host_type_for_global(name: &str) -> Arc<CalcitTypeAnnotation> {
  if name == "globalThis" {
    Arc::new(CalcitTypeAnnotation::JsObject)
  } else {
    js_nullish_host_type()
  }
}

fn js_nullish_host_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Nullable(
    Arc::new(CalcitTypeAnnotation::JsObject),
    NullableOrigin::JsHost,
  ))
}

fn core_js_string_type(compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  let import = CalcitImport {
    ns: Arc::from(CORE_NS),
    def: Arc::from("JsString"),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(CORE_NS) }),
    def_id: None,
  };
  match lookup_import_type(&import, compiled).as_ref() {
    CalcitTypeAnnotation::StructDef(def) => Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
    _ => Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsString"), Arc::new(vec![]))),
  }
}

fn core_js_callable_type(compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  let import = CalcitImport {
    ns: Arc::from(CORE_NS),
    def: Arc::from("JsCallable"),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(CORE_NS) }),
    def_id: None,
  };
  match lookup_import_type(&import, compiled).as_ref() {
    CalcitTypeAnnotation::StructDef(def) => Arc::new(CalcitTypeAnnotation::StructValue(def.clone())),
    _ => Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsCallable"), Arc::new(vec![]))),
  }
}

fn is_core_js_string_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      matches!(name.trim_start_matches('\''), "JsString" | "calcit.core/JsString")
    }
    CalcitTypeAnnotation::Trait(trait_def) => trait_def.definition_ref.as_deref() == Some("calcit.core/JsStringOps"),
    _ => ty
      .resolve_to_struct()
      .is_some_and(|s| s.definition_ref.as_deref() == Some("calcit.core/JsString") || s.name.ref_str() == "JsString"),
  }
}

fn lower_js_module_import_ref(import: &CalcitImport) -> Option<TypedExpr> {
  let raw_ns = import.ns.as_ref();
  match import.info.as_ref() {
    ImportInfo::JsDefault { alias, .. } => {
      let specifier = raw_ns.strip_prefix(['|', '"']).unwrap_or(raw_ns);
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Default,
          alias: alias.clone(),
        }),
        location: None,
      })
    }
    ImportInfo::NsAs { alias, .. } if raw_ns.starts_with(['|', '"']) => {
      let specifier = &raw_ns[1..];
      let ns_mod = TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Namespace,
          alias: alias.clone(),
        }),
        location: None,
      };
      if import.def.is_empty() {
        Some(ns_mod)
      } else {
        Some(TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
            target: Box::new(ns_mod),
            prop: import.def.clone(),
            optional: false,
          }),
          location: None,
        })
      }
    }
    ImportInfo::NsReferDef { .. } if raw_ns.starts_with(['|', '"']) => {
      let specifier = &raw_ns[1..];
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ModuleImport {
          specifier: Arc::from(specifier),
          binding: TypedJsImportedBinding::Named(import.def.clone()),
          alias: import.def.clone(),
        }),
        location: None,
      })
    }
    _ => None,
  }
}

fn lower_try_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let body_expr = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  let mut handler_expr = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  if let Some(raw_handler) = items.get(2) {
    let string_ty = Arc::new(CalcitTypeAnnotation::String);
    specialize_callback_expr_arg(raw_handler, &mut handler_expr, &[string_ty], None, scope, compiled);
  }
  let handler_ret_ty = handler_expr
    .ty
    .resolve_to_fn()
    .map(|sig| sig.return_type.clone())
    .unwrap_or_else(|| body_expr.ty.clone());
  let joined_ty = if matches!(body_expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
    handler_ret_ty
  } else if matches!(handler_ret_ty.as_ref(), CalcitTypeAnnotation::Never) {
    body_expr.ty.clone()
  } else {
    let merged = merge_branch_never_type_args(&body_expr.ty, &handler_ret_ty);
    if matches!(merged.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !is_dynamic_expr_type(&body_expr.ty)
      && !is_dynamic_expr_type(&handler_ret_ty)
    {
      let mut join_forms = Vec::new();
      extend_branch_join_member_forms(&body_expr.ty, &mut join_forms);
      extend_branch_join_member_forms(&handler_ret_ty, &mut join_forms);
      Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(Arc::new(
        crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), join_forms),
      )))))
    } else {
      merged
    }
  };
  let is_body_async = expr_has_direct_await(&body_expr);
  let body_thunk_fn = TypedFn {
    params: vec![],
    rest_param: None,
    return_ty: body_expr.ty.clone(),
    body: vec![body_expr],
    export_kind: TypedExportKind::Normal,
    is_async: is_body_async,
  };
  let body_thunk = TypedExpr {
    ty: fn_type_from_typed_fn(&body_thunk_fn),
    kind: TypedExprKind::Lambda(body_thunk_fn),
    location: None,
  };
  TypedExpr {
    ty: joined_ty,
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("&try-catch"),
      args: vec![body_thunk, handler_expr],
    },
    location: None,
  }
}

fn lower_js_cast_expr(
  is_try: bool,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let value = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::JsObject),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  if let Some(trait_def) = items.get(2).and_then(|e| resolve_trait_def_from_expr(e, compiled)) {
    let (required_fields, required_methods) = collect_external_trait_host_members(&trait_def);
    let trait_label: Arc<str> = Arc::from(trait_def.origin_label());
    let trait_ty = Arc::new(CalcitTypeAnnotation::Trait(trait_def.clone()));
    return if is_try {
      TypedExpr {
        ty: core_option_type(trait_ty),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJsCast {
          value: Box::new(value),
          trait_def,
          trait_label,
          required_fields,
          required_methods,
        }),
        location: None,
      }
    } else {
      TypedExpr {
        ty: trait_ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCast {
          value: Box::new(value),
          trait_def,
          trait_label,
          required_fields,
          required_methods,
        }),
        location: None,
      }
    };
  }
  if let Some(type_form) = items.get(2) {
    let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
      .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
      .and_then(Result::ok);
    let parsed = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(type_form), &[]);
    if matches!(parsed.as_ref(), CalcitTypeAnnotation::Fn(_)) {
      let lowering_ns = current_lowering_ns();
      let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
      let qualified = qualify_schema_type_refs_in_ns(&parsed, default_ns);
      if let CalcitTypeAnnotation::Fn(fn_sig) = qualified.as_ref() {
        let fn_ty = qualified.clone();
        let sig_label: Arc<str> = Arc::from(fn_ty.to_brief_string());
        let ty = if is_try { core_option_type(fn_ty) } else { fn_ty };
        return TypedExpr {
          ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCastFn {
            value: Box::new(value),
            fn_sig: fn_sig.clone(),
            sig_label,
            is_try,
          }),
          location: None,
        };
      }
    }
  }
  TypedExpr {
    ty: DYNAMIC_TYPE.clone(),
    kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
    location: None,
  }
}

fn lower_try_js_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let body_expr = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  let is_async = expr_has_direct_await(&body_expr);
  let ty = core_result_type(body_expr.ty.clone(), Arc::new(CalcitTypeAnnotation::String));
  TypedExpr {
    ty,
    kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs {
      body: Box::new(body_expr),
      is_async,
    }),
    location: None,
  }
}

fn collect_external_trait_host_members(trait_def: &Arc<CalcitTrait>) -> (Vec<Arc<str>>, Vec<Arc<str>>) {
  let mut fields = BTreeSet::new();
  let mut methods = BTreeSet::new();
  let reachable = trait_def.normalized_reachable_traits().unwrap_or_else(|_| vec![trait_def.clone()]);
  for required in reachable {
    let hint = Arc::new(CalcitTypeAnnotation::Trait(required.clone()));
    for (member, kind) in required.methods.iter().zip(required.member_kinds.iter()) {
      let host_name: Arc<str> = Arc::from(resolve_external_js_property_name(&hint, member.ref_str()));
      match kind {
        CalcitTraitMemberKind::Field => {
          fields.insert(host_name);
        }
        CalcitTraitMemberKind::Method => {
          methods.insert(host_name);
        }
      }
    }
  }
  (fields.into_iter().collect(), methods.into_iter().collect())
}

fn extract_external_traits_from_type(hint: &CalcitTypeAnnotation) -> Vec<Arc<CalcitTrait>> {
  match hint {
    CalcitTypeAnnotation::Trait(t)
      if t
        .definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/'))
        .and_then(|(ns, def)| program::lookup_def_ffi(ns, def))
        .is_some_and(|ffi| crate::snapshot::ffi_metadata_is_external_object(&ffi)) =>
    {
      vec![t.clone()]
    }
    CalcitTypeAnnotation::TraitSet(ts) => ts
      .iter()
      .filter(|t| {
        t.definition_ref
          .as_deref()
          .and_then(|r| r.rsplit_once('/'))
          .and_then(|(ns, def)| program::lookup_def_ffi(ns, def))
          .is_some_and(|ffi| crate::snapshot::ffi_metadata_is_external_object(&ffi))
      })
      .cloned()
      .collect(),
    CalcitTypeAnnotation::Nullable(inner, _) => extract_external_traits_from_type(inner),
    other => other
      .resolve_to_external_object_trait_with_ref()
      .map(|(t, _)| vec![t])
      .unwrap_or_default(),
  }
}

fn resolve_external_js_property_name(type_hint: &Arc<CalcitTypeAnnotation>, name: &str) -> String {
  let base_traits = extract_external_traits_from_type(type_hint.as_ref());
  let reachable: Vec<Arc<CalcitTrait>> = base_traits
    .iter()
    .flat_map(|t| t.normalized_reachable_traits().unwrap_or_else(|_| vec![t.clone()]))
    .collect();
  for trait_def in reachable.iter().rev() {
    let Some(def_ref) = trait_def.definition_ref.as_deref() else {
      continue;
    };
    let Some((ns, def)) = def_ref.rsplit_once('/') else {
      continue;
    };
    let Some(ffi) = program::lookup_def_ffi(ns, def) else {
      continue;
    };
    let names = match ffi {
      cirru_edn::Edn::Struct(value) => value.pairs.iter().find(|(key, _)| key.ref_str() == "names").map(|(_, v)| v.clone()),
      cirru_edn::Edn::Map(value) => value.get(&cirru_edn::Edn::Tag(EdnTag::new("names"))).cloned(),
      _ => None,
    };
    if let Some(cirru_edn::Edn::Map(map)) = names
      && let Some(mapped) = map.get(&cirru_edn::Edn::Tag(EdnTag::new(name)))
    {
      match mapped {
        cirru_edn::Edn::Str(v) | cirru_edn::Edn::Symbol(v) => return v.to_string(),
        cirru_edn::Edn::Tag(v) => return v.ref_str().to_owned(),
        _ => {}
      }
    }
  }
  default_external_js_member_name(name)
}

fn default_external_js_member_name(name: &str) -> String {
  let original_name = name;
  let trimmed = name.trim_end_matches(['?', '!']);
  let mut output = String::with_capacity(trimmed.len());
  let mut upper_next = false;
  for ch in trimmed.chars() {
    if ch == '-' {
      upper_next = true;
    } else if upper_next {
      output.extend(ch.to_uppercase());
      upper_next = false;
    } else {
      output.push(ch);
    }
  }
  if output.is_empty() { original_name.to_owned() } else { output }
}

fn lookup_external_trait_field_type(hint: &CalcitTypeAnnotation, field_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let traits = extract_external_traits_from_type(hint);
  if traits.is_empty() {
    return None;
  }
  for trait_def in traits {
    let reachable = trait_def.normalized_reachable_traits().unwrap_or_else(|_| vec![trait_def.clone()]);
    for req in reachable {
      for ((member, kind), ty) in req.methods.iter().zip(req.member_kinds.iter()).zip(req.method_types.iter()) {
        if *kind == CalcitTraitMemberKind::Field && member.ref_str() == field_name {
          return Some(ty.clone());
        }
      }
    }
  }
  None
}

fn lower_js_method_expr(
  name: &Arc<str>,
  kind: &MethodKind,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let receiver = items.get(1).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::JsObject),
    kind: TypedExprKind::Literal(TypedLiteral::Nil),
    location: None,
  });
  match kind {
    MethodKind::Access | MethodKind::AccessOptional => {
      let optional = matches!(kind, MethodKind::AccessOptional);
      let field_ty = lookup_external_trait_field_type(receiver.ty.as_ref(), name.as_ref());
      let ty = match (field_ty, optional) {
        (Some(ft), true) => Arc::new(CalcitTypeAnnotation::Nullable(ft, NullableOrigin::Inferred)),
        (Some(ft), false) => ft,
        (None, _) => js_nullish_host_type(),
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
          target: Box::new(receiver),
          prop: name.clone(),
          optional,
        }),
        location: None,
      }
    }
    MethodKind::ExternalAccess(type_hint) | MethodKind::ExternalGet(type_hint) => {
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let base_field_ty = lookup_external_trait_field_type(effective_ty.as_ref(), name.as_ref())
        .or_else(|| lookup_external_trait_field_type(type_hint.as_ref(), name.as_ref()))
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
      let ty = if matches!(kind, MethodKind::ExternalGet(_)) {
        Arc::new(CalcitTypeAnnotation::Nullable(base_field_ty, NullableOrigin::JsHost))
      } else {
        base_field_ty
      };
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropGet {
          target: Box::new(receiver),
          prop: host_prop,
          optional: false,
        }),
        location: None,
      }
    }
    MethodKind::ExternalSet(type_hint) => {
      let value = items.get(2).map(|e| lower_expr(e, scope, compiled)).unwrap_or_else(|| TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Unit),
        kind: TypedExprKind::Literal(TypedLiteral::Unit),
        location: None,
      });
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_prop: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let ty = value.ty.clone();
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::PropSet {
          target: Box::new(receiver),
          prop: host_prop,
          value: Box::new(value),
        }),
        location: None,
      }
    }
    MethodKind::InvokeNative | MethodKind::InvokeNativeOptional => {
      let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(receiver),
          method: name.clone(),
          args,
          spread_indices,
          optional: matches!(kind, MethodKind::InvokeNativeOptional),
        }),
        location: None,
      }
    }
    MethodKind::ExternalInvoke(type_hint) => {
      let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
      let effective_ty = if !extract_external_traits_from_type(&receiver.ty).is_empty() {
        &receiver.ty
      } else {
        type_hint
      };
      let host_method: Arc<str> = Arc::from(resolve_external_js_property_name(effective_ty, name.as_ref()));
      let ty = resolve_method_return_type_for_trait_args(effective_ty, name.as_ref(), &args)
        .or_else(|| resolve_method_return_type_for_trait_args(type_hint, name.as_ref(), &args))
        .map(|r| normalize_lexical_type_vars(&r))
        .unwrap_or_else(js_nullish_host_type);
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(receiver),
          method: host_method,
          args,
          spread_indices,
          optional: false,
        }),
        location: None,
      }
    }
    _ => unreachable!("non-JS method kind passed to lower_js_method_expr"),
  }
}

fn lower_js_proc_expr(
  proc: CalcitProc,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let args: Vec<TypedExpr> = items.iter().skip(1).map(|e| lower_expr(e, scope, compiled)).collect();
  let unit_fallback = || TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::Unit),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  };
  let take = |idx: usize| -> TypedExpr { args.get(idx).cloned().unwrap_or_else(unit_fallback) };
  match proc {
    CalcitProc::NativeJsStrCheck => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCheck(Box::new(take(0)))),
      location: None,
    },
    CalcitProc::NativeJsStrToUpperCase => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToUpperCase {
        value: Box::new(take(0)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrToLowerCase => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToLowerCase {
        value: Box::new(take(0)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrReplace => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplace {
        value: Box::new(take(0)),
        pattern: Box::new(take(1)),
        replacement: Box::new(take(2)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrReplaceRegex => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplaceRegex {
        value: Box::new(take(0)),
        regex: Box::new(take(1)),
        callback: Box::new(take(2)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsStrCharCodeAt => TypedExpr {
      ty: core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCharCodeAt {
        value: Box::new(take(0)),
        index: Box::new(take(1)),
        unwrap_js_string: false,
      }),
      location: None,
    },
    CalcitProc::NativeJsCallableCheck => TypedExpr {
      ty: core_js_callable_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCallableCheck(Box::new(take(0)))),
      location: None,
    },
    _ => unreachable!("non-JS proc passed to lower_js_proc_expr"),
  }
}

fn try_lower_js_string_method_call(method: &str, receiver: TypedExpr, args: &[TypedExpr]) -> Option<TypedExpr> {
  match (method, args) {
    ("to-upper-case", []) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToUpperCase {
        value: Box::new(receiver),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("to-lower-case", []) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrToLowerCase {
        value: Box::new(receiver),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("replace", [pattern, replacement]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplace {
        value: Box::new(receiver),
        pattern: Box::new(pattern.clone()),
        replacement: Box::new(replacement.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("replace-regex", [regex, callback]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrReplaceRegex {
        value: Box::new(receiver),
        regex: Box::new(regex.clone()),
        callback: Box::new(callback.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    ("char-code-at", [index]) => Some(TypedExpr {
      ty: core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStrCharCodeAt {
        value: Box::new(receiver),
        index: Box::new(index.clone()),
        unwrap_js_string: true,
      }),
      location: None,
    }),
    _ => None,
  }
}

fn awaited_type(inner_ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if let CalcitTypeAnnotation::TypeRef(name, args) = inner_ty.as_ref()
    && name.as_ref() == "calcit.core/$AsyncInvocation"
    && args.len() == 1
  {
    return args[0].clone();
  }
  if matches!(inner_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
    js_nullish_host_type()
  } else {
    inner_ty.clone()
  }
}

fn promise_executor_fn_types() -> Vec<Arc<CalcitTypeAnnotation>> {
  let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let resolver_sig = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![Arc::from("T")]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![t_var],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })));
  vec![resolver_sig.clone(), resolver_sig]
}

fn try_lower_core_js_ffi_import_call(
  import: &CalcitImport,
  items: &CalcitList,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  if import.ns.as_ref() != CORE_NS && import.ns.as_ref() != crate::ffi_boundary::JS_FFI_NS {
    return None;
  }
  if is_js_host_syntax_symbol(import.def.as_ref()) {
    return Some(lower_js_syntax_symbol_call_with_args(
      import.def.as_ref(),
      items,
      raw_args,
      args,
      scope,
      compiled,
    ));
  }
  match (import.def.as_ref(), &args[..]) {
    ("js-string", [s]) => Some(TypedExpr {
      ty: core_js_string_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsStringNew(Box::new(s.clone()))),
      location: None,
    }),
    ("js-string:to-upper-case", [recv]) => try_lower_js_string_method_call("to-upper-case", recv.clone(), &[]),
    ("js-string:to-lower-case", [recv]) => try_lower_js_string_method_call("to-lower-case", recv.clone(), &[]),
    ("js-string:replace", [recv, pat, rep]) => try_lower_js_string_method_call("replace", recv.clone(), &[pat.clone(), rep.clone()]),
    ("js-string:replace-regex", [recv, re, cb]) => {
      try_lower_js_string_method_call("replace-regex", recv.clone(), &[re.clone(), cb.clone()])
    }
    ("js-string:char-code-at", [recv, idx]) => try_lower_js_string_method_call("char-code-at", recv.clone(), std::slice::from_ref(idx)),
    ("js-callable", [val]) => Some(TypedExpr {
      ty: core_js_callable_type(compiled),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::JsCallableCheck(Box::new(val.clone()))),
      location: None,
    }),
    ("js-nullish?", [val]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishCheck {
        value: Box::new(val.clone()),
        negate: false,
      }),
      location: None,
    }),
    ("js-present?", [val]) => Some(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishCheck {
        value: Box::new(val.clone()),
        negate: true,
      }),
      location: None,
    }),
    ("js-nullish->option", [val]) => {
      let inner_ty = match val.ty.as_ref() {
        CalcitTypeAnnotation::Nullable(inner, _) => inner.clone(),
        _ => val.ty.clone(),
      };
      Some(TypedExpr {
        ty: core_option_type(inner_ty),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::NullishToOption(Box::new(val.clone()))),
        location: None,
      })
    }
    ("option->js-nullish", [val]) => {
      let inner_ty = extract_option_inner_type(&val.ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::JsObject));
      Some(TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Nullable(inner_ty, NullableOrigin::JsHost)),
        kind: TypedExprKind::CallDirect {
          callee_ns: Arc::from(CORE_NS),
          callee_def: Arc::from("option->js-nullish"),
          args: vec![val.clone()],
        },
        location: None,
      })
    }
    _ => None,
  }
}

fn is_js_host_syntax_symbol(sym: &str) -> bool {
  matches!(
    sym,
    "new"
      | "&js-object"
      | "js-object"
      | "js-array"
      | "js-get"
      | "aget"
      | "js-set"
      | "aset"
      | "js-delete"
      | "exists?"
      | "instance?"
      | "js-await"
      | "js-for-await"
      | "set!"
      | "&raw-code"
      | "timeout-call"
      | "printable"
      | "load-console-formatter!"
      | "to-js-data"
      | "to-calcit-data"
      | "to-cirru-edn"
      | "extract-cirru-edn"
  )
}

fn lower_js_syntax_symbol_call(
  sym: &str,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  if sym == "exists?"
    && items.len() == 2
    && let Some(Calcit::Symbol { sym: target_sym, .. }) = items.get(1)
  {
    let target = TypedExpr {
      ty: js_host_type_for_global(target_sym.as_ref()),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: target_sym.clone() }),
      location: None,
    };
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Exists(Box::new(target))),
      location: None,
    };
  }
  let raw_args: Vec<&Calcit> = items.iter().skip(1).collect();
  let mut args: Vec<TypedExpr> = raw_args.iter().map(|e| lower_expr(e, scope, compiled)).collect();
  lower_js_syntax_symbol_call_with_args(sym, items, &raw_args, &mut args, scope, compiled)
}

fn lower_js_syntax_symbol_call_with_args(
  sym: &str,
  items: &CalcitList,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  match sym {
    "new" if !args.is_empty() => {
      if args.len() == 2
        && let TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name }) = &args[0].kind
        && matches!(name.as_ref(), "Promise" | "globalThis.Promise")
      {
        let exec_params = promise_executor_fn_types();
        let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &exec_params, Some(&unit_ty), scope, compiled);
      }
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::New {
          ctor: Box::new(args[0].clone()),
          args: args[1..].to_vec(),
        }),
        location: None,
      }
    }
    "&js-object" | "js-object" if args.len().is_multiple_of(2) => {
      let pairs = args
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect();
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::JsObject),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ObjectLiteral(pairs)),
        location: None,
      }
    }
    "js-array" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ArrayLiteral(args.to_vec())),
      location: None,
    },
    "js-get" | "aget" if args.len() == 2 => TypedExpr {
      ty: js_nullish_host_type(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::IndexGet {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
        nullish_coalesce: sym == "js-get",
      }),
      location: None,
    },
    "js-set" | "aset" if args.len() == 3 => TypedExpr {
      ty: args[2].ty.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::IndexSet {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
        value: Box::new(args[2].clone()),
      }),
      location: None,
    },
    "js-delete" if args.len() == 2 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Delete {
        target: Box::new(args[0].clone()),
        key: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "exists?" if args.len() == 1 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Exists(Box::new(args[0].clone()))),
      location: None,
    },
    "instance?" if args.len() == 2 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::InstanceOf {
        ctor: Box::new(args[0].clone()),
        value: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "js-await" if args.len() == 1 => {
      let ty = awaited_type(&args[0].ty);
      TypedExpr {
        ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Await(Box::new(args[0].clone()))),
        location: None,
      }
    }
    "js-for-await" if args.len() == 2 => {
      let item_ty = js_nullish_host_type();
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[item_ty], None, scope, compiled);
      TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ForAwait {
          iterable: Box::new(args[0].clone()),
          callback: Box::new(args[1].clone()),
        }),
        location: None,
      }
    }
    "set!" if args.len() == 2 => TypedExpr {
      ty: args[1].ty.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::SetVar {
        target: Box::new(args[0].clone()),
        value: Box::new(args[1].clone()),
      }),
      location: None,
    },
    "&raw-code" if args.len() == 1 => {
      if let TypedExprKind::Literal(TypedLiteral::Str(s)) = &args[0].kind {
        TypedExpr {
          ty: js_nullish_host_type(),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::RawCode(s.clone())),
          location: None,
        }
      } else {
        TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
          location: None,
        }
      }
    }
    "timeout-call" if args.len() == 2 => {
      let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[], Some(&unit_ty), scope, compiled);
      TypedExpr {
        ty: unit_ty,
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::TimeoutCall {
          ms: Box::new(args[0].clone()),
          callback: Box::new(args[1].clone()),
        }),
        location: None,
      }
    }
    "printable" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("str-spaced"),
        args: args.to_vec(),
      },
      location: None,
    },
    "load-console-formatter!" => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    "to-js-data" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToJsData {
        value: Box::new(args[0].clone()),
        options: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    "to-calcit-data" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData {
        value: Box::new(args[0].clone()),
        no_keyword: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    "to-cirru-edn" if args.len() == 1 => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCirruEdn(Box::new(args[0].clone()))),
      location: None,
    },
    "extract-cirru-edn" if (1..=2).contains(&args.len()) => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::ExtractCirruEdn {
        value: Box::new(args[0].clone()),
        options: args.get(1).cloned().map(Box::new),
      }),
      location: None,
    },
    _ => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    },
  }
}

fn infer_import_call_return_type(
  import: &CalcitImport,
  callee_ty: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if import.ns.as_ref() == CORE_NS {
    match (import.def.as_ref(), args) {
      ("map" | "&list:map" | "map-indexed", [xs, cb]) => {
        if let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref()
          && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
          && let Some(sig) = cb.ty.resolve_to_fn()
          && !is_dynamic_expr_type(&sig.return_type)
          && !sig.return_type.contains_type_var()
        {
          return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![sig.return_type.clone(); slots.len()])));
        }
      }
      ("zip-with", [xs, ys, cb]) => {
        if let (CalcitTypeAnnotation::Tuple(s1), CalcitTypeAnnotation::Tuple(s2)) = (
          CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref(),
          CalcitTypeAnnotation::expand_schema_alias(&ys.ty).as_ref(),
        ) && s1.len() == s2.len()
          && CalcitTypeAnnotation::homogeneous_tuple_item(s1).is_some()
          && CalcitTypeAnnotation::homogeneous_tuple_item(s2).is_some()
          && let Some(sig) = cb.ty.resolve_to_fn()
          && !is_dynamic_expr_type(&sig.return_type)
          && !sig.return_type.contains_type_var()
        {
          return Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![sig.return_type.clone(); s1.len()])));
        }
      }
      ("nil->option", [v]) => {
        return match CalcitTypeAnnotation::expand_schema_alias(&v.ty).as_ref() {
          CalcitTypeAnnotation::Nil => core_option_type(Arc::new(CalcitTypeAnnotation::Never)),
          CalcitTypeAnnotation::Nullable(inner, _) => core_option_type(inner.clone()),
          _ => core_option_type(v.ty.clone()),
        };
      }
      _ => {}
    }
  }
  let Some(fn_sig) = callee_ty.resolve_to_fn() else {
    return DYNAMIC_TYPE.clone();
  };
  let args_have_never = args.iter().any(|a| a.ty.contains_never());
  if !fn_sig.cases.is_empty()
    && let Some(case_ret) = instantiate_matching_fn_case(&fn_sig, args, args_have_never)
  {
    return case_ret;
  }
  let instantiated = instantiate_fn_signature_return(&fn_sig, args);
  if import.ns.as_ref() == CORE_NS
    && (is_dynamic_expr_type(&instantiated) || instantiated.contains_type_var() || (!args_have_never && instantiated.contains_never()))
    && let Some(fallback) = infer_core_polymorphic_call_return(import.def.as_ref(), args)
  {
    return fallback;
  }
  if !is_dynamic_expr_type(&instantiated) && !instantiated.contains_type_var() {
    return instantiated;
  }
  if import.ns.as_ref() == CORE_NS
    && let Some(fallback) = infer_core_polymorphic_call_return(import.def.as_ref(), args)
  {
    return fallback;
  }
  instantiated
}

fn instantiate_matching_fn_case(
  fn_sig: &CalcitFnTypeAnnotation,
  args: &[TypedExpr],
  args_have_never: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let first_arg_expanded = CalcitTypeAnnotation::expand_schema_alias(&args.first()?.ty);
  let first_arg_ty = first_arg_expanded.as_ref();
  for case in fn_sig.cases.iter() {
    let Some(expected_first) = case.arg_types.first() else {
      continue;
    };
    if !case_receiver_shape_matches(expected_first.as_ref(), first_arg_ty) {
      continue;
    }
    let ret = instantiate_fn_signature_return(case, args);
    if !matches!(ret.as_ref(), CalcitTypeAnnotation::Dynamic) && !ret.contains_type_var() && (args_have_never || !ret.contains_never())
    {
      return Some(ret);
    }
  }
  None
}

fn case_receiver_shape_matches(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  matches!(
    (expected, actual),
    (
      CalcitTypeAnnotation::List(_),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
    ) | (CalcitTypeAnnotation::Set(_), CalcitTypeAnnotation::Set(_))
      | (CalcitTypeAnnotation::Map(_, _), CalcitTypeAnnotation::Map(_, _))
      | (CalcitTypeAnnotation::String, CalcitTypeAnnotation::String)
      | (CalcitTypeAnnotation::Number, CalcitTypeAnnotation::Number)
  )
}

fn instantiate_fn_signature_return(fn_sig: &CalcitFnTypeAnnotation, args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if fn_sig.generics.is_empty() {
    return fn_sig.return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (expected, arg) in fn_sig.arg_types.iter().zip(args.iter()) {
    collect_type_var_bindings(expected, &arg.ty, &mut bindings);
  }
  if let Some(rest_expected) = &fn_sig.rest_type {
    for arg in args.iter().skip(fn_sig.arg_types.len()) {
      collect_type_var_bindings(rest_expected, &arg.ty, &mut bindings);
    }
  }
  for generic in fn_sig.generics.iter() {
    let bare = crate::calcit::type_annotation::source_type_variable(generic).trim_start_matches('\'');
    let bare_key: Arc<str> = Arc::from(bare);
    let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
    bindings
      .entry(generic.clone())
      .or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
    bindings.entry(bare_key).or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
    bindings.entry(ticked_key).or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
  }
  fn_sig.return_type.substitute_type_vars(&bindings)
}

fn shortcut_tail_payload_compatible(
  expr: &TypedExpr,
  acc_ty: &Arc<CalcitTypeAnnotation>,
  local_scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
) -> bool {
  if matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let ctrl_ty = match &args[0].kind {
        TypedExprKind::Local { sym, idx } => local_scope.get(&(sym.clone(), *idx)).unwrap_or(&args[0].ty),
        _ => &args[0].ty,
      };
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope.get(&(sym.clone(), *idx)).unwrap_or(&args[1].ty),
        _ => &args[1].ty,
      };
      if !matches!(
        CalcitTypeAnnotation::expand_schema_alias(ctrl_ty).as_ref(),
        CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Never
      ) {
        return false;
      }
      if is_dynamic_expr_type(pay_ty) {
        return false;
      }
      if matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let joined = infer_homogeneous_type([pay_ty, acc_ty].into_iter());
      !is_dynamic_expr_type(&joined)
        && CalcitTypeAnnotation::expand_schema_alias(&joined) == CalcitTypeAnnotation::expand_schema_alias(acc_ty)
    }
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|t| shortcut_tail_payload_compatible(t, acc_ty, local_scope)),
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else {
        return false;
      };
      let mut inner = local_scope.clone();
      let refined = if is_dynamic_expr_type(&binding.ty) && !is_dynamic_expr_type(&init.ty) {
        init.ty.clone()
      } else {
        binding.ty.clone()
      };
      inner.insert((binding.sym.clone(), binding.idx), refined);
      shortcut_tail_payload_compatible(tail, acc_ty, &inner)
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      shortcut_tail_payload_compatible(then_branch, acc_ty, local_scope)
        && shortcut_tail_payload_compatible(else_branch, acc_ty, local_scope)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut inner = local_scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              inner.insert((b.sym.clone(), b.idx), b.ty.clone());
            }
          }
          shortcut_tail_payload_compatible(&arm.body, acc_ty, &inner)
        })
    }
    _ => false,
  }
}

fn shortcut_reducer_payload_compatible(reducer: &TypedExpr, acc_ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if let Some(sig) = reducer.ty.resolve_to_fn()
    && matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never)
  {
    return true;
  }
  match &reducer.kind {
    TypedExprKind::Lambda(lambda) => {
      if lambda.is_async || lambda.rest_param.is_some() || lambda.params.len() != 2 {
        return false;
      }
      let Some(tail) = lambda.body.last() else {
        return false;
      };
      let mut local_scope = HashMap::new();
      let p0_ty = if matches!(lambda.params[0].ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
        acc_ty.clone()
      } else {
        lambda.params[0].ty.clone()
      };
      local_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      local_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), lambda.params[1].ty.clone());
      shortcut_tail_payload_compatible(tail, acc_ty, &local_scope)
    }
    TypedExprKind::GlobalRef { .. } => true,
    _ => false,
  }
}

fn infer_dissoc_in_step_type(coll_ty: &Arc<CalcitTypeAnnotation>, steps: Option<usize>) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_dissoc_in_step_type_inner(coll_ty, steps, false)
}

fn infer_dissoc_in_step_type_inner(
  coll_ty: &Arc<CalcitTypeAnnotation>,
  steps: Option<usize>,
  is_nested: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  fn has_nested_tuple(ty: &Arc<CalcitTypeAnnotation>, active_refs: &mut HashSet<Arc<str>>, depth: usize) -> bool {
    if depth > 32 {
      return true;
    }
    if let CalcitTypeAnnotation::TypeRef(name, args) = ty.as_ref()
      && args.is_empty()
      && !active_refs.insert(name.clone())
    {
      return false;
    }
    let expanded = CalcitTypeAnnotation::expand_schema_alias(ty);
    if let Some(enum_def) = resolve_enum_def_from_type(&expanded) {
      let bindings = extract_enum_generic_bindings(&expanded, Some(&enum_def));
      return enum_def.generics().len() != bindings.len()
        || enum_def.variants().iter().any(|variant| {
          variant.payload_types.iter().any(|payload| {
            let templ = if let Some((declaring_ns, _)) = enum_def.definition_ref().and_then(|r| r.rsplit_once('/')) {
              qualify_schema_type_refs_in_ns(payload, declaring_ns)
            } else {
              payload.clone()
            };
            has_nested_tuple(&templ.substitute_type_vars(&bindings), active_refs, depth + 1)
          })
        });
    }
    match expanded.as_ref() {
      CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::AnonymousEnum => true,
      CalcitTypeAnnotation::Map(_, v) => has_nested_tuple(v, active_refs, depth + 1),
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Nullable(elem, _) => has_nested_tuple(elem, active_refs, depth + 1),
      _ => expanded
        .resolve_to_union()
        .is_some_and(|u| u.members().iter().any(|m| has_nested_tuple(m, active_refs, depth + 1))),
    }
  }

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
    ) || t.resolve_to_struct().is_some()
  };

  let expanded = CalcitTypeAnnotation::expand_schema_alias(coll_ty);
  match steps {
    Some(0) => Some(coll_ty.clone()),
    Some(1) => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::TypeVar(_) => Some(coll_ty.clone()),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .cloned()
        .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    Some(n) => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(k, v) => {
        let next_v = infer_dissoc_in_step_type_inner(v, Some(n - 1), true)?;
        if next_v == *v {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), next_v)))
        }
      }
      CalcitTypeAnnotation::List(elem) => {
        let next_elem = infer_dissoc_in_step_type_inner(elem, Some(n - 1), true)?;
        if next_elem == *elem {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(next_elem)))
        }
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let item = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
        let next_item = infer_dissoc_in_step_type_inner(item, Some(n - 1), true)?;
        if next_item == *item {
          Some(coll_ty.clone())
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![next_item; slots.len()]))))
        }
      }
      other if is_nested && is_raising_leaf(other) => Some(coll_ty.clone()),
      _ => None,
    },
    None => match expanded.as_ref() {
      CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::List(_) if !has_nested_tuple(coll_ty, &mut HashSet::new(), 0) => {
        Some(coll_ty.clone())
      }
      _ => None,
    },
  }
}

fn infer_dissoc_in_return_type(coll_ty: &Arc<CalcitTypeAnnotation>, path: &TypedExpr) -> Option<Arc<CalcitTypeAnnotation>> {
  let steps = match &path.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } => Some(elements.len()),
    _ => match CalcitTypeAnnotation::expand_schema_alias(&path.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => Some(slots.len()),
      _ => None,
    },
  };
  infer_dissoc_in_step_type(coll_ty, steps)
}

fn infer_core_polymorphic_call_return(def: &str, args: &[TypedExpr]) -> Option<Arc<CalcitTypeAnnotation>> {
  match (def, args) {
    ("deref", [r]) => match CalcitTypeAnnotation::expand_schema_alias(&r.ty).as_ref() {
      CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
      _ => None,
    },
    ("reset!", [_, val]) => Some(val.ty.clone()),
    ("swap!", [r, ..]) => match CalcitTypeAnnotation::expand_schema_alias(&r.ty).as_ref() {
      CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
      _ => None,
    },
    ("add-watch!" | "add-watch" | "remove-watch!" | "remove-watch" | "each", _) => Some(Arc::new(CalcitTypeAnnotation::Unit)),
    ("concat", []) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never)))),
    ("concat", [first, ..]) => Some(first.ty.clone()),
    ("slice", [xs, ..]) => Some(xs.ty.clone()),
    ("foldr-shortcut" | "&list:foldl-shortcut", [_, init, default_val, reducer]) => {
      let acc = infer_homogeneous_type([&init.ty, &default_val.ty].into_iter());
      if is_dynamic_expr_type(&acc) || !shortcut_reducer_payload_compatible(reducer, &acc) {
        None
      } else {
        Some(acc)
      }
    }
    ("count", [_]) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    ("empty?" | "contains?" | "includes?" | "starts-with?" | "ends-with?" | "buffer?" | "ref?" | "non-nil?", _) => {
      Some(Arc::new(CalcitTypeAnnotation::Bool))
    }
    ("nth", [xs, idx]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::Tuple(slots) => match &idx.kind {
        TypedExprKind::Literal(TypedLiteral::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => slots.get(*n as usize).cloned(),
        _ => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned().map(core_option_type),
      },
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("first" | "last", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned().map(core_option_type),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("get", [m, _]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, val) => Some(core_option_type(val.clone())),
      CalcitTypeAnnotation::List(elem) => Some(core_option_type(elem.clone())),
      CalcitTypeAnnotation::String => Some(core_option_type(Arc::new(CalcitTypeAnnotation::String))),
      _ => None,
    },
    ("assoc", [coll, _, _]) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
        CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::AnonymousEnum
        | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ if coll.ty.resolve_to_struct().is_some() || resolve_enum_def_from_type(&expanded).is_some() => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("dissoc", [coll, rest @ ..]) if !rest.is_empty() => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_) if rest.len() == 1 => Some(coll.ty.clone()),
        CalcitTypeAnnotation::Tuple(slots) if rest.len() == 1 => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(|elem| Arc::new(CalcitTypeAnnotation::List(elem))),
        CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("update", [coll, _, _]) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::AnonymousEnum
        | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ if coll.ty.resolve_to_struct().is_some() || resolve_enum_def_from_type(&expanded).is_some() => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("dissoc-in", [coll, path]) => infer_dissoc_in_return_type(&coll.ty, path),
    (
      "filter" | "reverse" | "merge" | "include" | "exclude" | "union" | "difference" | "intersection" | "intersperse" | "interpose"
      | "take" | "take-last" | "drop" | "butlast" | "append" | "prepend" | "distinct" | "sort" | "assoc-in" | "update-in"
      | "select-keys" | "unselect-keys" | "conj" | "&list:sort-by" | "&map:filter-kv" | "&list:filter-pair" | "interleave",
      [coll, ..],
    ) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&coll.ty);
      match expanded.as_ref() {
        CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Set(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::TypeVar(_) => Some(coll.ty.clone()),
        _ if coll.ty.resolve_to_struct().is_some() => Some(coll.ty.clone()),
        _ => None,
      }
    }
    ("chunks", [xs, _]) => Some(Arc::new(CalcitTypeAnnotation::List(xs.ty.clone()))),
    ("repeat", [x, _]) => Some(Arc::new(CalcitTypeAnnotation::List(x.ty.clone()))),
    ("fold-while", [_, init, _]) => Some(init.ty.clone()),
    ("nil->option", [v]) => match CalcitTypeAnnotation::expand_schema_alias(&v.ty).as_ref() {
      CalcitTypeAnnotation::Nil => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Never))),
      CalcitTypeAnnotation::Nullable(inner, _) => Some(core_option_type(inner.clone())),
      _ => Some(core_option_type(v.ty.clone())),
    },
    ("&list:find-last", [xs, _]) | ("max" | "min" | "&list:max" | "&set:max" | "&list:min" | "&set:min", [xs]) => {
      match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => Some(core_option_type(elem.clone())),
        _ => None,
      }
    }
    ("&list:find-last-index" | "&list:last-index-of", [_, _]) => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    ("&apply-proc", [callee, ..]) => callee.ty.resolve_to_fn().map(|sig| sig.return_type.clone()),
    ("apply", [callee, xs]) => {
      let sig = callee.ty.resolve_to_fn()?;
      if sig.generics.is_empty() {
        return Some(sig.return_type.clone());
      }
      if let TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements } = &xs.kind {
        return if elements.len() >= sig.arg_types.len() && (sig.rest_type.is_some() || elements.len() == sig.arg_types.len()) {
          Some(instantiate_fn_signature_return(&sig, elements))
        } else {
          Some(DYNAMIC_TYPE.clone())
        };
      }
      match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => {
          if slots.len() >= sig.arg_types.len() && (sig.rest_type.is_some() || slots.len() == sig.arg_types.len()) {
            let synths: Vec<TypedExpr> = slots
              .iter()
              .map(|slot| TypedExpr {
                ty: slot.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              })
              .collect();
            Some(instantiate_fn_signature_return(&sig, &synths))
          } else {
            Some(DYNAMIC_TYPE.clone())
          }
        }
        CalcitTypeAnnotation::List(elem) => {
          if sig.arg_types.is_empty() {
            if matches!(elem.as_ref(), CalcitTypeAnnotation::Never) {
              Some(instantiate_fn_signature_return(&sig, &[]))
            } else {
              let synth = TypedExpr {
                ty: elem.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              };
              Some(instantiate_fn_signature_return(&sig, &[synth]))
            }
          } else if !sig.return_type.contains_type_var() {
            Some(sig.return_type.clone())
          } else {
            Some(DYNAMIC_TYPE.clone())
          }
        }
        _ => Some(DYNAMIC_TYPE.clone()),
      }
    }
    ("&fn:map", [f, g]) => {
      let f_sig = f.ty.resolve_to_fn()?;
      let g_sig = g.ty.resolve_to_fn()?;
      Some(compose_fn_map_signature(&f_sig, &g_sig))
    }
    ("&fn:mappend", [f, g]) => {
      if !is_dynamic_expr_type(&f.ty) {
        Some(f.ty.clone())
      } else if !is_dynamic_expr_type(&g.ty) {
        Some(g.ty.clone())
      } else {
        None
      }
    }
    ("pairs-map" | "&list:to-map", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(inner) => match CalcitTypeAnnotation::expand_schema_alias(inner).as_ref() {
        CalcitTypeAnnotation::Never => Some(Arc::new(CalcitTypeAnnotation::Map(
          Arc::new(CalcitTypeAnnotation::Never),
          Arc::new(CalcitTypeAnnotation::Never),
        ))),
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
          Some(Arc::new(CalcitTypeAnnotation::Map(slots[0].clone(), slots[1].clone())))
        }
        CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(elem.clone(), elem.clone()))),
        _ => None,
      },
      _ => None,
    },
    ("&list:apply", [_, fs]) => match CalcitTypeAnnotation::expand_schema_alias(&fs.ty).as_ref() {
      CalcitTypeAnnotation::List(f_ty) => f_ty
        .resolve_to_fn()
        .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone()))),
      CalcitTypeAnnotation::Tuple(slots) => slots
        .first()
        .and_then(|f_ty| f_ty.resolve_to_fn())
        .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone()))),
      _ => None,
    },
    ("&try-catch", [thunk, handler]) => {
      let body_ty = thunk.ty.resolve_to_fn().map(|sig| sig.return_type.clone());
      let catch_ty = handler.ty.resolve_to_fn().map(|sig| sig.return_type.clone());
      match (body_ty, catch_ty) {
        (Some(a), Some(b)) => Some(merge_branch_never_type_args(&a, &b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
      }
    }
    ("result:or-else", [res, cb]) => cb
      .ty
      .resolve_to_fn()
      .map(|sig| sig.return_type.clone())
      .or_else(|| Some(res.ty.clone())),
    ("keys" | "&map:keys", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, _) => Some(Arc::new(CalcitTypeAnnotation::Set(k.clone()))),
      _ => None,
    },
    ("values" | "vals" | "&map:vals", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, v) => Some(Arc::new(CalcitTypeAnnotation::List(v.clone()))),
      _ => None,
    },
    ("distinct-values", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(_, v) => Some(Arc::new(CalcitTypeAnnotation::Set(v.clone()))),
      _ => None,
    },
    ("to-pairs", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("&map:to-list", [m]) => match CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref() {
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("to-list" | "&set:to-list", [coll]) => match CalcitTypeAnnotation::expand_schema_alias(&coll.ty).as_ref() {
      CalcitTypeAnnotation::Set(elem) | CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::List(elem.clone()))),
      CalcitTypeAnnotation::Map(k, v) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(
        Arc::new(vec![k.clone(), v.clone()]),
      ))))),
      _ => None,
    },
    ("&map:map-list" | "map-list" | "map-list-kv" | "&list:map-pair", [_, cb]) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    ("map" | "&map:map", [m, cb])
      if matches!(
        CalcitTypeAnnotation::expand_schema_alias(&m.ty).as_ref(),
        CalcitTypeAnnotation::Map(_, _)
      ) =>
    {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      match CalcitTypeAnnotation::expand_schema_alias(&out).as_ref() {
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
          Some(Arc::new(CalcitTypeAnnotation::Map(slots[0].clone(), slots[1].clone())))
        }
        CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(elem.clone(), elem.clone()))),
        _ => None,
      }
    }
    ("zipmap", [ks, vs]) => match (
      CalcitTypeAnnotation::expand_schema_alias(&ks.ty).as_ref(),
      CalcitTypeAnnotation::expand_schema_alias(&vs.ty).as_ref(),
    ) {
      (CalcitTypeAnnotation::List(k), CalcitTypeAnnotation::List(v)) => Some(Arc::new(CalcitTypeAnnotation::Map(k.clone(), v.clone()))),
      _ => None,
    },
    ("group-by", [xs, cb]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => {
        let key_ty = cb.ty.resolve_to_fn()?.return_type.clone();
        Some(Arc::new(CalcitTypeAnnotation::Map(
          key_ty,
          Arc::new(CalcitTypeAnnotation::List(elem.clone())),
        )))
      }
      _ => None,
    },
    ("frequencies", [xs]) => match CalcitTypeAnnotation::expand_schema_alias(&xs.ty).as_ref() {
      CalcitTypeAnnotation::List(elem) => Some(Arc::new(CalcitTypeAnnotation::Map(
        elem.clone(),
        Arc::new(CalcitTypeAnnotation::Number),
      ))),
      _ => None,
    },
    ("split" | "split-lines", _) => Some(Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))),
    ("hash", [_]) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    (
      "replace" | "str-replace" | "&str:replace" | "subs" | "join" | "join-str" | "join-string" | "format-cirru-edn" | "json-stringify"
      | "json-pretty" | "json:stringify" | "json:pretty" | "edn:format",
      _,
    ) => Some(Arc::new(CalcitTypeAnnotation::String)),
    ("try-parse-json", [_]) => Some(core_result_type(DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::String))),
    ("json:parse", [_]) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("edn:parse", [_]) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("str-find-index" | "try-parse-float" | "&parse-float", _) => Some(core_option_type(Arc::new(CalcitTypeAnnotation::Number))),
    ("parse-float", _) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::Number),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("buffer:to-utf8" | "buffer-to-utf8", _) => Some(core_result_type(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::String),
    )),
    ("str:to-utf8-bytes" | "string-to-utf8", _) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    ("fold" | "foldl" | "reduce", [_, init, _]) => Some(init.ty.clone()),
    ("map" | "&list:map" | "map-indexed", [xs, cb]) if matches!(xs.ty.as_ref(), CalcitTypeAnnotation::List(_)) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::List(out)))
    }
    ("map" | "&set:map", [xs, cb]) if matches!(xs.ty.as_ref(), CalcitTypeAnnotation::Set(_)) => {
      let out = cb.ty.resolve_to_fn()?.return_type.clone();
      Some(Arc::new(CalcitTypeAnnotation::Set(out)))
    }
    (name, [recv, rest @ ..]) if name.starts_with("option:") || name.starts_with("result:") => {
      let method = name.split_once(':').map(|(_, m)| m).unwrap_or(name);
      infer_option_or_result_method_return_type(recv.ty.as_ref(), method, rest).or_else(|| {
        let expanded = CalcitTypeAnnotation::expand_schema_alias(&recv.ty);
        infer_option_or_result_method_return_type(expanded.as_ref(), method, rest)
      })
    }
    _ => None,
  }
}

fn lookup_import_type(import: &CalcitImport, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  lookup_import_type_by_ns_def(&import.ns, &import.def, compiled)
}

thread_local! {
  static INFER_IMPORT_STACK: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

fn lookup_import_type_by_ns_def(ns: &str, def_name: &str, compiled: &program::CompiledProgram) -> Arc<CalcitTypeAnnotation> {
  if ns == CORE_NS && matches!(def_name, "println" | "eprintln" | "echo") {
    return core_io_print_schema();
  }
  if let Some(def) = compiled.get(ns).and_then(|file| file.defs.get(def_name)) {
    // Prefer concrete nominal/trait definitions over generic `:struct-def` / `:enum-def` / `:trait` tag schemas.
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(s, ns, def_name))),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(e, ns, def_name))),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(t, ns, def_name))),
      Calcit::List(items) => match items.first() {
        Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
          if let Some(s) = resolve_named_struct_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::StructDef(qualify_struct_def_in_ns(&s, ns, def_name)));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
          if let Some(e) = resolve_named_enum_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::EnumDef(qualify_enum_def_in_ns(&e, ns, def_name)));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
          if let Some(t) = resolve_named_trait_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::Trait(qualify_trait_def_in_ns(&t, ns, def_name)));
          }
        }
        _ => {}
      },
      _ => {}
    }
    if !matches!(def.schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return qualify_schema_type_refs_in_ns(&def.schema, ns);
    }
    match &def.preprocessed_code {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
      Calcit::UnionDef(_) => return Arc::new(CalcitTypeAnnotation::Tag),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i.clone())))),
      Calcit::List(items) => match items.first() {
        Some(Calcit::Proc(CalcitProc::NativeStructNew | CalcitProc::NativeStructImplTraits)) => {
          if let Some(s) = resolve_named_struct_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::StructDef(s));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeEnumImplTraits)) => {
          if let Some(e) = resolve_named_enum_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::EnumDef(e));
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeUnionNew)) => return Arc::new(CalcitTypeAnnotation::Tag),
        Some(Calcit::Proc(CalcitProc::NativeTraitNew)) => {
          if let Some(t) = resolve_named_trait_def(ns, def_name, &def.schema, items) {
            return Arc::new(CalcitTypeAnnotation::Trait(t));
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => {
          if let Some(init_expr) = items.get(2) {
            let mut scope = HashMap::new();
            let lowered_init = lower_expr(init_expr, &mut scope, compiled);
            if !matches!(lowered_init.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              return Arc::new(CalcitTypeAnnotation::Ref(lowered_init.ty, Default::default()));
            }
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) => {
          if let Some(embedded) = extract_embedded_hint_fn_schema(items) {
            return qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&embedded), ns);
          }
          let key = (ns.to_owned(), def_name.to_owned());
          let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
          if entered {
            let inferred = crate::runner::preprocess::infer_static_type_from_expr(&def.preprocessed_code)
              .filter(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Fn(_)));
            INFER_IMPORT_STACK.with(|s| {
              s.borrow_mut().remove(&key);
            });
            if let Some(fn_ty) = inferred {
              return qualify_schema_type_refs_in_ns(&normalize_lexical_type_vars(&fn_ty), ns);
            }
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) | Some(Calcit::Proc(CalcitProc::NativeImplNew)) => {}
        _ => {
          let key = (ns.to_owned(), def_name.to_owned());
          let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
          if entered {
            let mut scope = HashMap::new();
            let lowered_const = lower_expr(&def.preprocessed_code, &mut scope, compiled);
            INFER_IMPORT_STACK.with(|s| {
              s.borrow_mut().remove(&key);
            });
            if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
              return qualify_schema_type_refs_in_ns(&lowered_const.ty, ns);
            }
          }
        }
      },
      other => {
        let key = (ns.to_owned(), def_name.to_owned());
        let entered = INFER_IMPORT_STACK.with(|s| s.borrow_mut().insert(key.clone()));
        if entered {
          let mut scope = HashMap::new();
          let lowered_const = lower_expr(other, &mut scope, compiled);
          INFER_IMPORT_STACK.with(|s| {
            s.borrow_mut().remove(&key);
          });
          if !matches!(lowered_const.ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
            return qualify_schema_type_refs_in_ns(&lowered_const.ty, ns);
          }
        }
      }
    }
  }
  if let Some(val) = program::lookup_runtime_ready(ns, def_name) {
    match val {
      Calcit::StructDef(s) => return Arc::new(CalcitTypeAnnotation::StructDef(s)),
      Calcit::EnumDef(e) => return Arc::new(CalcitTypeAnnotation::EnumDef(e)),
      Calcit::Trait(t) => return Arc::new(CalcitTypeAnnotation::Trait(t)),
      Calcit::Impl(i) => return Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i)))),
      _ => {}
    }
  }
  qualify_schema_type_refs_in_ns(&program::lookup_def_schema(ns, def_name), ns)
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
    AtomDeref => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Ref(inner, _) => inner.clone(),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    Ref => match args.first() {
      Some(inner) => Arc::new(CalcitTypeAnnotation::Ref(inner.ty.clone(), Default::default())),
      None => DYNAMIC_TYPE.clone(),
    },
    AddWatch | RemoveWatch | WriteFile => Arc::new(CalcitTypeAnnotation::Unit),
    ReadFile => Arc::new(CalcitTypeAnnotation::String),
    ReadDir | GetArgs => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
    GetEnv => core_option_type(Arc::new(CalcitTypeAnnotation::String)),
    UnixTimeMs | MonotonicTimeMs => Arc::new(CalcitTypeAnnotation::Number),
    NativeGetCalcitBackend => Arc::new(CalcitTypeAnnotation::Tag),
    NativeWaitMs | NativeFsWriteText | NativeFsWriteBytes => {
      core_result_type(Arc::new(CalcitTypeAnnotation::Unit), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadText | NativeReadStdinText => {
      core_result_type(Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadBytes | NativeSecureRandomBytes => {
      core_result_type(Arc::new(CalcitTypeAnnotation::Buffer), Arc::new(CalcitTypeAnnotation::String))
    }
    NativeFsReadDir => infer_fs_read_dir_return_type(args),
    NativeBuffer | NativeBufferFromUtf8 => Arc::new(CalcitTypeAnnotation::Buffer),
    NativeBufferCount => Arc::new(CalcitTypeAnnotation::Number),
    NativeBufferToUtf8 => core_result_type(Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)),
    ParseFloat => core_option_type(Arc::new(CalcitTypeAnnotation::Number)),
    NativeListNth => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => elem.clone(),
        CalcitTypeAnnotation::Tuple(slots) => match args.get(1).map(|idx| &idx.kind) {
          Some(TypedExprKind::Literal(TypedLiteral::Number(n))) if *n >= 0.0 && n.fract() == 0.0 => slots
            .get(*n as usize)
            .cloned()
            .or_else(|| CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned())
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          _ => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        },
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListFirst | NativeListLast => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => core_option_type(elem.clone()),
        CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .cloned()
          .map(core_option_type)
          .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListRest
    | NativeListButlast
    | Butlast
    | NativeListReverse
    | NativeListSlice
    | NativeListAppend
    | Append
    | NativeListPrepend
    | Prepend
    | NativeListConcat
    | NativeListAssoc
    | NativeListAssocBefore
    | NativeListAssocAfter
    | NativeListDissoc
    | NativeListDistinct
    | NativeListSort
    | Sort => match args.first().map(|a| (&a.ty, CalcitTypeAnnotation::expand_schema_alias(&a.ty))) {
      Some((raw_ty, expanded)) => match expanded.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) => match CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          Some(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
          None => DYNAMIC_TYPE.clone(),
        },
        _ => raw_ty.clone(),
      },
      None => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
    },
    NativeListToSet => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::List(elem) => Arc::new(CalcitTypeAnnotation::Set(elem.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeListFoldl | Foldl => args.get(1).map(|init| init.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeMapGet => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(_, val) => core_option_type(val.clone()),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapAssoc | NativeMapDissoc | NativeMerge => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) if matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _)) || ty.resolve_to_struct().is_some() => args[0].ty.clone(),
      _ => DYNAMIC_TYPE.clone(),
    },
    NativeMapKeys => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, _) => Arc::new(CalcitTypeAnnotation::Set(k.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapVals => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(_, v) => Arc::new(CalcitTypeAnnotation::List(v.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapToList => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
          k.clone(),
          v.clone(),
        ]))))),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    ToPairs => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
          k.clone(),
          v.clone(),
        ]))))),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeMapFoldKv => args.get(1).map(|init| init.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    NativeListFoldlShortcut | FoldrShortcut => infer_homogeneous_type([args.get(1), args.get(2)].into_iter().flatten().map(|a| &a.ty)),
    NativeInclude | NativeExclude | NativeUnion | NativeDifference | NativeSetIntersection => {
      args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone())
    }
    NativeSetToList => match args.first().map(|a| CalcitTypeAnnotation::expand_schema_alias(&a.ty)) {
      Some(ty) => match ty.as_ref() {
        CalcitTypeAnnotation::Set(elem) => Arc::new(CalcitTypeAnnotation::List(elem.clone())),
        _ => DYNAMIC_TYPE.clone(),
      },
      None => DYNAMIC_TYPE.clone(),
    },
    NativeEnum => Arc::new(CalcitTypeAnnotation::AnonymousEnum),
    NativeEnumNth => infer_enum_nth_return_type(args),
    NativeEnumAssoc => args
      .first()
      .map(|a| a.ty.clone())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::AnonymousEnum)),
    NativeStructToMap => infer_struct_to_map_return_type(args),
    NativeStructTryToMap => core_option_type(Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      DYNAMIC_TYPE.clone(),
    ))),
    NativeStructTryWith => {
      let s_ty = args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone());
      core_result_type(s_ty, Arc::new(CalcitTypeAnnotation::String))
    }
    NativeStructDefinition => args
      .first()
      .and_then(|a| a.ty.resolve_to_struct())
      .map(|s| core_option_type(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(s)))))
      .unwrap_or_else(|| core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))))),
    NativeEnumDefinition => core_option_type(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def"))))),
    NativeAssertTraits => args.first().map(|a| a.ty.clone()).unwrap_or_else(|| DYNAMIC_TYPE.clone()),
    StructQuestion | EnumQuestion | NativeStructMatches | NilQuestion | BoolQuestion | NumberQuestion | StringQuestion
    | TagQuestion | SymbolQuestion | ListQuestion | NativeListQ | MapQuestion | SetQuestion | FnQuestion | Identical | NativeEquals
    | NativeLessThan | NativeGreaterThan | Not | IsInteger | IsBlank | NativeNumberFits | NativeStrEmpty | NativeStrContains
    | NativeStrIncludes | StartsWith | EndsWith | NativeListEmpty | NativeListContains | NativeListIncludes | NativeMapEmpty
    | NativeMapContains | NativeMapIncludes | NativeSetEmpty | NativeSetIncludes => Arc::new(CalcitTypeAnnotation::Bool),
    FormatCirruEdn | FormatCirru | FormatCirruOneLiner | JsonStringify | JsonPretty | FormatToLisp | FormatToCirru | PrStr => {
      Arc::new(CalcitTypeAnnotation::String)
    }
    NativeTryParseJson | NativeTryParseCirruEdn => core_result_type(DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::String)),
    NativeTryParseJsonValue => core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    NativeTryParseEdnValue => core_result_type(
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(vec![]))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    TurnTag => Arc::new(CalcitTypeAnnotation::Tag),
    TurnSymbol => Arc::new(CalcitTypeAnnotation::Symbol),
    ParseCirru | NativeCirruNth => Arc::new(CalcitTypeAnnotation::CirruQuote),
    NativeTryParseCirru => core_result_type(Arc::new(CalcitTypeAnnotation::CirruQuote), Arc::new(CalcitTypeAnnotation::String)),
    ParseCirruList | NativeCirruQuoteToList => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/CirruNode"),
      Arc::new(vec![]),
    )))),
    NativeTryParseCirruList => core_result_type(
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/CirruNode"),
        Arc::new(vec![]),
      )))),
      Arc::new(CalcitTypeAnnotation::String),
    ),
    NativeCirruQuoteLeafText => Arc::new(CalcitTypeAnnotation::String),
    NativeCirruType => Arc::new(CalcitTypeAnnotation::Tag),
    NativeStructNew | NativeStructImplTraits => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def")))),
    NativeEnumNew | NativeEnumImplTraits => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def")))),
    NativeTraitNew => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait")))),
    NativeImplNew => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("impl")))),
    Raise | Unreachable | NativeUnreachable | Todo => Arc::new(CalcitTypeAnnotation::Never),
    _ => proc
      .get_type_signature()
      .map(|sig| instantiate_proc_return_type(&sig.arg_types, &sig.return_type, args))
      .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
  }
}

fn lookup_normalized_generic_binding(
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  name: &Arc<str>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(found) = bindings.get(name) {
    return Some(found.clone());
  }
  let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
  bindings
    .get(bare)
    .cloned()
    .or_else(|| bindings.get(format!("'{bare}").as_str()).cloned())
}

pub(crate) fn synthesize_fs_read_dir_type_from_prototypes(
  result_proto: &Arc<CalcitTypeAnnotation>,
  path_proto: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let result_ty = CalcitTypeAnnotation::expand_schema_alias(result_proto);
  let path_ty = CalcitTypeAnnotation::expand_schema_alias(path_proto);
  let (CalcitTypeAnnotation::EnumDef(result_def)
  | CalcitTypeAnnotation::EnumValue(result_def)
  | CalcitTypeAnnotation::Enum(result_def, _)) = result_ty.as_ref()
  else {
    return None;
  };
  let (CalcitTypeAnnotation::StructDef(path_def)
  | CalcitTypeAnnotation::StructValue(path_def)
  | CalcitTypeAnnotation::Struct(path_def, _)) = path_ty.as_ref()
  else {
    return None;
  };
  if path_def.fields.len() != 1 || !path_def.where_bounds.is_empty() || !result_def.where_bounds().is_empty() {
    return None;
  }
  fn fs_read_dir_slot_accepts(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
    if expected == actual || matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any) {
      return true;
    }
    match (expected, actual) {
      (CalcitTypeAnnotation::List(e_elem), CalcitTypeAnnotation::List(a_elem)) => {
        fs_read_dir_slot_accepts(e_elem.as_ref(), a_elem.as_ref())
      }
      (CalcitTypeAnnotation::StructValue(e_def), CalcitTypeAnnotation::StructValue(a_def)) => {
        Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name
      }
      (CalcitTypeAnnotation::Struct(e_def, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
        (Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name)
          && e_args.len() == a_args.len()
          && e_args
            .iter()
            .zip(a_args.iter())
            .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
      }
      (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::StructValue(a_def)) if e_args.is_empty() => {
        a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref()
      }
      (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
        (a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref())
          && e_args.len() == a_args.len()
          && e_args
            .iter()
            .zip(a_args.iter())
            .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
      }
      _ => false,
    }
  }

  let text = Arc::new(CalcitTypeAnnotation::String);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let field = path_def.field_types.first()?;
  collect_type_var_bindings(field.as_ref(), &text, &mut bindings);
  let substituted_field = if bindings.is_empty() {
    field.clone()
  } else {
    field.substitute_type_vars(&bindings)
  };
  if !fs_read_dir_slot_accepts(substituted_field.as_ref(), text.as_ref()) {
    return None;
  }
  let path_instance = if path_def.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::StructValue(path_def.clone()))
  } else {
    let path_args = path_def
      .generics
      .iter()
      .map(|name| lookup_normalized_generic_binding(&bindings, name))
      .collect::<Option<Vec<_>>>()?;
    Arc::new(CalcitTypeAnnotation::Struct(path_def.clone(), Arc::new(path_args)))
  };
  let children = Arc::new(CalcitTypeAnnotation::List(path_instance));
  bindings.clear();
  let mut variant_payloads: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = Vec::with_capacity(2);
  for (tag, actual) in [("ok", children), ("err", text)] {
    let variant = result_def.find_variant_by_name(tag)?;
    let [payload] = variant.payload_types() else {
      return None;
    };
    let payload = match result_def.definition_ref().and_then(|name| name.rsplit_once('/')) {
      Some((ns, _)) => qualify_schema_type_refs_in_ns(payload, ns),
      None => payload.clone(),
    };
    collect_type_var_bindings(payload.as_ref(), &actual, &mut bindings);
    variant_payloads.push((payload, actual));
  }
  for (payload, actual) in &variant_payloads {
    let substituted = if bindings.is_empty() {
      payload.clone()
    } else {
      payload.substitute_type_vars(&bindings)
    };
    if !fs_read_dir_slot_accepts(substituted.as_ref(), actual.as_ref()) {
      return None;
    }
  }
  if result_def.generics().is_empty() {
    Some(Arc::new(CalcitTypeAnnotation::EnumValue(result_def.clone())))
  } else {
    let result_args = result_def
      .generics()
      .iter()
      .map(|name| lookup_normalized_generic_binding(&bindings, name))
      .collect::<Option<Vec<_>>>()?;
    Some(Arc::new(CalcitTypeAnnotation::Enum(result_def.clone(), Arc::new(result_args))))
  }
}

fn infer_fs_read_dir_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  if !(4..=5).contains(&args.len()) {
    return DYNAMIC_TYPE.clone();
  }
  synthesize_fs_read_dir_type_from_prototypes(&args[0].ty, &args[1].ty).unwrap_or_else(|| DYNAMIC_TYPE.clone())
}

/// Instantiate a generic proc return type from the synthesized argument types.
/// Type variables that no argument binds (e.g. on empty collections) default to `Never`.
fn instantiate_proc_return_type(
  arg_templates: &[Arc<CalcitTypeAnnotation>],
  return_type: &Arc<CalcitTypeAnnotation>,
  args: &[TypedExpr],
) -> Arc<CalcitTypeAnnotation> {
  if !return_type.contains_type_var() {
    return return_type.clone();
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (idx, arg) in args.iter().enumerate() {
    let template = match arg_templates.get(idx) {
      Some(t) => t,
      None => match arg_templates.last() {
        Some(last) if matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)) => last,
        _ => continue,
      },
    };
    let template = match template.as_ref() {
      CalcitTypeAnnotation::Variadic(inner) => inner,
      _ => template,
    };
    bind_proc_type_vars(template, &arg.ty, &mut bindings);
  }
  let mut free = HashSet::new();
  collect_free_type_var_names(return_type, &mut free);
  for name in free {
    let bare = name.trim_start_matches('\'');
    if !bindings.contains_key(bare) {
      let never = Arc::new(CalcitTypeAnnotation::Never);
      bindings.insert(Arc::from(bare), never.clone());
      bindings.insert(Arc::from(format!("'{bare}")), never);
    }
  }
  return_type.substitute_type_vars(&bindings)
}

fn bind_proc_type_vars(
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) {
  if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) {
    return;
  }
  match (template, actual.as_ref()) {
    (CalcitTypeAnnotation::TypeVar(name), _) => {
      let bare = name.trim_start_matches('\'');
      if !bindings.contains_key(bare) {
        bindings.insert(Arc::from(bare), actual.clone());
        bindings.insert(Arc::from(format!("'{bare}")), actual.clone());
      }
    }
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::List(a))
    | (CalcitTypeAnnotation::Set(t), CalcitTypeAnnotation::Set(a))
    | (CalcitTypeAnnotation::Ref(t, _), CalcitTypeAnnotation::Ref(a, _))
    | (CalcitTypeAnnotation::Nullable(t, _), CalcitTypeAnnotation::Nullable(a, _)) => bind_proc_type_vars(t, a, bindings),
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::Tuple(items)) => {
      if let Some(item) = CalcitTypeAnnotation::homogeneous_tuple_item(items) {
        bind_proc_type_vars(t, item, bindings);
      }
    }
    (CalcitTypeAnnotation::Map(tk, tv), CalcitTypeAnnotation::Map(ak, av)) => {
      bind_proc_type_vars(tk, ak, bindings);
      bind_proc_type_vars(tv, av, bindings);
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::Tuple(xs)) if ts.len() == xs.len() => {
      for (t, a) in ts.iter().zip(xs.iter()) {
        bind_proc_type_vars(t, a, bindings);
      }
    }
    (CalcitTypeAnnotation::Fn(t), CalcitTypeAnnotation::Fn(a)) if t.arg_types.len() == a.arg_types.len() && a.generics.is_empty() => {
      for (tp, ap) in t.arg_types.iter().zip(a.arg_types.iter()) {
        bind_proc_type_vars(tp, ap, bindings);
      }
      bind_proc_type_vars(&t.return_type, &a.return_type, bindings);
    }
    _ => {}
  }
}

fn collect_free_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  match ty {
    CalcitTypeAnnotation::TypeVar(name) => {
      out.insert(name.clone());
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _) => collect_free_type_var_names(inner, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_free_type_var_names(k, out);
      collect_free_type_var_names(v, out);
    }
    CalcitTypeAnnotation::Tuple(items) => {
      for item in items.iter() {
        collect_free_type_var_names(item, out);
      }
    }
    CalcitTypeAnnotation::TypeRef(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) => {
      for arg in args.iter() {
        collect_free_type_var_names(arg, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for arg in sig.arg_types.iter() {
        collect_free_type_var_names(arg, out);
      }
      if let Some(rest) = &sig.rest_type {
        collect_free_type_var_names(rest, out);
      }
      collect_free_type_var_names(&sig.return_type, out);
    }
    _ => {}
  }
}

fn lower_proc_as_lambda(proc: CalcitProc) -> TypedExpr {
  let sig = proc.get_type_signature();
  let arg_types: Vec<Arc<CalcitTypeAnnotation>> = match &sig {
    Some(s) if !s.arg_types.is_empty() => {
      if s.arg_types.len() == 1
        && let CalcitTypeAnnotation::Variadic(inner) = s.arg_types[0].as_ref()
      {
        let item = normalize_lexical_type_vars(inner);
        vec![item.clone(), item]
      } else {
        s.arg_types
          .iter()
          .map(|t| match t.as_ref() {
            CalcitTypeAnnotation::Variadic(inner) => normalize_lexical_type_vars(inner),
            _ => normalize_lexical_type_vars(t),
          })
          .collect()
      }
    }
    _ => vec![DYNAMIC_TYPE.clone()],
  };
  let return_ty = sig
    .as_ref()
    .map(|s| normalize_lexical_type_vars(&s.return_type))
    .unwrap_or_else(|| DYNAMIC_TYPE.clone());
  let mut params = Vec::with_capacity(arg_types.len());
  let mut call_args = Vec::with_capacity(arg_types.len());
  for (i, ty) in arg_types.into_iter().enumerate() {
    let sym: Arc<str> = Arc::from(format!("__proc_arg_{i}"));
    let idx = (60_000 + i) as u16;
    params.push(TypedParam {
      sym: sym.clone(),
      idx,
      ty: ty.clone(),
    });
    call_args.push(TypedExpr {
      ty,
      kind: TypedExprKind::Local { sym, idx },
      location: None,
    });
  }
  let body_expr = TypedExpr {
    ty: return_ty.clone(),
    kind: TypedExprKind::CallProc { proc, args: call_args },
    location: None,
  };
  let lambda = TypedFn {
    params,
    rest_param: None,
    return_ty,
    body: vec![body_expr],
    export_kind: TypedExportKind::Normal,
    is_async: false,
  };
  let ty = fn_type_from_typed_fn(&lambda);
  let mut generics = HashSet::new();
  // A primitive used as a value has no lexical type captures.
  collect_free_type_var_names(&ty, &mut generics);
  let ty = if let Some(sig) = ty.resolve_to_fn()
    && !generics.is_empty()
  {
    let mut quantified = sig.as_ref().clone();
    let mut generics: Vec<_> = generics.into_iter().collect();
    generics.sort();
    quantified.generics = Arc::new(generics);
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(quantified)))
  } else {
    ty
  };
  TypedExpr {
    ty,
    kind: TypedExprKind::Lambda(lambda),
    location: None,
  }
}

fn build_adhoc_anonymous_enum_def(variant: &EdnTag, payloads: &[TypedExpr]) -> Option<Arc<CalcitEnumDef>> {
  let value_cell = if payloads.is_empty() {
    Calcit::Nil
  } else {
    let items: Vec<Calcit> = payloads.iter().map(|p| p.ty.to_calcit()).collect();
    Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
  };
  let struct_def = CalcitStructDef::from_fields(EdnTag::new("AnonymousEnum"), vec![variant.clone()]);
  let struct_val = CalcitStructValue::from_values(Arc::new(struct_def), vec![value_cell]);
  CalcitEnumDef::from_struct(struct_val)
    .ok()
    .map(|def| Arc::new(def.with_definition_ref(CORE_NS, "AnonymousEnum")))
}

fn infer_buflist_local_elem_type<'a>(
  buf_sym: &Arc<str>,
  buf_idx: u16,
  raw_body: impl Iterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut pushed_tys: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  let mut preview_scope = scope.clone();
  for stmt in raw_body {
    collect_buflist_writes(buf_sym, buf_idx, stmt, &mut preview_scope, compiled, &mut pushed_tys);
  }
  if pushed_tys.is_empty() {
    return None;
  }
  let elem_ty = infer_homogeneous_type(pushed_tys.iter());
  if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) {
    None
  } else {
    Some(elem_ty)
  }
}

fn collect_buflist_writes(
  buf_sym: &Arc<str>,
  buf_idx: u16,
  expr: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
  out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let Calcit::List(items) = expr else {
    return;
  };
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
      let saved = scope.clone();
      if let Some(Calcit::List(pair)) = items.get(1)
        && let (Some(Calcit::Local(local)), Some(raw_init)) = (pair.first(), pair.get(1))
      {
        collect_buflist_writes(buf_sym, buf_idx, raw_init, scope, compiled, out);
        let init = lower_expr(raw_init, scope, compiled);
        let local_ty = normalize_lexical_type_vars(&local.type_info);
        let ty = if !matches!(local_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          local_ty
        } else {
          init.ty
        };
        scope.insert((local.sym.clone(), local.idx), ty);
      }
      for child in items.iter().skip(2) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
      *scope = saved;
    }
    Some(Calcit::Proc(CalcitProc::NativeBufListPush)) if items.len() == 3 => {
      if let Some(Calcit::Local(target)) = items.get(1)
        && target.sym == *buf_sym
        && target.idx == buf_idx
        && let Some(val_expr) = items.get(2)
      {
        let lowered = lower_expr(val_expr, scope, compiled);
        out.push(lowered.ty);
      }
      for child in items.iter().skip(1) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeBufListConcat)) if items.len() == 3 => {
      if let Some(Calcit::Local(target)) = items.get(1)
        && target.sym == *buf_sym
        && target.idx == buf_idx
        && let Some(xs_expr) = items.get(2)
      {
        let lowered = lower_expr(xs_expr, scope, compiled);
        if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&lowered.ty).as_ref() {
          out.push(elem.clone());
        }
      }
      for child in items.iter().skip(1) {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
    Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Quote, _)) => {}
    _ => {
      for child in items.iter() {
        collect_buflist_writes(buf_sym, buf_idx, child, scope, compiled, out);
      }
    }
  }
}

fn lower_quote_expr(items: &CalcitList) -> TypedExpr {
  let Some(datum) = items.get(1) else {
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
      location: None,
    };
  };
  match datum {
    Calcit::Unit => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Unit),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    },
    Calcit::Nil => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Nil),
      kind: TypedExprKind::Literal(TypedLiteral::Nil),
      location: None,
    },
    Calcit::Bool(b) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Bool),
      kind: TypedExprKind::Literal(TypedLiteral::Bool(*b)),
      location: None,
    },
    Calcit::Number(n) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(*n)),
      location: None,
    },
    Calcit::Str(s) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(s.clone())),
      location: None,
    },
    Calcit::Tag(t) => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Tag),
      kind: TypedExprKind::Literal(TypedLiteral::Tag(t.clone())),
      location: None,
    },
    Calcit::Symbol { sym, .. } => TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Symbol),
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::TurnSymbol,
        args: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(sym.clone())),
          location: None,
        }],
      },
      location: None,
    },
    Calcit::List(xs) => {
      let mut elems = Vec::with_capacity(xs.len());
      for item in xs.iter() {
        let sub_list = CalcitList::from(&[Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)), item.clone()]);
        let lowered = lower_quote_expr(&sub_list);
        if matches!(lowered.kind, TypedExprKind::Opaque(_)) || is_dynamic_expr_type(&lowered.ty) {
          return TypedExpr {
            ty: DYNAMIC_TYPE.clone(),
            kind: TypedExprKind::Opaque(Calcit::List(Arc::new(CalcitList::from(&[
              Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
              datum.clone(),
            ])))),
            location: None,
          };
        }
        elems.push(lowered);
      }
      let hom = infer_homogeneous_type(elems.iter().map(|e| &e.ty));
      if elems.is_empty() || !is_dynamic_expr_type(&hom) {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(hom.clone())),
          kind: TypedExprKind::ListLiteral {
            elem_ty: hom,
            elements: elems,
          },
          location: None,
        }
      } else {
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(elems.iter().map(|e| e.ty.clone()).collect()))),
          kind: TypedExprKind::TupleLiteral { elements: elems },
          location: None,
        }
      }
    }
    other => TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(CalcitList::from(&[
        Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
        other.clone(),
      ])))),
      location: None,
    },
  }
}

fn lower_args_with_spread<'a, I>(
  raw_iter: I,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> (Vec<TypedExpr>, Vec<usize>, Vec<&'a Calcit>)
where
  I: Iterator<Item = &'a Calcit>,
{
  let mut args = Vec::new();
  let mut spread_indices = Vec::new();
  let mut raw_args = Vec::new();
  let mut next_is_spread = false;
  for item in raw_iter {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    if next_is_spread {
      spread_indices.push(args.len());
      next_is_spread = false;
    }
    raw_args.push(item);
    args.push(lower_expr(item, scope, compiled));
  }
  (args, spread_indices, raw_args)
}

fn lower_list_literal_with_spread(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let mut segments: Vec<TypedExpr> = Vec::new();
  let mut current_elems: Vec<TypedExpr> = Vec::new();
  let mut elem_tys: Vec<Arc<CalcitTypeAnnotation>> = Vec::new();
  let mut fixed_tuple_slots: Option<Vec<Arc<CalcitTypeAnnotation>>> = Some(Vec::new());
  let mut next_is_spread = false;
  for item in items.iter().skip(1) {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    if next_is_spread {
      next_is_spread = false;
      if !current_elems.is_empty() {
        let seg_elem_ty = infer_homogeneous_type(current_elems.iter().map(|e| &e.ty));
        let elems = std::mem::take(&mut current_elems);
        segments.push(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::List(seg_elem_ty)),
          kind: TypedExprKind::ListLiteral {
            elem_ty: DYNAMIC_TYPE.clone(),
            elements: elems,
          },
          location: None,
        });
      }
      let spread_expr = lower_expr(item, scope, compiled);
      let spread_elem_ty = match CalcitTypeAnnotation::expand_schema_alias(&spread_expr.ty).as_ref() {
        CalcitTypeAnnotation::List(inner) => {
          fixed_tuple_slots = None;
          inner.clone()
        }
        CalcitTypeAnnotation::Tuple(slots) => {
          if let Some(acc) = &mut fixed_tuple_slots {
            acc.extend(slots.iter().cloned());
          }
          CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone())
        }
        _ => {
          fixed_tuple_slots = None;
          DYNAMIC_TYPE.clone()
        }
      };
      elem_tys.push(spread_elem_ty);
      segments.push(spread_expr);
    } else {
      let lowered = lower_expr(item, scope, compiled);
      if let Some(acc) = &mut fixed_tuple_slots {
        acc.push(lowered.ty.clone());
      }
      elem_tys.push(lowered.ty.clone());
      current_elems.push(lowered);
    }
  }
  if !current_elems.is_empty() {
    let seg_elem_ty = infer_homogeneous_type(current_elems.iter().map(|e| &e.ty));
    segments.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(seg_elem_ty)),
      kind: TypedExprKind::ListLiteral {
        elem_ty: DYNAMIC_TYPE.clone(),
        elements: current_elems,
      },
      location: None,
    });
  }
  let unified_elem_ty = infer_homogeneous_type(elem_tys.iter());
  for seg in &mut segments {
    if let TypedExprKind::ListLiteral { elem_ty, elements } = &mut seg.kind {
      let seg_ty = if matches!(unified_elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
        infer_homogeneous_type(elements.iter().map(|e| &e.ty))
      } else {
        unified_elem_ty.clone()
      };
      *elem_ty = seg_ty.clone();
      seg.ty = Arc::new(CalcitTypeAnnotation::List(seg_ty));
    }
  }
  let list_ty = match (&unified_elem_ty.as_ref(), fixed_tuple_slots) {
    (CalcitTypeAnnotation::Dynamic, Some(slots)) if slots.iter().all(|s| !is_dynamic_expr_type(s)) => {
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots)))
    }
    _ => Arc::new(CalcitTypeAnnotation::List(unified_elem_ty.clone())),
  };
  if segments.is_empty() {
    TypedExpr {
      ty: list_ty,
      kind: TypedExprKind::ListLiteral {
        elem_ty: unified_elem_ty,
        elements: vec![],
      },
      location: None,
    }
  } else {
    TypedExpr {
      ty: list_ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListConcat,
        args: segments,
      },
      location: None,
    }
  }
}

fn find_assert_type_for_local<'a>(
  sym: &Arc<str>,
  idx: u16,
  exprs: impl IntoIterator<Item = &'a Calcit>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  for expr in exprs {
    let Calcit::List(items) = expr else {
      continue;
    };
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => {
        if let (Some(Calcit::Local(loc)), Some(type_form)) = (items.get(1), items.get(2))
          && loc.idx == idx
          && loc.sym == *sym
        {
          let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
            .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
            .and_then(Result::ok);
          let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
            desugared.as_ref().unwrap_or(type_form),
            &[],
          ));
          if matches!(parsed.as_ref(), CalcitTypeAnnotation::Fn(_)) {
            return Some(parsed);
          }
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        if let Some(Calcit::List(pair)) = items.get(1)
          && let Some(init) = pair.get(1)
          && let Some(found) = find_assert_type_for_local(sym, idx, std::iter::once(init))
        {
          return Some(found);
        }
        if let Some(found) = find_assert_type_for_local(sym, idx, items.iter().skip(2)) {
          return Some(found);
        }
      }
      _ => {}
    }
  }
  None
}

fn infer_local_lambda_fn_schema_from_calls<'a>(
  sym: &Arc<str>,
  idx: u16,
  fn_items: &CalcitList,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if fn_items.get(3).is_some_and(is_hint_fn_form) {
    return None;
  }
  let Some(Calcit::List(raw_params)) = fn_items.get(2) else {
    return None;
  };
  let mut fixed_count = 0usize;
  let mut has_rest = false;
  let mut next_is_rest = false;
  for p in raw_params.iter() {
    if matches!(p, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      has_rest = true;
      next_is_rest = true;
      continue;
    }
    if matches!(p, Calcit::Local(_)) {
      if next_is_rest {
        next_is_rest = false;
      } else {
        fixed_count += 1;
      }
    }
  }
  if fixed_count == 0 && !has_rest {
    return None;
  }
  infer_local_fn_schema_by_arity(sym, idx, fixed_count, has_rest, exprs, scope, compiled)
}

fn infer_local_runtime_fn_schema_from_calls<'a>(
  sym: &Arc<str>,
  idx: u16,
  info: &crate::calcit::CalcitFn,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if info.body.first().is_some_and(is_hint_fn_form) {
    return None;
  }
  match info.args.as_ref() {
    crate::calcit::CalcitFnArgs::Args(param_indices) => {
      if param_indices.is_empty() {
        return None;
      }
      infer_local_fn_schema_by_arity(sym, idx, param_indices.len(), false, exprs, scope, compiled)
    }
    crate::calcit::CalcitFnArgs::MarkedArgs(labels) => {
      let mut fixed_count = 0usize;
      let mut has_rest = false;
      let mut next_is_rest = false;
      for label in labels {
        match label {
          crate::calcit::CalcitArgLabel::RestMark => {
            has_rest = true;
            next_is_rest = true;
          }
          crate::calcit::CalcitArgLabel::Idx(_) => {
            if next_is_rest {
              next_is_rest = false;
            } else {
              fixed_count += 1;
            }
          }
        }
      }
      if fixed_count == 0 && !has_rest {
        return None;
      }
      infer_local_fn_schema_by_arity(sym, idx, fixed_count, has_rest, exprs, scope, compiled)
    }
  }
}

fn infer_local_fn_schema_by_arity<'a>(
  sym: &Arc<str>,
  idx: u16,
  fixed_count: usize,
  has_rest: bool,
  exprs: impl IntoIterator<Item = &'a Calcit>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<Arc<CalcitTypeAnnotation>> {
  struct ScanCtx<'s> {
    sym: &'s Arc<str>,
    idx: u16,
    fixed_count: usize,
    has_rest: bool,
    inferred_fixed: Option<Vec<Arc<CalcitTypeAnnotation>>>,
    inferred_rest: Option<Arc<CalcitTypeAnnotation>>,
  }
  impl ScanCtx<'_> {
    fn record_call_tys(&mut self, call_tys: Vec<Arc<CalcitTypeAnnotation>>) {
      if !call_tys.iter().all(|t| !is_dynamic_expr_type(t)) {
        return;
      }
      if !self.has_rest {
        if call_tys.len() == self.fixed_count && self.inferred_fixed.is_none() {
          self.inferred_fixed = Some(call_tys);
        }
      } else if call_tys.len() >= self.fixed_count {
        if self.inferred_fixed.is_none() {
          self.inferred_fixed = Some(call_tys[..self.fixed_count].to_vec());
        }
        if call_tys.len() > self.fixed_count {
          let rest_elem = infer_homogeneous_type(call_tys[self.fixed_count..].iter());
          if !is_dynamic_expr_type(&rest_elem)
            && (self.inferred_rest.is_none() || matches!(self.inferred_rest.as_deref(), Some(CalcitTypeAnnotation::Never)))
          {
            self.inferred_rest = Some(rest_elem);
          }
        } else if self.inferred_rest.is_none() {
          self.inferred_rest = Some(Arc::new(CalcitTypeAnnotation::Never));
        }
      }
    }
    fn scan(
      &mut self,
      expr: &Calcit,
      scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
      compiled: &program::CompiledProgram,
    ) {
      let Calcit::List(items) = expr else {
        return;
      };
      match items.first() {
        Some(Calcit::Local(loc))
          if loc.idx == self.idx
            && loc.sym == *self.sym
            && (if self.has_rest {
              items.len() > self.fixed_count
            } else {
              items.len() == self.fixed_count + 1
            }) =>
        {
          let arg_tys: Vec<Arc<CalcitTypeAnnotation>> = items.iter().skip(1).map(|a| lower_expr(a, scope, compiled).ty).collect();
          self.record_call_tys(arg_tys);
        }
        Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => {
          if let Some(Calcit::Local(loc)) = items.get(1)
            && loc.idx == self.idx
            && loc.sym == *self.sym
          {
            let mut call_tys = Vec::new();
            let mut next_spread = false;
            for a in items.iter().skip(2) {
              if matches!(a, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
                next_spread = true;
                continue;
              }
              let ty = lower_expr(a, scope, compiled).ty;
              if next_spread {
                next_spread = false;
                match CalcitTypeAnnotation::expand_schema_alias(&ty).as_ref() {
                  CalcitTypeAnnotation::Tuple(slots) => call_tys.extend(slots.iter().cloned()),
                  CalcitTypeAnnotation::List(elem) => {
                    let target_len = if self.has_rest { self.fixed_count + 1 } else { self.fixed_count };
                    while call_tys.len() < target_len {
                      call_tys.push(elem.clone());
                    }
                  }
                  _ => {}
                }
              } else {
                call_tys.push(ty);
              }
            }
            self.record_call_tys(call_tys);
          }
          for child in items.iter().skip(2) {
            self.scan(child, scope, compiled);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => {}
        _ => {
          for child in items.iter() {
            self.scan(child, scope, compiled);
          }
        }
      }
    }
  }
  let mut ctx = ScanCtx {
    sym,
    idx,
    fixed_count,
    has_rest,
    inferred_fixed: None,
    inferred_rest: None,
  };
  let mut preview_scope = scope.clone();
  for expr in exprs {
    ctx.scan(expr, &mut preview_scope, compiled);
  }
  let arg_types = ctx.inferred_fixed?;
  let rest_type = if has_rest {
    Some(ctx.inferred_rest.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)))
  } else {
    None
  };
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type: DYNAMIC_TYPE.clone(),
    fn_kind: crate::calcit::SchemaKind::Fn,
    rest_type,
    features: Arc::new(HashSet::new()),
  }))))
}

fn lower_call_spread_expr(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(raw_callee) = items.get(1) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  if let Calcit::Symbol { sym, .. } = raw_callee
    && sym.as_ref() == "js-array"
  {
    let (args, spread_indices, _) = lower_args_with_spread(items.iter().skip(2), scope, compiled);
    return TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::JsObject),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
        receiver: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::JsObject),
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global { name: Arc::from("Array") }),
          location: None,
        }),
        method: Arc::from("of"),
        args,
        spread_indices,
        optional: false,
      }),
      location: None,
    };
  }
  let mut segments: Vec<(bool, TypedExpr)> = Vec::new();
  let mut synth_args: Vec<TypedExpr> = Vec::new();
  let mut next_is_spread = false;
  let mut all_fixed_slots = true;
  for item in items.iter().skip(2) {
    if matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      next_is_spread = true;
      continue;
    }
    let lowered = lower_expr(item, scope, compiled);
    if next_is_spread {
      match CalcitTypeAnnotation::expand_schema_alias(&lowered.ty).as_ref() {
        CalcitTypeAnnotation::List(elem) => {
          all_fixed_slots = false;
          synth_args.push(TypedExpr {
            ty: elem.clone(),
            kind: TypedExprKind::Literal(TypedLiteral::Unit),
            location: None,
          });
        }
        CalcitTypeAnnotation::Tuple(slots) => {
          if let TypedExprKind::TupleLiteral { elements } = &lowered.kind
            && elements.len() == slots.len()
          {
            synth_args.extend(elements.iter().cloned());
          } else {
            for slot in slots.iter() {
              synth_args.push(TypedExpr {
                ty: slot.clone(),
                kind: TypedExprKind::Literal(TypedLiteral::Unit),
                location: None,
              });
            }
          }
        }
        _ => {
          all_fixed_slots = false;
        }
      }
      segments.push((true, lowered));
      next_is_spread = false;
    } else {
      synth_args.push(lowered.clone());
      segments.push((false, lowered));
    }
  }
  if segments.is_empty() {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  }
  let orig_segments = segments.clone();
  let first_spread_pos = segments.iter().position(|(is_spread, _)| *is_spread).unwrap_or(segments.len());
  let mut fixed_prefix_args: Vec<TypedExpr> = Vec::with_capacity(first_spread_pos);
  let mut tail_segments: Vec<(bool, TypedExpr)> = Vec::new();
  for (idx, seg) in segments.into_iter().enumerate() {
    if idx < first_spread_pos {
      fixed_prefix_args.push(seg.1);
    } else {
      tail_segments.push(seg);
    }
  }
  let tail_elem_tys: Vec<Arc<CalcitTypeAnnotation>> = tail_segments
    .iter()
    .map(|(is_spread, expr)| {
      if *is_spread {
        match CalcitTypeAnnotation::expand_schema_alias(&expr.ty).as_ref() {
          CalcitTypeAnnotation::List(inner) => inner.clone(),
          CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
            .cloned()
            .unwrap_or_else(|| DYNAMIC_TYPE.clone()),
          CalcitTypeAnnotation::Never => Arc::new(CalcitTypeAnnotation::Never),
          _ => DYNAMIC_TYPE.clone(),
        }
      } else {
        expr.ty.clone()
      }
    })
    .collect();
  let any_arg_diverges = fixed_prefix_args
    .iter()
    .any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never))
    || tail_segments
      .iter()
      .any(|(_, expr)| matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never));
  let tail_elem_ty = infer_homogeneous_type(tail_elem_tys.iter());
  let tail_list_ty = if matches!(tail_elem_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && all_fixed_slots
    && synth_args.iter().skip(first_spread_pos).all(|a| !is_dynamic_expr_type(&a.ty))
  {
    Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      synth_args.iter().skip(first_spread_pos).map(|a| a.ty.clone()).collect(),
    )))
  } else {
    Arc::new(CalcitTypeAnnotation::List(tail_elem_ty))
  };
  let tail_args_list = if tail_segments.is_empty() {
    TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      kind: TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::Never),
        elements: vec![],
      },
      location: None,
    }
  } else if tail_segments.len() == 1 && tail_segments[0].0 {
    let only = tail_segments.into_iter().next().unwrap().1;
    if matches!(only.ty.as_ref(), CalcitTypeAnnotation::Never) {
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
        kind: TypedExprKind::CallProc {
          proc: CalcitProc::NativeListConcat,
          args: vec![only],
        },
        location: None,
      }
    } else {
      only
    }
  } else {
    let list_parts: Vec<TypedExpr> = tail_segments
      .into_iter()
      .map(|(is_spread, expr)| {
        if is_spread {
          expr
        } else {
          let single_ty = Arc::new(CalcitTypeAnnotation::List(expr.ty.clone()));
          TypedExpr {
            ty: single_ty,
            kind: TypedExprKind::ListLiteral {
              elem_ty: expr.ty.clone(),
              elements: vec![expr],
            },
            location: None,
          }
        }
      })
      .collect();
    TypedExpr {
      ty: tail_list_ty,
      kind: TypedExprKind::CallProc {
        proc: CalcitProc::NativeListConcat,
        args: list_parts,
      },
      location: None,
    }
  };
  if let Calcit::Method(method_name, method_kind) = raw_callee {
    if matches!(method_kind, MethodKind::InvokeNative | MethodKind::InvokeNativeOptional)
      && let Some(recv) = synth_args.first()
    {
      let mut fixed_prefix = Vec::new();
      let mut spread_indices = Vec::new();
      let mut raw_iter = items.iter().skip(3);
      while let Some(raw_arg) = raw_iter.next() {
        if matches!(raw_arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
          if let Some(spread_raw) = raw_iter.next() {
            spread_indices.push(fixed_prefix.len());
            fixed_prefix.push(lower_expr(spread_raw, scope, compiled));
          }
        } else {
          fixed_prefix.push(lower_expr(raw_arg, scope, compiled));
        }
      }
      return TypedExpr {
        ty: js_nullish_host_type(),
        kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
          receiver: Box::new(recv.clone()),
          method: method_name.clone(),
          args: fixed_prefix,
          spread_indices,
          optional: matches!(method_kind, MethodKind::InvokeNativeOptional),
        }),
        location: None,
      };
    }
    let ext_hint = match method_kind {
      MethodKind::ExternalInvoke(h) | MethodKind::Invoke(h) => Some(h),
      _ => None,
    };
    if let Some(recv) = synth_args.first() {
      let effective_recv_ty = if !extract_external_traits_from_type(&recv.ty).is_empty() {
        Some(&recv.ty)
      } else {
        ext_hint.filter(|h| !extract_external_traits_from_type(h).is_empty())
      };
      if let Some(ext_ty) = effective_recv_ty {
        let js_prop = resolve_external_js_property_name(ext_ty, method_name);
        let mut fixed_prefix = Vec::new();
        let mut spread_indices = Vec::new();
        let mut raw_iter = items.iter().skip(3);
        while let Some(raw_arg) = raw_iter.next() {
          if matches!(raw_arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
            if let Some(spread_raw) = raw_iter.next() {
              spread_indices.push(fixed_prefix.len());
              fixed_prefix.push(lower_expr(spread_raw, scope, compiled));
            }
          } else {
            fixed_prefix.push(lower_expr(raw_arg, scope, compiled));
          }
        }
        let ret_ty = resolve_method_return_type_with_args(ext_ty, method_name, &synth_args[1..]).unwrap_or_else(js_nullish_host_type);
        return TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::MethodCall {
            receiver: Box::new(recv.clone()),
            method: js_prop.into(),
            args: fixed_prefix,
            spread_indices,
            optional: false,
          }),
          location: None,
        };
      }
    }
    let ret_ty = if any_arg_diverges {
      Arc::new(CalcitTypeAnnotation::Never)
    } else {
      synth_args
        .first()
        .and_then(|recv| {
          resolve_method_return_type_with_args(&recv.ty, method_name, &synth_args[1..])
            .or_else(|| ext_hint.and_then(|h| resolve_method_return_type_with_args(h, method_name, &synth_args[1..])))
        })
        .unwrap_or_else(|| DYNAMIC_TYPE.clone())
    };
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(method_name.clone())),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: ret_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&method-spread"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Proc(proc) = raw_callee {
    if *proc == CalcitProc::NativeTraitCall {
      let extract_method_tag = |expr: &TypedExpr| -> Option<EdnTag> {
        match &expr.kind {
          TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t.clone()),
          TypedExprKind::Literal(TypedLiteral::Str(s)) => {
            let trimmed = s.trim_start_matches(':').trim_start_matches('.');
            (!trimmed.is_empty()).then(|| EdnTag::from(trimmed))
          }
          _ => None,
        }
      };
      if all_fixed_slots
        && synth_args.len() >= 3
        && let Some(method) = extract_method_tag(&synth_args[1])
      {
        let has_non_lit_tuple_spread = orig_segments.iter().any(|(is_spread, seg_expr)| {
          *is_spread
            && match CalcitTypeAnnotation::expand_schema_alias(&seg_expr.ty).as_ref() {
              CalcitTypeAnnotation::Tuple(slots) => {
                !matches!(&seg_expr.kind, TypedExprKind::TupleLiteral { elements } if elements.len() == slots.len())
              }
              _ => false,
            }
        });
        let is_trivially_pure_arg = |e: &TypedExpr| {
          matches!(
            &e.kind,
            TypedExprKind::Literal(_) | TypedExprKind::TypeValue(_) | TypedExprKind::GlobalRef { .. }
          )
        };
        let mut exec_args: Vec<TypedExpr> = Vec::with_capacity(synth_args.len());
        let mut tuple_lets: Vec<(TypedParam, TypedExpr)> = Vec::new();
        let mut can_expand_exec = true;
        for (seg_idx, (is_spread, seg_expr)) in orig_segments.into_iter().enumerate() {
          if !is_spread {
            if has_non_lit_tuple_spread && !is_trivially_pure_arg(&seg_expr) {
              let tmp_sym: Arc<str> = Arc::from(format!("#arg_ord_{seg_idx}"));
              let tmp_idx = (61_000 + seg_idx) as u16;
              let tmp_ty = seg_expr.ty.clone();
              tuple_lets.push((
                TypedParam {
                  sym: tmp_sym.clone(),
                  idx: tmp_idx,
                  ty: tmp_ty.clone(),
                },
                seg_expr,
              ));
              exec_args.push(TypedExpr {
                ty: tmp_ty,
                kind: TypedExprKind::Local {
                  sym: tmp_sym,
                  idx: tmp_idx,
                },
                location: None,
              });
            } else {
              exec_args.push(seg_expr);
            }
            continue;
          }
          let expanded_seg_ty = CalcitTypeAnnotation::expand_schema_alias(&seg_expr.ty);
          let CalcitTypeAnnotation::Tuple(slots) = expanded_seg_ty.as_ref() else {
            can_expand_exec = false;
            break;
          };
          if let TypedExprKind::TupleLiteral { elements } = &seg_expr.kind
            && elements.len() == slots.len()
          {
            for (elem_i, elem) in elements.iter().cloned().enumerate() {
              if has_non_lit_tuple_spread && !is_trivially_pure_arg(&elem) {
                let tmp_sym: Arc<str> = Arc::from(format!("#tup_lit_{seg_idx}_{elem_i}"));
                let tmp_idx = (61_100 + seg_idx * 16 + elem_i) as u16;
                let tmp_ty = elem.ty.clone();
                tuple_lets.push((
                  TypedParam {
                    sym: tmp_sym.clone(),
                    idx: tmp_idx,
                    ty: tmp_ty.clone(),
                  },
                  elem,
                ));
                exec_args.push(TypedExpr {
                  ty: tmp_ty,
                  kind: TypedExprKind::Local {
                    sym: tmp_sym,
                    idx: tmp_idx,
                  },
                  location: None,
                });
              } else {
                exec_args.push(elem);
              }
            }
          } else {
            let tmp_sym: Arc<str> = Arc::from(format!("#tup_spread_{seg_idx}"));
            let tmp_idx = (61_200 + seg_idx) as u16;
            let tmp_ty = seg_expr.ty.clone();
            tuple_lets.push((
              TypedParam {
                sym: tmp_sym.clone(),
                idx: tmp_idx,
                ty: tmp_ty.clone(),
              },
              seg_expr,
            ));
            for (slot_i, slot_ty) in slots.iter().enumerate() {
              exec_args.push(TypedExpr {
                ty: slot_ty.clone(),
                kind: TypedExprKind::TupleNth {
                  tuple: Box::new(TypedExpr {
                    ty: tmp_ty.clone(),
                    kind: TypedExprKind::Local {
                      sym: tmp_sym.clone(),
                      idx: tmp_idx,
                    },
                    location: None,
                  }),
                  index: slot_i,
                },
                location: None,
              });
            }
          }
        }
        if can_expand_exec && exec_args.len() >= 3 {
          let mut exec_iter = exec_args.into_iter();
          let trait_ref = exec_iter.next().expect("checked >= 3");
          let _method_expr = exec_iter.next().expect("checked >= 3");
          let receiver = exec_iter.next().expect("checked >= 3");
          let extra_args: Vec<TypedExpr> = exec_iter.collect();
          let trait_def = items
            .get(2)
            .and_then(|e| resolve_trait_def_from_expr(e, compiled))
            .or_else(|| match trait_ref.ty.as_ref() {
              CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
              _ => None,
            });
          let ty = if any_arg_diverges {
            Arc::new(CalcitTypeAnnotation::Never)
          } else {
            trait_def
              .as_ref()
              .and_then(|t| lookup_trait_method_return_type_with_args(t, method.ref_str(), &receiver.ty, &extra_args))
              .unwrap_or_else(|| DYNAMIC_TYPE.clone())
          };
          let mut out_expr = TypedExpr {
            ty: ty.clone(),
            kind: TypedExprKind::TraitCall {
              trait_def,
              trait_ref: Box::new(trait_ref),
              method,
              receiver: Box::new(receiver),
              args: extra_args,
            },
            location: None,
          };
          for (binding, init) in tuple_lets.into_iter().rev() {
            out_expr = TypedExpr {
              ty: ty.clone(),
              kind: TypedExprKind::Let {
                binding,
                init: Box::new(init),
                body: vec![out_expr],
              },
              location: None,
            };
          }
          return out_expr;
        }
      }
      if !fixed_prefix_args.is_empty()
        && synth_args.len() >= 3
        && let Some(method_tag) = synth_args.get(1).and_then(extract_method_tag)
      {
        let trait_ref_ty = &fixed_prefix_args[0].ty;
        let receiver_ty = &synth_args[2].ty;
        let trait_def = items
          .get(2)
          .and_then(|e| resolve_trait_def_from_expr(e, compiled))
          .or_else(|| match trait_ref_ty.as_ref() {
            CalcitTypeAnnotation::Trait(t) | CalcitTypeAnnotation::DynTrait(t) => Some(t.clone()),
            _ => None,
          });
        if let Some(ret_ty) = trait_def
          .as_ref()
          .and_then(|t| lookup_trait_method_return_type_with_args(t, method_tag.ref_str(), receiver_ty, &synth_args[3..]))
          && !is_dynamic_expr_type(&ret_ty)
        {
          let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
          call_args.push(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::String),
            kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(CalcitProc::NativeTraitCall.as_ref()))),
            location: None,
          });
          call_args.extend(fixed_prefix_args);
          call_args.push(tail_args_list);
          return TypedExpr {
            ty: if any_arg_diverges {
              Arc::new(CalcitTypeAnnotation::Never)
            } else {
              ret_ty
            },
            kind: TypedExprKind::CallDirect {
              callee_ns: Arc::from(CORE_NS),
              callee_def: Arc::from("&apply-proc"),
              args: call_args,
            },
            location: None,
          };
        }
      }
    }
    let mut ty = infer_proc_return_type(*proc, &synth_args);
    if *proc == CalcitProc::List
      && is_dynamic_expr_type(&ty)
      && all_fixed_slots
      && synth_args.iter().all(|a| !is_dynamic_expr_type(&a.ty))
    {
      ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
        synth_args.iter().map(|a| a.ty.clone()).collect(),
      )));
    }
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(proc.as_ref()))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Import(imp) = raw_callee
    && imp.ns.as_ref() == CORE_NS
    && imp.def.as_ref() == "nth"
    && all_fixed_slots
    && synth_args.len() == 2
    && let CalcitTypeAnnotation::Tuple(slots) = CalcitTypeAnnotation::expand_schema_alias(&synth_args[0].ty).as_ref()
    && let TypedExprKind::Literal(TypedLiteral::Number(n)) = synth_args[1].kind
    && n >= 0.0
    && n.fract() == 0.0
    && let Some(slot_ty) = slots.get(n as usize).cloned()
  {
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(CalcitProc::NativeListNth.as_ref()))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        slot_ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  if let Calcit::Import(imp) = raw_callee
    && imp.ns.as_ref() == CORE_NS
    && imp.def.as_ref() == "dissoc"
    && let Some(first_arg) = fixed_prefix_args.first()
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(&first_arg.ty).as_ref(),
      CalcitTypeAnnotation::Map(_, _)
    )
  {
    let map_ty = first_arg.ty.clone();
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("&map:dissoc"))),
      location: None,
    });
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    return TypedExpr {
      ty: if any_arg_diverges {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        map_ty
      },
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&apply-proc"),
        args: call_args,
      },
      location: None,
    };
  }
  let mut callee = lower_expr(raw_callee, scope, compiled);
  let base_ty = if let Calcit::Import(imp) = raw_callee {
    let imported_ret = infer_import_call_return_type(imp, &callee.ty, &synth_args);
    if !matches!(imported_ret.as_ref(), CalcitTypeAnnotation::Dynamic) {
      imported_ret
    } else {
      callee
        .ty
        .resolve_to_fn()
        .map(|sig| {
          let args_have_never = synth_args.iter().any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never));
          normalize_lexical_type_vars(
            &instantiate_matching_fn_case(&sig, &synth_args, args_have_never)
              .unwrap_or_else(|| instantiate_fn_signature_return(&sig, &synth_args)),
          )
        })
        .unwrap_or(imported_ret)
    }
  } else {
    callee
      .ty
      .resolve_to_fn()
      .map(|sig| {
        let args_have_never = synth_args.iter().any(|a| matches!(a.ty.as_ref(), CalcitTypeAnnotation::Never));
        normalize_lexical_type_vars(
          &instantiate_matching_fn_case(&sig, &synth_args, args_have_never)
            .unwrap_or_else(|| instantiate_fn_signature_return(&sig, &synth_args)),
        )
      })
      .unwrap_or_else(|| DYNAMIC_TYPE.clone())
  };
  if matches!(raw_callee, Calcit::Import(_))
    && is_dynamic_expr_type(&callee.ty)
    && !is_dynamic_expr_type(&base_ty)
    && synth_args.iter().all(|a| !is_dynamic_expr_type(&a.ty))
  {
    let (arg_types, rest_type) = if all_fixed_slots {
      (synth_args.iter().map(|a| a.ty.clone()).collect(), None)
    } else if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&tail_args_list.ty).as_ref() {
      (fixed_prefix_args.iter().map(|a| a.ty.clone()).collect(), Some(elem.clone()))
    } else {
      (synth_args.iter().map(|a| a.ty.clone()).collect(), None)
    };
    callee.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type: base_ty.clone(),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type,
      features: Arc::new(HashSet::new()),
    })));
  }
  let ty = if any_arg_diverges {
    Arc::new(CalcitTypeAnnotation::Never)
  } else {
    base_ty
  };
  if fixed_prefix_args.is_empty() {
    TypedExpr {
      ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("apply"),
        args: vec![callee, tail_args_list],
      },
      location: None,
    }
  } else {
    let mut call_args = Vec::with_capacity(2 + fixed_prefix_args.len());
    call_args.push(callee);
    call_args.extend(fixed_prefix_args);
    call_args.push(tail_args_list);
    TypedExpr {
      ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("&call-spread"),
        args: call_args,
      },
      location: None,
    }
  }
}

fn lower_data_shape_syntax_expr(
  syntax: CalcitSyntax,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(raw_input) = items.get(1) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let Some(type_form) = items.get(2) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let input = lower_expr(raw_input, scope, compiled);
  let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
    .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
    .and_then(Result::ok);
  let target_ty = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
    desugared.as_ref().unwrap_or(type_form),
    &[],
  ));
  let lowering_ns = current_lowering_ns();
  let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
  let shape_graph = items.get(3).and_then(DataShapeGraph::from_calcit_handle).or_else(|| match syntax {
    CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::TryParseCirruEdnAs => {
      DataShapeGraph::build(target_ty.as_ref(), default_ns).ok().map(Arc::new)
    }
    CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs => {
      DataShapeGraph::build_open(target_ty.as_ref(), default_ns).ok().map(Arc::new)
    }
    CalcitSyntax::EncodeMapAs => DataShapeGraph::build_for_encode(target_ty.as_ref(), default_ns).ok().map(Arc::new),
    _ => None,
  });
  let Some(graph) = shape_graph else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let resolved_target_ty = resolve_target_type_from_shape_graph(&graph, &target_ty);
  let allow_wire_rewrite = match extract_wire_parse_source(raw_input) {
    Some((is_json, _, _)) => !shape_graph_mentions_wire_enum(&graph, is_json),
    None => !shape_graph_mentions_wire_enum(&graph, true) && !shape_graph_mentions_wire_enum(&graph, false),
  };
  let input = if matches!(syntax, CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs)
    && !is_dynamic_expr_type(&resolved_target_ty)
    && allow_wire_rewrite
  {
    try_lower_closed_wire_expr(raw_input, scope, compiled).unwrap_or(input)
  } else {
    input
  };
  let (callee_def, return_ty) = match syntax {
    CalcitSyntax::ParseCirruEdnAs => ("parse-cirru-edn-as", resolved_target_ty),
    CalcitSyntax::TryParseCirruEdnAs => (
      "try-parse-cirru-edn-as",
      core_result_type(resolved_target_ty, Arc::new(CalcitTypeAnnotation::String)),
    ),
    CalcitSyntax::DecodeMapAs => ("decode-map-as", resolved_target_ty),
    CalcitSyntax::TryDecodeMapAs => (
      "try-decode-map-as",
      core_result_type(resolved_target_ty, Arc::new(CalcitTypeAnnotation::String)),
    ),
    CalcitSyntax::EncodeMapAs => ("encode-map-as", infer_encoded_map_return_type(&graph)),
    _ => unreachable!("non-data-shape syntax"),
  };
  let shape_json = serialize_data_shape_graph_json(&graph);
  let shape_arg = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::String),
    kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json))),
    location: None,
  };
  TypedExpr {
    ty: return_ty,
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from(callee_def),
      args: vec![input, shape_arg],
    },
    location: None,
  }
}

fn resolve_target_type_from_shape_graph(graph: &DataShapeGraph, fallback: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match graph.nodes.get(graph.root) {
    Some(DataShapeNode::Struct { nominal, type_args, .. }) => {
      if type_args.is_empty() {
        Arc::new(CalcitTypeAnnotation::StructValue(nominal.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(type_args.to_vec())))
      }
    }
    Some(DataShapeNode::Enum { nominal, type_args, .. }) => {
      if type_args.is_empty() {
        Arc::new(CalcitTypeAnnotation::EnumValue(nominal.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(type_args.to_vec())))
      }
    }
    _ => fallback.clone(),
  }
}

fn infer_encoded_map_return_type(graph: &DataShapeGraph) -> Arc<CalcitTypeAnnotation> {
  let graph_is_closed = !graph.nodes.iter().any(|n| matches!(n, DataShapeNode::Dynamic));
  let mut active_stack = Vec::new();
  let mut memo = HashMap::new();
  let mut root_cycle = None;
  infer_encoded_node_type(graph, graph.root, graph_is_closed, &mut active_stack, &mut memo, &mut root_cycle).unwrap_or_else(|| {
    if graph_is_closed {
      encoded_wire_value_type()
    } else {
      DYNAMIC_TYPE.clone()
    }
  })
}

fn encoded_wire_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("encoded-data"))))
}

fn merge_cycle_pos(dst: &mut Option<usize>, src: Option<usize>) {
  if let Some(p) = src {
    *dst = Some(dst.map_or(p, |cur| cur.min(p)));
  }
}

fn infer_encoded_node_type(
  graph: &DataShapeGraph,
  node_id: usize,
  graph_is_closed: bool,
  active_stack: &mut Vec<usize>,
  memo: &mut HashMap<usize, Option<Arc<CalcitTypeAnnotation>>>,
  out_cycle_pos: &mut Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(cached) = memo.get(&node_id) {
    return cached.clone();
  }
  if let Some(pos) = active_stack.iter().position(|&id| id == node_id) {
    merge_cycle_pos(out_cycle_pos, Some(pos));
    return graph_is_closed.then(encoded_wire_value_type);
  }
  let my_pos = active_stack.len();
  active_stack.push(node_id);
  let mut child_cycle: Option<usize> = None;
  let res = match graph.nodes.get(node_id) {
    None | Some(DataShapeNode::Dynamic) => None,
    Some(DataShapeNode::Nil) => Some(Arc::new(CalcitTypeAnnotation::Nil)),
    Some(DataShapeNode::Unit) => Some(Arc::new(CalcitTypeAnnotation::Unit)),
    Some(DataShapeNode::Bool) => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    Some(DataShapeNode::Number | DataShapeNode::Numeric(_)) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    Some(DataShapeNode::String) => Some(Arc::new(CalcitTypeAnnotation::String)),
    Some(DataShapeNode::Symbol) => Some(Arc::new(CalcitTypeAnnotation::Symbol)),
    Some(DataShapeNode::Tag) => Some(Arc::new(CalcitTypeAnnotation::Tag)),
    Some(DataShapeNode::Buffer) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    Some(DataShapeNode::CirruQuote) => Some(Arc::new(CalcitTypeAnnotation::CirruQuote)),
    Some(DataShapeNode::Ref(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::Ref(t, Default::default()))),
    Some(DataShapeNode::MapOption { .. }) => graph_is_closed.then(encoded_wire_value_type),
    Some(DataShapeNode::List(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::List(t))),
    Some(DataShapeNode::Set(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::Set(t))),
    Some(DataShapeNode::Map { key, value }) => {
      if let (Some(k_ty), Some(v_ty)) = (
        infer_encoded_node_type(graph, *key, graph_is_closed, active_stack, memo, &mut child_cycle),
        infer_encoded_node_type(graph, *value, graph_is_closed, active_stack, memo, &mut child_cycle),
      ) {
        Some(Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty)))
      } else {
        None
      }
    }
    Some(DataShapeNode::Tuple(slots)) => {
      let mut slot_tys = Vec::with_capacity(slots.len());
      let mut ok = true;
      for slot in slots {
        if let Some(st) = infer_encoded_node_type(graph, *slot, graph_is_closed, active_stack, memo, &mut child_cycle) {
          slot_tys.push(st);
        } else {
          ok = false;
          break;
        }
      }
      ok.then(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys))))
    }
    Some(DataShapeNode::Struct { fields, .. }) => {
      let mut field_tys = Vec::with_capacity(fields.len());
      let mut ok = true;
      for (_, idx) in fields {
        let actual_idx = match graph.nodes.get(*idx) {
          Some(DataShapeNode::MapOption { inner, .. }) => *inner,
          _ => *idx,
        };
        if let Some(ft) = infer_encoded_node_type(graph, actual_idx, graph_is_closed, active_stack, memo, &mut child_cycle) {
          field_tys.push(ft);
        } else {
          ok = false;
          break;
        }
      }
      if !ok {
        None
      } else {
        let mut val_ty = infer_homogeneous_type(field_tys.iter());
        if is_dynamic_expr_type(&val_ty) {
          if graph_is_closed {
            val_ty = encoded_wire_value_type();
            Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)))
          } else {
            None
          }
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)))
        }
      }
    }
    Some(DataShapeNode::Enum {
      nominal,
      type_args,
      variants,
      ..
    }) => {
      fn shape_node_transforms_value(
        graph: &crate::calcit::data_shape::DataShapeGraph,
        node_id: usize,
        seen: &mut HashSet<usize>,
      ) -> bool {
        if !seen.insert(node_id) {
          return false;
        }
        match graph.nodes.get(node_id) {
          Some(
            crate::calcit::data_shape::DataShapeNode::Struct { .. }
            | crate::calcit::data_shape::DataShapeNode::MapOption { .. }
            | crate::calcit::data_shape::DataShapeNode::Union { .. }
            | crate::calcit::data_shape::DataShapeNode::Dynamic,
          ) => true,
          Some(
            crate::calcit::data_shape::DataShapeNode::List(inner)
            | crate::calcit::data_shape::DataShapeNode::Set(inner)
            | crate::calcit::data_shape::DataShapeNode::Ref(inner),
          ) => shape_node_transforms_value(graph, *inner, seen),
          Some(crate::calcit::data_shape::DataShapeNode::Tuple(slots)) => {
            slots.iter().any(|s| shape_node_transforms_value(graph, *s, seen))
          }
          Some(crate::calcit::data_shape::DataShapeNode::Map { key, value }) => {
            shape_node_transforms_value(graph, *key, seen) || shape_node_transforms_value(graph, *value, seen)
          }
          Some(crate::calcit::data_shape::DataShapeNode::Enum { variants, .. }) => variants
            .iter()
            .any(|(_, ps)| ps.iter().any(|p| shape_node_transforms_value(graph, *p, seen))),
          _ => false,
        }
      }
      fn encode_type_arg(arg: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
        let expanded = CalcitTypeAnnotation::expand_schema_alias(arg);
        if is_dynamic_expr_type(&expanded)
          || expanded.resolve_to_struct().is_some()
          || expanded.resolve_to_union().is_some()
          || expanded.is_option_type()
        {
          return encoded_wire_value_type();
        }
        match expanded.as_ref() {
          CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(encode_type_arg(inner))),
          CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(encode_type_arg(inner))),
          CalcitTypeAnnotation::Ref(inner, kind) => Arc::new(CalcitTypeAnnotation::Ref(encode_type_arg(inner), *kind)),
          CalcitTypeAnnotation::Tuple(slots) => {
            Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots.iter().map(encode_type_arg).collect())))
          }
          CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(encode_type_arg(k), encode_type_arg(v))),
          _ => arg.clone(),
        }
      }
      let any_transformed = variants
        .iter()
        .any(|(_, payloads)| payloads.iter().any(|p| shape_node_transforms_value(graph, *p, &mut HashSet::new())));
      if type_args.is_empty() {
        if !any_transformed {
          Some(Arc::new(CalcitTypeAnnotation::EnumValue(nominal.clone())))
        } else {
          graph_is_closed.then(encoded_wire_value_type)
        }
      } else if !any_transformed {
        Some(Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(type_args.to_vec()))))
      } else if graph_is_closed {
        let encoded_args: Vec<Arc<CalcitTypeAnnotation>> = type_args.iter().map(encode_type_arg).collect();
        let mut generics_subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
        for (g, enc_arg) in nominal.generics().iter().zip(encoded_args.iter()) {
          let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
          generics_subst.insert(Arc::from(bare), enc_arg.clone());
          generics_subst.insert(Arc::from(format!("'{bare}")), enc_arg.clone());
        }
        let mut schema_preserved = nominal.generics().len() == encoded_args.len();
        let mut all_ok = true;
        for (v_tag, payloads) in variants {
          let decl_var = nominal.variants().iter().find(|v| &v.tag == v_tag);
          if decl_var.as_ref().is_none_or(|dv| dv.payload_types().len() != payloads.len()) {
            schema_preserved = false;
          }
          for (p_idx, p) in payloads.iter().enumerate() {
            let Some(actual_enc_ty) = infer_encoded_node_type(graph, *p, graph_is_closed, active_stack, memo, &mut child_cycle) else {
              all_ok = false;
              break;
            };
            if schema_preserved && let Some(dv) = decl_var {
              let expected_enc_ty = dv.payload_types()[p_idx].substitute_type_vars(&generics_subst);
              if CalcitTypeAnnotation::expand_schema_alias(&expected_enc_ty)
                != CalcitTypeAnnotation::expand_schema_alias(&actual_enc_ty)
              {
                schema_preserved = false;
              }
            }
          }
          if !all_ok {
            break;
          }
        }
        if !all_ok {
          None
        } else if schema_preserved {
          Some(Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(encoded_args))))
        } else {
          Some(encoded_wire_value_type())
        }
      } else {
        None
      }
    }
    Some(DataShapeNode::Union { members, .. }) => {
      let mut member_tys = Vec::with_capacity(members.len());
      let mut ok = true;
      for m in members {
        if let Some(mt) = infer_encoded_node_type(graph, *m, graph_is_closed, active_stack, memo, &mut child_cycle) {
          member_tys.push(mt);
        } else {
          ok = false;
          break;
        }
      }
      if !ok {
        None
      } else {
        let hom = infer_homogeneous_type(member_tys.iter());
        if !is_dynamic_expr_type(&hom) {
          Some(hom)
        } else {
          graph_is_closed.then(encoded_wire_value_type)
        }
      }
    }
    Some(DataShapeNode::FfiResource) => None,
  };
  active_stack.pop();
  if child_cycle.is_none_or(|p| p >= my_pos) {
    memo.insert(node_id, res.clone());
  } else {
    merge_cycle_pos(out_cycle_pos, child_cycle);
  }
  res
}

fn serialize_data_shape_graph_json(graph: &DataShapeGraph) -> String {
  let mut nodes_json = Vec::with_capacity(graph.nodes.len());
  for node in &graph.nodes {
    let entry = match node {
      DataShapeNode::Dynamic => r#"{"k":"dynamic"}"#.to_owned(),
      DataShapeNode::Nil => r#"{"k":"nil"}"#.to_owned(),
      DataShapeNode::Unit => r#"{"k":"unit"}"#.to_owned(),
      DataShapeNode::Bool => r#"{"k":"bool"}"#.to_owned(),
      DataShapeNode::Number => r#"{"k":"number"}"#.to_owned(),
      DataShapeNode::Numeric(kind) => format!(r#"{{"k":"numeric","kind":{}}}"#, json_escape_str(kind.canonical_name())),
      DataShapeNode::String => r#"{"k":"string"}"#.to_owned(),
      DataShapeNode::Symbol => r#"{"k":"symbol"}"#.to_owned(),
      DataShapeNode::Tag => r#"{"k":"tag"}"#.to_owned(),
      DataShapeNode::Buffer => r#"{"k":"buffer"}"#.to_owned(),
      DataShapeNode::CirruQuote => r#"{"k":"quote"}"#.to_owned(),
      DataShapeNode::FfiResource => r#"{"k":"ffi_resource"}"#.to_owned(),
      DataShapeNode::MapOption {
        nominal,
        nominal_path,
        inner,
      } => {
        let enum_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref().map(|r| r.to_string()))
          .unwrap_or_else(|| format!("calcit.core/{}", nominal.name().ref_str()));
        format!(
          r#"{{"k":"map_option","id":{},"name":{},"inner":{inner}}}"#,
          json_escape_str(&enum_id),
          json_escape_str(nominal.name().ref_str()),
        )
      }
      DataShapeNode::List(inner) => format!(r#"{{"k":"list","inner":{inner}}}"#),
      DataShapeNode::Tuple(slots) => {
        let slots_str: Vec<String> = slots.iter().map(usize::to_string).collect();
        format!(r#"{{"k":"tuple","slots":[{}]}}"#, slots_str.join(","))
      }
      DataShapeNode::Set(inner) => format!(r#"{{"k":"set","inner":{inner}}}"#),
      DataShapeNode::Map { key, value } => format!(r#"{{"k":"map","key":{key},"value":{value}}}"#),
      DataShapeNode::Ref(inner) => format!(r#"{{"k":"ref","inner":{inner}}}"#),
      DataShapeNode::Struct {
        nominal,
        nominal_path,
        fields,
        ..
      } => {
        let struct_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref.as_deref().map(str::to_owned))
          .unwrap_or_else(|| nominal.name.ref_str().to_owned());
        let fields_str: Vec<String> = fields
          .iter()
          .map(|(tag, idx)| format!("[{},{}]", json_escape_str(tag.ref_str()), idx))
          .collect();
        format!(
          r#"{{"k":"struct","id":{},"name":{},"fields":[{}]}}"#,
          json_escape_str(&struct_id),
          json_escape_str(nominal.name.ref_str()),
          fields_str.join(",")
        )
      }
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        variants,
        ..
      } => {
        let enum_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref().map(|r| r.to_string()))
          .unwrap_or_else(|| nominal.name().ref_str().to_owned());
        let variants_str: Vec<String> = variants
          .iter()
          .map(|(tag, payloads)| {
            let p_str: Vec<String> = payloads.iter().map(usize::to_string).collect();
            format!("[{},[{}]]", json_escape_str(tag.ref_str()), p_str.join(","))
          })
          .collect();
        format!(
          r#"{{"k":"enum","id":{},"name":{},"variants":[{}]}}"#,
          json_escape_str(&enum_id),
          json_escape_str(nominal.name().ref_str()),
          variants_str.join(",")
        )
      }
      DataShapeNode::Union { name, members, .. } => {
        let m_str: Vec<String> = members.iter().map(usize::to_string).collect();
        format!(
          r#"{{"k":"union","name":{},"members":[{}]}}"#,
          json_escape_str(name),
          m_str.join(",")
        )
      }
    };
    nodes_json.push(entry);
  }
  format!(r#"{{"root":{},"nodes":[{}]}}"#, graph.root, nodes_json.join(","))
}

fn json_escape_str(s: &str) -> String {
  let mut out = String::with_capacity(s.len() + 2);
  out.push('"');
  for ch in s.chars() {
    match ch {
      '"' => out.push_str("\\\""),
      '\\' => out.push_str("\\\\"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
      c => out.push(c),
    }
  }
  out.push('"');
  out
}

fn extract_internal_impl_method_name(def_name: &str) -> Option<String> {
  let rest = def_name.strip_prefix('&')?;
  let (_, after_scope) = rest.split_once(':')?;
  let method = match after_scope.split_once(":impl-") {
    Some((m, _)) => m,
    None => after_scope,
  };
  if method.is_empty() { None } else { Some(method.to_owned()) }
}

fn is_empty_container_expr(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => elements.is_empty(),
    TypedExprKind::MapLiteral { entries, .. } => entries.is_empty(),
    _ => false,
  }
}

fn type_has_empty_never_slot(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  let empty = |inner: &Arc<T>| matches!(inner.as_ref(), T::Never) || type_has_empty_never_slot(inner);
  match ty {
    T::List(member) | T::Set(member) => empty(member),
    T::Map(key, value) => empty(key) || empty(value),
    T::Enum(_, args) | T::TypeRef(_, args) if ty.resolve_to_enum().is_some() => args.iter().any(empty),
    _ => false,
  }
}

/// Converge an empty container accumulator (`[]`, `{}`, `#{}`, `Option :none`)
/// in a fold call to the closed accumulator type returned by its callback, and
/// coerce the seed expression so downstream codegen sees the closed container.
fn converge_fold_empty_seed(
  seed: &mut TypedExpr,
  callback_expr: &TypedExpr,
  elem_tys: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  if !is_empty_container_expr(seed) && !type_has_empty_never_slot(&seed.ty) {
    return seed.ty.clone();
  }
  let Some(callback) = callback_expr.ty.resolve_to_fn() else {
    return seed.ty.clone();
  };
  let mut witness_args = Vec::with_capacity(1 + elem_tys.len());
  witness_args.push(TypedExpr {
    ty: seed.ty.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  for elem_ty in elem_tys {
    witness_args.push(TypedExpr {
      ty: elem_ty.clone(),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    });
  }
  let result = instantiate_fn_signature_return(&callback, &witness_args);
  let same_empty_container = match (&seed.kind, CalcitTypeAnnotation::expand_schema_alias(&result).as_ref()) {
    (TypedExprKind::ListLiteral { elements, .. }, CalcitTypeAnnotation::List(_)) => elements.is_empty(),
    (TypedExprKind::SetLiteral { elements, .. }, CalcitTypeAnnotation::Set(_)) => elements.is_empty(),
    (TypedExprKind::MapLiteral { entries, .. }, CalcitTypeAnnotation::Map(_, _)) => entries.is_empty(),
    _ => false,
  };
  if !is_dynamic_expr_type(&result)
    && !result.contains_type_var()
    && !type_has_empty_never_slot(&result)
    && (same_empty_container || seed.ty.as_ref().is_proven_for(result.as_ref()))
  {
    coerce_expr_to_expected_type(seed, &result);
    return result;
  }
  seed.ty.clone()
}

fn specialize_proc_hof_callbacks(
  proc: CalcitProc,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  use CalcitProc::*;
  match proc {
    NativeListSort | Sort if args.len() == 2 => {
      if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &[elem.clone(), elem.clone()], None, scope, compiled);
      }
    }
    NativeListFoldl | Foldl if args.len() == 3 => match CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
        let elem = elem.clone();
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&elem));
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), elem], Some(&acc), scope, compiled);
      }
      CalcitTypeAnnotation::Map(k, v) => {
        let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&pair));
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), pair], Some(&acc), scope, compiled);
      }
      _ => {}
    },
    NativeMapFoldKv if args.len() == 3 => {
      if let CalcitTypeAnnotation::Map(k, v) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        let (k, v) = (k.clone(), v.clone());
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], &[k.clone(), v.clone()]);
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), k, v], Some(&acc), scope, compiled);
      }
    }
    NativeListFoldlShortcut | FoldrShortcut if args.len() == 4 => {
      let acc = infer_homogeneous_type([&args[1].ty, &args[2].ty].into_iter());
      match CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, elem.clone()], None, scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, pair], None, scope, compiled);
        }
        _ => {}
      }
    }
    _ => {}
  }
}

fn specialize_import_hof_callbacks(
  import: &CalcitImport,
  callee_ty: &Arc<CalcitTypeAnnotation>,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if import.ns.as_ref() == CORE_NS && !args.is_empty() {
    let first_expanded = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty);
    match (import.def.as_ref(), args.len()) {
      (
        "filter" | "&list:filter" | "map" | "&list:map" | "any?" | "every?" | "find" | "find-index" | "each" | "group-by"
        | "filter-map",
        2,
      ) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), None, scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[pair], None, scope, compiled);
        }
        _ => {}
      },
      ("&set:filter" | "&set:map", 2) => {
        if let CalcitTypeAnnotation::Set(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), None, scope, compiled);
        }
      }
      ("map-indexed", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(
            raw_args[1],
            &mut args[1],
            &[Arc::new(CalcitTypeAnnotation::Number), elem.clone()],
            None,
            scope,
            compiled,
          );
        }
      }
      ("&map:map-list" | "map-list" | "&map:map", 2) => {
        if let CalcitTypeAnnotation::Map(k, v) = first_expanded.as_ref() {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[pair], None, scope, compiled);
        }
      }
      ("&fn:map", 2) => {
        if let Some(g_sig) = args[1].ty.resolve_to_fn() {
          specialize_fn_map_left_callback(raw_args[0], &mut args[0], &g_sig, None, scope, compiled);
        }
      }
      ("&list:filter-pair" | "&list:map-pair", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          match CalcitTypeAnnotation::expand_schema_alias(elem).as_ref() {
            CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
              specialize_callback_expr_arg(
                raw_args[1],
                &mut args[1],
                &[slots[0].clone(), slots[1].clone()],
                None,
                scope,
                compiled,
              );
            }
            CalcitTypeAnnotation::List(inner) => {
              specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner.clone(), inner.clone()], None, scope, compiled);
            }
            CalcitTypeAnnotation::Never => {
              let unit = Arc::new(CalcitTypeAnnotation::Unit);
              specialize_callback_expr_arg(raw_args[1], &mut args[1], &[unit.clone(), unit], None, scope, compiled);
            }
            _ => {}
          }
        }
      }
      ("map-list-kv" | "filter-map-kv", 2) => {
        if let CalcitTypeAnnotation::Map(k, v) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[k.clone(), v.clone()], None, scope, compiled);
        }
      }
      ("sort" | "&list:sort", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[elem.clone(), elem.clone()], None, scope, compiled);
        }
      }
      ("fold" | "foldl" | "reduce" | "&list:foldl", 3) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          let elem = elem.clone();
          let (seed_slice, cb_slice) = args.split_at_mut(2);
          let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&elem));
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), elem], Some(&acc), scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          let (seed_slice, cb_slice) = args.split_at_mut(2);
          let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&pair));
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), pair], Some(&acc), scope, compiled);
        }
        _ => {}
      },
      ("update", 3) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) => {
          specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(elem), Some(elem), scope, compiled);
        }
        CalcitTypeAnnotation::Map(_, val) => {
          specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(val), Some(val), scope, compiled);
        }
        _ => {
          if let Some((_, field_ty)) =
            extract_literal_tag_expr(&args[1]).and_then(|tag| resolve_struct_field_by_name(&first_expanded, tag.ref_str()))
          {
            specialize_callback_expr_arg(
              raw_args[2],
              &mut args[2],
              std::slice::from_ref(&field_ty),
              Some(&field_ty),
              scope,
              compiled,
            );
          } else if first_expanded.resolve_to_struct().is_some() && extract_literal_tag_expr(&args[1]).is_some() {
            let dead_param = Arc::new(CalcitTypeAnnotation::Unit);
            specialize_callback_expr_arg(
              raw_args[2],
              &mut args[2],
              std::slice::from_ref(&dead_param),
              Some(&dead_param),
              scope,
              compiled,
            );
          } else if let Some(enum_def) = resolve_enum_def_from_type(&first_expanded) {
            if let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
              && n >= 1.0
              && n.fract() == 0.0
              && let Some(slot_ty) = homogeneous_enum_payload_slot_type(&first_expanded, &enum_def, (n as usize) - 1)
            {
              specialize_callback_expr_arg(
                raw_args[2],
                &mut args[2],
                std::slice::from_ref(&slot_ty),
                Some(&slot_ty),
                scope,
                compiled,
              );
            } else if enum_def.variants().len() == 1 {
              let payloads = enum_def.variants()[0].payload_types();
              let hom = infer_homogeneous_type(payloads.iter());
              if !is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
                specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(&hom), Some(&hom), scope, compiled);
              }
            }
          }
        }
      },
      ("swap!", n) if n >= 2 => {
        if let CalcitTypeAnnotation::Ref(inner, _) = first_expanded.as_ref() {
          let mut cb_params = Vec::with_capacity(args.len() - 1);
          cb_params.push(inner.clone());
          for extra in args.iter().skip(2) {
            cb_params.push(extra.ty.clone());
          }
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &cb_params, Some(inner), scope, compiled);
        }
      }
      ("option:map" | "option:and-then" | "option:filter", 2) => {
        if let Some(inner) = extract_option_inner_type(&args[0].ty).or_else(|| extract_option_inner_type(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner], None, scope, compiled);
        }
      }
      ("option:fold", 3) => {
        if let Some(inner) = extract_option_inner_type(&args[0].ty).or_else(|| extract_option_inner_type(&first_expanded)) {
          let out = args[1].ty.clone();
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[inner], Some(&out), scope, compiled);
        }
      }
      ("result:map" | "result:and-then", 2) => {
        if let Some((ok_ty, _)) = extract_result_inner_types(&args[0].ty).or_else(|| extract_result_inner_types(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[ok_ty], None, scope, compiled);
        }
      }
      ("result:map-err" | "result:unwrap-or-else", 2) => {
        if let Some((_, err_ty)) = extract_result_inner_types(&args[0].ty).or_else(|| extract_result_inner_types(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[err_ty], None, scope, compiled);
        }
      }
      ("&list:apply", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_list_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), scope, compiled);
        }
      }
      ("foldr-shortcut" | "&list:foldl-shortcut", 4) => {
        let acc = infer_homogeneous_type([&args[1].ty, &args[2].ty].into_iter());
        match first_expanded.as_ref() {
          CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
            specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, elem.clone()], None, scope, compiled);
          }
          CalcitTypeAnnotation::Map(k, v) => {
            let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
            specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, pair], None, scope, compiled);
          }
          _ => {}
        }
      }
      ("apply", 2) => {
        if let Some(fn_sig) = args[0].ty.resolve_to_fn()
          && fn_sig.rest_type.is_none()
          && fn_sig.arg_types.iter().all(|t| !is_dynamic_expr_type(t) && !t.contains_type_var())
        {
          let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(fn_sig.arg_types.clone())));
          coerce_expr_to_expected_type(&mut args[1], &tuple_ty);
        }
      }
      _ => {}
    }
  }
  if let Some(fn_sig) = callee_ty.resolve_to_fn() {
    specialize_fn_sig_callbacks(&fn_sig, raw_args, args, scope, compiled);
  }
}

fn lower_cirru_quote_literal(node: &cirru_parser::Cirru) -> TypedExpr {
  let edn_text = cirru_edn::format(&cirru_edn::Edn::Quote(node.clone()), true).unwrap_or_else(|_| "quote ()".to_owned());
  TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::CirruQuote),
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from("parse-cirru-edn-as"),
      args: vec![
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(edn_text))),
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(r#"{"v":3,"root":0,"nodes":[{"k":"quote"}]}"#))),
          location: None,
        },
      ],
    },
    location: None,
  }
}

fn expr_references_local(expr: &TypedExpr, sym: &str, idx: u16) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym: s, idx: i } => s.as_ref() == sym && *i == idx,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Lambda(f) => {
      if f.params.iter().any(|p| p.sym.as_ref() == sym && p.idx == idx)
        || f.rest_param.as_ref().is_some_and(|p| p.sym.as_ref() == sym && p.idx == idx)
      {
        return false;
      }
      f.body.iter().any(|b| expr_references_local(b, sym, idx))
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_references_local(init, sym, idx)
        || (!(binding.sym.as_ref() == sym && binding.idx == idx) && body.iter().any(|b| expr_references_local(b, sym, idx)))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_references_local(cond, sym, idx)
        || expr_references_local(then_branch, sym, idx)
        || expr_references_local(else_branch, sym, idx)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_references_local(x, sym, idx)),
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => expr_references_local(callee, sym, idx) || args.iter().any(|x| expr_references_local(x, sym, idx)),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_references_local(trait_ref, sym, idx)
        || expr_references_local(receiver, sym, idx)
        || args.iter().any(|x| expr_references_local(x, sym, idx))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_references_local(v, sym, idx)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_references_local(target, sym, idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_references_local(target, sym, idx) || updates.iter().any(|u| expr_references_local(&u.value, sym, idx))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_references_local(scrutinee, sym, idx)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.sym.as_ref() == sym && b.idx == idx),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_references_local(&arm.body, sym, idx)
        })
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_references_local(k, sym, idx) || expr_references_local(v, sym, idx)),
    TypedExprKind::ResetRef { target, value } => expr_references_local(target, sym, idx) || expr_references_local(value, sym, idx),
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| found = found || expr_references_local(c, sym, idx));
      found
    }
  }
}

fn compose_fn_map_signature(f_sig: &CalcitFnTypeAnnotation, g_sig: &CalcitFnTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
  let mut f_rename: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for g in f_sig.generics.iter() {
    let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
    let fresh = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__fmap_{bare}"))));
    f_rename.insert(g.clone(), fresh.clone());
    f_rename.insert(Arc::from(bare), fresh.clone());
    f_rename.insert(Arc::from(format!("'{bare}")), fresh);
  }
  let f_param0 = f_sig
    .arg_types
    .first()
    .or(f_sig.rest_type.as_ref())
    .map(|t| t.substitute_type_vars(&f_rename));
  let f_ret = f_sig.return_type.substitute_type_vars(&f_rename);
  let mut left_bindings = HashMap::new();
  let mut right_bindings = HashMap::new();
  if let Some(p0) = &f_param0 {
    collect_type_var_bindings(p0, &g_sig.return_type, &mut left_bindings);
    left_bindings.retain(|name, _| {
      f_rename
        .values()
        .any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(owned) if owned.as_ref() == name.trim_start_matches('\'')))
    });
    if !g_sig.generics.is_empty() {
      let required_output = p0.substitute_type_vars(&left_bindings);
      collect_type_var_bindings(&g_sig.return_type, &required_output, &mut right_bindings);
      right_bindings.retain(|name, _| {
        let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
        g_sig
          .generics
          .iter()
          .any(|g| crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'') == bare)
      });
    }
  }
  let mut out_sig = g_sig.clone();
  out_sig.arg_types = out_sig.arg_types.iter().map(|t| t.substitute_type_vars(&right_bindings)).collect();
  out_sig.rest_type = out_sig.rest_type.as_ref().map(|t| t.substitute_type_vars(&right_bindings));
  let mapped_return = f_ret.substitute_type_vars(&left_bindings);
  out_sig.return_type = normalize_lexical_type_vars(&mapped_return);
  let mut free = HashSet::new();
  for a in &out_sig.arg_types {
    collect_free_type_var_names(a, &mut free);
  }
  if let Some(r) = &out_sig.rest_type {
    collect_free_type_var_names(r, &mut free);
  }
  collect_free_type_var_names(&out_sig.return_type, &mut free);
  let enclosing = current_lowering_generics();
  let kept_generics: Vec<Arc<str>> = out_sig
    .generics
    .iter()
    .filter(|g| {
      let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
      free.contains(bare) && !enclosing.iter().any(|eg| eg.as_ref() == bare)
    })
    .cloned()
    .collect();
  out_sig.generics = Arc::new(kept_generics);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(out_sig)))
}

fn extend_branch_join_member_forms(ty: &CalcitTypeAnnotation, out: &mut Vec<Calcit>) {
  if matches!(ty, CalcitTypeAnnotation::Never) {
    return;
  }
  if let CalcitTypeAnnotation::Custom(c) = ty
    && let Calcit::UnionDef(u) = c.as_ref()
  {
    let decl_ns = u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
    for member in u.members() {
      let qualified = if let Some(ns) = decl_ns {
        qualify_schema_type_refs_in_ns(&member, ns)
      } else {
        member
      };
      extend_branch_join_member_forms(&qualified, out);
    }
    return;
  }
  let form = branch_join_member_to_calcit(ty);
  if !out.contains(&form) {
    out.push(form);
  }
}

fn branch_join_member_to_calcit(ty: &CalcitTypeAnnotation) -> Calcit {
  let sym_info = || {
    Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from(CORE_NS),
      at_def: Arc::from("type-annotation"),
    })
  };
  let app = |head: &str, args: &[Calcit]| -> Calcit {
    let mut items = Vec::with_capacity(args.len() + 2);
    items.push(Calcit::Symbol {
      sym: Arc::from("::"),
      info: sym_info(),
      location: None,
    });
    items.push(Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      Calcit::Symbol {
        sym: Arc::from(head),
        info: sym_info(),
        location: None,
      },
    ]))));
    items.extend_from_slice(args);
    Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
  };
  let quoted = |name: &str| -> Calcit {
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      Calcit::Symbol {
        sym: Arc::from(name),
        info: sym_info(),
        location: None,
      },
    ])))
  };
  match ty {
    CalcitTypeAnnotation::List(inner) => app("List", &[branch_join_member_to_calcit(inner)]),
    CalcitTypeAnnotation::Set(inner) => app("Set", &[branch_join_member_to_calcit(inner)]),
    CalcitTypeAnnotation::Map(k, v) => app("Map", &[branch_join_member_to_calcit(k), branch_join_member_to_calcit(v)]),
    CalcitTypeAnnotation::Tuple(xs) => {
      let args: Vec<Calcit> = xs.iter().map(|x| branch_join_member_to_calcit(x)).collect();
      app("Tuple", &args)
    }
    CalcitTypeAnnotation::StructValue(s) => Calcit::StructDef(s.clone()),
    CalcitTypeAnnotation::EnumValue(e) => Calcit::EnumDef(e.clone()),
    CalcitTypeAnnotation::StructDef(_) => quoted("StructDef"),
    CalcitTypeAnnotation::EnumDef(_) => quoted("EnumDef"),
    CalcitTypeAnnotation::Trait(_) if ty.resolve_to_external_object_trait_with_ref().is_none() => quoted("Trait"),
    CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
      Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin" => {
        if let Some(def_ref) = u.definition_ref() {
          quoted(def_ref)
        } else {
          let mut forms = Vec::new();
          extend_branch_join_member_forms(ty, &mut forms);
          Calcit::UnionDef(Arc::new(crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), forms)))
        }
      }
      Calcit::Impl(_) => quoted("Impl"),
      Calcit::Tag(t) => match t.ref_str() {
        "struct-def" => quoted("StructDef"),
        "enum-def" => quoted("EnumDef"),
        "union-def" => quoted("UnionDef"),
        "trait" => quoted("Trait"),
        "impl" => quoted("Impl"),
        _ => ty.to_calcit(),
      },
      _ => ty.to_calcit(),
    },
    CalcitTypeAnnotation::Struct(s, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      if let Some(def_ref) = &s.definition_ref {
        app(def_ref, &mapped)
      } else {
        ty.to_calcit()
      }
    }
    CalcitTypeAnnotation::Enum(e, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      if let Some(def_ref) = e.definition_ref() {
        app(def_ref, &mapped)
      } else {
        ty.to_calcit()
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      app(name.trim_start_matches('\''), &mapped)
    }
    _ => ty.to_calcit(),
  }
}

fn sanitize_unconstrained_lambda_params(lambda: &mut TypedFn) {
  for param in &mut lambda.params {
    if matches!(param.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !lambda.body.iter().any(|b| expr_references_local(b, param.sym.as_ref(), param.idx))
    {
      param.ty = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__unused_{}", param.idx))));
    }
  }
  if lambda.rest_param.is_none()
    && lambda.body.len() == 1
    && matches!(lambda.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let TypedExprKind::Local { sym, idx } = &lambda.body[0].kind
    && let Some(pos) = lambda
      .params
      .iter()
      .position(|p| p.sym == *sym && p.idx == *idx && matches!(p.ty.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    let tv = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__id_{idx}"))));
    lambda.params[pos].ty = tv.clone();
    lambda.body[0].ty = tv.clone();
    lambda.return_ty = tv;
  }
}

fn is_pure_inlineable_callable_init(raw_init: &Calcit) -> bool {
  match raw_init {
    Calcit::Proc(_) | Calcit::Import(_) | Calcit::Fn { .. } => true,
    Calcit::List(xs) => match xs.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => true,
      Some(Calcit::Import(imp))
        if imp.ns.as_ref() == CORE_NS && matches!(imp.def.as_ref(), "&fn:mappend" | "&fn:map") && xs.len() == 3 =>
      {
        is_pure_inlineable_callable_init(&xs[1]) && is_pure_inlineable_callable_init(&xs[2])
      }
      Some(Calcit::Import(imp))
        if imp.ns.as_ref() == CALCIT_INTERNAL_NS
          && matches!(
            extract_internal_impl_method_name(imp.def.as_ref()).as_deref(),
            Some("mappend" | "map")
          )
          && xs.len() == 3 =>
      {
        is_pure_inlineable_callable_init(&xs[1]) && is_pure_inlineable_callable_init(&xs[2])
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitCall))
        if xs.len() == 5
          && xs
            .get(2)
            .and_then(extract_tag_from_calcit)
            .is_some_and(|t| matches!(t.ref_str(), "mappend" | "map")) =>
      {
        is_pure_inlineable_callable_init(&xs[3]) && is_pure_inlineable_callable_init(&xs[4])
      }
      Some(Calcit::Method(m, MethodKind::Invoke(_))) if matches!(m.as_ref(), "mappend" | "map") && xs.len() == 3 => {
        is_pure_inlineable_callable_init(&xs[1]) && is_pure_inlineable_callable_init(&xs[2])
      }
      _ => false,
    },
    _ => false,
  }
}

fn collect_free_local_syms_in_calcit(expr: &Calcit, bound: &HashSet<Arc<str>>, out: &mut HashSet<Arc<str>>) {
  match expr {
    Calcit::Local(loc) => {
      if !bound.contains(&loc.sym) {
        out.insert(loc.sym.clone());
      }
    }
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(b_loc)), Some(init)) = (pair.first(), pair.get(1))
      {
        collect_free_local_syms_in_calcit(init, bound, out);
        let mut inner = bound.clone();
        inner.insert(b_loc.sym.clone());
        for child in xs.iter().skip(2) {
          collect_free_local_syms_in_calcit(child, &inner, out);
        }
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
        let mut inner = bound.clone();
        if let Some(Calcit::List(ps)) = xs.get(2) {
          for p in ps.iter() {
            if let Calcit::Local(loc) = p {
              inner.insert(loc.sym.clone());
            }
          }
        }
        for child in xs.iter().skip(3) {
          collect_free_local_syms_in_calcit(child, &inner, out);
        }
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _))) {
        if let Some(scrutinee) = xs.get(1) {
          collect_free_local_syms_in_calcit(scrutinee, bound, out);
        }
        let branches: Vec<&Calcit> = if matches!(xs.get(2), Some(Calcit::EnumDef(_))) {
          match xs.get(3) {
            Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
            _ => vec![],
          }
        } else {
          xs.iter().skip(2).collect()
        };
        for branch in branches {
          if let Calcit::List(pair) = branch
            && let (Some(pat), Some(body)) = (pair.first(), pair.get(1))
          {
            let mut inner = bound.clone();
            if let Calcit::List(ps) = pat {
              for p in ps.iter().skip(1) {
                if let Calcit::Local(loc) = p {
                  inner.insert(loc.sym.clone());
                }
              }
            }
            collect_free_local_syms_in_calcit(body, &inner, out);
          }
        }
        return;
      }
      for child in xs.iter() {
        collect_free_local_syms_in_calcit(child, bound, out);
      }
    }
    Calcit::Map(m) => {
      for (k, v) in m.iter() {
        collect_free_local_syms_in_calcit(k, bound, out);
        collect_free_local_syms_in_calcit(v, bound, out);
      }
    }
    Calcit::Set(s) => {
      for v in s.iter() {
        collect_free_local_syms_in_calcit(v, bound, out);
      }
    }
    _ => {}
  }
}

struct LocalSubstCtx<'a> {
  target_sym: &'a str,
  target_idx: u16,
  replacement: &'a Calcit,
  free_syms: &'a HashSet<Arc<str>>,
}

fn substitute_local_in_calcit(
  expr: &Calcit,
  ctx: &LocalSubstCtx<'_>,
  enclosing_bound: &HashSet<Arc<str>>,
  capture_conflict: &mut bool,
  count: &mut usize,
) -> Calcit {
  match expr {
    Calcit::Local(loc) if loc.sym.as_ref() == ctx.target_sym && loc.idx == ctx.target_idx => {
      if !ctx.free_syms.is_disjoint(enclosing_bound) {
        *capture_conflict = true;
      }
      *count += 1;
      ctx.replacement.clone()
    }
    Calcit::List(xs) => {
      let count_before = *count;
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return expr.clone();
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(bound)), Some(init)) = (pair.first(), pair.get(1))
      {
        let new_init = substitute_local_in_calcit(init, ctx, enclosing_bound, capture_conflict, count);
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(Calcit::from(vec![pair[0].clone(), new_init]));
        if bound.sym.as_ref() == ctx.target_sym {
          out.extend(xs.iter().skip(2).cloned());
        } else {
          let mut inner_bound = enclosing_bound.clone();
          inner_bound.insert(bound.sym.clone());
          out.extend(
            xs.iter()
              .skip(2)
              .map(|child| substitute_local_in_calcit(child, ctx, &inner_bound, capture_conflict, count)),
          );
        }
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && xs.len() >= 3 {
        let mut inner_bound = enclosing_bound.clone();
        let mut shadowed = false;
        if let Calcit::List(ps) = &xs[2] {
          for item in ps.iter() {
            match item {
              Calcit::Local(loc) => {
                if loc.sym.as_ref() == ctx.target_sym {
                  shadowed = true;
                }
                inner_bound.insert(loc.sym.clone());
              }
              Calcit::Symbol { sym, .. } if sym.as_ref() == ctx.target_sym => {
                shadowed = true;
              }
              _ => {}
            }
          }
        }
        if shadowed {
          return expr.clone();
        }
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(xs[1].clone());
        out.push(xs[2].clone());
        out.extend(
          xs.iter()
            .skip(3)
            .map(|child| substitute_local_in_calcit(child, ctx, &inner_bound, capture_conflict, count)),
        );
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _)))
        && let Some(scrutinee) = xs.get(1)
      {
        let new_scrutinee = substitute_local_in_calcit(scrutinee, ctx, enclosing_bound, capture_conflict, count);
        let rewrite_branch = |branch: &Calcit, capture_conflict: &mut bool, count: &mut usize| -> Calcit {
          let Calcit::List(pair) = branch else {
            return branch.clone();
          };
          let (Some(pat), Some(body)) = (pair.first(), pair.get(1)) else {
            return branch.clone();
          };
          let mut inner_bound = enclosing_bound.clone();
          let mut shadowed = false;
          if let Calcit::List(ps) = pat {
            for item in ps.iter().skip(1) {
              match item {
                Calcit::Local(loc) => {
                  if loc.sym.as_ref() == ctx.target_sym {
                    shadowed = true;
                  }
                  inner_bound.insert(loc.sym.clone());
                }
                Calcit::Symbol { sym, .. } if sym.as_ref() == ctx.target_sym => {
                  shadowed = true;
                }
                _ => {}
              }
            }
          }
          if shadowed {
            return branch.clone();
          }
          let branch_before = *count;
          let new_body = substitute_local_in_calcit(body, ctx, &inner_bound, capture_conflict, count);
          if *count == branch_before {
            return branch.clone();
          }
          let mut new_pair = Vec::with_capacity(pair.len());
          new_pair.push(pat.clone());
          new_pair.push(new_body);
          new_pair.extend(pair.iter().skip(2).cloned());
          Calcit::from(new_pair)
        };
        if matches!(xs.get(2), Some(Calcit::EnumDef(_)))
          && let Some(Calcit::List(table)) = xs.get(3)
        {
          let new_table: Vec<Calcit> = table
            .iter()
            .map(|entry| {
              if matches!(entry, Calcit::Nil) {
                Calcit::Nil
              } else {
                rewrite_branch(entry, capture_conflict, count)
              }
            })
            .collect();
          if *count == count_before {
            return expr.clone();
          }
          let mut out = vec![xs[0].clone(), new_scrutinee, xs[2].clone(), Calcit::from(new_table)];
          out.extend(xs.iter().skip(4).cloned());
          return Calcit::from(out);
        }
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(new_scrutinee);
        out.extend(xs.iter().skip(2).map(|branch| rewrite_branch(branch, capture_conflict, count)));
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      let mapped: Vec<Calcit> = xs
        .iter()
        .map(|child| substitute_local_in_calcit(child, ctx, enclosing_bound, capture_conflict, count))
        .collect();
      if *count == count_before {
        expr.clone()
      } else {
        Calcit::from(mapped)
      }
    }
    Calcit::Map(m) => {
      let count_before = *count;
      let mut out = rpds::HashTrieMap::new_sync();
      for (k, v) in m.iter() {
        out.insert_mut(
          substitute_local_in_calcit(k, ctx, enclosing_bound, capture_conflict, count),
          substitute_local_in_calcit(v, ctx, enclosing_bound, capture_conflict, count),
        );
      }
      if *count == count_before { expr.clone() } else { Calcit::Map(out) }
    }
    Calcit::Set(s) => {
      let count_before = *count;
      let mut out = rpds::HashTrieSet::new_sync();
      for v in s.iter() {
        out.insert_mut(substitute_local_in_calcit(v, ctx, enclosing_bound, capture_conflict, count));
      }
      if *count == count_before { expr.clone() } else { Calcit::Set(out) }
    }
    other => other.clone(),
  }
}

fn expr_tree_is_static(expr: &TypedExpr) -> bool {
  if is_dynamic_expr_type(&expr.ty) || matches!(expr.ty.as_ref(), CalcitTypeAnnotation::DynFn) {
    return false;
  }
  match &expr.kind {
    TypedExprKind::Opaque(_) => false,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
    TypedExprKind::Lambda(f) => {
      !f.params
        .iter()
        .any(|p| is_dynamic_expr_type(&p.ty) || matches!(p.ty.as_ref(), CalcitTypeAnnotation::DynFn))
        && !f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))
        && !is_dynamic_expr_type(&f.return_ty)
        && f.body.iter().all(expr_tree_is_static)
    }
    TypedExprKind::Let { binding, init, body } => {
      !is_dynamic_expr_type(&binding.ty) && expr_tree_is_static(init) && body.iter().all(expr_tree_is_static)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_tree_is_static(cond) && expr_tree_is_static(then_branch) && expr_tree_is_static(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().all(expr_tree_is_static),
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => expr_tree_is_static(callee) && args.iter().all(expr_tree_is_static),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_tree_is_static(trait_ref) && expr_tree_is_static(receiver) && args.iter().all(expr_tree_is_static),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| expr_tree_is_static(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_tree_is_static(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_tree_is_static(target) && updates.iter().all(|u| expr_tree_is_static(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => expr_tree_is_static(scrutinee) && arms.iter().all(|a| expr_tree_is_static(&a.body)),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| expr_tree_is_static(k) && expr_tree_is_static(v)),
    TypedExprKind::ResetRef { target, value } => expr_tree_is_static(target) && expr_tree_is_static(value),
    TypedExprKind::JsHostBoundary(_) => true,
  }
}

fn scope_fingerprint(scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut entries: Vec<(&str, u16, String)> = scope
    .iter()
    .map(|((sym, idx), ty)| (sym.as_ref(), *idx, ty.to_brief_string()))
    .collect();
  entries.sort_unstable_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  for (sym, idx, ty_str) in entries {
    sym.hash(&mut hasher);
    idx.hash(&mut hasher);
    ty_str.hash(&mut hasher);
  }
  CURRENT_LOWERING_GENERICS.with(|slot| {
    for g in slot.borrow().iter() {
      g.hash(&mut hasher);
    }
  });
  hasher.finish()
}

fn try_inline_polymorphic_let_callable(
  local: &crate::calcit::CalcitLocal,
  raw_init: &Calcit,
  let_items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  if !is_pure_inlineable_callable_init(raw_init) {
    return None;
  }
  if let Calcit::List(fn_items) = raw_init
    && matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
    && fn_items.get(3).is_some_and(|first_body| match first_body {
      Calcit::List(xs) => {
        matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
          && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
      }
      _ => false,
    })
  {
    return None;
  }
  if find_assert_type_for_local(&local.sym, local.idx, let_items.iter().skip(2)).is_some() {
    return None;
  }
  let mut free_syms = HashSet::new();
  collect_free_local_syms_in_calcit(raw_init, &HashSet::new(), &mut free_syms);
  let subst_ctx = LocalSubstCtx {
    target_sym: local.sym.as_ref(),
    target_idx: local.idx,
    replacement: raw_init,
    free_syms: &free_syms,
  };
  let empty_bound = HashSet::new();
  let mut capture_conflict = false;
  let mut count = 0usize;
  let substituted: Vec<Calcit> = let_items
    .iter()
    .skip(2)
    .map(|b| substitute_local_in_calcit(b, &subst_ctx, &empty_bound, &mut capture_conflict, &mut count))
    .collect();
  if capture_conflict || count == 0 || count > 16 {
    return None;
  }
  if !matches!(raw_init, Calcit::Proc(_) | Calcit::Import(_))
    && !let_items
      .iter()
      .skip(2)
      .all(|b| local_only_used_as_direct_callee(b, local.sym.as_ref(), local.idx))
  {
    return None;
  }
  let site_key = (let_items as *const CalcitList as usize, scope_fingerprint(scope));
  let can_attempt = SPECULATIVE_INLINE_STATE.with(|slot| {
    let mut state = slot.borrow_mut();
    if state.remaining_budget == 0 || state.rejected_sites.contains(&site_key) {
      return false;
    }
    // Preview lowering can recurse even when the eventual substitution is unnecessary.
    state.remaining_budget -= 1;
    true
  });
  if !can_attempt {
    return None;
  }
  let mut preview_scope = scope.clone();
  let preview_init = lower_expr(raw_init, &mut preview_scope, compiled);
  let local_ty = normalize_lexical_type_vars(&local.type_info);
  let needs_poly_inline = is_dynamic_expr_type(&preview_init.ty)
    || matches!(preview_init.ty.as_ref(), CalcitTypeAnnotation::DynFn)
    || is_dynamic_expr_type(&local_ty)
    || matches!(local_ty.as_ref(), CalcitTypeAnnotation::DynFn);
  if !needs_poly_inline {
    return None;
  }
  let mut sub_scope = scope.clone();
  let lowered_body: Vec<TypedExpr> = substituted.iter().map(|b| lower_expr(b, &mut sub_scope, compiled)).collect();
  if !lowered_body.iter().all(expr_tree_is_static) {
    SPECULATIVE_INLINE_STATE.with(|slot| {
      slot.borrow_mut().rejected_sites.insert(site_key);
    });
    return None;
  }
  let ty = lowered_body
    .last()
    .map(|e| e.ty.clone())
    .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
  Some(TypedExpr {
    ty,
    kind: TypedExprKind::Do(lowered_body),
    location: None,
  })
}

fn local_only_used_as_direct_callee(expr: &Calcit, target_sym: &str, target_idx: u16) -> bool {
  match expr {
    Calcit::Local(loc) => !(loc.sym.as_ref() == target_sym && loc.idx == target_idx),
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return true;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(bound)), Some(init)) = (pair.first(), pair.get(1))
      {
        if !local_only_used_as_direct_callee(init, target_sym, target_idx) {
          return false;
        }
        if bound.sym.as_ref() == target_sym && bound.idx == target_idx {
          return true;
        }
        return xs
          .iter()
          .skip(2)
          .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx));
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
        let shadowed = xs.get(2).is_some_and(|p| match p {
          Calcit::List(ps) => ps
            .iter()
            .any(|item| matches!(item, Calcit::Local(loc) if loc.sym.as_ref() == target_sym && loc.idx == target_idx)),
          _ => false,
        });
        if shadowed {
          return true;
        }
        return xs
          .iter()
          .skip(3)
          .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx));
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _))) {
        let Some(scrutinee) = xs.get(1) else {
          return true;
        };
        if !local_only_used_as_direct_callee(scrutinee, target_sym, target_idx) {
          return false;
        }
        let branches: Vec<&Calcit> = if matches!(xs.get(2), Some(Calcit::EnumDef(_))) {
          match xs.get(3) {
            Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
            _ => vec![],
          }
        } else {
          xs.iter().skip(2).collect()
        };
        return branches.into_iter().all(|branch| {
          let Calcit::List(pair) = branch else {
            return true;
          };
          let (Some(pat), Some(body)) = (pair.first(), pair.get(1)) else {
            return true;
          };
          let shadowed = match pat {
            Calcit::List(ps) => ps
              .iter()
              .skip(1)
              .any(|item| matches!(item, Calcit::Local(loc) if loc.sym.as_ref() == target_sym && loc.idx == target_idx)),
            _ => false,
          };
          shadowed || local_only_used_as_direct_callee(body, target_sym, target_idx)
        });
      }
      if let Some(Calcit::Local(head_loc)) = xs.first()
        && head_loc.sym.as_ref() == target_sym
        && head_loc.idx == target_idx
      {
        return xs
          .iter()
          .skip(1)
          .all(|arg| local_only_used_as_direct_callee(arg, target_sym, target_idx));
      }
      xs.iter()
        .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx))
    }
    Calcit::Map(m) => m.iter().all(|(k, v)| {
      local_only_used_as_direct_callee(k, target_sym, target_idx) && local_only_used_as_direct_callee(v, target_sym, target_idx)
    }),
    Calcit::Set(s) => s.iter().all(|v| local_only_used_as_direct_callee(v, target_sym, target_idx)),
    _ => true,
  }
}

fn is_core_trait_operand(expr: &Calcit) -> bool {
  match expr {
    Calcit::Import(imp) => imp.ns.as_ref() == CORE_NS,
    Calcit::Trait(t) => t.definition_ref.as_deref().is_some_and(|r| r.starts_with("calcit.core/")),
    _ => false,
  }
}

fn edn_tree_is_plain_edn_value(value: &cirru_edn::Edn) -> bool {
  match value {
    cirru_edn::Edn::Nil | cirru_edn::Edn::Bool(_) | cirru_edn::Edn::Str(_) | cirru_edn::Edn::Tag(_) | cirru_edn::Edn::Symbol(_) => true,
    cirru_edn::Edn::Number(n) => n.is_finite(),
    cirru_edn::Edn::List(xs) => xs.iter().all(edn_tree_is_plain_edn_value),
    cirru_edn::Edn::Set(xs) => xs.0.iter().all(edn_tree_is_plain_edn_value),
    cirru_edn::Edn::Map(xs) => xs
      .0
      .iter()
      .all(|(k, v)| edn_tree_is_plain_edn_value(k) && edn_tree_is_plain_edn_value(v)),
    _ => false,
  }
}

fn json_value_is_finite(v: &serde_json::Value) -> bool {
  match v {
    serde_json::Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
    serde_json::Value::Array(xs) => xs.iter().all(json_value_is_finite),
    serde_json::Value::Object(m) => m.values().all(json_value_is_finite),
    _ => true,
  }
}

fn expr_produces_finite_json_string(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::JsonStringify | CalcitProc::JsonPretty,
      ..
    } => true,
    TypedExprKind::CallDirect { callee_ns, callee_def, .. }
      if callee_ns.as_ref() == CORE_NS
        && matches!(
          callee_def.as_ref(),
          "json-stringify" | "json-pretty" | "json:stringify" | "json:pretty"
        ) =>
    {
      true
    }
    _ => false,
  }
}

fn calcit_assigns_local(expr: &Calcit, target_sym: &str, target_idx: u16) -> bool {
  calcit_assigns_local_inner(expr, target_sym, target_idx, false)
}

fn calcit_assigns_local_inner(expr: &Calcit, target_sym: &str, target_idx: u16, sym_shadowed: bool) -> bool {
  match expr {
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return false;
      }
      let is_set_head = match xs.first() {
        Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "set!",
        Some(Calcit::Import(imp)) => imp.def.as_ref() == "set!",
        _ => false,
      };
      if is_set_head {
        match xs.get(1) {
          Some(Calcit::Local(loc)) if loc.sym.as_ref() == target_sym && loc.idx == target_idx => return true,
          Some(Calcit::Symbol { sym, .. }) if !sym_shadowed && sym.as_ref() == target_sym => return true,
          _ => {}
        }
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(bound), Some(init)) = (pair.first(), pair.get(1))
      {
        if calcit_assigns_local_inner(init, target_sym, target_idx, sym_shadowed) {
          return true;
        }
        let next_shadowed = sym_shadowed
          || match bound {
            Calcit::Local(loc) => loc.sym.as_ref() == target_sym && loc.idx != target_idx,
            Calcit::Symbol { sym, .. } => sym.as_ref() == target_sym,
            _ => false,
          };
        return xs
          .iter()
          .skip(2)
          .any(|child| calcit_assigns_local_inner(child, target_sym, target_idx, next_shadowed));
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
        && let Some(Calcit::List(params)) = xs.get(2)
      {
        let param_shadows = params.iter().any(|p| match p {
          Calcit::Local(loc) => loc.sym.as_ref() == target_sym && loc.idx != target_idx,
          Calcit::Symbol { sym, .. } => sym.as_ref() == target_sym,
          _ => false,
        });
        return xs
          .iter()
          .skip(3)
          .any(|child| calcit_assigns_local_inner(child, target_sym, target_idx, sym_shadowed || param_shadows));
      }
      xs.iter()
        .any(|child| calcit_assigns_local_inner(child, target_sym, target_idx, sym_shadowed))
    }
    Calcit::Map(m) => m.iter().any(|(k, v)| {
      calcit_assigns_local_inner(k, target_sym, target_idx, sym_shadowed)
        || calcit_assigns_local_inner(v, target_sym, target_idx, sym_shadowed)
    }),
    Calcit::Set(s) => s
      .iter()
      .any(|v| calcit_assigns_local_inner(v, target_sym, target_idx, sym_shadowed)),
    _ => false,
  }
}

fn is_established_finite_json(raw_src: &Calcit, scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>) -> bool {
  match raw_src {
    Calcit::Str(lit) => match serde_json::from_str::<serde_json::Value>(lit) {
      Ok(v) => json_value_is_finite(&v),
      Err(e) => !e.to_string().contains("out of range"),
    },
    Calcit::Local(loc) => scope.contains_key(&(Arc::from(format!("#finite_json:{}", loc.sym)), loc.idx)),
    Calcit::List(xs) if xs.len() == 2 => match xs.first() {
      Some(Calcit::Proc(CalcitProc::JsonStringify | CalcitProc::JsonPretty)) => true,
      Some(Calcit::Import(imp))
        if imp.ns.as_ref() == CORE_NS
          && matches!(
            imp.def.as_ref(),
            "json-stringify" | "json-pretty" | "json:stringify" | "json:pretty"
          ) =>
      {
        true
      }
      _ => false,
    },
    _ => false,
  }
}

fn is_established_plain_cirru_edn(raw_src: &Calcit) -> bool {
  let Calcit::Str(lit) = raw_src else {
    return false;
  };
  match cirru_edn::parse(lit) {
    Ok(parsed) => edn_tree_is_plain_edn_value(&parsed),
    Err(_) => true,
  }
}

fn extract_wire_parse_source(raw: &Calcit) -> Option<(bool, bool, &Calcit)> {
  // Returns (is_json, is_try_result, source_expr):
  // - (true, true, src) for `(try-parse-json src)` / `(.parse-json src)`
  // - (true, false, src) for `(json-parse src)`
  // - (false, true, src) for `(try-parse-cirru-edn src)` / `(.parse-cirru-edn src)`
  // - (false, false, src) for `(parse-cirru-edn src)`
  let Calcit::List(xs) = raw else {
    return None;
  };
  if xs.len() == 4
    && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeTraitCall)))
    && is_core_trait_operand(&xs[1])
    && let Some(tag) = xs.get(2).and_then(extract_tag_from_calcit)
  {
    return match tag.ref_str() {
      "parse-json" => Some((true, true, &xs[3])),
      "parse-cirru-edn" => Some((false, true, &xs[3])),
      _ => None,
    };
  }
  if xs.len() != 2 {
    return None;
  }
  match xs.first()? {
    Calcit::Import(imp) if imp.ns.as_ref() == CORE_NS => match imp.def.as_ref() {
      "try-parse-json" => Some((true, true, &xs[1])),
      "json-parse" => Some((true, false, &xs[1])),
      "try-parse-cirru-edn" => Some((false, true, &xs[1])),
      "parse-cirru-edn" => Some((false, false, &xs[1])),
      _ => None,
    },
    Calcit::Import(imp) if imp.ns.as_ref() == CALCIT_INTERNAL_NS => {
      match extract_internal_impl_method_name(imp.def.as_ref()).as_deref() {
        Some("parse-json") => Some((true, true, &xs[1])),
        Some("parse-cirru-edn") => Some((false, true, &xs[1])),
        _ => None,
      }
    }
    Calcit::Proc(CalcitProc::NativeTryParseJson) => Some((true, true, &xs[1])),
    Calcit::Proc(CalcitProc::NativeTryParseCirruEdn) => Some((false, true, &xs[1])),
    Calcit::Method(m, MethodKind::Invoke(_)) => match m.as_ref() {
      "parse-json" => Some((true, true, &xs[1])),
      "parse-cirru-edn" => Some((false, true, &xs[1])),
      _ => None,
    },
    _ => None,
  }
}

fn build_typed_wire_parse_result(is_json: bool, src: TypedExpr) -> (TypedExpr, Arc<CalcitTypeAnnotation>) {
  let payload_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from(if is_json { "calcit.core/JsonValue" } else { "calcit.core/EdnValue" }),
    Arc::new(vec![]),
  ));
  let res_ty = core_result_type(payload_ty.clone(), Arc::new(CalcitTypeAnnotation::String));
  let call = TypedExpr {
    ty: res_ty,
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from(if is_json { "json:parse" } else { "edn:parse" }),
      args: vec![src],
    },
    location: None,
  };
  (call, payload_ty)
}

fn try_lower_closed_wire_expr(
  raw: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  if let Some((is_json, false, raw_src)) = extract_wire_parse_source(raw) {
    if !is_json && !is_established_plain_cirru_edn(raw_src) {
      return None;
    }
    if is_json && !is_established_finite_json(raw_src, scope) {
      return None;
    }
    let src = lower_expr(raw_src, scope, compiled);
    if !matches!(
      CalcitTypeAnnotation::expand_schema_alias(&src.ty).as_ref(),
      CalcitTypeAnnotation::String
    ) {
      return None;
    }
    let (res_call, payload_ty) = build_typed_wire_parse_result(is_json, src);
    return Some(TypedExpr {
      ty: payload_ty,
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from(CORE_NS),
        callee_def: Arc::from("result:unwrap"),
        args: vec![res_call],
      },
      location: None,
    });
  }
  if let Calcit::List(xs) = raw {
    let unwrap_or_args: Option<(&Calcit, &Calcit)> = if xs.len() == 5
      && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeTraitCall)))
      && is_core_trait_operand(&xs[1])
      && xs
        .get(2)
        .and_then(extract_tag_from_calcit)
        .is_some_and(|t| t.ref_str() == "unwrap-or")
    {
      Some((&xs[3], &xs[4]))
    } else if xs.len() == 3 {
      let is_unwrap_or = match xs.first()? {
        Calcit::Method(m, MethodKind::Invoke(_)) => m.as_ref() == "unwrap-or",
        Calcit::Import(imp) => {
          (imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "result:unwrap-or")
            || (imp.ns.as_ref() == CALCIT_INTERNAL_NS
              && extract_internal_impl_method_name(imp.def.as_ref()).as_deref() == Some("unwrap-or"))
        }
        _ => false,
      };
      is_unwrap_or.then_some((&xs[1], &xs[2]))
    } else {
      None
    };
    if let Some((raw_res, raw_fallback)) = unwrap_or_args {
      let is_empty_map = matches!(raw_fallback, Calcit::Map(m) if m.is_empty())
        || matches!(
          raw_fallback,
          Calcit::List(ms)
            if ms.len() == 1
              && (matches!(ms.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
                || matches!(ms.first(), Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "{}"))
        );
      if is_empty_map && let Some((true, true, raw_src)) = extract_wire_parse_source(raw_res) {
        let src = lower_expr(raw_src, scope, compiled);
        if !matches!(
          CalcitTypeAnnotation::expand_schema_alias(&src.ty).as_ref(),
          CalcitTypeAnnotation::String
        ) {
          return None;
        }
        let (res_call, payload_ty) = build_typed_wire_parse_result(true, src);
        let json_enum = program::lookup_runtime_ready(CORE_NS, "JsonValue").and_then(|v| match v {
          Calcit::EnumDef(e) => Some(e),
          _ => None,
        })?;
        let variant_index = json_enum.variants().iter().position(|v| v.tag.ref_str() == "object");
        let str_ty = Arc::new(CalcitTypeAnnotation::String);
        let empty_obj = TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::EnumValue(json_enum.clone())),
          kind: TypedExprKind::EnumConstruct {
            enum_def: Some(json_enum),
            variant: EdnTag::new("object"),
            variant_index,
            payloads: vec![TypedExpr {
              ty: Arc::new(CalcitTypeAnnotation::Map(str_ty, payload_ty.clone())),
              kind: TypedExprKind::MapLiteral {
                key_ty: Arc::new(CalcitTypeAnnotation::String),
                val_ty: payload_ty.clone(),
                entries: vec![],
              },
              location: None,
            }],
          },
          location: None,
        };
        return Some(TypedExpr {
          ty: payload_ty,
          kind: TypedExprKind::CallDirect {
            callee_ns: Arc::from(CORE_NS),
            callee_def: Arc::from("result:unwrap-or"),
            args: vec![res_call, empty_obj],
          },
          location: None,
        });
      }
    }
  }
  None
}

fn shape_graph_mentions_wire_enum(graph: &DataShapeGraph, is_json: bool) -> bool {
  let target_full = if is_json { "calcit.core/JsonValue" } else { "calcit.core/EdnValue" };
  let target_short = if is_json { "JsonValue" } else { "EdnValue" };
  graph.nodes.iter().any(|n| match n {
    DataShapeNode::Dynamic => true,
    DataShapeNode::Enum { nominal, .. } => {
      nominal.definition_ref().is_some_and(|r| r.as_ref() == target_full) || nominal.name().ref_str() == target_short
    }
    _ => false,
  })
}

fn calcit_uses_local_only_in_closed_decode(expr: &Calcit, target_sym: &str, target_idx: u16, seen_uses: &mut usize) -> bool {
  match expr {
    Calcit::Local(loc) => !(loc.sym.as_ref() == target_sym && loc.idx == target_idx),
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return true;
      }
      if matches!(
        xs.first(),
        Some(Calcit::Syntax(CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs, _))
      ) && let Some(Calcit::Local(loc)) = xs.get(1)
        && loc.sym.as_ref() == target_sym
        && loc.idx == target_idx
      {
        if let Some(type_form) = xs.get(2) {
          let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
            .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
            .and_then(Result::ok);
          let parsed = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
            desugared.as_ref().unwrap_or(type_form),
            &[],
          ));
          if is_dynamic_expr_type(&parsed) {
            return false;
          }
          let lowering_ns = current_lowering_ns();
          let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
          let graph_opt = xs
            .get(3)
            .and_then(DataShapeGraph::from_calcit_handle)
            .or_else(|| DataShapeGraph::build_open(parsed.as_ref(), default_ns).ok().map(Arc::new));
          if graph_opt
            .as_ref()
            .is_none_or(|g| shape_graph_mentions_wire_enum(g, true) || shape_graph_mentions_wire_enum(g, false))
          {
            return false;
          }
          *seen_uses += 1;
          return true;
        }
        return false;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(bound)), Some(init)) = (pair.first(), pair.get(1))
      {
        if !calcit_uses_local_only_in_closed_decode(init, target_sym, target_idx, seen_uses) {
          return false;
        }
        if bound.sym.as_ref() == target_sym && bound.idx == target_idx {
          return true;
        }
        return xs
          .iter()
          .skip(2)
          .all(|child| calcit_uses_local_only_in_closed_decode(child, target_sym, target_idx, seen_uses));
      }
      xs.iter()
        .all(|child| calcit_uses_local_only_in_closed_decode(child, target_sym, target_idx, seen_uses))
    }
    Calcit::Map(m) => m.iter().all(|(k, v)| {
      calcit_uses_local_only_in_closed_decode(k, target_sym, target_idx, seen_uses)
        && calcit_uses_local_only_in_closed_decode(v, target_sym, target_idx, seen_uses)
    }),
    Calcit::Set(s) => s
      .iter()
      .all(|v| calcit_uses_local_only_in_closed_decode(v, target_sym, target_idx, seen_uses)),
    _ => true,
  }
}

fn try_lower_closed_wire_let_init<'a, I>(
  local: &crate::calcit::CalcitLocal,
  raw_init: &Calcit,
  mut body_items: I,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr>
where
  I: Iterator<Item = &'a Calcit>,
{
  let mut uses = 0usize;
  if !body_items.all(|b| calcit_uses_local_only_in_closed_decode(b, local.sym.as_ref(), local.idx, &mut uses)) || uses == 0 {
    return None;
  }
  try_lower_closed_wire_expr(raw_init, scope, compiled)
}

fn extract_result_ok_err_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(ty.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) if matches!(name.as_ref(), "Result" | "calcit.core/Result") && args.len() == 2 => {
      Some((args[0].clone(), args[1].clone()))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) if enum_def.name().ref_str() == "Result" && args.len() == 2 => {
      Some((args[0].clone(), args[1].clone()))
    }
    _ => None,
  }
}

fn has_fallible_wire_parse_under_result_wrapper(
  raw: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<(bool, bool)> {
  if let Some((is_json, true, raw_src)) = extract_wire_parse_source(raw) {
    let ok = is_json || is_established_plain_cirru_edn(raw_src);
    return ok.then_some((is_json, true));
  }
  let Calcit::List(xs) = raw else {
    return None;
  };
  if xs.len() < 2 {
    return None;
  }
  match xs.first()? {
    Calcit::Method(m, MethodKind::Invoke(_)) if m.as_ref() == "map-err" && xs.len() == 3 => {
      has_fallible_wire_parse_under_result_wrapper(&xs[1], scope, compiled)
    }
    Calcit::Import(imp) => {
      if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "result:map-err" && xs.len() == 3 {
        return has_fallible_wire_parse_under_result_wrapper(&xs[1], scope, compiled);
      }
      let callee_ty = lower_expr(&Calcit::Import(imp.clone()), scope, compiled).ty;
      let sig = callee_ty.resolve_to_fn()?;
      if sig.generics.is_empty() || sig.rest_type.is_some() || sig.arg_types.len() != xs.len() - 1 {
        return None;
      }
      let (ok_in, _) = extract_result_ok_err_types(sig.arg_types.first()?)?;
      let (ok_out, _) = extract_result_ok_err_types(&sig.return_type)?;
      if !matches!(ok_in.as_ref(), CalcitTypeAnnotation::TypeVar(tv) if sig.generics.contains(tv)) || ok_in != ok_out {
        return None;
      }
      has_fallible_wire_parse_under_result_wrapper(&xs[1], scope, compiled)
    }
    _ => None,
  }
}

fn lower_closed_wire_scrutinee(
  raw: &Calcit,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<(TypedExpr, Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  if let Some((is_json, true, raw_src)) = extract_wire_parse_source(raw) {
    if !is_json && !is_established_plain_cirru_edn(raw_src) {
      return None;
    }
    let src = lower_expr(raw_src, scope, compiled);
    if !matches!(
      CalcitTypeAnnotation::expand_schema_alias(&src.ty).as_ref(),
      CalcitTypeAnnotation::String
    ) {
      return None;
    }
    let (scrutinee, payload_ty) = build_typed_wire_parse_result(is_json, src);
    return Some((scrutinee, payload_ty, Arc::new(CalcitTypeAnnotation::String)));
  }
  let Calcit::List(xs) = raw else {
    return None;
  };
  let (inner_expr, _payload_ty, _inner_err_ty) = lower_closed_wire_scrutinee(xs.get(1)?, scope, compiled)?;
  match xs.first()? {
    Calcit::Method(m, MethodKind::Invoke(_)) if m.as_ref() == "map-err" && xs.len() == 3 => {
      let raw_mapper = &xs[2];
      let mut mapper = lower_expr(raw_mapper, scope, compiled);
      specialize_method_hof_callbacks(
        &inner_expr.ty,
        m.as_ref(),
        &[raw_mapper],
        std::slice::from_mut(&mut mapper),
        scope,
        compiled,
      );
      let ret_ty = resolve_method_return_type_with_args(&inner_expr.ty, m.as_ref(), std::slice::from_ref(&mapper))?;
      let (ok_ty, err_ty) = extract_result_ok_err_types(&ret_ty)?;
      Some((
        TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallMethod {
            receiver: Box::new(inner_expr),
            method: m.clone(),
            args: vec![mapper],
          },
          location: None,
        },
        ok_ty,
        err_ty,
      ))
    }
    Calcit::Import(imp) => {
      let callee_ty = lower_expr(&Calcit::Import(imp.clone()), scope, compiled).ty;
      let fn_sig_opt = callee_ty.resolve_to_fn();
      let raw_args: Vec<&Calcit> = xs.iter().skip(1).collect();
      let mut args = Vec::with_capacity(raw_args.len());
      args.push(inner_expr);
      for (i, ra) in xs.iter().skip(2).enumerate() {
        let mut lowered = lower_expr(ra, scope, compiled);
        if let Some(fn_sig) = fn_sig_opt.as_ref()
          && let Some(param_ty) = fn_sig.arg_types.get(i + 1)
          && !is_dynamic_expr_type(param_ty)
          && !param_ty.contains_type_var()
        {
          coerce_expr_to_expected_type(&mut lowered, param_ty);
        }
        args.push(lowered);
      }
      if let Some(fn_sig) = fn_sig_opt {
        specialize_fn_sig_callbacks(&fn_sig, &raw_args, &mut args, scope, compiled);
      }
      let ret_ty = infer_import_call_return_type(imp, &callee_ty, &args);
      let (ok_ty, err_ty) = extract_result_ok_err_types(&ret_ty)?;
      Some((
        TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallDirect {
            callee_ns: imp.ns.clone(),
            callee_def: imp.def.clone(),
            args,
          },
          location: None,
        },
        ok_ty,
        err_ty,
      ))
    }
    _ => None,
  }
}

fn try_lower_closed_wire_match(
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  let raw_scrutinee = items.get(1)?;
  has_fallible_wire_parse_under_result_wrapper(raw_scrutinee, scope, compiled)?;
  let raw_branches: Vec<&Calcit> = if matches!(items.get(2), Some(Calcit::EnumDef(_))) {
    match items.get(3) {
      Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
      _ => return None,
    }
  } else {
    items.iter().skip(2).collect()
  };
  let mut raw_arms = Vec::new();
  let mut ok_uses = 0usize;
  for entry in raw_branches {
    let Calcit::List(pair) = entry else {
      return None;
    };
    let (Some(pat), Some(body)) = (pair.first(), pair.get(1)) else {
      return None;
    };
    if let Calcit::List(pat_xs) = pat
      && pat_xs
        .first()
        .and_then(extract_tag_from_calcit)
        .is_some_and(|t| t.ref_str() == "ok")
    {
      let Some(Calcit::Local(ok_local)) = pat_xs.get(1) else {
        return None;
      };
      let mut arm_uses = 0usize;
      if !calcit_uses_local_only_in_closed_decode(body, ok_local.sym.as_ref(), ok_local.idx, &mut arm_uses) || arm_uses == 0 {
        return None;
      }
      ok_uses += arm_uses;
    }
    raw_arms.push((pat, body));
  }
  if ok_uses == 0 {
    return None;
  }
  let (scrutinee, payload_ty, err_ty) = lower_closed_wire_scrutinee(raw_scrutinee, scope, compiled)?;
  let enum_def = resolve_enum_def_from_type(&scrutinee.ty);
  let mut arms = Vec::with_capacity(raw_arms.len());
  for (raw_pat, raw_body) in raw_arms {
    let saved = scope.clone();
    let pattern = match raw_pat {
      Calcit::List(pat_xs) if !pat_xs.is_empty() => {
        let tag = pat_xs
          .first()
          .and_then(extract_tag_from_calcit)
          .unwrap_or_else(|| EdnTag(Arc::from("")));
        let variant_index = enum_def.as_ref().and_then(|e| e.variants().iter().position(|v| v.tag == tag));
        let mut bindings = Vec::new();
        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          if let Calcit::Local(local) = binding {
            let ty = if tag.ref_str() == "ok" && bind_idx == 0 {
              payload_ty.clone()
            } else {
              err_ty.clone()
            };
            scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), ty.clone());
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
  let ty = if arms.is_empty() {
    Arc::new(CalcitTypeAnnotation::Unit)
  } else {
    let mut iter = arms.iter().map(|arm| &arm.body.ty);
    let mut acc = iter.next().expect("checked non-empty").clone();
    for next_ty in iter {
      acc = merge_branch_never_type_args(&acc, next_ty);
    }
    acc
  };
  Some(TypedExpr {
    ty,
    kind: TypedExprKind::Match {
      scrutinee: Box::new(scrutinee),
      enum_def,
      arms,
    },
    location: None,
  })
}

fn specialize_method_hof_callbacks(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  let expanded_recv = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
  match (expanded_recv.as_ref(), method_name, args.len()) {
    (
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem),
      "filter" | "map" | "any?" | "every?" | "find" | "find-index" | "each" | "group-by",
      1,
    ) => {
      specialize_callback_expr_arg(raw_args[0], &mut args[0], std::slice::from_ref(elem), None, scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem), "apply", 1) => {
      specialize_callback_list_arg(raw_args[0], &mut args[0], std::slice::from_ref(elem), scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem), "map-indexed", 1) => {
      specialize_callback_expr_arg(
        raw_args[0],
        &mut args[0],
        &[Arc::new(CalcitTypeAnnotation::Number), elem.clone()],
        None,
        scope,
        compiled,
      );
    }
    (CalcitTypeAnnotation::List(elem), "sort", 1) => {
      specialize_callback_expr_arg(raw_args[0], &mut args[0], &[elem.clone(), elem.clone()], None, scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem), "fold" | "foldl" | "reduce", 2) => {
      let elem = elem.clone();
      let (seed_slice, cb_slice) = args.split_at_mut(1);
      let acc = converge_fold_empty_seed(&mut seed_slice[0], &cb_slice[0], std::slice::from_ref(&elem));
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[acc.clone(), elem], Some(&acc), scope, compiled);
    }
    (CalcitTypeAnnotation::Map(k, v), "map-list" | "filter", 1) => {
      let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
      specialize_callback_expr_arg(raw_args[0], &mut args[0], &[pair], None, scope, compiled);
    }
    (_, "map" | "and-then" | "filter", 1)
      if extract_option_inner_type(receiver_ty).is_some() || extract_option_inner_type(&expanded_recv).is_some() =>
    {
      if let Some(inner) = extract_option_inner_type(receiver_ty).or_else(|| extract_option_inner_type(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[inner], None, scope, compiled);
      }
    }
    (_, "fold", 2) if extract_option_inner_type(receiver_ty).is_some() || extract_option_inner_type(&expanded_recv).is_some() => {
      if let Some(inner) = extract_option_inner_type(receiver_ty).or_else(|| extract_option_inner_type(&expanded_recv)) {
        let out = args[0].ty.clone();
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner], Some(&out), scope, compiled);
      }
    }
    (_, "map" | "and-then", 1)
      if extract_result_inner_types(receiver_ty).is_some() || extract_result_inner_types(&expanded_recv).is_some() =>
    {
      if let Some((ok_ty, _)) = extract_result_inner_types(receiver_ty).or_else(|| extract_result_inner_types(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[ok_ty], None, scope, compiled);
      }
    }
    (_, "map-err" | "unwrap-or-else", 1)
      if extract_result_inner_types(receiver_ty).is_some() || extract_result_inner_types(&expanded_recv).is_some() =>
    {
      if let Some((_, err_ty)) = extract_result_inner_types(receiver_ty).or_else(|| extract_result_inner_types(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[err_ty], None, scope, compiled);
      }
    }
    _ => {}
  }
}

fn fn_case_param_matches_arg(expected: &CalcitTypeAnnotation, actual: &Arc<CalcitTypeAnnotation>) -> bool {
  let exp_actual = CalcitTypeAnnotation::expand_schema_alias(actual);
  match expected {
    CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => {
      true
    }
    CalcitTypeAnnotation::List(_) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)),
    CalcitTypeAnnotation::Set(_) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Set(_)),
    CalcitTypeAnnotation::Map(_, _) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Map(_, _)),
    CalcitTypeAnnotation::String => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::String),
    CalcitTypeAnnotation::Number => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)),
    CalcitTypeAnnotation::Bool => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Bool),
    CalcitTypeAnnotation::Tag => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Tag),
    _ => true,
  }
}

fn specialize_fn_sig_callbacks(
  fn_sig: &CalcitFnTypeAnnotation,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if !fn_sig.cases.is_empty()
    && let Some(matched_case) = fn_sig.cases.iter().find(|case_sig| {
      let arity = case_sig.call_arity();
      args.len() >= arity.min
        && arity.max.is_none_or(|m| args.len() <= m)
        && case_sig
          .arg_types
          .iter()
          .zip(args.iter())
          .all(|(exp, arg)| fn_case_param_matches_arg(exp, &arg.ty))
    })
  {
    specialize_fn_sig_callbacks(matched_case, raw_args, args, scope, compiled);
    return;
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (expected, arg) in fn_sig.arg_types.iter().zip(args.iter()) {
    if !matches!(expected.as_ref(), CalcitTypeAnnotation::Fn(_)) || (!is_dynamic_expr_type(&arg.ty) && !arg.ty.contains_type_var()) {
      collect_type_var_bindings(expected, &arg.ty, &mut bindings);
    }
  }
  for (i, expected) in fn_sig.arg_types.iter().enumerate() {
    let Some(arg) = args.get_mut(i) else {
      break;
    };
    let Some(raw_arg) = raw_args.get(i) else {
      break;
    };
    if let Some(cb_sig) = expected.resolve_to_fn() {
      let param_tys: Vec<Arc<CalcitTypeAnnotation>> = cb_sig
        .arg_types
        .iter()
        .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&bindings)))
        .collect();
      let ret_ty = normalize_lexical_type_vars(&cb_sig.return_type.substitute_type_vars(&bindings));
      let ret_hint = (!matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Dynamic) && !ret_ty.contains_type_var()).then_some(&ret_ty);
      if param_tys
        .iter()
        .all(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic) && !t.contains_type_var())
      {
        specialize_callback_expr_arg(raw_arg, arg, &param_tys, ret_hint, scope, compiled);
      }
    }
  }
}

fn specialize_callback_list_arg(
  raw_list_arg: &Calcit,
  list_arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  let Calcit::List(raw_items) = raw_list_arg else {
    return;
  };
  if !matches!(raw_items.first(), Some(Calcit::Proc(CalcitProc::List))) {
    return;
  }
  let raw_elems: Vec<&Calcit> = raw_items.iter().skip(1).collect();
  let specialized_elems = match &mut list_arg.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements }
      if elements.len() == raw_elems.len() && !elements.is_empty() =>
    {
      for (raw_fn, fn_expr) in raw_elems.iter().zip(elements.iter_mut()) {
        specialize_callback_expr_arg(raw_fn, fn_expr, expected_params, None, scope, compiled);
      }
      Some(std::mem::take(elements))
    }
    _ => None,
  };
  if let Some(elems) = specialized_elems {
    let elem_ty = infer_homogeneous_type(elems.iter().map(|e| &e.ty));
    list_arg.ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
    list_arg.kind = TypedExprKind::ListLiteral { elem_ty, elements: elems };
  }
}

fn specialize_fn_map_left_callback(
  raw_f: &Calcit,
  f_expr: &mut TypedExpr,
  g_sig: &CalcitFnTypeAnnotation,
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if is_dynamic_expr_type(&g_sig.return_type) {
    return;
  }
  if g_sig.generics.is_empty() {
    specialize_callback_expr_arg(
      raw_f,
      f_expr,
      std::slice::from_ref(&g_sig.return_type),
      expected_return,
      scope,
      compiled,
    );
    return;
  }
  let mut rename_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut fresh_generics: Vec<Arc<str>> = Vec::with_capacity(g_sig.generics.len());
  for (gi, g) in g_sig.generics.iter().enumerate() {
    let bare = g.trim_start_matches('\'');
    let fresh_name: Arc<str> = Arc::from(format!("#fnmap_r_{gi}_{bare}"));
    let fresh_tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_name.clone()));
    rename_map.insert(g.clone(), fresh_tv.clone());
    rename_map.insert(Arc::from(bare), fresh_tv.clone());
    rename_map.insert(Arc::from(format!("'{bare}")), fresh_tv);
    fresh_generics.push(fresh_name);
  }
  let renamed_g_ret = g_sig.return_type.substitute_free_type_vars(&rename_map);
  specialize_callback_expr_arg(
    raw_f,
    f_expr,
    std::slice::from_ref(&renamed_g_ret),
    expected_return,
    scope,
    compiled,
  );
  if let CalcitTypeAnnotation::Fn(f_sig) = f_expr.ty.as_ref()
    && f_sig.generics.is_empty()
  {
    fn mentions_exact_tv(ty: &CalcitTypeAnnotation, target: &str) -> bool {
      match ty {
        CalcitTypeAnnotation::TypeVar(v) => v.trim_start_matches('\'') == target,
        CalcitTypeAnnotation::List(e)
        | CalcitTypeAnnotation::Set(e)
        | CalcitTypeAnnotation::Ref(e, _)
        | CalcitTypeAnnotation::Nullable(e, _)
        | CalcitTypeAnnotation::Variadic(e) => mentions_exact_tv(e, target),
        CalcitTypeAnnotation::Map(k, v) => mentions_exact_tv(k, target) || mentions_exact_tv(v, target),
        CalcitTypeAnnotation::Tuple(xs)
        | CalcitTypeAnnotation::Struct(_, xs)
        | CalcitTypeAnnotation::Enum(_, xs)
        | CalcitTypeAnnotation::TypeRef(_, xs) => xs.iter().any(|x| mentions_exact_tv(x, target)),
        CalcitTypeAnnotation::Fn(inner) => {
          !inner.generics.iter().any(|g| g.trim_start_matches('\'') == target)
            && (inner.arg_types.iter().any(|a| mentions_exact_tv(a, target))
              || inner.rest_type.as_ref().is_some_and(|r| mentions_exact_tv(r, target))
              || mentions_exact_tv(&inner.return_type, target))
        }
        _ => false,
      }
    }
    let used_fresh: Vec<Arc<str>> = fresh_generics
      .iter()
      .filter(|fg| mentions_exact_tv(&f_expr.ty, fg.as_ref()))
      .cloned()
      .collect();
    if !used_fresh.is_empty() {
      let mut poly_f = f_sig.as_ref().clone();
      let renamed_bounds: Vec<crate::calcit::CalcitGenericBound> = g_sig
        .where_bounds
        .iter()
        .filter_map(|wb| {
          let bare = wb.name.trim_start_matches('\'');
          let mapped = rename_map.get(bare)?;
          let CalcitTypeAnnotation::TypeVar(fresh_nm) = mapped.as_ref() else {
            return None;
          };
          used_fresh.contains(fresh_nm).then(|| crate::calcit::CalcitGenericBound {
            name: fresh_nm.clone(),
            traits: wb.traits.clone(),
          })
        })
        .collect();
      poly_f.generics = Arc::new(used_fresh);
      poly_f.where_bounds = Arc::new(renamed_bounds);
      f_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly_f)));
    }
  }
}

fn specialize_callback_expr_arg(
  raw_arg: &Calcit,
  arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  specialize_callback_expr_arg_inner(raw_arg, arg, expected_params, expected_return, false, scope, compiled);
}

fn collect_tail_recur_rest<'a>(expr: &'a TypedExpr, fixed: usize, out: &mut Vec<&'a Arc<CalcitTypeAnnotation>>) {
  match &expr.kind {
    TypedExprKind::Recur(args) => out.extend(args.iter().skip(fixed).map(|arg| &arg.ty)),
    TypedExprKind::Do(body) | TypedExprKind::Let { body, .. } => {
      if let Some(tail) = body.last() {
        collect_tail_recur_rest(tail, fixed, out);
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      collect_tail_recur_rest(then_branch, fixed, out);
      collect_tail_recur_rest(else_branch, fixed, out);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        collect_tail_recur_rest(&arm.body, fixed, out);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Lambda(thunk),
        ..
      }) = args.first()
        && let Some(tail) = thunk.body.last()
      {
        collect_tail_recur_rest(tail, fixed, out);
      }
    }
    _ => {}
  }
}

fn specialize_callback_expr_arg_inner(
  raw_arg: &Calcit,
  arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  is_direct_iife: bool,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if expected_params.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic)) {
    return;
  }
  if let Calcit::List(let_items) = raw_arg
    && matches!(let_items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
    && let_items.len() >= 3
    && let Some(raw_last) = let_items.get(let_items.len() - 1)
  {
    if let TypedExprKind::Let { binding, init, body } = &mut arg.kind
      && let Some(body_last) = body.last_mut()
    {
      let mut inner_scope = scope.clone();
      if binding.idx != u16::MAX {
        inner_scope.insert((binding.sym.clone(), binding.idx), init.ty.clone());
      }
      specialize_callback_expr_arg_inner(
        raw_last,
        body_last,
        expected_params,
        expected_return,
        is_direct_iife,
        &mut inner_scope,
        compiled,
      );
      arg.ty = body_last.ty.clone();
    }
    return;
  }
  if let Calcit::Import(import) = raw_arg
    && matches!(arg.kind, TypedExprKind::GlobalRef { .. })
    && let Some(sig) = arg.ty.resolve_to_fn()
  {
    let arity = sig.call_arity();
    if !sig.generics.is_empty()
      && sig.where_bounds.is_empty()
      && expected_params.len() >= arity.min
      && arity.max.is_none_or(|max| expected_params.len() <= max)
    {
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, actual) in expected_params.iter().enumerate() {
        if let Some(pattern) = sig.arg_types.get(idx).or(sig.rest_type.as_ref()) {
          collect_type_var_bindings(pattern, actual, &mut bindings);
        }
      }
      if !bindings.is_empty() {
        let mut new_sig = sig.as_ref().clone();
        new_sig.generics = Arc::new(vec![]);
        new_sig.where_bounds = Arc::new(vec![]);
        new_sig.arg_types = sig.arg_types.iter().map(|t| t.substitute_type_vars(&bindings)).collect();
        new_sig.rest_type = sig.rest_type.as_ref().map(|ty| ty.substitute_type_vars(&bindings));
        let sub_ret = sig.return_type.substitute_type_vars(&bindings);
        new_sig.return_type = if sub_ret.contains_type_var() {
          expected_return.cloned().unwrap_or_else(|| normalize_lexical_type_vars(&sub_ret))
        } else {
          sub_ret
        };
        arg.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(new_sig)));
      }
    } else if is_dynamic_expr_type(&arg.ty) && !is_dynamic_expr_type(&sig.return_type) {
      let mut params = Vec::with_capacity(expected_params.len());
      let mut call_args = Vec::with_capacity(expected_params.len());
      for (i, ty) in expected_params.iter().enumerate() {
        let sym: Arc<str> = Arc::from(format!("__cb_arg_{i}"));
        let idx = (60_100 + i) as u16;
        params.push(TypedParam {
          sym: sym.clone(),
          idx,
          ty: ty.clone(),
        });
        call_args.push(TypedExpr {
          ty: ty.clone(),
          kind: TypedExprKind::Local { sym, idx },
          location: None,
        });
      }
      let ret_ty = normalize_lexical_type_vars(&sig.return_type);
      let lambda = TypedFn {
        params,
        rest_param: None,
        return_ty: ret_ty.clone(),
        body: vec![TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallDirect {
            callee_ns: import.ns.clone(),
            callee_def: import.def.clone(),
            args: call_args,
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: sig.is_async_invocation(),
      };
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    return;
  }
  if let Calcit::List(comb_items) = raw_arg {
    let comb_spec: Option<(&str, &Calcit, &Calcit)> = if comb_items.len() == 5
      && matches!(comb_items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitCall)))
      && let Some(tag) = comb_items.get(2).and_then(extract_tag_from_calcit)
      && matches!(tag.ref_str(), "mappend" | "map")
    {
      let op = if tag.ref_str() == "mappend" { "mappend" } else { "map" };
      Some((op, &comb_items[3], &comb_items[4]))
    } else if comb_items.len() == 3 {
      match comb_items.first() {
        Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && matches!(imp.def.as_ref(), "&fn:mappend" | "&fn:map") => {
          Some((imp.def.as_ref().trim_start_matches("&fn:"), &comb_items[1], &comb_items[2]))
        }
        Some(Calcit::Import(imp)) if imp.ns.as_ref() == CALCIT_INTERNAL_NS => {
          match extract_internal_impl_method_name(imp.def.as_ref()).as_deref() {
            Some("mappend") => Some(("mappend", &comb_items[1], &comb_items[2])),
            Some("map") => Some(("map", &comb_items[1], &comb_items[2])),
            _ => None,
          }
        }
        Some(Calcit::Method(m, MethodKind::Invoke(_))) if matches!(m.as_ref(), "mappend" | "map") => {
          Some((m.as_ref(), &comb_items[1], &comb_items[2]))
        }
        _ => None,
      }
    } else {
      None
    };
    if let Some((op_kind, raw_f, raw_g)) = comb_spec {
      if op_kind == "mappend" {
        match &mut arg.kind {
          TypedExprKind::CallDirect {
            callee_ns,
            callee_def,
            args: c_args,
          } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&fn:mappend" && c_args.len() == 2 => {
            specialize_callback_expr_arg(raw_f, &mut c_args[0], expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut c_args[1], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&c_args[0].ty) {
              arg.ty = c_args[0].ty.clone();
            } else if !is_dynamic_expr_type(&c_args[1].ty) {
              arg.ty = c_args[1].ty.clone();
            }
            return;
          }
          TypedExprKind::CallMethod {
            receiver,
            method,
            args: m_args,
          } if method.as_ref() == "mappend" && m_args.len() == 1 => {
            specialize_callback_expr_arg(raw_f, receiver, expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut m_args[0], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&receiver.ty) {
              arg.ty = receiver.ty.clone();
            } else if !is_dynamic_expr_type(&m_args[0].ty) {
              arg.ty = m_args[0].ty.clone();
            }
            return;
          }
          TypedExprKind::TraitCall {
            method,
            receiver,
            args: t_args,
            ..
          } if method.ref_str() == "mappend" && t_args.len() == 1 => {
            specialize_callback_expr_arg(raw_f, receiver, expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut t_args[0], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&receiver.ty) {
              arg.ty = receiver.ty.clone();
            } else if !is_dynamic_expr_type(&t_args[0].ty) {
              arg.ty = t_args[0].ty.clone();
            }
            return;
          }
          _ => {}
        }
      } else if op_kind == "map" {
        let specialize_map_pair = |f_expr: &mut TypedExpr,
                                   g_expr: &mut TypedExpr,
                                   scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>|
         -> Option<Arc<CalcitTypeAnnotation>> {
          specialize_callback_expr_arg(raw_g, g_expr, expected_params, None, scope, compiled);
          let mut g_sig = g_expr.ty.resolve_to_fn()?.as_ref().clone();
          if is_dynamic_expr_type(&g_sig.return_type)
            && matches!(raw_g, Calcit::Import(imp) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "identity")
            && expected_params.len() == 1
          {
            g_sig.arg_types = expected_params.to_vec();
            g_sig.return_type = expected_params[0].clone();
            g_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(g_sig.clone())));
          }
          specialize_fn_map_left_callback(raw_f, f_expr, &g_sig, expected_return, scope, compiled);
          let f_sig = f_expr.ty.resolve_to_fn()?;
          Some(compose_fn_map_signature(&f_sig, &g_sig))
        };
        match &mut arg.kind {
          TypedExprKind::CallDirect {
            callee_ns,
            callee_def,
            args: c_args,
          } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&fn:map" && c_args.len() == 2 => {
            let (left, right) = c_args.split_at_mut(1);
            if let Some(composed_ty) = specialize_map_pair(&mut left[0], &mut right[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          TypedExprKind::CallMethod {
            receiver,
            method,
            args: m_args,
          } if method.as_ref() == "map" && m_args.len() == 1 => {
            if let Some(composed_ty) = specialize_map_pair(receiver, &mut m_args[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          TypedExprKind::TraitCall {
            method,
            receiver,
            args: t_args,
            ..
          } if method.ref_str() == "map" && t_args.len() == 1 => {
            if let Some(composed_ty) = specialize_map_pair(receiver, &mut t_args[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          _ => {}
        }
      }
    }
  }
  let has_explicit_user_hint = match raw_arg {
    Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
      fn_items.get(3).is_some_and(|first_body| match first_body {
        Calcit::List(xs) => {
          matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
            && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
        }
        _ => false,
      })
    }
    _ => false,
  };
  let needs_specialization = match &arg.kind {
    TypedExprKind::Lambda(lambda) => {
      if matches!(raw_arg, Calcit::Proc(_)) {
        is_dynamic_expr_type(&arg.ty)
          || lambda.params.len() != expected_params.len()
          || (lambda.params.len() == expected_params.len()
            && (lambda.params.iter().any(|p| p.ty.contains_type_var()) || lambda.return_ty.contains_type_var()))
      } else {
        (lambda.params.len() == expected_params.len() || (lambda.rest_param.is_some() && lambda.params.len() <= expected_params.len()))
          && (!has_explicit_user_hint
            || (is_direct_iife
              && (lambda.params.iter().any(|p| is_dynamic_expr_type(&p.ty))
                || lambda.rest_param.as_ref().is_some_and(|rp| is_dynamic_expr_type(&rp.ty)))))
          && (lambda
            .params
            .iter()
            .any(|p| is_dynamic_expr_type(&p.ty) || p.ty.contains_type_var() || matches!(p.ty.as_ref(), CalcitTypeAnnotation::Unit))
            || lambda.rest_param.as_ref().is_some_and(|rp| is_dynamic_expr_type(&rp.ty))
            || (!has_explicit_user_hint && is_dynamic_expr_type(&lambda.return_ty)))
      }
    }
    _ => false,
  };
  if !needs_specialization {
    return;
  }
  match raw_arg {
    Calcit::Proc(proc) => {
      let mut params = Vec::with_capacity(expected_params.len());
      let mut call_args = Vec::with_capacity(expected_params.len());
      for (i, exp_ty) in expected_params.iter().enumerate() {
        let sym: Arc<str> = Arc::from(format!("__proc_arg_{i}"));
        let idx = (60_000 + i) as u16;
        params.push(TypedParam {
          sym: sym.clone(),
          idx,
          ty: exp_ty.clone(),
        });
        call_args.push(TypedExpr {
          ty: exp_ty.clone(),
          kind: TypedExprKind::Local { sym, idx },
          location: None,
        });
      }
      let ret_ty = infer_proc_return_type(*proc, &call_args);
      let return_ty = if is_dynamic_expr_type(&ret_ty) {
        expected_return
          .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) && !t.contains_type_var())
          .cloned()
          .unwrap_or_else(|| ret_ty.clone())
      } else {
        ret_ty.clone()
      };
      let lambda = TypedFn {
        params,
        rest_param: None,
        return_ty,
        body: vec![TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallProc {
            proc: *proc,
            args: call_args,
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
      let embedded = extract_embedded_hint_fn_schema(fn_items);
      let (embedded_features, embedded_open) = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn().map(|sig| (sig.features.clone(), sig.open_reason)))
        .unwrap_or_else(|| (Arc::new(HashSet::new()), Default::default()));
      let mut cb_scope = scope.clone();
      let mut params = Vec::new();
      let mut rest_param = None;
      if let Some(Calcit::List(raw_params)) = fn_items.get(2) {
        let mut next_is_rest = false;
        let mut idx_pos = 0usize;
        for raw_p in raw_params.iter() {
          match raw_p {
            Calcit::Syntax(CalcitSyntax::ArgSpread, _) => next_is_rest = true,
            Calcit::Local(local) => {
              let local_ty = normalize_lexical_type_vars(&local.type_info);
              let ty = if !is_dynamic_expr_type(&local_ty) && !local_ty.contains_type_var() {
                local_ty
              } else if !next_is_rest {
                expected_params.get(idx_pos).cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone())
              } else {
                let elem_ty = if idx_pos < expected_params.len() {
                  infer_homogeneous_type(expected_params[idx_pos..].iter())
                } else {
                  Arc::new(CalcitTypeAnnotation::Never)
                };
                Arc::new(CalcitTypeAnnotation::List(elem_ty))
              };
              cb_scope.insert((local.sym.clone(), local.idx), ty.clone());
              cb_scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), ty.clone());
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
                idx_pos += 1;
              }
            }
            _ => {}
          }
        }
      }
      let mut body: Vec<TypedExpr> = fn_items
        .iter()
        .skip(3)
        .filter(|item| !is_hint_fn_form(item))
        .map(|item| lower_expr(item, &mut cb_scope, compiled))
        .collect();
      if is_direct_iife
        && !has_explicit_user_hint
        && let Some(rest) = rest_param.as_mut()
        && matches!(rest.ty.as_ref(), CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Never))
        && let Some(tail) = body.last()
      {
        let mut tails = Vec::new();
        collect_tail_recur_rest(tail, params.len(), &mut tails);
        let inferred = infer_homogeneous_type(tails.into_iter());
        if !is_dynamic_expr_type(&inferred) && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Never) {
          rest.ty = Arc::new(CalcitTypeAnnotation::List(inferred));
          cb_scope.insert((rest.sym.clone(), rest.idx), rest.ty.clone());
          cb_scope.insert((Arc::from(format!("#override:{}", rest.sym)), rest.idx), rest.ty.clone());
          body = fn_items
            .iter()
            .skip(3)
            .filter(|item| !is_hint_fn_form(item))
            .map(|item| lower_expr(item, &mut cb_scope, compiled))
            .collect();
        }
      }
      coerce_non_tail_statements_to_unit(&mut body);
      let declared_ret = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn())
        .map(|sig| normalize_lexical_type_vars(&sig.return_type))
        .filter(|t| {
          !t.contains_type_var()
            && if has_explicit_user_hint {
              !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic)
            } else {
              !is_dynamic_expr_type(t)
            }
        });
      let inferred_ret = body
        .last()
        .map(|e| e.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
      let return_ty = declared_ret
        .or_else(|| {
          expected_return
            .filter(|t| !is_dynamic_expr_type(t) && !matches!(t.as_ref(), CalcitTypeAnnotation::Never))
            .cloned()
        })
        .unwrap_or(inferred_ret);
      if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && let Some(tail) = body.last_mut()
      {
        coerce_expr_to_expected_type(tail, &return_ty);
      }
      let is_async = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn())
        .is_some_and(|sig| sig.is_async_invocation())
        || fn_items.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async)
        || body.iter().any(expr_has_direct_await);
      let lambda = TypedFn {
        params,
        rest_param,
        return_ty,
        body,
        export_kind: TypedExportKind::Normal,
        is_async,
      };
      arg.ty = fn_type_from_typed_fn_full(&lambda, embedded_features, embedded_open);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    Calcit::Fn { info, .. } => {
      let synth_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: expected_params.to_vec(),
        return_type: expected_return.cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })));
      let mut lambda = lower_runtime_fn(info, Some(&synth_fn), compiled);
      if matches!(lambda.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && let Some(last) = lambda.body.last()
        && !matches!(last.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        lambda.return_ty = last.ty.clone();
      }
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    _ => {}
  }
}

fn extract_literal_tag_expr(expr: &TypedExpr) -> Option<&EdnTag> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Tag(t)) => Some(t),
    _ => None,
  }
}

fn extract_option_inner_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(name.trim_start_matches('\''), "Option" | "calcit.core/Option") && args.len() == 1 =>
    {
      Some(args[0].clone())
    }
    CalcitTypeAnnotation::Enum(def, args)
      if (def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Option") || def.name().ref_str() == "Option")
        && args.len() == 1 =>
    {
      Some(args[0].clone())
    }
    CalcitTypeAnnotation::EnumValue(def)
      if def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Option") || def.name().ref_str() == "Option" =>
    {
      Some(Arc::new(CalcitTypeAnnotation::Never))
    }
    _ => None,
  }
}

fn extract_result_inner_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(name.trim_start_matches('\''), "Result" | "calcit.core/Result") && args.len() == 2 =>
    {
      Some((args[0].clone(), args[1].clone()))
    }
    CalcitTypeAnnotation::Enum(def, args)
      if (def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Result") || def.name().ref_str() == "Result")
        && args.len() == 2 =>
    {
      Some((args[0].clone(), args[1].clone()))
    }
    CalcitTypeAnnotation::EnumValue(def)
      if def.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/Result") || def.name().ref_str() == "Result" =>
    {
      let never = Arc::new(CalcitTypeAnnotation::Never);
      Some((never.clone(), never))
    }
    _ => None,
  }
}

fn infer_option_or_result_method_return_type(
  recv_ty: &CalcitTypeAnnotation,
  method_name: &str,
  args: &[TypedExpr],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(inner) = extract_option_inner_type(recv_ty) {
    let choose =
      |candidate: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> { merge_branch_never_type_args(&inner, candidate) };
    return match method_name {
      "unwrap" => Some(inner),
      "unwrap-or" => args.first().map(|a| choose(&a.ty)),
      "unwrap-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| choose(&sig.return_type)),
      "or" => args
        .first()
        .map(|a| merge_branch_never_type_args(&core_option_type(inner.clone()), &a.ty)),
      "or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| merge_branch_never_type_args(&core_option_type(inner.clone()), &sig.return_type)),
      "map" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_option_type(sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "filter" => Some(core_option_type(inner)),
      "ok-or" => args.first().map(|err| core_result_type(inner.clone(), err.ty.clone())),
      "ok-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_result_type(inner.clone(), sig.return_type.clone())),
      "fold" => args.first().map(|none_val| none_val.ty.clone()),
      _ => None,
    };
  }
  if let Some((ok_ty, err_ty)) = extract_result_inner_types(recv_ty) {
    let choose_ok =
      |candidate: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> { merge_branch_never_type_args(&ok_ty, candidate) };
    return match method_name {
      "unwrap" => Some(ok_ty),
      "unwrap-err" => Some(err_ty),
      "unwrap-or" => args.first().map(|a| choose_ok(&a.ty)),
      "unwrap-or-else" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| choose_ok(&sig.return_type)),
      "map" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_result_type(sig.return_type.clone(), err_ty.clone())),
      "map-err" => args
        .first()
        .and_then(|cb| cb.ty.resolve_to_fn())
        .map(|sig| core_result_type(ok_ty.clone(), sig.return_type.clone())),
      "and-then" => args.first().and_then(|cb| cb.ty.resolve_to_fn()).map(|sig| sig.return_type.clone()),
      "ok" => Some(core_option_type(ok_ty)),
      "err" => Some(core_option_type(err_ty)),
      _ => None,
    };
  }
  None
}

fn homogeneous_enum_payload_slot_type(
  enum_ty: &CalcitTypeAnnotation,
  enum_def: &CalcitEnumDef,
  payload_slot: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let generic_bindings = extract_enum_generic_bindings(enum_ty, Some(enum_def));
  let mut slot_tys = Vec::new();
  for variant in enum_def.variants() {
    if let Some(raw_ty) = variant.payload_types().get(payload_slot) {
      slot_tys.push(normalize_lexical_type_vars(&raw_ty.substitute_type_vars(&generic_bindings)));
    }
  }
  if slot_tys.is_empty() {
    return None;
  }
  let hom = infer_homogeneous_type(slot_tys.iter());
  if is_dynamic_expr_type(&hom) || matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
    None
  } else {
    Some(hom)
  }
}

fn infer_enum_nth_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let Some(enum_arg) = args.first() else {
    return DYNAMIC_TYPE.clone();
  };
  let Some(idx_arg) = args.get(1) else {
    return DYNAMIC_TYPE.clone();
  };
  if let TypedExprKind::Literal(TypedLiteral::Number(n)) = idx_arg.kind
    && n >= 0.0
    && n.fract() == 0.0
  {
    let idx = n as usize;
    if idx == 0 {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeEnum,
        args: ctor_args,
      } = &enum_arg.kind
        && let Some(head_arg) = ctor_args.first()
      {
        return head_arg.ty.clone();
      }
      return Arc::new(CalcitTypeAnnotation::Tag);
    }
    let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
    if let Some(enum_def) = resolve_enum_def_from_type(&expanded)
      && let Some(slot_ty) = homogeneous_enum_payload_slot_type(&expanded, &enum_def, idx - 1)
    {
      return slot_ty;
    }
    return DYNAMIC_TYPE.clone();
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&enum_arg.ty);
  if let Some(enum_def) = resolve_enum_def_from_type(&expanded)
    && enum_def.variants().len() == 1
  {
    let generic_bindings = extract_enum_generic_bindings(&expanded, Some(&enum_def));
    let payloads: Vec<Arc<CalcitTypeAnnotation>> = enum_def.variants()[0]
      .payload_types()
      .iter()
      .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&generic_bindings)))
      .collect();
    let hom = infer_homogeneous_type(payloads.iter());
    if !is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
      return hom;
    }
  }
  DYNAMIC_TYPE.clone()
}

fn infer_struct_to_map_return_type(args: &[TypedExpr]) -> Arc<CalcitTypeAnnotation> {
  let Some(target) = args.first() else {
    return DYNAMIC_TYPE.clone();
  };
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&target.ty);
  let Some(struct_def) = expanded.resolve_to_struct() else {
    return DYNAMIC_TYPE.clone();
  };
  let mut field_tys = Vec::with_capacity(struct_def.field_types.len());
  for idx in 0..struct_def.field_types.len() {
    if let Some(ft) = resolve_struct_field_by_index(&expanded, idx) {
      field_tys.push(normalize_lexical_type_vars(&ft));
    } else {
      return DYNAMIC_TYPE.clone();
    }
  }
  let val_ty = infer_homogeneous_type(field_tys.iter());
  Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty))
}

fn merge_branch_never_type_args(left: &Arc<CalcitTypeAnnotation>, right: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if matches!(left.as_ref(), CalcitTypeAnnotation::Never) {
    return right.clone();
  }
  if matches!(right.as_ref(), CalcitTypeAnnotation::Never) {
    return left.clone();
  }
  match (left.as_ref(), right.as_ref()) {
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => {
      Arc::new(CalcitTypeAnnotation::List(merge_branch_never_type_args(a, b)))
    }
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => {
      Arc::new(CalcitTypeAnnotation::Set(merge_branch_never_type_args(a, b)))
    }
    (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => Arc::new(CalcitTypeAnnotation::Map(
      merge_branch_never_type_args(k1, k2),
      merge_branch_never_type_args(v1, v2),
    )),
    (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) if t1.len() == t2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = t1.iter().zip(t2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Enum(e1, a1), CalcitTypeAnnotation::Enum(e2, a2)) if e1 == e2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Enum(e1, a1), CalcitTypeAnnotation::TypeRef(n2, a2))
      if a1.len() == a2.len() && enum_def_matches_type_ref(e1, n2) =>
    {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::Enum(e2, a2))
      if a1.len() == a2.len() && enum_def_matches_type_ref(e2, n1) =>
    {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Enum(e2.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::TypeRef(n2, a2)) if n1 == n2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::TypeRef(n1.clone(), Arc::new(merged)))
    }
    (CalcitTypeAnnotation::Struct(s1, a1), CalcitTypeAnnotation::Struct(s2, a2)) if s1 == s2 && a1.len() == a2.len() => {
      let merged: Vec<Arc<CalcitTypeAnnotation>> = a1.iter().zip(a2.iter()).map(|(x, y)| merge_branch_never_type_args(x, y)).collect();
      Arc::new(CalcitTypeAnnotation::Struct(s1.clone(), Arc::new(merged)))
    }
    _ => infer_homogeneous_type([left, right].into_iter()),
  }
}

fn enum_def_matches_type_ref(enum_def: &CalcitEnumDef, ref_name: &str) -> bool {
  let clean_ref = ref_name.trim_start_matches('\'');
  if let Some(def_ref) = enum_def.definition_ref().map(AsRef::as_ref)
    && clean_ref.contains('/')
  {
    return def_ref == clean_ref;
  }
  let short_ref = clean_ref.rsplit('/').next().unwrap_or(clean_ref);
  enum_def.name().ref_str() == short_ref
}

fn is_dynamic_expr_type(ty: &CalcitTypeAnnotation) -> bool {
  let mut visited = HashSet::new();
  is_dynamic_expr_type_memo(ty, &mut visited)
}

fn is_dynamic_expr_type_arc(ty: &Arc<CalcitTypeAnnotation>, visited: &mut HashSet<usize>) -> bool {
  if !visited.insert(Arc::as_ptr(ty) as usize) {
    return false;
  }
  is_dynamic_expr_type_memo(ty.as_ref(), visited)
}

fn is_dynamic_expr_type_memo(ty: &CalcitTypeAnnotation, visited: &mut HashSet<usize>) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(elem)
    | CalcitTypeAnnotation::Set(elem)
    | CalcitTypeAnnotation::Ref(elem, _)
    | CalcitTypeAnnotation::Nullable(elem, _)
    | CalcitTypeAnnotation::Variadic(elem) => is_dynamic_expr_type_arc(elem, visited),
    CalcitTypeAnnotation::Map(k, v) => is_dynamic_expr_type_arc(k, visited) || is_dynamic_expr_type_arc(v, visited),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|t| is_dynamic_expr_type_arc(t, visited)),
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
    }
    CalcitTypeAnnotation::Fn(sig) => {
      if sig.cases.is_empty() {
        sig.arg_types.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
          || sig.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type_arc(t, visited))
          || is_dynamic_expr_type_arc(&sig.return_type, visited)
      } else {
        sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|t| is_dynamic_expr_type_arc(t, visited))
            || c.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type_arc(t, visited))
            || is_dynamic_expr_type_arc(&c.return_type, visited)
        })
      }
    }
    _ => false,
  }
}

fn is_strict_static_core_dynamic(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|t| is_strict_static_core_dynamic(t))
        || sig.rest_type.as_ref().is_some_and(|t| is_strict_static_core_dynamic(t))
        || is_strict_static_core_dynamic(&sig.return_type)
        || sig.cases.iter().any(|c| {
          c.arg_types.iter().any(|t| is_strict_static_core_dynamic(t))
            || c.rest_type.as_ref().is_some_and(|t| is_strict_static_core_dynamic(t))
            || is_strict_static_core_dynamic(&c.return_type)
        })
    }
    _ => is_dynamic_expr_type(ty),
  }
}

/// Audit a [`TypedProgram`] for pure Static Core compliance: rejects any
/// `Dynamic` types, `Opaque` nodes, or `:js-ffi` [`TypedExprKind::JsHostBoundary`]
/// / [`TypedExportKind::JsFfi`] host bindings.
pub fn audit_static_core_ir(program: &TypedProgram) -> TypedIrAudit {
  audit_program_internal(program, false)
}

/// Audit a [`TypedProgram`] for Typed Core JS codegen: strictly rejects `Dynamic`
/// types and `Opaque` nodes everywhere, while allowing [`TypedExprKind::JsHostBoundary`]
/// and [`TypedExportKind::JsFfi`] inside definitions (or entries with `:js-ffi :allow`)
/// that explicitly authorize `:js-ffi`.
pub fn audit_typed_js_target_ir(program: &TypedProgram) -> TypedIrAudit {
  audit_program_internal(program, true)
}

fn fn_has_static_decode_boundary(schema: &CalcitTypeAnnotation, f: &TypedFn) -> bool {
  let has_decode_open = schema
    .resolve_to_fn()
    .is_some_and(|sig| sig.open_reason.0 == Some(crate::calcit::FnOpenReason::Decode));
  has_decode_open && !is_dynamic_expr_type(&f.return_ty)
}

fn fn_has_verified_closed_cases(schema: &CalcitTypeAnnotation) -> bool {
  schema.resolve_to_fn().is_some_and(|sig| {
    !sig.cases.is_empty()
      && sig.cases.iter().all(|c| {
        !c.arg_types.iter().any(|t| is_dynamic_expr_type(t))
          && !c.rest_type.as_ref().is_some_and(|t| is_dynamic_expr_type(t))
          && !is_dynamic_expr_type(&c.return_type)
      })
  })
}

fn summarize_elem_types<'a>(types: impl Iterator<Item = &'a CalcitTypeAnnotation>) -> String {
  let mut uniq = Vec::new();
  for t in types {
    let s = t.to_brief_string();
    if !uniq.contains(&s) {
      uniq.push(s);
    }
    if uniq.len() >= 4 {
      break;
    }
  }
  if uniq.is_empty() { "empty".to_owned() } else { uniq.join(" | ") }
}

fn describe_js_host_op_for_audit(op: &TypedJsHostOp, ty: &CalcitTypeAnnotation) -> String {
  let ty_s = ty.to_brief_string();
  match op {
    TypedJsHostOp::Global { name } => format!("js global `js/{name}`: {ty_s}"),
    TypedJsHostOp::GlobalCall { name, .. } => format!("js call `js/{name}` -> {ty_s}"),
    TypedJsHostOp::Typeof(_) => format!("js typeof -> {ty_s}"),
    TypedJsHostOp::ModuleImport { specifier, alias, .. } => format!("js import `{specifier}` as `{alias}`: {ty_s}"),
    TypedJsHostOp::New { ctor, .. } => format!("js new ({}) -> {ty_s}", ctor.ty.to_brief_string()),
    TypedJsHostOp::ObjectLiteral(pairs) => format!("js object ({} fields) -> {ty_s}", pairs.len()),
    TypedJsHostOp::ArrayLiteral(elems) => format!("js array [{}] -> {ty_s}", summarize_elem_types(elems.iter().map(|e| e.ty.as_ref()))),
    TypedJsHostOp::PropGet { prop, optional, .. } => {
      let op_str = if *optional { ".?-" } else { ".-" };
      format!("js prop `{op_str}{prop}` -> {ty_s}")
    }
    TypedJsHostOp::IndexGet { nullish_coalesce, .. } => {
      let op_str = if *nullish_coalesce { "js-get?" } else { "aget" };
      format!("{op_str} -> {ty_s}")
    }
    TypedJsHostOp::PropSet { prop, .. } => format!("js set `.-{prop}` -> {ty_s}"),
    TypedJsHostOp::IndexSet { .. } => format!("aset -> {ty_s}"),
    TypedJsHostOp::MethodCall { method, optional, .. } => {
      let op_str = if *optional { ".?!" } else { ".!" };
      format!("js method `{op_str}{method}` -> {ty_s}")
    }
    TypedJsHostOp::JsCast { trait_label, .. } => format!("js-cast `{trait_label}` -> {ty_s}"),
    TypedJsHostOp::TryJsCast { trait_label, .. } => format!("try-js-cast `{trait_label}` -> {ty_s}"),
    TypedJsHostOp::JsCastFn { sig_label, is_try, .. } => {
      let op_name = if *is_try { "try-js-cast" } else { "js-cast" };
      format!("{op_name} `{sig_label}` -> {ty_s}")
    }
    TypedJsHostOp::TryJs { is_async, .. } => {
      let kind = if *is_async { "try-js-async" } else { "try-js" };
      format!("{kind} -> {ty_s}")
    }
    TypedJsHostOp::JsStrCheck(_) => format!("js-str:check -> {ty_s}"),
    TypedJsHostOp::UnsafeCoerce(inner) => format!("unsafe-coerce ({}) -> {ty_s}", inner.ty.to_brief_string()),
    TypedJsHostOp::JsStringNew(_) => format!("js-string -> {ty_s}"),
    TypedJsHostOp::JsStrToUpperCase { .. } => format!("js-str:to-upper-case -> {ty_s}"),
    TypedJsHostOp::JsStrToLowerCase { .. } => format!("js-str:to-lower-case -> {ty_s}"),
    TypedJsHostOp::JsStrReplace { .. } => format!("js-str:replace -> {ty_s}"),
    TypedJsHostOp::JsStrReplaceRegex { .. } => format!("js-str:replace-regex -> {ty_s}"),
    TypedJsHostOp::JsStrCharCodeAt { .. } => format!("js-str:char-code-at -> {ty_s}"),
    TypedJsHostOp::JsCallableCheck(_) => format!("js-callable -> {ty_s}"),
    TypedJsHostOp::InstanceOf { .. } => format!("instance? -> {ty_s}"),
    TypedJsHostOp::NullishCheck { negate, .. } => {
      let name = if *negate { "js-present?" } else { "js-nullish?" };
      format!("{name} -> {ty_s}")
    }
    TypedJsHostOp::NullishToOption(_) => format!("js-nullish->option -> {ty_s}"),
    TypedJsHostOp::Await(_) => format!("js-await -> {ty_s}"),
    TypedJsHostOp::ForAwait { .. } => format!("js-for-await -> {ty_s}"),
    TypedJsHostOp::Delete { .. } => format!("js-delete -> {ty_s}"),
    TypedJsHostOp::Exists(_) => format!("exists? -> {ty_s}"),
    TypedJsHostOp::SetVar { .. } => format!("set! -> {ty_s}"),
    TypedJsHostOp::RawCode(_) => format!("raw-code -> {ty_s}"),
    TypedJsHostOp::TimeoutCall { .. } => format!("timeout-call -> {ty_s}"),
    TypedJsHostOp::ToJsData { .. } => format!("to-js-data -> {ty_s}"),
    TypedJsHostOp::ToCalcitData { .. } => format!("to-calcit-data -> {ty_s}"),
    TypedJsHostOp::ToCirruEdn(_) => format!("to-cirru-edn -> {ty_s}"),
    TypedJsHostOp::ExtractCirruEdn { .. } => format!("extract-cirru-edn -> {ty_s}"),
  }
}

fn describe_typed_expr_for_audit(expr: &TypedExpr) -> String {
  let ty_s = expr.ty.to_brief_string();
  match &expr.kind {
    TypedExprKind::Literal(lit) => format!("literal `{lit:?}`: {ty_s}"),
    TypedExprKind::Local { sym, .. } => format!("local `{sym}`: {ty_s}"),
    TypedExprKind::GlobalRef { ns, def, .. } => format!("ref `{ns}/{def}`: {ty_s}"),
    TypedExprKind::Let { binding, init, .. } => {
      format!("let `{}` ({}) -> {ty_s}", binding.sym, init.ty.to_brief_string())
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => format!(
      "if (then: {}, else: {}) -> {ty_s}",
      then_branch.ty.to_brief_string(),
      else_branch.ty.to_brief_string()
    ),
    TypedExprKind::Recur(_) => format!("recur -> {ty_s}"),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => format!("call `{callee_ns}/{callee_def}` -> {ty_s}"),
    TypedExprKind::CallProc { proc, .. } => format!("proc `{proc}` -> {ty_s}"),
    TypedExprKind::CallDynamic { callee, .. } => format!("dynamic call ({}) -> {ty_s}", callee.ty.to_brief_string()),
    TypedExprKind::CallMethod { method, receiver, .. } => {
      format!("method `.{method}` on {} -> {ty_s}", receiver.ty.to_brief_string())
    }
    TypedExprKind::TraitCall {
      trait_def,
      method,
      receiver,
      ..
    } => {
      let t_name = trait_def.as_ref().map_or("Trait", |t| t.name.ref_str());
      format!(
        "trait call `{t_name} .{}` on {} -> {ty_s}",
        method.ref_str(),
        receiver.ty.to_brief_string()
      )
    }
    TypedExprKind::StructConstruct { struct_def, .. } => {
      let s_name = struct_def.as_ref().map_or("_", |s| s.name.ref_str());
      format!("struct `{s_name}` -> {ty_s}")
    }
    TypedExprKind::StructFieldGet { field, .. } => format!("field `.:{}` -> {ty_s}", field.ref_str()),
    TypedExprKind::StructFieldUpdate { .. } => format!("struct update -> {ty_s}"),
    TypedExprKind::EnumConstruct { enum_def, variant, .. } => {
      let e_name = enum_def.as_ref().map_or("_", |e| e.name().ref_str());
      format!("enum `{e_name} :{}` -> {ty_s}", variant.ref_str())
    }
    TypedExprKind::Match { scrutinee, .. } => format!("match ({}) -> {ty_s}", scrutinee.ty.to_brief_string()),
    TypedExprKind::ListLiteral { elements, .. } => {
      format!("list [{}] -> {ty_s}", summarize_elem_types(elements.iter().map(|e| e.ty.as_ref())))
    }
    TypedExprKind::TupleLiteral { elements } => {
      format!("tuple [{}] -> {ty_s}", summarize_elem_types(elements.iter().map(|e| e.ty.as_ref())))
    }
    TypedExprKind::TupleNth { index, .. } => format!("tuple.{index} -> {ty_s}"),
    TypedExprKind::MapLiteral { entries, .. } => format!(
      "map ({} entries, values: {}) -> {ty_s}",
      entries.len(),
      summarize_elem_types(entries.iter().map(|(_, v)| v.ty.as_ref()))
    ),
    TypedExprKind::SetLiteral { elements, .. } => {
      format!(
        "set #{{{}}} -> {ty_s}",
        summarize_elem_types(elements.iter().map(|e| e.ty.as_ref()))
      )
    }
    TypedExprKind::TypeValue(_) => format!("type value -> {ty_s}"),
    TypedExprKind::DynBox { trait_def, .. } => format!("dyn:box `{}` -> {ty_s}", trait_def.name.ref_str()),
    TypedExprKind::AnyBox { type_key, .. } => format!("any:box `{type_key}` -> {ty_s}"),
    TypedExprKind::AnyDowncast { target_ty, .. } => format!("any:downcast `{}` -> {ty_s}", target_ty.to_brief_string()),
    TypedExprKind::Lambda(_) => format!("lambda `{ty_s}`"),
    TypedExprKind::ResetRef { .. } => format!("reset! -> {ty_s}"),
    TypedExprKind::Do(_) => format!("do -> {ty_s}"),
    TypedExprKind::JsHostBoundary(op) => describe_js_host_op_for_audit(op, &expr.ty),
    TypedExprKind::Opaque(_) => format!("opaque -> {ty_s}"),
  }
}

fn audit_location_marker(expr: &TypedExpr, nearest_loc: Option<&crate::calcit::NodeLocation>) -> String {
  if let Some(loc) = expr.location.as_deref() {
    let coord = loc.coord_string();
    if !coord.is_empty() {
      return format!(" @{coord}");
    }
  }
  if let Some(loc) = nearest_loc {
    let coord = loc.coord_string();
    if !coord.is_empty() {
      return format!(" ~@{coord}");
    }
  }
  String::new()
}

fn audit_program_internal(program: &TypedProgram, allow_authorized_js_ffi: bool) -> TypedIrAudit {
  let mut audit = TypedIrAudit::default();
  let policy_allows_js_ffi =
    allow_authorized_js_ffi && matches!(program::active_feature_policy("js-ffi"), crate::snapshot::FeaturePolicy::Allow);
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      audit.definitions += 1;
      let owner = format!("{ns}/{name}");
      let js_ffi_authorized = allow_authorized_js_ffi && (def.effects.js_ffi || policy_allows_js_ffi);
      match &def.kind {
        TypedDefKind::Function(f) => {
          if matches!(f.export_kind, TypedExportKind::JsFfi { .. }) && !js_ffi_authorized {
            audit.js_host_boundary_expressions.push(owner.clone());
          }
          let allow_closed_cases = allow_authorized_js_ffi && fn_has_verified_closed_cases(&def.schema);
          let allow_decode_dyn = allow_authorized_js_ffi && (fn_has_static_decode_boundary(&def.schema, f) || allow_closed_cases);
          if (!allow_decode_dyn
            && (f.params.iter().any(|p| is_dynamic_expr_type(&p.ty))
              || f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))))
            || (!allow_closed_cases && is_dynamic_expr_type(&f.return_ty))
          {
            audit.dynamic_expressions.push(owner.clone());
          }
          for (idx, expr) in f.body.iter().enumerate() {
            let discarded = idx + 1 < f.body.len();
            let ctx = AuditVisitCtx {
              owner: &owner,
              nearest_loc: None,
              allow_authorized_js_ffi,
              js_ffi_authorized,
              allow_decode_dyn,
              value_discarded: discarded,
            };
            visit_expr_with_context(expr, ctx, &mut audit);
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          if is_dynamic_expr_type(value_ty) {
            audit.dynamic_expressions.push(owner.clone());
          }
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          visit_expr(init, ctx, &mut audit);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
        TypedDefKind::ImplDef(impl_def) => {
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          for (_, method_expr) in &impl_def.methods {
            visit_expr(method_expr, ctx, &mut audit);
          }
        }
        TypedDefKind::Const(expr) => {
          let ctx = AuditVisitCtx::new(&owner, allow_authorized_js_ffi, js_ffi_authorized);
          visit_expr(expr, ctx, &mut audit);
        }
      }
    }
  }
  audit
}

#[derive(Clone, Copy)]
struct AuditVisitCtx<'a> {
  owner: &'a str,
  nearest_loc: Option<&'a crate::calcit::NodeLocation>,
  allow_authorized_js_ffi: bool,
  js_ffi_authorized: bool,
  allow_decode_dyn: bool,
  value_discarded: bool,
}

impl<'a> AuditVisitCtx<'a> {
  fn new(owner: &'a str, allow_authorized_js_ffi: bool, js_ffi_authorized: bool) -> Self {
    Self {
      owner,
      nearest_loc: None,
      allow_authorized_js_ffi,
      js_ffi_authorized,
      allow_decode_dyn: false,
      value_discarded: false,
    }
  }

  fn with_loc(mut self, loc: Option<&'a crate::calcit::NodeLocation>) -> Self {
    self.nearest_loc = loc;
    self
  }

  fn with_discarded(mut self, value_discarded: bool) -> Self {
    self.value_discarded = value_discarded;
    self
  }
}

fn visit_expr(expr: &TypedExpr, ctx: AuditVisitCtx<'_>, audit: &mut TypedIrAudit) -> bool {
  visit_expr_with_context(expr, ctx.with_discarded(false), audit)
}

fn nonempty_loc(loc: Option<&crate::calcit::NodeLocation>) -> Option<&crate::calcit::NodeLocation> {
  loc.filter(|l| !l.coord.is_empty())
}

fn visit_expr_with_context(expr: &TypedExpr, ctx: AuditVisitCtx<'_>, audit: &mut TypedIrAudit) -> bool {
  audit.expressions += 1;
  let owner = ctx.owner;
  let expr_nearest_loc = nonempty_loc(expr.location.as_deref()).or(ctx.nearest_loc);
  let child_ctx = ctx.with_loc(expr_nearest_loc);
  let loc_marker = audit_location_marker(expr, ctx.nearest_loc);
  let mut child_reported_dynamic = false;
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => {}
    TypedExprKind::Let { init, body, .. } => {
      child_reported_dynamic |= visit_expr(init, child_ctx, audit);
      for (idx, item) in body.iter().enumerate() {
        let discarded = idx + 1 < body.len();
        child_reported_dynamic |= visit_expr_with_context(item, child_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      child_reported_dynamic |= visit_expr(cond, child_ctx, audit);
      child_reported_dynamic |= visit_expr_with_context(then_branch, child_ctx, audit);
      child_reported_dynamic |= visit_expr_with_context(else_branch, child_ctx, audit);
    }
    TypedExprKind::Recur(args) => {
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::Do(args) => {
      for (idx, arg) in args.iter().enumerate() {
        let discarded = ctx.value_discarded || idx + 1 < args.len();
        child_reported_dynamic |= visit_expr_with_context(arg, child_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let is_decode_boundary = ctx.allow_authorized_js_ffi
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !is_dynamic_expr_type(&expr.ty);
      for (idx, arg) in args.iter().enumerate() {
        if is_decode_boundary
          && idx == 0
          && matches!(
            arg.kind,
            TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })
          )
        {
          if !ctx.js_ffi_authorized {
            audit.js_host_boundary_expressions.push(owner.to_owned());
          }
          if let TypedExprKind::JsHostBoundary(op) = &arg.kind {
            audit.expressions += 1;
            let arg_ctx = child_ctx.with_loc(nonempty_loc(arg.location.as_deref()).or(expr_nearest_loc));
            op.for_each_child(|child| {
              child_reported_dynamic |= visit_expr(child, arg_ctx, audit);
            });
          }
        } else {
          let mut arg_ctx = child_ctx;
          arg_ctx.allow_decode_dyn = ctx.allow_decode_dyn || (is_decode_boundary && idx == 0);
          child_reported_dynamic |= visit_expr(arg, arg_ctx, audit);
        }
      }
    }
    TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      child_reported_dynamic |= visit_expr(callee, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      child_reported_dynamic |= visit_expr(receiver, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      child_reported_dynamic |= visit_expr(trait_ref, child_ctx, audit);
      child_reported_dynamic |= visit_expr(receiver, child_ctx, audit);
      for arg in args {
        child_reported_dynamic |= visit_expr(arg, child_ctx, audit);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        child_reported_dynamic |= visit_expr(value, child_ctx, audit);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
      for update in updates {
        child_reported_dynamic |= visit_expr(&update.value, child_ctx, audit);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        child_reported_dynamic |= visit_expr(payload, child_ctx, audit);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      child_reported_dynamic |= visit_expr(scrutinee, child_ctx, audit);
      for arm in arms {
        child_reported_dynamic |= visit_expr_with_context(&arm.body, child_ctx, audit);
      }
    }
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      for elem in elements {
        child_reported_dynamic |= visit_expr(elem, child_ctx, audit);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => {
      child_reported_dynamic |= visit_expr(tuple, child_ctx, audit);
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        child_reported_dynamic |= visit_expr(k, child_ctx, audit);
        child_reported_dynamic |= visit_expr(v, child_ctx, audit);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      child_reported_dynamic |= visit_expr(value, child_ctx, audit);
    }
    TypedExprKind::AnyDowncast { boxed, .. } => {
      child_reported_dynamic |= visit_expr(boxed, child_ctx, audit);
    }
    TypedExprKind::Lambda(f) => {
      let lambda_authorizes = ctx.allow_authorized_js_ffi
        && expr
          .ty
          .resolve_to_fn()
          .is_some_and(|sig| sig.features.contains(&EdnTag::new("js-ffi")));
      let mut inner_ctx = child_ctx;
      inner_ctx.js_ffi_authorized = ctx.js_ffi_authorized || lambda_authorizes;
      inner_ctx.allow_decode_dyn = ctx.allow_decode_dyn || (ctx.allow_authorized_js_ffi && fn_has_static_decode_boundary(&expr.ty, f));
      for (idx, item) in f.body.iter().enumerate() {
        let discarded = idx + 1 < f.body.len();
        child_reported_dynamic |= visit_expr_with_context(item, inner_ctx.with_discarded(discarded), audit);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      child_reported_dynamic |= visit_expr(target, child_ctx, audit);
      child_reported_dynamic |= visit_expr(value, child_ctx, audit);
    }
    TypedExprKind::JsHostBoundary(op) => {
      // `unsafe-coerce` emits its operand unchanged on the JS target, so it needs no `:js-ffi`
      // authorization there; portable Static Core audits still report it.
      let trusted_js_coerce = ctx.allow_authorized_js_ffi && matches!(op, TypedJsHostOp::UnsafeCoerce(_));
      if !ctx.js_ffi_authorized && !trusted_js_coerce {
        audit.js_host_boundary_expressions.push(owner.to_owned());
      }
      if let TypedJsHostOp::UnsafeCoerce(inner) = op
        && trusted_js_coerce
        && !is_dynamic_expr_type(&expr.ty)
        && let TypedExprKind::JsHostBoundary(inner_op @ (TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })) =
          &inner.kind
      {
        // An explicit closed cast consumes the dynamic conversion result, while still verifying
        // `:js-ffi` authorization and every descendant of the conversion.
        if !ctx.js_ffi_authorized {
          audit.js_host_boundary_expressions.push(owner.to_owned());
        }
        audit.expressions += 1;
        let inner_ctx = child_ctx.with_loc(nonempty_loc(inner.location.as_deref()).or(expr_nearest_loc));
        inner_op.for_each_child(|child| {
          child_reported_dynamic |= visit_expr(child, inner_ctx, audit);
        });
      } else {
        op.for_each_child(|child| {
          child_reported_dynamic |= visit_expr(child, child_ctx, audit);
        });
      }
    }
    TypedExprKind::Opaque(_) => {
      audit.opaque_expressions.push(owner.to_owned());
    }
  }

  let discarded_js_decode_op = ctx.value_discarded
    && ctx.js_ffi_authorized
    && matches!(
      expr.kind,
      TypedExprKind::JsHostBoundary(TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })
    );
  let has_dyn = if ctx.allow_authorized_js_ffi {
    is_dynamic_expr_type(expr.ty.as_ref())
  } else {
    is_strict_static_core_dynamic(expr.ty.as_ref())
  };
  let is_structural_container = matches!(
    expr.kind,
    TypedExprKind::Do(_) | TypedExprKind::Let { .. } | TypedExprKind::If { .. } | TypedExprKind::Match { .. }
  );
  if !ctx.allow_decode_dyn && !discarded_js_decode_op && has_dyn && !(is_structural_container && child_reported_dynamic) {
    let label = describe_typed_expr_for_audit(expr);
    audit.dynamic_expressions.push(format!("{owner}{loc_marker} [{label}]"));
    return true;
  }
  child_reported_dynamic
}

/// Audit a single [`TypedDef`] for Typed Core JS eligibility.
pub fn audit_typed_def_for_js(def: &TypedDef, policy_allows_js_ffi: bool) -> Result<(), Vec<String>> {
  const MAX_DYNAMIC_ERRORS_PER_DEF: usize = 12;
  let owner = format!("{}/{}", def.ns, def.name);
  let mut audit = TypedIrAudit::default();
  let js_ffi_authorized = def.effects.js_ffi || policy_allows_js_ffi;
  let mut wasm_imports = Vec::new();
  match &def.kind {
    TypedDefKind::Function(f) => {
      if let TypedExportKind::WasmImport { module, symbol } = &f.export_kind {
        wasm_imports.push(format!(
          "{owner}: JavaScript target rejected reachable `defwasm-import` (`{module}#{symbol}`); provide a `:ffi :js` binding or `defexternal` host trait for JavaScript"
        ));
      }
      if matches!(f.export_kind, TypedExportKind::JsFfi { .. }) && !js_ffi_authorized {
        audit.js_host_boundary_expressions.push(owner.clone());
      }
      let allow_closed_cases = fn_has_verified_closed_cases(&def.schema);
      let allow_decode_dyn = fn_has_static_decode_boundary(&def.schema, f) || allow_closed_cases;
      if (!allow_decode_dyn
        && (f.params.iter().any(|p| is_dynamic_expr_type(&p.ty)) || f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))))
        || (!allow_closed_cases && is_dynamic_expr_type(&f.return_ty))
      {
        audit
          .dynamic_expressions
          .push(format!("{owner} [signature `{}`]", def.schema.to_brief_string()));
      }
      for (idx, expr) in f.body.iter().enumerate() {
        let discarded = idx + 1 < f.body.len();
        let ctx = AuditVisitCtx {
          owner: &owner,
          nearest_loc: None,
          allow_authorized_js_ffi: true,
          js_ffi_authorized,
          allow_decode_dyn,
          value_discarded: discarded,
        };
        visit_expr_with_context(expr, ctx, &mut audit);
      }
    }
    TypedDefKind::GlobalRef { init, value_ty } => {
      if is_dynamic_expr_type(value_ty) {
        audit
          .dynamic_expressions
          .push(format!("{owner} [def value: `{}`]", value_ty.to_brief_string()));
      }
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      visit_expr(init, ctx, &mut audit);
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    TypedDefKind::ImplDef(impl_def) => {
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      for (_, method_expr) in &impl_def.methods {
        visit_expr(method_expr, ctx, &mut audit);
      }
    }
    TypedDefKind::Const(expr) => {
      let ctx = AuditVisitCtx::new(&owner, true, js_ffi_authorized);
      visit_expr(expr, ctx, &mut audit);
    }
  }
  let mut errors = wasm_imports;
  if !audit.dynamic_expressions.is_empty() {
    let mut seen = HashSet::new();
    let mut distinct = Vec::new();
    for site in audit.dynamic_expressions {
      if seen.insert(site.clone()) {
        distinct.push(site);
      }
    }
    let total = distinct.len();
    for site in distinct.into_iter().take(MAX_DYNAMIC_ERRORS_PER_DEF) {
      errors.push(format!(
        "{owner}: static-core audit rejected expression with Dynamic type ({site}; migrate with explicit static type schemas, `defexternal` + `try-js-cast` for JS host objects, or `any:box`/`any:downcast` for closed existential values)"
      ));
    }
    if total > MAX_DYNAMIC_ERRORS_PER_DEF {
      let rest = total - MAX_DYNAMIC_ERRORS_PER_DEF;
      errors.push(format!("{owner}: ... and {rest} more dynamic expression(s)"));
    }
  }
  if !audit.opaque_expressions.is_empty() {
    errors.push(format!("{owner}: static-core audit rejected Opaque expression in Typed Core IR"));
  }
  if !audit.js_host_boundary_expressions.is_empty() {
    errors.push(format!(
      "{owner}: static-core audit rejected unauthorized `:js-ffi` JsHostBoundary expression without `:features :js-ffi`"
    ));
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
}

fn collect_direct_def_edges_in_expr(expr: &TypedExpr, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match &expr.kind {
    TypedExprKind::GlobalRef { ns, def, .. } => out.push((ns.clone(), def.clone())),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.push((callee_ns.clone(), callee_def.clone()));
      for arg in args {
        collect_direct_def_edges_in_expr(arg, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_direct_def_edges_in_expr(init, out);
      for item in body {
        collect_direct_def_edges_in_expr(item, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_direct_def_edges_in_expr(cond, out);
      collect_direct_def_edges_in_expr(then_branch, out);
      collect_direct_def_edges_in_expr(else_branch, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_direct_def_edges_in_expr(x, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_direct_def_edges_in_expr(callee, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_direct_def_edges_in_expr(receiver, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_direct_def_edges_in_expr(trait_ref, out);
      collect_direct_def_edges_in_expr(receiver, out);
      for a in args {
        collect_direct_def_edges_in_expr(a, out);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      if let Some(def_ref) = struct_def.as_ref().and_then(|s| s.definition_ref.as_deref())
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for (_, v) in fields {
        collect_direct_def_edges_in_expr(v, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_direct_def_edges_in_expr(target, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_direct_def_edges_in_expr(target, out);
      for u in updates {
        collect_direct_def_edges_in_expr(&u.value, out);
      }
    }
    TypedExprKind::EnumConstruct { enum_def, payloads, .. } => {
      if let Some(def_ref) = enum_def.as_ref().and_then(|e| e.definition_ref()).map(|r| r.to_string())
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for p in payloads {
        collect_direct_def_edges_in_expr(p, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_direct_def_edges_in_expr(scrutinee, out);
      for arm in arms {
        collect_direct_def_edges_in_expr(&arm.body, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_direct_def_edges_in_expr(k, out);
        collect_direct_def_edges_in_expr(v, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for item in &f.body {
        collect_direct_def_edges_in_expr(item, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_direct_def_edges_in_expr(target, out);
      collect_direct_def_edges_in_expr(value, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|child| collect_direct_def_edges_in_expr(child, out));
    }
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

/// Compute the deterministic transitive closure of `(ns, def)` definitions reachable
/// from `entry_roots` in `program` (including `ImplDef`s whose target type is either
/// a non-project/builtin type or a reachable nominal type).
pub fn collect_reachable_typed_defs(program: &TypedProgram, entry_roots: &[(&str, &str)]) -> BTreeSet<(Arc<str>, Arc<str>)> {
  let mut visited: BTreeSet<(Arc<str>, Arc<str>)> = BTreeSet::new();
  let mut visited_ns: HashSet<Arc<str>> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = entry_roots.iter().map(|(ns, def)| (Arc::from(*ns), Arc::from(*def))).collect();

  loop {
    while let Some((ns, def_name)) = queue.pop() {
      if !visited.insert((ns.clone(), def_name.clone())) {
        continue;
      }
      visited_ns.insert(ns.clone());
      let Some(def) = program.modules.get(&ns).and_then(|module| module.defs.get(&def_name)) else {
        // Compile-time-only `deftype` aliases are omitted from runtime modules, so follow
        // their stored schema in `external_schemas` / `type_alias_declaration` to keep
        // referenced nominal types and their attached impls reachable.
        let mut alias_edges = Vec::new();
        if let Some(ext_ty) = program.external_schemas.get(&(ns.clone(), def_name.clone())) {
          collect_nominal_type_edges(ext_ty, &ns, &mut alias_edges);
        }
        if let Some(alias) = crate::calcit::type_annotation::type_alias_declaration(&format!("{ns}/{def_name}")) {
          let dummy_args = vec![DYNAMIC_TYPE.clone(); alias.generics.len()];
          let expanded = alias.expand(&ns, &dummy_args);
          collect_nominal_type_edges(&expanded, &ns, &mut alias_edges);
        }
        for edge in alias_edges {
          if !visited.contains(&edge) {
            queue.push(edge);
          }
        }
        continue;
      };
      let mut edges = Vec::new();
      collect_nominal_type_edges(&def.schema, &ns, &mut edges);
      if let Some(alias) = crate::calcit::type_annotation::type_alias_declaration(&format!("{ns}/{def_name}")) {
        let dummy_args = vec![DYNAMIC_TYPE.clone(); alias.generics.len()];
        let expanded = alias.expand(&ns, &dummy_args);
        collect_nominal_type_edges(&expanded, &ns, &mut edges);
      }
      if let Some(Calcit::UnionDef(union_def)) =
        program::lookup_def_code(&ns, &def_name).and_then(|c| crate::calcit::type_annotation::resolve_type_def_from_code(&c))
      {
        for member in union_def.members().iter() {
          collect_nominal_type_edges(member, &ns, &mut edges);
        }
      }
      match &def.kind {
        TypedDefKind::Function(f) => {
          for p in &f.params {
            collect_nominal_type_edges(&p.ty, &ns, &mut edges);
          }
          collect_nominal_type_edges(&f.return_ty, &ns, &mut edges);
          for expr in &f.body {
            collect_direct_def_edges_in_expr(expr, &mut edges);
            collect_expr_nominal_type_edges(expr, &ns, &mut edges);
          }
        }
        TypedDefKind::GlobalRef { init, value_ty } => {
          collect_nominal_type_edges(value_ty, &ns, &mut edges);
          collect_direct_def_edges_in_expr(init, &mut edges);
          collect_expr_nominal_type_edges(init, &ns, &mut edges);
        }
        TypedDefKind::ImplDef(imp) => {
          for (_, expr) in &imp.methods {
            collect_direct_def_edges_in_expr(expr, &mut edges);
            collect_expr_nominal_type_edges(expr, &ns, &mut edges);
          }
        }
        TypedDefKind::Const(expr) => {
          collect_direct_def_edges_in_expr(expr, &mut edges);
          collect_expr_nominal_type_edges(expr, &ns, &mut edges);
        }
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
      for (dep_ns, dep_def) in edges {
        if program.modules.contains_key(&dep_ns) && !visited.contains(&(dep_ns.clone(), dep_def.clone())) {
          queue.push((dep_ns, dep_def));
        }
      }
    }

    let mut added_impl = false;
    for (ns, module) in &program.modules {
      for (sib_name, sib_def) in &module.defs {
        if !matches!(sib_def.kind, TypedDefKind::ImplDef(_)) || visited.contains(&(ns.clone(), sib_name.clone())) {
          continue;
        }
        let target_ok = match resolve_impl_target_project_def(program, ns, sib_name) {
          Some(target_pair) => visited.contains(&target_pair),
          None => visited_ns.contains(ns),
        };
        if target_ok {
          queue.push((ns.clone(), sib_name.clone()));
          added_impl = true;
        }
      }
    }
    if !added_impl {
      break;
    }
  }
  visited
}

fn resolve_impl_target_project_def(program: &TypedProgram, ns: &Arc<str>, def_name: &Arc<str>) -> Option<(Arc<str>, Arc<str>)> {
  for candidate in [
    program::lookup_compiled_def(ns, def_name).map(|c| c.preprocessed_code),
    program::lookup_def_code(ns, def_name),
  ]
  .into_iter()
  .flatten()
  {
    let Calcit::List(items) = candidate else {
      continue;
    };
    let is_defimpl = match items.first() {
      Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "defimpl",
      Some(Calcit::Import(imp)) => imp.def.as_ref() == "defimpl",
      _ => false,
    };
    if !is_defimpl {
      continue;
    }
    let target_idx = 1;
    if let Some(target_node) = items.get(target_idx) {
      let resolved = match target_node {
        Calcit::Symbol { sym, .. } => {
          let stripped = sym.trim_start_matches('\'');
          if let Some((t_ns, t_def)) = stripped.split_once('/') {
            Some((Arc::from(t_ns), Arc::from(t_def)))
          } else {
            Some((ns.clone(), Arc::from(stripped)))
          }
        }
        Calcit::Import(imp) => Some((imp.ns.clone(), imp.def.clone())),
        _ => None,
      };
      if let Some((t_ns, t_def)) = resolved
        && program.modules.get(&t_ns).is_some_and(|m| m.defs.contains_key(&t_def))
      {
        return Some((t_ns, t_def));
      }
    }
  }
  None
}

fn collect_nominal_type_edges(ty: &CalcitTypeAnnotation, current_ns: &Arc<str>, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  match ty {
    CalcitTypeAnnotation::Struct(s, args) => {
      if let Some(def_ref) = s.definition_ref.as_deref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::StructValue(s) | CalcitTypeAnnotation::StructDef(s) => {
      if let Some(def_ref) = s.definition_ref.as_deref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
    }
    CalcitTypeAnnotation::Enum(e, args) => {
      if let Some(def_ref) = e.definition_ref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::EnumValue(e) | CalcitTypeAnnotation::EnumDef(e) => {
      if let Some(def_ref) = e.definition_ref()
        && let Some((t_ns, t_def)) = def_ref.split_once('/')
      {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'');
      if let Some((t_ns, t_def)) = stripped.split_once('/') {
        out.push((Arc::from(t_ns), Arc::from(t_def)));
      } else {
        out.push((current_ns.clone(), Arc::from(stripped)));
      }
      for a in args.iter() {
        collect_nominal_type_edges(a, current_ns, out);
      }
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _)
    | CalcitTypeAnnotation::Variadic(inner) => collect_nominal_type_edges(inner, current_ns, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_nominal_type_edges(k, current_ns, out);
      collect_nominal_type_edges(v, current_ns, out);
    }
    CalcitTypeAnnotation::Tuple(xs) => {
      for x in xs.iter() {
        collect_nominal_type_edges(x, current_ns, out);
      }
    }
    CalcitTypeAnnotation::Custom(c) => {
      if let Calcit::UnionDef(u) = c.as_ref() {
        for x in u.members().iter() {
          collect_nominal_type_edges(x, current_ns, out);
        }
      }
    }
    CalcitTypeAnnotation::Fn(f) => {
      for a in &f.arg_types {
        collect_nominal_type_edges(a, current_ns, out);
      }
      if let Some(r) = &f.rest_type {
        collect_nominal_type_edges(r, current_ns, out);
      }
      collect_nominal_type_edges(&f.return_type, current_ns, out);
    }
    _ => {}
  }
}

fn collect_expr_nominal_type_edges(expr: &TypedExpr, current_ns: &Arc<str>, out: &mut Vec<(Arc<str>, Arc<str>)>) {
  collect_nominal_type_edges(&expr.ty, current_ns, out);
  match &expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      collect_expr_nominal_type_edges(init, current_ns, out);
      for b in body {
        collect_expr_nominal_type_edges(b, current_ns, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_expr_nominal_type_edges(cond, current_ns, out);
      collect_expr_nominal_type_edges(then_branch, current_ns, out);
      collect_expr_nominal_type_edges(else_branch, current_ns, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_expr_nominal_type_edges(x, current_ns, out);
      }
    }
    TypedExprKind::CallDirect { args, .. } => {
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_expr_nominal_type_edges(callee, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_expr_nominal_type_edges(receiver, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_expr_nominal_type_edges(trait_ref, current_ns, out);
      collect_expr_nominal_type_edges(receiver, current_ns, out);
      for a in args {
        collect_expr_nominal_type_edges(a, current_ns, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_expr_nominal_type_edges(v, current_ns, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_expr_nominal_type_edges(target, current_ns, out),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_expr_nominal_type_edges(target, current_ns, out);
      for u in updates {
        collect_expr_nominal_type_edges(&u.value, current_ns, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_expr_nominal_type_edges(p, current_ns, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_expr_nominal_type_edges(scrutinee, current_ns, out);
      for a in arms {
        collect_expr_nominal_type_edges(&a.body, current_ns, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_expr_nominal_type_edges(k, current_ns, out);
        collect_expr_nominal_type_edges(v, current_ns, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      for p in &f.params {
        collect_nominal_type_edges(&p.ty, current_ns, out);
      }
      collect_nominal_type_edges(&f.return_ty, current_ns, out);
      for item in &f.body {
        collect_expr_nominal_type_edges(item, current_ns, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_expr_nominal_type_edges(target, current_ns, out);
      collect_expr_nominal_type_edges(value, current_ns, out);
    }
    TypedExprKind::JsHostBoundary(op) => op.for_each_child(|c| collect_expr_nominal_type_edges(c, current_ns, out)),
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

/// Validate all definitions reachable from `entry_roots` for Typed Core JS execution.
pub fn validate_reachable_typed_js_target(program: &TypedProgram, entry_roots: &[(&str, &str)]) -> Result<(), Vec<String>> {
  let policy_allows_js_ffi = matches!(program::active_feature_policy("js-ffi"), crate::snapshot::FeaturePolicy::Allow);
  let mut errors = Vec::new();
  for (ns, def_name) in entry_roots {
    let Some(module) = program.modules.get(*ns) else {
      errors.push(format!("JavaScript entry namespace `{ns}` not found in lowered program"));
      continue;
    };
    if !module.defs.contains_key(*def_name) {
      errors.push(format!(
        "JavaScript entry definition `{ns}/{def_name}` not found in lowered program"
      ));
    }
  }
  if !errors.is_empty() {
    return Err(errors);
  }
  let reachable = collect_reachable_typed_defs(program, entry_roots);
  let mut dynamic_audit_owners: HashSet<String> = HashSet::new();
  for (ns, def_name) in &reachable {
    if let Some(def) = program.modules.get(ns).and_then(|m| m.defs.get(def_name))
      && let Err(def_errors) = audit_typed_def_for_js(def, policy_allows_js_ffi)
    {
      if def_errors
        .iter()
        .any(|msg| msg.contains("static-core audit rejected expression with Dynamic type"))
      {
        dynamic_audit_owners.insert(format!("{ns}/{def_name}"));
      }
      errors.extend(def_errors);
    }
  }

  // Enforce independent CoreLint verification across the reachable JS program slice without
  // short-circuiting on audit errors so independent type mismatches surface in one pass.
  let mut reachable_modules: BTreeMap<Arc<str>, TypedModule> = BTreeMap::new();
  let mut reachable_externals = program.external_schemas.clone();
  for (ns, module) in &program.modules {
    let mut kept_defs = BTreeMap::new();
    for (def_name, def) in &module.defs {
      if reachable.contains(&(ns.clone(), def_name.clone())) {
        kept_defs.insert(def_name.clone(), def.clone());
      } else {
        let fallback_ty = match &def.kind {
          TypedDefKind::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
          TypedDefKind::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
          TypedDefKind::TraitDef(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
          _ => def.schema.clone(),
        };
        if !matches!(fallback_ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
          reachable_externals.entry((ns.clone(), def_name.clone())).or_insert(fallback_ty);
        }
      }
    }
    if !kept_defs.is_empty() {
      reachable_modules.insert(
        ns.clone(),
        TypedModule {
          namespace: ns.clone(),
          defs: kept_defs,
        },
      );
    }
  }
  let reachable_program = TypedProgram {
    modules: reachable_modules,
    external_schemas: reachable_externals,
  };
  let (_lint_report, lint_errors) = crate::typed_ir_lint::lint_typed_program_for_js(&reachable_program);
  for err in lint_errors {
    if err.kind == crate::typed_ir_lint::CoreLintErrorKind::DynamicLeakage
      && dynamic_audit_owners.contains(crate::typed_ir_lint::normalize_core_lint_owner(&err.owner))
    {
      continue;
    }
    errors.push(err.to_string());
  }
  if errors.is_empty() { Ok(()) } else { Err(errors) }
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
      TypedExprKind::ListLiteral { elements, .. }
      | TypedExprKind::TupleLiteral { elements }
      | TypedExprKind::SetLiteral { elements, .. } => elements.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::TupleNth { tuple, .. } => expr_contains(tuple, pred),
      TypedExprKind::MapLiteral { entries, .. } => entries.iter().any(|(k, v)| expr_contains(k, pred) || expr_contains(v, pred)),
      TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_contains(value, pred),
      TypedExprKind::AnyDowncast { boxed, .. } => expr_contains(boxed, pred),
      TypedExprKind::Lambda(f) => f.body.iter().any(|e| expr_contains(e, pred)),
      TypedExprKind::ResetRef { target, value } => expr_contains(target, pred) || expr_contains(value, pred),
      TypedExprKind::JsHostBoundary(op) => {
        let mut hit = false;
        op.for_each_child(|child| {
          if !hit && expr_contains(child, pred) {
            hit = true;
          }
        });
        hit
      }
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
                location: None,
              },
              TypedExpr {
                ty: Arc::new(CalcitTypeAnnotation::String),
                kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
                location: None,
              },
            ],
          },
          location: None,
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
          location: None,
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
    let program = TypedProgram {
      modules,
      ..Default::default()
    };
    let audit = audit_static_core_ir(&program);
    assert!(!audit.is_clean_static_core());
    assert!(audit.dynamic_expressions.iter().any(|o| o.starts_with("demo.bad/bad-dyn")));
    assert!(audit.dynamic_expressions.iter().any(|o| o.starts_with("demo.bad/bad-opaque")));
    assert_eq!(audit.opaque_expressions, vec!["demo.bad/bad-opaque".to_owned()]);
  }

  #[test]
  fn lowers_js_host_boundaries_and_separates_static_core_vs_js_target_audits() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-js-boundary)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.ffi/main!) (:mode :js) (:reload-fn 'demo.ffi/main!) (:target :node)
      :feature-policy $ {} (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.ffi
    %{} 'FileEntry
      :defs $ {}
        'PluginHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defexternal PluginHost (:target :node)
            :names $ {} (:apply-fn! |applyFn)
            :label 'String
            .apply-fn! $ Fn PluginHost JsCallable (-> Number)
          :examples $ []
          :schema $ quote Trait
        'make-raw-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-raw-host (tag-str) (raise |host-only)
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|(tagStr) => ({ label: tagStr, applyFn(fn) { return fn(7); } })")
          :schema $ quote $ Fn String (-> JsObject) (:features :js-ffi)
        'run-adapter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-adapter (raw-host raw-fn)
            let
                host $ js-cast raw-host PluginHost
                cb $ js-callable raw-fn
                upper $ .to-upper-case (js-string (.-label host))
                code-opt $ .char-code-at (js-string upper) 0
                code-num $ match code-opt
                  (:some n) n
                  (:none) 0
              &+ (.apply-fn! host cb) (&+ (&str:count upper) code-num)
          :examples $ []
          :schema $ quote $ Fn JsObject JsObject (-> Number) (:features :js-ffi)
        'pure-domain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pure-domain (xs)
            let
                mapped $ map xs $ fn (n) (&+ n 1)
                filtered $ filter mapped $ fn (n) (&> n 2)
              count filtered
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            pure-domain ([] 1 2 3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ffi
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.ffi",
      &["PluginHost", "make-raw-host", "run-adapter", "pure-domain", "main!"],
    );

    // Pure Static Core audit MUST reject `:js-ffi` definitions (`make-raw-host` and `run-adapter`).
    let static_audit = audit_static_core_ir(&ir);
    assert!(!static_audit.is_clean_static_core());
    assert!(static_audit.dynamic_expressions.is_empty(), "got: {static_audit:?}");
    assert!(static_audit.opaque_expressions.is_empty(), "got: {static_audit:?}");
    assert!(
      static_audit
        .js_host_boundary_expressions
        .iter()
        .any(|o| o == "demo.ffi/make-raw-host"),
      "expected make-raw-host in static audit findings, got: {static_audit:?}"
    );
    assert!(
      static_audit
        .js_host_boundary_expressions
        .iter()
        .any(|o| o == "demo.ffi/run-adapter"),
      "expected run-adapter in static audit findings, got: {static_audit:?}"
    );

    // Typed JS target audit MUST accept authorized `:js-ffi` adapters with zero Dynamic/Opaque.
    let js_audit = audit_typed_js_target_ir(&ir);
    assert!(
      js_audit.is_clean_static_core(),
      "expected clean typed JS target audit, got: {js_audit:?}"
    );

    // Verify an unauthorized `JsHostBoundary` inside a non-`:js-ffi` function is rejected by `audit_typed_js_target_ir`.
    let mut unauthorized = ir;
    let module = unauthorized.modules.get_mut("demo.ffi").expect("demo.ffi module");
    let pure_def = module.defs.get_mut("pure-domain").expect("pure-domain def");
    assert!(!pure_def.effects.js_ffi);
    pure_def.kind = TypedDefKind::Const(TypedExpr {
      ty: js_nullish_host_type(),
      kind: TypedExprKind::JsHostBoundary(TypedJsHostOp::Global {
        name: Arc::from("Math.PI"),
      }),
      location: None,
    });
    let bad_js_audit = audit_typed_js_target_ir(&unauthorized);
    assert!(!bad_js_audit.is_clean_static_core());
    assert_eq!(bad_js_audit.js_host_boundary_expressions, vec!["demo.ffi/pure-domain".to_owned()]);
  }

  #[test]
  fn lowers_defref_watches_heterogeneous_tuples_buffers_and_collections_cleanly() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |typed-ir-ref-collections)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.store/main!) (:mode :native) (:reload-fn 'demo.store/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.store
    %{} 'FileEntry
      :defs $ {}
        'Coord $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Coord (:x Number) (:y Number)
          :examples $ []
          :schema nil
        '*store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *store 0
          :examples $ []
          :schema nil
        '*history $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *history ([])
          :examples $ []
          :schema $ quote $ Ref (List Number)
        'make-entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-entry (tag-id score)
            [] tag-id score
          :examples $ []
          :schema $ quote $ Fn Tag Number (-> (Tuple Tag Number))
        'exercise! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn exercise! ()
            let
                _ $ add-watch! *store :audit $ fn (curr prev)
                  hint-fn $ Fn Number Number (-> Unit) (:features :state)
                  reset! *history (append (deref *history) (+ curr prev))
                  , &unit
                v1 $ swap! *store + 5
                _ $ remove-watch! *store :audit
                v2 $ swap! *store inc
                tup $ make-entry :ok v2
                tup-num $ nth tup 1
                grid $ &{} (Coord :x 1 :y 2) 10 (Coord :x 3 :y 4) 20
                hit $ match (.get grid (Coord :x 1 :y 2))
                  (:some n) n
                  (:none) 0
                utf8-buf $ .to-utf8-bytes |hi
                decoded-len $ match (.to-utf8 utf8-buf)
                  (:ok s) (.len s)
                  (:err _e) 0
                parsed $ match (&parse-float |3.5)
                  (:some f) (round f)
                  (:none) 0
              + v1 tup-num hit (.len (.keys grid)) decoded-len parsed (.len (.deref *history))
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (exercise!)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.store
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.store",
      &["Coord", "*store", "*history", "make-entry", "exercise!", "main!", "reload!"],
    );
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.is_clean_static_core(),
      "expected clean static-core IR for defref/watches/tuples/buffers/collections, got: {audit:?}"
    );
    let lint = crate::typed_ir_lint::verify_typed_program(&ir);
    assert!(lint.is_ok(), "expected Core Lint to pass cleanly, got: {lint:?}");

    let module = &ir.modules["demo.store"];
    let TypedDefKind::Function(make_entry_fn) = &module.defs["make-entry"].kind else {
      panic!("expected Function for make-entry");
    };
    assert!(
      make_entry_fn
        .body
        .iter()
        .any(|e| matches!(e.kind, TypedExprKind::TupleLiteral { .. })),
      "expected TupleLiteral in make-entry"
    );
  }

  #[test]
  fn function_composition_preserves_lexical_type_variables() {
    let identity = |name: &str, polymorphic: bool| {
      let variable: Arc<str> = Arc::from(name);
      let ty = Arc::new(CalcitTypeAnnotation::TypeVar(variable.clone()));
      CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(if polymorphic { vec![variable] } else { vec![] }),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![ty.clone()],
        return_type: ty,
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }
    };
    let rigid = identity("T", false);
    let poly = identity("U", true);
    let joined = compose_fn_map_signature(&rigid, &poly).resolve_to_fn().unwrap();
    assert_eq!(joined.arg_types, rigid.arg_types);
    assert_eq!(joined.return_type, rigid.return_type);
    assert!(joined.generics.is_empty());
    let polymorphic = compose_fn_map_signature(&identity("V", true), &poly).resolve_to_fn().unwrap();
    assert_eq!(polymorphic.arg_types, poly.arg_types);
    assert_eq!(polymorphic.return_type, poly.return_type);
    assert_eq!(polymorphic.generics, poly.generics);
  }

  #[test]
  fn coderabbit_pr3290_lowering_regressions() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |demo-cr3290)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.cr3290/main!) (:mode :native) (:reload-fn 'demo.cr3290/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.cr3290
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'Wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Wrapper (:pts (List Point))
          :examples $ []
          :schema $ quote EnumDef
        'GenWrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum GenWrapper (:generics T) (:point Point) (:other T)
          :examples $ []
          :schema $ quote EnumDef
        'WireRec $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WireRec (:id Number)
          :examples $ []
          :schema $ quote StructDef
        'pick-second $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-second (a b) b
          :examples $ []
          :schema $ quote $ Fn A B (-> B) (:generics A B)
        'make-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-id () (fn (x) x)
          :examples $ []
          :schema $ quote Dynamic
        'apply-unproved $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-unproved (xs) (apply pick-second xs)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Dynamic) (:open :reflect)
        'encode-wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-wrapper (w) (encode-map-as w Wrapper)
          :examples $ []
          :schema $ quote $ Fn Wrapper (-> Dynamic) (:open :decode)
        'encode-gen-wrapper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn encode-gen-wrapper (w) (encode-map-as w (GenWrapper Number))
          :examples $ []
          :schema $ quote $ Fn (GenWrapper Number) (-> Dynamic) (:open :decode)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cr3290
"#;

    let ir = compile_and_lower_snapshot(
      snapshot_text,
      "demo.cr3290",
      &[
        "Point",
        "Wrapper",
        "GenWrapper",
        "WireRec",
        "pick-second",
        "make-id",
        "apply-unproved",
        "encode-wrapper",
        "encode-gen-wrapper",
        "main!",
        "reload!",
      ],
    );
    let module = &ir.modules["demo.cr3290"];

    // 1. Escaping `(fn (x) x)` must not publish `Fn(Unit) -> Unit`.
    let TypedDefKind::Function(make_id_fn) = &module.defs["make-id"].kind else {
      panic!("expected Function for make-id");
    };
    let TypedExprKind::Lambda(id_lambda) = &make_id_fn.body[0].kind else {
      panic!("expected Lambda in make-id");
    };
    assert!(
      !matches!(id_lambda.params[0].ty.as_ref(), CalcitTypeAnnotation::Unit),
      "escaping identity lambda parameter must not be Unit: {:?}",
      id_lambda.params[0].ty
    );
    assert!(
      !matches!(id_lambda.return_ty.as_ref(), CalcitTypeAnnotation::Unit),
      "escaping identity lambda return must not be Unit: {:?}",
      id_lambda.return_ty
    );

    // 2. `apply` with unproved fixed arity must stay Dynamic rather than Never.
    let TypedDefKind::Function(apply_fn) = &module.defs["apply-unproved"].kind else {
      panic!("expected Function for apply-unproved");
    };
    assert!(
      matches!(apply_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::Dynamic),
      "expected Dynamic for unproved fixed-arity apply, got: {:?}",
      apply_fn.body[0].ty
    );

    // 3. `encode-map-as` on enum with `List<Point>` payload must not retain stale `EnumValue(Wrapper)`.
    let TypedDefKind::Function(enc_fn) = &module.defs["encode-wrapper"].kind else {
      panic!("expected Function for encode-wrapper");
    };
    assert!(
      !matches!(enc_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::EnumValue(_)),
      "transformed enum payload List<Point> must not retain nominal EnumValue(Wrapper): {:?}",
      enc_fn.body[0].ty
    );

    // 5. Generic enum `GenWrapper<Number>` with fixed transformed `:point Point` payload must NOT retain `Enum(GenWrapper, [Number])`.
    let TypedDefKind::Function(enc_gen_fn) = &module.defs["encode-gen-wrapper"].kind else {
      panic!("expected Function for encode-gen-wrapper");
    };
    assert!(
      !matches!(enc_gen_fn.body[0].ty.as_ref(), CalcitTypeAnnotation::Enum(_, _)),
      "generic enum with fixed transformed struct payload must not retain nominal Enum(GenWrapper, ...): {:?}",
      enc_gen_fn.body[0].ty
    );

    // 7. 32 nested eligible single-use `let` callables ending in `Dynamic` must complete in bounded linear time (not 2^32).
    let mut nested = Calcit::Local(CalcitLocal {
      idx: 999,
      sym: Arc::from("dyn_tail"),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.cr3290"),
        at_def: Arc::from("deep"),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    for depth in (0..32u16).rev() {
      let f_sym: Arc<str> = Arc::from(format!("f_{depth}"));
      let x_sym: Arc<str> = Arc::from(format!("x_{depth}"));
      let f_local = Calcit::Local(CalcitLocal {
        idx: 100 + depth,
        sym: f_sym,
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep"),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      });
      let x_local = Calcit::Local(CalcitLocal {
        idx: 200 + depth,
        sym: x_sym.clone(),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep"),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      });
      let fn_form = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
        Calcit::Symbol {
          sym: x_sym,
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.cr3290"),
            at_def: Arc::from("deep"),
          }),
          location: None,
        },
        Calcit::from(vec![x_local.clone()]),
        x_local,
      ]);
      let call_form = Calcit::from(vec![f_local.clone(), Calcit::Number(depth as f64)]);
      nested = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
        Calcit::from(vec![f_local, fn_form]),
        call_form,
        nested,
      ]);
    }
    let start = std::time::Instant::now();
    let _guard_ns = LoweringNsGuard::enter(&Arc::from("demo.cr3290"));
    let empty_compiled = program::CompiledProgram::default();
    let mut scope = HashMap::new();
    let lowered_deep = lower_expr(&nested, &mut scope, &empty_compiled);
    assert!(
      matches!(lowered_deep.ty.as_ref(), CalcitTypeAnnotation::Dynamic),
      "expected Dynamic tail type"
    );
    assert!(
      start.elapsed() < std::time::Duration::from_secs(2),
      "32 nested rejected speculative lets took {:?} (expected bounded non-exponential time)",
      start.elapsed()
    );

    // 9. 25-level shared `DataShapeGraph` DAG (`S0..S25`) must memoize acyclic nodes instead of traversing 2^25 times.
    let mut dag_nodes = vec![DataShapeNode::Number];
    for level in 1..=25usize {
      let prev = level - 1;
      let nom = Arc::new(CalcitStructDef {
        definition_ref: Some(Arc::from(format!("demo.cr3290/S{level}"))),
        name: EdnTag::from(format!("S{level}").as_str()),
        fields: Arc::new(vec![EdnTag::new("a"), EdnTag::new("b")]),
        declaration_fields: None,
        field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        field_defaults: Arc::new(vec![]),
        impls: vec![],
      });
      dag_nodes.push(DataShapeNode::Struct {
        nominal: nom,
        nominal_path: Some((Arc::from("demo.cr3290"), Arc::from(format!("S{level}")))),
        type_args: Arc::from([]),
        fields: vec![(EdnTag::new("a"), prev), (EdnTag::new("b"), prev)],
      });
    }
    let dag_graph = DataShapeGraph::from_nodes(25, dag_nodes).expect("valid S25 DAG");
    let dag_start = std::time::Instant::now();
    let dag_ret = infer_encoded_map_return_type(&dag_graph);
    assert!(
      matches!(dag_ret.as_ref(), CalcitTypeAnnotation::Map(_, _)),
      "expected Map return type for S25 DAG, got: {dag_ret:?}"
    );
    assert!(
      dag_start.elapsed() < std::time::Duration::from_millis(500),
      "S25 shared shape DAG took {:?} (expected memoized O(N) time)",
      dag_start.elapsed()
    );

    // 10. Nested initializer previews must remain bounded whether the locals are used or unused.
    for used in [false, true] {
      let mut nested_init = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
        Calcit::Symbol {
          sym: Arc::from("leaf_fn"),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.cr3290"),
            at_def: Arc::from("deep_init"),
          }),
          location: None,
        },
        Calcit::from(vec![]),
        Calcit::Number(0.0),
      ]);
      for depth in (0..32u16).rev() {
        let g_local = Calcit::Local(CalcitLocal {
          idx: 300 + depth,
          sym: Arc::from(format!("unused_g_{depth}")),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.cr3290"),
            at_def: Arc::from("deep_init"),
          }),
          location: None,
          type_info: DYNAMIC_TYPE.clone(),
        });
        let p_local = Calcit::Local(CalcitLocal {
          idx: 400 + depth,
          sym: Arc::from(format!("p_{depth}")),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.cr3290"),
            at_def: Arc::from("deep_init"),
          }),
          location: None,
          type_info: DYNAMIC_TYPE.clone(),
        });
        let let_inside_lambda = Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
          Calcit::from(vec![g_local.clone(), nested_init]),
          if used { Calcit::from(vec![g_local]) } else { p_local.clone() },
        ]);
        nested_init = Calcit::from(vec![
          Calcit::Syntax(CalcitSyntax::Defn, Arc::from("demo.cr3290")),
          Calcit::Symbol {
            sym: Arc::from(format!("lam_{depth}")),
            info: Arc::new(crate::calcit::CalcitSymbolInfo {
              at_ns: Arc::from("demo.cr3290"),
              at_def: Arc::from("deep_init"),
            }),
            location: None,
          },
          Calcit::from(if used { vec![] } else { vec![p_local] }),
          let_inside_lambda,
        ]);
      }
      let outer_binding = Calcit::Local(CalcitLocal {
        idx: 500,
        sym: Arc::from("top"),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("demo.cr3290"),
          at_def: Arc::from("deep_init"),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      });
      let outer_let = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("demo.cr3290")),
        Calcit::from(vec![outer_binding.clone(), nested_init]),
        if used {
          Calcit::from(vec![outer_binding])
        } else {
          Calcit::Number(42.0)
        },
      ]);
      let _fresh_guard = LoweringNsGuard::enter(&Arc::from("demo.cr3290.unused"));
      let init_start = std::time::Instant::now();
      let mut init_scope = HashMap::new();
      let _ = lower_expr(&outer_let, &mut init_scope, &empty_compiled);
      assert!(
        init_start.elapsed() < std::time::Duration::from_secs(2),
        "32 nested initializer lets (used={used}) took {:?}",
        init_start.elapsed()
      );
    }

    // 11. Shared `DataShapeGraph` DAG with nested `Tuple([S(i+1), S(i+1)])` fields must check `is_dynamic_expr_type` in O(N).
    let mut tuple_dag_nodes = Vec::new();
    for i in 0..25usize {
      let child_struct = 2 * i + 2;
      let tup_node = 2 * i + 1;
      let s_def = Arc::new(CalcitStructDef {
        definition_ref: Some(Arc::from(format!("demo.cr3290/TupDagS{i}"))),
        name: EdnTag::from(format!("TupDagS{i}").as_str()),
        fields: Arc::new(vec![EdnTag::new("pair")]),
        declaration_fields: None,
        field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        field_defaults: Arc::new(vec![]),
        impls: vec![],
      });
      tuple_dag_nodes.push(DataShapeNode::Struct {
        nominal: s_def,
        nominal_path: Some((Arc::from("demo.cr3290"), Arc::from(format!("TupDagS{i}")))),
        type_args: Arc::from([]),
        fields: vec![(EdnTag::new("pair"), tup_node)],
      });
      tuple_dag_nodes.push(DataShapeNode::Tuple(vec![child_struct, child_struct]));
    }
    let leaf_def = Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("demo.cr3290/TupDagLeaf")),
      name: EdnTag::new("TupDagLeaf"),
      fields: Arc::new(vec![EdnTag::new("n")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      field_defaults: Arc::new(vec![]),
      impls: vec![],
    });
    let num_leaf_idx = tuple_dag_nodes.len() + 1;
    tuple_dag_nodes.push(DataShapeNode::Struct {
      nominal: leaf_def,
      nominal_path: Some((Arc::from("demo.cr3290"), Arc::from("TupDagLeaf"))),
      type_args: Arc::from([]),
      fields: vec![(EdnTag::new("n"), num_leaf_idx)],
    });
    tuple_dag_nodes.push(DataShapeNode::Number);
    let tuple_dag_graph = DataShapeGraph::from_nodes(0, tuple_dag_nodes).expect("valid TupDagS25 DAG");
    let tuple_dag_start = std::time::Instant::now();
    let tuple_dag_ty = infer_encoded_map_return_type(&tuple_dag_graph);
    assert!(
      tuple_dag_start.elapsed() < std::time::Duration::from_secs(1),
      "25-level shared Tuple DataShapeGraph DAG took {:?}",
      tuple_dag_start.elapsed()
    );
    assert!(!is_dynamic_expr_type(&tuple_dag_ty));

    // 12. Lexical `f: Fn('T) -> 'T` composed with generic `identity: Fn<'T>('T) -> 'T` must NOT generalize enclosing `'T`.
    let _gen_guard = LoweringGenericsGuard::enter(&[Arc::from("T")]);
    let lex_f_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let id_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let raw_lex_f = Calcit::Local(CalcitLocal {
      idx: 11,
      sym: Arc::from("f"),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.cr3290"),
        at_def: Arc::from("comp"),
      }),
      location: None,
      type_info: lex_f_ty.clone(),
    });
    let mut f_expr = TypedExpr {
      ty: lex_f_ty.clone(),
      kind: TypedExprKind::Local {
        sym: Arc::from("f"),
        idx: 11,
      },
      location: None,
    };
    let mut comp_scope = HashMap::new();
    comp_scope.insert((Arc::from("f"), 11), lex_f_ty);
    specialize_fn_map_left_callback(&raw_lex_f, &mut f_expr, &id_sig, None, &mut comp_scope, &empty_compiled);
    let CalcitTypeAnnotation::Fn(after_f_sig) = f_expr.ty.as_ref() else {
      panic!("expected Fn type for lexical f");
    };
    assert!(
      after_f_sig.generics.is_empty(),
      "enclosing rigid `'T` on lexical `f` must not be quantified by right-hand `identity`: {:?}",
      after_f_sig.generics
    );
  }

  #[test]
  fn try_coerce_map_literal_to_union_rejects_mismatched_nested_list_elements() {
    let list_num = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
    let map_member = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), list_num));
    let union_def = Arc::new(crate::calcit::CalcitUnionDef::new(
      EdnTag::new("Payload"),
      vec![branch_join_member_to_calcit(&map_member), Calcit::tag("string")],
    ));
    let union_ty = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(union_def))));

    let bad_inner_list = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
      kind: TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::String),
        elements: vec![TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
          location: None,
        }],
      },
      location: None,
    };
    let mut bad_map = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
      )),
      kind: TypedExprKind::MapLiteral {
        key_ty: Arc::new(CalcitTypeAnnotation::Tag),
        val_ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
        entries: vec![(
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tag),
            kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("items"))),
            location: None,
          },
          bad_inner_list,
        )],
      },
      location: None,
    };
    try_coerce_map_literal_to_union(&mut bad_map, &union_ty);
    assert_eq!(
      bad_map.ty,
      Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String))),
      )),
      "unsound inner string list must not be coerced to Map Tag (List Number)"
    );

    let empty_inner_list = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      kind: TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::Never),
        elements: vec![],
      },
      location: None,
    };
    let mut valid_map = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      )),
      kind: TypedExprKind::MapLiteral {
        key_ty: Arc::new(CalcitTypeAnnotation::Tag),
        val_ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
        entries: vec![(
          TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Tag),
            kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("items"))),
            location: None,
          },
          empty_inner_list,
        )],
      },
      location: None,
    };
    try_coerce_map_literal_to_union(&mut valid_map, &union_ty);
    assert_eq!(valid_map.ty, map_member);
  }

  #[test]
  fn infer_map_val_type_preserves_struct_def_entries_via_family_marker() {
    let struct_def = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Widget"), vec![]).with_definition_ref("demo", "Widget"));
    let entries = vec![
      (
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("type"))),
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::StructDef(struct_def.clone())),
          kind: TypedExprKind::TypeValue(TypedTypeValue::StructDef(struct_def)),
          location: None,
        },
      ),
      (
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Tag),
          kind: TypedExprKind::Literal(TypedLiteral::Tag(EdnTag::new("id"))),
          location: None,
        },
        TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
          location: None,
        },
      ),
    ];
    let inferred = infer_map_val_type(&entries, &Arc::new(CalcitTypeAnnotation::Tag));
    let CalcitTypeAnnotation::Custom(c) = inferred.as_ref() else {
      panic!("expected BranchJoin union, got {inferred:?}");
    };
    let Calcit::UnionDef(u) = c.as_ref() else {
      panic!("expected UnionDef");
    };
    let members = u.members();
    assert!(
      entries[0].1.ty.as_ref().is_proven_for(members[0].as_ref()),
      "StructDef entry must remain proven for reparsed union member {members:?}"
    );
  }

  #[test]
  fn lookup_trait_method_return_type_binds_receiver_payload_before_empty_list_fallback() {
    let opt_param = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
    ));
    let fn_sig = CalcitFnTypeAnnotation {
      generics: Arc::new(vec![Arc::from("T")]),
      arg_types: vec![opt_param, Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))],
      return_type: Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      where_bounds: Arc::new(vec![]),
      open_reason: Default::default(),
      guard: None,
      runtime_arity: None,
      cases: Default::default(),
      features: Arc::new(HashSet::new()),
    };
    let trait_def = CalcitTrait::new(
      EdnTag::new("OptionOps"),
      vec![EdnTag::new("unwrap-or")],
      vec![Arc::new(CalcitTypeAnnotation::Fn(Arc::new(fn_sig)))],
    )
    .with_definition_ref("calcit.core", "OptionOps");

    let list_num = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)));
    let recv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![list_num.clone()]),
    ));
    let empty_list_arg = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never))),
      kind: TypedExprKind::ListLiteral {
        elem_ty: Arc::new(CalcitTypeAnnotation::Never),
        elements: vec![],
      },
      location: None,
    };
    let ret = lookup_trait_method_return_type_with_args(&trait_def, "unwrap-or", &recv_ty, &[empty_list_arg])
      .expect("inferred unwrap-or return type");
    assert_eq!(ret, list_num);

    let none_recv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Never)]),
    ));
    let fallback_num_arg = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
      location: None,
    };
    let none_ret = lookup_trait_method_return_type_with_args(&trait_def, "unwrap-or", &none_recv_ty, &[fallback_num_arg])
      .expect("inferred unwrap-or return type from fallback arg");
    assert_eq!(none_ret, Arc::new(CalcitTypeAnnotation::Number));
  }

  #[test]
  fn branch_join_preserves_named_union_member_alternatives() {
    let map_member = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let named_union = Arc::new(
      crate::calcit::CalcitUnionDef::new(
        EdnTag::new("Payload"),
        vec![branch_join_member_to_calcit(&map_member), Calcit::tag("string")],
      )
      .with_definition_ref("demo", "Payload"),
    );
    let named_union_ty = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::UnionDef(named_union))));
    let handler_ty = Arc::new(CalcitTypeAnnotation::Number);

    let mut join_forms = Vec::new();
    extend_branch_join_member_forms(&named_union_ty, &mut join_forms);
    extend_branch_join_member_forms(&handler_ty, &mut join_forms);
    let joined_union = crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), join_forms);
    let members = joined_union.members();
    assert_eq!(members.len(), 3);
    assert!(members.iter().any(|m| map_member.as_ref().is_proven_for(m.as_ref())));
    assert!(members.iter().any(|m| CalcitTypeAnnotation::String.is_proven_for(m.as_ref())));
    assert!(members.iter().any(|m| CalcitTypeAnnotation::Number.is_proven_for(m.as_ref())));

    let nested_form = branch_join_member_to_calcit(&named_union_ty);
    let reparsed_nested = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&nested_form, &[]);
    assert_eq!(
      reparsed_nested,
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("demo/Payload"), Arc::new(vec![])))
    );
  }

  #[test]
  fn statement_position_coerces_heterogeneous_branches_but_tail_unit_keeps_mismatch() {
    let make_heterogeneous_if = || TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi"))),
          location: None,
        }),
      },
      location: None,
    };

    // Non-tail statement-position heterogeneous `if` in a body sequence coerces to `Unit`.
    let mut stmts = vec![
      make_heterogeneous_if(),
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(42.0)),
        location: None,
      },
    ];
    coerce_non_tail_statements_to_unit(&mut stmts);
    assert_eq!(stmts[0].ty.as_ref(), &CalcitTypeAnnotation::Unit);
    if let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &stmts[0].kind
    {
      assert_eq!(then_branch.ty.as_ref(), &CalcitTypeAnnotation::Unit);
      assert_eq!(else_branch.ty.as_ref(), &CalcitTypeAnnotation::Unit);
    } else {
      panic!("expected coerced If statement");
    }

    // Nested discarded `If` whose children both coerce from identical non-Unit types to `Unit`
    // must refresh the enclosing `If` type to `Unit`.
    let make_wrapped_list_if = || TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
      kind: TypedExprKind::If {
        cond: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Bool),
          kind: TypedExprKind::Literal(TypedLiteral::Bool(true)),
          location: None,
        }),
        then_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::Number),
          kind: TypedExprKind::Literal(TypedLiteral::Number(1.0)),
          location: None,
        }),
        else_branch: Box::new(TypedExpr {
          ty: Arc::new(CalcitTypeAnnotation::String),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("x"))),
          location: None,
        }),
      },
      location: None,
    };
    let mut nested_stmts = vec![
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
        kind: TypedExprKind::If {
          cond: Box::new(TypedExpr {
            ty: Arc::new(CalcitTypeAnnotation::Bool),
            kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
            location: None,
          }),
          then_branch: Box::new(make_wrapped_list_if()),
          else_branch: Box::new(make_wrapped_list_if()),
        },
        location: None,
      },
      TypedExpr {
        ty: Arc::new(CalcitTypeAnnotation::Number),
        kind: TypedExprKind::Literal(TypedLiteral::Number(9.0)),
        location: None,
      },
    ];
    coerce_non_tail_statements_to_unit(&mut nested_stmts);
    assert_eq!(nested_stmts[0].ty.as_ref(), &CalcitTypeAnnotation::Unit);

    // Tail-position heterogeneous `if` expected to return `Unit` must NOT be silently coerced to `Unit`.
    let mut tail_if = make_heterogeneous_if();
    coerce_expr_to_expected_type(&mut tail_if, &Arc::new(CalcitTypeAnnotation::Unit));
    assert!(
      matches!(tail_if.ty.as_ref(), CalcitTypeAnnotation::Dynamic),
      "tail-position heterogeneous `if` must remain uncoerced so CoreLint rejects it, got {:?}",
      tail_if.ty
    );

    // Specialized `map` callback with a non-tail discarded heterogeneous `if` must coerce cleanly and pass CoreLint.
    let cb_snapshot = r#"{} (:package |cb-stmt-coerce)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs $ assert-type ([] 1 2 3) (List Number)
              map xs $ fn (n)
                if (> n 1) 10 |s
                &+ n 1
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
    let _guard = crate::program::lock_program_test_state();
    let edn = cirru_edn::parse(cb_snapshot).expect("parse callback snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load callback snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
    {
      let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
      *prgm = crate::program::extract_program_data(&snap).expect("extract program");
    }
    let warnings = std::cell::RefCell::new(vec![]);
    let call_stack = crate::call_stack::CallStackList::default();
    let res = {
      crate::runner::preprocess::ensure_ns_def_compiled("demo.main", "main!", &warnings, &call_stack).expect("compile main!");
      let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
      let ns_set = HashSet::from(["demo.main".to_owned()]);
      let typed = lower_compiled_program(&compiled, Some(&ns_set)).expect("lower typed");
      crate::typed_ir_lint::verify_typed_program(&typed)
    };
    *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;
    let lint_report = res.expect("specialized map callback with discarded heterogeneous if must verify cleanly");
    assert!(lint_report.functions_checked >= 1);
  }

  #[test]
  fn lowers_try_js_sync_and_async_with_result_type() {
    let snapshot = r#"{} (:package |try-js-typed-ir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :js) (:reload-fn 'demo.main/main!) (:target :node)
      :feature-policy $ {} (:dynamic :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'make-promise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-promise ()
            unsafe-coerce (calcit.js/&raw-code "|Promise.resolve(7)") JsObject
          :examples $ []
          :ffi $ {} (:target :node)
            :js $ {} (:inline "|() => Promise.resolve(7)")
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi)
        'sync-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sync-read ()
            try-js 42
          :examples $ []
          :schema $ quote $ Fn (-> (Result Number String)) (:features :js-ffi)
        'async-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn async-read ()
            try-js
              calcit.js/js-await $ make-promise
          :examples $ []
          :schema $ quote $ Fn (-> (Result JsObject String)) (:async) (:features :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                _ sync-read
                _ async-read
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
"#;
    let _guard = crate::program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot).expect("parse try-js snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load try-js snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
    {
      let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
      *prgm = crate::program::extract_program_data(&snap).expect("extract program");
    }
    let warnings = std::cell::RefCell::new(vec![]);
    let call_stack = crate::call_stack::CallStackList::default();
    let typed_result = (|| -> Result<TypedProgram, String> {
      crate::runner::preprocess::ensure_ns_def_compiled("demo.main", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
      let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
      let ns_set = HashSet::from(["demo.main".to_owned()]);
      lower_compiled_program(&compiled, Some(&ns_set))
    })();
    *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

    let typed = typed_result.expect("lower try-js typed program");
    let demo = typed.modules.get("demo.main").expect("demo.main module");
    let sync_def = demo.defs.get("sync-read").expect("sync-read def");
    let TypedDefKind::Function(sync_fn) = &sync_def.kind else {
      panic!("expected function def");
    };
    assert!(!sync_fn.is_async);
    assert!(matches!(
      &sync_fn.body[0].kind,
      TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs { is_async: false, .. })
    ));

    let async_def = demo.defs.get("async-read").expect("async-read def");
    let TypedDefKind::Function(async_fn) = &async_def.kind else {
      panic!("expected function def");
    };
    assert!(async_fn.is_async);
    assert!(matches!(
      &async_fn.body[0].kind,
      TypedExprKind::JsHostBoundary(TypedJsHostOp::TryJs { is_async: true, .. })
    ));

    let (_lint_report, js_errs) = crate::typed_ir_lint::lint_typed_program_for_js(&typed);
    assert!(
      js_errs.is_empty(),
      "JS target CoreLint must accept sync and async try-js, got: {js_errs:?}"
    );
  }

  #[test]
  fn audit_and_validate_report_exact_coords_specific_labels_and_multiple_errors() {
    let snapshot = r#"{} (:package |diag-coords-unit)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.diag/main!) (:mode :js) (:reload-fn 'demo.diag/main!) (:target :node)
      :feature-policy $ {} (:io :error) (:js-ffi :error)
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.diag $ %{} 'FileEntry
      :defs $ {}
        'multi-dyn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn multi-dyn (flag text)
            let
                chosen $ if flag (js/JSON.stringify text) |fallback
                mixed $ &{} (if flag :a :b) (ref 1) :c :two
              if (<= (&map:count mixed) 2) &unit &unit
          :examples $ []
          :schema $ quote $ Fn Bool String (-> Unit) (:features :io :js-ffi)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            multi-dyn true |hello
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.diag
"#;
    let _guard = crate::program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot).expect("parse diag snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load diag snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let prev = crate::program::PROGRAM_CODE_DATA.read().expect("read program").clone();
    {
      let mut prgm = crate::program::PROGRAM_CODE_DATA.write().expect("write program");
      *prgm = crate::program::extract_program_data(&snap).expect("extract program");
    }
    let warnings = std::cell::RefCell::new(vec![]);
    let call_stack = crate::call_stack::CallStackList::default();
    let typed_result = (|| -> Result<TypedProgram, String> {
      crate::runner::preprocess::ensure_ns_def_compiled("demo.diag", "main!", &warnings, &call_stack).map_err(|err| err.msg)?;
      let compiled = crate::program::clone_compiled_program_snapshot().expect("clone compiled");
      let ns_set = HashSet::from(["demo.diag".to_owned()]);
      lower_compiled_program(&compiled, Some(&ns_set))
    })();
    *crate::program::PROGRAM_CODE_DATA.write().expect("restore program") = prev;

    let mut typed = typed_result.expect("lower diag typed program");
    let demo = typed.modules.get("demo.diag").expect("demo.diag module");
    let multi_def = demo.defs.get("multi-dyn").expect("multi-dyn def");

    let errs = audit_typed_def_for_js(multi_def, false).expect_err("multi-dyn must report dynamic errors");
    assert_eq!(
      errs.len(),
      3,
      "expected 3 distinct dynamic sites (without outer let wrapper): {errs:?}"
    );
    for err in &errs {
      assert!(err.contains(" @"), "expected @coord in audit error: {err}");
      assert!(!err.contains("[expr `dynamic`]"), "unexpected generic [expr `dynamic`] in: {err}");
      assert!(!err.contains("[let "), "unexpected outer let wrapper duplicate in: {err}");
    }
    assert!(
      errs.iter().any(|e| e.contains("if (then:")),
      "expected specific `if` label in errors: {errs:?}"
    );
    assert!(
      errs.iter().any(|e| e.contains("map (2 entries")),
      "expected specific `map` label in errors: {errs:?}"
    );

    // Inject an independent reachable CoreLint TypeMismatch on `main!` alongside `multi-dyn`
    // and verify `validate_reachable_typed_js_target` surfaces BOTH without short-circuiting.
    let mut injected_loc = crate::calcit::NodeLocation::new(Arc::from("demo.diag"), Arc::from("main!"), Arc::from(vec![3, 1]));
    let bad_call = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Number),
      kind: TypedExprKind::CallDirect {
        callee_ns: Arc::from("demo.diag"),
        callee_def: Arc::from("multi-dyn"),
        args: vec![
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::Number),
            TypedExprKind::Literal(TypedLiteral::Number(1.0)),
          ),
          TypedExpr::new(
            Arc::new(CalcitTypeAnnotation::String),
            TypedExprKind::Literal(TypedLiteral::Str(Arc::from("hi"))),
          ),
        ],
      },
      location: Some(Arc::new(injected_loc.clone())),
    };
    let main_def = typed.modules.get_mut("demo.diag").unwrap().defs.get_mut("main!").unwrap();
    if let TypedDefKind::Function(ref mut f) = main_def.kind {
      f.body = vec![bad_call];
    }
    injected_loc.coord = Arc::from(vec![3, 1]);
    let combined_errs = validate_reachable_typed_js_target(&typed, &[("demo.diag", "main!")])
      .expect_err("must report both audit dynamic errors and independent CoreLint error");
    assert!(
      combined_errs.iter().any(|e| e.contains("demo.diag/multi-dyn") && e.contains(" @")),
      "missing dynamic audit error with coord: {combined_errs:?}"
    );
    assert!(
      combined_errs.iter().any(|e| e.contains("demo.diag/main! @3.1 [type-mismatch]")),
      "missing CoreLint TypeMismatch error with @3.1 coord in same pass: {combined_errs:?}"
    );
  }

  #[test]
  fn extract_expr_location_falls_back_to_arguments_when_method_receiver_is_unlocated() {
    let call_node = Calcit::List(Arc::new(CalcitList::from(
      &[
        Calcit::Method(Arc::from("append"), crate::calcit::MethodKind::Invoke(DYNAMIC_TYPE.clone())),
        Calcit::Number(1.0),
        Calcit::Local(CalcitLocal {
          idx: 0,
          sym: Arc::from("x"),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: Arc::from("demo.loc"),
            at_def: Arc::from("f"),
          }),
          location: Some(Arc::new(vec![2, 1, 2])),
          type_info: Arc::new(CalcitTypeAnnotation::Number),
        }),
      ][..],
    )));
    let loc = extract_expr_location(&call_node).expect("should fall back to located argument at index 2");
    assert_eq!(loc.coord.as_ref(), &[2, 1]);
  }

  #[test]
  fn audit_ignores_empty_coord_location_when_inheriting_nearest_ancestor() {
    let outer_loc = Arc::new(crate::calcit::NodeLocation::new(
      Arc::from("demo.empty"),
      Arc::from("f"),
      Arc::from(vec![1, 2]),
    ));
    let empty_loc = Arc::new(crate::calcit::NodeLocation::new(
      Arc::from("demo.empty"),
      Arc::from("f"),
      Arc::from(vec![]),
    ));
    let unlocated_dyn = TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Local {
        sym: Arc::from("raw"),
        idx: 0,
      },
      location: None,
    };
    let inner_do = TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Do(vec![unlocated_dyn]),
      location: Some(empty_loc),
    };
    let outer_do = TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Do(vec![inner_do]),
      location: Some(outer_loc),
    };
    let program = TypedProgram {
      modules: BTreeMap::from([(
        Arc::from("demo.empty"),
        TypedModule {
          namespace: Arc::from("demo.empty"),
          defs: BTreeMap::from([(
            Arc::from("f"),
            TypedDef {
              ns: Arc::from("demo.empty"),
              name: Arc::from("f"),
              effects: TypedEffects::default(),
              schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
                open_reason: Default::default(),
                cases: Default::default(),
                guard: None,
                runtime_arity: None,
                generics: Arc::new(vec![]),
                where_bounds: Arc::new(vec![]),
                arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
                return_type: Arc::new(CalcitTypeAnnotation::Number),
                fn_kind: crate::calcit::SchemaKind::Fn,
                rest_type: None,
                features: Default::default(),
              }))),
              kind: TypedDefKind::Function(TypedFn {
                params: vec![TypedParam {
                  sym: Arc::from("raw"),
                  idx: 0,
                  ty: Arc::new(CalcitTypeAnnotation::Number),
                }],
                rest_param: None,
                return_ty: Arc::new(CalcitTypeAnnotation::Number),
                is_async: false,
                export_kind: TypedExportKind::Normal,
                body: vec![outer_do],
              }),
            },
          )]),
        },
      )]),
      external_schemas: BTreeMap::new(),
    };

    let audit = audit_typed_js_target_ir(&program);
    assert!(
      audit.dynamic_expressions.iter().any(|s| s.contains(" ~@1.2 ")),
      "expected empty inner coord not to erase outer ~@1.2: {:?}",
      audit.dynamic_expressions
    );
  }

  #[test]
  fn validate_reachable_js_target_dedups_lambda_dynamic_leakage_while_keeping_type_mismatch() {
    let lambda_expr = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![Arc::new(CalcitTypeAnnotation::Number)],
        return_type: Arc::new(CalcitTypeAnnotation::Number),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Default::default(),
      }))),
      kind: TypedExprKind::Lambda(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("x"),
          idx: 0,
          ty: Arc::new(CalcitTypeAnnotation::Number),
        }],
        rest_param: None,
        return_ty: Arc::new(CalcitTypeAnnotation::Number),
        is_async: false,
        export_kind: TypedExportKind::Normal,
        body: vec![TypedExpr {
          ty: DYNAMIC_TYPE.clone(),
          kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("wrong-and-dyn"))),
          location: Some(Arc::new(crate::calcit::NodeLocation::new(
            Arc::from("demo.dedup"),
            Arc::from("main!"),
            Arc::from(vec![2, 1]),
          ))),
        }],
      }),
      location: None,
    };
    let bad_ret_call = TypedExpr {
      ty: Arc::new(CalcitTypeAnnotation::String),
      kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from("not-a-number"))),
      location: Some(Arc::new(crate::calcit::NodeLocation::new(
        Arc::from("demo.dedup"),
        Arc::from("main!"),
        Arc::from(vec![3]),
      ))),
    };
    let fn_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(crate::calcit::CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: crate::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Default::default(),
    })));
    let program = TypedProgram {
      modules: BTreeMap::from([(
        Arc::from("demo.dedup"),
        TypedModule {
          namespace: Arc::from("demo.dedup"),
          defs: BTreeMap::from([(
            Arc::from("main!"),
            TypedDef {
              ns: Arc::from("demo.dedup"),
              name: Arc::from("main!"),
              effects: TypedEffects::default(),
              schema: fn_schema,
              kind: TypedDefKind::Function(TypedFn {
                params: vec![],
                rest_param: None,
                return_ty: Arc::new(CalcitTypeAnnotation::Number),
                is_async: false,
                export_kind: TypedExportKind::Normal,
                body: vec![lambda_expr, bad_ret_call],
              }),
            },
          )]),
        },
      )]),
      external_schemas: BTreeMap::new(),
    };

    let errs = validate_reachable_typed_js_target(&program, &[("demo.dedup", "main!")])
      .expect_err("must report audit error and independent TypeMismatch");
    assert!(
      errs
        .iter()
        .any(|e| e.contains("static-core audit rejected expression with Dynamic type")),
      "missing dynamic audit error: {errs:?}"
    );
    assert!(
      !errs.iter().any(|e| e.contains("[dynamic-leakage]")),
      "nested `<lambda>` dynamic-leakage duplicate should be suppressed: {errs:?}"
    );
    assert!(
      errs.iter().any(|e| e.contains("[type-mismatch]")),
      "independent TypeMismatch error must still be preserved: {errs:?}"
    );
  }

  #[test]
  fn if_with_equal_map_branches_keeps_the_branch_type_under_a_declared_nested_union() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |demo-equal-branch)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.eq/main!) (:mode :native) (:reload-fn 'demo.eq/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.eq
    %{} 'FileEntry
      :defs $ {}
        'ReplyField $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ReplyField Number String (Map String String)
          :examples $ []
          :schema $ quote UnionDef
        'Reply $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Reply (Map Tag demo.eq/ReplyField) String
          :examples $ []
          :schema $ quote UnionDef
        'pick $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick (ok)
            if ok
              {} (:code 200) (:body |ok)
              {} (:code 200) (:body |ok)
          :examples $ []
          :schema $ quote $ Fn Bool (-> demo.eq/Reply)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (pick true) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.eq
"#;
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.eq", &["ReplyField", "Reply", "pick", "main!"]);
    let TypedDefKind::Function(pick_fn) = &ir.modules["demo.eq"].defs["pick"].kind else {
      panic!("expected Function for pick");
    };
    let TypedExprKind::If {
      then_branch, else_branch, ..
    } = &pick_fn.body[0].kind
    else {
      panic!("expected If as the body of pick, got {:?}", pick_fn.body[0].kind);
    };
    assert_eq!(then_branch.ty, else_branch.ty, "the two literal branches synthesize the same type");
    assert_eq!(
      pick_fn.body[0].ty, then_branch.ty,
      "equal branches must keep their own type rather than being widened to the declared union"
    );
  }

  #[test]
  fn bidirectional_hof_loop_and_union_narrowing_lower_to_closed_typed_ir() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |demo-bidir)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.bidir/main!) (:mode :native) (:reload-fn 'demo.bidir/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.bidir
    %{} 'FileEntry
      :defs $ {}
        'Cells $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Cells String (List Number)
          :examples $ []
          :schema $ quote UnionDef
        'pipeline-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pipeline-map ()
            -> ({} (:a 1) (:b 2) (:c 3))
              filter $ fn (pair) (> (nth pair 1) 1)
              map $ fn (pair) ([] (nth pair 0) (* (nth pair 1) 10))
              foldl 0 $ fn (acc pair) (+ acc (nth pair 1))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'fold-empty-seeds $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fold-empty-seeds ()
            let
                xs $ foldl ([] 1 2 3) ([]) (fn (acc x) (conj acc (* x 2)))
                mp $ foldl ([] :a :b) ({}) (fn (acc k) (assoc acc k 1))
                st $ foldl ([] 1 2) (#{}) (fn (acc x) (include acc x))
                opt $ foldl ([] 1 2) (Option :none) (fn (_acc x) (Option :some x))
              + (+ (count xs) (count mp)) (+ (count st) (match opt ((:some v) v) ((:none) 0)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'loop-empty-accumulators $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn loop-empty-accumulators ()
            let
                xs $ loop ((i 0) (acc ([])))
                  if (>= i 3) acc
                    let ((sum (foldl acc 0 (fn (s x) (+ s x)))))
                      recur (+ i 1) (conj acc (+ i sum))
                st $ loop ((i 0) (acc (#{})))
                  if (>= i 3) acc
                    recur (+ i 1) (include acc i)
                opt $ loop ((i 0) (found (Option :none)))
                  if (>= i 3) found
                    recur (+ i 1) (Option :some i)
              + (+ (count xs) (count st)) (match opt ((:some v) v) ((:none) 0))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'union-scrutinee-narrowing $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn union-scrutinee-narrowing (x)
            match x
              (String) (count x)
              _ $ foldl x 0 (fn (a b) (+ a b))
          :examples $ []
          :schema $ quote $ Fn demo.bidir/Cells (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            pipeline-map
            fold-empty-seeds
            loop-empty-accumulators
            union-scrutinee-narrowing ([] 1 2 3)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.bidir
"#;
    let defs = [
      "Cells",
      "pipeline-map",
      "fold-empty-seeds",
      "loop-empty-accumulators",
      "union-scrutinee-narrowing",
      "main!",
    ];
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.bidir", &defs);
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.dynamic_expressions.is_empty() && audit.opaque_expressions.is_empty(),
      "bidirectional HOF, loop empty-accumulator, and defunion narrowing defs must lower with zero Dynamic/Opaque issues, got dynamic={:?} opaque={:?}",
      audit.dynamic_expressions,
      audit.opaque_expressions
    );
  }

  #[test]
  fn map_generic_tuple_pair_callback_infers_tuple_not_list_dynamic() {
    let _guard = program::lock_program_test_state();
    let snapshot_text = r#"{} (:package |demo-map-tuple)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.mt/main!) (:mode :js) (:reload-fn 'demo.mt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.mt
    %{} 'FileEntry
      :defs $ {}
        'key->str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn key->str (k) |k
          :examples $ []
          :schema $ quote $ Fn Key (-> String) (:generics Key)
        'consume-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume-pairs (xs) (count xs)
          :examples $ []
          :schema $ quote $ Fn (List Pair) (-> Number) (:generics Pair)
        'remap-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn remap-pairs (child-pairs)
            consume-pairs $ map child-pairs $ fn (pair)
              let[] (key child) pair $ [] (key->str key) child
          :examples $ []
          :schema $ quote $ Fn (List (Tuple Key Child)) (-> Number) (:generics Key Child)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            remap-pairs $ assert-type ([] ([] :a 1) ([] :b 2)) (List (Tuple Tag Number))
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.mt
"#;
    let defs = ["key->str", "consume-pairs", "remap-pairs", "main!"];
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.mt", &defs);
    let audit = audit_static_core_ir(&ir);
    assert!(
      audit.dynamic_expressions.is_empty() && audit.opaque_expressions.is_empty(),
      "generic tuple-pair map callback must infer Tuple<String, 'Child> without GeneratedFnHint List<Dynamic> downgrade, got dynamic={:?} opaque={:?}",
      audit.dynamic_expressions,
      audit.opaque_expressions
    );
  }

  #[test]
  fn pads_omitted_trailing_option_args_in_direct_and_dynamic_calls() {
    let snapshot_text = r#"
{} (:about "|trailing option padding test") (:package |demo)
  :entries $ {}
    :default $ {} (:init-fn |demo.opt/main!) (:mode :native) (:reload-fn |demo.opt/main!) (:version |0.0.1) (:modules $ [])
  :files $ {}
    |demo.opt $ %{} 'FileEntry
      :defs $ {}
        'sum-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-opt (n acc)
            if (&<= n 0) (acc.unwrap-or 0)
              recur (dec n) (Some (&+ (acc.unwrap-or 0) n))
          :examples $ []
          :schema $ quote $ Fn Number (Option Number) (-> Number)
        'call-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-direct ()
            sum-opt 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'call-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-alias ()
            let
                f sum-opt
              f 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            &+ (call-direct) (call-alias)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.opt
"#;
    let defs = ["sum-opt", "call-direct", "call-alias", "main!"];
    let ir = compile_and_lower_snapshot(snapshot_text, "demo.opt", &defs);
    let module = ir.modules.get("demo.opt").expect("demo.opt module");
    let direct_def = module.defs.get("call-direct").expect("call-direct def");
    let TypedDefKind::Function(direct_fn) = &direct_def.kind else {
      panic!("expected Function for call-direct");
    };
    assert!(
      direct_fn.body.iter().any(|e| expr_contains(e, &|node| {
        matches!(
          &node.kind,
          TypedExprKind::CallDirect { callee_def, args, .. }
            if callee_def.as_ref() == "sum-opt"
              && args.len() == 2
              && matches!(&args[1].kind, TypedExprKind::EnumConstruct { variant, payloads, .. } if variant.ref_str() == "none" && payloads.is_empty())
        )
      })),
      "expected direct call `sum-opt 3` to be padded with explicit Option :none"
    );
    let alias_def = module.defs.get("call-alias").expect("call-alias def");
    let TypedDefKind::Function(alias_fn) = &alias_def.kind else {
      panic!("expected Function for call-alias");
    };
    assert!(
      alias_fn.body.iter().any(|e| expr_contains(e, &|node| {
        matches!(
          &node.kind,
          TypedExprKind::CallDynamic { args, .. }
            if args.len() == 2
              && matches!(&args[1].kind, TypedExprKind::EnumConstruct { variant, payloads, .. } if variant.ref_str() == "none" && payloads.is_empty())
        )
      })),
      "expected aliased call `f 3` to be padded with explicit Option :none"
    );
  }
}
