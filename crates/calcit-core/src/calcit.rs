mod calcit_impl;
mod calcit_struct;
mod calcit_trait;
mod compare;
// Phase 3 stages the typed patch executor before exposing language syntax.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod data_patch;
pub mod data_shape;
mod enum_value;
mod fns;
mod list;
mod local;
mod proc_failure;
mod proc_name;
#[cfg(test)]
mod proc_schema_tests;
mod struct_value;
mod sum_type;
mod symbol;
mod syntax_name;
mod thunk;
pub mod type_annotation;
pub mod type_expr;
pub mod type_id;
pub mod type_refs;
pub mod union_def;

use core::cmp::Ord;
use std::cmp::Eq;
use std::cmp::Ordering;
use std::cmp::Ordering::*;
use std::fmt;
use std::fmt::Display;
use std::fmt::Write;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use cirru_edn::EdnAnyRef;
use cirru_edn::{Edn, EdnTag};
use cirru_parser::Cirru;
use finger_vec::FingerVec;
use serde::Serialize;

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
pub use fns::trailing_option_arg_count;
pub use fns::{CalcitArgLabel, CalcitFn, CalcitFnArgs, CalcitFnCallShape, CalcitFnDefRef, CalcitFnUsageMeta, CalcitMacro, CalcitScope};
pub use fns::{ParamShape, ParamShapeToken, compare_param_shapes, validate_definition_schema_shape};
pub use list::{CalcitCallKind, CalcitList, CalcitListView, CalcitNumberBinaryOp};
pub use local::CalcitLocal;
pub use proc_failure::ProcFailure;
pub use proc_name::{CalcitProc, ProcArity, ProcTypeSignature};
pub use struct_value::{CalcitStructValue, empty_struct_values};
pub use sum_type::{CalcitEnumDef, EnumVariant};
pub use symbol::{CalcitImport, CalcitSymbolInfo, ImportInfo};
pub use syntax_name::{CalcitSyntax, SyntaxTypeSignature};
pub use thunk::{CalcitThunk, CalcitThunkInfo};
pub(crate) use type_annotation::checkpoint_type_slot_declarations;
#[cfg(test)]
pub(crate) use type_annotation::set_def_code_lookup_hook_for_test;
pub(crate) use type_annotation::type_alias_declaration;
pub use type_annotation::{
  CalcitFnTypeAnnotation, CalcitGenericBound, CalcitNumericRefinement, CalcitTypeAnnotation, DYNAMIC_TYPE, FnOpenReason,
  FnOpenReasonNote, MacroCapability, MacroExpansionType, MacroSignature, MacroSyntaxType, NullableOrigin, PASS_EFFECTS_FEATURE,
  SchemaKind, brief_type_of_value, clear_type_slots, configure_entry_type_slots, declared_type_form, entry_type_slots,
  install_entry_type_slots, pop_type_slot_override, push_type_slot_override, register_type_slot, resolve_type_slot,
  value_matches_type_annotation, with_type_annotation_warning_context,
};
pub use type_id::{CanonicalTypeIdError, CompiledAnyTypeId, canonical_type_hash, canonical_type_key};
pub use union_def::{CalcitUnionDef, UnionMemberKind};

use compare::{
  compare_any_ref_values, compare_calcit_enum_values, compare_calcit_impl_values, compare_calcit_struct_values,
  compare_calcit_trait_values, compare_map_values, compare_set_values, compare_struct_values,
};

use crate::call_stack::CallStackList;

/// dead simple counter for ID generator, better use nanoid in business
static ID_GEN: AtomicUsize = AtomicUsize::new(0);

/// dynamic data defined in Calcit
#[derive(Debug, Clone)]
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

impl fmt::Display for Calcit {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use Calcit::*;
    match self {
      Nil => f.write_str("nil"),
      Unit => f.write_str("&unit"),
      Bool(v) => write!(f, "{v}"),
      Number(n) => write!(f, "{n}"),
      Symbol { sym, .. } => write!(f, "'{sym}"),
      Local(CalcitLocal { sym, .. }) => write!(f, "'{sym}"),
      Import(CalcitImport { ns, def, .. }) => write!(f, "{ns}/{def}"),
      Registered(alias) => write!(f, "{alias}"),
      Tag(s) => write!(f, ":{s}"),
      Str(s) => {
        if is_simple_str(s) {
          write!(f, "|{s}")
        } else {
          f.write_str("\"|")?;
          for c in s.chars() {
            if cirru_edn::is_simple_char(c) {
              f.write_char(c)?;
            } else {
              write!(f, "{}", c.escape_default())?;
            }
          }
          f.write_char('"')
        }
      }
      Thunk(thunk) => match thunk {
        CalcitThunk::Code { code, .. } => write!(f, "(&thunk _ {code})"),
      },
      CirruQuote(code) => write!(f, "(&cirru-quote {code})"),
      Ref(name, _locked_pair) => write!(f, "(&ref {name} ...)"),
      Enum(value) => {
        f.write_str("(%:: ")?;
        match &value.sum_type {
          Some(enum_def) => write!(f, "'{}", enum_def.name())?,
          None => f.write_char('_')?,
        }
        write!(f, " {}", value.tag)?;
        for item in value.extra.iter() {
          write!(f, " {item}")?;
        }
        f.write_char(')')
      }
      Buffer(buf) => {
        f.write_str("(&buffer")?;
        if buf.len() > 8 {
          write!(
            f,
            " {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} ..+{}",
            buf[0],
            buf[1],
            buf[2],
            buf[3],
            buf[4],
            buf[5],
            buf[6],
            buf[7],
            buf.len() - 8
          )?;
        } else {
          for b in buf.iter() {
            write!(f, " {b:02x}")?;
          }
        }
        f.write_char(')')
      }
      BufList(items) => {
        let items = items.lock().expect("BufList lock");
        write!(f, "(&buf-list count={})", items.len())
      }
      Recur(xs) => {
        f.write_str("(&recur")?;
        for x in &**xs {
          write!(f, " {x}")?;
        }
        f.write_char(')')
      }
      List(xs) => {
        f.write_str("([]")?;
        xs.traverse_result(&mut |x| write!(f, " {x}"))?;
        f.write_char(')')
      }
      Set(xs) => {
        f.write_str("(#{}")?;
        for x in xs {
          write!(f, " {x}")?;
        }
        f.write_char(')')
      }
      Map(xs) => {
        f.write_str("({}")?;
        for (k, v) in xs {
          write!(f, " ({k} {v})")?;
        }
        f.write_char(')')
      }
      Struct(CalcitStructValue { struct_ref, values, .. }) => {
        if struct_value::ANONYMOUS_STRUCT_NAME == struct_ref.name.ref_str() {
          f.write_str("(%{} _")?;
        } else {
          write!(f, "(%{{}} '{}", struct_ref.name)?;
        }
        for idx in 0..struct_ref.fields.len() {
          write!(f, " (:{} {})", struct_ref.fields[idx], values[idx])?;
        }
        f.write_char(')')
      }
      StructDef(struct_def) => {
        write!(f, "(%struct-def '{}", struct_def.name)?;
        for (k, t) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
          write!(f, " (:{k} {})", t.to_brief_string())?;
        }
        f.write_char(')')
      }
      UnionDef(union_def) => {
        write!(f, "(%union-def '{}", union_def.name)?;
        for member in union_def.member_forms.iter() {
          write!(f, " {member}")?;
        }
        f.write_char(')')
      }
      EnumDef(enum_def) => {
        write!(f, "(%enum-def '{}", enum_def.name())?;
        for variant in enum_def.variants() {
          write!(f, " (:{}", variant.tag)?;
          for t in variant.payload_types() {
            write!(f, " {}", t.to_brief_string())?;
          }
          f.write_char(')')?;
        }
        f.write_char(')')
      }
      Trait(t) => write!(f, "{t}"),
      DynTrait(dt) => write!(f, "(&dyn {})", dt.trait_def.name),
      Impl(impl_def) => {
        write!(f, "(%impl :{}", impl_def.name())?;
        for idx in 0..impl_def.fields().len() {
          write!(f, " (:{} {})", impl_def.fields()[idx], impl_def.values[idx])?;
        }
        f.write_char(')')
      }
      Proc(name) => write!(f, "(&proc {name})"),
      Macro { info, .. } => {
        write!(f, "(&macro {} (", info.name)?;
        for (idx, a) in info.args.iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          write!(f, "{a}")?;
        }
        f.write_str(") (")?;
        for (idx, b) in info.body.iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          f.write_str(&format_to_lisp(b))?;
        }
        f.write_str("))")
      }
      Fn { info, .. } => {
        write!(f, "(&fn {} (", info.name)?;
        match &*info.args {
          CalcitFnArgs::MarkedArgs(xs) => {
            for (idx, a) in xs.iter().enumerate() {
              if idx > 0 {
                f.write_char(' ')?;
              }
              write!(f, "{a}")?;
            }
          }
          CalcitFnArgs::Args(xs) => {
            for (idx, a) in xs.iter().enumerate() {
              if idx > 0 {
                f.write_char(' ')?;
              }
              f.write_str(&CalcitLocal::read_name(*a))?;
            }
          }
        }
        f.write_str(") ")?;
        for (idx, b) in info.body.iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          f.write_str(&format_to_lisp(b))?;
        }
        f.write_char(')')
      }
      Syntax(name, _ns) => write!(f, "(&syntax {name})"),
      Method(name, method_kind) => match method_kind {
        MethodKind::Invoke(_) => write!(f, ".{name}"),
        MethodKind::Access => write!(f, ".-{name}"),
        MethodKind::InvokeNative => write!(f, ".!{name}"),
        MethodKind::TagAccess | MethodKind::ExternalAccess(_) => write!(f, ".:{name}"),
        MethodKind::ExternalGet(_) => write!(f, "(js-get :{name})"),
        MethodKind::ExternalSet(_) => write!(f, "(js-set :{name})"),
        MethodKind::ExternalInvoke(_) => write!(f, ".{name}"),
        MethodKind::AccessOptional => write!(f, ".?-{name}"),
        MethodKind::InvokeNativeOptional => write!(f, ".?!{name}"),
      },
      RawCode(_, code) => write!(f, "(&raw-code {code})"),
      AnyBox(_) => f.write_str("(&any-box)"),
      AnyRef(_r) => f.write_str("(&any-ref ...)"),
    }
  }
}

