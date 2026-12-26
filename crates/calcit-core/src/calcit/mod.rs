mod calcit_impl;
mod calcit_struct;
mod calcit_trait;
mod compare;
// Phase 3 stages the typed patch executor before exposing language syntax.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod data_patch;
pub mod data_shape;
mod diagnostics;
mod display;
mod enum_value;
mod error;
mod fns;
mod hash;
pub mod js_dict_plan;
mod list;
mod local;
mod ordering;
mod proc_failure;
mod proc_name;
#[cfg(test)]
mod proc_schema_tests;
mod struct_value;
mod sum_type;
mod symbol;
mod syntax_name;
#[cfg(test)]
mod tests;
mod thunk;
pub mod type_annotation;
pub mod type_expr;
pub mod type_id;
pub mod type_refs;
pub mod union_def;

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use cirru_edn::{EdnAnyRef, EdnTag};
use cirru_parser::Cirru;

/// Syntax error of a `quote $ <compact type>` form, for entry points outside
/// preprocessing (such as `query type`) that read a type from text.
pub fn compact_type_syntax_error(form: &Calcit) -> Option<String> {
  match type_expr::desugar_quoted_form(form) {
    Some(Err(error)) => Some(error),
    _ => None,
  }
}

pub use calcit_impl::{CalcitAssociatedTypeBinding, CalcitImpl};
pub use calcit_struct::{CalcitStructDef, struct_field_default_code, struct_field_default_from_code};
pub use calcit_trait::{CalcitAssociatedTypeDecl, CalcitTrait, CalcitTraitMemberKind};
pub use enum_value::{CalcitEnumValue, empty_enum_extra};
pub use fns::{CalcitArgLabel, CalcitFn, CalcitFnArgs, CalcitFnCallShape, CalcitFnDefRef, CalcitFnUsageMeta, CalcitMacro, CalcitScope};
pub use fns::{ParamShape, ParamShapeToken, compare_param_shapes, validate_definition_schema_shape};
pub(crate) use fns::{PooledScope, ScopePair};
pub use fns::{accepts_trailing_option_omission, missing_trailing_option_types, trailing_option_arg_count};
pub use list::{CalcitCallKind, CalcitList, CalcitListView, CalcitNumberBinaryOp};
pub use local::CalcitLocal;
pub use proc_failure::ProcFailure;
pub use proc_name::{CalcitProc, ProcArity, ProcTypeSignature};
pub use struct_value::{CalcitStructValue, empty_struct_values};
pub use sum_type::{CalcitEnumDef, EnumVariant};
pub use symbol::{CalcitImport, CalcitSymbolInfo, ImportInfo};
pub use syntax_name::{CalcitSyntax, FN_TYPE_SYNTAX_NAME, LEGACY_HINT_FN_SYNTAX_NAME, SyntaxTypeSignature};
pub use thunk::{CalcitThunk, CalcitThunkInfo};
#[cfg(test)]
pub(crate) use type_annotation::set_def_code_lookup_hook_for_test;
pub(crate) use type_annotation::type_alias_declaration;
pub use type_annotation::{
  CalcitFnTypeAnnotation, CalcitGenericBound, CalcitNumericRefinement, CalcitTypeAnnotation, DYNAMIC_TYPE, FnOpenReason,
  FnOpenReasonNote, MacroCapability, MacroExpansionType, MacroSignature, MacroSyntaxType, OpenTypeFamily, PASS_EFFECTS_FEATURE,
  SchemaKind, brief_type_of_value, clear_type_slots, configure_entry_type_slots, declared_type_form, entry_type_slots,
  install_entry_type_slots, register_type_slot, resolve_type_slot, value_matches_type_annotation, with_type_annotation_warning_context,
};
pub(crate) use type_annotation::{TypeSlotDeclarationsCheckpoint, checkpoint_type_slot_declarations};
pub use type_id::{CanonicalTypeIdError, CompiledAnyTypeId, canonical_type_hash, canonical_type_key};
pub use union_def::{CalcitUnionDef, UnionMemberKind};

