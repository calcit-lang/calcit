use std::sync::{Arc, LazyLock};

use crate::Calcit;

use super::{CalcitEnumDef, CalcitImpl};

static EMPTY_ENUM_EXTRA: LazyLock<Arc<[Calcit]>> = LazyLock::new(|| Arc::from([]));

pub fn empty_enum_extra() -> Arc<[Calcit]> {
  EMPTY_ENUM_EXTRA.clone()
}

#[derive(Debug, Clone)]
pub struct CalcitEnumValue {
  pub tag: Arc<Calcit>,
  pub extra: Arc<[Calcit]>,
  pub sum_type: Option<Arc<CalcitEnumDef>>,
}

impl CalcitEnumValue {
  pub fn new(tag: Arc<Calcit>, extra: Vec<Calcit>, sum_type: Option<Arc<CalcitEnumDef>>) -> Self {
    let extra = if extra.is_empty() { empty_enum_extra() } else { Arc::from(extra) };
    CalcitEnumValue { tag, extra, sum_type }
  }

  pub fn impls(&self) -> &[Arc<CalcitImpl>] {
    match &self.sum_type {
      Some(s) => s.impls(),
      None => &[],
    }
  }
}

impl PartialEq for CalcitEnumValue {
  fn eq(&self, other: &Self) -> bool {
    self.tag == other.tag && self.extra == other.extra
  }
}

impl Eq for CalcitEnumValue {}