fn is_simple_str(tok: &str) -> bool {
  tok.chars().all(cirru_edn::is_simple_char)
}

/// display data into Lisp style for readability
pub fn format_to_lisp(x: &Calcit) -> String {
  use Calcit::*;
  match x {
    List(ys) => {
      let mut s = String::from("(");
      for (idx, y) in ys.iter().enumerate() {
        if idx > 0 {
          s.push(' ');
        }
        s.push_str(&format_to_lisp(y));
      }
      s.push(')');
      s
    }
    Symbol { sym, .. } => sym.to_string(),
    Local(CalcitLocal { sym, .. }) => sym.to_string(),
    Import(CalcitImport { ns, def, .. }) => format!("{ns}/{def}"),
    Registered(alias) => format!("{alias}"),
    Tag(s) => format!(":{s}"),
    Syntax(s, _ns) => s.to_string(),
    Proc(s) => s.to_string(),
    a => format!("{a}"),
  }
}

/// Hash a value on its own so unordered containers can combine entry hashes without sorting.
fn standalone_hash<T: Hash>(value: &T) -> u64 {
  use std::hash::BuildHasher;
  // A fixed-seed foldhash: much cheaper to set up per entry than SipHash, still well mixed
  // so `wrapping_add` over entries keeps distinct maps apart.
  foldhash::quality::FixedState::with_seed(0).hash_one(value)
}

impl Hash for Calcit {
  fn hash<H>(&self, _state: &mut H)
  where
    H: Hasher,
  {
    use Calcit::*;
    match self {
      Nil => "nil:".hash(_state),
      Unit => "unit:".hash(_state),
      Bool(v) => {
        "bool:".hash(_state);
        v.hash(_state);
      }
      Number(n) => {
        "number:".hash(_state);
        // hash the full bit pattern: `as usize` collapsed every negative number and every
        // fraction below 1 into bucket 0, turning maps keyed by them into linear scans.
        // `0.0 == -0.0` under Eq, so both must hash alike; NaN is normalized to one pattern.
        let bits = if *n == 0.0 {
          0u64
        } else if n.is_nan() {
          f64::NAN.to_bits()
        } else {
          n.to_bits()
        };
        bits.hash(_state)
      }
      Symbol { sym, .. } => {
        "symbol:".hash(_state);
        sym.hash(_state);
        // probaly no need, also won't be used in hashing
        // ns.hash(_state);
      }
      Local(CalcitLocal { sym, .. }) => {
        "local:".hash(_state);
        sym.hash(_state);
      }
      Import(CalcitImport { ns, def, .. }) => {
        "import:".hash(_state);
        ns.hash(_state);
        def.hash(_state);
      }
      Registered(alias) => {
        "registered:".hash(_state);
        alias.hash(_state);
      }
      Tag(s) => {
        "tag:".hash(_state);
        s.hash(_state);
      }
      Str(s) => {
        "string:".hash(_state);
        s.hash(_state);
      }
      Thunk(..) => {
        unreachable!("thunk should not be used in hashing")
      }
      Ref(name, _locked_pair) => {
        "ref:".hash(_state);
        name.hash(_state);
      }
      Enum(CalcitEnumValue { tag, extra, sum_type: _ }) => {
        "tuple:".hash(_state);
        tag.hash(_state);
        extra.hash(_state);
        // enum prototype is internal metadata, not used in hashing
      }
      Buffer(buf) => {
        "buffer:".hash(_state);
        buf.hash(_state);
      }
      BufList(items) => {
        "buf-list:".hash(_state);
        // BufList is mutable, so it has identity semantics like `Ref`: content-based hashing
        // would change after a push and lose the value inside any hashed container.
        (Arc::as_ptr(items) as usize).hash(_state);
      }
      CirruQuote(code) => {
        "cirru-quote:".hash(_state);
        code.hash(_state);
      }
      Recur(v) => {
        // distinct from `List`: a `recur` request is control flow, not list data
        "recur:".hash(_state);
        v.hash(_state);
      }
      List(v) => {
        "list:".hash(_state);
        v.hash(_state);
      }
      Set(v) => {
        "set:".hash(_state);
        v.size().hash(_state);
        // order-independent combination: no sorting, no allocation, equal sets hash alike
        v.iter().fold(0u64, |acc, x| acc.wrapping_add(standalone_hash(x))).hash(_state);
      }
      Map(v) => {
        "map:".hash(_state);
        v.size().hash(_state);
        v.iter()
          .fold(0u64, |acc, entry| acc.wrapping_add(standalone_hash(&entry)))
          .hash(_state);
      }
      Struct(CalcitStructValue { struct_ref, values, .. }) => {
        "record:".hash(_state);
        struct_ref.name.hash(_state);
        struct_ref.definition_ref.hash(_state);
        struct_ref.fields.hash(_state);
        values.hash(_state);
      }
      StructDef(struct_def) => {
        let CalcitStructDef {
          definition_ref,
          name,
          fields,
          field_types,
          generics,
          where_bounds,
          field_defaults,
          impls,
          ..
        } = struct_def.as_ref();
        "struct:".hash(_state);
        definition_ref.hash(_state);
        name.hash(_state);
        fields.hash(_state);
        field_types.hash(_state);
        generics.hash(_state);
        where_bounds.hash(_state);
        field_defaults.hash(_state);
        for imp in impls {
          imp.name().hash(_state);
          imp.origin().hash(_state);
          imp.fields().hash(_state);
          imp.values.hash(_state);
        }
      }
      UnionDef(union_def) => {
        "union:".hash(_state);
        union_def.definition_ref().hash(_state);
        union_def.name.hash(_state);
        union_def.member_forms.hash(_state);
      }
      EnumDef(enum_def) => {
        "enum:".hash(_state);
        enum_def.definition_ref().hash(_state);
        enum_def.name().hash(_state);
        enum_def.generics().hash(_state);
        enum_def.where_bounds().hash(_state);
        for v in enum_def.variants() {
          v.tag.hash(_state);
          for t in v.payload_types() {
            t.hash(_state);
          }
        }
      }
      Proc(name) => {
        "proc:".hash(_state);
        name.hash(_state);
      }
      Macro { id: gen_id, .. } => {
        "macro:".hash(_state);
        // name.hash(_state);
        gen_id.hash(_state);
      }
      Fn { id: gen_id, .. } => {
        "fn:".hash(_state);
        // name.hash(_state);
        gen_id.hash(_state);
      }
      Syntax(name, _ns) => {
        "syntax:".hash(_state);
        // syntax name can be used as identity
        name.as_ref().hash(_state);
      }
      Method(name, call_native) => {
        "method:".hash(_state);
        name.hash(_state);
        call_native.hash(_state);
      }
      RawCode(_name, code) => {
        "raw-code:".hash(_state);
        code.hash(_state);
      }
      Trait(t) => {
        "trait:".hash(_state);
        t.hash(_state);
      }
      DynTrait(dt) => {
        "dyn-trait:".hash(_state);
        dt.trait_def.hash(_state);
        dt.value.hash(_state);
      }
      Impl(impl_def) => {
        "impl:".hash(_state);
        impl_def.name.hash(_state);
        impl_def.origin.hash(_state);
        impl_def.fields.hash(_state);
        impl_def.values.hash(_state);
      }
      AnyBox(boxed) => {
        "any-box:".hash(_state);
        boxed.type_hash.hash(_state);
        boxed.type_key.hash(_state);
        boxed.value.hash(_state);
      }
      AnyRef(_) => {
        "any-ref:".hash(_state);
      }
    }
  }
}