pub use diagnostics::{LocatedWarning, NodeLocation, format_examples_hint, format_proc_examples_hint};
pub use display::format_to_lisp;
pub use error::{CalcitErr, CalcitErrKind, CalcitErrProvenance};
pub use ordering::{number_total_cmp, number_value_eq};

/// dead simple counter for ID generator, better use nanoid in business
static ID_GEN: AtomicUsize = AtomicUsize::new(0);

/// dynamic data defined in Calcit
#[derive(Debug)]
pub enum Calcit {
  Nil,
  /// Explicit no-value result. Unlike `Nil`, this cannot represent application absence.
  Unit,
  Bool(bool),
  Number(f64),
  Symbol {
    sym: Arc<str>,
    info: Arc<CalcitSymbolInfo>,
    /// positions in the tree of Cirru
    location: Option<Arc<Vec<u16>>>,
  },
  /// local variable
  Local(CalcitLocal),
  /// things that can be looked up from program snapshot, also things in :require block
  Import(CalcitImport),
  /// registered in runtime
  Registered(Arc<str>),
  /// something between string and enum, used a key or weak identifier
  Tag(EdnTag),
  Str(Arc<str>),
  /// to compile to js, global variables are stored in thunks at first, rather than evaluated
  /// and it is still different from quoted data which was intentionally turned in to data.
  Thunk(CalcitThunk), // code, value
  /// atom, holding a path to its state, data inside remains during hot code swapping
  Ref(Arc<str>, Arc<Mutex<Calcit>>),
  /// Enum value. `definition` is absent for anonymous enum values.
  Enum(CalcitEnumValue),
  /// binary data, to be used by FFIs. Immutable and shared: cloning the value does not copy the bytes.
  Buffer(Arc<[u8]>),
  /// mutable append-only list, for performance-sensitive accumulation patterns.
  /// Only supports push/concat at the tail, no head/middle mutation.
  BufList(Arc<Mutex<Vec<Calcit>>>),
  /// cirru quoted data, for faster meta programming
  CirruQuote(Cirru),
  /// not for data, but for recursion
  Recur(Vec<Calcit>),
  List(Arc<CalcitList>),
  Set(rpds::HashTrieSetSync<Calcit>),
  Map(rpds::HashTrieMapSync<Calcit, Calcit>),
  /// Struct value with a fixed field set.
  Struct(CalcitStructValue),
  /// `defstruct` definition value, carries field types and names.
  StructDef(Arc<CalcitStructDef>),
  /// `defenum` definition value, wraps the closed variant set.
  EnumDef(Arc<CalcitEnumDef>),
  /// `defunion` definition value: a closed set of member types without a runtime wrapper.
  UnionDef(Arc<CalcitUnionDef>),
  /// trait definition value, carries method signatures
  Trait(Arc<CalcitTrait>),
  /// Object-safe fat pointer boxing a concrete value with a resolved trait vtable.
  DynTrait(Arc<CalcitDynTrait>),
  /// trait implementation value, carries methods and target trait name
  Impl(Arc<CalcitImpl>),
  /// native functions that providing feature from Rust
  Proc(CalcitProc),
  Macro {
    id: Arc<str>,
    info: Arc<CalcitMacro>,
  },
  Fn {
    id: Arc<str>,
    info: Arc<CalcitFn>,
  },
  /// name, ns... notice that `ns` is a meta info
  Syntax(CalcitSyntax, Arc<str>),
  /// Method is kind like macro, it's handled during preprocessing, into `&invoke` or `&invoke-native`
  /// method name, method kind (Invoke variant may carry inferred receiver type)
  Method(Arc<str>, MethodKind),
  /// currently only JavaScript calls are handled
  RawCode(RawCodeType, Arc<str>),
  /// closed boxed value carrying a compile-time canonical TypeId
  AnyBox(Arc<CalcitAnyBox>),
  /// reference to native Rust data, not intended for Calcit usages
  AnyRef(EdnAnyRef),
}

