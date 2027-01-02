//! Typed Core IR data structures and source-location helpers.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::js_dict_plan::JsDictEncodePlan;
use crate::calcit::{Calcit, CalcitEnumDef, CalcitImpl, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation};
use crate::js_ffi_source::JsFfiSource;
use crate::snapshot::SnapshotTarget;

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

impl TypedFn {
  /// Collect implicit synthetic generic type variables (`__id_*`, `__unused_*`)
  /// referenced in this function's parameter or return types.
  pub(crate) fn implicit_synthetic_generics(&self) -> Vec<Arc<str>> {
    let mut out = Vec::new();
    for ty in self.params.iter().map(|p| &p.ty).chain([&self.return_ty]) {
      ty.walk_components(&mut |node| {
        if let CalcitTypeAnnotation::TypeVar(v) = node
          && (v.starts_with("__id_") || v.starts_with("__unused_"))
          && !out.contains(v)
        {
          out.push(v.clone());
        }
        true
      });
    }
    out
  }

  /// Build the [`crate::calcit::CalcitFnTypeAnnotation`] describing this function's
  /// lowered parameter, rest, and return types.
  pub(crate) fn to_fn_signature(&self) -> crate::calcit::CalcitFnTypeAnnotation {
    let rest_elem = self.rest_param.as_ref().map(|p| match p.ty.as_ref() {
      CalcitTypeAnnotation::List(inner) => inner.clone(),
      _ => p.ty.clone(),
    });
    crate::calcit::CalcitFnTypeAnnotation::simple(
      self.implicit_synthetic_generics(),
      self.params.iter().map(|p| p.ty.clone()).collect(),
      rest_elem,
      self.return_ty.clone(),
      std::collections::HashSet::new(),
    )
  }

  /// Build a full [`CalcitTypeAnnotation::Fn`] with explicit generics, bounds, features, and open reason.
  #[allow(clippy::rc_buffer)]
  pub(crate) fn to_fn_type_full(
    &self,
    generics: Vec<Arc<str>>,
    where_bounds: Arc<Vec<crate::calcit::CalcitGenericBound>>,
    features: Arc<std::collections::HashSet<EdnTag>>,
    open_reason: crate::calcit::FnOpenReasonNote,
  ) -> Arc<CalcitTypeAnnotation> {
    let mut sig = self.to_fn_signature();
    sig.generics = Arc::new(generics);
    sig.where_bounds = where_bounds;
    sig.features = features;
    sig.open_reason = open_reason;
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(sig)))
  }

  /// Build the plain [`CalcitTypeAnnotation::Fn`] for this lowered function.
  pub(crate) fn to_fn_type(&self) -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(self.to_fn_signature())))
  }

  /// When a fixed-arity wrapper forwards all its parameters directly to a single
  /// [`CalcitProc`] whose minimum arity is lower, return the effective runtime arity.
  pub(crate) fn proc_forwarder_arity(&self) -> Option<crate::calcit::ProcArity> {
    if self.rest_param.is_some() || self.body.len() != 1 {
      return None;
    }
    let TypedExprKind::CallProc { proc, args } = &self.body[0].kind else {
      return None;
    };
    let n = self.params.len();
    if args.len() != n
      || !args
        .iter()
        .zip(&self.params)
        .all(|(a, p)| matches!(&a.kind, TypedExprKind::Local { sym, idx } if *sym == p.sym && *idx == p.idx))
    {
      return None;
    }
    let arity = proc.arity()?;
    (arity.min < n && arity.max.is_none_or(|m| m >= n)).then_some(crate::calcit::ProcArity {
      min: arity.min,
      max: Some(n),
    })
  }

  /// Whether this function is a `:open :decode` boundary returning a closed non-`Dynamic` type.
  pub(crate) fn has_static_decode_boundary(&self, sig: &crate::calcit::CalcitFnTypeAnnotation) -> bool {
    sig.is_decode_open() && !self.return_ty.contains_dynamic()
  }

  /// Whether this function has the shape of a `&list:foldl-shortcut` 2-arg synchronous reducer.
  pub(crate) fn is_shortcut_reducer(&self) -> bool {
    !self.is_async && self.rest_param.is_none() && self.params.len() == 2
  }
}

