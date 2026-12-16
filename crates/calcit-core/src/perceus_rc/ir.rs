use std::collections::BTreeMap;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{Calcit, CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation};
use crate::typed_ir::{TypedEffects, TypedExportKind, TypedLiteral, TypedParam, TypedTypeValue};

use super::ownership::{RcOwnershipClass, classify_ownership};

/// Stable identifier for a local binding within a function body.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct PerceusLocal {
  pub idx: u16,
  pub sym: Arc<str>,
}

impl PerceusLocal {
  pub fn new(sym: Arc<str>, idx: u16) -> Self {
    Self { idx, sym }
  }

  pub fn from_param(param: &TypedParam) -> Self {
    Self {
      idx: param.idx,
      sym: param.sym.clone(),
    }
  }
}

/// Unique token linking a [`PerceusExprKind::DropReuse`] site to its matching
/// [`PerceusExprKind::ReuseAlloc`] site.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ReuseToken(pub u32);

/// Nominal allocation layout targeted by an in-place [`PerceusExprKind::ReuseAlloc`].
#[derive(Clone, Debug)]
pub enum ReuseLayout {
  Struct {
    struct_def: Option<Arc<CalcitStructDef>>,
    ty: Arc<CalcitTypeAnnotation>,
  },
  Enum {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    ty: Arc<CalcitTypeAnnotation>,
  },
}

/// Construction payload carried by [`PerceusExprKind::ReuseAlloc`].
#[derive(Clone, Debug)]
pub enum ReuseAllocKind {
  /// In-place update of selected struct fields on the reused slot (when `rc == 1`),
  /// or fresh struct allocation + unchanged-field copy + decrement (when `rc > 1`).
  StructUpdate { updates: Vec<PerceusStructFieldUpdate> },
  /// Full nominal struct reconstruction into the reused slot.
  StructConstruct {
    struct_def: Option<Arc<CalcitStructDef>>,
    fields: Vec<(EdnTag, PerceusExpr)>,
  },
  /// Nominal enum variant reconstruction into the reused slot.
  EnumConstruct {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    payloads: Vec<PerceusExpr>,
  },
}

/// Calling convention ownership for a function parameter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ParamOwnership {
  /// Caller transfers an owned reference (`+1`); callee is responsible for consuming or dropping it.
  #[default]
  Owned,
  /// Caller lends a read-only reference (`+0`) guaranteed live across the call; callee must not drop or reuse it.
  Borrowed,
}

impl ParamOwnership {
  pub fn is_borrowed(self) -> bool {
    matches!(self, Self::Borrowed)
  }

  pub fn is_owned(self) -> bool {
    matches!(self, Self::Owned)
  }
}

/// Returns `true` if `proc` supports a read-only borrowed (`+0`) heap argument
/// at `arg_idx` without consuming or dropping it in Perceus WASM codegen.
pub fn proc_arg_supports_borrow(proc: CalcitProc, arg_idx: usize, arity: usize) -> bool {
  match proc {
    CalcitProc::NativeListCount
    | CalcitProc::NativeListEmpty
    | CalcitProc::NativeStrUtf8ByteCount
    | CalcitProc::NativeStrEmpty
    | CalcitProc::NativeStrCount => arity == 1 && arg_idx == 0,
    CalcitProc::NativeEquals | CalcitProc::Identical | CalcitProc::NativeStrConcat => arity == 2 && arg_idx < 2,
    _ => false,
  }
}

/// Summary statistics collected across a Perceus-lowered [`PerceusProgram`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PerceusStats {
  pub functions_analyzed: usize,
  pub total_dups: usize,
  pub total_drops: usize,
  pub total_reuses: usize,
  pub scalar_elided_ops: usize,
  pub borrowed_params: usize,
}

/// Whole-program Perceus-annotated Typed Core IR.
#[derive(Clone, Debug)]
pub struct PerceusProgram {
  pub modules: BTreeMap<Arc<str>, PerceusModule>,
  pub stats: PerceusStats,
}

/// All Perceus-lowered definitions in one namespace.
#[derive(Clone, Debug)]
pub struct PerceusModule {
  pub namespace: Arc<str>,
  pub defs: BTreeMap<Arc<str>, PerceusDef>,
}