/// Closed boxed value carrying a deterministic compile-time TypeId (`type_key` + `type_hash`).
#[derive(Debug, Clone)]
pub struct CalcitAnyBox {
  pub type_key: Arc<str>,
  pub type_hash: u64,
  pub value: Calcit,
}

impl PartialEq for CalcitAnyBox {
  fn eq(&self, other: &Self) -> bool {
    self.type_hash == other.type_hash && self.type_key == other.type_key && self.value == other.value
  }
}

impl Eq for CalcitAnyBox {}

#[derive(Debug, Clone)]
pub enum RawCodeType {
  Js,
}

/// Runtime representation of an object-safe `(Dyn Trait)` trait object.
#[derive(Debug, Clone)]
pub struct CalcitDynTrait {
  pub trait_def: Arc<CalcitTrait>,
  pub value: Calcit,
  /// Resolved callable entries covering `trait_def` and transitively required traits.
  pub vtable: Arc<std::collections::HashMap<EdnTag, Calcit>>,
}

impl PartialEq for CalcitDynTrait {
  fn eq(&self, other: &Self) -> bool {
    self.trait_def == other.trait_def && self.value == other.value
  }
}

impl Eq for CalcitDynTrait {}

pub const CORE_NS: &str = "calcit.core";

/// Schema feature marking a reviewed decode boundary: a function that takes
/// open Dynamic input and returns a concrete type (#2541).
pub const DECODE_BOUNDARY_FEATURE: &str = "decode-boundary";

/// Why a schema may not declare `:decode-boundary`, if it may not: the marker
/// needs a function whose parameters contain Dynamic and whose return does not.
pub fn decode_boundary_shape_error(annotation: &CalcitTypeAnnotation) -> Option<String> {
  let declares =
    |features: &std::collections::HashSet<cirru_edn::EdnTag>| features.iter().any(|tag| tag.ref_str() == DECODE_BOUNDARY_FEATURE);
  match annotation {
    CalcitTypeAnnotation::Fn(signature) if declares(&signature.features) => {
      let dynamic_input = signature.arg_types.iter().any(|arg| arg.mentions_dynamic())
        || signature.rest_type.as_ref().is_some_and(|rest| rest.mentions_dynamic());
      if !dynamic_input {
        Some(
          "`:decode-boundary` needs a parameter that contains Dynamic; a function with only concrete inputs decodes nothing".to_owned(),
        )
      } else if signature.return_type.mentions_dynamic() {
        Some(format!(
          "`:decode-boundary` needs a concrete return type, but the return `{}` still contains Dynamic",
          signature.return_type.to_brief_string()
        ))
      } else {
        None
      }
    }
    CalcitTypeAnnotation::Macro(signature) if declares(&signature.features) => {
      Some("`:decode-boundary` applies to function schemas, not macros".to_owned())
    }
    _ => None,
  }
}
pub const CALCIT_INTERNAL_NS: &str = "calcit.internal";
pub const BUILTIN_IMPLS_ENTRY: &str = "&init-builtin-impls!";
pub const GEN_NS: &str = "calcit.gen";

/// Namespaces bundled with the compiler (core snapshot and generated code).
/// Packages that merely share the `calcit.` prefix, such as `calcit.std`, are
/// project or dependency code and must not be classified as core.
pub fn is_bundled_core_ns(ns: &str) -> bool {
  matches!(ns, CORE_NS | CALCIT_INTERNAL_NS | "calcit.test" | GEN_NS) || ns.starts_with("calcit.internal.")
}

/// Internal empty `CalcitEnumDef` (`calcit.core/AnonymousEnum`) used to type
/// low-level `::` runtime tuples without exposing `AnyEnum` as a surface type.
pub fn internal_anonymous_enum_def() -> Arc<CalcitEnumDef> {
  static EMPTY: std::sync::LazyLock<Arc<CalcitEnumDef>> = std::sync::LazyLock::new(|| {
    let struct_def = CalcitStructDef::from_fields(EdnTag::new("AnonymousEnum"), vec![]);
    let struct_val = CalcitStructValue::from_values(Arc::new(struct_def), vec![]);
    Arc::new(
      CalcitEnumDef::from_struct(struct_val)
        .expect("empty AnonymousEnum struct is valid")
        .with_definition_ref(CORE_NS, "AnonymousEnum"),
    )
  });
  EMPTY.clone()
}

