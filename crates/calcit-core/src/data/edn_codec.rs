//! 1-step schema-directed Cirru EDN formatter (`format-cirru-edn-as`) backed by `DataShapeGraph`.

use std::collections::HashSet;
use std::sync::Arc;

use cirru_parser::Cirru;

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode, DataShapeValueError};
use crate::calcit::{CORE_NS, Calcit, CalcitEnumDef, CalcitEnumValue};

const MAX_EDN_CODEC_DEPTH: usize = 1024;
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

fn is_core_edn_value_enum(nominal: &CalcitEnumDef, nominal_path: &Option<(Arc<str>, Arc<str>)>) -> bool {
  if let Some((ns, def)) = nominal_path {
    return ns.as_ref() == CORE_NS && def.as_ref() == "EdnValue";
  }
  nominal.definition_ref().map(AsRef::as_ref) == Some("calcit.core/EdnValue")
}

/// Format a Cirru leaf token (`|string`, `:tag`, `'symbol`) matching WASM `fn_sb_push_cirru_token`
/// and JS `$formatCirruEdnToken` byte-for-byte.
pub(crate) fn format_cirru_token(prefix: char, text: &str) -> String {
  if text.is_empty() {
    return if prefix == '|' { "|".to_owned() } else { format!("\"{prefix}\"") };
  }
  let needs_quote = text
    .bytes()
    .any(|b| b <= 0x20 || b >= 0x7F || matches!(b, b'"' | b'\\' | b'(' | b')' | b';' | b',' | b'$'));
  if !needs_quote {
    let mut out = String::with_capacity(1 + text.len());
    out.push(prefix);
    out.push_str(text);
    return out;
  }
  let mut out = String::with_capacity(3 + text.len());
  out.push('"');
  out.push(prefix);
  for ch in text.chars() {
    match ch {
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      '"' => out.push_str("\\\""),
      '\\' => out.push_str("\\\\"),
      _ => out.push(ch),
    }
  }
  out.push('"');
  out
}

fn format_edn_number(number: f64, path: &str) -> Result<String, DataShapeValueError> {
  if !number.is_finite() {
    return Err(DataShapeValueError::at(
      path,
      format!("format-cirru-edn-as cannot encode non-finite number: {number}"),
    ));
  }
  if number == 0.0 {
    return Ok("0".to_owned());
  }
  Ok(number.to_string())
}

fn format_leaf(token: String, nested: bool) -> String {
  if nested { token } else { format!("do {token}") }
}

fn format_list_form(head: &str, items: &[String], nested: bool) -> String {
  let mut out = String::new();
  if nested {
    out.push('(');
  }
  out.push_str(head);
  for item in items {
    out.push(' ');
    out.push_str(item);
  }
  if nested {
    out.push(')');
  }
  out
}

fn format_cirru_quote_node(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(text) => {
      if text.is_empty()
        || text
          .bytes()
          .any(|b| b <= 0x20 || b >= 0x7F || matches!(b, b'"' | b'\\' | b'(' | b')' | b';' | b',' | b'$'))
      {
        let mut out = String::with_capacity(2 + text.len());
        out.push('"');
        for ch in text.chars() {
          match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(ch),
          }
        }
        out.push('"');
        out
      } else {
        text.to_string()
      }
    }
    Cirru::List(items) => {
      let mut out = String::from("(");
      for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
          out.push(' ');
        }
        out.push_str(&format_cirru_quote_node(item));
      }
      out.push(')');
      out
    }
  }
}

/// Validate `input` against `shape` and format it as canonical schema-directed single-line Cirru EDN.
pub(crate) fn format_cirru_edn_as(shape: &DataShapeGraph, input: &Calcit) -> Result<String, DataShapeValueError> {
  shape.validate_value(input)?;
  EdnEncoder { shape }.encode_node(shape.root, input, "$", false, 0)
}

struct EdnEncoder<'a> {
  shape: &'a DataShapeGraph,
}