/// Value equality for numbers: `NaN` equals `NaN` and `0` equals `-0`,
/// so `Eq`, `Ord` and `Hash` agree on every number.
pub fn number_value_eq(a: f64, b: f64) -> bool {
  a == b || (a.is_nan() && b.is_nan())
}

/// Total order for numbers: `-inf < ... < -0 == 0 < ... < inf < NaN`.
/// Unlike `f64::total_cmp`, `-0` and `0` compare equal to match value equality.
pub fn number_total_cmp(a: f64, b: f64) -> Ordering {
  match (a.is_nan(), b.is_nan()) {
    (true, true) => Ordering::Equal,
    (true, false) => Ordering::Greater,
    (false, true) => Ordering::Less,
    (false, false) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
  }
}

impl Ord for Calcit {
  fn cmp(&self, other: &Self) -> Ordering {
    use Calcit::*;

    match (self, other) {
      (Nil, Nil) => Equal,
      (Nil, _) => Less,
      (_, Nil) => Greater,

      (Unit, Unit) => Equal,
      (Unit, _) => Less,
      (_, Unit) => Greater,

      (Bool(a), Bool(b)) => a.cmp(b),
      (Bool(_), _) => Less,
      (_, Bool(_)) => Greater,

      (Number(a), Number(b)) => number_total_cmp(*a, *b),
      (Number(_), _) => Less,
      (_, Number(_)) => Greater,

      (Symbol { sym: a, .. }, Symbol { sym: b, .. }) => a.cmp(b),
      (Symbol { .. }, _) => Less,
      (_, Symbol { .. }) => Greater,

      (Local(CalcitLocal { sym: a, .. }), Local(CalcitLocal { sym: b, .. })) => a.cmp(b),
      (Local { .. }, _) => Less,
      (_, Local { .. }) => Greater,

      (Import(CalcitImport { ns: a, def: a1, .. }), Import(CalcitImport { ns: b, def: b1, .. })) => a.cmp(b).then(a1.cmp(b1)),
      (Import { .. }, _) => Less,
      (_, Import { .. }) => Greater,

      (Registered(a), Registered(b)) => a.cmp(b),
      (Registered(_), _) => Less,
      (_, Registered(_)) => Greater,

      (Tag(a), Tag(b)) => a.cmp(b),
      (Tag(_), _) => Less,
      (_, Tag(_)) => Greater,

      (Str(a), Str(b)) => a.cmp(b),
      (Str(_), _) => Less,
      (_, Str(_)) => Greater,

      (Thunk(a), Thunk(b)) => a.cmp(b),
      (Thunk(_), _) => Less,
      (_, Thunk(_)) => Greater,

      (CirruQuote(a), CirruQuote(b)) => a.cmp(b),
      (CirruQuote(_), _) => Less,
      (_, CirruQuote(_)) => Greater,

      (Ref(a, _), Ref(b, _)) => a.cmp(b),
      (Ref(_, _), _) => Less,
      (_, Ref(_, _)) => Greater,

      (
        Enum(CalcitEnumValue {
          tag: a0, extra: extra0, ..
        }),
        Enum(CalcitEnumValue {
          tag: a1, extra: extra1, ..
        }),
      ) => match a0.cmp(a1) {
        Equal => extra0.cmp(extra1),
        v => v,
      },
      (Enum { .. }, _) => Less,
      (_, Enum { .. }) => Greater,

      (Buffer(buf1), Buffer(buf2)) => buf1.cmp(buf2),
      (Buffer(..), _) => Less,
      (_, Buffer(..)) => Greater,

      // identity order, see the note in `Hash`; never locks, so comparing a list with itself is safe
      (BufList(a), BufList(b)) => (Arc::as_ptr(a) as usize).cmp(&(Arc::as_ptr(b) as usize)),
      (BufList(_), _) => Less,
      (_, BufList(_)) => Greater,

      (Recur(a), Recur(b)) => a.cmp(b),
      (Recur(_), _) => Less,
      (_, Recur(_)) => Greater,

      (List(a), List(b)) => a.cmp(b),
      (List(_), _) => Less,
      (_, List(_)) => Greater,

      (Set(a), Set(b)) => compare_set_values(a, b),
      (Set(_), _) => Less,
      (_, Set(_)) => Greater,

      (Map(a), Map(b)) => compare_map_values(a, b),
      (Map(_), _) => Less,
      (_, Map(_)) => Greater,

      (Struct(a), Struct(b)) => compare_struct_values(a, b),
      (Struct { .. }, _) => Less,
      (_, Struct { .. }) => Greater,

      (StructDef(a), StructDef(b)) => compare_calcit_struct_values(a, b),
      (StructDef { .. }, _) => Less,
      (_, StructDef { .. }) => Greater,

      (EnumDef(a), EnumDef(b)) => compare_calcit_enum_values(a, b),
      (EnumDef { .. }, _) => Less,
      (_, EnumDef { .. }) => Greater,

      (UnionDef(a), UnionDef(b)) => a
        .name
        .cmp(&b.name)
        .then_with(|| a.definition_ref().cmp(&b.definition_ref()))
        .then_with(|| a.member_forms.cmp(&b.member_forms)),
      (UnionDef { .. }, _) => Less,
      (_, UnionDef { .. }) => Greater,

      (Trait(a), Trait(b)) => compare_calcit_trait_values(a, b),
      (Trait { .. }, _) => Less,
      (_, Trait { .. }) => Greater,

      (DynTrait(a), DynTrait(b)) => compare_calcit_trait_values(&a.trait_def, &b.trait_def).then_with(|| a.value.cmp(&b.value)),
      (DynTrait(_), _) => Less,
      (_, DynTrait(_)) => Greater,

      (Impl(a), Impl(b)) => compare_calcit_impl_values(a, b),
      (Impl { .. }, _) => Less,
      (_, Impl { .. }) => Greater,
      (Proc(a), Proc(b)) => a.cmp(b),
      (Proc(_), _) => Less,
      (_, Proc(_)) => Greater,

      (Macro { id: a, .. }, Macro { id: b, .. }) => a.cmp(b),
      (Macro { .. }, _) => Less,
      (_, Macro { .. }) => Greater,

      (Fn { id: a, .. }, Fn { id: b, .. }) => a.cmp(b), // compared with nanoid
      (Fn { .. }, _) => Less,
      (_, Fn { .. }) => Greater,

      (Syntax(a, _), Syntax(b, _)) => a.cmp(b),
      (Syntax(..), _) => Less,
      (_, Syntax(..)) => Greater,

      (Method(a, na), Method(b, nb)) => match a.cmp(b) {
        Equal => na.cmp(nb),
        v => v,
      },
      (Method(..), _) => Less,
      (_, Method(..)) => Greater,

      (RawCode(_, a), RawCode(_, b)) => a.cmp(b),
      (RawCode(..), _) => Less,
      (_, RawCode(..)) => Greater,

      (AnyBox(a), AnyBox(b)) => a.type_key.cmp(&b.type_key).then_with(|| a.value.cmp(&b.value)),
      (AnyBox(..), _) => Less,
      (_, AnyBox(..)) => Greater,

      (AnyRef(a), AnyRef(b)) => compare_any_ref_values(a, b),
    }
  }
}

