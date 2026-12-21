//! Compile-time `DataShape` JSON parser (zero external crate dependencies).

use std::sync::Arc;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use wasm_encoder::{Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, FN_ALLOC, FN_STR_FROM_RODATA, PerceusCodegenError,
  TypeRegistry, classify_ownership, map_desc_id, mem_i32, wasm_val_type,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShapeDefault {
  Bool(bool),
  /// IEEE 754 bit pattern of a finite `f64`.
  Number(u64),
  String(String),
  Tag(String),
  Nil,
  EmptyList,
  EmptyMap,
  EmptySet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShapeNode {
  Dynamic,
  Nil,
  Unit,
  Bool,
  Number,
  Numeric(CalcitNumericRefinement),
  String,
  Symbol,
  Tag,
  Buffer,
  CirruQuote,
  MapOption {
    id: String,
    inner: usize,
  },
  List(usize),
  Tuple(Vec<usize>),
  Set(usize),
  Map {
    key: usize,
    value: usize,
  },
  Ref(usize),
  Struct {
    id: String,
    name: String,
    fields: Vec<(String, usize)>,
    defaults: Vec<Option<ShapeDefault>>,
  },
  Enum {
    id: String,
    name: String,
    variants: Vec<(String, Vec<usize>)>,
  },
  Union {
    id: String,
    name: String,
    members: Vec<usize>,
  },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShapeGraph {
  pub(crate) root: usize,
  pub(crate) nodes: Vec<ShapeNode>,
}

impl ShapeGraph {
  pub(super) fn contains_record(&self, root: usize) -> bool {
    let mut visited = vec![false; self.nodes.len()];
    let mut pending = vec![root];
    while let Some(index) = pending.pop() {
      if std::mem::replace(&mut visited[index], true) {
        continue;
      }
      match &self.nodes[index] {
        ShapeNode::Struct { .. } => return true,
        ShapeNode::List(inner) | ShapeNode::Set(inner) | ShapeNode::Ref(inner) | ShapeNode::MapOption { inner, .. } => {
          pending.push(*inner);
        }
        ShapeNode::Map { key, value } => pending.extend([*key, *value]),
        ShapeNode::Tuple(slots) => pending.extend(slots.iter().copied()),
        ShapeNode::Enum { variants, .. } => pending.extend(variants.iter().flat_map(|(_, slots)| slots.iter().copied())),
        ShapeNode::Union { members, .. } => pending.extend(members.iter().copied()),
        _ => {}
      }
    }
    false
  }
}

#[derive(Clone, Debug)]
enum MiniJson {
  Null,
  Bool(bool),
  Int(i64),
  Float(f64),
  Str(String),
  Arr(Vec<MiniJson>),
  Obj(Vec<(String, MiniJson)>),
}

impl MiniJson {
  fn get(&self, key: &str) -> Option<&MiniJson> {
    let MiniJson::Obj(entries) = self else {
      return None;
    };
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
  }

  fn as_str(&self) -> Option<&str> {
    match self {
      MiniJson::Str(s) => Some(s.as_str()),
      _ => None,
    }
  }

  fn as_bool(&self) -> Option<bool> {
    match self {
      MiniJson::Bool(b) => Some(*b),
      _ => None,
    }
  }

  fn as_usize(&self) -> Option<usize> {
    match self {
      MiniJson::Int(n) if *n >= 0 => Some(*n as usize),
      _ => None,
    }
  }

  fn as_f64(&self) -> Option<f64> {
    match self {
      MiniJson::Int(n) => Some(*n as f64),
      MiniJson::Float(f) if f.is_finite() => Some(*f),
      _ => None,
    }
  }

  fn as_arr(&self) -> Option<&[MiniJson]> {
    match self {
      MiniJson::Arr(xs) => Some(xs.as_slice()),
      _ => None,
    }
  }
}

struct MiniJsonParser<'a> {
  bytes: &'a [u8],
  pos: usize,
}

impl<'a> MiniJsonParser<'a> {
  fn skip_ws(&mut self) {
    while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
      self.pos += 1;
    }
  }

  fn parse_value(&mut self) -> Result<MiniJson, String> {
    self.skip_ws();
    let Some(&b) = self.bytes.get(self.pos) else {
      return Err("unexpected EOF in shape JSON".to_owned());
    };
    match b {
      b'"' => self.parse_str().map(MiniJson::Str),
      b'[' => {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
          self.pos += 1;
          return Ok(MiniJson::Arr(items));
        }
        loop {
          items.push(self.parse_value()?);
          self.skip_ws();
          match self.bytes.get(self.pos) {
            Some(b',') => self.pos += 1,
            Some(b']') => {
              self.pos += 1;
              return Ok(MiniJson::Arr(items));
            }
            _ => return Err("expected `,` or `]` in shape JSON array".to_owned()),
          }
        }
      }
      b'{' => {
        self.pos += 1;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
          self.pos += 1;
          return Ok(MiniJson::Obj(entries));
        }
        loop {
          self.skip_ws();
          let k = self.parse_str()?;
          self.skip_ws();
          if self.bytes.get(self.pos) != Some(&b':') {
            return Err("expected `:` in shape JSON object".to_owned());
          }
          self.pos += 1;
          let v = self.parse_value()?;
          entries.push((k, v));
          self.skip_ws();
          match self.bytes.get(self.pos) {
            Some(b',') => self.pos += 1,
            Some(b'}') => {
              self.pos += 1;
              return Ok(MiniJson::Obj(entries));
            }
            _ => return Err("expected `,` or `}` in shape JSON object".to_owned()),
          }
        }
      }
      b't' if self.bytes[self.pos..].starts_with(b"true") => {
        self.pos += 4;
        Ok(MiniJson::Bool(true))
      }
      b'f' if self.bytes[self.pos..].starts_with(b"false") => {
        self.pos += 5;
        Ok(MiniJson::Bool(false))
      }
      b'n' if self.bytes[self.pos..].starts_with(b"null") => {
        self.pos += 4;
        Ok(MiniJson::Null)
      }
      b'-' | b'0'..=b'9' => {
        let start = self.pos;
        if self.bytes[self.pos] == b'-' {
          self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
          self.pos += 1;
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
          is_float = true;
          self.pos += 1;
          while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
          }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
          is_float = true;
          self.pos += 1;
          if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
          }
          while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
          }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        if is_float {
          let f = s.parse::<f64>().map_err(|e| e.to_string())?;
          Ok(MiniJson::Float(f))
        } else if let Ok(n) = s.parse::<i64>() {
          Ok(MiniJson::Int(n))
        } else {
          let f = s.parse::<f64>().map_err(|e| e.to_string())?;
          Ok(MiniJson::Float(f))
        }
      }
      _ => Err(format!("unexpected byte `{}` in shape JSON", b as char)),
    }
  }

  fn parse_str(&mut self) -> Result<String, String> {
    if self.bytes.get(self.pos) != Some(&b'"') {
      return Err("expected `\"` in shape JSON".to_owned());
    }
    self.pos += 1;
    let mut out = Vec::new();
    while self.pos < self.bytes.len() {
      let b = self.bytes[self.pos];
      self.pos += 1;
      match b {
        b'"' => return String::from_utf8(out).map_err(|e| e.to_string()),
        b'\\' => {
          let Some(&esc) = self.bytes.get(self.pos) else {
            return Err("unexpected EOF in shape JSON escape".to_owned());
          };
          self.pos += 1;
          match esc {
            b'"' | b'\\' | b'/' => out.push(esc),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
              if self.pos + 4 > self.bytes.len() {
                return Err("short \\u escape in shape JSON".to_owned());
              }
              let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).map_err(|e| e.to_string())?;
              let cp = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
              self.pos += 4;
              if let Some(ch) = char::from_u32(cp) {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
              }
            }
            _ => return Err("unsupported escape in shape JSON".to_owned()),
          }
        }
        _ => out.push(b),
      }
    }
    Err("unterminated string in shape JSON".to_owned())
  }
}

