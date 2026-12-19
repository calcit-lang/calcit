use core::cmp::Ord;
use std::cmp::Eq;
use std::cmp::Ordering;
use std::cmp::Ordering::*;
use std::sync::Arc;

use finger_vec::FingerVec;

use super::compare::{
  compare_any_ref_values, compare_calcit_enum_values, compare_calcit_impl_values, compare_calcit_struct_values,
  compare_calcit_trait_values, compare_map_values, compare_set_values, compare_struct_values,
};
use super::*;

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
