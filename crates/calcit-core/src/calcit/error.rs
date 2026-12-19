use std::fmt;
use std::sync::Arc;

use serde::Serialize;

use crate::call_stack::CallStackList;

use super::{Calcit, CalcitList, LocatedWarning, NodeLocation};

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