/// One top-level definition in Perceus IR.
#[derive(Clone, Debug)]
pub struct PerceusDef {
  pub ns: Arc<str>,
  pub name: Arc<str>,
  pub schema: Arc<CalcitTypeAnnotation>,
  pub effects: TypedEffects,
  pub kind: PerceusDefKind,
}

/// Perceus-lowered trait implementation definition.
#[derive(Clone, Debug)]
pub struct PerceusImplDef {
  pub name: EdnTag,
  pub origin: Option<Arc<CalcitTrait>>,
  pub methods: Vec<(EdnTag, PerceusExpr)>,
}

/// Top-level definition kinds in Perceus IR.
#[derive(Clone, Debug)]
pub enum PerceusDefKind {
  Function(PerceusFn),
  GlobalRef {
    init: Box<PerceusExpr>,
    value_ty: Arc<CalcitTypeAnnotation>,
  },
  StructDef(Arc<CalcitStructDef>),
  EnumDef(Arc<CalcitEnumDef>),
  TraitDef(Arc<CalcitTrait>),
  ImplDef(PerceusImplDef),
  Const(PerceusExpr),
}

/// Typed parameter, `let` binding, capture, or match payload binding with ownership class.
#[derive(Clone, Debug)]
pub struct PerceusParam {
  pub sym: Arc<str>,
  pub idx: u16,
  pub ty: Arc<CalcitTypeAnnotation>,
  pub ownership: RcOwnershipClass,
  pub param_ownership: ParamOwnership,
}

impl PerceusParam {
  pub fn from_typed(param: &TypedParam) -> Self {
    Self {
      sym: param.sym.clone(),
      idx: param.idx,
      ownership: classify_ownership(param.ty.as_ref()),
      param_ownership: ParamOwnership::Owned,
      ty: param.ty.clone(),
    }
  }

  pub fn local(&self) -> PerceusLocal {
    PerceusLocal {
      idx: self.idx,
      sym: self.sym.clone(),
    }
  }
}

/// A Perceus-lowered function or closure body.
#[derive(Clone, Debug)]
pub struct PerceusFn {
  pub params: Vec<PerceusParam>,
  pub rest_param: Option<PerceusParam>,
  pub return_ty: Arc<CalcitTypeAnnotation>,
  pub body: Vec<PerceusExpr>,
  pub export_kind: TypedExportKind,
  pub stats: PerceusStats,
}

/// One field update in a struct update or in-place reuse node.
#[derive(Clone, Debug)]
pub struct PerceusStructFieldUpdate {
  pub field: EdnTag,
  pub field_index: Option<usize>,
  pub value: PerceusExpr,
}

/// Pattern matched by a [`PerceusMatchArm`].
#[derive(Clone, Debug)]
pub enum PerceusMatchPattern {
  Variant {
    tag: EdnTag,
    variant_index: Option<usize>,
    bindings: Vec<PerceusParam>,
  },
  Wildcard,
}

/// One branch of a [`PerceusExprKind::Match`] expression.
#[derive(Clone, Debug)]
pub struct PerceusMatchArm {
  pub pattern: PerceusMatchPattern,
  pub body: PerceusExpr,
}

/// An explicitly typed expression node annotated with ownership class.
#[derive(Clone, Debug)]
pub struct PerceusExpr {
  pub ty: Arc<CalcitTypeAnnotation>,
  pub ownership: RcOwnershipClass,
  pub borrowed: bool,
  pub kind: PerceusExprKind,
}

impl PerceusExpr {
  pub(super) fn new(ty: Arc<CalcitTypeAnnotation>, kind: PerceusExprKind) -> Self {
    let ownership = match &kind {
      PerceusExprKind::TypeValue(_) => RcOwnershipClass::UnboxedScalar,
      _ => classify_ownership(ty.as_ref()),
    };
    Self {
      ty,
      ownership,
      borrowed: false,
      kind,
    }
  }

  pub(super) fn with_ownership(ty: Arc<CalcitTypeAnnotation>, ownership: RcOwnershipClass, kind: PerceusExprKind) -> Self {
    Self {
      ty,
      ownership,
      borrowed: false,
      kind,
    }
  }

  pub fn borrowed_local(ty: Arc<CalcitTypeAnnotation>, sym: Arc<str>, idx: u16) -> Self {
    Self {
      ty,
      ownership: RcOwnershipClass::HeapManaged,
      borrowed: true,
      kind: PerceusExprKind::Local { sym, idx },
    }
  }
}