/// Walk the reachable tail expressions of a `&list:foldl-shortcut` reducer body,
/// invoking `on_enum` for each `:: ctrl payload` pair `(ctrl_expr, ctrl_ty, payload_ty)`.
/// Shared by Typed IR call inference and CoreLint proc verification.
pub(crate) fn visit_shortcut_fold_tails(
  expr: &TypedExpr,
  scope: &std::collections::HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  subst_ty: &impl Fn(&Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>,
  on_enum: &mut impl FnMut(&TypedExpr, &Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>) -> bool,
) -> bool {
  if matches!(subst_ty(&expr.ty).as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Do(items) => items.last().is_some_and(|t| visit_shortcut_fold_tails(t, scope, subst_ty, on_enum)),
    TypedExprKind::Let { binding, init, body } => body.last().is_some_and(|tail| {
      let mut inner = scope.clone();
      let (bt, it) = (subst_ty(&binding.ty), subst_ty(&init.ty));
      inner.insert(
        (binding.sym.clone(), binding.idx),
        if bt.contains_dynamic() && !it.contains_dynamic() { it } else { bt },
      );
      visit_shortcut_fold_tails(tail, &inner, subst_ty, on_enum)
    }),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      visit_shortcut_fold_tails(then_branch, scope, subst_ty, on_enum)
        && visit_shortcut_fold_tails(else_branch, scope, subst_ty, on_enum)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut inner = scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              inner.insert((b.sym.clone(), b.idx), subst_ty(&b.ty));
            }
          }
          visit_shortcut_fold_tails(&arm.body, &inner, subst_ty, on_enum)
        })
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let res = |e: &TypedExpr| match &e.kind {
        TypedExprKind::Local { sym, idx } => scope.get(&(sym.clone(), *idx)).cloned().unwrap_or_else(|| subst_ty(&e.ty)),
        _ => subst_ty(&e.ty),
      };
      let (ctrl, pay) = (res(&args[0]), res(&args[1]));
      on_enum(&args[0], &ctrl, &pay)
    }
    _ => false,
  }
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
  /// Compile-time typed JS dictionary encoding (`to-js-dict value` -> `JsObject`).
  JsDictEncode {
    value: Box<TypedExpr>,
    plan: Arc<JsDictEncodePlan>,
  },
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
      | Self::JsDictEncode { value: inner, .. }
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
      | Self::JsDictEncode { value: inner, .. }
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

  /// Extract a non-negative integer index when this expression is a numeric literal.
  pub(crate) fn as_non_negative_int_literal(&self) -> Option<usize> {
    match &self.kind {
      TypedExprKind::Literal(TypedLiteral::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
      _ => None,
    }
  }

  /// Synthesize the tag slot type for `&enum:nth expr 0`.
  pub(crate) fn enum_tag_slot_type(&self) -> Arc<CalcitTypeAnnotation> {
    if let TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } = &self.kind
      && let Some(head_arg) = args.first()
    {
      return head_arg.ty.clone();
    }
    Arc::new(CalcitTypeAnnotation::Tag)
  }
}

/// Unforgeable internal parameter name prefix used exclusively by compiler proc
/// eta-expansion (`lower_proc_as_lambda` / HOF proc specialization). Cirru
/// source tokens cannot contain NUL (`\0`), so user lambdas such as
/// `fn (__proc_arg_0) (not __proc_arg_0)` can never collide with it.
pub const PROC_ETA_ARG_PREFIX: &str = "\0__proc_arg_";

/// Sanitize a compiler-synthetic or macro-gensym local binding name for user-facing
/// Typed Core IR and Core Lint diagnostics while preserving ordinary source names.
pub fn sanitize_diagnostic_local_name(sym: &str) -> Cow<'_, str> {
  if let Some(idx) = sym.strip_prefix(PROC_ETA_ARG_PREFIX)
    && !idx.is_empty()
    && idx.bytes().all(|b| b.is_ascii_digit())
  {
    return Cow::Owned(format!("<arg #{idx}>"));
  }
  if let Some(rest) = sym.strip_prefix("%calcit$hyg$") {
    if rest.is_empty() {
      return Cow::Borrowed("<anonymous>");
    }
    return sanitize_diagnostic_local_name(rest);
  }
  if let Some(rest) = sym.strip_prefix('#') {
    if let Some(idx) = rest.strip_prefix("arg_ord_")
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Owned(format!("<arg #{idx}>"));
    }
    if rest.starts_with("tup_lit_") {
      return Cow::Borrowed("<tuple element>");
    }
    if let Some(idx) = rest.strip_prefix("tup_spread_")
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Owned(format!("<spread arg #{idx}>"));
    }
    return Cow::Borrowed("<anonymous>");
  }
  if let Some(rest) = sym.strip_prefix("__") {
    if let Some(idx) = rest.strip_prefix("cb_arg_")
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Owned(format!("<callback arg #{idx}>"));
    }
    if let Some(idx) = rest
      .strip_prefix("proc_arg_")
      .or_else(|| rest.strip_prefix("eta_p"))
      .or_else(|| rest.strip_prefix("hof_p"))
      .or_else(|| rest.strip_prefix("arg_"))
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Owned(format!("<arg #{idx}>"));
    }
    if let Some(idx) = rest.strip_prefix("callee_")
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Borrowed("<callee>");
    }
    if let Some(idx) = rest.strip_prefix("spread_")
      && !idx.is_empty()
      && idx.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Borrowed("<spread>");
    }
    if rest.starts_with("perceus_") {
      return Cow::Borrowed("<anonymous>");
    }
    if let Some(digits) = rest.strip_prefix('_')
      && !digits.is_empty()
      && digits.bytes().all(|b| b.is_ascii_digit())
    {
      return Cow::Borrowed("_");
    }
  }
  if let Some(rest) = sym.strip_prefix('$') {
    if rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()) {
      return Cow::Borrowed("<anonymous>");
    }
    return sanitize_diagnostic_local_name(rest);
  }
  if let Some((stem, suffix)) = sym.rsplit_once("__")
    && !suffix.is_empty()
    && suffix.bytes().all(|b| b.is_ascii_digit())
  {
    return match stem {
      "" | "G" => Cow::Borrowed("<anonymous>"),
      "_" => Cow::Borrowed("_"),
      "union_v" => Cow::Borrowed("<union value>"),
      "match_v" => Cow::Borrowed("<match value>"),
      _ if stem.starts_with("typed_") && stem.ends_with("_receiver") => Cow::Borrowed("<receiver>"),
      _ if stem.starts_with("typed_") && stem.ends_with("_index") => Cow::Borrowed("<index>"),
      _ if stem.starts_with("typed_") && stem.ends_with("_key") => Cow::Borrowed("<key>"),
      _ if stem.starts_with("typed_") && stem.ends_with("_count") => Cow::Borrowed("<count>"),
      _ => Cow::Borrowed(stem),
    };
  }
  Cow::Borrowed(sym)
}