pub(crate) fn parse_shape_graph_json(raw: &str) -> Result<ShapeGraph, String> {
  let mut p = MiniJsonParser {
    bytes: raw.as_bytes(),
    pos: 0,
  };
  let doc = p.parse_value()?;
  let _ = MiniJson::Bool(false);
  let _ = MiniJson::Null;
  let root = doc.get("root").and_then(MiniJson::as_usize).ok_or("missing `root` in shape JSON")?;
  let raw_nodes = doc.get("nodes").and_then(MiniJson::as_arr).ok_or("missing `nodes` in shape JSON")?;
  let mut nodes = Vec::with_capacity(raw_nodes.len());
  for item in raw_nodes {
    let k = item.get("k").and_then(MiniJson::as_str).ok_or("missing `k` in shape node")?;
    let node = match k {
      "dynamic" => ShapeNode::Dynamic,
      "nil" => ShapeNode::Nil,
      "unit" => ShapeNode::Unit,
      "bool" => ShapeNode::Bool,
      "number" => ShapeNode::Number,
      "numeric" => {
        let kind = item.get("kind").and_then(MiniJson::as_str).ok_or("missing numeric refinement")?;
        ShapeNode::Numeric(CalcitNumericRefinement::from_name(kind).ok_or_else(|| format!("unknown numeric refinement `{kind}`"))?)
      }
      "string" => ShapeNode::String,
      "symbol" => ShapeNode::Symbol,
      "tag" => ShapeNode::Tag,
      "buffer" => ShapeNode::Buffer,
      "quote" => ShapeNode::CirruQuote,
      "map_option" => ShapeNode::MapOption {
        id: item.get("id").and_then(MiniJson::as_str).unwrap_or("calcit.core/Option").to_owned(),
        inner: item.get("inner").and_then(MiniJson::as_usize).ok_or("missing `inner`")?,
      },
      "list" => ShapeNode::List(item.get("inner").and_then(MiniJson::as_usize).ok_or("missing `inner`")?),
      "set" => ShapeNode::Set(item.get("inner").and_then(MiniJson::as_usize).ok_or("missing `inner`")?),
      "ref" => ShapeNode::Ref(item.get("inner").and_then(MiniJson::as_usize).ok_or("missing `inner`")?),
      "tuple" => {
        let slots_arr = item.get("slots").and_then(MiniJson::as_arr).ok_or("missing `slots`")?;
        let mut slots = Vec::with_capacity(slots_arr.len());
        for s in slots_arr {
          slots.push(s.as_usize().ok_or("invalid tuple slot index")?);
        }
        ShapeNode::Tuple(slots)
      }
      "map" => ShapeNode::Map {
        key: item.get("key").and_then(MiniJson::as_usize).ok_or("missing `key`")?,
        value: item.get("value").and_then(MiniJson::as_usize).ok_or("missing `value`")?,
      },
      "struct" => {
        let id = item.get("id").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let name = item.get("name").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let fields_arr = item.get("fields").and_then(MiniJson::as_arr).ok_or("missing `fields`")?;
        let mut fields = Vec::with_capacity(fields_arr.len());
        for f in fields_arr {
          let pair = f.as_arr().ok_or("invalid struct field pair")?;
          let fname = pair.first().and_then(MiniJson::as_str).ok_or("missing field name")?;
          let fidx = pair.get(1).and_then(MiniJson::as_usize).ok_or("missing field node idx")?;
          fields.push((fname.to_owned(), fidx));
        }
        let defaults = match item.get("defaults") {
          Some(raw_defaults) => {
            let arr = raw_defaults.as_arr().ok_or("invalid struct `defaults`")?;
            let mut out = Vec::with_capacity(arr.len());
            for entry in arr {
              out.push(parse_shape_default(entry)?);
            }
            out
          }
          None => Vec::new(),
        };
        ShapeNode::Struct {
          id,
          name,
          fields,
          defaults,
        }
      }
      "enum" => {
        let id = item.get("id").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let name = item.get("name").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let vars_arr = item.get("variants").and_then(MiniJson::as_arr).ok_or("missing `variants`")?;
        let mut variants = Vec::with_capacity(vars_arr.len());
        for v in vars_arr {
          let pair = v.as_arr().ok_or("invalid enum variant pair")?;
          let vname = pair.first().and_then(MiniJson::as_str).ok_or("missing variant name")?;
          let payloads_arr = pair.get(1).and_then(MiniJson::as_arr).ok_or("missing variant payloads")?;
          let mut payloads = Vec::with_capacity(payloads_arr.len());
          for p in payloads_arr {
            payloads.push(p.as_usize().ok_or("invalid payload node idx")?);
          }
          variants.push((vname.to_owned(), payloads));
        }
        ShapeNode::Enum { id, name, variants }
      }
      "union" => {
        let id = item.get("id").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let name = item.get("name").and_then(MiniJson::as_str).unwrap_or("").to_owned();
        let members_arr = item.get("members").and_then(MiniJson::as_arr).ok_or("missing `members`")?;
        let mut members = Vec::with_capacity(members_arr.len());
        for m in members_arr {
          members.push(m.as_usize().ok_or("invalid union member node idx")?);
        }
        ShapeNode::Union { id, name, members }
      }
      other => return Err(format!("unsupported DataShape node kind `{other}` in Perceus WASM backend")),
    };
    nodes.push(node);
  }
  if root >= nodes.len() {
    return Err(format!("DataShape root index {root} is out of bounds"));
  }
  for (index, node) in nodes.iter().enumerate() {
    let valid = |child: &usize| *child < nodes.len();
    let valid_children = match node {
      ShapeNode::MapOption { inner, .. } | ShapeNode::List(inner) | ShapeNode::Set(inner) | ShapeNode::Ref(inner) => valid(inner),
      ShapeNode::Tuple(slots) => slots.iter().all(valid),
      ShapeNode::Map { key, value } => valid(key) && valid(value),
      ShapeNode::Struct { fields, .. } => fields.iter().all(|(_, idx)| valid(idx)),
      ShapeNode::Enum { variants, .. } => variants.iter().all(|(_, payloads)| payloads.iter().all(valid)),
      ShapeNode::Union { members, .. } => members.iter().all(valid),
      _ => true,
    };
    if !valid_children {
      return Err(format!("DataShape node {index} has an out-of-bounds child index"));
    }
  }
  Ok(ShapeGraph { root, nodes })
}