/// Expression forms in Perceus IR, extending Typed Core IR with explicit
/// `Dup`, `Drop`, `DropReuse`, and `ReuseAlloc` instructions.
#[derive(Clone, Debug)]
pub enum PerceusExprKind {
  /// Increment the reference count of a `HeapManaged` local, then evaluate `body`.
  Dup {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    body: Box<PerceusExpr>,
  },
  /// Decrement the reference count of a `HeapManaged` local (freeing at 0), then evaluate `body`.
  Drop {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    body: Box<PerceusExpr>,
  },
  /// Test whether `local` is uniquely owned (`rc == 1`): if so, prepare its
  /// allocation for in-place reuse under `token`; otherwise decrement `rc` and
  /// yield a null token so [`Self::ReuseAlloc`] allocates fresh memory.
  DropReuse {
    local: PerceusLocal,
    ty: Arc<CalcitTypeAnnotation>,
    token: ReuseToken,
    body: Box<PerceusExpr>,
  },
  /// Construct or update a nominal value using a [`ReuseToken`] produced by [`Self::DropReuse`].
  ReuseAlloc {
    token: ReuseToken,
    layout: ReuseLayout,
    kind: ReuseAllocKind,
  },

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
    binding: PerceusParam,
    init: Box<PerceusExpr>,
    body: Vec<PerceusExpr>,
  },
  If {
    cond: Box<PerceusExpr>,
    then_branch: Box<PerceusExpr>,
    else_branch: Box<PerceusExpr>,
  },
  Recur(Vec<PerceusExpr>),
  CallDirect {
    callee_ns: Arc<str>,
    callee_def: Arc<str>,
    args: Vec<PerceusExpr>,
  },
  CallProc {
    proc: CalcitProc,
    args: Vec<PerceusExpr>,
  },
  CallDynamic {
    callee: Box<PerceusExpr>,
    args: Vec<PerceusExpr>,
  },
  CallMethod {
    receiver: Box<PerceusExpr>,
    method: Arc<str>,
    args: Vec<PerceusExpr>,
  },
  TraitCall {
    trait_def: Option<Arc<CalcitTrait>>,
    trait_ref: Box<PerceusExpr>,
    method: EdnTag,
    receiver: Box<PerceusExpr>,
    args: Vec<PerceusExpr>,
  },
  StructConstruct {
    struct_def: Option<Arc<CalcitStructDef>>,
    fields: Vec<(EdnTag, PerceusExpr)>,
  },
  StructFieldGet {
    target: Box<PerceusExpr>,
    field: EdnTag,
    field_index: Option<usize>,
  },
  StructFieldUpdate {
    target: Box<PerceusExpr>,
    updates: Vec<PerceusStructFieldUpdate>,
  },
  EnumConstruct {
    enum_def: Option<Arc<CalcitEnumDef>>,
    variant: EdnTag,
    variant_index: Option<usize>,
    payloads: Vec<PerceusExpr>,
  },
  Match {
    scrutinee: Box<PerceusExpr>,
    enum_def: Option<Arc<CalcitEnumDef>>,
    arms: Vec<PerceusMatchArm>,
  },
  ListLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<PerceusExpr>,
  },
  MapLiteral {
    key_ty: Arc<CalcitTypeAnnotation>,
    val_ty: Arc<CalcitTypeAnnotation>,
    entries: Vec<(PerceusExpr, PerceusExpr)>,
  },
  SetLiteral {
    elem_ty: Arc<CalcitTypeAnnotation>,
    elements: Vec<PerceusExpr>,
  },
  TypeValue(TypedTypeValue),
  DynBox {
    value: Box<PerceusExpr>,
    trait_def: Arc<CalcitTrait>,
  },
  AnyBox {
    value: Box<PerceusExpr>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  AnyDowncast {
    boxed: Box<PerceusExpr>,
    target_ty: Arc<CalcitTypeAnnotation>,
    type_key: Arc<str>,
    type_hash: u64,
  },
  Lambda {
    captures: Vec<PerceusParam>,
    func: Box<PerceusFn>,
  },
  ResetRef {
    target: Box<PerceusExpr>,
    value: Box<PerceusExpr>,
  },
  Do(Vec<PerceusExpr>),
  Opaque(Calcit),
}