/// Format an optional node coordinate as `" @<coord>"`, `" (near @<coord>)"` (when inherited
/// from an enclosing expression), or `""`.
pub fn format_location_suffix_with_origin(loc: Option<&crate::calcit::NodeLocation>, inherited: bool) -> String {
  match loc {
    Some(loc) => {
      let coord = loc.coord_string();
      if coord.is_empty() {
        String::new()
      } else if inherited {
        format!(" (near @{coord})")
      } else {
        format!(" @{coord}")
      }
    }
    None => String::new(),
  }
}

pub(super) fn extract_expr_location(expr: &Calcit) -> Option<Arc<crate::calcit::NodeLocation>> {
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

impl TypedExpr {
  /// Visit all direct child [`TypedExpr`] operands of this expression in evaluation order.
  pub fn for_each_child<'a>(&'a self, mut f: impl FnMut(&'a TypedExpr)) {
    match &self.kind {
      TypedExprKind::Literal(_)
      | TypedExprKind::Local { .. }
      | TypedExprKind::GlobalRef { .. }
      | TypedExprKind::TypeValue(_)
      | TypedExprKind::Opaque(_) => {}
      TypedExprKind::Let { init, body, .. } => {
        f(init);
        for item in body {
          f(item);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        f(cond);
        f(then_branch);
        f(else_branch);
      }
      TypedExprKind::Do(xs)
      | TypedExprKind::Recur(xs)
      | TypedExprKind::CallDirect { args: xs, .. }
      | TypedExprKind::CallProc { args: xs, .. }
      | TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          f(x);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        f(callee);
        for arg in args {
          f(arg);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        f(receiver);
        for arg in args {
          f(arg);
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        f(trait_ref);
        f(receiver);
        for arg in args {
          f(arg);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, value) in fields {
          f(value);
        }
      }
      TypedExprKind::StructFieldGet { target, .. }
      | TypedExprKind::TupleNth { tuple: target, .. }
      | TypedExprKind::DynBox { value: target, .. }
      | TypedExprKind::AnyBox { value: target, .. }
      | TypedExprKind::AnyDowncast { boxed: target, .. } => f(target),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        f(target);
        for update in updates {
          f(&update.value);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        f(scrutinee);
        for arm in arms {
          f(&arm.body);
        }
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          f(k);
          f(v);
        }
      }
      TypedExprKind::Lambda(func) => {
        for item in &func.body {
          f(item);
        }
      }
      TypedExprKind::ResetRef { target, value } => {
        f(target);
        f(value);
      }
      TypedExprKind::JsHostBoundary(op) => op.for_each_child(f),
    }
  }
}

impl TypedDef {
  /// Visit all top-level [`TypedExpr`] roots owned by this definition.
  pub fn for_each_root_expr<'a>(&'a self, mut f: impl FnMut(&'a TypedExpr)) {
    match &self.kind {
      TypedDefKind::Function(func) => {
        for expr in &func.body {
          f(expr);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => f(init),
      TypedDefKind::ImplDef(imp) => {
        for (_, expr) in &imp.methods {
          f(expr);
        }
      }
      TypedDefKind::Const(expr) => f(expr),
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }
  }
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