pub fn is_internal_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
  def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/AnonymousEnum") && def.variants().is_empty()
}
pub const GENERATED_DEF: &str = "gen%";

impl Clone for Calcit {
  #[inline(always)]
  fn clone(&self) -> Self {
    match self {
      Calcit::Number(n) => Calcit::Number(*n),
      Calcit::Bool(b) => Calcit::Bool(*b),
      Calcit::Nil => Calcit::Nil,
      Calcit::Unit => Calcit::Unit,
      Calcit::Proc(p) => Calcit::Proc(*p),
      _ => self.clone_non_scalar(),
    }
  }
}

impl Calcit {
  #[inline(never)]
  fn clone_non_scalar(&self) -> Self {
    use Calcit::*;
    match self {
      Nil => Nil,
      Unit => Unit,
      Bool(b) => Bool(*b),
      Number(n) => Number(*n),
      Proc(p) => Proc(*p),
      Symbol { sym, info, location } => Symbol {
        sym: Arc::clone(sym),
        info: Arc::clone(info),
        location: location.clone(),
      },
      Local(l) => Local(l.clone()),
      Import(i) => Import(i.clone()),
      Registered(s) => Registered(Arc::clone(s)),
      Tag(t) => Tag(t.clone()),
      Str(s) => Str(Arc::clone(s)),
      Thunk(t) => Thunk(t.clone()),
      Ref(path, cell) => Ref(Arc::clone(path), Arc::clone(cell)),
      Enum(e) => Enum(e.clone()),
      Buffer(b) => Buffer(Arc::clone(b)),
      BufList(b) => BufList(Arc::clone(b)),
      CirruQuote(q) => CirruQuote(q.clone()),
      Recur(xs) => Recur(xs.clone()),
      List(xs) => List(Arc::clone(xs)),
      Set(xs) => Set(xs.clone()),
      Map(xs) => Map(xs.clone()),
      Struct(s) => Struct(s.clone()),
      StructDef(s) => StructDef(Arc::clone(s)),
      EnumDef(e) => EnumDef(Arc::clone(e)),
      UnionDef(u) => UnionDef(Arc::clone(u)),
      Trait(t) => Trait(Arc::clone(t)),
      DynTrait(d) => DynTrait(Arc::clone(d)),
      Impl(i) => Impl(Arc::clone(i)),
      Macro { id, info } => Macro {
        id: Arc::clone(id),
        info: Arc::clone(info),
      },
      Fn { id, info } => Fn {
        id: Arc::clone(id),
        info: Arc::clone(info),
      },
      Syntax(s, ns) => Syntax(*s, Arc::clone(ns)),
      Method(name, kind) => Method(Arc::clone(name), kind.clone()),
      RawCode(t, s) => RawCode(t.clone(), Arc::clone(s)),
      AnyBox(b) => AnyBox(Arc::clone(b)),
      AnyRef(r) => AnyRef(r.clone()),
    }
  }

  /// data converting, not displaying
  pub fn turn_string(&self) -> String {
    match self {
      Calcit::Nil => String::from(""),
      Calcit::Unit => String::from("&unit"),
      Calcit::Str(s) => (**s).to_owned(),
      Calcit::Number(value) => crate::util::number::format_calcit_number(*value),
      Calcit::Method(name, method_kind) => match method_kind {
        MethodKind::Invoke(_) => format!(".{name}"),
        MethodKind::Access => format!(".-{name}"),
        MethodKind::InvokeNative => format!(".!{name}"),
        MethodKind::TagAccess => format!(".:{name}"),
        MethodKind::ExternalAccess(_) => format!(".:{name}"),
        MethodKind::ExternalGet(_) => format!("js-get:{name}"),
        MethodKind::ExternalSet(_) => format!("js-set:{name}"),
        MethodKind::ExternalInvoke(_) => format!(".{name}"),
        MethodKind::AccessOptional => format!(".?-{name}"),
        MethodKind::InvokeNativeOptional => format!(".?!{name}"),
      },
      _ => format!("{self}"),
    }
  }