pub(super) fn shape_node_to_type_annotation(
  graph: &ShapeGraph,
  idx: usize,
  registry: &TypeRegistry,
  depth: usize,
) -> Result<Arc<CalcitTypeAnnotation>, String> {
  shape_node_to_type_annotation_with_opts(graph, idx, registry, depth, false)
}

pub(super) fn shape_node_to_type_annotation_with_opts(
  graph: &ShapeGraph,
  idx: usize,
  registry: &TypeRegistry,
  depth: usize,
  allow_ref: bool,
) -> Result<Arc<CalcitTypeAnnotation>, String> {
  if depth > 48 {
    return Err("DataShape recursion depth exceeded while resolving Perceus layout".to_owned());
  }
  let node = graph.nodes.get(idx).ok_or("DataShape node index out of bounds")?;
  match node {
    ShapeNode::Dynamic => Err("Dynamic DataShape node is not supported on Perceus static heap".to_owned()),
    ShapeNode::Nil => Ok(Arc::new(CalcitTypeAnnotation::Nil)),
    ShapeNode::Unit => Ok(Arc::new(CalcitTypeAnnotation::Unit)),
    ShapeNode::Bool => Ok(Arc::new(CalcitTypeAnnotation::Bool)),
    ShapeNode::Number => Ok(Arc::new(CalcitTypeAnnotation::Number)),
    ShapeNode::Numeric(kind) => Ok(Arc::new(CalcitTypeAnnotation::Numeric(*kind))),
    ShapeNode::String => Ok(Arc::new(CalcitTypeAnnotation::String)),
    ShapeNode::Symbol => Ok(Arc::new(CalcitTypeAnnotation::Symbol)),
    ShapeNode::Tag => Ok(Arc::new(CalcitTypeAnnotation::Tag)),
    ShapeNode::Buffer => Ok(Arc::new(CalcitTypeAnnotation::Buffer)),
    ShapeNode::CirruQuote => Ok(Arc::new(CalcitTypeAnnotation::CirruQuote)),
    ShapeNode::MapOption { id, inner } => {
      let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, depth + 1, allow_ref)?;
      Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from(id.as_str()),
        Arc::new(vec![inner_ty]),
      )))
    }
    ShapeNode::List(inner) => {
      let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, depth + 1, allow_ref)?;
      Ok(Arc::new(CalcitTypeAnnotation::List(inner_ty)))
    }
    ShapeNode::Set(inner) => {
      let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, depth + 1, allow_ref)?;
      Ok(Arc::new(CalcitTypeAnnotation::Set(inner_ty)))
    }
    ShapeNode::Ref(inner) => {
      if allow_ref {
        let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, depth + 1, allow_ref)?;
        Ok(Arc::new(CalcitTypeAnnotation::Ref(inner_ty, Default::default())))
      } else {
        Err("Ref DataShape nodes require a reference cell and are unsupported by Perceus codecs".to_owned())
      }
    }
    ShapeNode::Tuple(slots) => {
      let mut items = Vec::with_capacity(slots.len());
      for &s in slots {
        items.push(shape_node_to_type_annotation_with_opts(graph, s, registry, depth + 1, allow_ref)?);
      }
      Ok(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(items))))
    }
    ShapeNode::Map { key, value } => {
      let kt = shape_node_to_type_annotation_with_opts(graph, *key, registry, depth + 1, allow_ref)?;
      let vt = shape_node_to_type_annotation_with_opts(graph, *value, registry, depth + 1, allow_ref)?;
      Ok(Arc::new(CalcitTypeAnnotation::Map(kt, vt)))
    }
    ShapeNode::Struct { id, name, fields, .. } => {
      if let Some(def) = registry
        .named_structs
        .get(id.as_str())
        .or_else(|| registry.named_structs.get(name.as_str()))
      {
        if def.generics.is_empty() {
          return Ok(Arc::new(CalcitTypeAnnotation::struct_type(def.clone())));
        }
        let mut inferred_args = Vec::with_capacity(def.generics.len());
        for g in def.generics.iter() {
          let mut found = None;
          for (i, ftag) in def.fields.iter().enumerate() {
            if let Some(fty) = def.field_types.get(i)
              && matches!(fty.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v == g)
              && let Some((_, fnode)) = fields.iter().find(|(n, _)| n == ftag.ref_str())
            {
              found = Some(shape_node_to_type_annotation(graph, *fnode, registry, depth + 1)?);
              break;
            }
          }
          inferred_args.push(found.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic)));
        }
        return Ok(Arc::new(CalcitTypeAnnotation::Struct(def.clone(), Arc::new(inferred_args))));
      }
      Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from(if id.is_empty() { name.as_str() } else { id.as_str() }),
        Arc::new(Vec::new()),
      )))
    }
    ShapeNode::Enum { id, name, variants } => {
      if matches!(id.as_str(), "calcit.core/Option" | "Option") || (id.is_empty() && name == "Option") {
        let some_inner = variants
          .iter()
          .find(|(v, _)| v == "some")
          .and_then(|(_, ps)| ps.first().copied())
          .ok_or("Option shape missing :some payload")?;
        let inner_ty = shape_node_to_type_annotation(graph, some_inner, registry, depth + 1)?;
        return Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/Option"),
          Arc::new(vec![inner_ty]),
        )));
      }
      if matches!(id.as_str(), "calcit.core/Result" | "Result") || (id.is_empty() && name == "Result") {
        let ok_inner = variants
          .iter()
          .find(|(v, _)| v == "ok")
          .and_then(|(_, ps)| ps.first().copied())
          .ok_or("Result shape missing :ok payload")?;
        let err_inner = variants
          .iter()
          .find(|(v, _)| v == "err")
          .and_then(|(_, ps)| ps.first().copied())
          .ok_or("Result shape missing :err payload")?;
        let ok_ty = shape_node_to_type_annotation(graph, ok_inner, registry, depth + 1)?;
        let err_ty = shape_node_to_type_annotation(graph, err_inner, registry, depth + 1)?;
        return Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/Result"),
          Arc::new(vec![ok_ty, err_ty]),
        )));
      }
      if matches!(id.as_str(), "calcit.core/JsonValue" | "JsonValue") || (id.is_empty() && name == "JsonValue") {
        return Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/JsonValue"),
          Arc::new(Vec::new()),
        )));
      }
      if matches!(id.as_str(), "calcit.core/EdnValue" | "EdnValue") || (id.is_empty() && name == "EdnValue") {
        return Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/EdnValue"),
          Arc::new(Vec::new()),
        )));
      }
      if let Some(def) = registry
        .named_enums
        .get(id.as_str())
        .or_else(|| registry.named_enums.get(name.as_str()))
      {
        if def.generics().is_empty() {
          return Ok(Arc::new(CalcitTypeAnnotation::enum_type(def.clone())));
        }
        let mut inferred_args = Vec::with_capacity(def.generics().len());
        for g in def.generics() {
          let mut found = None;
          for ev in def.variants() {
            for (pi, pty) in ev.payload_types.iter().enumerate() {
              if matches!(pty.as_ref(), CalcitTypeAnnotation::TypeVar(v) if v == g)
                && let Some((_, ps)) = variants.iter().find(|(vn, _)| vn == ev.tag.ref_str())
                && let Some(&pnode) = ps.get(pi)
              {
                found = Some(shape_node_to_type_annotation(graph, pnode, registry, depth + 1)?);
                break;
              }
            }
            if found.is_some() {
              break;
            }
          }
          inferred_args.push(found.unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic)));
        }
        return Ok(Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(inferred_args))));
      }
      Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from(if id.is_empty() { name.as_str() } else { id.as_str() }),
        Arc::new(Vec::new()),
      )))
    }
    ShapeNode::Union { id, name, .. } => Ok(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from(if id.is_empty() { name.as_str() } else { id.as_str() }),
      Arc::new(Vec::new()),
    ))),
  }
}