impl PartialOrd for Calcit {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Eq for Calcit {}

impl PartialEq for Calcit {
  fn eq(&self, other: &Self) -> bool {
    use Calcit::*;

    match (self, other) {
      (Nil, Nil) => true,
      (Unit, Unit) => true,
      (Bool(a), Bool(b)) => a == b,
      (Number(a), Number(b)) => number_value_eq(*a, *b),
      (Symbol { sym: a, .. }, Symbol { sym: b, .. }) => a == b,
      (Local(CalcitLocal { sym: a, .. }), Local(CalcitLocal { sym: b, .. })) => a == b,
      (Registered(a), Registered(b)) => a == b,

      (Import(CalcitImport { ns: a, def: a1, .. }), Import(CalcitImport { ns: b, def: b1, .. })) => a == b && a1 == b1,
      (Tag(a), Tag(b)) => a == b,
      (Str(a), Str(b)) => a == b,
      (Thunk(a), Thunk(b)) => a == b,
      (Ref(a, _), Ref(b, _)) => a == b,
      (Enum(a), Enum(b)) => a == b,
      (Buffer(b), Buffer(d)) => b == d,
      (BufList(a), BufList(b)) => Arc::ptr_eq(a, b),
      (CirruQuote(b), CirruQuote(d)) => b == d,
      (List(a), List(b)) => a == b,
      (Set(a), Set(b)) => a == b,
      (Map(a), Map(b)) => a == b,
      (Struct(a), Struct(b)) => a == b,
      (StructDef(a), StructDef(b)) => a == b,
      (EnumDef(a), EnumDef(b)) => a == b,
      (UnionDef(a), UnionDef(b)) => a == b,
      (Trait(a), Trait(b)) => a == b,
      (DynTrait(a), DynTrait(b)) => a == b,
      (Impl(a), Impl(b)) => a == b,
      (Proc(a), Proc(b)) => a == b,
      (Macro { id: a, .. }, Macro { id: b, .. }) => a == b,
      // functions compared with nanoid
      (Fn { id: a, .. }, Fn { id: b, .. }) => a == b,
      (Syntax(a, _), Syntax(b, _)) => a == b,
      (Method(a, b), Method(c, d)) => a == c && b == d,
      (AnyBox(a), AnyBox(b)) => a == b,
      (AnyRef(a), AnyRef(b)) => a == b,
      (_, _) => false,
    }
  }
}

impl From<FingerVec<Calcit>> for Calcit {
  fn from(xs: FingerVec<Calcit>) -> Calcit {
    Calcit::List(Arc::new(CalcitList::List(xs)))
  }
}

impl From<Vec<Calcit>> for Calcit {
  fn from(xs: Vec<Calcit>) -> Calcit {
    Calcit::List(Arc::new(CalcitList::Vector(xs)))
  }
}

impl From<&FingerVec<Calcit>> for Calcit {
  fn from(xs: &FingerVec<Calcit>) -> Calcit {
    Calcit::List(Arc::new(CalcitList::from(xs)))
  }
}

pub const CORE_NS: &str = "calcit.core";

/// Schema feature marking a reviewed decode boundary: a function that takes
/// open Dynamic input and returns a concrete type (#2541).
pub const DECODE_BOUNDARY_FEATURE: &str = "decode-boundary";

/// Why a schema may not declare `:decode-boundary`, if it may not: the marker
/// needs a function whose parameters contain Dynamic and whose return does not.
pub fn decode_boundary_shape_error(annotation: &CalcitTypeAnnotation) -> Option<String> {
  fn contains_dynamic(annotation: &CalcitTypeAnnotation) -> bool {
    use CalcitTypeAnnotation as T;
    match annotation {
      T::Dynamic | T::DynFn => true,
      T::List(inner) | T::Set(inner) | T::Ref(inner, _) | T::Nullable(inner, _) | T::Variadic(inner) => contains_dynamic(inner),
      T::Map(key, value) => contains_dynamic(key) || contains_dynamic(value),
      T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) | T::Tuple(args) => args.iter().any(|arg| contains_dynamic(arg)),
      T::Fn(signature) => {
        signature.arg_types.iter().any(|arg| contains_dynamic(arg))
          || signature.rest_type.as_ref().is_some_and(|rest| contains_dynamic(rest))
          || contains_dynamic(&signature.return_type)
      }
      _ => false,
    }
  }
  let declares =
    |features: &std::collections::HashSet<cirru_edn::EdnTag>| features.iter().any(|tag| tag.ref_str() == DECODE_BOUNDARY_FEATURE);
  match annotation {
    CalcitTypeAnnotation::Fn(signature) if declares(&signature.features) => {
      let dynamic_input = signature.arg_types.iter().any(|arg| contains_dynamic(arg))
        || signature.rest_type.as_ref().is_some_and(|rest| contains_dynamic(rest));
      if !dynamic_input {
        Some(
          "`:decode-boundary` needs a parameter that contains Dynamic; a function with only concrete inputs decodes nothing".to_owned(),
        )
      } else if contains_dynamic(&signature.return_type) {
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

impl Calcit {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcitErrKind {
  Syntax,
  Type,
  Arity,
  Var,
  Effect,
  Unexpected,
  Unimplemented,
}

impl fmt::Display for CalcitErrKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use CalcitErrKind::*;

    f.write_str(match self {
      Syntax => "Syntax",
      Type => "Type",
      Arity => "Arity",
      Var => "Var",
      Effect => "Effect",
      Unexpected => "Unexpected",
      Unimplemented => "Unimplemented",
    })
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalcitErrProvenance {
  pub kind: String,
  pub operation: String,
  pub definition: Option<String>,
  pub path: Option<String>,
  pub r#type: String,
  pub output_type: String,
  pub flow: String,
  pub migration: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcitErr {
  pub kind: CalcitErrKind,
  pub msg: String,
  pub code: Option<String>,
  pub warnings: Box<Vec<LocatedWarning>>,
  pub location: Option<Arc<NodeLocation>>,
  pub stack: CallStackList,
  /// Additional hint for error, such as usage examples
  pub hint: Option<Box<str>>,
  /// A bounded, deterministic explanation of where an open type entered the failing relation.
  pub provenance: Box<Vec<CalcitErrProvenance>>,
}

impl fmt::Display for CalcitErr {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "[{} Error] {}", self.kind, self.headline())?;
    if let Some(location) = &self.location {
      write!(f, "\n  at {location}")?;
    }
    if !self.warnings.is_empty() {
      f.write_str("\n")?;
      LocatedWarning::print_list(&self.warnings);
    }
    if let Some(hint) = &self.hint {
      write!(f, "\n\n{hint}")?;
    }
    Ok(())
  }
}

impl From<String> for CalcitErr {
  /// hope this does not add extra costs
  fn from(msg: String) -> Self {
    CalcitErr {
      kind: CalcitErrKind::Unexpected,
      msg,
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: None,
      provenance: Box::default(),
    }
  }
}

impl CalcitErr {
  pub fn use_str<T: Into<String>>(kind: CalcitErrKind, msg: T) -> Self {
    CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: None,
      provenance: Box::default(),
    }
  }

  pub fn err_str<T: Into<String>>(kind: CalcitErrKind, msg: T) -> Result<Calcit, Self> {
    Err(CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: None,
      provenance: Box::default(),
    })
  }

  pub fn err_nodes<T: Into<String>>(kind: CalcitErrKind, msg: T, nodes: &[Calcit]) -> Result<Calcit, Self> {
    Err(CalcitErr {
      kind,
      msg: format!("{} {}", msg.into(), CalcitList::from(nodes)),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: None,
      provenance: Box::default(),
    })
  }

  pub fn err_str_location<T: Into<String>>(kind: CalcitErrKind, msg: T, location: Option<Arc<NodeLocation>>) -> Result<Calcit, Self> {
    Err(CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location,
      hint: None,
      provenance: Box::default(),
    })
  }
  pub fn use_msg_stack<T: Into<String>>(kind: CalcitErrKind, msg: T, stack: &CallStackList) -> Self {
    CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: stack.to_owned(),
      location: None,
      hint: None,
      provenance: Box::default(),
    }
  }
  pub fn use_msg_stack_location<T: Into<String>>(
    kind: CalcitErrKind,
    msg: T,
    stack: &CallStackList,
    location: Option<NodeLocation>,
  ) -> Self {
    CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: stack.to_owned(),
      location: location.map(Arc::new),
      hint: None,
      provenance: Box::default(),
    }
  }

  pub fn use_msg_stack_location_with_hint<T: Into<String>, H: Into<String>>(
    kind: CalcitErrKind,
    msg: T,
    stack: &CallStackList,
    location: Option<NodeLocation>,
    hint: H,
  ) -> Self {
    CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: stack.to_owned(),
      location: location.map(Arc::new),
      hint: Some(hint.into().into_boxed_str()),
      provenance: Box::default(),
    }
  }

  pub fn use_msg_stack_location_with_code<T: Into<String>, C: Into<String>>(
    kind: CalcitErrKind,
    msg: T,
    code: C,
    stack: &CallStackList,
    location: Option<NodeLocation>,
  ) -> Self {
    CalcitErr {
      kind,
      msg: msg.into(),
      code: Some(code.into()),
      warnings: Box::default(),
      stack: stack.to_owned(),
      location: location.map(Arc::new),
      hint: None,
      provenance: Box::default(),
    }
  }

  /// Create error with hint (for examples and usage guidance)
  pub fn err_str_with_hint<T: Into<String>, H: Into<String>>(kind: CalcitErrKind, msg: T, hint: H) -> Result<Calcit, Self> {
    Err(CalcitErr {
      kind,
      msg: msg.into(),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: Some(hint.into().into_boxed_str()),
      provenance: Box::default(),
    })
  }

  /// Create error with hint and nodes display
  pub fn err_nodes_with_hint<T: Into<String>, H: Into<String>>(
    kind: CalcitErrKind,
    msg: T,
    nodes: &[Calcit],
    hint: H,
  ) -> Result<Calcit, Self> {
    Err(CalcitErr {
      kind,
      msg: format!("{} {}", msg.into(), CalcitList::from(nodes)),
      code: None,
      warnings: Box::default(),
      stack: CallStackList::default(),
      location: None,
      hint: Some(hint.into().into_boxed_str()),
      provenance: Box::default(),
    })
  }

  pub fn headline(&self) -> String {
    if let Some(code) = &self.code {
      format!("[{code}] {}", self.msg)
    } else {
      self.msg.clone()
    }
  }

  pub fn code(&self) -> Option<&str> {
    self.code.as_deref()
  }

  /// Attach a diagnostic code (#2698) to an error built without one.
  pub fn with_code<C: Into<String>>(mut self, code: C) -> Self {
    self.code = Some(code.into());
    self
  }
}