impl EdnEncoder<'_> {
  fn encode_node(&self, node_id: usize, input: &Calcit, path: &str, nested: bool, depth: usize) -> Result<String, DataShapeValueError> {
    if depth > MAX_EDN_CODEC_DEPTH {
      return Err(DataShapeValueError::at(
        path,
        format!("Cirru EDN encode nesting exceeds {MAX_EDN_CODEC_DEPTH}"),
      ));
    }
    let Some(node) = self.shape.nodes.get(node_id) else {
      return Err(DataShapeValueError::at(path, format!("invalid data shape node #{node_id}")));
    };

    match (node, input) {
      (DataShapeNode::Nil, Calcit::Nil) => Ok(format_leaf("nil".to_owned(), nested)),
      (DataShapeNode::Bool, Calcit::Bool(flag)) => Ok(format_leaf(if *flag { "true" } else { "false" }.to_owned(), nested)),
      (DataShapeNode::Number | DataShapeNode::Numeric(_), Calcit::Number(n)) => Ok(format_leaf(format_edn_number(*n, path)?, nested)),
      (DataShapeNode::String, Calcit::Str(s)) => Ok(format_leaf(format_cirru_token('|', s), nested)),
      (DataShapeNode::Tag, Calcit::Tag(t)) => Ok(format_leaf(format_cirru_token(':', t.ref_str()), nested)),
      (DataShapeNode::Symbol, Calcit::Symbol { sym, .. }) => Ok(format_leaf(format_cirru_token('\'', sym), nested)),
      (DataShapeNode::Buffer, Calcit::Buffer(bytes)) => {
        if bytes.is_empty() {
          Ok(format_list_form("buf", &[], nested))
        } else {
          let mut hex = String::with_capacity(bytes.len() * 2);
          for &b in bytes.iter() {
            hex.push(HEX_LOWER[(b >> 4) as usize] as char);
            hex.push(HEX_LOWER[(b & 0x0F) as usize] as char);
          }
          Ok(format_list_form("buf", &[hex], nested))
        }
      }
      (DataShapeNode::CirruQuote, Calcit::CirruQuote(q)) => Ok(format_list_form("quote", &[format_cirru_quote_node(q)], nested)),
      (DataShapeNode::MapOption { inner, .. }, Calcit::Enum(opt)) => match opt.extra.as_ref() {
        [] => Ok(format_leaf("nil".to_owned(), nested)),
        [item] => self.encode_node(*inner, item, path, nested, depth + 1),
        _ => Err(DataShapeValueError::at(path, "invalid Option payload arity")),
      },
      (DataShapeNode::List(inner), Calcit::List(items)) => {
        let mut out = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
          out.push(self.encode_node(*inner, item, &format!("{path}[{idx}]"), true, depth + 1)?);
        }
        Ok(format_list_form("[]", &out, nested))
      }
      (DataShapeNode::Tuple(slots), Calcit::List(items)) => {
        let mut out = Vec::with_capacity(items.len());
        for (idx, (slot, item)) in slots.iter().zip(items.iter()).enumerate() {
          out.push(self.encode_node(*slot, item, &format!("{path}[{idx}]"), true, depth + 1)?);
        }
        Ok(format_list_form("[]", &out, nested))
      }
      (DataShapeNode::Set(inner), Calcit::Set(items)) => {
        let mut out = Vec::with_capacity(items.size());
        let mut seen = HashSet::with_capacity(items.size());
        for item in items {
          let formatted = self.encode_node(*inner, item, &format!("{path}.item"), true, depth + 1)?;
          seen.insert(formatted.clone());
          out.push(formatted);
        }
        out.sort();
        Ok(format_list_form("#{}", &out, nested))
      }
      (DataShapeNode::Map { key, value }, Calcit::Map(entries)) => {
        let mut pairs = Vec::with_capacity(entries.size());
        for (k, v) in entries {
          let fk = self.encode_node(*key, k, &format!("{path}.key"), true, depth + 1)?;
          let fv = self.encode_node(*value, v, &format!("{path}.value"), true, depth + 1)?;
          pairs.push((fk, fv));
        }
        pairs.sort_by(|(ak, _), (bk, _)| ak.cmp(bk));
        let rendered: Vec<String> = pairs.into_iter().map(|(fk, fv)| format!("({fk} {fv})")).collect();
        Ok(format_list_form("{}", &rendered, nested))
      }
      (DataShapeNode::Struct { fields, .. }, Calcit::Struct(actual)) => {
        let mut rendered = Vec::with_capacity(fields.len());
        for ((field, child), item) in fields.iter().zip(actual.values.iter()) {
          if let Some(DataShapeNode::MapOption { inner, .. }) = self.shape.nodes.get(*child)
            && let Calcit::Enum(opt) = item
          {
            match opt.extra.as_ref() {
              [] => continue,
              [some_val] => {
                let fk = format_cirru_token(':', field.ref_str());
                let fv = self.encode_node(*inner, some_val, &format!("{path}.{}", field.ref_str()), true, depth + 1)?;
                rendered.push(format!("({fk} {fv})"));
                continue;
              }
              _ => return Err(DataShapeValueError::at(path, "invalid Option payload arity")),
            }
          }
          let fk = format_cirru_token(':', field.ref_str());
          let fv = self.encode_node(*child, item, &format!("{path}.{}", field.ref_str()), true, depth + 1)?;
          rendered.push(format!("({fk} {fv})"));
        }
        Ok(format_list_form("{}", &rendered, nested))
      }
      (
        DataShapeNode::Enum {
          nominal,
          nominal_path,
          variants,
          ..
        },
        Calcit::Enum(enum_value),
      ) => {
        if is_core_edn_value_enum(nominal, nominal_path) {
          return encode_edn_value_enum(enum_value, path, nested, depth);
        }
        let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
          return Err(DataShapeValueError::at(path, "enum variant is not a tag"));
        };
        let payload_nodes = variants
          .iter()
          .find(|(candidate, _)| candidate == tag)
          .map(|(_, nodes)| nodes)
          .ok_or_else(|| DataShapeValueError::at(path, format!("unknown enum variant :{tag}")))?;
        let variant_tok = format_cirru_token(':', tag.ref_str());
        if payload_nodes.is_empty() {
          return Ok(format_leaf(variant_tok, nested));
        }
        let mut items = Vec::with_capacity(1 + payload_nodes.len());
        items.push(variant_tok);
        for (idx, (payload, item)) in payload_nodes.iter().zip(enum_value.extra.iter()).enumerate() {
          items.push(self.encode_node(*payload, item, &format!("{path}.payload[{idx}]"), true, depth + 1)?);
        }
        Ok(format_list_form("::", &items, nested))
      }
      (DataShapeNode::Union { members, .. }, _) => {
        let member = self
          .shape
          .union_candidates(members, input, false)
          .into_iter()
          .find(|member| self.shape.validate_node_value(*member, input, path, depth + 1).is_ok())
          .ok_or_else(|| DataShapeValueError::at(path, "value matches no union member"))?;
        self.encode_node(member, input, path, nested, depth + 1)
      }
      _ => Err(DataShapeValueError::at(
        path,
        format!("value does not match Cirru EDN data shape {}", node.expected_kind()),
      )),
    }
  }
}