fn parse_shape_default(entry: &MiniJson) -> Result<Option<ShapeDefault>, String> {
  if matches!(entry, MiniJson::Null) {
    return Ok(None);
  }
  let kind = entry.get("k").and_then(MiniJson::as_str).ok_or("missing `k` in struct default")?;
  match kind {
    "bool" => entry
      .get("v")
      .and_then(MiniJson::as_bool)
      .map(|b| Some(ShapeDefault::Bool(b)))
      .ok_or_else(|| "missing bool `v` in struct default".to_owned()),
    "number" => entry
      .get("v")
      .and_then(MiniJson::as_f64)
      .map(|n| Some(ShapeDefault::Number(n.to_bits())))
      .ok_or_else(|| "missing finite number `v` in struct default".to_owned()),
    "string" => entry
      .get("v")
      .and_then(MiniJson::as_str)
      .map(|s| Some(ShapeDefault::String(s.to_owned())))
      .ok_or_else(|| "missing string `v` in struct default".to_owned()),
    "tag" => entry
      .get("v")
      .and_then(MiniJson::as_str)
      .map(|s| Some(ShapeDefault::Tag(s.to_owned())))
      .ok_or_else(|| "missing tag `v` in struct default".to_owned()),
    "nil" => Ok(Some(ShapeDefault::Nil)),
    "empty_list" => Ok(Some(ShapeDefault::EmptyList)),
    "empty_map" => Ok(Some(ShapeDefault::EmptyMap)),
    "empty_set" => Ok(Some(ShapeDefault::EmptySet)),
    other => Err(format!("unsupported struct default kind `{other}` in Perceus WASM backend")),
  }
}