/// location of node in Snapshot
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeLocation {
  pub ns: Arc<str>,
  pub def: Arc<str>,
  pub coord: Arc<Vec<u16>>,
}

impl Serialize for NodeLocation {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    use serde::ser::SerializeStruct;
    let mut state = serializer.serialize_struct("NodeLocation", 3)?;
    state.serialize_field("ns", self.ns.as_ref())?;
    state.serialize_field("def", self.def.as_ref())?;
    state.serialize_field("coord", self.coord.as_ref())?;
    state.end()
  }
}

impl From<NodeLocation> for Edn {
  fn from(v: NodeLocation) -> Self {
    Edn::map_from_iter([
      (Edn::tag("ns"), v.ns.into()),
      (Edn::tag("def"), v.def.into()),
      (Edn::tag("coord"), (*v.coord).to_owned().into()),
    ])
  }
}

impl From<&NodeLocation> for Edn {
  fn from(v: &NodeLocation) -> Self {
    v.to_owned().into()
  }
}

impl fmt::Display for NodeLocation {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if self.coord.is_empty() {
      write!(f, "{}/{}", self.ns, self.def)
    } else {
      write!(f, "{}/{} @{}", self.ns, self.def, self.coord_string())
    }
  }
}

impl NodeLocation {
  pub fn new(ns: Arc<str>, def: Arc<str>, coord: Arc<Vec<u16>>) -> Self {
    NodeLocation { ns, def, coord }
  }