fn encode_edn_value_enum(enum_value: &CalcitEnumValue, path: &str, nested: bool, depth: usize) -> Result<String, DataShapeValueError> {
  if depth > MAX_EDN_CODEC_DEPTH {
    return Err(DataShapeValueError::at(
      path,
      format!("Cirru EDN encode nesting exceeds {MAX_EDN_CODEC_DEPTH}"),
    ));
  }
  let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
    return Err(DataShapeValueError::at(path, "EdnValue variant is not a tag"));
  };
  match (tag.ref_str(), enum_value.extra.as_ref()) {
    ("nil", []) => Ok(format_leaf("nil".to_owned(), nested)),
    ("bool", [Calcit::Bool(b)]) => Ok(format_leaf(if *b { "true" } else { "false" }.to_owned(), nested)),
    ("number", [Calcit::Number(n)]) => Ok(format_leaf(format_edn_number(*n, path)?, nested)),
    ("string", [Calcit::Str(s)]) => Ok(format_leaf(format_cirru_token('|', s), nested)),
    ("tag", [Calcit::Str(t)]) => Ok(format_leaf(format_cirru_token(':', t), nested)),
    ("symbol", [Calcit::Str(s)]) => Ok(format_leaf(format_cirru_token('\'', s), nested)),
    ("list", [Calcit::List(items)]) => {
      let mut out = Vec::with_capacity(items.len());
      for (idx, item) in items.iter().enumerate() {
        let Calcit::Enum(ev) = item else {
          return Err(DataShapeValueError::at(format!("{path}[{idx}]"), "expected EdnValue element"));
        };
        out.push(encode_edn_value_enum(ev, &format!("{path}[{idx}]"), true, depth + 1)?);
      }
      Ok(format_list_form("[]", &out, nested))
    }
    ("set", [Calcit::Set(items)]) => {
      let mut out = Vec::with_capacity(items.size());
      for item in items {
        let Calcit::Enum(ev) = item else {
          return Err(DataShapeValueError::at(format!("{path}.item"), "expected EdnValue element"));
        };
        out.push(encode_edn_value_enum(ev, &format!("{path}.item"), true, depth + 1)?);
      }
      out.sort();
      Ok(format_list_form("#{}", &out, nested))
    }
    ("map", [Calcit::Map(entries)]) => {
      let mut pairs = Vec::with_capacity(entries.size());
      for (k, v) in entries {
        let Calcit::Enum(ek) = k else {
          return Err(DataShapeValueError::at(format!("{path}.key"), "expected EdnValue key"));
        };
        let Calcit::Enum(ev) = v else {
          return Err(DataShapeValueError::at(format!("{path}.value"), "expected EdnValue value"));
        };
        let fk = encode_edn_value_enum(ek, &format!("{path}.key"), true, depth + 1)?;
        let fv = encode_edn_value_enum(ev, &format!("{path}.value"), true, depth + 1)?;
        pairs.push((fk, fv));
      }
      pairs.sort_by(|(ak, _), (bk, _)| ak.cmp(bk));
      let rendered: Vec<String> = pairs.into_iter().map(|(fk, fv)| format!("({fk} {fv})")).collect();
      Ok(format_list_form("{}", &rendered, nested))
    }
    _ => Err(DataShapeValueError::at(path, format!("invalid EdnValue :{tag} payload"))),
  }
}