/// Emit Perceus WASM instructions that materialize a static `defstruct` field
/// default into `val_i32_local` / `val_f64_local` (with rc=1 for heap values).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_materialize_shape_default(
  f: &mut Function,
  default: &ShapeDefault,
  field_node: &ShapeNode,
  node_types: &[Arc<CalcitTypeAnnotation>],
  env: &CompileEnv<'_>,
  io: u32,
  tmp_i32_local: u32,
  val_i32_local: u32,
  val_f64_local: u32,
) -> Result<(), PerceusCodegenError> {
  match default {
    ShapeDefault::Bool(b) => {
      f.instruction(&Instruction::I32Const(i32::from(*b)));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::Nil => {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::Number(bits) => {
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::from_bits(*bits))));
      f.instruction(&Instruction::LocalSet(val_f64_local));
    }
    ShapeDefault::String(s) => {
      let (addr, len) = env.registry.lookup_string(s.as_bytes());
      f.instruction(&Instruction::I32Const(addr));
      f.instruction(&Instruction::I32Const(len));
      f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::Tag(t) => {
      let tid = env
        .registry
        .tag_ids
        .get(t.as_str())
        .copied()
        .ok_or_else(|| PerceusCodegenError::new("$shape_default", format!("missing interned tag `{t}`")))?;
      f.instruction(&Instruction::I32Const(tid));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::EmptyList => {
      let ShapeNode::List(inner) = field_node else {
        return Err(PerceusCodegenError::new(
          "$shape_default",
          "empty_list default requires a List field shape",
        ));
      };
      let inner_ty = &node_types[*inner];
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && wasm_val_type(inner_ty.as_ref()) == ValType::I32;
      let desc_id = if inner_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(tmp_i32_local));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::EmptySet => {
      let ShapeNode::Set(inner) = field_node else {
        return Err(PerceusCodegenError::new(
          "$shape_default",
          "empty_set default requires a Set field shape",
        ));
      };
      let inner_ty = &node_types[*inner];
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && wasm_val_type(inner_ty.as_ref()) == ValType::I32;
      let desc_id = if inner_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(tmp_i32_local));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
    ShapeDefault::EmptyMap => {
      let ShapeNode::Map { key, value } = field_node else {
        return Err(PerceusCodegenError::new(
          "$shape_default",
          "empty_map default requires a Map field shape",
        ));
      };
      let kt = &node_types[*key];
      let vt = &node_types[*value];
      let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && wasm_val_type(kt.as_ref()) == ValType::I32;
      let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && wasm_val_type(vt.as_ref()) == ValType::I32;
      let m_desc = map_desc_id(k_heap, v_heap);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(tmp_i32_local));
      f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(tmp_i32_local));
      f.instruction(&Instruction::LocalSet(val_i32_local));
    }
  }
  Ok(())
}