  /// Return the dot-joined AST coordinate string, or empty when no coordinate is set.
  pub fn coord_string(&self) -> String {
    if self.coord.is_empty() {
      String::new()
    } else {
      self.coord.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(".")
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedWarning {
  message: String,
  location: NodeLocation,
  code: Option<String>,
  hint: Option<String>,
  expected: Option<String>,
  actual: Option<String>,
}

impl Display for LocatedWarning {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if let Some(code) = &self.code {
      write!(f, "[{code}] {} @{}", self.message, self.location)?;
    } else {
      write!(f, "{} @{}", self.message, self.location)?;
    }
    if let Some(hint) = &self.hint {
      write!(f, "\n  hint: {hint}")?;
    }
    Ok(())
  }
}

/// warning from static checking of macro expanding
impl LocatedWarning {
  pub fn new(msg: String, location: NodeLocation) -> Self {
    LocatedWarning {
      message: msg,
      location,
      code: None,
      hint: None,
      expected: None,
      actual: None,
    }
  }

  pub fn new_with_detail(msg: String, location: NodeLocation, code: Option<String>, hint: Option<String>) -> Self {
    LocatedWarning {
      message: msg,
      location,
      code,
      hint,
      expected: None,
      actual: None,
    }
  }

  pub fn new_with_types(msg: String, location: NodeLocation, code: Option<String>, expected: String, actual: String) -> Self {
    LocatedWarning {
      message: msg,
      location,
      code,
      hint: None,
      expected: Some(expected),
      actual: Some(actual),
    }
  }

  pub fn as_json(&self) -> serde_json::Value {
    let code = self.code_value();
    serde_json::json!({
      "message": &self.message,
      "location": {
        "ns": self.location.ns.to_string(),
        "def": self.location.def.to_string(),
        "coord": self.location.coord.to_vec()
      },
      "code": code,
      "hint": &self.hint,
      "expected": &self.expected,
      "actual": &self.actual,
    })
  }

  pub fn message(&self) -> &str {
    &self.message
  }

  /// Add context to the message, such as the call site a body was checked for.
  pub fn append_message(&mut self, extra: &str) {
    self.message.push_str(extra);
  }

  pub fn code(&self) -> Option<&str> {
    self.code.as_deref()
  }

  pub fn location(&self) -> &NodeLocation {
    &self.location
  }

  pub fn hint(&self) -> Option<&str> {
    self.hint.as_deref()
  }

  pub fn set_hint(&mut self, hint: String) {
    self.hint = Some(hint);
  }

  pub fn expected(&self) -> Option<&str> {
    self.expected.as_deref()
  }

  pub fn actual(&self) -> Option<&str> {
    self.actual.as_deref()
  }

  fn code_value(&self) -> Option<String> {
    self.code.clone()
  }

  /// create an empty list
  pub fn default_list() -> Vec<Self> {
    vec![]
  }

  pub fn print_list(list: &Vec<Self>) {
    for warn in list {
      eprintln!("{warn}");
    }
  }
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

/// Format examples hint from program data for error messages
/// Returns a formatted string with examples if available, or None
pub fn format_examples_hint(ns: &str, def: &str) -> Option<String> {
  use crate::program;

  let examples = program::lookup_def_examples(ns, def)?;
  if examples.is_empty() {
    return None;
  }

  let mut hint = String::from("💡 Usage examples:\n");
  for (i, example) in examples.iter().enumerate() {
    // Format each example with cirru-parser
    if let Ok(formatted) = cirru_parser::format(std::slice::from_ref(example), true.into()) {
      hint.push_str(&format!("\n  Example {}:\n", i + 1));
      // Indent each line of the example
      for line in formatted.lines() {
        hint.push_str("    ");
        hint.push_str(line);
        hint.push('\n');
      }
    }
  }

  Some(hint)
}

/// Helper to format examples hint specifically for a proc
pub fn format_proc_examples_hint(proc: &CalcitProc) -> Option<String> {
  let (ns, def) = proc.get_ns_def();
  format_examples_hint(ns, def)
}

#[cfg(test)]
mod tests {
  use super::*;
  use cirru_edn::EdnTag;
  use std::collections::hash_map::DefaultHasher;
  use std::hash::{Hash, Hasher};
  use std::sync::Arc;

  fn calcit_hash(value: &Calcit) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
  }

  #[test]
  fn recur_requests_do_not_hash_like_lists() {
    let items = vec![Calcit::Number(1.0), Calcit::Number(2.0)];
    let recur = Calcit::Recur(items.clone());
    let list = Calcit::from(items);
    assert_ne!(recur, list);
    assert_ne!(calcit_hash(&recur), calcit_hash(&list));
    assert_eq!(calcit_hash(&recur), calcit_hash(&recur.clone()));
  }

  #[test]
  fn display_methods_with_literal_syntax() {
    let dynamic = Calcit::Method(Arc::from("ceil"), MethodKind::Invoke(DYNAMIC_TYPE.clone()));
    let typed = Calcit::Method(Arc::from("display-by"), MethodKind::Invoke(Arc::new(CalcitTypeAnnotation::Number)));

    assert_eq!(dynamic.to_string(), ".ceil");
    assert_eq!(typed.to_string(), ".display-by");
    assert_eq!(typed.turn_string(), ".display-by");
  }

  #[test]
  fn infers_warning_arity_from_expects_message() {
    let warning = LocatedWarning::new_with_detail(
      String::from("[Warn] sample"),
      NodeLocation::new(Arc::from("app.main"), Arc::from("gen%"), Arc::from(vec![])),
      Some(String::from("P_SAMPLE")),
      Some(String::from("hint text")),
    );
    let payload = warning.as_json();

    assert_eq!(payload.get("code").and_then(|v| v.as_str()), Some("P_SAMPLE"));
    assert_eq!(payload.get("hint").and_then(|v| v.as_str()), Some("hint text"));
  }

  #[test]
  fn infers_warning_arity_from_expected_message() {
    let warning = LocatedWarning::new(
      String::from("[Warn] fn expected 3 arguments, but received: 2"),
      NodeLocation::new(Arc::from("app.main"), Arc::from("gen%"), Arc::from(vec![])),
    );
    let payload = warning.as_json();

    assert_eq!(payload.get("code").and_then(|v| v.as_str()), None);
    assert_eq!(payload.get("hint").and_then(|v| v.as_str()), None);
  }

  #[test]
  fn cmp_sets_does_not_panic_on_same_size() {
    let mut left = rpds::HashTrieSet::new_sync();
    left.insert_mut(Calcit::Number(1.0));
    left.insert_mut(Calcit::Number(3.0));

    let mut right = rpds::HashTrieSet::new_sync();
    right.insert_mut(Calcit::Number(2.0));
    right.insert_mut(Calcit::Number(3.0));

    let lv = Calcit::Set(left);
    let rv = Calcit::Set(right);
    let ord = lv.cmp(&rv);
    assert_eq!(ord, rv.cmp(&lv).reverse());
  }

  #[test]
  fn cmp_maps_does_not_panic_on_same_size() {
    let mut left = rpds::HashTrieMap::new_sync();
    left.insert_mut(Calcit::tag("a"), Calcit::Number(1.0));
    left.insert_mut(Calcit::tag("b"), Calcit::Number(2.0));

    let mut right = rpds::HashTrieMap::new_sync();
    right.insert_mut(Calcit::tag("a"), Calcit::Number(1.0));
    right.insert_mut(Calcit::tag("b"), Calcit::Number(3.0));

    let lv = Calcit::Map(left);
    let rv = Calcit::Map(right);
    let ord = lv.cmp(&rv);
    assert_eq!(ord, rv.cmp(&lv).reverse());
  }

  #[test]
  fn cmp_structs_compares_values_when_same_name() {
    let struct_ref = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Person"), vec![EdnTag::new("age")]));
    let left = Calcit::Struct(CalcitStructValue::from_values(struct_ref.clone(), vec![Calcit::Number(1.0)]));
    let right = Calcit::Struct(CalcitStructValue::from_values(struct_ref, vec![Calcit::Number(2.0)]));

    let ord = left.cmp(&right);
    assert_eq!(ord, right.cmp(&left).reverse());
  }

  #[test]
  fn cmp_any_ref_does_not_panic() {
    let left = Calcit::AnyRef(EdnAnyRef::new(1_i64));
    let right = Calcit::AnyRef(EdnAnyRef::new(2_i64));

    let ord = left.cmp(&right);
    assert_eq!(ord, right.cmp(&left).reverse());
  }

  #[test]
  fn hash_any_ref_does_not_panic() {
    let value = Calcit::AnyRef(EdnAnyRef::new(1_i64));

    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    let _hash = hasher.finish();
  }

  #[test]
  fn symbol_local_import_are_not_cross_variant_equal() {
    let symbol = Calcit::Symbol {
      sym: Arc::from("foo"),
      info: Arc::new(CalcitSymbolInfo {
        at_def: Arc::from("demo"),
        at_ns: Arc::from("app.main"),
      }),
      location: None,
    };
    let local = Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from("foo"),
      info: Arc::new(CalcitSymbolInfo {
        at_def: Arc::from("demo"),
        at_ns: Arc::from("app.main"),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    let import = Calcit::Import(CalcitImport {
      ns: Arc::from("lib.demo"),
      def: Arc::from("foo"),
      info: Arc::new(ImportInfo::NsReferDef {
        at_def: Arc::from("demo"),
        at_ns: Arc::from("app.main"),
      }),
      def_id: None,
    });

    assert_ne!(symbol, local);
    assert_ne!(symbol, import);
    assert_ne!(local, import);
  }

  #[test]
  fn cmp_equal_matches_eq_for_complex_named_variants() {
    let trait_left = CalcitTrait::new(EdnTag::new("X"), vec![EdnTag::new("foo")], vec![DYNAMIC_TYPE.clone()]);
    let trait_right = CalcitTrait::new(EdnTag::new("X"), vec![EdnTag::new("bar")], vec![DYNAMIC_TYPE.clone()]);
    let trait_left_value = Calcit::Trait(Arc::new(trait_left.clone()));
    let trait_right_value = Calcit::Trait(Arc::new(trait_right.clone()));
    assert_ne!(trait_left_value, trait_right_value);
    assert_ne!(trait_left_value.cmp(&trait_right_value), Equal);

    // Unevaluated schema placeholders cannot be constructed by source-level
    // tests: evaluating a declaration assigns a nominal runtime identity.
    let mut schema_method = trait_left.clone();
    schema_method.runtime_id = None;
    let mut schema_field = schema_method.clone();
    schema_field.member_kinds = Arc::new(vec![CalcitTraitMemberKind::Field]);
    let schema_method_value = Calcit::Trait(Arc::new(schema_method));
    let schema_field_value = Calcit::Trait(Arc::new(schema_field));
    assert_ne!(schema_method_value, schema_field_value);
    assert_ne!(schema_method_value.cmp(&schema_field_value), Equal);

    let impl_left = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("Box"),
      origin: Some(Arc::new(trait_left)),
      fields: Arc::new(vec![EdnTag::new("foo")]),
      values: Arc::new(vec![Calcit::Number(1.0)]),
      associated_types: Arc::new(vec![]),
    }));
    let impl_right = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("Box"),
      origin: Some(Arc::new(trait_right)),
      fields: Arc::new(vec![EdnTag::new("foo")]),
      values: Arc::new(vec![Calcit::Number(1.0)]),
      associated_types: Arc::new(vec![]),
    }));
    assert_ne!(impl_left, impl_right);
    assert_ne!(impl_left.cmp(&impl_right), Equal);

    let struct_left = Calcit::StructDef(Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Person"),
      fields: Arc::new(vec![EdnTag::new("age")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }));
    let struct_right = Calcit::StructDef(Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Person"),
      fields: Arc::new(vec![EdnTag::new("age")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }));
    assert_ne!(struct_left, struct_right);
    assert_ne!(struct_left.cmp(&struct_right), Equal);

    let enum_left_struct = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
      vec![Calcit::List(Arc::new(CalcitList::Vector(vec![])))],
    );
    let enum_right_struct = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("Result"), vec![EdnTag::new("ok")])),
      vec![Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")])))],
    );
    let enum_left = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_left_struct).expect("valid enum")));
    let enum_right = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_right_struct).expect("valid enum")));
    assert_ne!(enum_left, enum_right);
    assert_ne!(enum_left.cmp(&enum_right), Equal);
  }

  #[test]
  fn enum_display_includes_variants() {
    let enum_struct = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("Result"),
        vec![EdnTag::new("ok"), EdnTag::new("err")],
      )),
      vec![
        Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
      ],
    );
    let enum_value = Calcit::EnumDef(Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid enum")));
    let text = enum_value.to_string();
    assert!(text.starts_with("(%enum-def 'Result"), "unexpected display: {text}");
    assert!(text.contains(":ok)"), "missing zero-payload variant: {text}");
    assert!(text.contains(":err :string)"), "missing payload variant: {text}");
  }

  #[test]
  fn named_data_display_uses_symbol_name() {
    let struct_value = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(EdnTag::new("TodoState"), vec![EdnTag::new("draft")])),
      vec![Calcit::Str(Arc::from(""))],
    ));
    let struct_def = Calcit::StructDef(Arc::new(CalcitStructDef::from_fields(
      EdnTag::new("TodoState"),
      vec![EdnTag::new("draft")],
    )));

    assert_eq!(struct_value.to_string(), "(%{} 'TodoState (:draft |))");
    assert!(struct_def.to_string().starts_with("(%struct-def 'TodoState"));
  }

  #[test]
  fn hash_matches_eq_for_complex_named_variants() {
    let trait_value = Calcit::Trait(Arc::new(CalcitTrait::new(
      EdnTag::new("Display"),
      vec![EdnTag::new("show")],
      vec![DYNAMIC_TYPE.clone()],
    )));
    let impl_value = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("Box"),
      origin: Some(Arc::new(CalcitTrait::new(
        EdnTag::new("Display"),
        vec![EdnTag::new("show")],
        vec![DYNAMIC_TYPE.clone()],
      ))),
      fields: Arc::new(vec![EdnTag::new("show")]),
      associated_types: Arc::new(vec![]),
      values: Arc::new(vec![Calcit::Fn {
        id: Arc::from("fn-1"),
        info: Arc::new(CalcitFn {
          name: Arc::from("show"),
          def_ns: Arc::from("app.main"),
          def_ref: None,
          usage: CalcitFnUsageMeta::default(),
          scope: Arc::new(CalcitScope::default()),
          args: Arc::new(CalcitFnArgs::Args(vec![])),
          call_shape: CalcitFnCallShape::fixed(0),
          body: vec![Calcit::Str(Arc::from("ok"))],
          generics: Arc::new(vec![]),
          where_bounds: Arc::new(vec![]),
          return_type: DYNAMIC_TYPE.clone(),
          arg_types: vec![],
          rest_type: None,
        }),
      }]),
    }));
    let struct_value = Calcit::StructDef(Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("S"),
      fields: Arc::new(vec![EdnTag::new("v")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }));

    for value in [trait_value, impl_value, struct_value] {
      let cloned = value.clone();
      assert_eq!(value, cloned);
      assert_eq!(value.cmp(&cloned), Equal);
      assert_eq!(calcit_hash(&value), calcit_hash(&cloned));
    }
  }

  #[test]
  fn number_hash_distinguishes_negative_and_fractional_values() {
    let samples = [-1.0, -2.0, -3.5, -1000.0, 0.5, 0.25, 0.125, 1.0, 2.0, 1e300, -1e300];
    let mut seen = std::collections::HashSet::new();
    for n in samples {
      assert!(seen.insert(calcit_hash(&Calcit::Number(n))), "hash collision for {n}");
    }
  }

  #[test]
  fn number_hash_matches_eq_for_zero_and_nan() {
    assert_eq!(Calcit::Number(0.0), Calcit::Number(-0.0));
    assert_eq!(calcit_hash(&Calcit::Number(0.0)), calcit_hash(&Calcit::Number(-0.0)));
    assert_eq!(calcit_hash(&Calcit::Number(f64::NAN)), calcit_hash(&Calcit::Number(-f64::NAN)));
  }

  #[test]
  fn map_with_negative_and_fractional_keys_keeps_all_entries() {
    let mut map: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
    for i in 0..2000 {
      map = map.insert(Calcit::Number(-(i as f64) - 1.0), Calcit::Number(i as f64));
      map = map.insert(Calcit::Number(i as f64 / 2000.0 + 0.0001), Calcit::Number(i as f64));
    }
    assert_eq!(map.size(), 4000);
    assert_eq!(map.get(&Calcit::Number(-1001.0)), Some(&Calcit::Number(1000.0)));
  }

  #[test]
  fn node_location_uses_dot_separator() {
    let loc = NodeLocation::new(
      Arc::from("app.comp.sidebar"),
      Arc::from("comp-sidebar"),
      Arc::from(vec![3, 2, 1, 0]),
    );
    assert_eq!(loc.to_string(), "app.comp.sidebar/comp-sidebar @3.2.1.0");
  }

  #[test]
  fn buf_list_compares_by_identity_without_locking() {
    let a = Calcit::BufList(Arc::new(Mutex::new(vec![Calcit::Number(1.0)])));
    let same_content = Calcit::BufList(Arc::new(Mutex::new(vec![Calcit::Number(1.0)])));
    let alias = a.clone();

    // self comparison used to lock the same mutex twice and hang
    assert_eq!(a, a);
    assert_eq!(a, alias);
    assert_eq!(a.cmp(&alias), std::cmp::Ordering::Equal);
    assert_ne!(a, same_content);
    assert_ne!(a.cmp(&same_content), std::cmp::Ordering::Equal);
    assert_eq!(calcit_hash(&a), calcit_hash(&alias));
  }

  #[test]
  fn buf_list_hash_is_stable_across_mutation() {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let value = Calcit::BufList(buf.clone());
    let before = calcit_hash(&value);

    let mut set: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
    set = set.insert(value.clone());
    buf.lock().expect("BufList lock").push(Calcit::Number(1.0));
    // a self-referencing push must not recurse into hashing or comparison either
    buf.lock().expect("BufList lock").push(value.clone());

    assert_eq!(calcit_hash(&value), before);
    assert!(set.contains(&value));
  }

  #[test]
  fn struct_values_from_different_definitions_are_not_equal() {
    let build = |definition_ref: Option<&str>, value: f64| {
      let mut def = CalcitStructDef::from_fields(EdnTag::new("Point"), vec![EdnTag::new("x")]);
      def.definition_ref = definition_ref.map(Arc::from);
      Calcit::Struct(CalcitStructValue::from_values(Arc::new(def), vec![Calcit::Number(value)]))
    };

    let a = build(Some("app.a/Point"), 1.0);
    let b = build(Some("app.b/Point"), 1.0);
    assert_ne!(a, b);
    assert_ne!(a.cmp(&b), Equal);

    // the same definition path stays equal, e.g. after hot code swapping re-creates the definition
    let reloaded = build(Some("app.a/Point"), 1.0);
    assert_eq!(a, reloaded);
    assert_eq!(a.cmp(&reloaded), Equal);
    assert_eq!(calcit_hash(&a), calcit_hash(&reloaded));

    // untyped data (no definition) is a separate identity class: it equals neither distinct
    // nominal definition, so equality stays transitive and agrees with `Ord` and `Hash`
    let untyped = build(None, 1.0);
    assert_ne!(untyped, a);
    assert_ne!(untyped, b);
    assert_ne!(untyped.cmp(&a), Equal);
    assert_ne!(untyped.cmp(&b), Equal);
    assert_ne!(calcit_hash(&untyped), calcit_hash(&a));
    assert_ne!(calcit_hash(&untyped), calcit_hash(&b));
    assert_eq!(untyped, build(None, 1.0));
    assert_eq!(untyped.cmp(&build(None, 1.0)), Equal);
    assert_ne!(untyped, build(None, 2.0));
  }

  #[test]
  fn map_and_set_hash_do_not_depend_on_insertion_order() {
    let keys: Vec<Calcit> = (0..64).map(|i| Calcit::Number(f64::from(i) - 20.5)).collect();

    let mut set_forward: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
    let mut set_backward: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync();
    let mut map_forward: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
    let mut map_backward: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync();
    for key in &keys {
      set_forward = set_forward.insert(key.clone());
      map_forward = map_forward.insert(key.clone(), Calcit::Tag(EdnTag::new("v")));
    }
    for key in keys.iter().rev() {
      set_backward = set_backward.insert(key.clone());
      map_backward = map_backward.insert(key.clone(), Calcit::Tag(EdnTag::new("v")));
    }

    assert_eq!(Calcit::Set(set_forward.clone()), Calcit::Set(set_backward.clone()));
    assert_eq!(
      calcit_hash(&Calcit::Set(set_forward.clone())),
      calcit_hash(&Calcit::Set(set_backward))
    );
    assert_eq!(Calcit::Map(map_forward.clone()), Calcit::Map(map_backward.clone()));
    assert_eq!(
      calcit_hash(&Calcit::Map(map_forward.clone())),
      calcit_hash(&Calcit::Map(map_backward))
    );

    // a changed element or value, a missing entry, and key/value swaps must change the hash
    let changed_value = map_forward.insert(keys[0].clone(), Calcit::Tag(EdnTag::new("other")));
    assert_ne!(calcit_hash(&Calcit::Map(map_forward)), calcit_hash(&Calcit::Map(changed_value)));
    let smaller = set_forward.remove(&keys[0]);
    assert_ne!(calcit_hash(&Calcit::Set(set_forward)), calcit_hash(&Calcit::Set(smaller)));
    let swapped: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync()
      .insert(Calcit::Number(1.0), Calcit::Number(2.0))
      .insert(Calcit::Number(2.0), Calcit::Number(1.0));
    let straight: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync()
      .insert(Calcit::Number(1.0), Calcit::Number(1.0))
      .insert(Calcit::Number(2.0), Calcit::Number(2.0));
    assert_ne!(calcit_hash(&Calcit::Map(swapped)), calcit_hash(&Calcit::Map(straight)));
  }

  #[test]
  fn nested_map_and_set_hash_are_consistent_with_equality() {
    let inner_a: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync()
      .insert(Calcit::Number(1.0))
      .insert(Calcit::Number(2.0));
    let inner_b: rpds::HashTrieSetSync<Calcit> = rpds::HashTrieSetSync::new_sync()
      .insert(Calcit::Number(2.0))
      .insert(Calcit::Number(1.0));
    let left: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync().insert(Calcit::Set(inner_a), Calcit::Nil);
    let right: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMapSync::new_sync().insert(Calcit::Set(inner_b), Calcit::Nil);
    assert_eq!(Calcit::Map(left.clone()), Calcit::Map(right.clone()));
    assert_eq!(calcit_hash(&Calcit::Map(left)), calcit_hash(&Calcit::Map(right)));
  }

  #[test]
  fn cloning_a_buffer_shares_its_bytes() {
    let original = Calcit::Buffer(Arc::from(vec![1u8, 2, 3, 4]));
    let cloned = original.clone();
    let (Calcit::Buffer(a), Calcit::Buffer(b)) = (&original, &cloned) else {
      panic!("buffers expected");
    };
    assert!(Arc::ptr_eq(a, b), "clone must share the allocation");
    assert_eq!(original, cloned);
    assert_eq!(calcit_hash(&original), calcit_hash(&cloned));
    assert_ne!(original, Calcit::Buffer(Arc::from(vec![1u8, 2, 3, 5])));
    assert_eq!(original.to_string(), "(&buffer 01 02 03 04)");
  }

  #[test]
  fn calcit_enum_size_stays_compact() {
    assert!(
      std::mem::size_of::<Calcit>() <= 56,
      "Calcit enum size regressed to {} bytes",
      std::mem::size_of::<Calcit>()
    );
    assert_eq!(std::mem::size_of::<CalcitStructValue>(), 24);
    assert_eq!(std::mem::size_of::<CalcitEnumValue>(), 32);

    let unit_enum_a = CalcitEnumValue::new(Arc::new(Calcit::tag("none")), vec![], None);
    let unit_enum_b = CalcitEnumValue::new(Arc::new(Calcit::tag("none")), vec![], None);
    assert!(Arc::ptr_eq(&unit_enum_a.extra, &unit_enum_b.extra));

    let empty_def = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Marker"), vec![]));
    let empty_struct_a = CalcitStructValue::from_values(empty_def.clone(), vec![]);
    let empty_struct_b = CalcitStructValue::from_values(empty_def, vec![]);
    assert!(Arc::ptr_eq(&empty_struct_a.values, &empty_struct_b.values));
  }
}
