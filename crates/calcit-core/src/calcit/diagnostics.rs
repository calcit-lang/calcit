use std::fmt::{self, Display};
use std::sync::Arc;

use cirru_edn::Edn;
use serde::Serialize;

use super::CalcitProc;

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
    Self::new_with_types_and_hint(msg, location, code, expected, actual, None)
  }

  pub fn new_with_types_and_hint(
    msg: String,
    location: NodeLocation,
    code: Option<String>,
    expected: String,
    actual: String,
    hint: Option<String>,
  ) -> Self {
    LocatedWarning {
      message: msg,
      location,
      code,
      hint,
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

  pub fn set_location(&mut self, location: NodeLocation) {
    self.location = location;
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
      if let Some(snippet) = crate::data::cirru_snippet::render_location_snippet(&warn.location) {
        for line in snippet.lines() {
          eprintln!("    {line}");
        }
      }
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