  pub fn lisp_str(&self) -> String {
    format_to_lisp(self)
  }

  pub fn new_str<T: Into<Arc<str>>>(s: T) -> Calcit {
    Calcit::Str(s.into())
  }

  /// makes sure that tag is from global dict, not created by fresh
  pub fn tag(s: &str) -> Self {
    Calcit::Tag(EdnTag::from(s))
  }

  /// currently only symbol has node location
  pub fn get_location(&self) -> Option<NodeLocation> {
    match self {
      Calcit::Symbol { info, location, .. } => Some(NodeLocation::new(
        info.at_ns.to_owned(),
        info.at_def.to_owned(),
        location.to_owned().unwrap_or_default(),
      )),
      Calcit::Local(CalcitLocal { info, location, .. }) => Some(NodeLocation::new(
        info.at_ns.to_owned(),
        info.at_def.to_owned(),
        location.to_owned().unwrap_or_default(),
      )),
      _ => None,
    }
  }

  /// during evaluation, maybe skip evaluation since evaluated data is already in the value
  pub fn is_expr_evaluated(&self) -> bool {
    !matches!(
      self,
      // variants that need to be further evaluated
      Calcit::Symbol { .. } | Calcit::Local { .. } | Calcit::Import(..) | Calcit::Thunk(..) | Calcit::List(..)
    )
  }

  /// a semantic description of what kind of Calcit value this is, for displaying in CLI echo
  pub fn describe_type(&self) -> String {
    use Calcit::*;
    match self {
      Nil => "**Calcit nil** (`nil`)".to_string(),
      Unit => "**Calcit unit** (`&unit`) — explicit no-value result".to_string(),
      Bool(b) => format!("**Calcit boolean** (`{b}`)"),
      Number(n) => format!("**Calcit number** (`{n}`)"),
      Symbol { sym, .. } => {
        format!("**Calcit symbol** (`{sym}`) — a bare identifier name")
      }
      Local(local) => format!("**Calcit local** (`{}`) — a local variable binding", local.sym),
      Import(import) => format!(
        "**Calcit import** (`{}/{}`) — a reference to imported definition",
        import.ns, import.def
      ),
      Registered(alias) => {
        format!("**Calcit registered** (`{alias}`) — a runtime-registered value")
      }
      Tag(tag) => {
        format!("**Calcit keyword/tag** (`:{tag}`) — used as keys and identifiers")
      }
      Str(s) => {
        format!("**Calcit string literal** (`|{s}`) — Cirru strings use `|` prefix")
      }
      Thunk(_) => "**Calcit thunk** — a delayed-evaluation expression".to_string(),
      Ref(name, _) => format!("**Calcit atom/ref** (`{name}`) — a mutable state container"),
      Enum(enum_value) => {
        format!("**Calcit enum value** (`{}`) — a tagged union variant", enum_value.tag)
      }
      Buffer(buf) => format!("**Calcit buffer** ({} bytes) — binary data", buf.len()),
      BufList(items) => {
        format!(
          "**Calcit buffer list** ({} items) — mutable list",
          items.lock().expect("BufList lock").len()
        )
      }
      CirruQuote(code) => format!("**Calcit cirru-quoted** — quoted Cirru AST: `{code}`"),
      Recur(xs) => format!("**Calcit recur** ({} args) — for tail recursion", xs.len()),
      List(xs) => format!("**Calcit list** ({} items) — vector/list", xs.len()),
      Set(xs) => format!("**Calcit set** ({} items) — unique values set", xs.size()),
      Map(xs) => format!("**Calcit map** ({} pairs) — key-value map", xs.size()),
      Struct(struct_value) => format!("**Calcit struct value** (`{}`)", struct_value.name()),
      StructDef(strukt) => format!("**Calcit struct definition** (`{}`)", strukt.name),
      EnumDef(enm) => format!("**Calcit enum definition** (`{}`)", enm.name()),
      UnionDef(union_def) => format!("**Calcit union definition** (`{}`)", union_def.name),
      Trait(trt) => format!("**Calcit trait** (`{}`) — trait definition", trt.name),
      DynTrait(dt) => format!("**Calcit dyn trait** (`(&dyn {})`)", dt.trait_def.name),
      Impl(imp) => format!("**Calcit impl** (`{}`) — trait implementation", imp.name),
      Proc(p) => format!("**Calcit procedure** (`{p}`) — native function"),
      Macro { id, .. } => format!("**Calcit macro** (`{id}`)"),
      Fn { id, .. } => format!("**Calcit function** (`{id}`)"),
      Syntax(syntax, _ns) => format!("**Calcit special syntax** (`{syntax}`)"),
      Method(name, kind) => {
        let kind_label = match kind {
          crate::calcit::MethodKind::Access => "attribute access",
          crate::calcit::MethodKind::InvokeNative => "native method call",
          crate::calcit::MethodKind::Invoke(_) => "method call",
          crate::calcit::MethodKind::TagAccess => "tag attribute access",
          crate::calcit::MethodKind::ExternalAccess(_) => "external object field access",
          crate::calcit::MethodKind::ExternalGet(_) => "nullable external object field access",
          crate::calcit::MethodKind::ExternalSet(_) => "external object field assignment",
          crate::calcit::MethodKind::ExternalInvoke(_) => "external object method call",
          crate::calcit::MethodKind::AccessOptional => "optional attribute access",
          crate::calcit::MethodKind::InvokeNativeOptional => "optional native method call",
        };
        format!("**Calcit method shorthand** (`.{name}`, {kind_label})")
      }
      RawCode(_, code) => format!("**Calcit raw code** (`{code}`) — inline code snippet"),
      AnyBox(boxed) => format!("**Calcit closed Any box** (`{}`)", boxed.type_key),
      AnyRef(_) => "**Calcit any-ref** — reference to native Rust data".to_string(),
    }
  }
}

pub fn gen_core_id() -> Arc<str> {
  let c = ID_GEN.fetch_add(1, SeqCst);
  format!("gen_id_{c}").into()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MethodKind {
  /// (.call a) - may carry inferred receiver type for validation
  Invoke(Arc<CalcitTypeAnnotation>),
  /// (.!f a)
  InvokeNative,
  /// (.?!f a)
  InvokeNativeOptional,
  /// (.:k a)
  TagAccess,
  /// Typed access to a field on an external host object.
  ExternalAccess(Arc<CalcitTypeAnnotation>),
  /// Nullable field read produced by a typed `js-get` call.
  ExternalGet(Arc<CalcitTypeAnnotation>),
  /// Field assignment produced by a typed `js-set` call.
  ExternalSet(Arc<CalcitTypeAnnotation>),
  /// Typed method invocation on an external host object.
  ExternalInvoke(Arc<CalcitTypeAnnotation>),
  /// (.-p a)
  Access,
  /// (.?-p a)
  AccessOptional,
}

impl fmt::Display for MethodKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      MethodKind::Invoke(_) => write!(f, "invoke"),
      MethodKind::InvokeNative => write!(f, "invoke-native"),
      MethodKind::InvokeNativeOptional => write!(f, "invoke-native-optional"),
      MethodKind::TagAccess => write!(f, "tag-access"),
      MethodKind::ExternalAccess(_) => write!(f, "external-access"),
      MethodKind::ExternalGet(_) => write!(f, "external-get"),
      MethodKind::ExternalSet(_) => write!(f, "external-set"),
      MethodKind::ExternalInvoke(_) => write!(f, "external-invoke"),
      MethodKind::Access => write!(f, "access"),
      MethodKind::AccessOptional => write!(f, "access-optional"),
    }
  }
}
